//! JSON-адреса для страницы: обзор, журнал, проверка, настройки, кэш. Всё под `/api/` закрыто входом (см. `routes::auth`).
//! Ответы — JSON в camelCase; ошибка — `{"error": "<по-русски>"}`. Ключи Кинопоиска наружу не выходят: только последние
//! четыре знака.

pub mod check;
pub mod journal;
pub mod overview;
pub mod settings;
pub mod substitutes;

pub use check::hint_from_query;

use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use serde::de::DeserializeOwned;

use super::common::error;

/// Тело запроса — JSON нужного вида. Отказ — тот же статус, что дал бы axum (400, 413, 415, 422), но тоже JSON с
/// объяснением по-русски.
pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Response> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(ApiJson(v)),
            Err(rejection) => {
                let status = rejection.status();
                let text = match &rejection {
                    JsonRejection::MissingJsonContentType(_) => "Ожидается JSON: нужен заголовок Content-Type: application/json",
                    JsonRejection::JsonDataError(_) => "В теле запроса не те поля или не те значения",
                    JsonRejection::JsonSyntaxError(_) => "Тело запроса не разобрать как JSON",
                    _ if status == StatusCode::PAYLOAD_TOO_LARGE => "Тело запроса слишком большое",
                    _ => "Тело запроса прочитать не удалось",
                };
                Err(error(status, text))
            }
        }
    }
}

/// Параметр строки запроса по имени; пустое значение — как будто параметра нет.
pub(crate) fn param<'a>(q: &'a [(String, String)], name: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| k == name).map(|(_, v)| v.trim()).filter(|v| !v.is_empty())
}

/// За какой срок смотреть журнал.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Period {
    /// С полуночи по местному времени.
    Today,
    /// Последние 7 суток.
    Week,
    All,
}

impl Period {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Period::Today => "today",
            Period::Week => "week",
            Period::All => "all",
        }
    }

    /// Unix-время начала срока; `None` — без предела.
    pub(crate) fn since(self) -> Option<i64> {
        let now = chrono::Local::now();
        match self {
            Period::All => None,
            Period::Week => Some(now.timestamp() - 7 * 24 * 3600),
            Period::Today => now
                .date_naive()
                .and_hms_opt(0, 0, 0)
                .and_then(|midnight| midnight.and_local_timezone(chrono::Local).earliest())
                .map(|t| t.timestamp())
                .or(Some(now.timestamp() - 24 * 3600)),
        }
    }

    /// `period` из строки запроса; нет — `default`; неизвестное — 400.
    pub(crate) fn from_query(q: &[(String, String)], default: Period) -> Result<Period, Response> {
        match param(q, "period") {
            None => Ok(default),
            Some("today") => Ok(Period::Today),
            Some("week") => Ok(Period::Week),
            Some("all") => Ok(Period::All),
            Some(_) => Err(error(StatusCode::BAD_REQUEST, "Период бывает такой: today (сегодня), week (7 дней) или all (всё время)")),
        }
    }
}
