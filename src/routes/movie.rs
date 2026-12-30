//! Маршруты провайдера `/movie`: описание провайдера, сопоставление, карточка, картинки. Каждый запрос Plex попадает в журнал.

use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::Value;

use super::common::{
    as_flag, as_i64, as_text, as_year, best_and_candidates, candidate_title, empty_match, error, fail, find_or_answer,
    load_images, match_hint_text, match_item, options, parse_object, card_extras, note_substitutes, record, with_substitutes, within, CardError, Outcome, Parts,
};
use crate::app::AppState;
use crate::journal::Kind as What;
use crate::kp::client::KpError;
use crate::kp::model::{Film, SearchFilm};
use crate::map::images::good_url;
use crate::substitutes::{CardSource, TitleType};
use crate::tmdb::TitleKind;
use crate::map::dates::film_age_reference;
use crate::map::{display_title, movie_metadata};
use crate::matching::{Kind, MatchHint};
use crate::plex::ids::{item_path, movie_guid, movie_key, movie_provider, parse_movie_key, Family, MOVIE_PROVIDER};
use crate::plex::types::{container, images_container, Metadata};

const WHAT_MATCH: What = What::MatchMovie;
const WHAT_CARD: What = What::Movie;

/// Тело запроса → (подсказка, это фильм ли). Тип не указан — считаем фильмом.
fn parse_request(body: &[u8]) -> Option<(MatchHint, bool)> {
    let o = parse_object(body)?;
    let is_movie = match o.get("type").filter(|t| !t.is_null()) {
        None => true,
        Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("movie") => true,
        Some(t) => as_i64(t) == Some(1),
    };
    let hint = MatchHint {
        title: as_text(o.get("title")),
        year: as_year(o.get("year")),
        filename: as_text(o.get("filename")),
        guid: as_text(o.get("guid")),
        manual: o.get("manual").is_some_and(as_flag),
    };
    Some((hint, is_movie))
}

// ---- элементы ответа сопоставления ----

fn movie_item(id: i64, title: String, year: Option<i32>, poster: Option<&str>) -> Metadata {
    match_item("movie", movie_key(id), item_path(&movie_key(id)), movie_guid(id), title, year, poster)
}

fn film_item(film: &Film, opt: &crate::map::MapOptions) -> Metadata {
    movie_item(film.kinopoisk_id, display_title(film, opt).0, crate::map::dates::known_year(film.year), film.poster_url.as_deref())
}

fn candidate_item(c: &SearchFilm) -> Metadata {
    movie_item(c.id, candidate_title(c, movie_key(c.id)), c.year_text().parse().ok(), c.poster_url_preview.as_deref())
}

// ---- маршруты ----

pub async fn definition(State(st): State<AppState>) -> Json<Value> {
    // первый запрос Plex к провайдеру: по нему видно, дошёл ли Plex вообще
    record(&st, What::Definition, "", Instant::now(), false, Outcome::info("отдано"));
    Json(movie_provider(env!("CARGO_PKG_VERSION")))
}

pub async fn matches(State(st): State<AppState>, body: Bytes) -> Response {
    let t0 = Instant::now();
    let Some((hint, is_movie)) = parse_request(&body) else {
        record(&st, WHAT_MATCH, "", t0, false, Outcome::error("ошибка: тело запроса не разобрать как JSON"));
        return error(StatusCode::BAD_REQUEST, "тело запроса не разобрать как JSON");
    };
    let what = match_hint_text(&hint);
    within(&st, WHAT_MATCH, &what, t0, match_answer(&st, &hint, is_movie, &what, t0)).await
}

async fn match_answer(st: &AppState, hint: &MatchHint, is_movie: bool, what: &str, t0: Instant) -> Response {
    if !is_movie {
        return empty_match(st, MOVIE_PROVIDER, WHAT_MATCH, what, t0, Outcome::info("не фильм: этот провайдер отвечает только за фильмы"));
    }
    let found = match find_or_answer(st, MOVIE_PROVIDER, WHAT_MATCH, what, t0, hint, Kind::Movie).await {
        Ok(f) => f,
        Err(r) => return r,
    };
    best_and_candidates(st, MOVIE_PROVIDER, WHAT_MATCH, what, t0, hint, Kind::Movie, found, movie_key, film_item, |c| Some(candidate_item(c))).await
}

/// Номер из ratingKey; кривой ключ — 400. Журнал дописывает сама.
fn rating_key_id(st: &AppState, what: What, key: &str, t0: Instant) -> Result<i64, Response> {
    parse_movie_key(key).ok_or_else(|| {
        record(st, what, key, t0, false, Outcome::error("ошибка: ratingKey не похож на kp-<число>"));
        error(StatusCode::BAD_REQUEST, "ratingKey не похож на kp-<число>")
    })
}

pub async fn metadata(State(st): State<AppState>, Path(key): Path<String>) -> Response {
    let t0 = Instant::now();
    within(&st, WHAT_CARD, &key, t0, metadata_answer(&st, &key, t0)).await
}

/// Карточка фильма, как её получит Plex: запись, пометки (чего не хватило) и взята ли вся из кэша. Её собирают и
/// обработчик Plex, и «Проверка» на странице; журнал здесь не пишется.
pub(crate) struct MovieCard {
    pub(crate) metadata: Metadata,
    pub(crate) notes: Vec<String>,
    pub(crate) from_cache: bool,
    /// Обложка-фон самого Кинопоиска (для «Подмен»: другой фон у карточки — кадр).
    pub(crate) cover: Option<String>,
}

/// `tmdb` — искать фото людей в TMDB, лица на них и замены обложки и фона (карточка для Plex; «Проверка» их не ищет).
pub(crate) async fn movie_card(st: &AppState, id: i64, tmdb: bool) -> Result<MovieCard, CardError> {
    // номера на Кинопоиске нет, и это помнится: ни людей, ни дат не спрашиваем
    if st.kp.known_missing(id) {
        return Err(CardError::NoCard(KpError::NotFound));
    }
    // «Точная дата выхода» выключена в настройках: даты не спрашиваем, это не сбой и не потеря
    let exact_dates = st.settings.effective(&st.cfg).exact_dates;
    // номер известен из ratingKey: карточка, люди и даты — одновременно
    let (film, staff, dist) = tokio::join!(st.kp.film(id), st.kp.staff(id), async {
        if exact_dates { Some(st.kp.distributions(id).await) } else { None }
    });
    let film = film.map_err(CardError::NoCard)?;
    let mut parts = Parts::new(film.from_cache);
    let staff = parts.take(staff, "актёры", "без актёров и съёмочной группы");
    let dist = match dist {
        Some(dist) => parts.take(dist, "даты выхода", "без даты выхода"),
        None => Vec::new(),
    };
    parts.check()?;
    // карточка собрана: от какой даты считается возраст названия (для сроков хранения в кэше)
    st.kp.remember_age(id, film_age_reference(&dist, film.value.year), false);
    let mut notes = parts.notes;
    if film.stale {
        notes.push("карточка из устаревшего кэша".to_string());
    }
    let mut opt = options(st);
    opt.year_hint = st.kp.hint_year(id);
    if tmdb {
        card_extras(st, TitleKind::Movie, &film.value, &staff, &mut opt).await;
    }
    let metadata = movie_metadata(&film.value, &staff, &dist, &opt);
    let cover = good_url(film.value.cover_url.as_deref()).map(str::to_string);
    Ok(MovieCard { metadata, notes, from_cache: parts.from_cache, cover })
}

async fn metadata_answer(st: &AppState, key: &str, t0: Instant) -> Response {
    // карточка из TMDB (названия на Кинопоиске нет); без ключа TMDB или с выключенной настройкой — как прежде: ключ не годится
    if let (Some(id), Some(tmdb)) = (Family::Tmdb.parse_movie_key(key), super::tmdb::client(st)) {
        return super::tmdb::movie_card(st, tmdb, key, id, t0).await;
    }
    let id = match rating_key_id(st, WHAT_CARD, key, t0) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let card = match movie_card(st, id, true).await {
        Ok(c) => c,
        Err(e) => return fail(st, WHAT_CARD, key, t0, &e),
    };
    let mut outcome = format!("{} «{}»", movie_key(id), card.metadata.title);
    if !card.notes.is_empty() {
        outcome.push_str(&format!(": {}", card.notes.join("; ")));
    }
    let subs = note_substitutes(st, &card.metadata, TitleType::Movie, CardSource::Kinopoisk, card.cover.as_deref());
    record(st, WHAT_CARD, key, t0, card.from_cache, Outcome::found(with_substitutes(outcome, subs)).id(id).title(&card.metadata.title));
    Json(container(MOVIE_PROVIDER, vec![card.metadata])).into_response()
}

pub async fn images(State(st): State<AppState>, Path(key): Path<String>) -> Response {
    let t0 = Instant::now();
    within(&st, What::Images, &key, t0, images_answer(&st, &key, t0)).await
}

async fn images_answer(st: &AppState, key: &str, t0: Instant) -> Response {
    if let (Some(id), Some(tmdb)) = (Family::Tmdb.parse_movie_key(key), super::tmdb::client(st)) {
        return super::tmdb::images(st, tmdb, key, TitleKind::Movie, id, false, t0).await;
    }
    let id = match rating_key_id(st, What::Images, key, t0) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let (imgs, from_cache, missing) = match load_images(st, What::Images, key, t0, id, false, Some(TitleKind::Movie)).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let mut outcome = format!("{}: картинок {}", movie_key(id), imgs.len());
    if !missing.is_empty() {
        outcome.push_str(&format!(", не получилось: {missing}"));
    }
    record(st, What::Images, key, t0, from_cache, Outcome::found(outcome));
    Json(images_container(MOVIE_PROVIDER, imgs)).into_response()
}
