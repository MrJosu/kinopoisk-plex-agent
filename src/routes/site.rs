//! Страница состояния и два JSON-маршрута под неё. Ничего здесь не меняет состояние.

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::app::AppState;

const PAGE: &str = include_str!("../page/index.html");
const CSS: &str = include_str!("../page/app.css");
const APP_JS: &str = include_str!("../page/app.js");
const LOGIN_JS: &str = include_str!("../page/login.js");
const FONT_CYRILLIC: &[u8] = include_bytes!("../page/fonts/inter-cyrillic.woff2");
const FONT_LATIN: &[u8] = include_bytes!("../page/fonts/inter-latin.woff2");
const FONT_LICENSE: &str = include_str!("../page/fonts/OFL-Inter.txt");

/// Политика для страниц: всё своё, ни одного встроенного сценария или стиля; картинки — свои, по https и data:.
const CSP: &str = "default-src 'self'; img-src 'self' https: data:; style-src 'self'; script-src 'self'; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// Страница (`/`, `/login`): HTML с охранными заголовками; страница меняется вместе с версией контейнера.
pub fn html_page(body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_SECURITY_POLICY, CSP),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        body,
    )
        .into_response()
}

fn text_asset(ctype: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, ctype),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body,
    )
        .into_response()
}

fn font(body: &'static [u8]) -> Response {
    (
        [
            (header::CONTENT_TYPE, "font/woff2"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body,
    )
        .into_response()
}

pub async fn app_css() -> Response {
    text_asset("text/css; charset=utf-8", CSS)
}

pub async fn app_js() -> Response {
    text_asset("text/javascript; charset=utf-8", APP_JS)
}

pub async fn login_js() -> Response {
    text_asset("text/javascript; charset=utf-8", LOGIN_JS)
}

pub async fn font_cyrillic() -> Response {
    font(FONT_CYRILLIC)
}

pub async fn font_latin() -> Response {
    font(FONT_LATIN)
}

pub async fn font_license() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        FONT_LICENSE,
    )
        .into_response()
}

/// Проверка живости: статус и версия программы.
pub async fn healthz() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

/// Страница состояния.
pub async fn index() -> Response {
    html_page(PAGE)
}

/// Состояние для страницы: ключ (словами), квота, запросы к Кинопоиску, размер кэша.
/// Без ключа в сеть не ходим; ключ в ответ не попадает.
pub async fn status(State(st): State<AppState>) -> Json<Value> {
    let (key, account, used, limit) = if st.kp.has_key() {
        match st.kp.quota().await {
            Ok(q) => ("работает".to_string(), q.account, q.daily_used, q.daily_limit),
            Err(e) => (e.to_string(), String::new(), 0, 0),
        }
    } else {
        ("нет ключа".to_string(), String::new(), 0, 0)
    };
    // размер кэша — из запомненного счёта, как у обзора; обход папки идёт на потоке для блокирующей работы
    let caches = crate::app::Caches::of(&st);
    let cache_bytes = tokio::task::spawn_blocking(move || caches.stats().bytes).await.unwrap_or(0);
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "key": key,
        "account": account,
        "dailyUsed": used,
        "dailyLimit": limit,
        "cacheBytes": cache_bytes,
        "kpRequests": st.kp.network_requests(),
    }))
}

/// Последние 300 запросов Plex, новые первыми.
pub async fn journal(State(st): State<AppState>) -> Json<Value> {
    Json(json!(st.journal.last(300)))
}
