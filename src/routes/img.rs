//! Свои фото людей для Plex: `GET /img/person/<id>.jpg`. Фото Кинопоиска — тесные портреты, Plex вырезает из них круг
//! по середине; здесь портрет вписывается в квадрат (`person_photo::fit_portrait`) и хранится на диске 30 дней.
//! Адрес исходника берётся только по шаблону из номера, поэтому маршрут не открытый прокси. Ключ Кинопоиска сюда не
//! попадает: фото берёт отдельный клиент без заголовков. В журнал запросов Plex эти запросы не пишутся.

use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::app::AppState;
use crate::person_photo::fit_portrait;

const FRESH: Duration = Duration::from_secs(30 * 24 * 3600);
const MAX_SOURCE: usize = 2 * 1024 * 1024;
const CACHE_CONTROL: &str = "public, max-age=2592000";

/// Чем кончилась попытка забрать исходник.
enum Source {
    Bytes(Vec<u8>),
    /// У человека нет фото.
    NoPhoto,
    /// Не скачалось, слишком велико или не разобралось.
    Broken,
}

pub async fn person(State(st): State<AppState>, Path(file): Path<String>) -> Response {
    let Some(id) = file.strip_suffix(".jpg").and_then(parse_id) else {
        return (StatusCode::BAD_REQUEST, "номер человека — от 1 до 9 цифр, например /img/person/25250.jpg").into_response();
    };
    let stored = st.cfg.data_dir.join("img").join(format!("person_{id}.jpg"));
    if let Some(bytes) = fresh_file(&stored).await {
        return jpeg(bytes);
    }
    let original = st.photo_source.replace("{id}", &id.to_string());
    let bytes = match fetch(&st.photo_client, &original).await {
        Source::NoPhoto => return StatusCode::NOT_FOUND.into_response(),
        Source::Broken => return found(&original),
        Source::Bytes(b) => b,
    };
    // обработка — работа процессора: не на потоке запросов
    // место в очереди на обработку держим только на неё, не на скачивание
    let Ok(_slot) = st.fit_slots.acquire().await else { return found(&original) };
    let fitted = match tokio::task::spawn_blocking(move || fit_portrait(&bytes)).await {
        Ok(Ok(out)) => out,
        _ => return found(&original),
    };
    store(&stored, &fitted).await;
    jpeg(fitted)
}

fn parse_id(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 9 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|id| *id > 0)
}

fn jpeg(bytes: Vec<u8>) -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, CACHE_CONTROL)], Body::from(bytes)).into_response()
}

fn found(url: &str) -> Response {
    match header::HeaderValue::from_str(url) {
        Ok(v) => (StatusCode::FOUND, [(header::LOCATION, v)]).into_response(),
        Err(_) => StatusCode::BAD_GATEWAY.into_response(),
    }
}

/// Файл с диска, если ему не больше 30 дней.
async fn fresh_file(path: &FsPath) -> Option<Vec<u8>> {
    let age = SystemTime::now().duration_since(tokio::fs::metadata(path).await.ok()?.modified().ok()?).unwrap_or_default();
    if age > FRESH {
        return None;
    }
    tokio::fs::read(path).await.ok().filter(|b| !b.is_empty())
}

/// Через временный файл и переименование: читающий не увидит недописанного. Не записалось — не беда, ответ уйдёт и так.
async fn store(path: &FsPath, bytes: &[u8]) {
    static N: AtomicU64 = AtomicU64::new(0);
    let mut tmp: PathBuf = path.to_path_buf();
    tmp.set_extension(format!("tmp{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    if tokio::fs::write(&tmp, bytes).await.is_err() || tokio::fs::rename(&tmp, path).await.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
}

async fn fetch(client: &reqwest::Client, url: &str) -> Source {
    let Ok(mut resp) = client.get(url).send().await else { return Source::Broken };
    let final_url = resp.url().as_str().to_lowercase();
    if final_url.contains("no-poster") || final_url.contains("photo_none") || resp.status() == StatusCode::NOT_FOUND {
        return Source::NoPhoto;
    }
    if !resp.status().is_success() || resp.content_length().is_some_and(|n| n as usize > MAX_SOURCE) {
        return Source::Broken;
    }
    let mut body = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                body.extend_from_slice(&chunk);
                if body.len() > MAX_SOURCE {
                    return Source::Broken;
                }
            }
            Ok(None) => return Source::Bytes(body),
            Err(_) => return Source::Broken,
        }
    }
}
