//! Настройки для страницы: ключ Кинопоиска (один), карточки в Plex, адреса провайдера; кэш.

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::overview::{bounded, daily_limit, key_state_text, quota_error, KEY_CHECK_WAIT, QUOTA_WAIT};
use super::ApiJson;
use crate::app::{give_key, AppState, Caches};
use crate::config::PersonPhotos;
use crate::kp::cache::CacheStats;
use crate::kp::client::KpError;
use crate::kp::model::Quota;
use crate::routes::common::{error, face_crop_possible};

/// Ключ не длиннее (настоящие — 36 знаков).
const MAX_KEY_CHARS: usize = 200;
/// Номера Кинопоиска — от 1 до стольких.
const MAX_KP_ID: i64 = 15_000_000;
/// Самое длинное имя узла в заголовке `Host`.
const MAX_HOST_CHARS: usize = 255;

fn bad(text: &str) -> Response {
    error(StatusCode::BAD_REQUEST, text)
}

/// Результат расхода, уже известный вызывающему (проверка ключа при сохранении): второй раз не спрашиваем.
type Known = Option<Result<Quota, KpError>>;

/// Ключ для страницы: наличие, хвост, откуда, состояние, тип и расход — массив из одного элемента. Ключа самого здесь нет.
async fn keys_json(st: &AppState, known: Known) -> Value {
    let eff = st.settings.effective(&st.cfg);
    let state = &st.kp.key_state();
    let quota = if !state.present {
        None
    } else {
        match known {
            Some(r) => Some(r),
            None => Some(st.kp.quota_within(QUOTA_WAIT).await),
        }
    };
    let ok = quota.as_ref().and_then(|r| r.as_ref().ok());
    Value::Array(vec![json!({
        "slot": "primary",
        "present": state.present,
        "tail": state.tail,
        "fromPage": eff.primary_from_page,
        "state": key_state_text(state, quota.as_ref()),
        "benchedForSec": state.benched_for.map(|d| d.as_secs().max(1)),
        "account": ok.map(|q| q.account.clone()),
        "used": ok.map(|q| q.daily_used),
        "limit": ok.and_then(daily_limit),
    })])
}

fn cards_json(st: &AppState) -> Value {
    let eff = st.settings.effective(&st.cfg);
    let page = st.settings.get().cards;
    json!({
        "summaryRatings": eff.summary_ratings,
        "foreignOriginal": eff.foreign_original,
        "personPhotos": eff.person_photos,
        "exactDates": eff.exact_dates,
        "tmdbPhotos": eff.tmdb_photos,
        "faceCrop": eff.face_crop,
        "tmdbArt": eff.tmdb_art,
        "kpStills": eff.kp_stills,
        "tmdbCards": eff.tmdb_cards,
        // «с провайдера» можно выбрать только при общедоступном адресе (так же отказывает и POST)
        "ownPhotosAvailable": st.cfg.public_url.is_some(),
        // фото из TMDB действуют только с ключом TMDB (KP_TMDB_KEY)
        "tmdbAvailable": st.tmdb.is_some(),
        // обрезка по лицу действует только в режиме «лицо крупнее» со встроенным шаблоном сервиса картинок
        "faceCropAvailable": face_crop_possible(st),
        "fromPage": {
            "summaryRatings": page.summary_ratings.is_some(),
            "foreignOriginal": page.foreign_original.is_some(),
            "personPhotos": page.person_photos.is_some(),
            "exactDates": page.exact_dates.is_some(),
            "tmdbPhotos": page.tmdb_photos.is_some(),
            "faceCrop": page.face_crop.is_some(),
            "tmdbArt": page.tmdb_art.is_some(),
            "kpStills": page.kp_stills.is_some(),
            "tmdbCards": page.tmdb_cards.is_some(),
        },
    })
}

/// Адреса для Plex по заголовку `Host` запроса — только для показа. Заголовок с чем-то кроме букв, цифр и `.-:[]`
/// (или слишком длинный) не годится.
fn addresses(headers: &HeaderMap) -> Value {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).map(str::trim);
    match host {
        Some(h) if !h.is_empty() && h.len() <= MAX_HOST_CHARS && h.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']')) => {
            json!({ "movie": format!("http://{h}/movie"), "tv": format!("http://{h}/tv") })
        }
        _ => Value::Null,
    }
}

pub async fn get(State(st): State<AppState>, headers: HeaderMap) -> Response {
    Json(json!({
        "keys": keys_json(&st, None).await,
        "cards": cards_json(&st),
        "auth": { "user": st.auth.user(), "preset": st.auth.is_preset() },
        "addresses": addresses(&headers),
    }))
    .into_response()
}

// ---- ключ ----

#[derive(Deserialize)]
pub struct KeyBody {
    /// Нет в запросе — то же, что «primary»; любое другое имя — отказ 400.
    slot: Option<String>,
    key: String,
}

/// Ключ годится по виду: не пуст, не длиннее 200 знаков, только печатные знаки ASCII без пробелов.
fn key_shape(key: &str) -> Result<(), &'static str> {
    if key.is_empty() {
        return Err("Впишите ключ");
    }
    if key.chars().count() > MAX_KEY_CHARS {
        return Err("Ключ слишком длинный: настоящие ключи короче 200 знаков");
    }
    if !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("В ключе могут быть только латинские буквы, цифры и знаки, без пробелов: проверьте, что скопировали его целиком");
    }
    Ok(())
}

/// Новый ключ — клиенту Кинопоиска, чтобы изменение подействовало сразу.
fn apply_key(st: &AppState) {
    give_key(&st.kp, &st.settings, &st.cfg);
}

fn saved_failed(text: &str) -> Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, &format!("{text}. Ключ действует до перезапуска программы"))
}

pub async fn set_key(State(st): State<AppState>, ApiJson(body): ApiJson<KeyBody>) -> Response {
    if body.slot.as_deref().is_some_and(|s| s != "primary") {
        return bad("Неизвестное поле запроса: slot");
    }
    let key = body.key.trim().to_string();
    if let Err(text) = key_shape(&key) {
        return bad(text);
    }
    // одним запросом расхода именно этого ключа: ничего не запоминается, ничей ключ не отставляется
    let checked = bounded(KEY_CHECK_WAIT, st.kp.check_key(&key)).await;
    let message = match &checked {
        Ok(_) => "Ключ сохранён и работает.",
        Err(KpError::Status(402)) => "Ключ сохранён. Кинопоиск его принял, но лимит запросов у него сейчас исчерпан: он заработает, когда лимит восстановится.",
        Err(KpError::Status(401)) => return bad("Кинопоиск не принял этот ключ. Проверьте, что он скопирован целиком, и впишите его ещё раз."),
        Err(e) => return error(StatusCode::SERVICE_UNAVAILABLE, &format!("не удалось проверить ключ: {}", quota_error(e))),
    };
    let saved = st.settings.update(|s| s.keys.primary = Some(key));
    apply_key(&st);
    if let Err(text) = saved {
        return saved_failed(&text);
    }
    Json(json!({ "keys": keys_json(&st, Some(checked)).await, "message": message })).into_response()
}

pub async fn delete_key(State(st): State<AppState>, Path(slot): Path<String>) -> Response {
    match slot.as_str() {
        "primary" => {}
        _ => return bad("Такого места для ключа нет"),
    }
    let saved = st.settings.update(|s| s.keys.primary = None);
    apply_key(&st);
    if let Err(text) = saved {
        return saved_failed(&text);
    }
    Json(json!({ "keys": keys_json(&st, None).await, "message": "Ключ убран." })).into_response()
}

// ---- карточки ----

/// Новое значение настройки: нет в запросе — не трогать; `null` — убрать страничное; иначе — задать.
enum Change<T> {
    Keep,
    Clear,
    Set(T),
}

fn flag(body: &Map<String, Value>, name: &str) -> Result<Change<bool>, Response> {
    match body.get(name) {
        None => Ok(Change::Keep),
        Some(Value::Null) => Ok(Change::Clear),
        Some(Value::Bool(b)) => Ok(Change::Set(*b)),
        Some(_) => Err(bad(&format!("«{name}» — это «да» или «нет» (true или false), либо null, чтобы вернуть значение из настроек контейнера"))),
    }
}

fn apply<T>(target: &mut Option<T>, change: Change<T>) {
    match change {
        Change::Keep => {}
        Change::Clear => *target = None,
        Change::Set(v) => *target = Some(v),
    }
}

pub async fn set_cards(State(st): State<AppState>, ApiJson(body): ApiJson<Map<String, Value>>) -> Response {
    if let Some(unknown) = body.keys().find(|k| !matches!(k.as_str(), "summaryRatings" | "foreignOriginal" | "personPhotos" | "exactDates" | "tmdbPhotos" | "faceCrop" | "tmdbArt" | "kpStills" | "tmdbCards")) {
        let shown: String = unknown.chars().take(40).collect();
        return bad(&format!("Неизвестная настройка «{shown}»: бывают summaryRatings, foreignOriginal, personPhotos, exactDates, tmdbPhotos, faceCrop, tmdbArt, kpStills и tmdbCards"));
    }
    let ratings = match flag(&body, "summaryRatings") {
        Ok(c) => c,
        Err(r) => return r,
    };
    let foreign = match flag(&body, "foreignOriginal") {
        Ok(c) => c,
        Err(r) => return r,
    };
    let exact = match flag(&body, "exactDates") {
        Ok(c) => c,
        Err(r) => return r,
    };
    // без ключа TMDB настройка сохраняется, но не действует (страница её не даёт переключить)
    let tmdb = match flag(&body, "tmdbPhotos") {
        Ok(c) => c,
        Err(r) => return r,
    };
    // в другом режиме фото настройка тоже сохраняется: подействует, когда вернётся «лицо крупнее»
    let face = match flag(&body, "faceCrop") {
        Ok(c) => c,
        Err(r) => return r,
    };
    // как и «Фото из TMDB»: без ключа TMDB настройка сохраняется, но не действует
    let tmdb_art = match flag(&body, "tmdbArt") {
        Ok(c) => c,
        Err(r) => return r,
    };
    let stills = match flag(&body, "kpStills") {
        Ok(c) => c,
        Err(r) => return r,
    };
    let cards = match flag(&body, "tmdbCards") {
        Ok(c) => c,
        Err(r) => return r,
    };
    let photos = match body.get("personPhotos") {
        None => Change::Keep,
        Some(Value::Null) => Change::Clear,
        Some(Value::String(s)) => match s.as_str() {
            "proxy" => Change::Set(PersonPhotos::Proxy),
            "full" => Change::Set(PersonPhotos::Full),
            "original" => Change::Set(PersonPhotos::Original),
            "own" if st.cfg.public_url.is_none() => {
                return bad("Фото с адреса провайдера Plex не откроет из домашней сети: для них нужен общедоступный адрес. Задайте переменную KP_PUBLIC_URL в настройках контейнера и перезапустите его.");
            }
            "own" => Change::Set(PersonPhotos::Own),
            _ => return bad("«personPhotos» бывает такой: proxy (лицо крупнее, через сервис картинок), full (портрет целиком, через сервис картинок), own (с адреса провайдера) или original (как у Кинопоиска)"),
        },
        Some(_) => return bad("«personPhotos» — строка: proxy, full, own или original, либо null"),
    };
    let saved = st.settings.update(|s| {
        apply(&mut s.cards.summary_ratings, ratings);
        apply(&mut s.cards.foreign_original, foreign);
        apply(&mut s.cards.person_photos, photos);
        apply(&mut s.cards.exact_dates, exact);
        apply(&mut s.cards.tmdb_photos, tmdb);
        apply(&mut s.cards.face_crop, face);
        apply(&mut s.cards.tmdb_art, tmdb_art);
        apply(&mut s.cards.kp_stills, stills);
        apply(&mut s.cards.tmdb_cards, cards);
    });
    if let Err(text) = saved {
        return error(StatusCode::INTERNAL_SERVER_ERROR, &format!("{text}. Настройка действует до перезапуска программы"));
    }
    Json(json!({ "cards": cards_json(&st) })).into_response()
}

// ---- кэш ----

async fn cache_json(st: &AppState) -> Value {
    let caches = Caches::of(st);
    let s = tokio::task::spawn_blocking(move || caches.stats()).await.unwrap_or(CacheStats { entries: 0, bytes: 0 });
    json!({ "bytes": s.bytes, "entries": s.entries })
}

/// Тело — любой JSON (`{}`): запрос без JSON, например форма с чужой страницы, не принимается.
pub async fn cache_clear(State(st): State<AppState>, ApiJson(_): ApiJson<Value>) -> Response {
    // ответы Кинопоиска, TMDB и найденные лица — все вместе
    let caches = Caches::of(&st);
    let cleared = tokio::task::spawn_blocking(move || caches.clear()).await;
    match cleared {
        Ok(Ok(())) => Json(cache_json(&st).await).into_response(),
        Ok(Err(e)) => error(StatusCode::INTERNAL_SERVER_ERROR, &format!("Кэш очистить не удалось: {e}")),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Кэш очистить не удалось: внутренняя ошибка"),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgetBody {
    kp_id: i64,
}

/// Забыть всё, что кэшировано про один фильм или сериал: следующий запрос возьмёт свежее с Кинопоиска.
pub async fn cache_forget(State(st): State<AppState>, ApiJson(body): ApiJson<ForgetBody>) -> Response {
    if !(1..=MAX_KP_ID).contains(&body.kp_id) {
        return bad("kp-ID — число от 1 до 15 000 000");
    }
    let kp = st.kp.clone();
    let id = body.kp_id;
    let removed = tokio::task::spawn_blocking(move || kp.forget_film(id)).await.unwrap_or(0);
    Json(json!({ "removed": removed, "cache": cache_json(&st).await })).into_response()
}
