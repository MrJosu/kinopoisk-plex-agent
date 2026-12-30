//! Клиент API Кинопоиска: ключ в заголовке, лимит частоты, повторы, дисковый кэш с откатом на устаревшее.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::NaiveDate;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tokio::time::Instant;

use super::cache::DiskCache;
use super::model::{
    parse_film_list, parse_keyword_search, parse_quota, Distribution, Distributions, Film, ImageItem, Images, Quota,
    SearchFilm, Seasons, StaffEntry,
};
use super::text::norm;

const DAY: i64 = 86_400;
/// Карточка, даты и картинки: у «свежего» названия — неделя, у «старого» (вышло больше `OLD_AFTER_DAYS` дней назад) — месяц.
const TTL_CARD_FRESH: i64 = 7 * DAY;
const TTL_CARD_OLD: i64 = 30 * DAY;
/// Люди: актёры вышедшего давно названия не меняются.
const TTL_PEOPLE_FRESH: i64 = 30 * DAY;
const TTL_PEOPLE_OLD: i64 = 180 * DAY;
/// Поиск (по названию и по фильтрам): ответ на тот же вопрос неделю не пересматривается.
const TTL_SEARCH: i64 = 7 * DAY;
const TTL_IMDB: i64 = 30 * DAY;
/// Список сезонов: у завершённого сериала меняется редко, у идущего — по сезону и по серии.
const TTL_SEASONS_DONE: i64 = 90 * DAY;
const TTL_SEASONS_AIRING: i64 = 2 * DAY;
/// «Такого номера нет» (`missing:{id}`) помнится неделю.
const TTL_MISSING: i64 = 7 * DAY;
/// Название «старое», если вышло больше стольких дней назад.
const OLD_AFTER_DAYS: i64 = 120;
const QUOTA_MEMORY: Duration = Duration::from_secs(300);
/// Неудачный ответ о квоте помнится недолго: страница состояния не должна тратить запросы при сбое ключа.
const QUOTA_FAIL_MEMORY: Duration = Duration::from_secs(60);
/// Отказ части «популярного» (вид + запрос) помнится в памяти: повтор в это время в сеть не идёт.
const POPULAR_FAIL_MEMORY: Duration = Duration::from_secs(600);
/// Ключ, которому ответили 401 или 402, отставляется на это время: запросы Plex отвечаются на месте тем же отказом.
const BENCH_TIME: Duration = Duration::from_secs(3600);
/// Пока ключ в отставке, настоящий запрос уходит не чаще раза в это время: проба.
/// Остальные получают на месте тот же отказ, что вызвал отставку.
const PROBE_GAP: Duration = Duration::from_secs(60);
const ATTEMPTS: u32 = 3;
const MAX_PAUSE: Duration = Duration::from_secs(10);
/// Сервис не отвечает вовсе (соединение висит): попытка не дольше этого, чтобы ответ Plex уложился во время.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Debug, Clone)]
pub enum KpError {
    NoKey,
    NotFound,
    Status(u16),
    Net(String),
    BadBody(String),
}

impl fmt::Display for KpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KpError::NoKey => f.write_str("нет ключа Кинопоиска"),
            KpError::NotFound => f.write_str("на Кинопоиске нет такого ID"),
            KpError::Status(401) => f.write_str("ключ API не подошёл"),
            KpError::Status(402) => f.write_str("у ключа кончился лимит запросов (на сегодня или весь)"),
            KpError::Status(403) => f.write_str("ключ заблокирован или удалён на kinopoiskapiunofficial.tech"),
            KpError::Status(429) => f.write_str("слишком много запросов в секунду, попробуйте позже"),
            KpError::Status(c @ 500..=599) => write!(f, "сбой у сервиса Кинопоиска (ответ {c})"),
            KpError::Status(c) => write!(f, "сервер ответил {c}"),
            KpError::Net(why) => f.write_str(why),
            KpError::BadBody(_) => f.write_str("Кинопоиск ответил не данными"),
        }
    }
}

impl std::error::Error for KpError {}

/// Ответ и откуда он: `from_cache` — из дискового кэша (свежего или устаревшего), `stale` — только устаревшего, после сбоя.
#[derive(Debug, Clone)]
pub struct Fetched<T> {
    pub value: T,
    pub from_cache: bool,
    pub stale: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Poster,
    Wallpaper,
    FanArt,
    Still,
}

impl ImageKind {
    fn api(self) -> &'static str {
        match self {
            ImageKind::Poster => "POSTER",
            ImageKind::Wallpaper => "WALLPAPER",
            ImageKind::FanArt => "FAN_ART",
            ImageKind::Still => "STILL",
        }
    }
}

/// Не раньше, чем через `gap` после предыдущего: места в очереди раздаются заранее.
struct Gate {
    next: tokio::sync::Mutex<Instant>,
    gap: Duration,
}

impl Gate {
    fn new(gap: Duration) -> Self {
        Self { next: tokio::sync::Mutex::new(Instant::now()), gap }
    }

    async fn wait(&self) {
        let at = {
            let mut next = self.next.lock().await;
            let at = (*next).max(Instant::now());
            *next = at + self.gap;
            at
        };
        tokio::time::sleep_until(at).await;
    }
}

/// Замок на ключ кэша: пока идёт запрос по ключу, такой же второй ждёт его, а не идёт в сеть.
/// Запись в карте живёт, пока замок кто-то держит или ждёт; потом убирается.
struct KeyLock<'a> {
    map: &'a Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    key: String,
    lock: Arc<tokio::sync::Mutex<()>>,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    /// Замок держал кто-то другой, когда мы пришли: нам пришлось ждать.
    waited: bool,
}

impl<'a> KeyLock<'a> {
    async fn acquire(map: &'a Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>, key: &str) -> KeyLock<'a> {
        let lock = map.lock().unwrap().entry(key.to_string()).or_default().clone();
        let (guard, waited) = match lock.clone().try_lock_owned() {
            Ok(guard) => (guard, false),
            Err(_) => (lock.clone().lock_owned().await, true),
        };
        KeyLock { map, key: key.to_string(), lock, guard: Some(guard), waited }
    }
}

impl Drop for KeyLock<'_> {
    fn drop(&mut self) {
        self.guard = None;
        let mut map = self.map.lock().unwrap();
        // ссылки берутся только под замком карты, поэтому счёт честный: карта и мы — больше никого
        if Arc::strong_count(&self.lock) == 2 {
            map.remove(&self.key);
        }
    }
}

/// Запись `age:{id}`: от какой даты считается возраст названия и идёт ли сериал.
#[derive(Serialize, Deserialize)]
struct AgeRecord {
    reference: Option<String>,
    airing: bool,
}

/// Запомненный ответ о квоте: когда получен и какой.
type QuotaMemory = (Instant, Result<Quota, KpError>);

/// Состояние ключа для страницы: есть ли, последние 4 знака (у короткого ключа — ничего), сколько ещё в отставке.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyState {
    pub present: bool,
    pub tail: Option<String>,
    pub benched_for: Option<Duration>,
    /// Ключ в отставке из-за отказа 401 («не принят»), а не из-за лимита (402).
    pub rejected: bool,
}

/// Ключ и время, когда он был отставлен.
#[derive(Default)]
struct KeyBook {
    key: Option<String>,
    benched: Option<Instant>,
    /// Отставлен после 401, а не 402.
    rejected: bool,
    /// Когда ключ отставили или в последний раз пробовали отставленным: от этого считается следующая проба.
    tried: Option<Instant>,
}

pub struct KpClient {
    http: reqwest::Client,
    base: String,
    keys: Mutex<KeyBook>,
    bench_time: Duration,
    probe_gap: Duration,
    cache: DiskCache,
    backoff_base: Duration,
    any_gate: Gate,
    search_gate: Gate,
    requests: AtomicU64,
    quota: Mutex<Option<QuotaMemory>>,
    key_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    popular_failed: Mutex<HashMap<String, (Instant, KpError)>>,
}

fn sha(q: &str) -> String {
    Sha1::digest(norm(q).as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Сетевая ошибка словами; адрес (а с ним ключ в пути) из текста убран.
fn net_err(e: reqwest::Error) -> KpError {
    let e = e.without_url();
    if e.is_timeout() {
        return KpError::Net("нет ответа (таймаут)".into());
    }
    let mut chain = String::new();
    let mut src = std::error::Error::source(&e);
    while let Some(s) = src {
        chain.push_str(": ");
        chain.push_str(&s.to_string());
        src = s.source();
    }
    if e.is_connect() {
        return KpError::Net(match connect_reason(&chain) {
            Some(why) => format!("не удалось подключиться: {why}"),
            None => format!("не удалось подключиться{chain}"),
        });
    }
    KpError::Net(format!("сбой сети: {e}{chain}"))
}

/// Клиент HTTP с тайм-аутами одной попытки. Переадресацию не выполняет: reqwest при ней снимает только
/// Authorization и Cookie, и заголовок с ключом ушёл бы на чужой адрес. Ответ 3xx — обычная ошибка статуса.
fn http_client(connect: Duration, total: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(connect)
        .timeout(total)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("клиент HTTP")
}

/// Частые причины, по которым не вышло подключиться, — по-русски вместо системного текста.
fn connect_reason(chain: &str) -> Option<&'static str> {
    let c = chain.to_lowercase();
    // номер ошибки — вместе со скобкой: иначе «os error 111» нашлось бы и в «os error 11001»
    let has = |v: &[&str]| v.iter().any(|x| c.contains(x));
    if has(&["os error 10061)", "os error 111)", "connection refused"]) {
        Some("по этому адресу никто не отвечает (программа не запущена или порт другой)")
    } else if has(&["os error 10060)", "os error 110)", "timed out"]) {
        Some("нет ответа (таймаут)")
    } else if has(&["dns error", "os error 11001)", "failed to lookup address", "no such host"]) {
        Some("адрес не найден (проверьте имя сервера)")
    } else if has(&["os error 10065)", "os error 10051)", "os error 113)", "os error 101)", "unreachable"]) {
        Some("сеть или компьютер недоступны")
    } else {
        None
    }
}

impl fmt::Debug for KpClient {
    /// Ключей здесь нет.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KpClient").field("base", &self.base).field("keys", &"<скрыты>").finish_non_exhaustive()
    }
}

fn clean_key(k: Option<String>) -> Option<String> {
    k.filter(|k| !k.trim().is_empty())
}

impl KpClient {
    pub fn new(base: &str, api_key: Option<String>, cache: DiskCache) -> Self {
        Self {
            http: http_client(CONNECT_TIMEOUT, ATTEMPT_TIMEOUT),
            base: base.trim_end_matches('/').to_string(),
            keys: Mutex::new(KeyBook { key: clean_key(api_key), ..KeyBook::default() }),
            bench_time: BENCH_TIME,
            probe_gap: PROBE_GAP,
            cache,
            backoff_base: Duration::from_millis(250),
            any_gate: Gate::new(Duration::from_millis(50)),
            search_gate: Gate::new(Duration::from_millis(250)),
            requests: AtomicU64::new(0),
            quota: Mutex::new(None),
            key_locks: Mutex::new(HashMap::new()),
            popular_failed: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_backoff_base(mut self, d: Duration) -> Self {
        self.backoff_base = d;
        self
    }

    /// Тайм-ауты одной попытки: на подключение и на весь запрос с чтением ответа (в работе — 5 и 12 с).
    pub fn with_timeouts(mut self, connect: Duration, total: Duration) -> Self {
        self.http = http_client(connect, total);
        self
    }

    /// На сколько отставляется ключ после 401 или 402 (в работе — час).
    pub fn with_bench_time(mut self, d: Duration) -> Self {
        self.bench_time = d;
        self
    }

    /// Как часто идёт проба, когда пользоваться нечем (в работе — минута).
    pub fn with_probe_gap(mut self, d: Duration) -> Self {
        self.probe_gap = d;
        self
    }

    /// Есть ли ключ.
    pub fn has_key(&self) -> bool {
        self.keys.lock().unwrap().key.is_some()
    }

    /// Новый ключ (пустой — нет ключа). Если ключ изменился, отставка и запомненный ответ о квоте забываются.
    pub fn set_key(&self, key: Option<String>) {
        let new = clean_key(key);
        let mut book = self.keys.lock().unwrap();
        let mut quota = self.quota.lock().unwrap();
        if book.key != new {
            book.benched = None;
            book.rejected = false;
            *quota = None;
        }
        book.key = new;
    }

    /// Состояние ключа: он не показывается, только последние 4 знака.
    pub fn key_state(&self) -> KeyState {
        let book = self.keys.lock().unwrap();
        KeyState {
            present: book.key.is_some(),
            tail: book.key.as_deref().filter(|k| k.chars().count() >= 8).map(|k| {
                let n = k.chars().count();
                k.chars().skip(n - 4).collect()
            }),
            // «сколько ещё в отставке» — это время до ближайшей пробы
            benched_for: self.bench_left(&book).map(|left| left.min(self.probe_left(&book))),
            rejected: book.rejected && self.bench_left(&book).is_some(),
        }
    }

    /// Сколько ещё ключ в отставке.
    fn bench_left(&self, book: &KeyBook) -> Option<Duration> {
        let left = self.bench_time.checked_sub(book.benched?.elapsed())?;
        book.key.is_some().then_some(left)
    }

    /// Сколько ещё до следующей пробы отставленного ключа.
    fn probe_left(&self, book: &KeyBook) -> Duration {
        book.tried.map_or(Duration::ZERO, |at| self.probe_gap.saturating_sub(at.elapsed()))
    }

    /// Отставленному ключу запрос не посылается: на месте отвечаем тем же отказом, что вызвал отставку. Исключение —
    /// проба: первый, кто пришёл через `probe_gap` после отставки или прошлой пробы, уходит в сеть по-настоящему
    /// (следующая проба отсчитывается от него).
    /// `Ok(true)` — этот запрос и есть проба, `Ok(false)` — ключ не в отставке, запрос идёт как обычно.
    fn hold_back(&self) -> Result<bool, KpError> {
        let mut book = self.keys.lock().unwrap();
        if self.bench_left(&book).is_none() {
            return Ok(false);
        }
        if self.probe_left(&book).is_zero() {
            book.tried = Some(Instant::now());
            return Ok(true);
        }
        Err(KpError::Status(if book.rejected { 401 } else { 402 }))
    }

    /// Проба удалась: ключ работает — отставка снимается.
    fn lift(&self, key: &str) {
        let mut book = self.keys.lock().unwrap();
        if book.key.as_deref() == Some(key) {
            book.benched = None;
            book.rejected = false;
        }
    }

    /// Отставляет ключ, которым получен отказ `code` (если его с тех пор не сменили). Ключ уже в отставке (отказ
    /// принесла проба) — отставка продлевается: час идёт от этого отказа, а не от первого, и причина обновляется
    /// (401 при отставке за 402 и наоборот).
    fn bench(&self, key: &str, code: u16) {
        let mut book = self.keys.lock().unwrap();
        if book.key.as_deref() == Some(key) {
            book.benched = Some(Instant::now());
            book.tried = book.benched;
            book.rejected = code == 401;
        }
    }

    pub fn cache(&self) -> &DiskCache {
        &self.cache
    }

    pub fn forget_film(&self, id: i64) -> usize {
        self.cache.forget_film(id)
    }

    /// Запоминает точку отсчёта возраста названия (`age:{id}`, без срока годности): от неё считается, «старое» ли оно.
    /// Пишет тот, кто собрал карточку. `airing` — сериал, который Кинопоиск не считает завершённым: он всегда «свежий».
    /// Не записалось — ничего: без записи название «свежее».
    pub fn remember_age(&self, id: i64, reference: Option<NaiveDate>, airing: bool) {
        let record = AgeRecord { reference: reference.map(|d| d.format("%Y-%m-%d").to_string()), airing };
        let Ok(body) = serde_json::to_string(&record) else { return };
        let key = format!("age:{id}");
        // та же запись уже лежит — файл не переписывается
        if self.cache.get_stale(&key).as_deref() == Some(body.as_str()) {
            return;
        }
        let _ = self.cache.put(&key, &body, now());
    }

    /// Запоминает год, который Plex прислал при сопоставлении с этим номером (из имени папки): он нужен карточке, у которой
    /// Кинопоиск года ещё не знает. Без срока годности, новый год заменяет прежний; года нет — ничего.
    pub fn remember_hint_year(&self, id: i64, year: Option<i32>) {
        let Some(year) = year.filter(|y| *y > 1800) else { return };
        if self.hint_year(id) != Some(year) {
            let _ = self.cache.put(&format!("hint-year-{id}"), &year.to_string(), now());
        }
    }

    /// Год из имени папки, запомненный `remember_hint_year`.
    pub fn hint_year(&self, id: i64) -> Option<i32> {
        self.cache.get_stale(&format!("hint-year-{id}"))?.parse().ok()
    }

    /// «Старое» название: вышло больше 120 дней назад. Записи нет, она не читается, точки отсчёта нет, сериал идёт —
    /// «свежее». Сети не трогает.
    fn is_old(&self, id: i64) -> bool {
        let Some(body) = self.cache.get_stale(&format!("age:{id}")) else { return false };
        let Ok(record) = serde_json::from_str::<AgeRecord>(&body) else { return false };
        if record.airing {
            return false;
        }
        let Some(date) = record.reference.and_then(|d| NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok()) else { return false };
        (chrono::Utc::now().date_naive() - date).num_days() > OLD_AFTER_DAYS
    }

    /// Срок: `fresh` для «свежего» названия, `old` для «старого».
    fn term(&self, id: i64, fresh: i64, old: i64) -> i64 {
        if self.is_old(id) { old } else { fresh }
    }

    /// Убирает запомненные ответы поиска (по названию и по фильтрам) и отметки «такого номера нет» старше `secs`
    /// секунд; сколько убрано. Обход папки кэша — работа с диском: вызывать из `spawn_blocking`.
    pub fn forget_refusals_older_than(&self, secs: i64) -> usize {
        self.cache.forget_older_than(&["search_", "popular_", "missing_"], secs, now())
    }

    /// Сколько запросов ушло в сеть (повторы считаются).
    pub fn network_requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    /// Про этот номер помнится, что его на Кинопоиске нет (отметка `missing:{id}` моложе недели). Сети не трогает.
    pub fn known_missing(&self, id: i64) -> bool {
        self.cache.get(&format!("missing:{id}"), TTL_MISSING, now()).is_some()
    }

    /// Карточка. Номера, которого нет (404, 400 вне диапазона), хватает на неделю: отметка `missing:{id}` отвечает
    /// `NotFound` без сети. Отметку читают этот метод и `known_missing`: до остальных частей (люди, даты, сезоны,
    /// картинки) дело доходит уже с известной карточкой. Отметка не пишется, если карточка `film:{id}` любого возраста
    /// в кэше есть: название, у которого была карточка, одним 404 мёртвым не объявляется (этот вызов всё равно
    /// получает `NotFound`). При запуске отметки стираются (`DiskCache::forget_missing`).
    pub async fn film(&self, id: i64) -> Result<Fetched<Film>, KpError> {
        if self.known_missing(id) {
            return Err(KpError::NotFound);
        }
        let marker = format!("missing:{id}");
        let path = format!("/api/v2.2/films/{id}");
        let ttl = self.term(id, TTL_CARD_FRESH, TTL_CARD_OLD);
        let r = self.get(&path, &[], &format!("film:{id}"), ttl, false, json::<Film>).await;
        if matches!(r, Err(KpError::NotFound)) && self.cache.get_stale(&format!("film:{id}")).is_none() {
            let _ = self.cache.put(&marker, "1", now());
        }
        r
    }

    pub async fn staff(&self, id: i64) -> Result<Fetched<Vec<StaffEntry>>, KpError> {
        let filter = id.to_string();
        let ttl = self.term(id, TTL_PEOPLE_FRESH, TTL_PEOPLE_OLD);
        self.get("/api/v1/staff", &[("filmId", &filter)], &format!("staff:{id}"), ttl, false, json::<Vec<StaffEntry>>).await
    }

    pub async fn distributions(&self, id: i64) -> Result<Fetched<Vec<Distribution>>, KpError> {
        let path = format!("/api/v2.2/films/{id}/distributions");
        let ttl = self.term(id, TTL_CARD_FRESH, TTL_CARD_OLD);
        let r = self.get(&path, &[], &format!("dist:{id}"), ttl, false, json::<Distributions>).await?;
        Ok(r.map(|d| d.items))
    }

    /// Сезоны и серии; `completed` — сериал завершён (срок кэша 90 дней, иначе 2 дня).
    pub async fn seasons(&self, id: i64, completed: bool) -> Result<Fetched<Seasons>, KpError> {
        let path = format!("/api/v2.2/films/{id}/seasons");
        let ttl = if completed { TTL_SEASONS_DONE } else { TTL_SEASONS_AIRING };
        self.get(&path, &[], &format!("seasons:{id}"), ttl, false, json::<Seasons>).await
    }

    pub async fn images(&self, id: i64, kind: ImageKind) -> Result<Fetched<Vec<ImageItem>>, KpError> {
        let path = format!("/api/v2.2/films/{id}/images");
        let key = format!("images:{id}:{}", kind.api());
        let ttl = self.term(id, TTL_CARD_FRESH, TTL_CARD_OLD);
        let r = self.get(&path, &[("type", kind.api()), ("page", "1")], &key, ttl, false, json::<Images>).await?;
        Ok(r.map(|i| i.items))
    }

    pub async fn search_keyword(&self, q: &str) -> Result<Fetched<Vec<SearchFilm>>, KpError> {
        let key = format!("search:{}", sha(q));
        self.get("/api/v2.1/films/search-by-keyword", &[("keyword", q), ("page", "1")], &key, TTL_SEARCH, true, |b| {
            parse_keyword_search(b).map_err(|e| e.to_string())
        })
        .await
    }

    /// Популярное по слову; для сериалов — два запроса (`TV_SERIES`, `MINI_SERIES`), слитые без повторов.
    /// Ошибка — только если не ответили оба.
    pub async fn popular(&self, q: &str, movie: bool) -> Result<Fetched<Vec<SearchFilm>>, KpError> {
        if movie {
            return self.popular_of(q, "FILM").await;
        }
        let (tv, mini) = (self.popular_of(q, "TV_SERIES").await, self.popular_of(q, "MINI_SERIES").await);
        match (tv, mini) {
            (Ok(a), Ok(b)) => {
                let mut seen = HashSet::new();
                let value = a.value.into_iter().chain(b.value).filter(|f| seen.insert(f.id)).collect();
                Ok(Fetched { value, from_cache: a.from_cache && b.from_cache, stale: a.stale || b.stale })
            }
            (Ok(one), Err(_)) | (Err(_), Ok(one)) => Ok(one),
            (Err(e), Err(_)) => Err(e),
        }
    }

    async fn popular_of(&self, q: &str, kind: &str) -> Result<Fetched<Vec<SearchFilm>>, KpError> {
        let key = format!("popular:{}:{kind}", sha(q));
        let query = [("order", "NUM_VOTE"), ("type", kind), ("page", "1"), ("keyword", q)];
        if let Some((at, err)) = self.popular_failed.lock().unwrap().get(&key) {
            if at.elapsed() < POPULAR_FAIL_MEMORY {
                return Err(err.clone());
            }
        }
        let r = self
            .get("/api/v2.2/films", &query, &key, TTL_SEARCH, true, |b| parse_film_list(b).map_err(|e| e.to_string()))
            .await;
        let mut failed = self.popular_failed.lock().unwrap();
        match &r {
            // сбой сервиса, сети или тела (после повторов) помнится; нет ключа, отказ ключа и «не найдено» — нет
            Err(e @ (KpError::Net(_) | KpError::BadBody(_) | KpError::Status(408 | 429 | 500..=599))) => {
                failed.retain(|_, (at, _)| at.elapsed() < POPULAR_FAIL_MEMORY);
                failed.insert(key, (Instant::now(), e.clone()));
            }
            Ok(_) => {
                failed.remove(&key);
            }
            Err(_) => {}
        }
        r
    }

    pub async fn by_imdb(&self, imdb: &str) -> Result<Option<i64>, KpError> {
        let key = format!("imdb:{}", sha(imdb));
        let r = self
            .get("/api/v2.2/films", &[("imdbId", imdb)], &key, TTL_IMDB, true, |b| {
                parse_film_list(b).map(|l| l.first().map(|f| f.id)).map_err(|e| e.to_string())
            })
            .await?;
        Ok(r.value)
    }

    /// Остаток запросов ключа. Удачный ответ помнится 5 минут, неудачный — минуту (в памяти): пока помнится, в сеть не
    /// ходим и отдаём тот же результат. Отказ 401/402 на этот запрос ключ в отставку не отправляет.
    pub async fn quota(&self) -> Result<Quota, KpError> {
        self.quota_limited(None).await
    }

    /// Как `quota`, но не дольше `limit`; тайм-аут запоминается на минуту, как любая неудача: пока Кинопоиск висит,
    /// каждая загрузка страницы не ждёт заново.
    pub async fn quota_within(&self, limit: Duration) -> Result<Quota, KpError> {
        self.quota_limited(Some(limit)).await
    }

    async fn quota_limited(&self, limit: Option<Duration>) -> Result<Quota, KpError> {
        let key = self.keys.lock().unwrap().key.clone().ok_or(KpError::NoKey)?;
        if let Some((at, r)) = &*self.quota.lock().unwrap() {
            let keep = if r.is_ok() { QUOTA_MEMORY } else { QUOTA_FAIL_MEMORY };
            if at.elapsed() < keep {
                return r.clone();
            }
        }
        let r = match limit {
            Some(limit) => tokio::time::timeout(limit, self.ask_quota(&key))
                .await
                .unwrap_or_else(|_| Err(KpError::Net("нет ответа (таймаут)".to_string()))),
            None => self.ask_quota(&key).await,
        };
        // за время запроса ключ могли сменить: чужой ответ не запоминается
        if self.keys.lock().unwrap().key.as_deref() == Some(key.as_str()) {
            *self.quota.lock().unwrap() = Some((Instant::now(), r.clone()));
        }
        r
    }

    /// Расход заданного ключа одним запросом. Ничего не запоминает и никого не отставляет: так страница проверяет
    /// ключ до того, как его сохранить. Отказы 401 и 402 приходят как есть.
    pub async fn check_key(&self, key: &str) -> Result<Quota, KpError> {
        self.ask_quota(key).await
    }

    async fn ask_quota(&self, key: &str) -> Result<Quota, KpError> {
        let path = format!("/api/v1/api_keys/{}", path_segment(key));
        match self.fetch_with(key, &path, &[], false, ATTEMPTS).await {
            Ok(body) => parse_quota(&body).map_err(|e| KpError::BadBody(e.to_string())),
            Err(e) => Err(e),
        }
    }

    /// Свежий кэш → нет ключа: `NoKey` → запрос → разбор и запись в кэш → иначе устаревшее, если есть.
    /// Есть устаревшее — одна попытка без повторов: при висящем сервисе Plex получает ответ вовремя.
    async fn get<T>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        key: &str,
        ttl: i64,
        search: bool,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Result<Fetched<T>, KpError> {
        if let Some(v) = self.cache.get(key, ttl, now()).and_then(|b| parse(&b).ok()) {
            return Ok(Fetched { value: v, from_cache: true, stale: false });
        }
        if !self.has_key() {
            return Err(KpError::NoKey);
        }
        // одинаковые запросы не идут в сеть вместе: второй ждёт первого и берёт ответ из кэша
        let same_key = KeyLock::acquire(&self.key_locks, key).await;
        if let Some(v) = self.cache.get(key, ttl, now()).and_then(|b| parse(&b).ok()) {
            return Ok(Fetched { value: v, from_cache: true, stale: false });
        }
        let stale = self.cache.get_stale(key).and_then(|b| parse(&b).ok());
        // ждали замок, свежего ответа так и не появилось, а устаревшая копия есть: тот, кто шёл до нас, только что
        // потерпел неудачу — повторять за ним (и ждать очередью, пока висит сервис) незачем
        let stale = match stale {
            Some(value) if same_key.waited => return Ok(Fetched { value, from_cache: true, stale: true }),
            other => other,
        };
        let attempts = if stale.is_some() { 1 } else { ATTEMPTS };
        let err = match self.fetch(path, query, search, attempts).await {
            Ok(body) => match parse(&body) {
                Ok(value) => {
                    let _ = self.cache.put(key, &body, now());
                    return Ok(Fetched { value, from_cache: false, stale: false });
                }
                Err(e) => KpError::BadBody(e),
            },
            Err(KpError::NotFound) => return Err(KpError::NotFound),
            // номер вне диапазона (1…15 000 000) Кинопоиск отвечает 400, а не 404; в поиске 400 — наша ошибка
            Err(KpError::Status(400)) if !search => return Err(KpError::NotFound),
            Err(e) => e,
        };
        match stale {
            Some(value) => Ok(Fetched { value, from_cache: true, stale: true }),
            None => Err(err),
        }
    }

    /// Запрос ключом. Ответ 401 или 402 отставляет ключ на час. Пока ключ в отставке, запрос в сеть не идёт, кроме
    /// пробы раз в минуту (`hold_back`): удачная проба снимает отставку.
    async fn fetch(&self, path: &str, query: &[(&str, &str)], search: bool, attempts: u32) -> Result<String, KpError> {
        let key = self.keys.lock().unwrap().key.clone().ok_or(KpError::NoKey)?;
        let probe = self.hold_back()?;
        let first = self.fetch_with(&key, path, query, search, attempts).await;
        match &first {
            Err(KpError::Status(code @ (401 | 402))) => self.bench(&key, *code),
            Ok(_) | Err(KpError::NotFound) if probe => self.lift(&key),
            _ => {}
        }
        first
    }

    /// Запрос заданным ключом с лимитом частоты, не больше `attempts` попыток; тело ответа 2xx.
    async fn fetch_with(&self, key: &str, path: &str, query: &[(&str, &str)], search: bool, attempts: u32) -> Result<String, KpError> {
        let url = format!("{}{path}", self.base);
        let mut attempt = 1;
        loop {
            // поиск держит свой шлюз, пока ждёт общий: интервал считается от фактической отправки
            let mut search_slot = if search { Some(self.search_gate.next.lock().await) } else { None };
            if let Some(slot) = &search_slot {
                tokio::time::sleep_until(**slot).await;
            }
            self.any_gate.wait().await;
            if let Some(slot) = search_slot.as_mut() {
                **slot = Instant::now() + self.search_gate.gap;
            }
            drop(search_slot);
            self.requests.fetch_add(1, Ordering::Relaxed);
            let sent = self.http.get(&url).query(query).header("X-API-KEY", key).header("Accept", "application/json").send().await;
            let (err, retry_after) = match sent {
                // тело оборвалось — такой же сбой сети, как при отправке: повторяем по тем же правилам
                Ok(resp) if resp.status().is_success() => match resp.text().await {
                    Ok(body) => return Ok(body),
                    Err(e) => (net_err(e), None),
                },
                Ok(resp) => {
                    let code = resp.status();
                    if code == StatusCode::NOT_FOUND {
                        return Err(KpError::NotFound);
                    }
                    let after = resp
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .map(Duration::from_secs);
                    if !matches!(code.as_u16(), 408 | 429 | 500..=504) {
                        return Err(KpError::Status(code.as_u16()));
                    }
                    (KpError::Status(code.as_u16()), after)
                }
                Err(e) => (net_err(e), None),
            };
            if attempt >= attempts {
                return Err(err);
            }
            let pause = retry_after.unwrap_or_else(|| {
                self.backoff_base * 2u32.pow(attempt - 1) + Duration::from_millis(rand::random_range(50..=150u64))
            });
            tokio::time::sleep(pause.min(MAX_PAUSE)).await;
            attempt += 1;
        }
    }
}

/// Строка как один отрезок пути адреса: всё, кроме букв, цифр и `-._~`, записывается как `%XX`.
fn path_segment(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn json<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, String> {
    serde_json::from_str(body).map_err(|e| e.to_string())
}

impl<T> Fetched<T> {
    fn map<U>(self, f: impl FnOnce(T) -> U) -> Fetched<U> {
        Fetched { value: f(self.value), from_cache: self.from_cache, stale: self.stale }
    }
}
