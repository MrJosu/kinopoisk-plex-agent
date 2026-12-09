//! Обзор: итоги за период, расход ключа, кэш, ключ, «Требует внимания», недавно найденное, предупреждения.
//! Здесь же — скрытие строк «Требует внимания».

use std::future::Future;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ApiJson, Period};
use crate::app::AppState;
use crate::config::PersonPhotos;
use crate::journal::Kind;
use crate::kp::cache::CacheStats;
use crate::kp::client::{KeyState, KpError};
use crate::kp::model::Quota;
use crate::routes::common::error;

/// Сколько недавно найденных фильмов и сериалов показывать.
const RECENT: usize = 8;
/// Сколько строк «Требует внимания» отдавать за раз; остальные — числом в `attentionTotal`.
const MAX_ATTENTION_ROWS: usize = 200;
/// Сколько скрытых строк (их ключей) помним; старые забываются.
const MAX_HIDDEN: usize = 500;
/// Ключ строки — `movie:` или `show:` и название; длиннее не бывает (подсказка в журнале не длиннее 300 знаков).
const MAX_KEY_CHARS: usize = 400;

/// Сколько страница ждёт ответа Кинопоиска о расходе: зависший Кинопоиск не должен вешать обзор и настройки.
pub(crate) const QUOTA_WAIT: Duration = Duration::from_secs(8);
/// Проверка нового ключа может ждать дольше: человек ждёт ответа и готов подождать.
pub(crate) const KEY_CHECK_WAIT: Duration = Duration::from_secs(20);
/// TMDB ответил на ключ отказом (401).
const TMDB_KEY_REJECTED: &str = "TMDB не принял ключ: фото актёров берутся с Кинопоиска. Проверьте KP_TMDB_KEY.";

/// Запрос к Кинопоиску не дольше `limit`.
pub(crate) async fn bounded<T>(limit: Duration, work: impl Future<Output = Result<T, KpError>>) -> Result<T, KpError> {
    tokio::time::timeout(limit, work).await.unwrap_or_else(|_| Err(KpError::Net("нет ответа (таймаут)".to_string())))
}

/// Ошибка запроса расхода словами (ключ в текст не попадает).
pub(crate) fn quota_error(e: &KpError) -> String {
    match e {
        KpError::NotFound | KpError::BadBody(_) => "Кинопоиск не вернул данные о расходе".to_string(),
        other => other.to_string(),
    }
}

/// Лимит запросов в день: нет лимита (или он неизвестен) — `null`.
pub(crate) fn daily_limit(q: &Quota) -> Option<i64> {
    (q.daily_limit > 0).then_some(q.daily_limit)
}

/// Ответ о расходе уже говорит, что дневной лимит выбран: лимит известен (не безлимитный ключ), расход его достиг.
fn quota_exhausted(quota: Option<&Result<Quota, KpError>>) -> bool {
    matches!(quota, Some(Ok(q)) if daily_limit(q).is_some_and(|limit| q.daily_used >= limit))
}

/// Состояние ключа одной фразой. `quota` — что известно о расходе: отказ 401 на запрос расхода тоже значит «не принят».
pub(crate) fn key_state_text(s: &KeyState, quota: Option<&Result<Quota, KpError>>) -> String {
    if !s.present {
        return "нет ключа".to_string();
    }
    if s.rejected || matches!(quota, Some(Err(KpError::Status(401)))) {
        return "не принят Кинопоиском".to_string();
    }
    if s.benched_for.is_some() {
        return "лимит на сегодня исчерпан: Кинопоиск пробуется не чаще раза в минуту".to_string();
    }
    if matches!(quota, Some(Err(KpError::Status(402)))) || quota_exhausted(quota) {
        return "лимит на сегодня исчерпан".to_string();
    }
    "работает".to_string()
}

/// Текст с заглавной буквы: сообщение о файле настроек уже называет файл, приставка «Файл настроек:» повторяла бы его.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// `quota` — расход ключа, уже полученный для этого обзора (второго источника нет).
fn warnings(st: &AppState, quota: &Result<Quota, KpError>) -> Vec<String> {
    let no_key_at_start = st.cfg.no_key_reason();
    // «ключа нет» при запуске могло устареть (ключ задали на странице): ниже оно считается заново
    let mut list: Vec<String> = st.startup_warnings.iter().filter(|w| Some(*w) != no_key_at_start.as_ref() && Some(*w) != st.cfg.data_dir_warning.as_ref()).cloned().collect();
    // файл настроек был негоден: без этого владелец молча получил бы пустые настройки
    if let Some(notice) = st.settings.notice() {
        list.insert(0, capitalized(&notice));
    }
    let eff = st.settings.effective(&st.cfg);
    if eff.primary_from_page {
        list.retain(|w| !w.contains(crate::config::KEY_JUNK));
    }
    if eff.primary_key.is_none() {
        list.insert(0, "Ключа Кинопоиска нет: без него провайдер ничего не найдёт. Задайте ключ в настройках.".to_string());
    }
    // лимит выбран — ключ отставлен (402) или расход уже достиг лимита: совет, что делать; «не принят» (401) объясняет
    // само состояние ключа
    let key = &st.kp.key_state();
    if (key.benched_for.is_some() && !key.rejected) || quota_exhausted(Some(quota)) {
        list.insert(0, "Лимит ключа исчерпан: Plex пока получает сохранённые данные, новые названия не находятся. Больший лимит даёт автор API — ссылка в настройках.".to_string());
    }
    if eff.person_photos == PersonPhotos::Own && st.cfg.public_url.is_none() {
        list.push("Фото актёров «с провайдера» требуют общедоступного адреса (KP_PUBLIC_URL); пока его нет, фото идут через сервис картинок.".to_string());
    }
    if st.tmdb.as_ref().is_some_and(|t| t.key_rejected()) {
        list.push(TMDB_KEY_REJECTED.to_string());
    }
    // непишущаяся папка данных важнее всего остального: без неё ничего не сохраняется
    if let Some(text) = &st.cfg.data_dir_warning {
        list.insert(0, text.clone());
    }
    list
}

/// Фильм или сериал — по виду записи журнала.
fn media_kind(kind: Kind) -> &'static str {
    match kind {
        Kind::MatchMovie | Kind::Movie => "movie",
        _ => "show",
    }
}

pub async fn overview(State(st): State<AppState>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let period = match Period::from_query(&q, Period::Today) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let hidden = st.settings.get().hidden;
    // один снимок журнала: и список, и число скрытых считаются из него
    let all_attention = st.journal.attention(&[]);
    let (mut attention, hidden_rows): (Vec<_>, Vec<_>) = all_attention.into_iter().partition(|a| !hidden.contains(&a.key));
    let hidden_now = hidden_rows.len();
    // сколько строк было до обрезки (скрытые не входят): страница пишет «и ещё N»
    let attention_total = attention.len();
    attention.truncate(MAX_ATTENTION_ROWS);
    let quota = st.kp.quota_within(QUOTA_WAIT).await;
    let kp = match &quota {
        Ok(q) => json!({ "requestsToday": q.daily_used, "limit": daily_limit(q), "account": q.account, "error": null }),
        Err(e) => json!({ "requestsToday": null, "limit": null, "account": null, "error": quota_error(e) }),
    };
    let key = &st.kp.key_state();
    let keys = vec![json!({
        "slot": "primary",
        "present": key.present,
        "tail": key.tail,
        "state": key_state_text(key, Some(&quota)),
        "benchedForSec": key.benched_for.map(|d| d.as_secs().max(1)),
    })];
    // обход папки кэша — на потоке для блокирующей работы, а не на том, что обслуживает сеть
    let caches = crate::app::Caches::of(&st);
    let cache = tokio::task::spawn_blocking(move || caches.stats()).await.unwrap_or(CacheStats { entries: 0, bytes: 0 });
    let recent: Vec<Value> = st
        .journal
        .recent_found(RECENT)
        .into_iter()
        .map(|f| {
            json!({
                "kpId": f.kp_id,
                "title": f.title,
                "via": f.via,
                "kind": media_kind(f.kind),
                "poster": format!("https://kinopoiskapiunofficial.tech/images/posters/kp_small/{}.jpg", f.kp_id),
            })
        })
        .collect();
    Json(json!({
        "period": period.name(),
        "stats": st.journal.stats(period.since()),
        "lastPlexTs": st.journal.last(1).first().map(|e| e.ts),
        "kp": kp,
        "cache": { "bytes": cache.bytes, "entries": cache.entries },
        "keys": keys,
        "attention": attention,
        "attentionTotal": attention_total,
        "attentionHidden": hidden_now,
        "recent": recent,
        "version": env!("CARGO_PKG_VERSION"),
        "warnings": warnings(&st, &quota),
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct HideBody {
    key: String,
}

/// Скрыть строку «Требует внимания». Ключ может быть и неизвестным: строка за это время могла исчезнуть.
pub async fn hide(State(st): State<AppState>, ApiJson(body): ApiJson<HideBody>) -> Response {
    let key = body.key.trim().to_string();
    if key.is_empty() || key.chars().count() > MAX_KEY_CHARS {
        return error(StatusCode::BAD_REQUEST, "Ключ строки не годится: он пуст или слишком длинный");
    }
    let saved = st.settings.update(|s| {
        s.hidden.retain(|k| *k != key);
        s.hidden.push(key);
        let extra = s.hidden.len().saturating_sub(MAX_HIDDEN);
        s.hidden.drain(..extra);
    });
    hidden_answer(&st, saved)
}

/// Тело — любой JSON (`{}`): запрос без JSON, например форма с чужой страницы, не принимается.
pub async fn unhide_all(State(st): State<AppState>, ApiJson(_): ApiJson<Value>) -> Response {
    let saved = st.settings.update(|s| s.hidden.clear());
    hidden_answer(&st, saved)
}

fn hidden_answer(st: &AppState, saved: Result<(), String>) -> Response {
    match saved {
        Ok(()) => Json(json!({ "hidden": st.settings.get().hidden.len() })).into_response(),
        Err(text) => error(StatusCode::INTERNAL_SERVER_ERROR, &text),
    }
}
