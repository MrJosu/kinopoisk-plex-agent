//! Ответы Кинопоиска → карточка и картинки для Plex. Без сети и ввода-вывода.

pub mod dates;
pub mod episodes;
pub mod images;
pub mod tmdb;
pub mod tv;

use std::collections::{HashMap, HashSet};

use crate::config::{DEFAULT_IMAGE_PROXY, FACE_IMAGE_PROXY, FULL_IMAGE_PROXY, TMDB_IMAGE_BASE, TMDB_IMAGE_PROXY};
use crate::face::{Crop, FACE_ACTORS};
use crate::kp::model::{Distribution, Film, StaffEntry};
use crate::kp::text::norm;
use crate::plex::ids::{item_path, movie_key, Family};
use crate::person_photo::{person_photo_id, proxied};
use crate::plex::types::{GuidRef, Image, Metadata, Person, Rating, Tag};

const MAX_ACTORS: usize = 50;
const IMDB_IMAGE: &str = "imdb://image.rating";
/// Профессии групп людей в карточке: актёры (`Role`), режиссёры, сценаристы, продюсеры.
const ACTORS: &[&str] = &["ACTOR"];
const DIRECTORS: &[&str] = &["DIRECTOR"];
const WRITERS: &[&str] = &["WRITER"];
const PRODUCERS: &[&str] = &["PRODUCER", "PRODUCER_USSR"];

/// Что отдавать в `thumb` у людей.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PersonThumbs {
    /// Адреса Кинопоиска как есть.
    #[default]
    Original,
    /// Через сервис картинок; внутри — шаблон с `{url}`.
    Proxy(String),
    /// С самого провайдера: `<база>/img/person/<id>.jpg`; база — без завершающего `/`.
    Own(String),
}

#[derive(Debug, Clone, Default)]
pub struct MapOptions {
    /// Строка с оценками в начале описания.
    pub summary_ratings: bool,
    /// Зарубежное кино называть по оригиналу (`KP_FOREIGN_TITLES=original`).
    pub foreign_original: bool,
    /// Адреса фото людей; переписываются только фото людей Кинопоиска (из адреса достаётся номер).
    pub person_photos: PersonThumbs,
    /// Фото из TMDB: номер человека на Кинопоиске → `profile_path` (`/abc.jpg`). У кого оно есть, у того в `thumb`
    /// фото TMDB вместо фото Кинопоиска (`tmdb_thumb`).
    pub tmdb_photos: HashMap<i64, String>,
    /// Прямоугольники вокруг лиц: исходное фото (`face_sources`) → прямоугольник. Действуют только у первых
    /// `FACE_ACTORS` актёров и только через сервис картинок по умолчанию («лицо крупнее»).
    pub face_crops: HashMap<String, Crop>,
    /// Замены обложки и фона карточки (из TMDB или кадр Кинопоиска), когда своих у Кинопоиска нет.
    pub art: CardArt,
    /// Год из имени папки: год карточки, если Кинопоиск его не знает. На дату выхода не влияет.
    pub year_hint: Option<i32>,
    /// Чьи номера в ratingKey и GUID: Кинопоиска или TMDB (карточка из TMDB для названия, которого на Кинопоиске нет).
    pub family: Family,
}

/// Замены картинок карточки: адрес обложки вместо заглушки Кинопоиска и адрес фона, когда у Кинопоиска фона нет.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardArt {
    pub poster: Option<String>,
    pub background: Option<String>,
}

/// Картинки карточки: те, что дал Кинопоиск, и замены. Обложка-замена встаёт вместо обложек Кинопоиска (там заглушка),
/// фон-замена — только если фона нет. `thumb` и `art` карточки берутся отсюда же, поэтому совпадают со списком.
fn card_images(film: &Film, art: &CardArt) -> Vec<Image> {
    let mut imgs = images::movie_images(film, &[], &[], &[], &[]);
    if let Some(url) = &art.poster {
        imgs.retain(|i| i.r#type != "coverPoster");
        imgs.insert(0, Image { r#type: "coverPoster".into(), url: url.clone() });
    }
    if let (Some(url), false) = (&art.background, imgs.iter().any(|i| i.r#type == "background")) {
        let at = imgs.iter().position(|i| i.r#type == "clearLogo").unwrap_or(imgs.len());
        imgs.insert(at, Image { r#type: "background".into(), url: url.clone() });
    }
    imgs
}

/// Страны, снятое в которых считаем «русским» контентом.
pub const RU_COUNTRIES: &[&str] = &[
    "Россия", "СССР", "Украина", "Беларусь", "Белоруссия", "Казахстан", "Узбекистан", "Киргизия", "Кыргызстан",
    "Таджикистан", "Туркменистан", "Туркмения", "Армения", "Грузия", "Азербайджан", "Молдова", "Молдавия",
    "Латвия", "Литва", "Эстония",
];

/// Хотя бы одна страна из `RU_COUNTRIES`; стран нет вовсе — тоже русское.
pub fn is_russian(countries: &[String]) -> bool {
    countries.is_empty() || countries.iter().any(|c| RU_COUNTRIES.iter().any(|r| r.eq_ignore_ascii_case(c.trim())))
}

/// Непустая строка без пробелов по краям.
fn text(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// (`title`, `originalTitle`).
pub fn display_title(film: &Film, opt: &MapOptions) -> (String, Option<String>) {
    let (ru, orig, en) = (text(&film.name_ru), text(&film.name_original), text(&film.name_en));
    let countries: Vec<String> = film.countries.iter().filter_map(|c| c.country.clone()).collect();
    let fallback = movie_key(film.kinopoisk_id);
    let differs = |t: &str, o: Option<&str>| o.filter(|o| norm(o) != norm(t)).map(str::to_string);
    if opt.foreign_original && !is_russian(&countries) {
        let title = orig.or(en).or(ru).map(str::to_string).unwrap_or(fallback);
        let original = differs(&title, ru);
        (title, original)
    } else {
        let title = ru.or(orig).or(en).map(str::to_string).unwrap_or(fallback);
        let original = differs(&title, orig).or_else(|| differs(&title, en));
        (title, original)
    }
}

/// `"age16"` → `"ru/16+"`; иначе MPAA заглавными; иначе ничего.
pub fn content_rating(age: Option<&str>, mpaa: Option<&str>) -> Option<String> {
    let digits: String = age.unwrap_or("").chars().filter(char::is_ascii_digit).collect();
    if !digits.is_empty() {
        return Some(format!("ru/{digits}+"));
    }
    mpaa.map(str::trim).filter(|m| !m.is_empty()).map(str::to_uppercase)
}

/// «Кинопоиск 8.4 · IMDb 7.7»: оценка с одним знаком после точки, без числа оценок (оно всё время меняется).
/// Часть — только при оценке больше нуля; оценок нет — `None`.
pub fn ratings_line(film: &Film) -> Option<String> {
    let part = |name: &str, score: Option<f64>| score.filter(|s| *s > 0.0).map(|s| format!("{name} {s:.1}"));
    let parts: Vec<String> =
        [part("Кинопоиск", film.rating_kinopoisk), part("IMDb", film.rating_imdb)].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Описание без строки с оценками: то, что получилось бы при выключенной строке рейтингов.
pub fn plot_text(film: &Film) -> Option<String> {
    summary(film, &MapOptions { summary_ratings: false, ..Default::default() })
}

fn summary(film: &Film, opt: &MapOptions) -> Option<String> {
    let desc = text(&film.description).or_else(|| text(&film.short_description));
    let line = if opt.summary_ratings { ratings_line(film) } else { None };
    match (line, desc) {
        (Some(l), Some(d)) => Some(format!("{l}\n\n{d}")),
        (Some(l), None) => Some(l),
        (None, Some(d)) => Some(d.to_string()),
        (None, None) => None,
    }
}

/// Жанр одинаково для всех карточек: пробелы по краям обрезаны, внутри схлопнуты, всё строчными, первая буква —
/// заглавная, слово «тв» — «ТВ» («реальное ТВ» → «Реальное ТВ»). Пустой — `None`.
pub fn genre_name(raw: &str) -> Option<String> {
    let words: Vec<String> =
        raw.split_whitespace().map(str::to_lowercase).map(|w| if w == "тв" { "ТВ".to_string() } else { w }).collect();
    let name = words.join(" ");
    let mut chars = name.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars).collect())
}

/// Жанры карточки: по `genre_name`, без повторов, в порядке Кинопоиска.
fn genres(film: &Film) -> Vec<Tag> {
    let mut seen = HashSet::new();
    film.genres
        .iter()
        .filter_map(|g| genre_name(g.genre.as_deref()?))
        .filter(|name| seen.insert(name.clone()))
        .map(|tag| Tag { tag })
        .collect()
}

/// Кто из людей нужных профессий попадает в карточку: без безымянных и без повторов имени, не больше `max`; с именем.
fn chosen<'a>(staff: &'a [StaffEntry], keys: &[&str], max: usize) -> Vec<(&'a StaffEntry, &'a str)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in staff.iter().filter(|s| keys.contains(&s.profession_key.as_deref().unwrap_or(""))) {
        let Some(name) = text(&s.name_ru).or_else(|| text(&s.name_en)) else { continue };
        if out.len() >= max {
            break;
        }
        if seen.insert(name) {
            out.push((s, name));
        }
    }
    out
}

/// Все люди, которых покажет карточка (актёры, режиссёры, сценаристы, продюсеры), — те же, что берёт `card`.
pub fn shown_staff(staff: &[StaffEntry]) -> Vec<&StaffEntry> {
    [(ACTORS, MAX_ACTORS), (DIRECTORS, usize::MAX), (WRITERS, usize::MAX), (PRODUCERS, usize::MAX)]
        .into_iter()
        .flat_map(|(keys, max)| chosen(staff, keys, max))
        .map(|(s, _)| s)
        .collect()
}

/// Адрес фото TMDB для `thumb`. Через сервис картинок — квадрат с лицом у верхнего края (`TMDB_IMAGE_PROXY`), а если
/// владелец задал свой шаблон (`KP_IMAGE_PROXY`), — по нему. «С провайдера» и «как на Кинопоиске» — прямой адрес TMDB:
/// провайдер фото TMDB не обрабатывает.
pub fn tmdb_thumb(path: &str, photos: &PersonThumbs) -> String {
    let url = format!("{TMDB_IMAGE_BASE}{path}");
    match photos {
        PersonThumbs::Proxy(own) if own != DEFAULT_IMAGE_PROXY && own != FULL_IMAGE_PROXY => proxied(own, &url),
        PersonThumbs::Proxy(_) => proxied(TMDB_IMAGE_PROXY, &url),
        PersonThumbs::Own(_) | PersonThumbs::Original => url,
    }
}

/// Исходное фото человека для обрезки по лицу: фото TMDB, если оно есть, иначе фото Кинопоиска — то, которое
/// оборачивает шаблон сервиса картинок. Другого нет — `None`.
fn face_source(s: &StaffEntry, tmdb: &HashMap<i64, String>) -> Option<String> {
    if let Some(path) = s.staff_id.and_then(|id| tmdb.get(&id)) {
        return Some(format!("{TMDB_IMAGE_BASE}{path}"));
    }
    images::good_url(s.poster_url.as_deref()).filter(|url| person_photo_id(url).is_some()).map(str::to_string)
}

/// Фото, на которых ищутся лица: первые `FACE_ACTORS` актёров карточки (режиссёры, сценаристы и продюсеры — нет).
pub fn face_sources(staff: &[StaffEntry], tmdb: &HashMap<i64, String>) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    for (s, _) in chosen(staff, ACTORS, MAX_ACTORS).into_iter().take(FACE_ACTORS) {
        if let Some(url) = face_source(s, tmdb).filter(|u| !urls.contains(u)) {
            urls.push(url);
        }
    }
    urls
}

/// Адрес фото, обрезанного по лицу: сервис картинок вырезает прямоугольник из исходника `source` и вписывает его в
/// квадрат с тёмными полями.
pub fn face_thumb(source: &str, c: &Crop) -> String {
    let template = FACE_IMAGE_PROXY
        .replace("{cx}", &c.x.to_string())
        .replace("{cy}", &c.y.to_string())
        .replace("{cw}", &c.w.to_string())
        .replace("{ch}", &c.h.to_string());
    proxied(&template, source)
}

/// Люди нужных профессий: без безымянных и без повторов, не больше `max`. У первых актёров с найденным лицом — фото,
/// обрезанное по лицу; у кого есть фото TMDB — оно; иначе фото Кинопоиска.
fn people(staff: &[StaffEntry], keys: &[&str], max: usize, numbered: bool, opt: &MapOptions) -> Vec<Person> {
    let photos = &opt.person_photos;
    // обрезка по лицу — только в режиме «лицо крупнее» со встроенным шаблоном сервиса картинок
    let faces = matches!(photos, PersonThumbs::Proxy(t) if t == DEFAULT_IMAGE_PROXY);
    let mut out: Vec<Person> = Vec::new();
    for (s, name) in chosen(staff, keys, max) {
        let face = (faces && numbered && out.len() < FACE_ACTORS)
            .then(|| face_source(s, &opt.tmdb_photos))
            .flatten()
            .and_then(|src| opt.face_crops.get(&src).map(|c| face_thumb(&src, c)));
        let from_kp = || {
            images::good_url(s.poster_url.as_deref()).map(|url| match (photos, person_photo_id(url)) {
                (PersonThumbs::Proxy(template), Some(_)) => proxied(template, url),
                (PersonThumbs::Own(base), Some(id)) => format!("{base}/img/person/{id}.jpg"),
                _ => url.to_string(),
            })
        };
        let thumb = match (face, s.staff_id.and_then(|id| opt.tmdb_photos.get(&id))) {
            (Some(face), _) => Some(face),
            (None, Some(path)) => Some(tmdb_thumb(path, photos)),
            (None, None) => from_kp(),
        };
        out.push(Person {
            tag: name.to_string(),
            thumb,
            role: if numbered { text(&s.description).map(str::to_string) } else { None },
            order: numbered.then_some(out.len() as u32 + 1),
        });
    }
    out
}

/// Всё, что фильм и сериал описывают одинаково; видом, ключами, годом и датой занимается вызывающий.
pub(crate) fn card(film: &Film, staff: &[StaffEntry], opt: &MapOptions) -> Metadata {
    let (title, original_title) = display_title(film, opt);
    let imgs = card_images(film, &opt.art);
    let first = |t: &str| imgs.iter().find(|i| i.r#type == t).map(|i| i.url.clone());
    let imdb = film.rating_imdb.filter(|r| *r > 0.0);
    let tags = |v: Vec<String>| v.into_iter().map(|tag| Tag { tag }).collect::<Vec<_>>();
    Metadata {
        title,
        original_title,
        summary: summary(film, opt),
        tagline: text(&film.slogan).map(str::to_string),
        content_rating: content_rating(text(&film.rating_age_limits), text(&film.rating_mpaa)),
        duration: film.film_length.filter(|l| *l > 0).map(|l| l * 60_000),
        thumb: first("coverPoster"),
        art: first("background"),
        image: imgs,
        genre: genres(film),
        country: tags(film.countries.iter().filter_map(|c| text(&c.country)).map(str::to_string).collect()),
        role: people(staff, ACTORS, MAX_ACTORS, true, opt),
        director: people(staff, DIRECTORS, usize::MAX, false, opt),
        writer: people(staff, WRITERS, usize::MAX, false, opt),
        producer: people(staff, PRODUCERS, usize::MAX, false, opt),
        rating: imdb.map(|value| Rating { image: IMDB_IMAGE.into(), r#type: "audience".into(), value }).into_iter().collect(),
        guids: film.imdb_id.as_deref().map(str::trim).filter(|i| i.starts_with("tt")).map(|i| GuidRef { id: format!("imdb://{i}") }).into_iter().collect(),
        ..Default::default()
    }
}

pub fn movie_metadata(film: &Film, staff: &[StaffEntry], dist: &[Distribution], opt: &MapOptions) -> Metadata {
    let key = opt.family.movie_key(film.kinopoisk_id);
    Metadata {
        kind: "movie".into(),
        key: item_path(&key),
        rating_key: key,
        guid: opt.family.movie_guid(film.kinopoisk_id),
        year: dates::known_year(film.year).or(opt.year_hint),
        originally_available_at: dates::premiere_date(dist, film.year),
        ..card(film, staff, opt)
    }
}
