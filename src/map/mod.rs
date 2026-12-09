//! Ответы Кинопоиска → карточка и картинки для Plex. Без сети и ввода-вывода.

pub mod dates;
pub mod episodes;
pub mod images;
pub mod tv;

use std::collections::HashSet;

use crate::kp::model::{Distribution, Film, StaffEntry};
use crate::kp::text::norm;
use crate::plex::ids::{item_path, movie_guid, movie_key};
use crate::person_photo::{person_photo_id, proxied};
use crate::plex::types::{GuidRef, Metadata, Person, Rating, Tag};

const MAX_ACTORS: usize = 50;
const IMDB_IMAGE: &str = "imdb://image.rating";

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

/// Люди нужных профессий: без безымянных и без повторов, не больше `max`.
fn people(staff: &[StaffEntry], keys: &[&str], max: usize, numbered: bool, photos: &PersonThumbs) -> Vec<Person> {
    let mut seen = HashSet::new();
    let mut out: Vec<Person> = Vec::new();
    for s in staff.iter().filter(|s| keys.contains(&s.profession_key.as_deref().unwrap_or(""))) {
        let Some(name) = text(&s.name_ru).or_else(|| text(&s.name_en)) else { continue };
        if out.len() >= max {
            break;
        }
        if !seen.insert(name.to_string()) {
            continue;
        }
        out.push(Person {
            tag: name.to_string(),
            thumb: images::good_url(s.poster_url.as_deref()).map(|url| match (photos, person_photo_id(url)) {
                (PersonThumbs::Proxy(template), Some(_)) => proxied(template, url),
                (PersonThumbs::Own(base), Some(id)) => format!("{base}/img/person/{id}.jpg"),
                _ => url.to_string(),
            }),
            role: if numbered { text(&s.description).map(str::to_string) } else { None },
            order: numbered.then_some(out.len() as u32 + 1),
        });
    }
    out
}

/// Всё, что фильм и сериал описывают одинаково; видом, ключами, годом и датой занимается вызывающий.
pub(crate) fn card(film: &Film, staff: &[StaffEntry], opt: &MapOptions) -> Metadata {
    let (title, original_title) = display_title(film, opt);
    let imgs = images::movie_images(film, &[], &[], &[], &[]);
    let first = |t: &str| imgs.iter().find(|i| i.r#type == t).map(|i| i.url.clone());
    let base = &opt.person_photos;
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
        role: people(staff, &["ACTOR"], MAX_ACTORS, true, base),
        director: people(staff, &["DIRECTOR"], usize::MAX, false, base),
        writer: people(staff, &["WRITER"], usize::MAX, false, base),
        producer: people(staff, &["PRODUCER", "PRODUCER_USSR"], usize::MAX, false, base),
        rating: imdb.map(|value| Rating { image: IMDB_IMAGE.into(), r#type: "audience".into(), value }).into_iter().collect(),
        guids: film.imdb_id.as_deref().map(str::trim).filter(|i| i.starts_with("tt")).map(|i| GuidRef { id: format!("imdb://{i}") }).into_iter().collect(),
        ..Default::default()
    }
}

pub fn movie_metadata(film: &Film, staff: &[StaffEntry], dist: &[Distribution], opt: &MapOptions) -> Metadata {
    let key = movie_key(film.kinopoisk_id);
    Metadata {
        kind: "movie".into(),
        key: item_path(&key),
        rating_key: key,
        guid: movie_guid(film.kinopoisk_id),
        year: dates::known_year(film.year),
        originally_available_at: dates::premiere_date(dist, film.year),
        ..card(film, staff, opt)
    }
}
