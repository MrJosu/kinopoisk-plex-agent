use std::sync::Arc;
use std::time::Duration;

use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;

use crate::auth::Auth;
use crate::config::Config;
use crate::journal::Journal;
use crate::kp::client::KpClient;
use crate::routes::api::{check, journal, overview, settings, substitutes};
use crate::routes::{auth, img, movie, site, tv};
use crate::face::FaceFinder;
use crate::kp::cache::{CacheStats, DiskCache};
use crate::poster::PosterCheck;
use crate::settings::SettingsStore;
use crate::substitutes::SubstituteStore;
use crate::tmdb::TmdbClient;

/// Срок на всю работу обработчика провайдера: Plex ждёт ответа около 90 с.
pub const DEADLINE: Duration = Duration::from_secs(60);

/// Ключ клиенту Кинопоиска: приложение знает один ключ.
pub fn give_key(kp: &KpClient, settings: &SettingsStore, cfg: &Config) {
    kp.set_key(settings.effective(cfg).primary_key);
}

/// Общее состояние приложения.
#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub kp: Arc<KpClient>,
    pub journal: Arc<Journal>,
    /// Срок на всю работу обработчика провайдера (сопоставление, карточка, картинки); в работе — `DEADLINE`.
    pub deadline: Duration,
    /// Клиент для фото людей: без заголовков (ключ Кинопоиска туда не попадает), переадресации разрешены.
    pub photo_client: reqwest::Client,
    /// Адрес исходного фото с `{id}` вместо номера человека; в работе — `PHOTO_SOURCE`, в тестах — мок.
    pub photo_source: String,
    /// Не больше `FIT_JOBS` одновременных обработок фото (разбор и запись картинки — память и процессор).
    pub fit_slots: Arc<tokio::sync::Semaphore>,
    /// Настройки со страницы: главнее переменных окружения.
    pub settings: Arc<SettingsStore>,
    /// Вход на страницу: пользователь, сессии, пауза после неудач.
    pub auth: Arc<Auth>,
    /// Предупреждения, собранные при запуске (страница показывает их в обзоре).
    pub startup_warnings: Arc<Vec<String>>,
    /// Фото людей из TMDB; `None` — ключа TMDB нет: фото только с Кинопоиска, в TMDB и Викиданные запросов нет.
    pub tmdb: Option<Arc<TmdbClient>>,
    /// Поиск лиц на фото актёров; `None` — обрезки по лицу нет (в тестах — пока её не попросили).
    pub faces: Option<Arc<FaceFinder>>,
    /// «Подмены»: какие части карточек пришли не с карточки Кинопоиска.
    pub substitutes: Arc<SubstituteStore>,
    /// Проверка обложек Кинопоиска: настоящая или заглушка (ключ TMDB не нужен).
    pub posters: Arc<PosterCheck>,
}

/// Кэши на диске разом: ответы Кинопоиска, ответы TMDB и найденные лица (двух последних может не быть).
/// Обход папок — работа с диском: вызывать из `spawn_blocking`.
#[derive(Clone)]
pub struct Caches {
    kp: Arc<KpClient>,
    tmdb: Option<Arc<TmdbClient>>,
    faces: Option<Arc<FaceFinder>>,
}

impl Caches {
    pub fn of(st: &AppState) -> Self {
        Caches { kp: st.kp.clone(), tmdb: st.tmdb.clone(), faces: st.faces.clone() }
    }

    fn all(&self) -> impl Iterator<Item = &DiskCache> {
        std::iter::once(self.kp.cache()).chain(self.tmdb.as_deref().map(TmdbClient::cache)).chain(self.faces.as_deref().map(FaceFinder::cache))
    }

    /// Записей и байтов во всех вместе; каждый считается не чаще раза в 30 с.
    pub fn stats(&self) -> CacheStats {
        self.all().map(DiskCache::stats_remembered).fold(CacheStats { entries: 0, bytes: 0 }, |a, s| CacheStats { entries: a.entries + s.entries, bytes: a.bytes + s.bytes })
    }

    /// Очищает все; первая ошибка — в ответе (остальные кэши всё равно очищаются).
    pub fn clear(&self) -> std::io::Result<()> {
        let mut first = Ok(());
        for cache in self.all() {
            if let (Err(e), Ok(())) = (cache.clear(), &first) {
                first = Err(e);
            }
        }
        first
    }
}

/// Сколько фото обрабатывается одновременно.
pub const FIT_JOBS: usize = 4;

/// Исходное фото человека на Кинопоиске: номер подставляется в шаблон.
pub const PHOTO_SOURCE: &str = "https://st.kp.yandex.net/images/actor_iphone/iphone360_{id}.jpg";

/// Клиент для фото: без заголовков по умолчанию, не больше 5 переадресаций, подключение 5 с, всё вместе 10 с.
pub fn photo_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(5))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .expect("клиент для фото")
}

/// Слой на адреса Plex (`/movie…`, `/tv…`): запрос с заголовком `Origin` отклоняется до всякой работы — без записи
/// в журнал и без обращения к Кинопоиску. Plex `Origin` не шлёт; шлёт его браузер, когда чужая страница пытается
/// позвонить на адрес в домашней сети (в том числе обычным `POST`), чтобы тратить суточный лимит Кинопоиска и
/// засорять журнал. Своя страница в эти адреса не звонит. Вне слоя остаются `/healthz` и `GET /img/…`: картинки
/// берут клиенты Plex и теги `<img>` самой страницы, а простая загрузка картинки `Origin` не присылает.
async fn refuse_foreign_origin(req: Request, next: Next) -> Response {
    if req.headers().contains_key(header::ORIGIN) {
        return (StatusCode::FORBIDDEN, "Запрос с чужой страницы отклонён").into_response();
    }
    next.run(req).await
}

pub fn build_app(state: AppState) -> Router {
    // адреса, которые зовёт Plex: открыты без входа, поэтому за слоем против чужих страниц
    let plex = Router::new()
        .route("/movie", get(movie::definition))
        .route("/movie/library/metadata/matches", post(movie::matches))
        .route("/movie/library/metadata/{rating_key}", get(movie::metadata))
        .route("/movie/library/metadata/{rating_key}/images", get(movie::images))
        .route("/tv", get(tv::definition))
        .route("/tv/library/metadata/matches", post(tv::matches))
        .route("/tv/library/metadata/{rating_key}", get(tv::metadata))
        .route("/tv/library/metadata/{rating_key}/children", get(tv::children))
        .route("/tv/library/metadata/{rating_key}/grandchildren", get(tv::grandchildren))
        .route("/tv/library/metadata/{rating_key}/extras", get(tv::extras))
        .route("/tv/library/metadata/{rating_key}/images", get(tv::images))
        .route_layer(axum::middleware::from_fn(refuse_foreign_origin));
    Router::new()
        .merge(plex)
        .route("/", get(site::index))
        .route("/api/status", get(site::status))
        .route("/api/journal", get(site::journal))
        .route("/healthz", get(site::healthz))
        .route("/login", get(auth::login_page))
        .route("/assets/app.css", get(site::app_css))
        .route("/assets/app.js", get(site::app_js))
        .route("/assets/login.js", get(site::login_js))
        .route("/assets/fonts/inter-cyrillic.woff2", get(site::font_cyrillic))
        .route("/assets/fonts/inter-latin.woff2", get(site::font_latin))
        .route("/assets/fonts/OFL-Inter.txt", get(site::font_license))
        .route("/api/auth/state", get(auth::state))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/password", post(auth::password))
        .route("/api/overview", get(overview::overview))
        .route("/api/attention/hide", post(overview::hide))
        .route("/api/attention/unhide-all", post(overview::unhide_all))
        .route("/api/journal/search", get(journal::search))
        .route("/api/journal/export", get(journal::export))
        .route("/api/check", post(check::check))
        .route("/api/cache/clear", post(settings::cache_clear))
        .route("/api/cache/forget", post(settings::cache_forget))
        .route("/api/substitutes", get(substitutes::list))
        .route("/api/settings", get(settings::get))
        .route("/api/settings/key", post(settings::set_key))
        .route("/api/settings/key/{slot}", delete(settings::delete_key))
        .route("/api/settings/cards", post(settings::set_cards))
        .route("/img/person/{file}", get(img::person))
        // закрыто по умолчанию; открыты `/login`, `/healthz`, `/movie…`, `/tv…`, `/img/…`, `/assets/…` и два маршрута входа
        .layer(axum::middleware::from_fn_with_state(state.clone(), auth::require_session))
        // самый внешний слой: имя в `Host` проверяется раньше сессии и раньше осмотра файла сброса
        .layer(axum::middleware::from_fn_with_state(state.clone(), auth::check_host))
        .with_state(state)
}
