//! Журнал для страницы: поиск с отбором и выгрузка файлом (TSV).

use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::Value;

use super::{param, Period};
use crate::app::AppState;
use crate::journal::{Class, Entry, Kind, Query as Filter};
use crate::routes::common::error;

/// Страница поиска: по умолчанию и самое большее.
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;
/// В файл попадает не больше стольких записей (весь журнал).
const MAX_EXPORT: usize = 20_000;
const MAX_QUERY_CHARS: usize = 200;

fn bad(text: &str) -> Response {
    error(StatusCode::BAD_REQUEST, text)
}

/// Отбор из строки запроса: `q`, `class`, `kind`, `source`, `period` (по умолчанию — всё время). Смещения и предела
/// в нём нет.
fn filter_from(q: &[(String, String)]) -> Result<Filter, Response> {
    let text = match param(q, "q") {
        Some(t) if t.chars().count() > MAX_QUERY_CHARS => return Err(bad("Строка поиска длиннее 200 знаков")),
        other => other.map(str::to_string),
    };
    let class = match param(q, "class") {
        None => None,
        Some("found") => Some(Class::Found),
        Some("notFound") => Some(Class::NotFound),
        Some("error") => Some(Class::Error),
        Some("info") => Some(Class::Info),
        Some(_) => return Err(bad("Итог бывает такой: found, notFound, error или info")),
    };
    let kind = match param(q, "kind") {
        None => None,
        Some(k) => match serde_json::from_value::<Kind>(Value::String(k.to_string())) {
            Ok(kind) => Some(kind),
            Err(_) => return Err(bad("Такого вида запроса нет: бывает definition, matchMovie, matchShow, matchSeason, matchEpisode, movie, show, season, episode, children, images")),
        },
    };
    let from_cache = match param(q, "source") {
        None => None,
        Some("net") => Some(false),
        Some("cache") => Some(true),
        Some(_) => return Err(bad("Откуда ответ: net (сеть) или cache (кэш)")),
    };
    let since = Period::from_query(q, Period::All)?.since();
    Ok(Filter { text, class, kind, from_cache, since, offset: 0, limit: 0 })
}

/// Число из строки запроса; нет — `default`; не число — 400.
fn number(q: &[(String, String)], name: &str, default: usize) -> Result<usize, Response> {
    match param(q, name) {
        None => Ok(default),
        Some(v) => v.parse().map_err(|_| bad(&format!("«{name}» должно быть целым числом, не меньше нуля"))),
    }
}

pub async fn search(State(st): State<AppState>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let mut filter = match filter_from(&q) {
        Ok(f) => f,
        Err(r) => return r,
    };
    filter.offset = match number(&q, "offset", 0) {
        Ok(n) => n,
        Err(r) => return r,
    };
    filter.limit = match number(&q, "limit", DEFAULT_LIMIT) {
        Ok(0) => return bad("«limit» — от 1 до 200"),
        Ok(n) => n.min(MAX_LIMIT),
        Err(r) => return r,
    };
    Json(st.journal.query(&filter)).into_response()
}

fn class_label(c: Class) -> &'static str {
    match c {
        Class::Found => "найдено",
        Class::NotFound => "не найдено",
        Class::Error => "ошибка",
        Class::Info => "служебное",
    }
}

/// Поле таблицы: без табуляций и переводов строк; начинается с `=`, `+`, `-`, `@` — таблица приняла бы это за формулу,
/// поэтому спереди ставится `'`.
fn field(s: &str) -> String {
    let clean: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if clean.starts_with(['=', '+', '-', '@']) { format!("'{clean}") } else { clean }
}

fn row(e: &Entry) -> String {
    let id = e.kp_id.map(|id| id.to_string()).unwrap_or_default();
    let cells = [
        field(&e.at),
        field(e.kind.label()),
        field(class_label(e.class)),
        field(&e.hint),
        field(&e.outcome),
        id,
        field(e.title.as_deref().unwrap_or("")),
        (if e.from_cache { "кэш" } else { "сеть" }).to_string(),
        e.ms.to_string(),
    ];
    cells.join("\t")
}

pub async fn export(State(st): State<AppState>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let mut filter = match filter_from(&q) {
        Ok(f) => f,
        Err(r) => return r,
    };
    filter.limit = MAX_EXPORT;
    // метка порядка байтов — чтобы таблица открыла русский текст как UTF-8
    let mut body = String::from("\u{feff}Время\tВид запроса\tИтог\tПодсказка\tОтвет\tkp-ID\tНазвание\tОткуда\tМс\n");
    for e in &st.journal.query(&filter).items {
        body.push_str(&row(e));
        body.push('\n');
    }
    let name = format!("kp-provider-journal-{}.tsv", chrono::Local::now().format("%Y%m%d"));
    (
        [
            (header::CONTENT_TYPE, "text/tab-separated-values; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        body,
    )
        .into_response()
}
