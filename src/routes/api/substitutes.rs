//! «Подмены» для страницы: какие части карточек пришли не с карточки Кинопоиска — сводка и список с отбором.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use super::param;
use crate::app::AppState;
use crate::routes::common::error;
use crate::substitutes::{Part, TitleType};

/// Страница списка: по умолчанию и самое большее (как у журнала).
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;

fn bad(text: &str) -> Response {
    error(StatusCode::BAD_REQUEST, text)
}

/// `GET /api/substitutes?kind=movie|show&part=card|poster|background|still|photos&offset=&limit=` → сводка по всем
/// названиям (`totals`), сколько подошло под отбор (`total`) и страница списка, новые первыми (`items`).
pub async fn list(State(st): State<AppState>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let kind = match param(&q, "kind") {
        None => None,
        Some("movie") => Some(TitleType::Movie),
        Some("show") => Some(TitleType::Show),
        Some(_) => return bad("Вид бывает такой: movie (фильм) или show (сериал)"),
    };
    let part = match param(&q, "part") {
        None => None,
        Some(p) => match Part::parse(p) {
            Some(part) => Some(part),
            None => return bad("Подмена бывает такая: card, poster, background, still или photos"),
        },
    };
    let number = |name: &str, default: usize| match param(&q, name) {
        None => Ok(default),
        Some(v) => v.parse::<usize>().map_err(|_| bad(&format!("«{name}» должно быть целым числом, не меньше нуля"))),
    };
    let offset = match number("offset", 0) {
        Ok(n) => n,
        Err(r) => return r,
    };
    let limit = match number("limit", DEFAULT_LIMIT) {
        Ok(n) => n.clamp(1, MAX_LIMIT),
        Err(r) => return r,
    };
    let all: Vec<_> = st.substitutes.list().into_iter().filter(|r| kind.is_none_or(|k| r.kind == k) && part.is_none_or(|p| r.has(p))).collect();
    let total = all.len();
    let items: Vec<_> = all.into_iter().skip(offset).take(limit).collect();
    Json(json!({ "totals": st.substitutes.totals(), "total": total, "items": items })).into_response()
}
