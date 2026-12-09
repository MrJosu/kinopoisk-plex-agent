//! Обрезка фото людей по лицу. Plex показывает человека кругом, вырезанным из середины картинки, а забирать картинки с
//! самого провайдера (адрес в домашней сети) не станет. Поэтому провайдер сам находит лицо на исходном фото и просит
//! общедоступный сервис картинок (wsrv.nl) вырезать нужный прямоугольник параметрами адреса (`FACE_IMAGE_PROXY`).
//!
//! Лицо ищет детектор SeetaFace (библиотека rustface, BSD 2-Clause); модель вшита в программу (`assets/`). Исходник
//! скачивается, разбирается и проверяется здесь же; запоминаются только окончательные ответы: «вот лицо» или «лица нет»
//! (и «это не картинка»). Сбой скачивания — не ответ: в следующий раз фото пробуется снова.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use image::GrayImage;
use serde::Deserialize;
use sha1::{Digest, Sha1};
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinSet;

use crate::kp::cache::DiskCache;
use crate::person_photo::decode_limited;

/// Модель детектора лиц SeetaFace (фронтальные лица).
static MODEL_BYTES: &[u8] = include_bytes!("../assets/seeta_fd_frontal_v1.0.bin");

/// Ширина прямоугольника — столько ширин лица; центр выше середины лица на эту долю его ширины (чтобы вошли волосы).
const K: f64 = 1.8;
const UP: f64 = 0.08;
/// Когда квадрат вокруг лица не помещается в фото: высота не больше стольких ширин (по бокам — тёмные поля).
pub const MAXR: f64 = 1.25;
/// Прямоугольник меньше этого по стороне сервису картинок не заказываем.
const MIN_SIDE: u32 = 20;
/// Настройки детектора: те, с которыми его проверяли на настоящих фото.
const MIN_FACE: u32 = 40;
const SCORE: f64 = 2.0;
const PYRAMID: f32 = 0.8;
const STEP: u32 = 4;

const DAY: i64 = 86_400;
/// Ответ о фото помнится полгода.
const TTL: i64 = 180 * DAY;
/// Исходник больше этого не скачиваем.
const MAX_SOURCE: usize = 2 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(8);
/// Скачиваний одновременно не больше стольких (на всю программу), поисков лица — стольких.
const DOWNLOADS: usize = 8;
const DETECTIONS: usize = 2;
/// Сколько карточка ждёт фото людей вместе: TMDB и лица (отсчёт — от начала поиска фото TMDB).
pub const BUDGET: Duration = Duration::from_secs(5);
/// Обрезаются фото только стольких первых актёров.
pub const FACE_ACTORS: usize = 30;

/// Прямоугольник вокруг лица в точках исходного фото: левый верхний угол, ширина, высота.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Лицо, найденное детектором: левый верхний угол рамки и её ширина.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Face {
    pub x: i32,
    pub y: i32,
    pub size: u32,
}

/// Детектор лиц: по серой картинке — самое широкое лицо. В работе — `seeta`, в тестах — подделка.
pub type Detect = Arc<dyn Fn(&GrayImage) -> Option<Face> + Send + Sync>;

/// Прямоугольник для сервиса картинок по фото `w`×`h` и лицу. Свободное фото — квадрат со стороной `K` ширин лица,
/// центр чуть выше середины лица. Тесное — во всю ширину фото, высота не больше `MAXR` ширин; если упирается
/// высота — квадрат по высоте. Прямоугольник сдвигается внутрь фото; дробные части отбрасываются.
pub fn plan(w: u32, h: u32, face: Face) -> (u32, u32, u32, u32) {
    let (w, h) = (f64::from(w), f64::from(h));
    let (x, y, s) = (f64::from(face.x), f64::from(face.y), f64::from(face.size));
    let d = K * s;
    let (cx, cy) = (x + s / 2.0, y + s / 2.0 - UP * s);
    let (mut cw, ch);
    if d <= w && d <= h {
        cw = d;
        ch = d;
    } else {
        cw = w.min(d);
        ch = h.min(d).min(MAXR * cw);
        if ch < cw {
            cw = ch;
        }
    }
    let left = (cx - cw / 2.0).max(0.0).min(w - cw);
    let top = (cy - ch / 2.0).max(0.0).min(h - ch);
    (left as u32, top as u32, cw as u32, ch as u32)
}

/// Прямоугольник вокруг лица на фото (JPEG или PNG). Не картинка, лица нет, прямоугольник слишком мал — `None`.
pub fn crop_of(bytes: &[u8], detect: &Detect) -> Option<Crop> {
    let img = decode_limited(bytes).ok()?;
    let gray = img.to_luma8();
    let (w, h) = gray.dimensions();
    let face = detect(&gray)?;
    let (x, y, cw, ch) = plan(w, h, face);
    (cw >= MIN_SIDE && ch >= MIN_SIDE).then_some(Crop { x, y, w: cw, h: ch })
}

/// Модель детектора, разобранная один раз; не разобралась — `None` (тогда лица не ищутся).
pub fn model() -> Option<&'static rustface::Model> {
    static MODEL: OnceLock<Option<rustface::Model>> = OnceLock::new();
    MODEL.get_or_init(|| rustface::read_model(MODEL_BYTES).ok()).as_ref()
}

/// Настоящий детектор SeetaFace: самое широкое лицо на картинке.
pub fn seeta(gray: &GrayImage) -> Option<Face> {
    let (w, h) = gray.dimensions();
    if w < MIN_FACE || h < MIN_FACE {
        return None;
    }
    let mut detector = rustface::create_detector_with_model(model()?.clone());
    detector.set_min_face_size(MIN_FACE);
    detector.set_score_thresh(SCORE);
    detector.set_pyramid_scale_factor(PYRAMID);
    detector.set_slide_window_step(STEP, STEP);
    let faces = detector.detect(&rustface::ImageData::new(gray.as_raw(), w, h));
    faces.iter().max_by_key(|f| f.bbox().width()).map(|f| Face { x: f.bbox().x(), y: f.bbox().y(), size: f.bbox().width() })
}

/// Замок, который переживает сбой другого потока.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn cache_key(url: &str) -> String {
    let hex: String = Sha1::digest(url.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    format!("face-{hex}")
}

/// Чем кончилось скачивание.
enum Got {
    Bytes(Vec<u8>),
    /// Больше 2 МБ: такое не разбираем — окончательный ответ «не подходит».
    TooBig,
    /// Сеть, тайм-аут, ответ не 2xx: ответа нет.
    Failed,
}

/// Квадраты карточки, когда поиск закончен; `None` — поиск ещё идёт.
type Done = Option<Arc<HashMap<String, Crop>>>;

/// Поиск лиц на фото людей: скачивание, детектор, кэш, срок ожидания карточки.
pub struct FaceFinder {
    http: reqwest::Client,
    cache: DiskCache,
    detect: Detect,
    downloads: Semaphore,
    detections: Semaphore,
    budget: Duration,
    /// Для тестов: откуда на самом деле скачивать (схема и хост адреса фото заменяются этим началом).
    download_base: Option<String>,
    /// Карточки (номер Кинопоиска), для которых поиск уже идёт.
    in_flight: Mutex<HashMap<i64, watch::Receiver<Done>>>,
}

/// Убирает карточку из идущих, когда поиск кончился (и когда он упал).
struct Leave {
    finder: Arc<FaceFinder>,
    card: i64,
}

impl Drop for Leave {
    fn drop(&mut self) {
        lock(&self.finder.in_flight).remove(&self.card);
    }
}

impl FaceFinder {
    /// `cache` — своя папка; `detect` — детектор (в работе — `Arc::new(seeta)`).
    pub fn new(cache: DiskCache, detect: Detect) -> Self {
        // фото Кинопоиска переадресуются на другой сервер картинок: переадресации разрешены, заголовков нет
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(5))
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .build()
            .expect("клиент HTTP для фото");
        Self {
            http,
            cache,
            detect,
            downloads: Semaphore::new(DOWNLOADS),
            detections: Semaphore::new(DETECTIONS),
            budget: BUDGET,
            download_base: None,
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    /// Общий срок ожидания фото людей карточкой (в работе — 5 с).
    pub fn with_budget(mut self, d: Duration) -> Self {
        self.budget = d;
        self
    }

    /// Только для тестов: скачивать не с хоста адреса фото, а с `base` (тот же путь).
    pub fn with_download_base(mut self, base: &str) -> Self {
        self.download_base = Some(base.trim_end_matches('/').to_string());
        self
    }

    pub fn cache(&self) -> &DiskCache {
        &self.cache
    }

    /// Адрес, по которому фото скачивается на самом деле.
    fn fetch_url(&self, url: &str) -> String {
        let Some(base) = &self.download_base else { return url.to_string() };
        let path = url.split_once("://").and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..])).unwrap_or("/");
        format!("{base}{path}")
    }

    /// Что помнится о фото: `Some(Some(квадрат))`, `Some(None)` — лица нет, `None` — не знаем.
    fn known(&self, url: &str, now: i64) -> Option<Option<Crop>> {
        #[derive(Deserialize)]
        struct Record {
            crop: Option<[u32; 4]>,
        }
        let record: Record = serde_json::from_str(&self.cache.get(&cache_key(url), TTL, now)?).ok()?;
        Some(record.crop.map(|[x, y, w, h]| Crop { x, y, w, h }))
    }

    fn remember(&self, url: &str, crop: Option<&Crop>) {
        let body = match crop {
            Some(c) => serde_json::json!({ "crop": [c.x, c.y, c.w, c.h] }),
            None => serde_json::json!({ "crop": null }),
        };
        let _ = self.cache.put(&cache_key(url), &body.to_string(), now());
    }

    /// По кэшу: найденные квадраты и фото, о которых ничего не известно (без повторов).
    fn cached(&self, urls: &[String]) -> (HashMap<String, Crop>, Vec<String>) {
        let now = now();
        let (mut found, mut open) = (HashMap::new(), Vec::new());
        for url in urls {
            if found.contains_key(url) || open.contains(url) {
                continue;
            }
            match self.known(url, now) {
                Some(Some(c)) => {
                    found.insert(url.clone(), c);
                }
                Some(None) => {}
                None => open.push(url.clone()),
            }
        }
        (found, open)
    }

    /// Исходник целиком, не больше 2 МБ.
    async fn download(&self, url: &str) -> Got {
        let Ok(mut resp) = self.http.get(self.fetch_url(url)).send().await else { return Got::Failed };
        if !resp.status().is_success() {
            return Got::Failed;
        }
        if resp.content_length().is_some_and(|n| n > MAX_SOURCE as u64) {
            return Got::TooBig;
        }
        let mut body = Vec::new();
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    body.extend_from_slice(&chunk);
                    if body.len() > MAX_SOURCE {
                        return Got::TooBig;
                    }
                }
                Ok(None) => return Got::Bytes(body),
                Err(_) => return Got::Failed,
            }
        }
    }

    /// Одно фото: скачать, найти лицо, запомнить окончательный ответ. Сбой скачивания — `None` без записи.
    async fn resolve(&self, url: &str) -> Option<Crop> {
        let got = {
            let Ok(_slot) = self.downloads.acquire().await else { return None };
            self.download(url).await
        };
        let crop = match got {
            Got::Failed => return None,
            Got::TooBig => None,
            Got::Bytes(bytes) => {
                // разбор и детектор — работа процессора: не на потоке запросов и не больше двух сразу
                let Ok(_slot) = self.detections.acquire().await else { return None };
                let detect = self.detect.clone();
                // детектор упал на этом фото — упадёт и в следующий раз: считаем, что лица нет
                tokio::task::spawn_blocking(move || crop_of(&bytes, &detect)).await.unwrap_or(None)
            }
        };
        self.remember(url, crop.as_ref());
        crop
    }

    /// Квадраты лиц для фото `urls` (адрес → квадрат); кого нет в ответе — лица нет или не узнали. Сначала кэш, остальные —
    /// одновременно (скачиваний не больше 8 на всю программу, поисков лица — 2).
    pub async fn crops(self: &Arc<Self>, urls: &[String]) -> HashMap<String, Crop> {
        let (mut found, open) = self.cached(urls);
        let mut jobs = JoinSet::new();
        for url in open {
            let this = Arc::clone(self);
            jobs.spawn(async move {
                let crop = this.resolve(&url).await;
                (url, crop)
            });
        }
        while let Some(joined) = jobs.join_next().await {
            if let Ok((url, Some(crop))) = joined {
                found.insert(url, crop);
            }
        }
        found
    }

    /// `crops` для карточки `card` (номер Кинопоиска) не позже, чем через `budget` от `started` (начала поиска фото людей).
    /// Поиск идёт отдельной задачей: не дождались — он продолжается и пополняет кэш, а карточка берёт то, что уже в кэше.
    /// Пока поиск для этой карточки идёт, второй не начинается.
    pub async fn crops_for_card(self: &Arc<Self>, card: i64, urls: Vec<String>, started: Instant) -> HashMap<String, Crop> {
        let (found, open) = self.cached(&urls);
        if open.is_empty() {
            return found;
        }
        let mut done = {
            let mut running = lock(&self.in_flight);
            match running.get(&card) {
                Some(rx) => rx.clone(),
                None => {
                    let (tx, rx) = watch::channel(None);
                    running.insert(card, rx.clone());
                    let (this, urls) = (Arc::clone(self), urls.clone());
                    tokio::spawn(async move {
                        let _leave = Leave { finder: this.clone(), card };
                        let crops = this.crops(&urls).await;
                        let _ = tx.send(Some(Arc::new(crops)));
                    });
                    rx
                }
            }
        };
        let left = self.budget.saturating_sub(started.elapsed());
        let ready = match tokio::time::timeout(left, done.wait_for(Option::is_some)).await {
            Ok(Ok(crops)) => crops.clone(),
            _ => None,
        };
        match ready {
            Some(crops) => (*crops).clone(),
            // не дождались (или поиск упал): что успело лечь в кэш
            None => self.cached(&urls).0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Luma, Rgb, RgbImage};

    fn face(x: i32, y: i32, size: u32) -> Face {
        Face { x, y, size }
    }

    #[test]
    fn plan_matches_the_approved_rule() {
        // свободное фото: квадрат 1,8 ширины лица, центр на 0,08 ширины выше середины лица
        assert_eq!(plan(600, 900, face(250, 300, 100)), (210, 252, 180, 180));
        // дробные части отбрасываются
        assert_eq!(plan(601, 901, face(251, 301, 101)), (210, 252, 181, 181));
        // тесный портрет: во всю ширину, высота — сколько нужно лицу (меньше 1,25 ширины)
        assert_eq!(plan(300, 475, face(50, 120, 200)), (0, 24, 300, 360));
        // ещё теснее: высота упирается в 1,25 ширины
        assert_eq!(plan(300, 600, face(25, 100, 250)), (0, 17, 300, 375));
        // широкое фото, высоты не хватает: квадрат по высоте
        assert_eq!(plan(800, 300, face(300, 20, 250)), (275, 0, 300, 300));
        // лицо у края: прямоугольник сдвигается внутрь фото
        assert_eq!(plan(600, 900, face(540, 10, 100)), (420, 0, 180, 180));
        assert_eq!(plan(360, 540, face(90, 60, 170)), (22, 0, 306, 306));
    }

    fn png(img: &RgbImage) -> Vec<u8> {
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn crop_of_uses_the_detector() {
        let img = RgbImage::from_fn(600, 900, |x, _| Rgb(if x < 300 { [220, 30, 30] } else { [30, 30, 220] }));
        let fixed: Detect = Arc::new(|g: &GrayImage| (g.width() == 600).then_some(Face { x: 250, y: 300, size: 100 }));
        assert_eq!(crop_of(&png(&img), &fixed), Some(Crop { x: 210, y: 252, w: 180, h: 180 }));
        let none: Detect = Arc::new(|_: &GrayImage| None);
        assert_eq!(crop_of(&png(&img), &none), None);
        assert_eq!(crop_of(b"not an image", &fixed), None);
        // крошечное лицо — прямоугольник меньше 20 точек не заказываем
        let tiny: Detect = Arc::new(|_: &GrayImage| Some(Face { x: 10, y: 10, size: 5 }));
        assert_eq!(crop_of(&png(&img), &tiny), None);
    }

    #[test]
    fn embedded_model_loads_and_finds_no_face_on_a_blank_picture() {
        assert!(model().is_some(), "вшитая модель не разобралась");
        assert_eq!(seeta(&GrayImage::from_pixel(200, 240, Luma([128]))), None);
        assert_eq!(seeta(&GrayImage::from_pixel(30, 30, Luma([128]))), None, "меньше лица — даже не ищем");
    }

    #[test]
    fn download_base_replaces_only_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path().join("faces")).unwrap();
        let f = FaceFinder::new(cache, Arc::new(|_: &GrayImage| None)).with_download_base("http://127.0.0.1:9/");
        assert_eq!(f.fetch_url("https://st.kp.yandex.net/images/actor_iphone/iphone360_1.jpg"), "http://127.0.0.1:9/images/actor_iphone/iphone360_1.jpg");
        assert_eq!(f.fetch_url("https://image.tmdb.org/t/p/h632/a.jpg"), "http://127.0.0.1:9/t/p/h632/a.jpg");
    }
}
