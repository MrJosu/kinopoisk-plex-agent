//! Карточка из TMDB для названия, которого на Кинопоиске ещё нет. Ответ TMDB переводится в те же модели, что приходят с
//! Кинопоиска (`Film`, `StaffEntry`, `Seasons`), — дальше работает обычное сопоставление полей Plex: названия, жанры,
//! возраст, люди (их фото — через тот же путь фото TMDB и обрезки по лицу), сезоны и серии с тем же запасом номеров.
//! Ключи и GUID — семейства `tmdb-` (`MapOptions::family`). Без сети и ввода-вывода.

use std::collections::HashMap;

use chrono::NaiveDate;

use super::MapOptions;
use crate::config::{TMDB_BACKDROP_BASE, TMDB_POSTER_BASE};
use crate::kp::model::{Episode, Film, Named, Season, Seasons, StaffEntry};
use crate::plex::types::{GuidRef, Image, Metadata};
use crate::tmdb::photo_path;
use crate::tmdb_model::{Country, ImageFile, TmdbImages, TmdbMovie, TmdbSeason, TmdbShow};

/// Людей съёмочной группы сериала одной должности — не больше стольких: в сериалах режиссёры и сценаристы меняются
/// от серии к серии, и список выходил бы на сотни имён.
const MAX_SHOW_CREW: usize = 20;
/// Картинок каждого вида на выбор — не больше стольких (как у Кинопоиска).
const MAX_IMAGES: usize = 20;

/// Непустая строка без пробелов по краям.
fn text(s: &Option<String>) -> Option<String> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Дата только в виде `YYYY-MM-DD` и только настоящая.
fn date(s: &Option<String>) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.as_deref()?.trim(), "%Y-%m-%d").ok()
}

fn year(s: &Option<String>) -> Option<i32> {
    date(s).map(|d| chrono::Datelike::year(&d))
}

fn poster(path: &Option<String>) -> Option<String> {
    photo_path(path.clone()).map(|p| format!("{TMDB_POSTER_BASE}{p}"))
}

fn backdrop(path: &Option<String>) -> Option<String> {
    photo_path(path.clone()).map(|p| format!("{TMDB_BACKDROP_BASE}{p}"))
}

/// Страна по коду ISO: самые частые — по-русски, как их пишет Кинопоиск; остальные — как назвал TMDB.
fn country_name(code: &str, tmdb_name: Option<&str>) -> Option<String> {
    let ru = match code.to_ascii_uppercase().as_str() {
        "RU" => "Россия",
        "SU" => "СССР",
        "UA" => "Украина",
        "BY" => "Беларусь",
        "KZ" => "Казахстан",
        "US" => "США",
        "GB" => "Великобритания",
        "FR" => "Франция",
        "DE" => "Германия",
        "IT" => "Италия",
        "ES" => "Испания",
        "JP" => "Япония",
        "KR" => "Корея Южная",
        "CN" => "Китай",
        "IN" => "Индия",
        "CA" => "Канада",
        "AU" => "Австралия",
        "TR" => "Турция",
        "PL" => "Польша",
        "SE" => "Швеция",
        "DK" => "Дания",
        "NO" => "Норвегия",
        "FI" => "Финляндия",
        "NL" => "Нидерланды",
        "BE" => "Бельгия",
        "MX" => "Мексика",
        "BR" => "Бразилия",
        "AR" => "Аргентина",
        _ => return tmdb_name.map(str::trim).filter(|n| !n.is_empty()).map(str::to_string),
    };
    Some(ru.to_string())
}

fn countries(list: &[Country], codes: &[String]) -> Vec<Named> {
    let mut out: Vec<String> = Vec::new();
    let named = list.iter().filter_map(|c| country_name(c.iso_3166_1.as_deref().unwrap_or(""), c.name.as_deref()));
    for name in named.chain(codes.iter().filter_map(|c| country_name(c, None))) {
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out.into_iter().map(|c| Named { country: Some(c), genre: None }).collect()
}

fn genres(list: &[crate::tmdb_model::Named]) -> Vec<Named> {
    list.iter().filter_map(|g| text(&g.name)).map(|g| Named { genre: Some(g), country: None }).collect()
}

/// Возраст «16+» → `age16` (как у Кинопоиска); цифр нет — `None`.
fn age(cert: &str) -> Option<String> {
    let digits: String = cert.chars().filter(char::is_ascii_digit).collect();
    (!digits.is_empty()).then(|| format!("age{digits}"))
}

/// Оригинальное название, только если оно не совпадает с основным.
fn original(title: &Option<String>, original: &Option<String>) -> Option<String> {
    text(original).filter(|o| text(title).is_none_or(|t| crate::kp::text::norm(&t) != crate::kp::text::norm(o)))
}

/// Фильм TMDB как карточка Кинопоиска; номер — номер TMDB.
pub fn movie_film(m: &TmdbMovie) -> Film {
    let cert = |country: &str| {
        m.release_dates.results.iter().filter(|r| r.iso_3166_1.as_deref() == Some(country)).flat_map(|r| r.release_dates.iter()).find_map(|d| text(&d.certification))
    };
    Film {
        kinopoisk_id: m.id,
        imdb_id: text(&m.imdb_id).or_else(|| text(&m.external_ids.imdb_id)),
        name_ru: text(&m.title),
        name_original: original(&m.title, &m.original_title),
        poster_url: poster(&m.poster_path),
        cover_url: backdrop(&m.backdrop_path),
        year: year(&m.release_date),
        film_length: m.runtime.filter(|r| *r > 0),
        slogan: text(&m.tagline),
        description: text(&m.overview),
        kind: Some("FILM".into()),
        rating_age_limits: cert("RU").and_then(|c| age(&c)),
        rating_mpaa: cert("US"),
        countries: countries(&m.production_countries, &[]),
        genres: genres(&m.genres),
        serial: Some(false),
        ..Default::default()
    }
}

/// Сериал TMDB как карточка Кинопоиска; номер — номер TMDB.
pub fn show_film(s: &TmdbShow) -> Film {
    let rating = |country: &str| s.content_ratings.results.iter().filter(|r| r.iso_3166_1.as_deref() == Some(country)).find_map(|r| text(&r.rating));
    let ended = matches!(s.status.as_deref(), Some("Ended" | "Canceled"));
    Film {
        kinopoisk_id: s.id,
        imdb_id: text(&s.external_ids.imdb_id),
        name_ru: text(&s.name),
        name_original: original(&s.name, &s.original_name),
        poster_url: poster(&s.poster_path),
        cover_url: backdrop(&s.backdrop_path),
        year: year(&s.first_air_date),
        start_year: year(&s.first_air_date),
        end_year: if ended { year(&s.last_air_date) } else { None },
        film_length: s.episode_run_time.iter().copied().find(|r| *r > 0),
        slogan: text(&s.tagline),
        description: text(&s.overview),
        kind: Some("TV_SERIES".into()),
        rating_age_limits: rating("RU").and_then(|c| age(&c)),
        rating_mpaa: rating("US"),
        countries: countries(&s.production_countries, &s.origin_country),
        genres: genres(&s.genres),
        serial: Some(true),
        completed: Some(ended),
        ..Default::default()
    }
}

/// Человек TMDB как участник съёмочной группы Кинопоиска; номер — номер TMDB, фото — в отдельной таблице.
fn person(id: i64, name: &Option<String>, profession: &str, role: Option<String>) -> Option<StaffEntry> {
    Some(StaffEntry { staff_id: Some(id).filter(|id| *id > 0), name_ru: text(name)?.into(), name_en: None, description: role, poster_url: None, profession_key: Some(profession.into()) })
}

/// Люди фильма (актёры по порядку TMDB, режиссёры, сценаристы, продюсеры) и их фото TMDB (номер → `profile_path`).
pub fn movie_people(m: &TmdbMovie) -> (Vec<StaffEntry>, HashMap<i64, String>) {
    let mut cast = m.credits.cast.clone();
    cast.sort_by_key(|c| c.order.unwrap_or(i64::MAX));
    let mut staff: Vec<StaffEntry> = cast.iter().filter_map(|c| person(c.id, &c.name, "ACTOR", text(&c.character))).collect();
    let mut photos: HashMap<i64, String> = cast.iter().filter_map(|c| Some((c.id, photo_path(c.profile_path.clone())?))).collect();
    for c in &m.credits.crew {
        let profession = match (c.job.as_deref(), c.department.as_deref()) {
            (Some("Director"), _) => "DIRECTOR",
            (_, Some("Writing")) => "WRITER",
            (Some("Producer"), _) => "PRODUCER",
            _ => continue,
        };
        staff.extend(person(c.id, &c.name, profession, None));
        if let Some(p) = photo_path(c.profile_path.clone()) {
            photos.insert(c.id, p);
        }
    }
    (staff, photos)
}

/// Люди сериала: актёры всех сезонов (роль — первая), режиссёры, сценаристы, продюсеры (каждых не больше
/// `MAX_SHOW_CREW`) и их фото TMDB.
pub fn show_people(s: &TmdbShow) -> (Vec<StaffEntry>, HashMap<i64, String>) {
    let mut cast = s.aggregate_credits.cast.clone();
    cast.sort_by_key(|c| c.order.unwrap_or(i64::MAX));
    let mut staff: Vec<StaffEntry> = cast.iter().filter_map(|c| person(c.id, &c.name, "ACTOR", c.roles.iter().find_map(|r| text(&r.character)))).collect();
    let mut photos: HashMap<i64, String> = cast.iter().filter_map(|c| Some((c.id, photo_path(c.profile_path.clone())?))).collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for c in &s.aggregate_credits.crew {
        let has = |job: &str| c.jobs.iter().any(|j| j.job.as_deref() == Some(job));
        let profession = if has("Director") {
            "DIRECTOR"
        } else if c.department.as_deref() == Some("Writing") {
            "WRITER"
        } else if has("Producer") {
            "PRODUCER"
        } else {
            continue;
        };
        let n = counts.entry(profession).or_default();
        if *n >= MAX_SHOW_CREW {
            continue;
        }
        *n += 1;
        staff.extend(person(c.id, &c.name, profession, None));
        if let Some(p) = photo_path(c.profile_path.clone()) {
            photos.insert(c.id, p);
        }
    }
    (staff, photos)
}

/// Сезоны TMDB как сезоны Кинопоиска: номера всех сезонов сериала (для списка сезонов с запасом) и серии сезона
/// `loaded`, если он получен. Сезон, которого у TMDB нет, не подменяется соседним: тогда в списке — только он сам и пусто.
pub fn seasons(show: &TmdbShow, loaded: Option<&TmdbSeason>) -> Seasons {
    let number = |n: Option<i64>| n.and_then(|n| i32::try_from(n).ok());
    let mut items: Vec<Season> = show.seasons.iter().filter_map(|s| number(s.season_number)).map(|n| Season { number: Some(n), episodes: Vec::new() }).collect();
    if let Some(season) = loaded {
        let n = number(season.season_number);
        let episodes = season
            .episodes
            .iter()
            .map(|e| Episode { season_number: n, episode_number: number(e.episode_number), name_ru: text(&e.name), name_en: None, synopsis: text(&e.overview), release_date: text(&e.air_date) })
            .collect();
        items.retain(|s| s.number != n);
        items.push(Season { number: n, episodes });
    }
    Seasons { total: Some(items.len() as i64), items }
}

/// Строка оценки в начале описания, как у Кинопоиска: «TMDB 7.1» — при оценке больше нуля и хотя бы 10 голосах.
fn with_rating(summary: Option<String>, vote: Option<f64>, votes: Option<i64>, opt: &MapOptions) -> Option<String> {
    let line = vote.filter(|v| opt.summary_ratings && *v > 0.0 && votes.unwrap_or(0) >= 10).map(|v| format!("TMDB {v:.1}"));
    match (line, summary) {
        (Some(l), Some(s)) => Some(format!("{l}\n\n{s}")),
        (Some(l), None) => Some(l),
        (None, s) => s,
    }
}

/// Карточка фильма, собранная из `movie_film`: дата выхода, строка оценки TMDB и GUID `tmdb://`.
pub fn finish_movie(md: &mut Metadata, m: &TmdbMovie, opt: &MapOptions) {
    md.originally_available_at = date(&m.release_date).map(|d| d.format("%Y-%m-%d").to_string());
    md.summary = with_rating(text(&m.overview), m.vote_average, m.vote_count, opt);
    md.guids.insert(0, GuidRef { id: format!("tmdb://{}", m.id) });
}

/// Карточка сериала, собранная из `show_film`: дата первой серии, строка оценки TMDB, GUID `tmdb://`; в списке сезонов —
/// постеры и названия TMDB, а нулевой сезон («Специальные материалы») — только если он есть у TMDB.
pub fn finish_show(md: &mut Metadata, s: &TmdbShow, opt: &MapOptions) {
    md.originally_available_at = date(&s.first_air_date).map(|d| d.format("%Y-%m-%d").to_string());
    md.summary = with_rating(text(&s.overview), s.vote_average, s.vote_count, opt);
    md.guids.insert(0, GuidRef { id: format!("tmdb://{}", s.id) });
    if let Some(children) = md.children.as_mut() {
        finish_seasons(&mut children.metadata, s);
        children.size = children.metadata.len() as u32;
    }
}

/// Список сезонов сериала из TMDB: без нулевого, если у TMDB его нет; названия и постеры сезонов — TMDB.
pub fn finish_seasons(list: &mut Vec<Metadata>, s: &TmdbShow) {
    if !s.seasons.iter().any(|b| b.season_number == Some(0)) {
        list.retain(|m| m.index != Some(0));
    }
    for m in list.iter_mut() {
        if let Some(brief) = s.seasons.iter().find(|b| b.season_number.and_then(|n| i32::try_from(n).ok()) == m.index) {
            finish_season(m, s, brief.name.as_deref(), &brief.poster_path);
        }
    }
}

/// Название сезона TMDB, если оно не просто «Сезон N» / «Season N»; постер сезона TMDB, если он есть.
pub fn finish_season(md: &mut Metadata, s: &TmdbShow, name: Option<&str>, poster_path: &Option<String>) {
    let generic = |n: &str| {
        let n = n.trim().to_lowercase();
        n.is_empty() || ["сезон", "season", "specials", "спецвыпуски"].iter().any(|w| n == *w || n.strip_prefix(w).is_some_and(|rest| rest.trim().chars().all(|c| c.is_ascii_digit())))
    };
    if let Some(name) = name.filter(|n| !generic(n)) {
        md.title = name.trim().to_string();
    }
    if let Some(url) = poster(poster_path).or_else(|| poster(&s.poster_path)) {
        md.thumb = Some(url);
    }
}

/// Кадр серии TMDB (`still_path`) — `thumb` серии.
pub fn finish_episode(md: &mut Metadata, season: Option<&TmdbSeason>) {
    let n = md.index.map(i64::from);
    if let Some(still) = season.and_then(|s| s.episodes.iter().find(|e| e.episode_number == n)).and_then(|e| poster(&e.still_path)) {
        md.thumb = Some(still);
    }
}

/// Картинки на выбор: обложки и фоны TMDB, каждых не больше `MAX_IMAGES`.
pub fn images(imgs: &TmdbImages) -> Vec<Image> {
    let list = |files: &[ImageFile], kind: &str, url: fn(&Option<String>) -> Option<String>| {
        files.iter().filter_map(|f| url(&f.file_path)).take(MAX_IMAGES).map(|u| Image { r#type: kind.into(), url: u }).collect::<Vec<_>>()
    };
    let mut out = list(&imgs.posters, "coverPoster", poster);
    out.extend(list(&imgs.backdrops, "background", backdrop));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_countries_and_originals() {
        assert_eq!((age("16+"), age("18"), age("PG")), (Some("age16".into()), Some("age18".into()), None));
        let list = vec![Country { iso_3166_1: Some("US".into()), name: Some("United States of America".into()) }, Country { iso_3166_1: Some("XK".into()), name: Some("Kosovo".into()) }];
        let names: Vec<String> = countries(&list, &["RU".into(), "US".into()]).into_iter().filter_map(|c| c.country).collect();
        assert_eq!(names, ["США", "Kosovo", "Россия"]);
        assert_eq!(original(&Some("Брат".into()), &Some("брат".into())), None);
        assert_eq!(original(&Some("Брат".into()), &Some("Brat".into())), Some("Brat".into()));
    }

    #[test]
    fn missing_season_is_not_borrowed_from_a_neighbour() {
        let show: TmdbShow = serde_json::from_str(r#"{"id":1,"seasons":[{"season_number":1}]}"#).unwrap();
        let s = seasons(&show, None);
        assert_eq!(s.items.len(), 1);
        assert!(s.items[0].episodes.is_empty());
        let one: TmdbSeason = serde_json::from_str(r#"{"season_number":1,"episodes":[{"episode_number":1,"name":"Пилот","air_date":"2026-01-02"}]}"#).unwrap();
        let s = seasons(&show, Some(&one));
        assert_eq!((s.items.len(), s.items[0].episodes.len()), (1, 1));
    }
}
