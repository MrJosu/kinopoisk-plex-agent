//! Ответы TMDB о фильме, сериале, сезоне и картинках — для карточки названия, которого на Кинопоиске ещё нет.
//! Всё необязательно: и отсутствующее поле, и `null` дают `None` или пустой список.

use serde::{Deserialize, Deserializer};

/// `null` вместо значения — значение по умолчанию.
fn nd<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Named {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Country {
    #[serde(default)]
    pub iso_3166_1: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

/// Актёр фильма (`credits.cast`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Cast {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub character: Option<String>,
    #[serde(default)]
    pub profile_path: Option<String>,
    #[serde(default)]
    pub order: Option<i64>,
}

/// Съёмочная группа фильма (`credits.crew`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Crew {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub job: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Credits {
    #[serde(default, deserialize_with = "nd")]
    pub cast: Vec<Cast>,
    #[serde(default, deserialize_with = "nd")]
    pub crew: Vec<Crew>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Role {
    #[serde(default)]
    pub character: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Job {
    #[serde(default)]
    pub job: Option<String>,
}

/// Актёр сериала (`aggregate_credits.cast`): роли по всем сезонам.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AggCast {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub profile_path: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub roles: Vec<Role>,
    #[serde(default)]
    pub order: Option<i64>,
}

/// Съёмочная группа сериала (`aggregate_credits.crew`): должности по всем сезонам.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AggCrew {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub profile_path: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub jobs: Vec<Job>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AggCredits {
    #[serde(default, deserialize_with = "nd")]
    pub cast: Vec<AggCast>,
    #[serde(default, deserialize_with = "nd")]
    pub crew: Vec<AggCrew>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ReleaseDate {
    #[serde(default)]
    pub certification: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CountryReleases {
    #[serde(default)]
    pub iso_3166_1: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub release_dates: Vec<ReleaseDate>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ReleaseDates {
    #[serde(default, deserialize_with = "nd")]
    pub results: Vec<CountryReleases>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ContentRating {
    #[serde(default)]
    pub iso_3166_1: Option<String>,
    #[serde(default)]
    pub rating: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ContentRatings {
    #[serde(default, deserialize_with = "nd")]
    pub results: Vec<ContentRating>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ExternalIds {
    #[serde(default)]
    pub imdb_id: Option<String>,
}

/// Фильм: `/movie/{id}?append_to_response=credits,release_dates,external_ids`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbMovie {
    pub id: i64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub original_title: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default)]
    pub tagline: Option<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub runtime: Option<i64>,
    #[serde(default)]
    pub vote_average: Option<f64>,
    #[serde(default)]
    pub vote_count: Option<i64>,
    #[serde(default, deserialize_with = "nd")]
    pub genres: Vec<Named>,
    #[serde(default, deserialize_with = "nd")]
    pub production_countries: Vec<Country>,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub backdrop_path: Option<String>,
    #[serde(default)]
    pub imdb_id: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub credits: Credits,
    #[serde(default, deserialize_with = "nd")]
    pub release_dates: ReleaseDates,
    #[serde(default, deserialize_with = "nd")]
    pub external_ids: ExternalIds,
}

/// Сезон в описании сериала.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SeasonBrief {
    #[serde(default)]
    pub season_number: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub air_date: Option<String>,
    #[serde(default)]
    pub episode_count: Option<i64>,
}

/// Сериал: `/tv/{id}?append_to_response=aggregate_credits,content_ratings,external_ids`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbShow {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub original_name: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default)]
    pub tagline: Option<String>,
    #[serde(default)]
    pub first_air_date: Option<String>,
    #[serde(default)]
    pub last_air_date: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub episode_run_time: Vec<i64>,
    #[serde(default)]
    pub vote_average: Option<f64>,
    #[serde(default)]
    pub vote_count: Option<i64>,
    #[serde(default, deserialize_with = "nd")]
    pub genres: Vec<Named>,
    #[serde(default, deserialize_with = "nd")]
    pub production_countries: Vec<Country>,
    #[serde(default, deserialize_with = "nd")]
    pub origin_country: Vec<String>,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub backdrop_path: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub seasons: Vec<SeasonBrief>,
    #[serde(default, deserialize_with = "nd")]
    pub aggregate_credits: AggCredits,
    #[serde(default, deserialize_with = "nd")]
    pub content_ratings: ContentRatings,
    #[serde(default, deserialize_with = "nd")]
    pub external_ids: ExternalIds,
}

/// Серия сезона.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbEpisode {
    #[serde(default)]
    pub episode_number: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
    #[serde(default)]
    pub air_date: Option<String>,
    #[serde(default)]
    pub still_path: Option<String>,
}

/// Сезон: `/tv/{id}/season/{n}`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbSeason {
    #[serde(default)]
    pub season_number: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub episodes: Vec<TmdbEpisode>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ImageFile {
    #[serde(default)]
    pub file_path: Option<String>,
}

/// Картинки: `/{movie|tv}/{id}/images`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TmdbImages {
    #[serde(default, deserialize_with = "nd")]
    pub posters: Vec<ImageFile>,
    #[serde(default, deserialize_with = "nd")]
    pub backdrops: Vec<ImageFile>,
}
