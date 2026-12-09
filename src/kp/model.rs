//! Модели ответов API Кинопоиска (kinopoiskapiunofficial.tech).
//!
//! Всё, кроме ID, необязательно: и отсутствующее поле, и явный `null` дают `None` или пустой `Vec`.
//! Числа, что иногда приходят строкой, разбираются через `loose_*`.

use serde::{Deserialize, Deserializer};

fn loose_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => Some(s),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn loose_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

fn loose_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

fn loose_i32<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i32>, D::Error> {
    Ok(loose_i64(d)?.and_then(|n| i32::try_from(n).ok()))
}

/// `null` вместо списка — пустой список.
fn null_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

/// `null` вместо списка — пустой список; элемент, который не разобрать (`null`, число…), пропускается, остальные читаются
/// (как в списках фильмов): один плохой элемент не должен делать весь ответ непригодным. Но список, из которого не
/// уцелел ни один элемент, — ошибка: пустой «успех» лёг бы в кэш и затёр хорошие данные.
fn lenient_vec<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    let raw = Option::<Vec<serde_json::Value>>::deserialize(d)?.unwrap_or_default();
    let total = raw.len();
    let kept: Vec<T> = raw.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect();
    if total > 0 && kept.is_empty() {
        return Err(serde::de::Error::custom("в списке нет ни одного разбираемого элемента"));
    }
    Ok(kept)
}

/// Страна или жанр: в ответе заполнено ровно одно из полей.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Named {
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub genre: Option<String>,
}

/// Карточка фильма `/api/v2.2/films/{id}`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Film {
    pub kinopoisk_id: i64,
    #[serde(default)]
    pub imdb_id: Option<String>,
    #[serde(default)]
    pub name_ru: Option<String>,
    #[serde(default)]
    pub name_en: Option<String>,
    #[serde(default)]
    pub name_original: Option<String>,
    #[serde(default)]
    pub poster_url: Option<String>,
    #[serde(default)]
    pub poster_url_preview: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub logo_url: Option<String>,
    #[serde(default, deserialize_with = "loose_f64")]
    pub rating_kinopoisk: Option<f64>,
    #[serde(default, deserialize_with = "loose_i64")]
    pub rating_kinopoisk_vote_count: Option<i64>,
    #[serde(default, deserialize_with = "loose_f64")]
    pub rating_imdb: Option<f64>,
    #[serde(default, deserialize_with = "loose_i64")]
    pub rating_imdb_vote_count: Option<i64>,
    #[serde(default, deserialize_with = "loose_i32")]
    pub year: Option<i32>,
    #[serde(default, deserialize_with = "loose_i64")]
    pub film_length: Option<i64>,
    #[serde(default)]
    pub slogan: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub short_description: Option<String>,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub rating_mpaa: Option<String>,
    #[serde(default)]
    pub rating_age_limits: Option<String>,
    #[serde(default, deserialize_with = "null_vec")]
    pub countries: Vec<Named>,
    #[serde(default, deserialize_with = "null_vec")]
    pub genres: Vec<Named>,
    #[serde(default, deserialize_with = "loose_i32")]
    pub start_year: Option<i32>,
    #[serde(default, deserialize_with = "loose_i32")]
    pub end_year: Option<i32>,
    #[serde(default)]
    pub serial: Option<bool>,
    #[serde(default)]
    pub completed: Option<bool>,
}

/// Участник съёмочной группы `/api/v1/staff?filmId=`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaffEntry {
    #[serde(default)]
    pub staff_id: Option<i64>,
    #[serde(default)]
    pub name_ru: Option<String>,
    #[serde(default)]
    pub name_en: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub poster_url: Option<String>,
    #[serde(default)]
    pub profession_key: Option<String>,
}

/// Серия сезона из `/api/v2.2/films/{id}/seasons`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Episode {
    #[serde(default, deserialize_with = "loose_i32")]
    pub season_number: Option<i32>,
    #[serde(default, deserialize_with = "loose_i32")]
    pub episode_number: Option<i32>,
    #[serde(default)]
    pub name_ru: Option<String>,
    #[serde(default)]
    pub name_en: Option<String>,
    #[serde(default)]
    pub synopsis: Option<String>,
    #[serde(default)]
    pub release_date: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Season {
    #[serde(default, deserialize_with = "loose_i32")]
    pub number: Option<i32>,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub episodes: Vec<Episode>,
}

/// Ответ `/api/v2.2/films/{id}/seasons`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Seasons {
    #[serde(default, deserialize_with = "loose_i64")]
    pub total: Option<i64>,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub items: Vec<Season>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Distribution {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub sub_type: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub re_release: Option<bool>,
    #[serde(default)]
    pub country: Option<Named>,
}

/// Ответ `/api/v2.2/films/{id}/distributions`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Distributions {
    #[serde(default, deserialize_with = "null_vec")]
    pub items: Vec<Distribution>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageItem {
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub preview_url: Option<String>,
}

/// Ответ `/api/v2.2/films/{id}/images`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Images {
    #[serde(default, deserialize_with = "loose_i64")]
    pub total: Option<i64>,
    #[serde(default, deserialize_with = "loose_i64")]
    pub total_pages: Option<i64>,
    #[serde(default, deserialize_with = "null_vec")]
    pub items: Vec<ImageItem>,
}

/// Фильм из поиска по слову или из списка `/api/v2.2/films`. Год в поиске — строкой («2022», «null»), в списке — числом.
/// В поиске по слову `name_original` нет — там `None`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SearchFilm {
    #[serde(rename = "filmId", alias = "kinopoiskId")]
    pub id: i64,
    #[serde(rename = "nameRu", default)]
    pub name_ru: Option<String>,
    #[serde(rename = "nameEn", default)]
    pub name_en: Option<String>,
    #[serde(rename = "nameOriginal", default)]
    pub name_original: Option<String>,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default, deserialize_with = "loose_string")]
    pub year: Option<String>,
    #[serde(rename = "posterUrlPreview", default)]
    pub poster_url_preview: Option<String>,
    #[serde(default, deserialize_with = "null_vec")]
    pub countries: Vec<Named>,
    #[serde(default, deserialize_with = "null_vec")]
    pub genres: Vec<Named>,
}

impl SearchFilm {
    pub fn is_series(&self) -> bool {
        matches!(self.kind.as_deref(), Some("TV_SERIES" | "MINI_SERIES" | "TV_SHOW"))
    }

    /// Год или "" (API пишет "null", если года ещё нет).
    pub fn year_text(&self) -> String {
        match self.year.as_deref().and_then(|y| y.trim().parse::<i32>().ok()) {
            Some(y) if y > 1800 => y.to_string(),
            _ => String::new(),
        }
    }
}

/// Список фильмов: запись без ID (или не того вида) пропускается, остальные читаются.
fn lenient_films<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<SearchFilm>, D::Error> {
    let raw = Option::<Vec<serde_json::Value>>::deserialize(d)?.unwrap_or_default();
    Ok(raw.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

#[derive(Deserialize)]
struct ListWrapper {
    #[serde(default, deserialize_with = "lenient_films")]
    items: Vec<SearchFilm>,
}

#[derive(Deserialize)]
struct KeywordWrapper {
    #[serde(default, deserialize_with = "lenient_films")]
    films: Vec<SearchFilm>,
}

/// Ответ `/api/v2.2/films?…` → список.
pub fn parse_film_list(json: &str) -> Result<Vec<SearchFilm>, serde_json::Error> {
    Ok(serde_json::from_str::<ListWrapper>(json)?.items)
}

/// Ответ `/api/v2.1/films/search-by-keyword` (`{"films":[…]}`) → список.
pub fn parse_keyword_search(json: &str) -> Result<Vec<SearchFilm>, serde_json::Error> {
    Ok(serde_json::from_str::<KeywordWrapper>(json)?.films)
}

/// Сколько запросов у ключа: за сегодня и всего (лимит и потрачено) и вид учётной записи (FREE, EXTENDED…).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Quota {
    pub daily_used: i64,
    pub daily_limit: i64,
    pub total_used: i64,
    pub total_limit: i64,
    pub account: String,
}

#[derive(Deserialize, Default)]
struct QuotaPart {
    #[serde(default, deserialize_with = "loose_i64")]
    value: Option<i64>,
    #[serde(default, deserialize_with = "loose_i64")]
    used: Option<i64>,
}

/// `null` вместо строки — пустая строка.
fn null_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuotaResp {
    // у ключа без лимита части может не быть — тогда лимита нет
    #[serde(default)]
    daily_quota: Option<QuotaPart>,
    #[serde(default)]
    total_quota: Option<QuotaPart>,
    #[serde(default, deserialize_with = "null_string")]
    account_type: String,
}

/// Ответ `/api/v1/api_keys/{apiKey}` → `Quota`.
pub fn parse_quota(json: &str) -> Result<Quota, serde_json::Error> {
    let r: QuotaResp = serde_json::from_str(json)?;
    let (d, t) = (r.daily_quota.unwrap_or_default(), r.total_quota.unwrap_or_default());
    Ok(Quota {
        daily_used: d.used.unwrap_or(0),
        daily_limit: d.value.unwrap_or(0),
        total_used: t.used.unwrap_or(0),
        total_limit: t.value.unwrap_or(0),
        account: r.account_type,
    })
}
