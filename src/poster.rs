//! Настоящая ли обложка по адресу Кинопоиска. Для названия без обложки по обычному адресу отдаётся крошечная заглушка
//! (около 2,4 КБ, PNG или GIF), а настоящая обложка бывает и JPEG, и PNG, поэтому решают и вид файла, и размер.
//! Работает и без ключа TMDB: у свежих названий адреса обложки в карточке ещё нет, а сам файл уже лежит на месте.

use std::time::Duration;

use crate::kp::cache::DiskCache;

/// Ответ о файле помнится месяц.
const TTL: i64 = 30 * 86_400;
/// Сколько помнится ответ «заглушка» (настоящая обложка помнится `TTL`).
const PLACEHOLDER_TTL: i64 = 3 * 24 * 3600;
/// Картинка меньше этого — заглушка.
const MIN_REAL: usize = 8 * 1024;
/// Больше этого от файла в память не берём.
const PEEK: usize = 16 * 1024;
/// Столько первых байтов нужно, чтобы узнать любой из видов картинок (WebP — самый длинный признак).
const SIGNATURE: usize = 12;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(8);

/// Что лежит по адресу обложки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poster {
    Real,
    /// Заглушка или вовсе не картинка.
    Placeholder,
    /// Не скачалось или ответ не 2xx: решать не по чему, ответ не запоминается.
    Unknown,
}

/// Клиент проверки: без ключа и заголовков, переадресации разрешены.
pub struct PosterCheck {
    http: reqwest::Client,
    /// Для тестов: откуда на самом деле брать обложку (схема и хост адреса заменяются этим началом).
    base: Option<String>,
}

impl Default for PosterCheck {
    fn default() -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(5))
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .build()
            .expect("клиент HTTP для обложек");
        PosterCheck { http, base: None }
    }
}

/// Начало JPEG, PNG, GIF или WebP.
fn is_image(head: &[u8]) -> bool {
    head.starts_with(&[0xFF, 0xD8, 0xFF])
        || head.starts_with(&[0x89, b'P', b'N', b'G'])
        || head.starts_with(b"GIF8")
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP".as_slice()))
}

/// Обычный адрес обложки Кинопоиска: `<API>/images/posters/kp/<номер>.jpg`.
pub fn usual_address(kp_base: &str, kp_id: i64) -> String {
    format!("{}/images/posters/kp/{kp_id}.jpg", kp_base.trim_end_matches('/'))
}

impl PosterCheck {
    /// Только для тестов: обложки брать не с их хоста, а с `base` (тот же путь).
    pub fn with_base(mut self, base: &str) -> Self {
        self.base = Some(base.trim_end_matches('/').to_string());
        self
    }

    fn fetch_url(&self, url: &str) -> String {
        let Some(base) = &self.base else { return url.to_string() };
        let path = url.split_once("://").and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..])).unwrap_or("/");
        format!("{base}{path}")
    }

    /// Проверка с памятью (`poster-ok2-<номер>` в кэше Кинопоиска). Прежние ответы `poster-ok-…` получены по старому
    /// правилу («не JPEG — заглушка») и не читаются.
    pub async fn check(&self, cache: &DiskCache, kp_id: i64, url: &str) -> Poster {
        let key = format!("poster-ok2-{kp_id}");
        let now = chrono::Utc::now().timestamp();
        let read = |ttl: i64| cache.get(&key, ttl, now).and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok()?["real"].as_bool());
        match read(TTL) {
            Some(true) => return Poster::Real,
            // «заглушка» помнится недолго: у премьеры обложка появляется через несколько дней
            Some(false) if read(PLACEHOLDER_TTL) == Some(false) => return Poster::Placeholder,
            _ => {}
        }
        let Some(real) = self.look(url).await else { return Poster::Unknown };
        let _ = cache.put(&key, &serde_json::json!({ "real": real }).to_string(), now);
        if real { Poster::Real } else { Poster::Placeholder }
    }

    /// Начало файла: картинка ли это и не меньше ли она 8 КБ (по `Content-Length` или по прочитанному). Сбой — `None`.
    async fn look(&self, url: &str) -> Option<bool> {
        let mut resp = self.http.get(self.fetch_url(url)).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let declared = resp.content_length().is_some_and(|n| n >= MIN_REAL as u64);
        let need = if declared { SIGNATURE } else { MIN_REAL };
        let mut head = Vec::new();
        while head.len() < need {
            let Some(chunk) = resp.chunk().await.ok()? else { break };
            head.extend_from_slice(&chunk[..chunk.len().min(PEEK - head.len())]);
        }
        Some(is_image(&head) && head.len() >= need)
    }
}
