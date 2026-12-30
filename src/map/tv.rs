//! Сериал, сезон и серия для Plex. Сезоны и серии на Кинопоиске неполны: номера, которых там нет, всё равно предлагаем
//! («Серия N» без даты и описания), чтобы Plex мог сопоставить любую серию из папки.

use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate};

use super::episodes::{episode_title, numbers_to_offer, seasons_to_offer};
use super::{card, display_title, images, text, MapOptions};
use crate::kp::model::{Distribution, Episode, Film, Season, Seasons, StaffEntry};
use crate::plex::ids::{children_path, item_path, Family, TvKey, MAX_KEY_NUMBER};
use crate::plex::types::Metadata;

/// Номер сезона Кинопоиска: без номера, отрицательный и больше `MAX_KEY_NUMBER` (такой ratingKey не отдаётся) не
/// считаются. Нулевой — «Специальные материалы».
fn season_no(s: &Season) -> Option<u32> {
    s.number.and_then(|n| u32::try_from(n).ok()).filter(|&n| n <= MAX_KEY_NUMBER)
}

/// Номер серии Кинопоиска: без номера, меньше единицы и больше `MAX_KEY_NUMBER` не считаются.
fn episode_no(e: &Episode) -> Option<u32> {
    e.episode_number.and_then(|n| u32::try_from(n).ok()).filter(|n| (1..=MAX_KEY_NUMBER).contains(n))
}

/// Дата только в виде `YYYY-MM-DD` и только настоящая календарная.
fn valid_date(raw: &Option<String>) -> Option<NaiveDate> {
    let s = raw.as_deref()?.trim();
    let b = s.as_bytes();
    let shape = b.len() == 10 && b.iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() });
    shape.then(|| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()).flatten()
}

fn show_key(film: &Film) -> TvKey {
    TvKey::Show(film.kinopoisk_id)
}

/// Номера сезонов Кинопоиска по возрастанию, без повторов; данных нет — `[1]`.
pub fn season_numbers(seasons: Option<&Seasons>) -> Vec<u32> {
    let set: BTreeSet<u32> = seasons.into_iter().flat_map(|s| s.items.iter()).filter_map(season_no).collect();
    if set.is_empty() { vec![1] } else { set.into_iter().collect() }
}

/// Номера сезонов, которые Кинопоиск перечисляет сам (данных нет — пусто, в отличие от `season_numbers`).
pub fn kp_season_numbers(seasons: Option<&Seasons>) -> BTreeSet<u32> {
    seasons.into_iter().flat_map(|s| s.items.iter()).filter_map(season_no).collect()
}

/// Номера серий, которые Кинопоиск перечисляет в сезоне папки `n` (сезон выбирается правилом `kp_season`).
pub fn kp_episode_numbers(seasons: Option<&Seasons>, n: u32) -> BTreeSet<u32> {
    kp_season(seasons, n).into_iter().flat_map(|s| s.episodes.iter()).filter_map(episode_no).collect()
}

/// Сезон Кинопоиска для папки с номером `n`: сезон с таким номером; нет такого, а сезон на Кинопоиске ровно один —
/// он (Кинопоиск мог назвать единственный сезон «12-м», а папка — «Сезон 1»); иначе `None`. Нулевой («Специальные
/// материалы») — только если Кинопоиск сам перечисляет сезон с номером 0: правило единственного сезона на него не действует.
pub fn kp_season(seasons: Option<&Seasons>, n: u32) -> Option<&Season> {
    let items: Vec<&Season> = seasons?.items.iter().filter(|s| season_no(s).is_some()).collect();
    items.iter().find(|s| season_no(s) == Some(n)).copied().or_else(|| {
        if n == 0 {
            return None;
        }
        let distinct: BTreeSet<u32> = items.iter().filter_map(|s| season_no(s)).collect();
        if distinct.len() == 1 { items.first().copied() } else { None }
    })
}

/// Первая запись серии с номером `m` внутри сезона Кинопоиска.
fn kp_episode(season: Option<&Season>, m: u32) -> Option<&Episode> {
    season?.episodes.iter().find(|e| episode_no(e) == Some(m))
}

/// Самая ранняя настоящая дата выхода серий сезона.
fn season_date(season: Option<&Season>) -> Option<NaiveDate> {
    season?.episodes.iter().filter_map(|e| valid_date(&e.release_date)).min()
}

/// Точка отсчёта возраста сериала: дата последней известной серии из сезонов; её нет — 31 декабря года окончания,
/// затем года выпуска; нет и их — точки нет.
pub fn show_age_reference(film: &Film, seasons: Option<&Seasons>) -> Option<NaiveDate> {
    seasons
        .into_iter()
        .flat_map(|s| s.items.iter())
        .flat_map(|s| s.episodes.iter())
        .filter_map(|e| valid_date(&e.release_date))
        .max()
        .or_else(|| super::dates::year_end(film.end_year))
        .or_else(|| super::dates::year_end(film.year))
}

fn fmt(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn season_title(n: u32) -> String {
    if n == 0 { "Специальные материалы".into() } else { format!("Сезон {n}") }
}

fn index(n: u32) -> Option<i32> {
    Some(i32::try_from(n).unwrap_or(i32::MAX))
}

/// Год сериала: `start_year`, затем `year`; значение меньше 1 считается отсутствующим. Один счёт для карточки и сопоставления.
pub fn show_year(film: &Film) -> Option<i32> {
    super::dates::known_year(film.start_year).or_else(|| super::dates::known_year(film.year))
}

/// Сериал: `show`, ключ ведёт к списку сезонов. Дата — выход первой серии первого сезона (`first_episode_date`), иначе премьера как у фильма,
/// иначе самая ранняя серия первого сезона с настоящей датой.
pub fn show_metadata(film: &Film, staff: &[StaffEntry], dist: &[Distribution], seasons: Option<&Seasons>, opt: &MapOptions) -> Metadata {
    let k = show_key(film);
    let year = show_year(film);
    let first_season = kp_season(seasons, 1);
    let first_episode = first_episode_date(seasons).map(fmt);
    let f = opt.family;
    Metadata {
        kind: "show".into(),
        rating_key: f.tv_key(&k),
        key: children_path(&f.tv_key(&k)),
        guid: f.tv_guid(&k),
        year: year.or(opt.year_hint),
        originally_available_at: first_episode.or_else(|| super::dates::premiere_date(dist, year)).or_else(|| season_date(first_season).map(fmt)),
        ..card(film, staff, opt)
    }
}

/// Дата выхода первой серии первого сезона Кинопоиска — единственная дата списка серий, которая даёт карточке сериала
/// дату сразу. Правило одно: им пользуются и карточка (`show_metadata`), и решение, спрашивать ли даты выхода.
fn first_episode_date(seasons: Option<&Seasons>) -> Option<NaiveDate> {
    kp_episode(kp_season(seasons, 1), 1).and_then(|e| valid_date(&e.release_date))
}

/// Список серий уже даёт сериалу дату карточки (дата первой серии первого сезона): тогда даты выхода у Кинопоиска
/// спрашивать незачем. Даты других серий не в счёт: без даты первой серии карточка берёт премьеру из дат выхода.
pub fn seasons_give_date(seasons: Option<&Seasons>) -> bool {
    first_episode_date(seasons).is_some()
}

/// Сериал глазами сезона и серии: название, постер и адреса.
struct ShowRef {
    key: String,
    guid: String,
    title: String,
    poster: Option<String>,
    /// Чьи номера в ключах сезонов и серий.
    family: Family,
}

fn show_ref(film: &Film, opt: &MapOptions) -> ShowRef {
    let k = show_key(film);
    let poster = images::movie_images(film, &[], &[], &[], &[]).into_iter().find(|i| i.r#type == "coverPoster").map(|i| i.url);
    let f = opt.family;
    ShowRef { key: f.tv_key(&k), guid: f.tv_guid(&k), title: display_title(film, opt).0, poster, family: f }
}

fn season_record(show: &ShowRef, id: i64, n: u32, kp: Option<&Season>) -> Metadata {
    let k = TvKey::Season(id, n);
    let date = season_date(kp);
    let f = show.family;
    Metadata {
        kind: "season".into(),
        rating_key: f.tv_key(&k),
        key: children_path(&f.tv_key(&k)),
        guid: f.tv_guid(&k),
        title: season_title(n),
        index: index(n),
        year: date.map(|d| d.year()),
        originally_available_at: date.map(fmt),
        thumb: show.poster.clone(),
        parent_rating_key: Some(show.key.clone()),
        parent_key: Some(item_path(&show.key)),
        parent_guid: Some(show.guid.clone()),
        parent_type: Some("show".into()),
        parent_title: Some(show.title.clone()),
        parent_thumb: show.poster.clone(),
        ..Default::default()
    }
}

fn episode_record(show: &ShowRef, id: i64, s: u32, m: u32, kp_ep: Option<&Episode>) -> Metadata {
    let k = TvKey::Episode(id, s, m);
    let parent = TvKey::Season(id, s);
    let date = kp_ep.and_then(|e| valid_date(&e.release_date));
    let f = show.family;
    Metadata {
        kind: "episode".into(),
        rating_key: f.tv_key(&k),
        key: item_path(&f.tv_key(&k)),
        guid: f.tv_guid(&k),
        title: episode_title(kp_ep, m),
        summary: kp_ep.and_then(|e| text(&e.synopsis)).map(str::to_string),
        index: index(m),
        parent_index: index(s),
        year: date.map(|d| d.year()),
        originally_available_at: date.map(fmt),
        parent_rating_key: Some(f.tv_key(&parent)),
        parent_key: Some(item_path(&f.tv_key(&parent))),
        parent_guid: Some(f.tv_guid(&parent)),
        parent_type: Some("season".into()),
        parent_title: Some(season_title(s)),
        parent_thumb: show.poster.clone(),
        grandparent_rating_key: Some(show.key.clone()),
        grandparent_key: Some(item_path(&show.key)),
        grandparent_guid: Some(show.guid.clone()),
        grandparent_type: Some("show".into()),
        grandparent_title: Some(show.title.clone()),
        grandparent_thumb: show.poster.clone(),
        ..Default::default()
    }
}

/// Сезон `n`: название, номер, дата (самая ранняя серия), постер сериала и поля сериала-родителя.
pub fn season_item(film: &Film, seasons: Option<&Seasons>, n: u32, opt: &MapOptions) -> Metadata {
    season_record(&show_ref(film, opt), film.kinopoisk_id, n, kp_season(seasons, n))
}

/// Серия `e` сезона `s`: название («Серия N», если настоящего нет), описание, дата, сезон и сериал-родители.
pub fn episode_item(film: &Film, seasons: Option<&Seasons>, s: u32, e: u32, opt: &MapOptions) -> Metadata {
    episode_record(&show_ref(film, opt), film.kinopoisk_id, s, e, kp_episode(kp_season(seasons, s), e))
}

/// Сколько настоящих серий у сериала на Кинопоиске во всех сезонах; пара «сезон и номер», повторённая в списке, — одна.
fn show_total(seasons: Option<&Seasons>) -> u32 {
    let all: BTreeSet<(u32, u32)> = seasons
        .into_iter()
        .flat_map(|s| s.items.iter())
        .filter_map(|s| season_no(s).map(|n| (n, s)))
        .flat_map(|(n, s)| s.episodes.iter().filter_map(episode_no).map(move |m| (n, m)))
        .collect();
    u32::try_from(all.len()).unwrap_or(u32::MAX)
}

/// Серии сезона `s` подряд: `1..=numbers_to_offer(наибольший номер сезона, серий во всём сериале)`. Повторный номер — первая запись.
pub fn season_episodes(film: &Film, seasons: Option<&Seasons>, s: u32, opt: &MapOptions) -> Vec<Metadata> {
    let show = show_ref(film, opt);
    let kp = kp_season(seasons, s);
    let kp_max = kp.into_iter().flat_map(|k| k.episodes.iter()).filter_map(episode_no).max().unwrap_or(0);
    (1..=numbers_to_offer(kp_max, show_total(seasons))).map(|m| episode_record(&show, film.kinopoisk_id, s, m, kp_episode(kp, m))).collect()
}

/// Сезоны сериала с запасом (`seasons_to_offer`): Plex при обновлении спрашивает только сезоны из этого списка;
/// серий внутри нет — их добавляют маршруты. Сезоны, которых нет на Кинопоиске, — без даты.
pub fn show_seasons(film: &Film, seasons: Option<&Seasons>, opt: &MapOptions) -> Vec<Metadata> {
    let show = show_ref(film, opt);
    seasons_to_offer(&season_numbers(seasons)).into_iter().map(|n| season_record(&show, film.kinopoisk_id, n, kp_season(seasons, n))).collect()
}
