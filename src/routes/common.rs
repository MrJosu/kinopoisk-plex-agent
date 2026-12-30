//! Общее для маршрутов `/movie` и `/tv`: ошибки, журнал, срок ответа, терпимое чтение тела запроса, правило сбоев
//! частей карточки, элементы ответа сопоставления, картинки.

use std::collections::HashMap;
use std::future::Future;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};

use crate::app::AppState;
use crate::config::PersonPhotos;
use crate::journal::{Class, Entry, Kind as What, Naming};
use crate::kp::client::{Fetched, ImageKind, KpError};
use crate::kp::model::{ImageItem, SearchFilm};
use crate::map::images::{good_url, movie_images};
use crate::face::Crop;
use crate::map::{face_sources, shown_staff, CardArt, MapOptions, PersonThumbs};
use crate::kp::model::{Film, StaffEntry};
use crate::poster::{usual_address, Poster};
use crate::substitutes::{BackgroundSource, CardSource, PosterSource, Record as SubRecord, TitleType};
use crate::tmdb::{PersonRef, TitleArt, TitleKind, TitleRef};
use crate::matching::{find, find_by_title, Kind, MatchHint, MatchResult, Via};
use crate::plex::types::{container, Image, Metadata};

const TOO_LONG: &str = "Кинопоиск не отвечает слишком долго";

pub(crate) fn error(code: StatusCode, text: &str) -> Response {
    (code, Json(json!({ "error": text }))).into_response()
}

/// Кинопоиск недоступен и в кэше пусто: 503 с причиной словами.
pub(crate) fn unavailable(e: &KpError) -> Response {
    error(StatusCode::SERVICE_UNAVAILABLE, &e.to_string())
}

pub(crate) fn options(st: &AppState) -> MapOptions {
    let eff = st.settings.effective(&st.cfg);
    let person_photos = match (eff.person_photos, &st.cfg.public_url) {
        (PersonPhotos::Proxy, _) => PersonThumbs::Proxy(st.cfg.image_proxy.clone()),
        (PersonPhotos::Full, _) => PersonThumbs::Proxy(crate::config::FULL_IMAGE_PROXY.to_string()),
        (PersonPhotos::Own, Some(base)) => PersonThumbs::Own(base.clone()),
        // `own` без общедоступного адреса: из переменных его уже заменил на `proxy` Config::from_env, а выбранное на
        // странице могло остаться после того, как адрес убрали. Plex получает рабочие фото через сервис картинок
        (PersonPhotos::Own, None) => PersonThumbs::Proxy(st.cfg.image_proxy.clone()),
        (PersonPhotos::Original, _) => PersonThumbs::Original,
    };
    MapOptions { summary_ratings: eff.summary_ratings, foreign_original: eff.foreign_original, person_photos, ..Default::default() }
}

/// Фото людей из TMDB для карточки фильма или сериала: номер человека на Кинопоиске → `profile_path`. Пусто, если ключа
/// TMDB нет или «Фото из TMDB» выключено. Ищутся те, кого карточка покажет (`shown_staff`); ждём не дольше срока
/// клиента TMDB (4 с), остальное поиск доделает без нас. После отказа ключа (пауза) — только то, что в кэше.
pub(crate) async fn tmdb_photos(st: &AppState, film: &Film, staff: &[StaffEntry]) -> HashMap<i64, String> {
    let Some(tmdb) = &st.tmdb else { return HashMap::new() };
    if !st.settings.effective(&st.cfg).tmdb_photos {
        return HashMap::new();
    }
    let name = |n: &Option<String>| n.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
    let people: Vec<PersonRef> = shown_staff(staff)
        .into_iter()
        .filter_map(|s| Some(PersonRef { kp_id: s.staff_id.filter(|id| *id > 0)?, name_ru: name(&s.name_ru), name_en: name(&s.name_en) }))
        .collect();
    if people.is_empty() {
        return HashMap::new();
    }
    let imdb = film.imdb_id.as_deref().map(str::trim).filter(|i| i.starts_with("tt")).map(str::to_string);
    tmdb.photos_for_card(film.kinopoisk_id, imdb, people).await
}

/// Обрезка по лицу возможна: поиск лиц есть, а фото людей идут через сервис картинок по умолчанию («лицо крупнее»,
/// `KP_IMAGE_PROXY` не задан). В режимах `full`, `own`, `original` и со своим шаблоном — нет.
pub(crate) fn face_crop_possible(st: &AppState) -> bool {
    st.faces.is_some() && matches!(options(st).person_photos, PersonThumbs::Proxy(t) if t == crate::config::DEFAULT_IMAGE_PROXY)
}

/// Фото людей: сначала фото TMDB, затем прямоугольники лиц на фото первых актёров (TMDB, где оно есть, иначе
/// Кинопоиск). Вместе — не дольше общего срока поиска лиц (5 с) от `started`.
async fn people_photos(st: &AppState, film: &Film, staff: &[StaffEntry], started: Instant) -> (HashMap<i64, String>, HashMap<String, Crop>) {
    let tmdb = tmdb_photos(st, film, staff).await;
    let crops = face_crops(st, film.kinopoisk_id, staff, &tmdb, started).await;
    (tmdb, crops)
}

/// Прямоугольники лиц на фото первых актёров (фото TMDB из `photos`, где оно есть, иначе Кинопоиска) — когда обрезка по
/// лицу возможна и включена; не дольше общего срока от `started`. `card` — номер для «поиск уже идёт».
pub(crate) async fn face_crops(st: &AppState, card: i64, staff: &[StaffEntry], photos: &HashMap<i64, String>, started: Instant) -> HashMap<String, Crop> {
    let Some(faces) = &st.faces else { return HashMap::new() };
    if !face_crop_possible(st) || !st.settings.effective(&st.cfg).face_crop {
        return HashMap::new();
    }
    let urls = face_sources(staff, photos);
    if urls.is_empty() { HashMap::new() } else { faces.crops_for_card(card, urls, started).await }
}

/// Сколько карточка ждёт фон и обложку на замену (вместе с фото людей — тот же общий срок).
const ART_BUDGET: Duration = crate::face::BUDGET;

/// Что Кинопоиск знает о названии — для поиска его на TMDB.
fn title_ref(st: &AppState, film: &Film, kind: TitleKind) -> TitleRef {
    let text = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let known = match kind {
        TitleKind::Movie => crate::map::dates::known_year(film.year),
        TitleKind::Tv => crate::map::tv::show_year(film),
    };
    // года у Кинопоиска ещё нет — ищем с годом из имени папки
    let year = known.or_else(|| st.kp.hint_year(film.kinopoisk_id));
    TitleRef {
        kp_id: film.kinopoisk_id,
        imdb: text(&film.imdb_id).filter(|i| i.starts_with("tt")),
        title_ru: text(&film.name_ru),
        title_original: text(&film.name_original).or_else(|| text(&film.name_en)),
        year,
        hinted: known.is_none() && year.is_some(),
    }
}

/// Замены обложки и фона. Фон: обложка-фон Кинопоиска есть — ничего не ищем; иначе фон TMDB; иначе первый кадр
/// Кинопоиска (один запрос к Кинопоиску, ответ — из его кэша). Обложка: адрес в карточке Кинопоиска проверяется только с
/// ключом TMDB и включёнными «Фонами и обложками из TMDB» — заглушка заменяется обложкой TMDB, если она есть. Адреса в
/// карточке нет — проверяется обычный адрес обложки (и без ключа TMDB): настоящая картинка — она и есть обложка, иначе
/// обложка TMDB. Сбой любого шага — замены нет.
async fn card_art(st: &AppState, kind: TitleKind, film: &Film) -> CardArt {
    let eff = st.settings.effective(&st.cfg);
    let tmdb = st.tmdb.as_ref().filter(|_| eff.tmdb_art);
    let has_cover = good_url(film.cover_url.as_deref()).is_some();
    let id = film.kinopoisk_id;
    let mut art = CardArt::default();
    let no_poster = match good_url(film.poster_url.as_deref()) {
        Some(url) => tmdb.is_some() && st.posters.check(st.kp.cache(), id, url).await == Poster::Placeholder,
        None => {
            let url = usual_address(&st.cfg.kp_base, id);
            let real = st.posters.check(st.kp.cache(), id, &url).await == Poster::Real;
            art.poster = real.then_some(url);
            !real
        }
    };
    let found = match tmdb {
        Some(tmdb) if !has_cover || no_poster => tmdb.title_art(kind, &title_ref(st, film, kind)).await.unwrap_or_default(),
        _ => TitleArt::default(),
    };
    if no_poster {
        art.poster = found.poster.map(|p| format!("{}{p}", crate::config::TMDB_POSTER_BASE));
    }
    if !has_cover {
        art.background = found.backdrop.map(|p| format!("{}{p}", crate::config::TMDB_BACKDROP_BASE));
        if art.background.is_none() && eff.kp_stills {
            if let Ok(stills) = st.kp.images(film.kinopoisk_id, ImageKind::Still).await {
                art.background = stills.value.iter().find_map(|i| good_url(i.image_url.as_deref())).map(str::to_string);
            }
        }
    }
    art
}

/// Всё, что карточка фильма или сериала для Plex берёт помимо Кинопоиска («Проверка» этого не ищет): фото людей
/// (TMDB и лица) и замены обложки и фона — одновременно, не дольше общего срока (5 с). Замены ищутся отдельной
/// задачей: не дождались — она доделывает работу и наполняет кэши, а карточка в этот раз остаётся без замен.
pub(crate) async fn card_extras(st: &AppState, kind: TitleKind, film: &Film, staff: &[StaffEntry], opt: &mut MapOptions) {
    let started = Instant::now();
    let art = {
        let (st, film) = (st.clone(), film.clone());
        tokio::spawn(async move { card_art(&st, kind, &film).await })
    };
    let art = async { tokio::time::timeout(ART_BUDGET, art).await.ok().and_then(Result::ok).unwrap_or_default() };
    let ((tmdb, crops), art) = tokio::join!(people_photos(st, film, staff, started), art);
    opt.tmdb_photos = tmdb;
    opt.face_crops = crops;
    opt.art = art;
}

/// Записывает в «Подмены», откуда части собранной карточки фильма или сериала, и отдаёт их словами для журнала (подмен нет —
/// `None`). Обложка и фон из TMDB узнаются по адресу; фон Кинопоиска — это его обложка-фон `kp_cover`, другой фон у
/// карточки Кинопоиска — кадр. Фото людей из TMDB — у кого адрес фото ведёт на TMDB (в любом режиме фото).
pub(crate) fn note_substitutes(st: &AppState, md: &Metadata, kind: TitleType, card: CardSource, kp_cover: Option<&str>) -> Option<String> {
    let tmdb = |url: &str| url.starts_with("https://image.tmdb.org/");
    let poster = match md.thumb.as_deref() {
        None => PosterSource::None,
        Some(u) if tmdb(u) => PosterSource::Tmdb,
        Some(_) => PosterSource::Kinopoisk,
    };
    let background = match md.art.as_deref() {
        None => BackgroundSource::None,
        Some(u) if tmdb(u) => BackgroundSource::Tmdb,
        Some(u) if card == CardSource::Tmdb || Some(u) == kp_cover => BackgroundSource::Kinopoisk,
        Some(_) => BackgroundSource::Still,
    };
    let people: Vec<&crate::plex::types::Person> = md.role.iter().chain(&md.director).chain(&md.writer).chain(&md.producer).collect();
    let record = SubRecord {
        key: md.rating_key.clone(),
        kind,
        title: md.title.clone(),
        year: md.year,
        card,
        poster,
        background,
        photos_tmdb: people.iter().filter(|p| p.thumb.as_deref().is_some_and(|t| t.contains("image.tmdb.org"))).count(),
        photos_total: people.len(),
        ts: chrono::Utc::now().timestamp(),
    };
    let summary = record.summary();
    st.substitutes.record(record);
    summary
}

/// Итог карточки для журнала с подменами, если они есть: «… · подмены: обложка — TMDB».
pub(crate) fn with_substitutes(outcome: String, summary: Option<String>) -> String {
    match summary {
        Some(s) => format!("{outcome} · подмены: {s}"),
        None => outcome,
    }
}

/// Итог запроса для журнала: класс, текст и то, что известно о найденном.
pub(crate) struct Outcome {
    class: Class,
    text: String,
    kp_id: Option<i64>,
    title: Option<String>,
    via: Option<String>,
    naming: Option<Naming>,
    tmdb: bool,
}

impl Outcome {
    fn new(class: Class, text: impl Into<String>) -> Self {
        Outcome { class, text: text.into(), kp_id: None, title: None, via: None, naming: None, tmdb: false }
    }

    /// Plex получил запись или список.
    pub(crate) fn found(text: impl Into<String>) -> Self {
        Self::new(Class::Found, text)
    }

    /// Сопоставление ничего не дало или не смогло выбрать.
    pub(crate) fn not_found(text: impl Into<String>) -> Self {
        Self::new(Class::NotFound, text)
    }

    /// Сбой: текст начинается с «ошибка: ».
    pub(crate) fn error(text: impl Into<String>) -> Self {
        Self::new(Class::Error, text)
    }

    /// Не итог поиска (описание провайдера).
    pub(crate) fn info(text: impl Into<String>) -> Self {
        Self::new(Class::Info, text)
    }

    pub(crate) fn id(mut self, id: i64) -> Self {
        self.kp_id = Some(id);
        self
    }

    pub(crate) fn title(mut self, title: &str) -> Self {
        self.title = Some(title.to_string());
        self
    }

    pub(crate) fn via(mut self, via: &str) -> Self {
        self.via = Some(via.to_string());
        self
    }

    /// Ответ собран из TMDB (названия на Кинопоиске нет).
    pub(crate) fn tmdb(mut self) -> Self {
        self.tmdb = true;
        self
    }

    /// Что известно об имени файла серии (сопоставление сезона): путь и неверно ли его прочитает Plex.
    pub(crate) fn naming(mut self, misread: bool, file: &str) -> Self {
        self.naming = Some(Naming { misread, file: Some(file.to_string()) });
        self
    }
}

pub(crate) fn record(st: &AppState, what: What, hint: &str, t0: Instant, from_cache: bool, outcome: Outcome) {
    let mut e = Entry::now(what, outcome.class, hint, &outcome.text, from_cache, t0.elapsed().as_millis() as u64);
    e.kp_id = outcome.kp_id;
    e.title = outcome.title;
    e.via = outcome.via;
    e.naming = outcome.naming;
    e.tmdb = outcome.tmdb;
    st.journal.record(e);
}

/// Вся работа обработчика — не дольше срока из состояния: Plex ждёт ответа не бесконечно. Срок вышел — 503 и запись
/// в журнале, незаконченные запросы к Кинопоиску бросаются.
pub(crate) async fn within(st: &AppState, what: What, hint: &str, t0: Instant, work: impl Future<Output = Response>) -> Response {
    match tokio::time::timeout(st.deadline, work).await {
        Ok(resp) => resp,
        Err(_) => {
            record(st, what, hint, t0, false, Outcome::error(format!("ошибка: {TOO_LONG}")));
            error(StatusCode::SERVICE_UNAVAILABLE, TOO_LONG)
        }
    }
}

pub(crate) fn via_text(v: Via) -> &'static str {
    match v {
        Via::OwnGuid => "по сохранённому GUID",
        Via::PathId => "по kp-ID в пути",
        Via::Imdb => "по IMDb",
        Via::TitleId => "по номеру в строке поиска",
        Via::Title => "по названию",
    }
}

/// Способ, когда kp-ID из пути устарел (Кинопоиск ответил «нет такого ID») и фильм нашёлся по названию и году.
pub(crate) fn stale_path_via(old: i64, new: i64) -> String {
    format!("по названию: kp-ID из пути устарел (kp-{old} → kp-{new})")
}

/// Единое место замены устаревшего номера из пути (сопоставление фильма, сопоставление сезона, проверка на странице).
/// `first` — результат загрузки по номеру `id`, `load` — та же загрузка по другому номеру. Замена — только для номера из
/// пути (`Via::PathId`), у которого карточки нет (`NotFound`): тот же обычный поиск по названию и году из подсказки, как
/// если бы номера в пути не было, с теми же правилами уверенного совпадения. Нашёлся другой номер — загружается он, и
/// дальше всё (ответ, журнал) относится к нему, что бы он ни ответил, кроме «нет такого ID»: тогда остаётся то, что было
/// («карточки на Кинопоиске нет» про старый номер). Сбой поиска — `Err`, как у обычного поиска по названию.
/// Возвращает номер, о котором идёт речь, результат его загрузки и (старый, новый), если замена состоялась.
pub(crate) async fn retry_on_dead_path_id<T, F, Fut>(
    st: &AppState,
    hint: &MatchHint,
    kind: Kind,
    id: i64,
    via: Via,
    first: Result<T, CardError>,
    load: F,
) -> Result<(i64, Result<T, CardError>, Option<(i64, i64)>), KpError>
where
    F: FnOnce(i64) -> Fut,
    Fut: Future<Output = Result<T, CardError>>,
{
    if via != Via::PathId || !matches!(first, Err(CardError::NoCard(KpError::NotFound))) {
        return Ok((id, first, None));
    }
    let new = match find_by_title(&st.kp, hint, kind).await {
        Ok(Some(new)) if new != id => new,
        Ok(_) | Err(KpError::NoKey | KpError::NotFound) => return Ok((id, first, None)),
        Err(e) => return Err(e),
    };
    let second = load(new).await;
    if matches!(second, Err(CardError::NoCard(KpError::NotFound))) {
        return Ok((id, first, None));
    }
    Ok((new, second, Some((id, new))))
}

// ---- разбор запроса сопоставления ----

pub(crate) fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

pub(crate) fn as_flag(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(s.trim().to_lowercase().as_str(), "1" | "true"),
        other => as_i64(other).is_some_and(|n| n != 0),
    }
}

pub(crate) fn as_text(v: Option<&Value>) -> Option<String> {
    v?.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Тело запроса — JSON-объект; иначе `None`.
pub(crate) fn parse_object(body: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice(body).ok()? {
        Value::Object(o) => Some(o),
        _ => None,
    }
}

/// Год из поля: число или число строкой, больше нуля.
pub(crate) fn as_year(v: Option<&Value>) -> Option<i32> {
    v.and_then(as_i64).and_then(|y| i32::try_from(y).ok()).filter(|y| *y > 0)
}

/// Для журнала: название с годом, иначе имя файла без папок.
pub(crate) fn match_hint_text(h: &MatchHint) -> String {
    match (&h.title, h.year) {
        (Some(t), Some(y)) => format!("{t} ({y})"),
        (Some(t), None) => t.clone(),
        _ => h.filename.as_deref().and_then(|f| f.rsplit(['/', '\\']).find(|p| !p.is_empty())).unwrap_or("").to_string(),
    }
}

// ---- элементы ответа сопоставления ----

/// Запись ответа сопоставления: вид, ключи, название, год, постер.
pub(crate) fn match_item(kind: &str, rating_key: String, key: String, guid: String, title: String, year: Option<i32>, poster: Option<&str>) -> Metadata {
    let thumb = good_url(poster).map(str::to_string);
    Metadata {
        kind: kind.into(),
        rating_key,
        key,
        guid,
        title,
        year,
        image: thumb.iter().map(|u| Image { r#type: "coverPoster".into(), url: u.clone() }).collect(),
        thumb,
        ..Default::default()
    }
}

/// Название варианта из поиска: русское, английское, оригинальное; нет ни одного — подстановка.
pub(crate) fn candidate_title(c: &SearchFilm, fallback: String) -> String {
    [&c.name_ru, &c.name_en, &c.name_original]
        .into_iter()
        .filter_map(|n| n.as_deref().map(str::trim).filter(|n| !n.is_empty()))
        .next()
        .map(str::to_string)
        .unwrap_or(fallback)
}

/// Пустой ответ сопоставления с записью в журнале.
pub(crate) fn empty_match(st: &AppState, provider: &str, what: What, hint: &str, t0: Instant, outcome: Outcome) -> Response {
    record(st, what, hint, t0, false, outcome);
    Json(container(provider, Vec::new())).into_response()
}

/// Начало любого сопоставления: нет ключа — пустой ответ сразу; поиск (`find`): «не найдено» — пустой ответ, иной
/// сбой — 503. Готовый ответ (с записью в журнале) — в `Err`.
pub(crate) async fn find_or_answer(
    st: &AppState,
    provider: &str,
    what: What,
    hint_text: &str,
    t0: Instant,
    hint: &MatchHint,
    kind: Kind,
) -> Result<MatchResult, Response> {
    if !st.kp.has_key() {
        return Err(empty_match(st, provider, what, hint_text, t0, Outcome::not_found("нет ключа Кинопоиска")));
    }
    match find(&st.kp, hint, kind).await {
        Ok(f) => Ok(f),
        // «ничего» — как пустой результат: дальше решают сопоставление и запасной путь через TMDB
        Err(KpError::NotFound) => Ok(MatchResult::default()),
        Err(KpError::NoKey) => Err(empty_match(st, provider, what, hint_text, t0, Outcome::not_found("не нашёл"))),
        Err(e) => {
            record(st, what, hint_text, t0, false, Outcome::error(format!("ошибка: {e}")));
            Err(unavailable(&e))
        }
    }
}

/// Ответ сопоставления «лучший и варианты»: карточка лучшего (первым), за ней варианты поиска без повторов. Журнал и
/// ошибки — общие для фильмов и сериалов. `key_of` — ratingKey по номеру, `item` — запись по карточке, `candidate` —
/// запись по варианту поиска (`None` — вариант не годится).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn best_and_candidates(
    st: &AppState,
    provider: &str,
    what: What,
    hint_text: &str,
    t0: Instant,
    hint: &MatchHint,
    kind: Kind,
    found: MatchResult,
    key_of: impl Fn(i64) -> String,
    item: impl Fn(&Film, &MapOptions) -> Metadata,
    candidate: impl Fn(&SearchFilm) -> Option<Metadata>,
) -> Response {
    let opt = options(st);
    let mut list = Vec::new();
    let mut from_cache = false;
    let mut best = None;
    let mut best_id = None;
    if let Some((id, via)) = found.best {
        let first = st.kp.film(id).await.map_err(CardError::NoCard);
        // номер из пути устарел: ищем по названию и году; для номера из GUID Plex и для введённого руками этого нет
        let film = |n: i64| async move { st.kp.film(n).await.map_err(CardError::NoCard) };
        let (id, card, replaced) = match retry_on_dead_path_id(st, hint, kind, id, via, first, film).await {
            Ok(x) => x,
            Err(e) => {
                record(st, what, hint_text, t0, false, Outcome::error(format!("ошибка: {e}")));
                return unavailable(&e);
            }
        };
        let how = replaced.map_or_else(|| via_text(via).to_string(), |(old, new)| stale_path_via(old, new));
        match card {
            Ok(f) => {
                from_cache = f.from_cache;
                st.kp.remember_hint_year(id, hint.year);
                let it = item(&f.value, &opt);
                best = Some(Outcome::found(format!("{} «{}» ({how})", key_of(id), it.title)).id(id).title(&it.title).via(&how));
                list.push(it);
                best_id = Some(id);
            }
            Err(CardError::NoCard(KpError::NotFound | KpError::NoKey)) => {
                best = Some(Outcome::not_found(format!("{}: карточки на Кинопоиске нет", key_of(id))).id(id))
            }
            Err(e) => {
                record(st, what, hint_text, t0, false, Outcome::error(format!("ошибка: {}", e.text())).id(id));
                return error(e.status(), &e.text());
            }
        }
    }
    list.extend(found.candidates.iter().filter(|c| Some(c.id) != best_id).filter_map(candidate));
    // Кинопоиск не дал ничего: карточка из TMDB (запасной путь); при ручном поиске варианты TMDB — после вариантов Кинопоиска
    if list.is_empty() {
        if let Some((item, outcome)) = super::tmdb::auto_match(st, hint, kind).await {
            list.push(item);
            best = Some(outcome);
        }
    }
    if hint.manual {
        let extra = super::tmdb::candidates(st, hint, kind, &list).await;
        list.extend(extra);
    }
    let outcome = match best {
        Some(b) if hint.manual => Outcome { text: format!("{}, вариантов в ответе: {}", b.text, list.len()), ..b },
        Some(b) => b,
        None if list.is_empty() => Outcome::not_found("не нашёл"),
        // варианты есть, а лучшего нет: Plex получил список на выбор
        None => Outcome::not_found(format!("не выбрал однозначно, вариантов: {}", list.len())),
    };
    record(st, what, hint_text, t0, from_cache, outcome);
    Json(container(provider, list)).into_response()
}

// ---- карточка ----

/// Почему карточку отдать нельзя: самой карточки нет (или она недоступна) либо не получена другая её часть.
/// Сбор карточки ничего не пишет в журнал: запись и ответ делает тот, кто спрашивал, — обработчик Plex или проверка.
#[derive(Debug)]
pub(crate) enum CardError {
    NoCard(KpError),
    /// Что не получено, словами (503).
    Parts(String),
}

impl CardError {
    /// Нет такого ID — 404, нет данных — 503.
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            CardError::NoCard(KpError::NotFound) => StatusCode::NOT_FOUND,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    pub(crate) fn text(&self) -> String {
        match self {
            CardError::NoCard(e) => e.to_string(),
            CardError::Parts(why) => why.clone(),
        }
    }
}

/// Карточку собрать не удалось: запись в журнале и ответ Plex.
pub(crate) fn fail(st: &AppState, what: What, key: &str, t0: Instant, e: &CardError) -> Response {
    record(st, what, key, t0, false, Outcome::error(format!("ошибка: {}", e.text())));
    error(e.status(), &e.text())
}

/// Карточки нет: нет такого ID — 404, нет данных — 503. Журнал дописывает сама.
pub(crate) fn no_card(st: &AppState, what: What, key: &str, t0: Instant, e: &KpError) -> Response {
    fail(st, what, key, t0, &CardError::NoCard(e.clone()))
}

/// Части карточки помимо неё самой (люди, даты, сезоны): откуда взяты, без чего карточка и что не получено вовсе.
pub(crate) struct Parts {
    pub(crate) from_cache: bool,
    pub(crate) notes: Vec<String>,
    pub(crate) failed: Vec<String>,
}

impl Parts {
    pub(crate) fn new(from_cache: bool) -> Self {
        Parts { from_cache, notes: Vec::new(), failed: Vec::new() }
    }

    /// Получена (свежая или устаревшая из кэша) — берём. Кинопоиск её не знает, у ключа кончился лимит или ключа нет —
    /// карточка без неё. Иначе (сбой сервиса или сети, кэша нет) часть не получена: пустая затёрла бы в Plex хорошую.
    pub(crate) fn take<T: Default>(&mut self, r: Result<Fetched<T>, KpError>, name: &str, without: &str) -> T {
        match r {
            Ok(x) => {
                self.from_cache &= x.from_cache;
                x.value
            }
            Err(e @ (KpError::NotFound | KpError::Status(402) | KpError::NoKey)) => {
                self.notes.push(format!("{without} ({e})"));
                T::default()
            }
            Err(e) => {
                self.failed.push(format!("{name} не получены: {e}"));
                T::default()
            }
        }
    }

    /// Что-то не получено вовсе — отказ (503).
    pub(crate) fn check(&self) -> Result<(), CardError> {
        if self.failed.is_empty() { Ok(()) } else { Err(CardError::Parts(self.failed.join("; "))) }
    }
}

// ---- картинки ----

/// Картинки фильма или сериала: карточка и списки картинок одновременно (`posters_only` — только постеры).
/// Не ответивший список пропускается. `tmdb` — фильм или сериал (не сезон): тогда после картинок Кинопоиска идут
/// обложка и фон TMDB, если они известны. Успех: (картинки, всё из кэша, что не получилось — словами или пусто).
pub(crate) async fn load_images(
    st: &AppState,
    what: What,
    key: &str,
    t0: Instant,
    id: i64,
    posters_only: bool,
    tmdb: Option<TitleKind>,
) -> Result<(Vec<Image>, bool, String), Response> {
    // номера на Кинопоиске нет, и это помнится: списки картинок не спрашиваем
    if st.kp.known_missing(id) {
        return Err(no_card(st, what, key, t0, &KpError::NotFound));
    }
    let empty = || -> Result<Fetched<Vec<ImageItem>>, KpError> { Ok(Fetched { value: Vec::new(), from_cache: true, stale: false }) };
    let (film, p, w, f, s) = if posters_only {
        let (film, p) = tokio::join!(st.kp.film(id), st.kp.images(id, ImageKind::Poster));
        (film, p, empty(), empty(), empty())
    } else {
        tokio::join!(
            st.kp.film(id),
            st.kp.images(id, ImageKind::Poster),
            st.kp.images(id, ImageKind::Wallpaper),
            st.kp.images(id, ImageKind::FanArt),
            st.kp.images(id, ImageKind::Still),
        )
    };
    let film = match film {
        Ok(f) => f,
        Err(e) => return Err(no_card(st, what, key, t0, &e)),
    };
    let mut from_cache = film.from_cache;
    let mut missing = Vec::new();
    // не ответивший список пропускается
    let mut take = |name: &str, r: Result<Fetched<Vec<ImageItem>>, KpError>| match r {
        Ok(x) => {
            from_cache &= x.from_cache;
            x.value
        }
        Err(e) => {
            missing.push(format!("{name} ({e})"));
            Vec::new()
        }
    };
    let (posters, wallpapers, fan_art, stills) = (take("постеры", p), take("обои", w), take("фан-арт", f), take("кадры", s));
    let mut imgs = movie_images(&film.value, &posters, &wallpapers, &fan_art, &stills);
    if let Some(kind) = tmdb {
        imgs.extend(tmdb_images(st, kind, &film.value).await.into_iter().filter(|i| !imgs.iter().any(|have| have.url == i.url)).collect::<Vec<_>>());
    }
    Ok((imgs, from_cache, missing.join("; ")))
}

/// Обложка и фон названия на TMDB для выбора в Plex: только с ключом TMDB и включёнными «Фонами и обложками из TMDB»,
/// из кэша или поиском — не дольше общего срока.
async fn tmdb_images(st: &AppState, kind: TitleKind, film: &Film) -> Vec<Image> {
    let Some(tmdb) = st.tmdb.as_ref().filter(|_| st.settings.effective(&st.cfg).tmdb_art) else { return Vec::new() };
    let art = tokio::time::timeout(ART_BUDGET, tmdb.title_art(kind, &title_ref(st, film, kind))).await.ok().flatten().unwrap_or_default();
    let image = |kind: &str, base: &str, path: Option<String>| path.map(|p| Image { r#type: kind.into(), url: format!("{base}{p}") });
    [image("coverPoster", crate::config::TMDB_POSTER_BASE, art.poster), image("background", crate::config::TMDB_BACKDROP_BASE, art.backdrop)].into_iter().flatten().collect()
}
