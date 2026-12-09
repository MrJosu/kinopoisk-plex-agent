//! Вход на страницу: страница входа, состояние входа, вход, выход, смена логина и пароля.
//! Слой проверки сессии: закрыто всё, что не названо открытым. Открыты `/login`, `/healthz`, `/movie…`, `/tv…`,
//! `/img/…`, `/assets/…` и два маршрута входа (`GET /api/auth/state`, `POST /api/auth/login`).
//! Страница отвечает только по домашним и разрешённым именам (заголовок `Host`): слой `check_host`, он стоит раньше сессии.
//! Файл сброса входа (`reset-login`) смотрится в начале `GET /login`, `GET /api/auth/state` и `POST /api/auth/login`.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Request, State};
use axum::Extension;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::AppState;
use crate::config::{host_name, Config};
use crate::auth::{cookie_header, token_from_cookies, AuthError, SESSION_TTL, UNKNOWN_CLIENT};

const LOGIN_PAGE: &str = include_str!("../page/login.html");

/// Токен сессии из cookie запроса.
fn request_token(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::COOKIE).and_then(|v| v.to_str().ok()).and_then(token_from_cookies)
}

fn with_cookie(mut resp: Response, cookie: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(cookie) {
        resp.headers_mut().append(header::SET_COOKIE, v);
    }
    resp
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        let status = match &self {
            AuthError::BadCredentials => StatusCode::UNAUTHORIZED,
            AuthError::WrongOldPassword => StatusCode::BAD_REQUEST,
            AuthError::TooManyAttempts(_) => StatusCode::TOO_MANY_REQUESTS,
            AuthError::WeakPassword | AuthError::DefaultPassword | AuthError::BadUser => StatusCode::BAD_REQUEST,
            AuthError::PresetInContainer => StatusCode::CONFLICT,
            AuthError::SaveFailed(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let mut resp = (status, Json(json!({ "error": self.to_string() }))).into_response();
        if let AuthError::TooManyAttempts(left) = &self {
            let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0);
            resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        resp
    }
}

/// Адреса, которые зовёт Plex, и проверка живости: ни имя в `Host`, ни сессия их не касаются. Совпадение по целому
/// отрезку пути: `/movieX` и `/tvshow` сюда не входят. Этим же решается, что остальное — страница.
fn is_plex_path(path: &str) -> bool {
    let under = |root: &str| path == root || path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'));
    path == "/healthz" || under("/movie") || under("/tv") || path.starts_with("/img/")
}

/// Нужна ли сессия этому запросу. Закрыто всё, что не названо открытым: `/login`, `/healthz`, маршруты Plex
/// (`/movie…`, `/tv…`), картинки (`/img/…`), статика (`/assets/…`) и два маршрута входа.
fn needs_session(method: &Method, path: &str) -> bool {
    if is_plex_path(path) || path == "/login" || path.starts_with("/assets/") {
        return false;
    }
    !matches!((method, path), (&Method::GET, "/api/auth/state") | (&Method::POST, "/api/auth/login"))
}

/// Окончания имён, которые считаются домашними (локальная сеть).
const HOME_SUFFIXES: [&str; 6] = [".local", ".lan", ".home", ".internal", ".localhost", ".home.arpa"];

/// Годится ли имя (уже разобранное: без порта, строчными) для страницы: адрес любого диапазона (подмене DNS нужно
/// имя, а не адрес), `localhost`, имя без точки, домашнее окончание, хост из `KP_PUBLIC_URL` или из `KP_ALLOWED_HOSTS`.
fn name_allowed(name: &str, cfg: &Config) -> bool {
    name.parse::<std::net::IpAddr>().is_ok()
        || name == "localhost"
        || !name.contains('.')
        || HOME_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
        || cfg.public_url.as_deref().and_then(host_name).is_some_and(|public| public == name)
        || cfg.allowed_hosts.iter().any(|allowed| allowed == name)
}

/// Принимает ли страница заголовок `Host` с таким значением (порт, скобки IPv6, регистр и точка в конце не мешают).
pub fn host_allowed(host: &str, cfg: &Config) -> bool {
    host_name(host).is_some_and(|name| name_allowed(&name, cfg))
}

/// Ответ на отказ: JSON `{"error": …}` для `/api/…`, текст для остального (никогда не HTML).
fn refusal(api: bool, status: StatusCode, message: &str) -> Response {
    let mut resp = if api {
        (status, Json(json!({ "error": message }))).into_response()
    } else {
        (status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], message.to_string()).into_response()
    };
    if api {
        resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    resp
}

/// Слой проверки имени в `Host`: стоит раньше проверки сессии и осмотра файла сброса. Страница (всё, кроме адресов
/// Plex и `/healthz`) отвечает только по домашним и разрешённым именам; нет заголовка или его не разобрать — 400,
/// чужое имя — 403 (в тексте только само имя, не длиннее 100 знаков).
pub async fn check_host(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if is_plex_path(path) {
        return next.run(req).await;
    }
    let api = path == "/api" || path.starts_with("/api/");
    let Some(raw) = req.headers().get(header::HOST) else {
        return refusal(api, StatusCode::BAD_REQUEST, "В запросе нет заголовка Host");
    };
    let Some(name) = raw.to_str().ok().and_then(host_name) else {
        return refusal(api, StatusCode::BAD_REQUEST, "Заголовок Host не разобрать");
    };
    if name_allowed(&name, &st.cfg) {
        return next.run(req).await;
    }
    let shown: String = name.chars().take(100).collect();
    refusal(
        api,
        StatusCode::FORBIDDEN,
        &format!("Страница открыта по имени {shown}, которого нет в разрешённых. Добавьте его в переменную KP_ALLOWED_HOSTS в настройках контейнера"),
    )
}

/// Слой проверки сессии. `/api/…` без сессии — 401, всё остальное закрытое — на `/login`.
pub async fn require_session(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let api = path == "/api" || path.starts_with("/api/");
    let mut resp = if !needs_session(req.method(), path) || request_token(req.headers()).is_some_and(|t| st.auth.valid(t)) {
        next.run(req).await
    } else if api {
        (StatusCode::UNAUTHORIZED, Json(json!({ "error": "нужен вход" }))).into_response()
    } else {
        Redirect::to("/login").into_response()
    };
    // ответы страницы (состояние, ключ, журнал) не оседают ни в браузере, ни в промежуточных кэшах
    if api {
        resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    resp
}

/// Страница входа: что под формой написать, решает сама страница по `/api/auth/state`.
pub async fn login_page(State(st): State<AppState>) -> Response {
    st.auth.reset_queued().await;
    crate::routes::site::html_page(LOGIN_PAGE)
}

pub async fn state(State(st): State<AppState>, headers: HeaderMap) -> Json<Value> {
    st.auth.reset_queued().await;
    let logged_in = request_token(&headers).is_some_and(|t| st.auth.valid(t));
    Json(json!({
        // вход по умолчанию (admin / admin): страница просит его сменить
        "default": st.auth.is_default(),
        "loggedIn": logged_in,
        "user": if logged_in { Some(st.auth.user()) } else { None },
        "preset": st.auth.is_preset(),
        // файл настроек был негоден и отложен, и вход так и остался по умолчанию: страница входа говорит, почему он снова
        // admin / admin. Задан свой логин или логин из настроек контейнера — этот текст уже неправда
        "settingsReset": st.settings.was_set_aside() && st.auth.is_default(),
    }))
}

#[derive(Deserialize)]
pub struct Credentials {
    user: String,
    password: String,
}

#[derive(Deserialize)]
pub struct PasswordChange {
    old: String,
    new: String,
    /// Новый логин; без него логин остаётся.
    user: Option<String>,
}

/// Хеширование занимает десятки миллисекунд процессора: считаем не на потоке, который обслуживает сеть.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, AuthError> + Send + 'static) -> Result<T, AuthError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err(AuthError::SaveFailed("внутренняя ошибка".to_string())))
}

fn logged_in(token: &str) -> Response {
    with_cookie(Json(json!({ "ok": true })).into_response(), &cookie_header(token, SESSION_TTL.as_secs()))
}

/// Адрес клиента (без порта); нет адреса — общая корзина «неизвестный».
fn client_key(peer: Option<Extension<ConnectInfo<SocketAddr>>>) -> String {
    peer.map_or_else(|| UNKNOWN_CLIENT.to_string(), |Extension(ConnectInfo(addr))| addr.ip().to_string())
}

pub async fn login(
    State(st): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(body): Json<Credentials>,
) -> Result<Response, AuthError> {
    st.auth.reset_queued().await;
    let client = client_key(peer);
    // проверки пароля идут по одной: пауза видит все прежние неудачи
    let turn = st.auth.exclusive().await;
    let auth = st.auth.clone();
    let token = blocking(move || {
        let _turn = turn; // место в очереди принадлежит самой работе: брошенный запрос его не освобождает
        auth.login(&client, &body.user, &body.password)
    })
    .await?;
    Ok(logged_in(&token))
}

pub async fn logout(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = request_token(&headers) {
        st.auth.logout(token);
    }
    with_cookie(Json(json!({ "ok": true })).into_response(), &cookie_header("", 0))
}

pub async fn password(
    State(st): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(body): Json<PasswordChange>,
) -> Result<Response, AuthError> {
    let client = client_key(peer);
    let turn = st.auth.exclusive().await;
    let auth = st.auth.clone();
    let token = blocking(move || {
        let _turn = turn; // место в очереди принадлежит самой работе: брошенный запрос его не освобождает
        auth.change_login(&client, &body.old, body.user.as_deref(), &body.new)
    })
    .await?;
    Ok(logged_in(&token))
}
