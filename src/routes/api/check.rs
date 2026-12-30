//! «Проверка»: что провайдер отдал бы Plex для названия, kp-ID или пути к файлу. Сопоставление и сборка карточки — те
//! же, что у ответов Plex (`matching::find`, `movie_card`, `load`); отличие одно: проверка ничего не пишет в журнал
//! и ничего не меняет в настройках.

use std::sync::LazyLock;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::ApiJson;
use crate::app::AppState;
use crate::kp::client::KpError;
use crate::kp::model::SearchFilm;
use crate::map::tv::{kp_episode_numbers, kp_season_numbers};
use crate::matching::{episode_name_problem, find, kp_id_from_path, kp_id_from_title, Kind, MatchHint, NameProblem, Via, VIDEO_EXT};
use crate::plex::ids::MAX_KEY_NUMBER;
use crate::routes::common::{candidate_title, error, options, retry_on_dead_path_id, stale_path_via, via_text, CardError};
use crate::routes::{movie, tv};

/// Запрос длиннее не принимается.
const MAX_QUERY_CHARS: usize = 500;
/// В ответе — не больше стольких серий (сколько их предложено всего, говорит `offered`).
const MAX_EPISODES: usize = 60;
const TOO_LONG: &str = "Кинопоиск не отвечает слишком долго";
/// Запомненные ответы поиска и отметки «такого номера нет» старше этого проверка со страницы забывает.
const REFUSALS_MAX_AGE_SECS: i64 = 3600;
/// Что проверка говорит, когда даты выхода не спрашивались.
const EXACT_DATES_OFF: &str = "Точная дата выключена в настройках";

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum KindName {
    Movie,
    Show,
}

#[derive(Deserialize)]
pub struct CheckBody {
    query: String,
    kind: KindName,
    season: Option<u32>,
}

// ---- разбор запроса ----

static BRACES_AND_BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[^}]*\}|\[[^\]]*\]").unwrap());
static ID_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:kp|kinopoisk)[-_ ]?\d+\b|\bimdb(?:id)?[-_ ]?tt\d+\b").unwrap());
static SEASON_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:^|[\s._-]+)S\d{1,4}(?:[\s._-]*E\d{1,4})?(?:[\s._-].*)?$").unwrap());
static PAREN_YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(\s*(\d{4})\s*\)").unwrap());
static DOTTED_YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s(\d{4})$").unwrap());
static KP_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)kinopoisk\.ru/(?:film|series)/(\d{1,9})").unwrap());
static SEASON_FOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:season|сезон|series|s)[\s._-]*(\d{1,4})$").unwrap());
static SPECIALS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:specials?|спецвыпуски?|специальные(?:\s+(?:выпуски|эпизоды|материалы))?)$").unwrap());
static EPISODE_MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bS(\d{1,4})[\s._-]*E\d{1,4}\b").unwrap());
static DRIVE_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]:$").unwrap());
static BARE_EPISODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:e|ep|episode|серия|эпизод)?[\s._-]*\d{1,4}$").unwrap());

/// Что понято из запроса: подсказка для сопоставления, был ли это путь и сезон из пути.
struct Parsed {
    hint: MatchHint,
    is_path: bool,
    season: Option<u32>,
}

/// Подсказка из того, что вписал человек: название («Название (1999)»), kp-ID, голое число, ссылка Кинопоиска или путь
/// к файлу (с `/` или `\`, либо с расширением видео). Пустое и длиннее 500 знаков — ошибка словами, Кинопоиск не
/// спрашивается. Ссылка и метка, которые понимает сопоставление, уходят в `title` как есть.
pub fn hint_from_query(query: &str, kind: Kind) -> Result<MatchHint, String> {
    parse_query(query, kind).map(|p| p.hint)
}

fn parse_query(query: &str, kind: Kind) -> Result<Parsed, String> {
    // управляющие знаки — пробелами (до обрезки): запрос из одних них пуст
    let cleaned: String = query.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let q = cleaned.trim();
    if q.is_empty() {
        return Err("Впишите название, kp-ID или путь к файлу".to_string());
    }
    if q.chars().count() > MAX_QUERY_CHARS {
        return Err("Запрос длиннее 500 знаков: впишите название, kp-ID или путь покороче".to_string());
    }
    let plain = |title: String| Parsed { hint: MatchHint { title: Some(title), ..Default::default() }, is_path: false, season: None };
    // метка, голое число, ссылка
    if kp_id_from_title(q).is_some() {
        return Ok(plain(q.to_string()));
    }
    if q.len() <= 9 && q.bytes().all(|b| b.is_ascii_digit()) && q.bytes().any(|b| b != b'0') {
        return Ok(plain(format!("kp-{}", q.trim_start_matches('0'))));
    }
    if let Some(id) = KP_LINK.captures(q).and_then(|c| c[1].parse::<i64>().ok()).filter(|id| *id != 0) {
        return Ok(plain(format!("kp-{id}")));
    }
    let series = kind == Kind::Series;
    if !is_path(q) {
        let (title, year) = clean_name(q, series);
        // метка внутри текста («Название kp-123»): сопоставление ищет её там же, где в пути
        let tagged = ID_TAG.is_match(q);
        if title.is_empty() && !tagged {
            return Err("Не удалось понять название: впишите его словами, kp-ID или путь к файлу".to_string());
        }
        return Ok(Parsed {
            hint: MatchHint { title: (!title.is_empty()).then_some(title), year, filename: tagged.then(|| q.to_string()), ..Default::default() },
            is_path: false,
            season: season_from_mark(q, series),
        });
    }
    let path = q.replace('\\', "/");
    // буква диска и пустые отрезки названием не бывают
    let parts: Vec<&str> = path.split('/').map(str::trim).filter(|p| !p.is_empty() && !DRIVE_ONLY.is_match(p)).collect();
    let Some(file) = parts.last().copied() else {
        return Err("В пути нет ни одного имени: впишите название, kp-ID или путь к файлу".to_string());
    };
    let folders = &parts[..parts.len() - 1];
    let (title, year) = title_of_path(file, folders, series);
    if title.is_empty() && !ID_TAG.is_match(&path) {
        return Err("Не удалось понять название по пути: добавьте его в имя папки или впишите kp-ID".to_string());
    }
    Ok(Parsed {
        hint: MatchHint { title: (!title.is_empty()).then_some(title), year, filename: Some(path.clone()), ..Default::default() },
        is_path: true,
        season: season_in(&parts, series),
    })
}

/// Путь ли это: обратная черта, расширение видео, начало с `/`, две черты и больше, либо отрезок — папка сезона или
/// с меткой kp/IMDb. Одна черта в названии («AC/DC», «Fahrenheit 9/11 (2004)») путём не делает. Отрезки проверяются,
/// только если в запросе есть `/`: название без черт целиком — не папка сезона («Спецназ (2002)»).
fn is_path(q: &str) -> bool {
    q.contains('\\')
        || VIDEO_EXT.is_match(q)
        || q.starts_with('/')
        || q.matches('/').count() >= 2
        || (q.contains('/') && q.split('/').any(|seg| is_season_folder(seg) || ID_TAG.is_match(seg)))
}

/// У имени есть год или метка kp/IMDb — по нему можно искать.
fn has_year_or_tag(name: &str, series: bool) -> bool {
    clean_name(name, series).1.is_some() || ID_TAG.is_match(name)
}

/// Название и год из пути. Фильм — имя файла, а если в нём года нет, а у папки над ним есть год или метка, — папка.
/// Сериал — ближайшая над файлом папка, что не сезон, если у неё есть год или метка либо файл ничего не даёт
/// (одни `SxxEyy` и номер серии); иначе — имя файла без хвоста серии.
fn title_of_path(file: &str, folders: &[&str], series: bool) -> (String, Option<i32>) {
    let from_file = clean_name(file, series);
    let usable = !from_file.0.is_empty() && !BARE_EPISODE.is_match(&from_file.0);
    if !series {
        return match folders.last() {
            Some(folder) if from_file.1.is_none() && has_year_or_tag(folder, series) => clean_name(folder, series),
            _ => from_file,
        };
    }
    match folders.iter().rev().find(|f| !is_season_folder(f)) {
        Some(folder) if !usable || has_year_or_tag(folder, series) => clean_name(folder, series),
        _ => from_file,
    }
}

fn is_season_folder(name: &str) -> bool {
    SEASON_FOLDER.is_match(name.trim()) || SPECIALS.is_match(name.trim())
}

/// Номер сезона из метки `SxxEyy` в названии без пути.
fn season_from_mark(q: &str, series: bool) -> Option<u32> {
    if !series {
        return None;
    }
    EPISODE_MARK.captures(q.trim()).and_then(|c| c[1].parse().ok()).filter(|n| *n <= MAX_KEY_NUMBER)
}

/// Номер сезона из частей пути (с конца): «Season 2», «Сезон 2», «S02E05», «Specials» (0).
fn season_in(parts: &[&str], series: bool) -> Option<u32> {
    if !series {
        return None;
    }
    let ok = |n: u32| (n <= MAX_KEY_NUMBER).then_some(n);
    parts.iter().rev().find_map(|p| {
        let p = p.trim();
        if let Some(c) = SEASON_FOLDER.captures(p) {
            return c[1].parse().ok().and_then(ok);
        }
        if SPECIALS.is_match(p) {
            return Some(0);
        }
        EPISODE_MARK.captures(p).and_then(|c| c[1].parse().ok()).and_then(ok)
    })
}

/// Название и год из имени папки или файла: метки (`kp-123`, `{imdb-tt…}`, `[…]`), расширение и хвост вида `S01E02`
/// убираются; у имени без пробелов точки и подчёркивания становятся пробелами; «Название (1999)» — название и год.
fn clean_name(raw: &str, series: bool) -> (String, Option<i32>) {
    let mut s = VIDEO_EXT.replace(raw.trim(), "").into_owned();
    s = BRACES_AND_BRACKETS.replace_all(&s, " ").into_owned();
    s = ID_TAG.replace_all(&s, " ").into_owned();
    if series {
        s = SEASON_TAIL.replace(&s, "").into_owned();
    }
    let dotted = !s.trim().contains(' ');
    if dotted {
        s = s.replace(['.', '_'], " ");
    }
    let plausible = |y: i32| (1880..=2100).contains(&y);
    let mut year = None;
    if let Some(c) = PAREN_YEAR.captures_iter(&s).last() {
        let (whole, y) = (c.get(0).unwrap(), c[1].parse::<i32>().unwrap_or(0));
        if plausible(y) {
            year = Some(y);
            s.truncate(whole.start());
        }
    } else if dotted {
        let trimmed = s.trim_end().to_string();
        if let Some(c) = DOTTED_YEAR.captures(&trimmed) {
            let y = c[1].parse::<i32>().unwrap_or(0);
            if plausible(y) {
                year = Some(y);
                s = trimmed[..c.get(0).unwrap().start()].to_string();
            }
        }
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    let title = words.join(" ").trim_matches(|c: char| matches!(c, '-' | '–' | '—' | '.' | '_' | ',') || c.is_whitespace()).to_string();
    (title, year)
}

// ---- ответ ----

fn via_key(v: Via) -> &'static str {
    match v {
        Via::OwnGuid => "guid",
        Via::PathId => "path",
        Via::Imdb => "imdb",
        Via::TitleId => "id",
        Via::Title => "title",
    }
}

/// Что понято: название, год, kp-ID (из текста или пути), путь. Чего нет — не пишется.
fn understood(p: &Parsed) -> Value {
    let mut u = Map::new();
    let id = p.hint.title.as_deref().and_then(kp_id_from_title).or_else(|| p.hint.filename.as_deref().and_then(kp_id_from_path));
    // название, в которое вписан только номер, — не название
    if let Some(t) = p.hint.title.as_deref().filter(|t| kp_id_from_title(t).is_none()) {
        u.insert("title".into(), json!(t));
    }
    if let Some(y) = p.hint.year {
        u.insert("year".into(), json!(y));
    }
    if let Some(id) = id {
        u.insert("kpId".into(), json!(id));
    }
    if let (true, Some(path)) = (p.is_path, &p.hint.filename) {
        u.insert("path".into(), json!(path));
    }
    Value::Object(u)
}

fn kp_failure(e: &KpError) -> Response {
    let code = if matches!(e, KpError::NotFound) { StatusCode::NOT_FOUND } else { StatusCode::SERVICE_UNAVAILABLE };
    error(code, &e.to_string())
}

fn card_failure(e: &CardError) -> Response {
    error(e.status(), &e.text())
}

fn candidate(c: &SearchFilm) -> Value {
    json!({
        "kpId": c.id,
        "title": candidate_title(c, format!("kp-{}", c.id)),
        "year": c.year_text().parse::<i32>().ok(),
        "kind": if c.is_series() { "show" } else { "movie" },
    })
}

pub async fn check(State(st): State<AppState>, ApiJson(body): ApiJson<CheckBody>) -> Response {
    let kind = match body.kind {
        KindName::Movie => Kind::Movie,
        KindName::Show => Kind::Series,
    };
    let parsed = match parse_query(&body.query, kind) {
        Ok(p) => p,
        Err(text) => return error(StatusCode::BAD_REQUEST, &text),
    };
    if body.season.is_some_and(|s| s > MAX_KEY_NUMBER) {
        return error(StatusCode::BAD_REQUEST, "Номер сезона — от 0 до 9999");
    }
    // «Проверить сейчас» и «Найти вручную» нужны, чтобы увидеть то, что на Кинопоиске сейчас: запомненные ответы поиска и
    // отметки «такого номера нет» старше часа перед работой забываются (запросы Plex этого не делают)
    let kp = st.kp.clone();
    let _ = tokio::task::spawn_blocking(move || kp.forget_refusals_older_than(REFUSALS_MAX_AGE_SECS)).await;
    match tokio::time::timeout(st.deadline, run(&st, kind, &parsed, body.season)).await {
        Ok(r) => r,
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, TOO_LONG),
    }
}

async fn run(st: &AppState, kind: Kind, parsed: &Parsed, season: Option<u32>) -> Response {
    if !st.kp.has_key() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Нет ключа Кинопоиска: задайте его в настройках");
    }
    let understood = understood(parsed);
    // как при сканировании библиотеки: без `manual`, варианты не нужны
    let found = match find(&st.kp, &parsed.hint, kind).await {
        Ok(f) => f,
        Err(KpError::NotFound) => Default::default(),
        Err(e) => return kp_failure(&e),
    };
    let Some((mut id, via)) = found.best else {
        return not_found(st, kind, parsed, understood).await;
    };
    // номер из пути устарел (на Кинопоиске его нет): как у Plex — поиск по названию и году из той же подсказки
    let replaced: Option<(i64, i64)>;
    let mut answer = json!({
        "understood": understood,
        "via": via_key(via),
        "viaText": via_text(via),
        "kpId": id,
        "candidates": [],
    });
    let film_for_page: Option<crate::kp::model::Film>;
    let (metadata, mut notes) = match kind {
        Kind::Movie => {
            // проверка показывает фото Кинопоиска: TMDB она не спрашивает
            let first = movie::movie_card(st, id, false).await;
            let (now_id, card, swapped) = match retry_on_dead_path_id(st, &parsed.hint, kind, id, via, first, |n| movie::movie_card(st, n, false)).await {
                Ok(x) => x,
                Err(e) => return kp_failure(&e),
            };
            (id, replaced) = (now_id, swapped);
            match card {
                Ok(card) => {
                    // карточка только что загружена, фильм берётся из кэша
                    film_for_page = st.kp.film(id).await.ok().map(|f| f.value);
                    (card.metadata, card.notes)
                }
                Err(e) => return card_failure(&e),
            }
        }
        Kind::Series => {
            let first = tv::load(st, id, true).await;
            let (_, loaded, swapped) = match retry_on_dead_path_id(st, &parsed.hint, kind, id, via, first, |n| tv::load(st, n, true)).await {
                Ok(x) => x,
                Err(e) => return kp_failure(&e),
            };
            replaced = swapped;
            match loaded {
                Ok(loaded) => {
                    let mut opt = options(st);
                    opt.year_hint = st.kp.hint_year(loaded.film.value.kinopoisk_id);
                    let seasons = Some(&loaded.seasons);
                    let chosen = season.or(parsed.season).unwrap_or(1);
                    let on_kp = kp_season_numbers(seasons);
                    let list: Vec<Value> = crate::map::tv::show_seasons(&loaded.film.value, seasons, &opt)
                        .into_iter()
                        .map(|m| {
                            let n = m.index.and_then(|i| u32::try_from(i).ok()).unwrap_or(0);
                            json!({ "index": n, "title": m.title, "onKinopoisk": on_kp.contains(&n) })
                        })
                        .collect();
                    let all = crate::map::tv::season_episodes(&loaded.film.value, seasons, chosen, &opt);
                    let has = kp_episode_numbers(seasons, chosen);
                    let offered = all.len();
                    let episodes: Vec<Value> = all
                        .into_iter()
                        .take(MAX_EPISODES)
                        .map(|m| {
                            let n = m.index.and_then(|i| u32::try_from(i).ok()).unwrap_or(0);
                            json!({ "index": n, "title": m.title, "date": m.originally_available_at, "synthetic": !has.contains(&n) })
                        })
                        .collect();
                    let extra = answer.as_object_mut().unwrap();
                    extra.insert("seasons".into(), json!(list));
                    extra.insert("season".into(), json!(chosen));
                    extra.insert("episodes".into(), json!(episodes));
                    extra.insert("kpEpisodes".into(), json!(has.len()));
                    extra.insert("offered".into(), json!(offered));
                    film_for_page = Some(loaded.film.value.clone());
                    (loaded.show(&opt, false), loaded.notes())
                }
                Err(e) => return card_failure(&e),
            }
        }
    };
    // даты выключены в настройках и в карточке даты нет: проверка говорит почему
    if !st.settings.effective(&st.cfg).exact_dates && metadata.originally_available_at.is_none() {
        notes.push(EXACT_DATES_OFF.to_string());
    }
    // запрос — путь к файлу серии, и Plex прочитает его имя неверно: подсказка (сопоставление и карточка — как обычно)
    if let (Kind::Series, true, Some(path)) = (kind, parsed.is_path, parsed.hint.filename.as_deref()) {
        if let Some(problem) = episode_name_problem(path) {
            notes.push(file_name_note(problem));
        }
    }
    let obj = answer.as_object_mut().unwrap();
    if let Some((old, new)) = replaced {
        obj.insert("via".into(), json!(via_key(Via::Title)));
        obj.insert("viaText".into(), json!(stale_path_via(old, new)));
        obj.insert("kpId".into(), json!(new));
    }
    obj.insert("metadata".into(), json!(metadata));
    let score = |v: Option<f64>| v.filter(|s| *s > 0.0);
    obj.insert(
        "ratings".into(),
        json!({
            "kinopoisk": film_for_page.as_ref().and_then(|f| score(f.rating_kinopoisk)),
            "imdb": film_for_page.as_ref().and_then(|f| score(f.rating_imdb)),
        }),
    );
    obj.insert("plot".into(), json!(film_for_page.as_ref().and_then(crate::map::plot_text)));
    obj.insert("notes".into(), json!(notes));
    Json(answer).into_response()
}

/// Подсказка проверки об имени файла серии.
fn file_name_note(problem: NameProblem) -> String {
    let how = match problem {
        NameProblem::Misread => "прочитает неверно",
        NameProblem::Unreadable => "не разберёт вовсе",
    };
    format!("Имя файла Plex, скорее всего, {how}: нет номера сезона и серии в виде S01E01. Назовите файл «Название - S01E01» и положите в папку «Season 01»")
}

/// Лучшего нет: варианты (тот же поиск, в кэше — новых запросов нет) и объяснение простыми словами.
async fn not_found(st: &AppState, kind: Kind, parsed: &Parsed, understood: Value) -> Response {
    let manual = MatchHint { manual: true, ..parsed.hint.clone() };
    // поиск уже в кэше; сбой Кинопоиска — отказ, как и у первого поиска, а не «ничего не нашлось»
    let candidates = match find(&st.kp, &manual, kind).await {
        Ok(f) => f.candidates,
        Err(KpError::NotFound) => Vec::new(),
        Err(e) => return kp_failure(&e),
    };
    // Кинопоиск ничего не знает, а TMDB знает: Plex получит карточку из TMDB — так и говорим
    if candidates.is_empty() {
        if let Some((item, _)) = crate::routes::tmdb::auto_match(st, &parsed.hint, kind).await {
            let year = item.year.map(|y| format!(" ({y})")).unwrap_or_default();
            return Json(json!({
                "understood": understood,
                "viaText": format!("На Кинопоиске записи нет. Plex получит карточку из TMDB: «{}»{year}. Когда запись появится на Кинопоиске, исправьте совпадение вручную.", item.title),
                "tmdb": { "key": item.rating_key, "title": item.title, "year": item.year },
                "candidates": [],
                "notes": [],
            }))
            .into_response();
        }
    }
    let text = if candidates.is_empty() {
        "Кинопоиск ничего не нашёл. Проверьте написание, добавьте год или впишите kp-ID (например, kp-123456) в имя папки."
    } else {
        "По названию подходит несколько записей, и выбрать одну без риска ошибиться нельзя. Выберите нужную ниже и впишите её kp-ID в имя папки."
    };
    Json(json!({
        "understood": understood,
        "viaText": text,
        "candidates": candidates.iter().map(candidate).collect::<Vec<_>>(),
        "notes": [],
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hint(q: &str, kind: Kind) -> MatchHint {
        hint_from_query(q, kind).unwrap_or_else(|e| panic!("{q:?}: {e}"))
    }

    fn pair(h: &MatchHint) -> (Option<&str>, Option<i32>) {
        (h.title.as_deref(), h.year)
    }

    #[test]
    fn empty_and_too_long_are_errors() {
        for q in ["", "   ", "\t\n"] {
            assert!(hint_from_query(q, Kind::Movie).is_err(), "{q:?}");
        }
        assert!(hint_from_query(&"а".repeat(501), Kind::Movie).is_err());
        assert!(hint_from_query(&format!("  {}  ", "а".repeat(500)), Kind::Movie).is_ok(), "500 знаков и пробелы по краям годятся");
        // знаки считаются, а не байты
        assert!(hint_from_query(&"я".repeat(500), Kind::Series).is_ok());
        // одни метки и расширение — не название
        assert!(hint_from_query("{imdb-tt0133093}", Kind::Movie).is_err() || hint_from_query("{imdb-tt0133093}", Kind::Movie).unwrap().title.is_none());
    }

    #[test]
    fn plain_titles_and_years() {
        let h = hint("  Брат (1997)  ", Kind::Movie);
        assert_eq!((pair(&h), h.filename.as_deref()), ((Some("Брат"), Some(1997)), None));
        assert_eq!(pair(&hint("Мастер и Маргарита", Kind::Series)), (Some("Мастер и Маргарита"), None));
        assert_eq!(pair(&hint("Mr. Bean (1990)", Kind::Series)), (Some("Mr. Bean"), Some(1990)), "есть пробелы — точки остаются");
        assert_eq!(pair(&hint("Место встречи. Первая серия (1979)", Kind::Series)), (Some("Место встречи. Первая серия"), Some(1979)));
        // год далеко в будущем всё же читается как год
        assert_eq!(pair(&hint("Silent Shore (2099)", Kind::Movie)).0, Some("Silent Shore"));
        assert_eq!(pair(&hint("Фильм (1066)", Kind::Movie)), (Some("Фильм (1066)"), None));
    }

    #[test]
    fn ids_links_and_bare_numbers_go_into_title() {
        for q in ["kp-123", "KP_123", "kinopoisk 123", "https://www.kinopoisk.ru/film/123/", "https://kinopoisk.ru/series/123"] {
            let h = hint(q, Kind::Movie);
            assert_eq!(h.title.as_deref(), Some(q), "как есть: {q}");
            assert_eq!(h.filename, None);
            assert!(kp_id_from_title(h.title.as_deref().unwrap()).is_some());
        }
        assert_eq!(hint(" 41519 ", Kind::Movie).title.as_deref(), Some("kp-41519"));
        assert_eq!(hint("0000123", Kind::Movie).title.as_deref(), Some("kp-123"));
        assert_eq!(hint("https://www.kinopoisk.ru/series/404900/?utm_source=x", Kind::Series).title.as_deref(), Some("kp-404900"));
        // слишком большое число — уже не номер, а текст
        assert_eq!(hint("1234567890", Kind::Movie).title.as_deref(), Some("1234567890"));
    }

    #[test]
    fn relative_path_takes_top_folder() {
        let q = "Место встречи. Первая серия (1979) kp-77202/Season 1/Место встречи. Первая серия (1979) - S01E01.mkv";
        let h = hint(q, Kind::Series);
        assert_eq!(pair(&h), (Some("Место встречи. Первая серия"), Some(1979)));
        assert_eq!(h.filename.as_deref(), Some(q));
        assert_eq!(kp_id_from_path(h.filename.as_deref().unwrap()), Some(77202), "метку читает сопоставление");
        // обратные черты — те же разделители
        let h = hint(r"Брат (1997) kp-41519\Брат.mkv", Kind::Movie);
        assert_eq!(h.filename.as_deref(), Some("Брат (1997) kp-41519/Брат.mkv"));
        assert_eq!(pair(&h), (Some("Брат"), Some(1997)));
        // папки нет — имя файла
        let h = hint("Breaking.Bad.S03E05.mkv", Kind::Series);
        assert_eq!(pair(&h), (Some("Breaking Bad"), None));
        assert_eq!(h.filename.as_deref(), Some("Breaking.Bad.S03E05.mkv"));
        let h = hint("Брат (1997).mkv", Kind::Movie);
        assert_eq!(pair(&h), (Some("Брат"), Some(1997)));
    }

    #[test]
    fn absolute_path_skips_roots_and_season_folders() {
        let h = hint("/media/tv/Show Name (2020)/Season 2/Show.Name.S02E01.mkv", Kind::Series);
        assert_eq!(pair(&h), (Some("Show Name"), Some(2020)));
        let h = hint(r"D:\Фильмы\Брат (1997) kp-41519\Брат.mkv", Kind::Movie);
        assert_eq!(pair(&h), (Some("Брат"), Some(1997)));
        assert_eq!(h.filename.as_deref(), Some("D:/Фильмы/Брат (1997) kp-41519/Брат.mkv"));
        let h = hint("/media/tv/Show Name (2020)/Specials/x.mkv", Kind::Series);
        assert_eq!(pair(&h).0, Some("Show Name"));
    }

    #[test]
    fn tags_and_tails_are_removed() {
        let h = hint("The.Matrix.1999.{imdb-tt0133093}.mkv", Kind::Movie);
        assert_eq!(pair(&h), (Some("The Matrix"), Some(1999)));
        let h = hint("Film [1080p] {edition-Director's Cut} (2010)/x.mkv", Kind::Movie);
        assert_eq!(pair(&h), (Some("Film"), Some(2010)));
        let h = hint("Mesto_vstrechi_S01.mkv", Kind::Series);
        assert_eq!(pair(&h), (Some("Mesto vstrechi"), None));
        // метка есть, а названия нет: сопоставление найдёт по метке
        let h = hint("kp-77202/Season 1/x.mkv", Kind::Series);
        assert_eq!((h.title, h.filename.as_deref()), (None, Some("kp-77202/Season 1/x.mkv")));
        // метка внутри текста — читается как в пути
        let h = hint("Место встречи kp-77202", Kind::Series);
        assert_eq!(h.title.as_deref(), Some("Место встречи"));
        assert_eq!(h.filename.as_deref(), Some("Место встречи kp-77202"));
        // хвост серии у фильма не срезается
        assert_eq!(pair(&hint("S1mone (2002)", Kind::Movie)), (Some("S1mone"), Some(2002)));
    }

    #[test]
    fn title_comes_from_the_right_name() {
        let film = |q: &str| {
            let h = hint(q, Kind::Movie);
            (h.title, h.year)
        };
        let t = |s: &str, y: Option<i32>| (Some(s.to_string()), y);
        assert_eq!(film(r"D:\Брат (1997).mkv"), t("Брат", Some(1997)));
        assert_eq!(film(r"D:\Фильмы\Брат (1997).mkv"), t("Брат", Some(1997)));
        assert_eq!(film("/media/movies/Брат (1997).mkv"), t("Брат", Some(1997)));
        assert_eq!(film("Фильмы/Брат (1997).mkv"), t("Брат", Some(1997)));
        assert_eq!(film("Брат 2 (2000) kp-41520/Брат 2 (2000) kp-41520.mkv"), t("Брат 2", Some(2000)));
        // у файла года нет, а у папки есть — папка
        assert_eq!(film("Брат (1997)/film.mkv"), t("Брат", Some(1997)));
        let show = |q: &str| {
            let p = parse_query(q, Kind::Series).unwrap();
            (p.hint.title, p.hint.year, p.season)
        };
        let s = |x: &str, y: Option<i32>, n: Option<u32>| (Some(x.to_string()), y, n);
        assert_eq!(show(r"D:\Сериалы\Breaking.Bad.S01E01.mkv"), s("Breaking Bad", None, Some(1)));
        assert_eq!(show("/media/tv/Breaking.Bad.S01E01.mkv"), s("Breaking Bad", None, Some(1)));
        assert_eq!(show("Сериалы/Место встречи/Season 1/e01.mkv"), s("Место встречи", None, Some(1)));
        assert_eq!(show(r"D:\Сериалы\Место встречи (1979) kp-77202\Season 1\file.mkv"), s("Место встречи", Some(1979), Some(1)));
        assert_eq!(
            show("Место встречи изменить нельзя (1979) kp-77202/Mesto.vstrechi.01.seriya.avi"),
            s("Место встречи изменить нельзя", Some(1979), None)
        );
    }

    #[test]
    fn what_counts_as_a_path() {
        for q in ["AC/DC: Let There Be Rock", "Fahrenheit 9/11 (2004)"] {
            let p = parse_query(q, Kind::Movie).unwrap();
            assert!(!p.is_path, "{q}");
            assert_eq!(p.hint.filename, None);
        }
        let p = parse_query("Fahrenheit 9/11 (2004)", Kind::Movie).unwrap();
        assert_eq!((p.hint.title.as_deref(), p.hint.year), (Some("Fahrenheit 9/11"), Some(2004)));
        let p = parse_query("AC/DC: Let There Be Rock", Kind::Movie).unwrap();
        assert_eq!(p.hint.title.as_deref(), Some("AC/DC: Let There Be Rock"));
        for q in ["Место встречи (1979) kp-77202/Season 1", "a/b/c", "/media/x", r"a\b", "x.mkv", "Show/Specials", "Брат kp-41519/x"] {
            assert!(parse_query(q, Kind::Series).unwrap().is_path, "{q}");
        }
    }

    #[test]
    fn control_characters_are_spaces() {
        assert!(hint_from_query("\u{0}\u{7}\t\n\u{1b}", Kind::Movie).is_err());
        assert_eq!(hint("Бра\u{0}т\n(1997)", Kind::Movie).title.as_deref(), Some("Бра т"));
        assert_eq!(hint("\u{7}Брат", Kind::Movie).title.as_deref(), Some("Брат"));
    }

    #[test]
    fn season_is_read_from_path() {
        let s = |q: &str| parse_query(q, Kind::Series).unwrap().season;
        assert_eq!(s("Show (2020)/Season 2/x.mkv"), Some(2));
        assert_eq!(s("Show (2020)/Сезон 04/x.mkv"), Some(4));
        assert_eq!(s("Show (2020)/Show.S03E05.mkv"), Some(3));
        assert_eq!(s("Show (2020)/Specials/x.mkv"), Some(0));
        assert_eq!(s("Show (2020)/Season 10000/x.mkv"), None);
        assert_eq!(s("Show (2020)"), None);
        assert_eq!(s("Show S02E05"), Some(2));
        assert_eq!(parse_query("Show (2020)/Season 2/x.mkv", Kind::Movie).unwrap().season, None);
    }

    #[test]
    fn titles_starting_with_special_are_not_season_zero() {
        for (q, title, year) in [
            ("Спецназ (2002)", "Спецназ", 2002),
            ("Спецотряд «Кобра 11» (2008)", "Спецотряд «Кобра 11»", 2008),
            ("Special Ops: Mission (2003)", "Special Ops: Mission", 2003),
            ("Specials (1999)", "Specials", 1999),
        ] {
            let p = parse_query(q, Kind::Series).unwrap();
            assert!(!p.is_path, "{q}");
            assert_eq!((p.season, p.hint.title.as_deref(), p.hint.year), (None, Some(title), Some(year)), "{q}");
        }
        // название без слэшей: сезон — только из метки SxxEyy
        assert_eq!(parse_query("Show S02E05", Kind::Series).unwrap().season, Some(2));
        let s = |q: &str| parse_query(q, Kind::Series).unwrap().season;
        assert_eq!(s("Show/Specials/x.mkv"), Some(0));
        assert_eq!(s("Show (2020)/Спецвыпуски/e1.mkv"), Some(0));
        assert_eq!(s("Show (2020)/Специальные выпуски/e1.mkv"), Some(0));
        assert_eq!(s("Show (2020)/Спецназ/e1.mkv"), None, "папка с названием на «Спец…» — не сезон 0");
    }

    #[test]
    fn understood_echoes_only_what_was_read() {
        let p = parse_query("Брат (1997) kp-41519/Брат.mkv", Kind::Movie).unwrap();
        assert_eq!(understood(&p), json!({ "title": "Брат", "year": 1997, "kpId": 41519, "path": "Брат (1997) kp-41519/Брат.mkv" }));
        let p = parse_query("kp-123", Kind::Movie).unwrap();
        assert_eq!(understood(&p), json!({ "kpId": 123 }));
        let p = parse_query("Брат", Kind::Movie).unwrap();
        assert_eq!(understood(&p), json!({ "title": "Брат" }));
    }
}
