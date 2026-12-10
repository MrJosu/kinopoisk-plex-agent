//! Фото людей из TMDB. Кинопоиск отдаёт только тесные портреты на 360 точек, у TMDB они крупнее и свободнее.
//! Всё это необязательно: без ключа TMDB сюда не заходят, а любой сбой TMDB или Викиданных — просто фото с Кинопоиска
//! (из России TMDB недоступен).
//!
//! Человек Кинопоиска ищется двумя путями: в составе названия на TMDB (название — по номеру IMDb, человек — по имени)
//! и, если там не нашёлся, через Викиданные (номер Кинопоиска → номер TMDB). Ключ TMDB уходит в адресе запроса
//! (`api_key`), поэтому адреса запросов и ошибки reqwest нигде не выводятся и не запоминаются.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha1::{Digest, Sha1};
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinSet;

use crate::kp::cache::DiskCache;

const DAY: i64 = 86_400;
/// Фото нашлось — помнится полгода; фото точно нет — месяц.
const TTL_FOUND: i64 = 180 * DAY;
const TTL_NONE: i64 = 30 * DAY;
/// Ответы TMDB «что это за название» и «кто в нём участвует» — месяц.
const TTL_CREDITS: i64 = 30 * DAY;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(8);
/// Дольше этого карточка фото не ждёт: поиск идёт дальше без неё и пополняет кэш, а карточка берёт то, что уже есть.
pub const BUDGET: Duration = Duration::from_secs(4);
/// После отказа 401 TMDB не спрашивается столько.
const PAUSE: Duration = Duration::from_secs(600);
/// TMDB или Викиданные недоступны (не подключиться, нет ответа): столько не спрашиваются ни те, ни другие. Так, где TMDB
/// закрыт, карточка не ждёт его каждый раз.
const DOWN_PAUSE: Duration = Duration::from_secs(300);
/// Запросов о людях к TMDB одновременно не больше стольких.
const PERSON_JOBS: usize = 8;
/// Картинки названия на TMDB (найдено или точно нет) и проверка обложки Кинопоиска помнятся месяц.
const TTL_TITLE: i64 = 30 * DAY;
const TTL_POSTER: i64 = 30 * DAY;
/// Чтобы отличить настоящую обложку (JPEG) от заглушки, хватает начала файла: больше этого не читаем.
const POSTER_PEEK: usize = 4096;
/// Карточка из TMDB (название, которого нет на Кинопоиске): описание — неделя, сезон — два дня, картинки — месяц,
/// «такого номера нет» — день, ответ поиска для сопоставления — день.
const TTL_CARD: i64 = 7 * DAY;
const TTL_SEASON: i64 = 2 * DAY;
const TTL_IMAGES: i64 = 30 * DAY;
const TTL_GONE: i64 = DAY;
const TTL_SEARCH: i64 = DAY;

/// Человек карточки: номер на Кинопоиске и имена, по которым его ищут в составе на TMDB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonRef {
    pub kp_id: i64,
    pub name_ru: Option<String>,
    pub name_en: Option<String>,
}

/// Ответ на один запрос.
enum Reply {
    Body(String),
    /// 404: такого нет.
    Missing,
    /// 401: ключ не принят.
    Rejected,
    /// Не подключиться или нет ответа (тайм-аут): сервис, похоже, недоступен.
    Down,
    /// 429, 5xx, оборванный ответ и прочее: ответа нет, решать не по чему.
    Failed,
}

/// Итог шага: получено, не получено (сбой) или ключ не принят.
enum Step<T> {
    Got(T),
    Failed,
    Rejected,
}

/// Фото карточки, когда поиск закончен (номер человека на Кинопоиске → `profile_path`); `None` — поиск ещё идёт.
type Done = Option<Arc<HashMap<i64, String>>>;

pub struct TmdbClient {
    http: reqwest::Client,
    base: String,
    wikidata: String,
    key: String,
    cache: DiskCache,
    budget: Duration,
    pause: Duration,
    down_pause: Duration,
    /// Когда TMDB в последний раз ответил 401; `None` — после ответа, который ключ принял.
    rejected: Mutex<Option<Instant>>,
    /// Когда TMDB или Викиданные в последний раз оказались недоступны.
    down: Mutex<Option<Instant>>,
    /// Карточки (номер Кинопоиска), для которых поиск уже идёт: второй такой же не начинается, а ждёт первого.
    in_flight: Mutex<HashMap<i64, watch::Receiver<Done>>>,
    /// Клиент для проверки обложек Кинопоиска: без ключа и заголовков, переадресации разрешены.
    posters: reqwest::Client,
    /// Для тестов: откуда на самом деле брать обложку (схема и хост адреса заменяются этим началом).
    poster_base: Option<String>,
}

impl fmt::Debug for TmdbClient {
    /// Ключа здесь нет.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TmdbClient").field("base", &self.base).field("wikidata", &self.wikidata).field("key", &"<скрыт>").finish_non_exhaustive()
    }
}

/// Замок, который переживает сбой другого потока.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn person_key(kp_id: i64) -> String {
    format!("tmdb-person-{kp_id}")
}

/// Номер IMDb вида `tt` и цифры: такой безопасно ставить в путь запроса и в имя файла кэша.
fn imdb_ok(id: &str) -> bool {
    id.len() <= 12 && id.strip_prefix("tt").is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// Годный `profile_path`: `/` и имя файла из латинских букв, цифр и `._-`. Другое (и `null`) — фото нет.
pub(crate) fn photo_path(p: Option<String>) -> Option<String> {
    let p = p?.trim().to_string();
    let name = p.strip_prefix('/')?;
    let ok = !name.is_empty() && name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    ok.then_some(p)
}

/// Имя для сравнения: строчными, «ё» = «е», без всего, кроме букв, цифр и одиночных пробелов.
fn name_key(name: &str) -> String {
    let kept: String = name.to_lowercase().replace('ё', "е").chars().filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Участник названия на TMDB: актёр (`cast`) или съёмочная группа (`crew`) — поля одни и те же.
#[derive(Deserialize)]
struct Credit {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    original_name: Option<String>,
    #[serde(default)]
    profile_path: Option<String>,
}

/// Ответ `/movie/{id}/credits` и `/tv/{id}/aggregate_credits`.
#[derive(Deserialize)]
struct Credits {
    #[serde(default)]
    cast: Option<Vec<Credit>>,
    #[serde(default)]
    crew: Option<Vec<Credit>>,
}

fn parse_credits(body: &str) -> Option<Vec<Credit>> {
    let c: Credits = serde_json::from_str(body).ok()?;
    Some(c.cast.unwrap_or_default().into_iter().chain(c.crew.unwrap_or_default()).collect())
}

/// Ответ `/find/{imdb}` → путь к составу: сериал (первый из `tv_results`), иначе фильм (первый из `movie_results`);
/// TMDB названия не знает — `Some(None)`; ответ не разобрать — `None`.
fn parse_find(body: &str) -> Option<Option<String>> {
    Some(parse_found(body)?.map(|t| t.credits))
}

/// Название, найденное `/find/{imdb}`: путь к его составу и картинки.
struct FoundTitle {
    credits: String,
    art: TitleArt,
}

/// Ответ `/find/{imdb}` → первое из `tv_results`, иначе первое из `movie_results`; TMDB названия не знает — `Some(None)`;
/// ответ не разобрать — `None`.
fn parse_found(body: &str) -> Option<Option<FoundTitle>> {
    #[derive(Deserialize)]
    struct Item {
        id: i64,
        #[serde(default)]
        backdrop_path: Option<String>,
        #[serde(default)]
        poster_path: Option<String>,
    }
    #[derive(Deserialize)]
    struct Found {
        #[serde(default)]
        movie_results: Option<Vec<Item>>,
        #[serde(default)]
        tv_results: Option<Vec<Item>>,
    }
    let f: Found = serde_json::from_str(body).ok()?;
    let first = |v: Option<Vec<Item>>| v.and_then(|v| v.into_iter().next()).filter(|i| i.id > 0);
    let (item, credits) = match (first(f.tv_results), first(f.movie_results)) {
        (Some(tv), _) => {
            let path = format!("/tv/{}/aggregate_credits", tv.id);
            (tv, path)
        }
        (None, Some(movie)) => {
            let path = format!("/movie/{}/credits", movie.id);
            (movie, path)
        }
        (None, None) => return Some(None),
    };
    Some(Some(FoundTitle { credits, art: TitleArt { backdrop: photo_path(item.backdrop_path), poster: photo_path(item.poster_path) } }))
}

/// Фильм или сериал: у TMDB это разные поиски.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleKind {
    Movie,
    Tv,
}

impl TitleKind {
    fn word(self) -> &'static str {
        match self {
            TitleKind::Movie => "movie",
            TitleKind::Tv => "tv",
        }
    }
}

/// Картинки названия на TMDB: `backdrop_path` и `poster_path` (`/abc.jpg`); чего нет — `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct TitleArt {
    pub backdrop: Option<String>,
    pub poster: Option<String>,
}

/// Что Кинопоиск знает о названии — для поиска его на TMDB.
#[derive(Debug, Clone, Default)]
pub struct TitleRef {
    pub kp_id: i64,
    pub imdb: Option<String>,
    pub title_ru: Option<String>,
    pub title_original: Option<String>,
    pub year: Option<i32>,
}

/// Результат поиска `/search/movie` и `/search/tv`.
#[derive(Deserialize)]
struct Hit {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    original_title: Option<String>,
    #[serde(default)]
    original_name: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    first_air_date: Option<String>,
    #[serde(default)]
    backdrop_path: Option<String>,
    #[serde(default)]
    poster_path: Option<String>,
}

/// Название, найденное поиском TMDB для сопоставления: номер, название, год, обложка (`/x.jpg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleHit {
    pub id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub poster: Option<String>,
}

fn hit_year(h: &Hit) -> Option<i32> {
    h.release_date.as_deref().or(h.first_air_date.as_deref()).and_then(|d| d.get(..4)).and_then(|y| y.parse::<i32>().ok())
}

impl Hit {
    fn brief(&self) -> Option<TitleHit> {
        let title = [&self.title, &self.name, &self.original_title, &self.original_name].into_iter().flatten().map(|t| t.trim()).find(|t| !t.is_empty())?;
        (self.id > 0).then(|| TitleHit { id: self.id, title: title.to_string(), year: hit_year(self), poster: photo_path(self.poster_path.clone()) })
    }
}

/// Сбой получения данных для карточки из TMDB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardFail {
    /// Такого номера на TMDB нет (404).
    NotFound,
    /// TMDB не ответил (сеть, 5xx, ключ, пауза) и копии в кэше нет.
    Unavailable,
}

/// Данные для карточки и откуда они: из кэша (свежего или устаревшего, после сбоя) или из сети.
#[derive(Debug, Clone)]
pub struct Got<T> {
    pub value: T,
    pub from_cache: bool,
    pub stale: bool,
}

fn parse_search(body: &str) -> Option<Vec<Hit>> {
    #[derive(Deserialize)]
    struct Results {
        #[serde(default)]
        results: Option<Vec<Hit>>,
    }
    Some(serde_json::from_str::<Results>(body).ok()?.results.unwrap_or_default())
}

/// Подходящий результат поиска: название (русское или оригинальное, после `name_key`) совпало и год выхода — тот же
/// ±1. Год у нас неизвестен — совпало название, и такой результат ровно один. Подходящих несколько — первый.
/// Название результата (русское или оригинальное) после `name_key` — одно из `titles`.
fn title_named(h: &Hit, titles: &[String]) -> bool {
    [&h.title, &h.name, &h.original_title, &h.original_name].into_iter().flatten().any(|t| titles.contains(&name_key(t)))
}

fn pick<'a>(hits: &'a [Hit], titles: &[String], year: Option<i32>) -> Option<&'a Hit> {
    let named = |h: &&Hit| title_named(h, titles);
    match year {
        Some(y) => hits.iter().filter(named).find(|h| hit_year(h).is_some_and(|hy| (hy - y).abs() <= 1)),
        None => {
            let mut same = hits.iter().filter(named);
            match (same.next(), same.next()) {
                (Some(only), None) => Some(only),
                _ => None,
            }
        }
    }
}

/// Ответ SPARQL Викиданных → номер Кинопоиска → номер TMDB (у человека с несколькими номерами — первый).
fn parse_sparql(body: &str) -> Option<HashMap<i64, i64>> {
    #[derive(Deserialize)]
    struct Cell {
        value: String,
    }
    #[derive(Deserialize)]
    struct Results {
        #[serde(default)]
        bindings: Vec<HashMap<String, Cell>>,
    }
    #[derive(Deserialize)]
    struct Answer {
        results: Results,
    }
    let answer: Answer = serde_json::from_str(body).ok()?;
    let mut ids = HashMap::new();
    for row in answer.results.bindings {
        let num = |name: &str| row.get(name).and_then(|c| c.value.trim().parse::<i64>().ok()).filter(|n| *n > 0);
        if let (Some(kp), Some(tmdb)) = (num("kp"), num("tmdb")) {
            ids.entry(kp).or_insert(tmdb);
        }
    }
    Some(ids)
}

/// Фото человека из состава названия: участник, у которого имя (`name` или `original_name`) совпало с русским или
/// английским именем человека, и у которого есть фото. Совпал только участник без фото или никто — `None`.
fn credit_photo(p: &PersonRef, credits: &[(Vec<String>, Option<String>)]) -> Option<String> {
    let names: Vec<String> = [&p.name_ru, &p.name_en].into_iter().flatten().map(|n| name_key(n)).filter(|n| !n.is_empty()).collect();
    if names.is_empty() {
        return None;
    }
    credits.iter().filter(|(keys, _)| keys.iter().any(|k| names.contains(k))).find_map(|(_, path)| path.clone())
}

/// Состав для сравнения: имена участника (`name_key`) и годное фото.
fn keyed(credits: Vec<Credit>) -> Vec<(Vec<String>, Option<String>)> {
    credits
        .into_iter()
        .map(|c| {
            let keys = [&c.name, &c.original_name].into_iter().flatten().map(|n| name_key(n)).filter(|n| !n.is_empty()).collect();
            (keys, photo_path(c.profile_path))
        })
        .collect()
}

/// Один запрос GET без переадресаций. Тело ответа 2xx; 401, 404 и остальное — словом. Ошибка reqwest (с адресом
/// внутри, а в адресе ключ) дальше не идёт.
async fn send(http: &reqwest::Client, url: &str, query: &[(&str, &str)], accept: &str, agent: Option<&str>) -> Reply {
    let mut req = http.get(url).query(query).header(reqwest::header::ACCEPT, accept);
    if let Some(agent) = agent {
        req = req.header(reqwest::header::USER_AGENT, agent);
    }
    // не подключиться или не дождаться — сервис недоступен; прочие сбои — просто нет ответа
    let down = |e: &reqwest::Error| if e.is_connect() || e.is_timeout() { Reply::Down } else { Reply::Failed };
    let resp = match req.send().await {
        Ok(resp) => resp,
        Err(e) => return down(&e),
    };
    match resp.status().as_u16() {
        200..=299 => match resp.text().await {
            Ok(body) => Reply::Body(body),
            Err(e) => down(&e),
        },
        401 => Reply::Rejected,
        404 => Reply::Missing,
        _ => Reply::Failed,
    }
}

/// Убирает карточку из идущих, когда поиск кончился (и когда он упал).
struct Leave {
    client: Arc<TmdbClient>,
    card: i64,
}

impl Drop for Leave {
    fn drop(&mut self) {
        lock(&self.client.in_flight).remove(&self.card);
    }
}

impl TmdbClient {
    /// `base` — API TMDB (`https://api.themoviedb.org/3`), `wikidata` — адрес запросов SPARQL, `cache` — своя папка.
    pub fn new(base: &str, wikidata: &str, key: String, cache: DiskCache) -> Self {
        // переадресацию не выполняем: ключ в адресе ушёл бы на чужой адрес
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("клиент HTTP для TMDB");
        Self {
            http,
            base: base.trim_end_matches('/').to_string(),
            wikidata: wikidata.to_string(),
            key: key.trim().to_string(),
            cache,
            budget: BUDGET,
            pause: PAUSE,
            down_pause: DOWN_PAUSE,
            rejected: Mutex::new(None),
            down: Mutex::new(None),
            in_flight: Mutex::new(HashMap::new()),
            posters: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::limited(5))
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(TOTAL_TIMEOUT)
                .build()
                .expect("клиент HTTP для обложек"),
            poster_base: None,
        }
    }

    /// Только для тестов: обложки Кинопоиска брать не с их хоста, а с `base` (тот же путь).
    pub fn with_poster_base(mut self, base: &str) -> Self {
        self.poster_base = Some(base.trim_end_matches('/').to_string());
        self
    }

    /// Тайм-ауты запросов к TMDB и Викиданным: на подключение и на весь запрос (в работе — 3 и 8 с).
    pub fn with_timeouts(mut self, connect: Duration, total: Duration) -> Self {
        self.http = reqwest::Client::builder()
            .connect_timeout(connect)
            .timeout(total)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("клиент HTTP для TMDB");
        self
    }

    /// Сколько TMDB и Викиданные не спрашиваются, когда оказались недоступны (в работе — 5 минут).
    pub fn with_down_pause(mut self, d: Duration) -> Self {
        self.down_pause = d;
        self
    }

    /// TMDB или Викиданные недавно были недоступны (меньше `down_pause` назад): в сеть не ходим, фото — из кэша.
    pub fn unreachable(&self) -> bool {
        lock(&self.down).is_some_and(|at| at.elapsed() < self.down_pause)
    }

    /// В сеть сейчас не ходим: ключ не принят (пауза) или сервисы недоступны.
    fn resting(&self) -> bool {
        self.paused() || self.unreachable()
    }

    /// Сервис не ответил вовсе: пауза для TMDB и Викиданных.
    fn note_down(&self, reply: &Reply) {
        if matches!(reply, Reply::Down) {
            *lock(&self.down) = Some(Instant::now());
        }
    }

    /// Сколько карточка ждёт фото (в работе — 4 с).
    pub fn with_budget(mut self, d: Duration) -> Self {
        self.budget = d;
        self
    }

    /// Сколько TMDB не спрашивается после отказа 401 (в работе — 10 минут).
    pub fn with_pause(mut self, d: Duration) -> Self {
        self.pause = d;
        self
    }

    pub fn cache(&self) -> &DiskCache {
        &self.cache
    }

    /// TMDB не принял ключ: последний его ответ — 401 (до первого ответа, который ключ принял).
    pub fn key_rejected(&self) -> bool {
        lock(&self.rejected).is_some()
    }

    /// После отказа 401 прошло меньше паузы: TMDB не спрашивается, фото — только из кэша.
    pub fn paused(&self) -> bool {
        lock(&self.rejected).is_some_and(|at| at.elapsed() < self.pause)
    }

    /// Что ответ TMDB говорит о ключе и о связи: 401 — ключ не принят; ответ, данный ключу (2xx, 404), — принят;
    /// нет связи — пауза.
    fn note(&self, reply: &Reply) {
        self.note_down(reply);
        let mut rejected = lock(&self.rejected);
        match reply {
            Reply::Rejected => *rejected = Some(Instant::now()),
            Reply::Body(_) | Reply::Missing => *rejected = None,
            Reply::Down | Reply::Failed => {}
        }
    }

    /// Запрос к API TMDB с ключом; на паузе (ключ не принят или нет связи) в сеть не идёт.
    async fn tmdb(&self, path: &str, extra: &[(&str, &str)]) -> Reply {
        if self.resting() {
            return Reply::Failed;
        }
        let mut query: Vec<(&str, &str)> = vec![("api_key", self.key.as_str())];
        query.extend_from_slice(extra);
        let reply = send(&self.http, &format!("{}{path}", self.base), &query, "application/json", None).await;
        self.note(&reply);
        reply
    }

    /// Ответ TMDB из кэша (месяц) или из сети (годный — в кэш). 404 — `Got(None)`, в кэш не пишется.
    async fn cached_or_get<T>(&self, key: &str, path: &str, extra: &[(&str, &str)], parse: fn(&str) -> Option<T>) -> Step<Option<T>> {
        if let Some(v) = self.cache.get(key, TTL_CREDITS, now()).as_deref().and_then(parse) {
            return Step::Got(Some(v));
        }
        match self.tmdb(path, extra).await {
            Reply::Body(body) => match parse(&body) {
                Some(v) => {
                    let _ = self.cache.put(key, &body, now());
                    Step::Got(Some(v))
                }
                None => Step::Failed,
            },
            Reply::Missing => Step::Got(None),
            Reply::Rejected => Step::Rejected,
            Reply::Down | Reply::Failed => Step::Failed,
        }
    }

    /// Состав названия на TMDB по номеру IMDb: актёры и съёмочная группа. TMDB названия не знает — пустой состав.
    async fn credits(&self, imdb: &str) -> Step<Vec<Credit>> {
        let find = self.cached_or_get(&format!("tmdb-find-{imdb}"), &format!("/find/{imdb}"), &[("external_source", "imdb_id")], parse_find).await;
        let path = match find {
            Step::Got(Some(Some(path))) => path,
            Step::Got(_) => return Step::Got(Vec::new()),
            Step::Failed => return Step::Failed,
            Step::Rejected => return Step::Rejected,
        };
        match self.cached_or_get(&format!("tmdb-credits-{imdb}"), &path, &[("language", "ru-RU")], parse_credits).await {
            Step::Got(list) => Step::Got(list.unwrap_or_default()),
            Step::Failed => Step::Failed,
            Step::Rejected => Step::Rejected,
        }
    }

    /// Номера TMDB людей по их номерам Кинопоиска — одним запросом к Викиданным. Запрос не удался — `None`; Викиданные
    /// недоступны — пауза и для них, и для TMDB.
    async fn wikidata(&self, people: &[&PersonRef]) -> Option<HashMap<i64, i64>> {
        if self.resting() {
            return None;
        }
        let values: Vec<String> = people.iter().map(|p| format!("\"{}\"", p.kp_id)).collect();
        let query = format!("SELECT ?kp ?tmdb WHERE {{ VALUES ?kp {{ {} }} ?p wdt:P2604 ?kp ; wdt:P4985 ?tmdb }}", values.join(" "));
        let agent = format!("kinopoisk-plex-agent/{}", env!("CARGO_PKG_VERSION"));
        let query = [("format", "json"), ("query", query.as_str())];
        let reply = send(&self.http, &self.wikidata, &query, "application/sparql-results+json", Some(&agent)).await;
        // 401 Викиданных о ключе TMDB ничего не говорит: здесь важна только связь
        self.note_down(&reply);
        match reply {
            Reply::Body(body) => parse_sparql(&body),
            _ => None,
        }
    }

    /// Запоминает окончательный ответ о человеке: фото есть (полгода) или его точно нет (месяц).
    fn remember(&self, kp_id: i64, path: Option<&str>) {
        let body = serde_json::json!({ "path": path }).to_string();
        let _ = self.cache.put(&person_key(kp_id), &body, now());
    }

    /// Что помнится о человеке: `Some(Some(путь))` — фото есть, `Some(None)` — фото точно нет, `None` — не знаем
    /// (записи нет, она не читается или устарела).
    fn known(&self, kp_id: i64, now: i64) -> Option<Option<String>> {
        #[derive(Deserialize)]
        struct Record {
            path: Option<String>,
        }
        let key = person_key(kp_id);
        let record: Record = serde_json::from_str(&self.cache.get(&key, TTL_FOUND, now)?).ok()?;
        match photo_path(record.path) {
            Some(path) => Some(Some(path)),
            None => self.cache.get(&key, TTL_NONE, now).map(|_| None),
        }
    }

    /// По кэшу: найденные фото и люди, о которых ничего не известно (без повторов).
    fn cached<'a>(&self, people: &'a [PersonRef]) -> (HashMap<i64, String>, Vec<&'a PersonRef>) {
        let now = now();
        let mut seen = HashSet::new();
        let (mut found, mut open) = (HashMap::new(), Vec::new());
        for p in people.iter().filter(|p| seen.insert(p.kp_id)) {
            match self.known(p.kp_id, now) {
                Some(Some(path)) => {
                    found.insert(p.kp_id, path);
                }
                Some(None) => {}
                None => open.push(p),
            }
        }
        (found, open)
    }

    /// Фото людей по их номерам TMDB (`(номер Кинопоиска, номер TMDB)`), не больше `PERSON_JOBS` запросов сразу.
    /// Найденное — в `found`; окончательные ответы — в кэш.
    async fn by_tmdb_id(&self, hits: Vec<(i64, i64)>, found: &mut HashMap<i64, String>) {
        if hits.is_empty() || self.resting() {
            return;
        }
        let slots = Arc::new(Semaphore::new(PERSON_JOBS));
        let stop = Arc::new(AtomicBool::new(false));
        let mut jobs = JoinSet::new();
        for (kp_id, tmdb_id) in hits {
            let (http, url, key) = (self.http.clone(), format!("{}/person/{tmdb_id}", self.base), self.key.clone());
            let (slots, stop) = (slots.clone(), stop.clone());
            jobs.spawn(async move {
                let Ok(_slot) = slots.acquire_owned().await else { return (kp_id, Reply::Failed) };
                // ключ уже не принят или TMDB недоступен: остальных не спрашиваем
                if stop.load(Ordering::Relaxed) {
                    return (kp_id, Reply::Failed);
                }
                let reply = send(&http, &url, &[("api_key", key.as_str())], "application/json", None).await;
                if matches!(reply, Reply::Rejected | Reply::Down) {
                    stop.store(true, Ordering::Relaxed);
                }
                (kp_id, reply)
            });
        }
        let mut refused = false;
        #[derive(Deserialize)]
        struct Person {
            #[serde(default)]
            profile_path: Option<String>,
        }
        while let Some(joined) = jobs.join_next().await {
            let Ok((kp_id, reply)) = joined else { continue };
            self.note(&reply);
            refused |= matches!(reply, Reply::Rejected);
            match reply {
                Reply::Body(body) => {
                    if let Ok(person) = serde_json::from_str::<Person>(&body) {
                        match photo_path(person.profile_path) {
                            Some(path) => {
                                self.remember(kp_id, Some(&path));
                                found.insert(kp_id, path);
                            }
                            None => self.remember(kp_id, None),
                        }
                    }
                }
                // такого человека на TMDB нет
                Reply::Missing => self.remember(kp_id, None),
                Reply::Rejected | Reply::Down | Reply::Failed => {}
            }
        }
        // отказ 401 главнее ответов, пришедших после него
        if refused {
            *lock(&self.rejected) = Some(Instant::now());
        }
    }

    /// Фото TMDB для людей карточки: номер человека на Кинопоиске → `profile_path` (`/abc.jpg`). Кого нет в ответе —
    /// фото с Кинопоиска. Сначала кэш; затем состав названия (по номеру IMDb `imdb`) и сравнение имён; кто не нашёлся —
    /// одним запросом к Викиданным и по номеру TMDB. Запоминаются только окончательные ответы: сбой сети, 429, 5xx
    /// и 401 оставляют человека неизвестным, и в следующий раз его ищут снова.
    pub async fn person_photos(&self, imdb: Option<&str>, people: &[PersonRef]) -> HashMap<i64, String> {
        let (mut found, mut open) = self.cached(people);
        if open.is_empty() || self.resting() {
            return found;
        }
        // «нет в Викиданных» — окончательный ответ, только если состав названия получен (или искать его не по чему)
        let mut sure = true;
        if let Some(imdb) = imdb.map(str::trim).filter(|i| imdb_ok(i)) {
            match self.credits(imdb).await {
                Step::Got(credits) => {
                    let credits = keyed(credits);
                    open.retain(|p| match credit_photo(p, &credits) {
                        Some(path) => {
                            self.remember(p.kp_id, Some(&path));
                            found.insert(p.kp_id, path);
                            false
                        }
                        None => true,
                    });
                }
                Step::Failed => sure = false,
                Step::Rejected => return found,
            }
        }
        if open.is_empty() {
            return found;
        }
        let Some(ids) = self.wikidata(&open).await else { return found };
        let mut hits = Vec::new();
        for p in &open {
            match ids.get(&p.kp_id) {
                Some(&tmdb_id) => hits.push((p.kp_id, tmdb_id)),
                None if sure => self.remember(p.kp_id, None),
                None => {}
            }
        }
        self.by_tmdb_id(hits, &mut found).await;
        found
    }

    /// Картинки названия из кэша (месяц): `Some` — ответ уже есть (в том числе «картинок нет»), `None` — не знаем.
    pub fn cached_title_art(&self, kind: TitleKind, kp_id: i64) -> Option<TitleArt> {
        let body = self.cache.get(&format!("tmdb-title-{}-{kp_id}", kind.word()), TTL_TITLE, now())?;
        let art: TitleArt = serde_json::from_str(&body).ok()?;
        Some(TitleArt { backdrop: photo_path(art.backdrop), poster: photo_path(art.poster) })
    }

    /// Фон и обложка названия на TMDB. Сначала кэш; с номером IMDb — тот же ответ `/find`, что и для людей (первое из
    /// `tv_results`, иначе из `movie_results`); без номера или если `/find` ничего не нашёл — поиск по русскому названию
    /// (и году, если он известен) с проверкой названия и года (`pick`). Окончательный ответ (нашлось или точно нет)
    /// запоминается на месяц; сбой сети, 5xx, 401 и пауза — `None` без записи.
    pub async fn title_art(&self, kind: TitleKind, t: &TitleRef) -> Option<TitleArt> {
        if let Some(art) = self.cached_title_art(kind, t.kp_id) {
            return Some(art);
        }
        if self.resting() {
            return None;
        }
        let mut art = None;
        if let Some(imdb) = t.imdb.as_deref().map(str::trim).filter(|i| imdb_ok(i)) {
            match self.cached_or_get(&format!("tmdb-find-{imdb}"), &format!("/find/{imdb}"), &[("external_source", "imdb_id")], parse_found).await {
                Step::Got(Some(Some(found))) => art = Some(found.art),
                Step::Got(_) => {}
                Step::Failed | Step::Rejected => return None,
            }
        }
        let art = match art {
            Some(art) => art,
            None => self.search_art(kind, t).await?,
        };
        let _ = self.cache.put(&format!("tmdb-title-{}-{}", kind.word(), t.kp_id), &serde_json::to_string(&art).unwrap_or_default(), now());
        Some(art)
    }

    /// Поиск названия на TMDB по русскому (нет его — по оригинальному) названию и году. Ничего не подошло — пустой ответ.
    async fn search_art(&self, kind: TitleKind, t: &TitleRef) -> Option<TitleArt> {
        let clean = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let (ru, original) = (clean(&t.title_ru), clean(&t.title_original));
        let Some(query) = ru.clone().or_else(|| original.clone()) else { return Some(TitleArt::default()) };
        let titles: Vec<String> = [ru, original].into_iter().flatten().map(|n| name_key(&n)).filter(|n| !n.is_empty()).collect();
        let year = t.year.filter(|y| *y > 1800).map(|y| y.to_string());
        let mut params: Vec<(&str, &str)> = vec![("query", query.as_str()), ("language", "ru-RU")];
        if let Some(y) = year.as_deref() {
            params.push((if kind == TitleKind::Tv { "first_air_date_year" } else { "year" }, y));
        }
        match self.tmdb(&format!("/search/{}", kind.word()), &params).await {
            Reply::Body(body) => {
                let hits = parse_search(&body)?;
                Some(pick(&hits, &titles, t.year).map_or_else(TitleArt::default, |h| TitleArt {
                    backdrop: photo_path(h.backdrop_path.clone()),
                    poster: photo_path(h.poster_path.clone()),
                }))
            }
            Reply::Missing => Some(TitleArt::default()),
            Reply::Rejected | Reply::Down | Reply::Failed => None,
        }
    }

    /// Настоящая ли обложка у названия на Кинопоиске. Для названия без обложки Кинопоиск отдаёт по тому же адресу
    /// небольшую заглушку PNG, а настоящие обложки — JPEG: смотрим начало файла (не больше 4 КБ). Ответ помнится месяц
    /// (`poster-ok-<номер>`); не скачалось — считаем настоящей и не запоминаем.
    pub async fn poster_is_real(&self, kp_id: i64, url: &str) -> bool {
        let key = format!("poster-ok-{kp_id}");
        if let Some(real) = self.cache.get(&key, TTL_POSTER, now()).and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok()?["real"].as_bool()) {
            return real;
        }
        let fetch = match &self.poster_base {
            Some(base) => {
                let path = url.split_once("://").and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..])).unwrap_or("/");
                format!("{base}{path}")
            }
            None => url.to_string(),
        };
        let Ok(mut resp) = self.posters.get(fetch).send().await else { return true };
        if !resp.status().is_success() {
            return true;
        }
        let mut head = Vec::new();
        while head.len() < 3 {
            match resp.chunk().await {
                Ok(Some(chunk)) => head.extend_from_slice(&chunk[..chunk.len().min(POSTER_PEEK - head.len())]),
                Ok(None) => break,
                Err(_) => return true,
            }
        }
        let real = head.starts_with(&[0xFF, 0xD8, 0xFF]);
        let _ = self.cache.put(&key, &serde_json::json!({ "real": real }).to_string(), now());
        real
    }

    /// JSON для карточки из TMDB: свежий кэш → сеть (годный — в кэш; 404 — отметка «нет такого» на день) → после сбоя
    /// копия любого возраста. Сбой без копии — `Unavailable`; 404 или отметка — `NotFound`.
    async fn card_json<T: serde::de::DeserializeOwned>(&self, key: &str, path: &str, extra: &[(&str, &str)], ttl: i64) -> Result<Got<T>, CardFail> {
        let parse = |b: String| serde_json::from_str::<T>(&b).ok();
        if let Some(value) = self.cache.get(key, ttl, now()).and_then(parse) {
            return Ok(Got { value, from_cache: true, stale: false });
        }
        let gone = format!("{key}-gone");
        if self.cache.get(&gone, TTL_GONE, now()).is_some() {
            return Err(CardFail::NotFound);
        }
        let stale = || self.cache.get_stale(key).and_then(parse).map(|value| Got { value, from_cache: true, stale: true }).ok_or(CardFail::Unavailable);
        match self.tmdb(path, extra).await {
            Reply::Body(body) => match serde_json::from_str::<T>(&body) {
                Ok(value) => {
                    let _ = self.cache.put(key, &body, now());
                    Ok(Got { value, from_cache: false, stale: false })
                }
                Err(_) => stale(),
            },
            Reply::Missing => {
                let _ = self.cache.put(&gone, "1", now());
                Err(CardFail::NotFound)
            }
            Reply::Rejected | Reply::Down | Reply::Failed => stale(),
        }
    }

    /// Фильм с актёрами, датами выхода (для возрастного рейтинга) и номером IMDb.
    pub async fn movie(&self, id: i64) -> Result<Got<crate::tmdb_model::TmdbMovie>, CardFail> {
        let extra = [("language", "ru-RU"), ("append_to_response", "credits,release_dates,external_ids")];
        self.card_json(&format!("tmdb-movie-{id}"), &format!("/movie/{id}"), &extra, TTL_CARD).await
    }

    /// Сериал с актёрами всех сезонов, возрастными рейтингами и номером IMDb.
    pub async fn show(&self, id: i64) -> Result<Got<crate::tmdb_model::TmdbShow>, CardFail> {
        let extra = [("language", "ru-RU"), ("append_to_response", "aggregate_credits,content_ratings,external_ids")];
        self.card_json(&format!("tmdb-tv-{id}"), &format!("/tv/{id}"), &extra, TTL_CARD).await
    }

    /// Сезон сериала с сериями.
    pub async fn season(&self, id: i64, n: u32) -> Result<Got<crate::tmdb_model::TmdbSeason>, CardFail> {
        self.card_json(&format!("tmdb-season-{id}-{n}"), &format!("/tv/{id}/season/{n}"), &[("language", "ru-RU")], TTL_SEASON).await
    }

    /// Обложки и фоны названия (русские, без языка, английские).
    pub async fn title_images(&self, kind: TitleKind, id: i64) -> Result<Got<crate::tmdb_model::TmdbImages>, CardFail> {
        let (key, path) = (format!("tmdb-images-{}-{id}", kind.word()), format!("/{}/{id}/images", kind.word()));
        self.card_json(&key, &path, &[("include_image_language", "ru,null,en")], TTL_IMAGES).await
    }

    /// Поиск TMDB для сопоставления: по названию и году (если известен), по-русски; ответ помнится день. Сбой — `None`.
    async fn search_hits(&self, kind: TitleKind, query: &str, year: Option<i32>) -> Option<Vec<Hit>> {
        let year = year.filter(|y| *y > 1800).map(|y| y.to_string());
        let digest: String = Sha1::digest(format!("{query}|{}", year.as_deref().unwrap_or("")).as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        let key = format!("tmdb-search-{}-{digest}", kind.word());
        if let Some(hits) = self.cache.get(&key, TTL_SEARCH, now()).and_then(|b| parse_search(&b)) {
            return Some(hits);
        }
        let mut params: Vec<(&str, &str)> = vec![("query", query), ("language", "ru-RU")];
        if let Some(y) = year.as_deref() {
            params.push((if kind == TitleKind::Tv { "first_air_date_year" } else { "year" }, y));
        }
        match self.tmdb(&format!("/search/{}", kind.word()), &params).await {
            Reply::Body(body) => {
                let hits = parse_search(&body)?;
                let _ = self.cache.put(&key, &body, now());
                Some(hits)
            }
            _ => None,
        }
    }

    /// Название на TMDB для сопоставления — по тому же правилу, что и фон (`pick`): название совпало, год ±1; года нет —
    /// единственное точное совпадение. Не нашлось или TMDB не ответил — `None`.
    pub async fn match_title(&self, kind: TitleKind, title: &str, year: Option<i32>) -> Option<TitleHit> {
        let titles: Vec<String> = Some(name_key(title)).filter(|t| !t.is_empty()).into_iter().collect();
        if titles.is_empty() {
            return None;
        }
        let hits = self.search_hits(kind, title.trim(), year).await?;
        pick(&hits, &titles, year).and_then(Hit::brief)
    }

    /// Варианты для ручного выбора: результаты поиска, у которых совпало название (год не важен), не больше `max`.
    pub async fn title_candidates(&self, kind: TitleKind, title: &str, year: Option<i32>, max: usize) -> Vec<TitleHit> {
        let titles: Vec<String> = Some(name_key(title)).filter(|t| !t.is_empty()).into_iter().collect();
        if titles.is_empty() {
            return Vec::new();
        }
        let hits = self.search_hits(kind, title.trim(), year).await.unwrap_or_default();
        hits.iter().filter(|h| title_named(h, &titles)).filter_map(Hit::brief).take(max).collect()
    }

    /// `person_photos` для карточки `card` (номер Кинопоиска) не дольше `budget`. Поиск идёт отдельной задачей: не
    /// дождались — он продолжается и пополняет кэш, а карточка берёт то, что уже в кэше. Пока поиск для этой карточки
    /// идёт, второй не начинается: второй запрос карточки ждёт первого. Всё в кэше или TMDB на паузе (ключ не принят,
    /// нет связи) — сразу из кэша.
    pub async fn photos_for_card(self: &Arc<Self>, card: i64, imdb: Option<String>, people: Vec<PersonRef>) -> HashMap<i64, String> {
        let (found, open) = self.cached(&people);
        if open.is_empty() || self.resting() {
            return found;
        }
        let mut done = {
            let mut running = lock(&self.in_flight);
            match running.get(&card) {
                Some(rx) => rx.clone(),
                None => {
                    let (tx, rx) = watch::channel(None);
                    running.insert(card, rx.clone());
                    let (this, people) = (Arc::clone(self), people.clone());
                    tokio::spawn(async move {
                        let _leave = Leave { client: this.clone(), card };
                        let photos = this.person_photos(imdb.as_deref(), &people).await;
                        let _ = tx.send(Some(Arc::new(photos)));
                    });
                    rx
                }
            }
        };
        let ready = match tokio::time::timeout(self.budget, done.wait_for(Option::is_some)).await {
            Ok(Ok(photos)) => photos.clone(),
            _ => None,
        };
        match ready {
            Some(photos) => (*photos).clone(),
            // не дождались (или поиск упал): что успело лечь в кэш
            None => self.cached(&people).0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(kp_id: i64, ru: Option<&str>, en: Option<&str>) -> PersonRef {
        PersonRef { kp_id, name_ru: ru.map(String::from), name_en: en.map(String::from) }
    }

    #[test]
    fn names_compare_without_case_yo_and_punctuation() {
        assert_eq!(name_key("  Пётр   ОЛЕЙНИКОВ "), "петр олейников");
        assert_eq!(name_key("Сергей Бодров мл."), "сергей бодров мл");
        assert_eq!(name_key("Jean-Paul O'Neil"), "jeanpaul oneil");
        assert_eq!(name_key("…"), "");
    }

    #[test]
    fn profile_paths_are_checked() {
        assert_eq!(photo_path(Some("/abc_D-1.jpg".into())).as_deref(), Some("/abc_D-1.jpg"));
        for bad in ["abc.jpg", "/", "/a/b.jpg", "/a b.jpg", "/a?.jpg", "//x.jpg"] {
            assert_eq!(photo_path(Some(bad.into())), None, "{bad}");
        }
        assert_eq!(photo_path(None), None);
    }

    #[test]
    fn imdb_ids_are_checked() {
        assert!(imdb_ok("tt0118767"));
        for bad in ["tt", "0118767", "tt01187x7", "tt0118767/../x", "tt12345678901"] {
            assert!(!imdb_ok(bad), "{bad}");
        }
    }

    #[test]
    fn find_prefers_series_and_sparql_takes_first_number() {
        assert_eq!(parse_find(r#"{"movie_results":[{"id":7}],"tv_results":[{"id":9}]}"#), Some(Some("/tv/9/aggregate_credits".into())));
        assert_eq!(parse_find(r#"{"movie_results":[{"id":7}],"tv_results":[]}"#), Some(Some("/movie/7/credits".into())));
        assert_eq!(parse_find(r#"{"movie_results":[],"tv_results":null}"#), Some(None));
        assert_eq!(parse_find("не json"), None);
        let ids = parse_sparql(
            r#"{"head":{"vars":["kp","tmdb"]},"results":{"bindings":[
                {"kp":{"type":"literal","value":"25250"},"tmdb":{"type":"literal","value":"111"}},
                {"kp":{"type":"literal","value":"25250"},"tmdb":{"type":"literal","value":"222"}},
                {"kp":{"type":"literal","value":"x"},"tmdb":{"type":"literal","value":"3"}}]}}"#,
        )
        .unwrap();
        assert_eq!(ids, HashMap::from([(25250, 111)]));
        assert_eq!(parse_sparql("{}"), None);
    }

    #[test]
    fn search_hits_need_the_title_and_a_close_year() {
        let hit = |title: &str, date: &str| serde_json::from_value::<Hit>(serde_json::json!({ "title": title, "release_date": date })).unwrap();
        let titles = vec![name_key("Брат")];
        for (date, ok) in [("1996-12-31", true), ("1998-01-01", true), ("1995-12-31", false), ("1999-01-01", false), ("", false)] {
            assert_eq!(pick(&[hit("Брат", date)], &titles, Some(1997)).is_some(), ok, "{date}");
        }
        assert!(pick(&[hit("Брат 2", "1997-01-01")], &titles, Some(1997)).is_none());
        // года нет — только единственное точное совпадение
        assert!(pick(&[hit("Брат", "1997-01-01")], &titles, None).is_some());
        assert!(pick(&[hit("Брат", "1997-01-01"), hit("Брат", "2011-01-01")], &titles, None).is_none());
        // находка из /find несёт и картинки (пути проверяются)
        let found = parse_found(r#"{"movie_results":[{"id":5,"backdrop_path":"/b.jpg","poster_path":"bad"}],"tv_results":[]}"#).unwrap().unwrap();
        assert_eq!((found.credits.as_str(), found.art.backdrop.as_deref(), found.art.poster), ("/movie/5/credits", Some("/b.jpg"), None));
    }

    #[test]
    fn credit_match_needs_a_name_and_a_photo() {
        let credits = keyed(vec![
            Credit { name: Some("Sergei Bodrov Jr.".into()), original_name: Some("Сергей Бодров мл.".into()), profile_path: Some("/a.jpg".into()) },
            Credit { name: Some("Viktor Sukhorukov".into()), original_name: None, profile_path: None },
            Credit { name: Some("Viktor Sukhorukov".into()), original_name: None, profile_path: Some("/b.jpg".into()) },
            Credit { name: Some("Без Фото".into()), original_name: None, profile_path: None },
        ]);
        assert_eq!(credit_photo(&person(1, Some("Сергей Бодров  мл"), None), &credits).as_deref(), Some("/a.jpg"));
        assert_eq!(credit_photo(&person(2, Some("Виктор Сухоруков"), Some("VIKTOR SUKHORUKOV")), &credits).as_deref(), Some("/b.jpg"));
        assert_eq!(credit_photo(&person(3, Some("Без фото"), None), &credits), None);
        assert_eq!(credit_photo(&person(4, None, None), &credits), None);
        assert_eq!(credit_photo(&person(5, Some("Кто-то Другой"), None), &credits), None);
    }
}
