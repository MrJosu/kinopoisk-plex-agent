//! Карточки из TMDB для названий, которых на Кинопоиске ещё нет («лучше так, чем ничего»): сопоставление, когда
//! Кинопоиск ничего не нашёл, и все адреса Plex для ключей `tmdb-…`. Действует, только если задан ключ TMDB и включены
//! «Карточки из TMDB для новинок»; Кинопоиск, если знает название, всегда главнее. Пауза после отказа ключа и пауза при
//! недоступности TMDB соблюдаются: тогда — сохранённая копия или отказ, как у Кинопоиска.

use std::sync::Arc;
use std::time::Instant;

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;

use super::common::{error, face_crops, match_item, note_substitutes, options, record, with_substitutes, Outcome};
use super::tv::{page_answer, page_value, with_notes};
use crate::app::AppState;
use crate::config::TMDB_POSTER_BASE;
use crate::journal::Kind as What;
use crate::map::tmdb as tm;
use crate::map::tv::{episode_item, season_episodes, season_item, show_metadata, show_seasons};
use crate::map::{movie_metadata, MapOptions};
use crate::matching::{kp_id_from_title, tmdb_id_from_own_guid, Kind, MatchHint};
use crate::plex::ids::{children_path, item_path, Family, TvKey, MOVIE_PROVIDER, TV_PROVIDER};
use crate::plex::types::{container, images_container, Children, Metadata};
use crate::substitutes::{CardSource, TitleType};
use crate::tmdb::{CardFail, Got, TitleHit, TitleKind, TmdbClient};
use crate::tmdb_model::{TmdbSeason, TmdbShow};

/// Вариантов TMDB при ручном поиске — не больше стольких (после вариантов Кинопоиска).
const MAX_CANDIDATES: usize = 5;
const FAMILY: Family = Family::Tmdb;
/// Сколько страница списка, если Plex размер не назвал (как у Кинопоиска).
const DEFAULT_PAGE: usize = 50;

/// Клиент TMDB, если карточки из TMDB сейчас возможны: ключ задан и настройка включена.
pub(crate) fn client(st: &AppState) -> Option<&Arc<TmdbClient>> {
    st.tmdb.as_ref().filter(|_| st.settings.effective(&st.cfg).tmdb_cards)
}

fn title_kind(kind: Kind) -> TitleKind {
    match kind {
        Kind::Movie => TitleKind::Movie,
        Kind::Series => TitleKind::Tv,
    }
}

/// Номер в ключе карточки из TMDB: у фильмов — `tmdb-1`, у сериалов — номер сериала (для «поиск уже идёт» он
/// отрицательный: так он не пересекается с номерами Кинопоиска).
fn card_id(id: i64) -> i64 {
    -id
}

/// Настройки карточки из TMDB: как у Кинопоиска, но ключи и GUID — `tmdb-…`.
fn card_options(st: &AppState) -> MapOptions {
    MapOptions { family: FAMILY, ..options(st) }
}

/// Название из подсказки, по которому есть смысл искать: не пусто и не вписанный номер Кинопоиска.
fn hint_title(hint: &MatchHint) -> Option<&str> {
    hint.title.as_deref().map(str::trim).filter(|t| !t.is_empty() && kp_id_from_title(t).is_none())
}

/// Запись сопоставления для найденного на TMDB.
fn match_entry(kind: Kind, hit: &TitleHit) -> Metadata {
    let poster = hit.poster.as_ref().map(|p| format!("{TMDB_POSTER_BASE}{p}"));
    match kind {
        Kind::Movie => {
            let key = FAMILY.movie_key(hit.id);
            match_item("movie", key.clone(), item_path(&key), FAMILY.movie_guid(hit.id), hit.title.clone(), hit.year, poster.as_deref())
        }
        Kind::Series => {
            let k = TvKey::Show(hit.id);
            let key = FAMILY.tv_key(&k);
            match_item("show", key.clone(), children_path(&key), FAMILY.tv_guid(&k), hit.title.clone(), hit.year, poster.as_deref())
        }
    }
}

/// Название по номеру TMDB (из описания фильма или сериала: оно же понадобится карточке).
async fn by_id(tmdb: &TmdbClient, kind: TitleKind, id: i64) -> Option<TitleHit> {
    let year = |d: &Option<String>| d.as_deref().and_then(|d| d.get(..4)).and_then(|y| y.parse().ok());
    let (title, year, poster) = match kind {
        TitleKind::Movie => {
            let m = tmdb.movie(id).await.ok()?.value;
            (m.title.clone().or(m.original_title.clone()), year(&m.release_date), m.poster_path)
        }
        TitleKind::Tv => {
            let s = tmdb.show(id).await.ok()?.value;
            (s.name.clone().or(s.original_name.clone()), year(&s.first_air_date), s.poster_path)
        }
    };
    let title = title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty())?;
    Some(TitleHit { id, title, year, poster: crate::tmdb::photo_path(poster) })
}

/// Номер TMDB для подсказки: свой GUID карточки из TMDB, иначе поиск по названию и году (`match_title`).
async fn resolve(tmdb: &TmdbClient, hint: &MatchHint, kind: TitleKind) -> Option<(TitleHit, &'static str)> {
    if let Some(id) = hint.guid.as_deref().and_then(tmdb_id_from_own_guid) {
        if let Some(hit) = by_id(tmdb, kind, id).await {
            return Some((hit, "из TMDB: по своему GUID"));
        }
    }
    let hit = tmdb.match_title(kind, hint_title(hint)?, hint.year).await?;
    Some((hit, if hint.year.is_some() { "из TMDB: по названию и году" } else { "из TMDB: по названию" }))
}

/// Сопоставление фильма или сериала, когда Кинопоиск ничего не дал: запись и итог для журнала.
pub(crate) async fn auto_match(st: &AppState, hint: &MatchHint, kind: Kind) -> Option<(Metadata, Outcome)> {
    let tmdb = client(st)?;
    let (hit, how) = resolve(tmdb, hint, title_kind(kind)).await?;
    let item = match_entry(kind, &hit);
    let outcome = Outcome::found(format!("{} «{}» ({how})", item.rating_key, hit.title)).title(&hit.title).via(how).tmdb();
    Some((item, outcome))
}

/// Ручной поиск: варианты TMDB с совпавшим названием (не больше `MAX_CANDIDATES`), которых ещё нет в списке.
pub(crate) async fn candidates(st: &AppState, hint: &MatchHint, kind: Kind, have: &[Metadata]) -> Vec<Metadata> {
    let (Some(tmdb), Some(title)) = (client(st), hint_title(hint)) else { return Vec::new() };
    let hits = tmdb.title_candidates(title_kind(kind), title, hint.year, MAX_CANDIDATES).await;
    hits.iter().map(|h| match_entry(kind, h)).filter(|m| !have.iter().any(|x| x.rating_key == m.rating_key)).collect()
}

/// Сезон с сериями или серия сериала из TMDB (готовые записи Plex).
fn part_item(st: &AppState, show: &TmdbShow, season: Option<&TmdbSeason>, n: u32, episode: Option<u32>, with_children: bool) -> Metadata {
    let opt = card_options(st);
    let film = tm::show_film(show);
    let seasons = tm::seasons(show, season);
    match episode {
        Some(e) => {
            let mut m = episode_item(&film, Some(&seasons), n, e, &opt);
            tm::finish_episode(&mut m, season);
            m
        }
        None => {
            let mut m = season_item(&film, Some(&seasons), n, &opt);
            let brief = show.seasons.iter().find(|b| b.season_number == Some(i64::from(n)));
            let name = season.and_then(|s| s.name.as_deref()).or(brief.and_then(|b| b.name.as_deref()));
            let poster = season.and_then(|s| s.poster_path.clone()).or(brief.and_then(|b| b.poster_path.clone()));
            tm::finish_season(&mut m, show, name, &poster);
            if with_children {
                let mut eps = season_episodes(&film, Some(&seasons), n, &opt);
                eps.iter_mut().for_each(|ep| tm::finish_episode(ep, season));
                m.children = Some(Children { size: eps.len() as u32, metadata: eps });
            }
            m
        }
    }
}

/// Сопоставление сезона (с сериями) или серии, когда Кинопоиск сериал не нашёл: запись, название сериала, как найден.
pub(crate) async fn part_match(st: &AppState, hint: &MatchHint, n: u32, episode: Option<u32>) -> Option<(Metadata, String, &'static str)> {
    let tmdb = client(st)?;
    let (hit, how) = resolve(tmdb, hint, TitleKind::Tv).await?;
    let show = tmdb.show(hit.id).await.ok()?.value;
    // сезона у TMDB нет (или он не ответил) — серии всё равно предлагаются по номерам, как у Кинопоиска
    let season = tmdb.season(hit.id, n).await.ok().map(|g| g.value);
    let item = part_item(st, &show, season.as_ref(), n, episode, true);
    let title = item.grandparent_title.clone().or_else(|| item.parent_title.clone()).unwrap_or(hit.title);
    Some((item, title, how))
}

// ---- адреса для ключей `tmdb-…` ----

/// Не получилось: запись в журнале и ответ той же формы, что у Кинопоиска (404 — нет такого номера, 503 — нет данных).
fn fail(st: &AppState, what: What, key: &str, t0: Instant, f: CardFail) -> Response {
    let (code, text) = match f {
        CardFail::NotFound => (StatusCode::NOT_FOUND, "в TMDB нет такого ID"),
        CardFail::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "TMDB не отвечает, а сохранённой копии нет"),
    };
    record(st, what, key, t0, false, Outcome::error(format!("ошибка: {text}")).tmdb());
    error(code, text)
}

fn stale_note<T>(got: &Got<T>) -> Vec<String> {
    if got.stale { vec!["из устаревшего кэша: TMDB не ответил".to_string()] } else { Vec::new() }
}

/// Карточка фильма из TMDB.
pub(crate) async fn movie_card(st: &AppState, tmdb: &TmdbClient, key: &str, id: i64, t0: Instant) -> Response {
    let got = match tmdb.movie(id).await {
        Ok(g) => g,
        Err(f) => return fail(st, What::Movie, key, t0, f),
    };
    let m = &got.value;
    let film = tm::movie_film(m);
    let (staff, photos) = tm::movie_people(m);
    let mut opt = card_options(st);
    opt.face_crops = face_crops(st, card_id(id), &staff, &photos, Instant::now()).await;
    opt.tmdb_photos = photos;
    let mut md = movie_metadata(&film, &staff, &[], &opt);
    tm::finish_movie(&mut md, m, &opt);
    let subs = note_substitutes(st, &md, TitleType::Movie, CardSource::Tmdb, None);
    let outcome = with_substitutes(with_notes(format!("{key} «{}» (из TMDB)", md.title), &stale_note(&got)), subs);
    record(st, What::Movie, key, t0, got.from_cache, Outcome::found(outcome).title(&md.title).tmdb());
    Json(container(MOVIE_PROVIDER, vec![md])).into_response()
}

/// Сериал и, если ключ — сезона или серии, этот сезон.
async fn show_and_season(tmdb: &TmdbClient, tk: &TvKey) -> Result<(Got<TmdbShow>, Option<Got<TmdbSeason>>), CardFail> {
    let (id, n) = match tk {
        TvKey::Show(id) => (*id, None),
        TvKey::Season(id, n) | TvKey::Episode(id, n, _) => (*id, Some(*n)),
    };
    let show = tmdb.show(id).await?;
    let season = match n {
        None => None,
        Some(n) => match tmdb.season(id, n).await {
            Ok(g) => Some(g),
            // такого сезона у TMDB нет: серии всё равно предлагаются по номерам
            Err(CardFail::NotFound) => None,
            Err(f) => return Err(f),
        },
    };
    Ok((show, season))
}

/// Карточка сериала, сезона или серии из TMDB.
pub(crate) async fn tv_card(st: &AppState, tmdb: &TmdbClient, what: What, key: &str, tk: TvKey, with_children: bool, t0: Instant) -> Response {
    let (show, season) = match show_and_season(tmdb, &tk).await {
        Ok(x) => x,
        Err(f) => return fail(st, what, key, t0, f),
    };
    let s = &show.value;
    let season_data = season.as_ref().map(|g| &g.value);
    let mut subs = None;
    let (item, shown) = match tk {
        TvKey::Show(id) => {
            let film = tm::show_film(s);
            let seasons = tm::seasons(s, None);
            let (staff, photos) = tm::show_people(s);
            let mut opt = card_options(st);
            opt.face_crops = face_crops(st, card_id(id), &staff, &photos, Instant::now()).await;
            opt.tmdb_photos = photos;
            let mut m = show_metadata(&film, &staff, &[], Some(&seasons), &opt);
            if with_children {
                let list = show_seasons(&film, Some(&seasons), &opt);
                m.children = Some(Children { size: list.len() as u32, metadata: list });
            }
            tm::finish_show(&mut m, s, &opt);
            subs = note_substitutes(st, &m, TitleType::Show, CardSource::Tmdb, None);
            let shown = format!("«{}»", m.title);
            (m, shown)
        }
        TvKey::Season(_, n) => {
            let m = part_item(st, s, season_data, n, None, with_children);
            let shown = format!("«{}»: {}", m.parent_title.clone().unwrap_or_default(), m.title);
            (m, shown)
        }
        TvKey::Episode(_, n, e) => {
            let m = part_item(st, s, season_data, n, Some(e), false);
            let shown = format!("«{}»: {}", m.grandparent_title.clone().unwrap_or_default(), m.title);
            (m, shown)
        }
    };
    let title = tm::show_film(s).name_ru.unwrap_or_default();
    let mut notes = stale_note(&show);
    if let Some(g) = &season {
        notes.extend(stale_note(g));
    }
    let from_cache = show.from_cache && season.as_ref().is_none_or(|g| g.from_cache);
    let outcome = with_substitutes(with_notes(format!("{key} {shown} (из TMDB)"), &notes), subs);
    record(st, what, key, t0, from_cache, Outcome::found(outcome).title(&title).tmdb());
    Json(container(TV_PROVIDER, vec![item])).into_response()
}

/// `/children` и `/grandchildren` сериала из TMDB, постранично (`list_answer` уже проверил, что ключ годится).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn tv_list(st: &AppState, tmdb: &TmdbClient, what: What, key: &str, tk: TvKey, q: &[(String, String)], headers: &HeaderMap, grand: bool, t0: Instant) -> Response {
    let (show, season) = match show_and_season(tmdb, &tk).await {
        Ok(x) => x,
        Err(f) => return fail(st, what, key, t0, f),
    };
    let s = &show.value;
    let opt = card_options(st);
    let film = tm::show_film(s);
    let all: Vec<Metadata> = match tk {
        TvKey::Show(_) if grand => {
            // все серии — по сезонам, которые знает TMDB
            let mut all = Vec::new();
            for n in s.seasons.iter().filter_map(|b| b.season_number.and_then(|n| u32::try_from(n).ok())) {
                let data = match tmdb.season(s.id, n).await {
                    Ok(g) => Some(g.value),
                    Err(CardFail::NotFound) => None,
                    Err(f) => return fail(st, what, key, t0, f),
                };
                let seasons = tm::seasons(s, data.as_ref());
                let mut eps = season_episodes(&film, Some(&seasons), n, &opt);
                eps.iter_mut().for_each(|ep| tm::finish_episode(ep, data.as_ref()));
                all.extend(eps);
            }
            all
        }
        TvKey::Show(_) => {
            let mut list = show_seasons(&film, Some(&tm::seasons(s, None)), &opt);
            tm::finish_seasons(&mut list, s);
            list
        }
        TvKey::Season(_, n) => {
            let data = season.as_ref().map(|g| &g.value);
            let mut eps = season_episodes(&film, Some(&tm::seasons(s, data)), n, &opt);
            eps.iter_mut().for_each(|ep| tm::finish_episode(ep, data));
            eps
        }
        TvKey::Episode(..) => Vec::new(),
    };
    let start = page_value(q, headers, "X-Plex-Container-Start", 0);
    let size = page_value(q, headers, "X-Plex-Container-Size", DEFAULT_PAGE);
    let outcome = format!("{key}: всего {}, страница с {start}, не больше {size} (из TMDB)", all.len());
    record(st, what, key, t0, show.from_cache, Outcome::found(with_notes(outcome, &stale_note(&show))).tmdb());
    page_answer(all, start, size)
}

/// Картинки на выбор из TMDB: у фильма и сериала — обложки и фоны, у сезона — только обложки, у серии — ничего.
pub(crate) async fn images(st: &AppState, tmdb: &TmdbClient, key: &str, kind: TitleKind, id: i64, posters_only: bool, t0: Instant) -> Response {
    let provider = if kind == TitleKind::Movie { MOVIE_PROVIDER } else { TV_PROVIDER };
    let got = match tmdb.title_images(kind, id).await {
        Ok(g) => g,
        Err(f) => return fail(st, What::Images, key, t0, f),
    };
    let mut imgs = tm::images(&got.value);
    if posters_only {
        imgs.retain(|i| i.r#type == "coverPoster");
    }
    record(st, What::Images, key, t0, got.from_cache, Outcome::found(format!("{key}: картинок {} (из TMDB)", imgs.len())).tmdb());
    Json(images_container(provider, imgs)).into_response()
}
