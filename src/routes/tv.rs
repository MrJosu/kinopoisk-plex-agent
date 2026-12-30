//! Маршруты провайдера `/tv`: описание, сопоставление (сериал, сезон, серия), карточки, дочерние элементы, картинки.
//! Plex сопоставляет по сезонам: на каждую папку сезона приходит запрос типа 3, а сезоны и серии он потом забирает по
//! ratingKey. Каждый запрос, кроме `extras`, попадает в журнал.

use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{Map, Value};

use super::common::{
    as_flag, as_i64, as_text, as_year, best_and_candidates, candidate_title, empty_match, error, fail, find_or_answer,
    load_images, match_hint_text, match_item, options, parse_object, record, retry_on_dead_path_id, stale_path_via, card_extras, note_substitutes, unavailable, with_substitutes,
    via_text, within, CardError, Outcome, Parts,
};
use crate::app::AppState;
use crate::journal::Kind as What;
use crate::kp::client::{Fetched, KpError};
use crate::kp::model::{Distribution, Film, SearchFilm, Seasons, StaffEntry};
use crate::map::tv::{episode_item, season_episodes, season_item, season_numbers, seasons_give_date, show_age_reference, show_metadata, show_seasons};
use crate::map::{display_title, MapOptions};
use crate::substitutes::{CardSource, TitleType};
use crate::tmdb::TitleKind;
use crate::matching::{episode_name_problem, id_from_own_guid, Kind, MatchHint, NameProblem, VIDEO_EXT};
use crate::plex::ids::{children_path, parse_tv_key, Family, MAX_KEY_NUMBER, tv_guid, tv_key, tv_provider, TvKey, TV_PROVIDER};
use crate::plex::types::{container, images_container, Children, MediaContainer, MediaContainerWrap, Metadata};

const WHAT_MATCH_SHOW: What = What::MatchShow;
const WHAT_MATCH_SEASON: What = What::MatchSeason;
const WHAT_MATCH_EPISODE: What = What::MatchEpisode;
const WHAT_SHOW: What = What::Show;
const WHAT_SEASON: What = What::Season;
const WHAT_EPISODE: What = What::Episode;
/// «Все серии» (`/grandchildren`) в журнале — тоже «дочерние элементы».
const WHAT_CHILDREN: What = What::Children;
const WHAT_GRANDCHILDREN: What = What::Children;
const BAD_KEY: &str = "ratingKey не похож на kp-<число>[-s<сезон>[-e<серия>]]";
const NO_CHILDREN: &str = "у этого ratingKey нет таких дочерних элементов";
/// Сколько элементов в странице, если Plex размер не назвал.
const DEFAULT_PAGE: usize = 50;

// ---- разбор запроса сопоставления ----

/// Что просит Plex. `None` у сезона и серии — номер не годится (не число, отрицательный, больше 9999, серия меньше единицы).
enum Target {
    Show,
    Season(Option<u32>),
    Episode(Option<(u32, u32)>),
    /// Фильм и всё неизвестное: у этого провайдера для них ответа нет.
    Other,
}

struct Request {
    target: Target,
    hint: MatchHint,
}

/// Номер из поля: нет поля (или `null`) — `default`; есть, но не число, и число вне `min..=MAX_KEY_NUMBER` — `None`.
fn index_of(v: Option<&Value>, default: i64, min: i64) -> Option<u32> {
    let n = match v {
        None | Some(Value::Null) => default,
        Some(v) => as_i64(v)?,
    };
    (min..=i64::from(MAX_KEY_NUMBER)).contains(&n).then_some(n as u32)
}

/// Тип запроса: число (в том числе строкой) или слово; не указан — сезон, если есть `parentTitle`, иначе сериал.
fn plex_type(o: &Map<String, Value>) -> i64 {
    match o.get("type").filter(|t| !t.is_null()) {
        None if as_text(o.get("parentTitle")).is_some() => 3,
        None => 2,
        Some(Value::String(s)) => match s.trim().to_lowercase().as_str() {
            "movie" => 1,
            "show" | "series" => 2,
            "season" => 3,
            "episode" => 4,
            other => other.parse().unwrap_or(0),
        },
        Some(t) => as_i64(t).unwrap_or(0),
    }
}

/// Наш GUID, если среди перечисленных полей он есть; иначе первый непустой (вдруг `imdb://`).
fn guid_of(o: &Map<String, Value>, names: &[&str]) -> Option<String> {
    let all: Vec<String> = names.iter().filter_map(|n| as_text(o.get(*n))).collect();
    all.iter().find(|g| id_from_own_guid(g).is_some()).or(all.first()).cloned()
}

/// Первое непустое из полей.
fn text_of(o: &Map<String, Value>, names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| as_text(o.get(*n)))
}

/// Первый годный год из полей.
fn year_of(o: &Map<String, Value>, names: &[&str]) -> Option<i32> {
    names.iter().find_map(|n| as_year(o.get(*n)))
}

fn parse_request(body: &[u8]) -> Option<Request> {
    let o = parse_object(body)?;
    let filename = as_text(o.get("filename"));
    let (target, hint) = match plex_type(&o) {
        2 => (
            Target::Show,
            MatchHint {
                title: text_of(&o, &["title"]),
                year: year_of(&o, &["year"]),
                filename,
                guid: guid_of(&o, &["guid"]),
                manual: o.get("manual").is_some_and(as_flag),
            },
        ),
        3 => (
            Target::Season(index_of(o.get("index"), 1, 0)),
            MatchHint {
                // сериал — только по полям сериала: название и год самого сезона — не название сериала
                title: text_of(&o, &["parentTitle"]),
                year: year_of(&o, &["parentYear"]),
                filename,
                guid: guid_of(&o, &["parentGuid", "guid"]),
                manual: false,
            },
        ),
        4 => {
            let season = index_of(o.get("parentIndex"), 1, 0);
            let episode = index_of(o.get("index"), 0, 1);
            (
                Target::Episode(season.zip(episode)),
                MatchHint {
                    // как у сезона: свои название и год серии и её сезона сериалу не принадлежат
                    title: text_of(&o, &["grandparentTitle"]),
                    year: year_of(&o, &["grandparentYear"]),
                    filename,
                    guid: guid_of(&o, &["grandparentGuid", "parentGuid", "guid"]),
                    manual: false,
                },
            )
        }
        _ => (Target::Other, MatchHint::default()),
    };
    Some(Request { target, hint })
}

// ---- записи ответа ----

fn show_item(id: i64, title: String, year: Option<i32>, poster: Option<&str>) -> Metadata {
    let key = tv_key(&TvKey::Show(id));
    match_item("show", key.clone(), children_path(&key), tv_guid(&TvKey::Show(id)), title, year, poster)
}

fn film_show_item(film: &Film, opt: &MapOptions) -> Metadata {
    show_item(film.kinopoisk_id, display_title(film, opt).0, crate::map::tv::show_year(film), film.poster_url.as_deref())
}

fn candidate_item(c: &SearchFilm) -> Metadata {
    show_item(c.id, candidate_title(c, tv_key(&TvKey::Show(c.id))), c.year_text().parse().ok(), c.poster_url_preview.as_deref())
}

fn empty_answer() -> Response {
    Json(container(TV_PROVIDER, Vec::new())).into_response()
}

/// Страница списка: `offset`, `totalSize` (всего), `size` (в странице).
pub(super) fn page_answer(all: Vec<Metadata>, start: usize, size: usize) -> Response {
    let total = all.len();
    let page: Vec<Metadata> = all.into_iter().skip(start).take(size).collect();
    let n = |x: usize| u32::try_from(x).unwrap_or(u32::MAX);
    Json(MediaContainerWrap {
        media_container: MediaContainer {
            offset: n(start),
            total_size: n(total),
            identifier: TV_PROVIDER.into(),
            size: n(page.len()),
            metadata: page,
            image: Vec::new(),
        },
    })
    .into_response()
}

/// Параметр запроса по имени (без учёта регистра).
fn param<'a>(q: &'a [(String, String)], name: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// Число страницы: из параметров запроса, иначе из заголовка; не число — `default`.
pub(super) fn page_value(q: &[(String, String)], headers: &HeaderMap, name: &str, default: usize) -> usize {
    let raw = param(q, name).map(str::to_string).or_else(|| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string));
    raw.and_then(|s| s.trim().parse().ok()).unwrap_or(default)
}

// ---- что нужно Кинопоиску для ответа ----

/// Карточка, сезоны и (если просили) люди и даты. Их собирают и обработчики Plex, и «Проверка» на странице.
pub(crate) struct Loaded {
    pub(crate) film: Fetched<Film>,
    pub(crate) seasons: Seasons,
    staff: Vec<StaffEntry>,
    dist: Vec<Distribution>,
    pub(crate) parts: Parts,
}

/// Сначала карточка (срок жизни сезонов в кэше зависит от её `completed`), затем остальное — одновременно.
/// Сезоны получает по правилу сбоев `Parts::take`: Кинопоиск их не знает, лимит ключа кончился или ключа нет — ответ без
/// сезонов Кинопоиска (сезон 1, серии «Серия N»); другой сбой без кэша — отказ. Журнал здесь не пишется.
pub(crate) async fn load(st: &AppState, id: i64, people: bool) -> Result<Loaded, CardError> {
    load_with(st, id, people, true).await
}

/// `load`; `record_age` — писать ли точку отсчёта возраста названия (ответ сопоставления её не пишет).
async fn load_with(st: &AppState, id: i64, people: bool, record_age: bool) -> Result<Loaded, CardError> {
    let film = st.kp.film(id).await.map_err(CardError::NoCard)?;
    let completed = film.value.completed == Some(true);
    let mut parts = Parts::new(film.from_cache);
    let stale_seasons;
    let (staff, dist, seasons) = if people {
        let (staff, seasons) = tokio::join!(st.kp.staff(id), st.kp.seasons(id, completed));
        stale_seasons = seasons.as_ref().is_ok_and(|s| s.stale);
        let staff = parts.take(staff, "актёры", "без актёров и съёмочной группы");
        let seasons = parts.take(seasons, "сезоны", "без сезонов Кинопоиска");
        // даты выхода — только если «Точная дата выхода» включена, список серий не дал сериалу даты (дата первой серии) и
        // люди с сезонами не провалились (карточка и так будет отказом): иначе незачем
        // (выключено — это не сбой и не потеря)
        let dist = if parts.failed.is_empty() && st.settings.effective(&st.cfg).exact_dates && !seasons_give_date(Some(&seasons)) {
            parts.take(st.kp.distributions(id).await, "даты выхода", "без даты выхода")
        } else {
            Vec::new()
        };
        (staff, dist, seasons)
    } else {
        let seasons = st.kp.seasons(id, completed).await;
        stale_seasons = seasons.as_ref().is_ok_and(|s| s.stale);
        let seasons = parts.take(seasons, "сезоны", "без сезонов Кинопоиска");
        (Vec::new(), Vec::new(), seasons)
    };
    parts.check()?;
    // карточка собрана: от какой даты считается возраст названия; сериал, который Кинопоиск не считает завершённым, идёт
    if record_age {
        st.kp.remember_age(id, show_age_reference(&film.value, Some(&seasons)), !completed);
    }
    if stale_seasons {
        parts.notes.push("сезоны из устаревшего кэша".to_string());
    }
    Ok(Loaded { film, seasons, staff, dist, parts })
}

impl Loaded {
    /// Пометки для журнала: чего не хватило.
    pub(crate) fn notes(&self) -> Vec<String> {
        let mut notes = self.parts.notes.clone();
        if self.film.stale {
            notes.push("карточка из устаревшего кэша".to_string());
        }
        notes
    }

    /// Запись сериала (с сезонами внутри — если просили).
    pub(crate) fn show(&self, opt: &MapOptions, with_children: bool) -> Metadata {
        let seasons = Some(&self.seasons);
        let mut m = show_metadata(&self.film.value, &self.staff, &self.dist, seasons, opt);
        if with_children {
            let list = show_seasons(&self.film.value, seasons, opt);
            m.children = Some(Children { size: list.len() as u32, metadata: list });
        }
        m
    }
}

pub(super) fn with_notes(mut outcome: String, notes: &[String]) -> String {
    if !notes.is_empty() {
        outcome.push_str(&format!(": {}", notes.join("; ")));
    }
    outcome
}

fn tv_key_of(st: &AppState, what: What, key: &str, t0: Instant) -> Result<TvKey, Response> {
    parse_tv_key(key).ok_or_else(|| {
        record(st, what, key, t0, false, Outcome::error(format!("ошибка: {BAD_KEY}")));
        error(StatusCode::BAD_REQUEST, BAD_KEY)
    })
}

fn show_id(k: &TvKey) -> i64 {
    match k {
        TvKey::Show(id) | TvKey::Season(id, _) | TvKey::Episode(id, ..) => *id,
    }
}

// ---- маршруты ----

pub async fn definition(State(st): State<AppState>) -> Json<Value> {
    record(&st, What::Definition, "", Instant::now(), false, Outcome::info("отдано"));
    Json(tv_provider(env!("CARGO_PKG_VERSION")))
}

pub async fn matches(State(st): State<AppState>, body: Bytes) -> Response {
    let t0 = Instant::now();
    let Some(req) = parse_request(&body) else {
        record(&st, WHAT_MATCH_SHOW, "", t0, false, Outcome::error("ошибка: тело запроса не разобрать как JSON"));
        return error(StatusCode::BAD_REQUEST, "тело запроса не разобрать как JSON");
    };
    let base = match_hint_text(&req.hint);
    match req.target {
        Target::Show => within(&st, WHAT_MATCH_SHOW, &base, t0, show_match(&st, &req.hint, &base, t0)).await,
        Target::Season(n) => {
            let hint = match n {
                Some(n) => format!("{base}, сезон {n}"),
                None => base,
            };
            let work = part_match(&st, WHAT_MATCH_SEASON, &req.hint, n.map(|n| (n, None)), &hint, t0);
            within(&st, WHAT_MATCH_SEASON, &hint, t0, work).await
        }
        Target::Episode(se) => {
            let hint = match se {
                Some((s, e)) => format!("{base}, сезон {s}, серия {e}"),
                None => base,
            };
            let work = part_match(&st, WHAT_MATCH_EPISODE, &req.hint, se.map(|(s, e)| (s, Some(e))), &hint, t0);
            within(&st, WHAT_MATCH_EPISODE, &hint, t0, work).await
        }
        Target::Other => {
            record(&st, WHAT_MATCH_SHOW, &base, t0, false, Outcome::info("не сериал, сезон и не серия: этот провайдер отвечает только за сериалы"));
            empty_answer()
        }
    }
}

/// Сериал (тип 2): лучший (если есть), а при ручном поиске — и варианты из поиска, только сериалы.
async fn show_match(st: &AppState, hint: &MatchHint, what: &str, t0: Instant) -> Response {
    let found = match find_or_answer(st, TV_PROVIDER, WHAT_MATCH_SHOW, what, t0, hint, Kind::Series).await {
        Ok(f) => f,
        Err(r) => return r,
    };
    let key_of = |id| tv_key(&TvKey::Show(id));
    // фильмы сериалу не варианты
    let candidate = |c: &SearchFilm| c.is_series().then(|| candidate_item(c));
    best_and_candidates(st, TV_PROVIDER, WHAT_MATCH_SHOW, what, t0, hint, Kind::Series, found, key_of, film_show_item, candidate).await
}

/// Сезон (тип 3) или серия (тип 4): ответ только при однозначном сериале; варианты никогда не отдаём.
/// `at`: (сезон, серия) — `None` значит, что номер не годится.
async fn part_match(st: &AppState, what_kind: What, hint: &MatchHint, at: Option<(u32, Option<u32>)>, what: &str, t0: Instant) -> Response {
    let empty = |outcome: Outcome| empty_match(st, TV_PROVIDER, what_kind, what, t0, outcome);
    let Some((season, episode)) = at else {
        return empty(Outcome::not_found("номер сезона или серии не годится"));
    };
    let found = match find_or_answer(st, TV_PROVIDER, what_kind, what, t0, hint, Kind::Series).await {
        Ok(f) => f,
        Err(r) => return r,
    };
    let Some((id, via)) = found.best else {
        return tmdb_part(st, what_kind, hint, season, episode, what, t0).await.unwrap_or_else(|| empty(Outcome::not_found("не нашёл")));
    };
    let first = load_with(st, id, false, false).await;
    // номер из пути устарел: ищем по названию и году; для номера из GUID Plex и для введённого руками этого нет
    let load = |n: i64| load_with(st, n, false, false);
    let (id, loaded, replaced) = match retry_on_dead_path_id(st, hint, Kind::Series, id, via, first, load).await {
        Ok(x) => x,
        Err(e) => {
            record(st, what_kind, what, t0, false, Outcome::error(format!("ошибка: {e}")));
            return unavailable(&e);
        }
    };
    let how = replaced.map_or_else(|| via_text(via).to_string(), |(old, new)| stale_path_via(old, new));
    let loaded = match loaded {
        Ok(l) => l,
        Err(CardError::NoCard(KpError::NotFound)) => {
            let none = || empty(Outcome::not_found(format!("{}: карточки на Кинопоиске нет", tv_key(&TvKey::Show(id)))).id(id));
            return tmdb_part(st, what_kind, hint, season, episode, what, t0).await.unwrap_or_else(none);
        }
        Err(CardError::NoCard(KpError::NoKey)) => return empty(Outcome::not_found(format!("{}: карточки на Кинопоиске нет", tv_key(&TvKey::Show(id)))).id(id)),
        Err(e) => {
            record(st, what_kind, what, t0, false, Outcome::error(format!("ошибка: {}", e.text())).id(id));
            return error(e.status(), &e.text());
        }
    };
    st.kp.remember_hint_year(id, hint.year);
    let (film, seasons, opt) = (&loaded.film.value, Some(&loaded.seasons), options(st));
    let (item, key) = match episode {
        Some(e) => (episode_item(film, seasons, season, e, &opt), TvKey::Episode(id, season, e)),
        None => {
            let mut item = season_item(film, seasons, season, &opt);
            let eps = season_episodes(film, seasons, season, &opt);
            item.children = Some(Children { size: eps.len() as u32, metadata: eps });
            (item, TvKey::Season(id, season))
        }
    };
    let show = item.grandparent_title.clone().or_else(|| item.parent_title.clone()).unwrap_or_default();
    let outcome = with_notes(format!("{} «{show}» ({how})", tv_key(&key)), &loaded.notes());
    // подсказка об имени файла серии — только в сопоставлении сезона и только по видеофайлу; ответ Plex от неё не зависит
    let naming = match (what_kind, hint.filename.as_deref()) {
        (WHAT_MATCH_SEASON, Some(file)) if VIDEO_EXT.is_match(file.trim()) => match episode_name_problem(file) {
            Some(NameProblem::Misread) => Some((true, file)),
            None => Some((false, file)),
            Some(NameProblem::Unreadable) => None,
        },
        _ => None,
    };
    // приписку об именах файлов журнал добавляет сам, после обрезки длинного итога
    let mut found = Outcome::found(outcome).id(id).title(&show).via(&how);
    if let Some((misread, file)) = naming {
        found = found.naming(misread, file);
    }
    record(st, what_kind, what, t0, loaded.parts.from_cache, found);
    Json(container(TV_PROVIDER, vec![item])).into_response()
}

/// Сопоставление сезона или серии из TMDB, когда Кинопоиск сериал не нашёл: готовый ответ с записью в журнале.
async fn tmdb_part(st: &AppState, what_kind: What, hint: &MatchHint, season: u32, episode: Option<u32>, what: &str, t0: Instant) -> Option<Response> {
    let (item, show, how) = super::tmdb::part_match(st, hint, season, episode).await?;
    let outcome = Outcome::found(format!("{} «{show}» ({how})", item.rating_key)).title(&show).via(how).tmdb();
    record(st, what_kind, what, t0, false, outcome);
    Some(Json(container(TV_PROVIDER, vec![item])).into_response())
}

pub async fn metadata(State(st): State<AppState>, Path(key): Path<String>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let t0 = Instant::now();
    let what = match parse_tv_key(&key).or_else(|| Family::Tmdb.parse_tv_key(&key)) {
        Some(TvKey::Show(_)) | None => WHAT_SHOW,
        Some(TvKey::Season(..)) => WHAT_SEASON,
        Some(TvKey::Episode(..)) => WHAT_EPISODE,
    };
    let with_children = param(&q, "includeChildren").is_some_and(|v| as_flag(&Value::String(v.to_string())));
    within(&st, what, &key, t0, metadata_answer(&st, what, &key, with_children, t0)).await
}

/// Ключ карточки из TMDB (`tmdb-…`), если карточки из TMDB сейчас возможны; иначе такой ключ — как неверный, как прежде.
fn tmdb_key<'a>(st: &'a AppState, key: &str) -> Option<(TvKey, &'a std::sync::Arc<crate::tmdb::TmdbClient>)> {
    Some((Family::Tmdb.parse_tv_key(key)?, super::tmdb::client(st)?))
}

async fn metadata_answer(st: &AppState, what: What, key: &str, with_children: bool, t0: Instant) -> Response {
    if let Some((tk, tmdb)) = tmdb_key(st, key) {
        return super::tmdb::tv_card(st, tmdb, what, key, tk, with_children, t0).await;
    }
    let tk = match tv_key_of(st, what, key, t0) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let loaded = match load(st, show_id(&tk), matches!(tk, TvKey::Show(_))).await {
        Ok(l) => l,
        Err(e) => return fail(st, what, key, t0, &e),
    };
    let mut opt = options(st);
    // фото людей из TMDB, лица на них и замены обложки и фона — только у карточки сериала
    if matches!(tk, TvKey::Show(_)) {
        opt.year_hint = st.kp.hint_year(show_id(&tk));
        card_extras(st, TitleKind::Tv, &loaded.film.value, &loaded.staff, &mut opt).await;
    }
    let (film, seasons) = (&loaded.film.value, Some(&loaded.seasons));
    let mut subs = None;
    let (item, shown, show) = match tk {
        TvKey::Show(_) => {
            let m = loaded.show(&opt, with_children);
            let cover = crate::map::images::good_url(film.cover_url.as_deref());
            subs = note_substitutes(st, &m, TitleType::Show, CardSource::Kinopoisk, cover);
            let title = m.title.clone();
            (m, format!("«{title}»"), title)
        }
        TvKey::Season(_, n) => {
            let mut m = season_item(film, seasons, n, &opt);
            if with_children {
                let list = season_episodes(film, seasons, n, &opt);
                m.children = Some(Children { size: list.len() as u32, metadata: list });
            }
            let show = m.parent_title.clone().unwrap_or_default();
            let shown = format!("«{show}»: {}", m.title);
            (m, shown, show)
        }
        TvKey::Episode(_, s, e) => {
            let m = episode_item(film, seasons, s, e, &opt);
            let show = m.grandparent_title.clone().unwrap_or_default();
            let shown = format!("«{show}»: {}", m.title);
            (m, shown, show)
        }
    };
    let outcome = with_substitutes(with_notes(format!("{key} {shown}"), &loaded.notes()), subs);
    record(st, what, key, t0, loaded.parts.from_cache, Outcome::found(outcome).id(show_id(&tk)).title(&show));
    Json(container(TV_PROVIDER, vec![item])).into_response()
}

pub async fn children(State(st): State<AppState>, Path(key): Path<String>, Query(q): Query<Vec<(String, String)>>, headers: HeaderMap) -> Response {
    let t0 = Instant::now();
    within(&st, WHAT_CHILDREN, &key, t0, list_answer(&st, WHAT_CHILDREN, &key, &q, &headers, false, t0)).await
}

pub async fn grandchildren(State(st): State<AppState>, Path(key): Path<String>, Query(q): Query<Vec<(String, String)>>, headers: HeaderMap) -> Response {
    let t0 = Instant::now();
    within(&st, WHAT_GRANDCHILDREN, &key, t0, list_answer(&st, WHAT_GRANDCHILDREN, &key, &q, &headers, true, t0)).await
}

/// `/children` (сезоны сериала или серии сезона) и `/grandchildren` (все серии сериала), постранично.
async fn list_answer(st: &AppState, what: What, key: &str, q: &[(String, String)], headers: &HeaderMap, grand: bool, t0: Instant) -> Response {
    let tmdb = tmdb_key(st, key);
    let tk = match &tmdb {
        Some((tk, _)) => tk.clone(),
        None => match tv_key_of(st, what, key, t0) {
            Ok(k) => k,
            Err(r) => return r,
        },
    };
    // `/children` — у сериала и сезона; `/grandchildren` — только у сериала: прочее — как неверный ключ
    let fits = if grand { matches!(tk, TvKey::Show(_)) } else { !matches!(tk, TvKey::Episode(..)) };
    if !fits {
        record(st, what, key, t0, false, Outcome::error(format!("ошибка: {NO_CHILDREN}")));
        return error(StatusCode::BAD_REQUEST, NO_CHILDREN);
    }
    if let Some((_, client)) = tmdb {
        return super::tmdb::tv_list(st, client, what, key, tk, q, headers, grand, t0).await;
    }
    let loaded = match load(st, show_id(&tk), false).await {
        Ok(l) => l,
        Err(e) => return fail(st, what, key, t0, &e),
    };
    let (film, seasons, opt) = (&loaded.film.value, Some(&loaded.seasons), options(st));
    let all: Vec<Metadata> = match tk {
        TvKey::Show(_) if grand => season_numbers(seasons).into_iter().flat_map(|n| season_episodes(film, seasons, n, &opt)).collect(),
        TvKey::Show(_) => show_seasons(film, seasons, &opt),
        TvKey::Season(_, n) => season_episodes(film, seasons, n, &opt),
        TvKey::Episode(..) => Vec::new(),
    };
    let start = page_value(q, headers, "X-Plex-Container-Start", 0);
    let size = page_value(q, headers, "X-Plex-Container-Size", DEFAULT_PAGE);
    let outcome = with_notes(format!("{key}: всего {}, страница с {start}, не больше {size}", all.len()), &loaded.notes());
    record(st, what, key, t0, loaded.parts.from_cache, Outcome::found(outcome).id(show_id(&tk)));
    page_answer(all, start, size)
}

/// Plex спрашивает дополнения после каждого сопоставления; у нас их нет. В журнал не пишется, Кинопоиск не трогает.
pub async fn extras(State(st): State<AppState>, Path(key): Path<String>) -> Response {
    match parse_tv_key(&key) {
        Some(_) => empty_answer(),
        None if tmdb_key(&st, &key).is_some() => empty_answer(),
        None => error(StatusCode::BAD_REQUEST, BAD_KEY),
    }
}

pub async fn images(State(st): State<AppState>, Path(key): Path<String>) -> Response {
    let t0 = Instant::now();
    within(&st, What::Images, &key, t0, images_answer(&st, &key, t0)).await
}

/// Сериал — как у фильма; сезон — только постеры сериала; серия — пустой список.
async fn images_answer(st: &AppState, key: &str, t0: Instant) -> Response {
    if let Some((tk, tmdb)) = tmdb_key(st, key) {
        return match tk {
            TvKey::Episode(..) => {
                record(st, What::Images, key, t0, false, Outcome::found(format!("{key}: у серии картинок нет")).tmdb());
                Json(images_container(TV_PROVIDER, Vec::new())).into_response()
            }
            TvKey::Show(id) => super::tmdb::images(st, tmdb, key, TitleKind::Tv, id, false, t0).await,
            TvKey::Season(id, _) => super::tmdb::images(st, tmdb, key, TitleKind::Tv, id, true, t0).await,
        };
    }
    let tk = match tv_key_of(st, What::Images, key, t0) {
        Ok(k) => k,
        Err(r) => return r,
    };
    if matches!(tk, TvKey::Episode(..)) {
        record(st, What::Images, key, t0, false, Outcome::found(format!("{key}: у серии картинок нет")));
        return Json(images_container(TV_PROVIDER, Vec::new())).into_response();
    }
    let posters_only = matches!(tk, TvKey::Season(..));
    let (mut imgs, from_cache, missing) = match load_images(st, What::Images, key, t0, show_id(&tk), posters_only, (!posters_only).then_some(TitleKind::Tv)).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if posters_only {
        imgs.retain(|i| i.r#type == "coverPoster");
    }
    let mut outcome = format!("{key}: картинок {}", imgs.len());
    if !missing.is_empty() {
        outcome.push_str(&format!(", не получилось: {missing}"));
    }
    record(st, What::Images, key, t0, from_cache, Outcome::found(outcome));
    Json(images_container(TV_PROVIDER, imgs)).into_response()
}
