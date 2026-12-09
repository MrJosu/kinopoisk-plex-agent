//! Идентификатор провайдера, ratingKey и GUID. Не меняются никогда: на них держится вся библиотека Plex.

use serde_json::{Value, json};

/// Идентификатор провайдера фильмов (он же схема GUID).
pub const MOVIE_PROVIDER: &str = "tv.plex.agents.custom.mrjosu.kinopoisk.movie";
/// Идентификатор провайдера сериалов (он же схема GUID).
pub const TV_PROVIDER: &str = "tv.plex.agents.custom.mrjosu.kinopoisk.tv";

/// ratingKey фильма: `kp-41519`. Знаки — только `[a-zA-Z0-9_-]`.
pub fn movie_key(id: i64) -> String {
    format!("kp-{id}")
}

/// Обратное: `kp-` и 1–9 цифр, ничего больше; ноль — не ID Кинопоиска.
pub fn parse_movie_key(k: &str) -> Option<i64> {
    let digits = k.strip_prefix("kp-")?;
    if !(1..=9).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&id| id != 0)
}

/// GUID фильма: `tv.plex.agents.custom.mrjosu.kinopoisk.movie://movie/kp-41519`.
pub fn movie_guid(id: i64) -> String {
    format!("{MOVIE_PROVIDER}://movie/{}", movie_key(id))
}

/// Адрес элемента: `/library/metadata/kp-41519`.
pub fn item_path(rating_key: &str) -> String {
    format!("/library/metadata/{rating_key}")
}

/// Адрес дочерних элементов: `/library/metadata/kp-41519/children`.
pub fn children_path(rating_key: &str) -> String {
    format!("/library/metadata/{rating_key}/children")
}

/// Описание провайдера для `GET /` (`MediaProvider`): типы Plex и схема GUID у каждого.
fn provider(identifier: &str, title: &str, types: &[u8], version: &str) -> Value {
    let types: Vec<Value> = types.iter().map(|t| json!({"type": t, "Scheme": [{"scheme": identifier}]})).collect();
    json!({"MediaProvider": {
        "identifier": identifier,
        "title": title,
        "version": version,
        "Types": types,
        "Feature": [
            {"type": "metadata", "key": "/library/metadata"},
            {"type": "match", "key": "/library/metadata/matches"}
        ]
    }})
}

/// Описание провайдера фильмов для `GET /`.
pub fn movie_provider(version: &str) -> Value {
    provider(MOVIE_PROVIDER, "Кинопоиск — фильмы", &[1], version)
}

/// Описание провайдера сериалов для `GET /`: сериал (2), сезон (3), серия (4).
pub fn tv_provider(version: &str) -> Value {
    provider(TV_PROVIDER, "Кинопоиск — сериалы", &[2, 3, 4], version)
}

/// Что обозначает ratingKey сериала: сериал, его сезон или серия сезона.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TvKey {
    Show(i64),
    Season(i64, u32),
    Episode(i64, u32, u32),
}

/// ratingKey: `kp-1`, `kp-1-s2`, `kp-1-s2-e3`. Знаки — только `[a-zA-Z0-9_-]`.
pub fn tv_key(k: &TvKey) -> String {
    match k {
        TvKey::Show(id) => format!("kp-{id}"),
        TvKey::Season(id, s) => format!("kp-{id}-s{s}"),
        TvKey::Episode(id, s, e) => format!("kp-{id}-s{s}-e{e}"),
    }
}

/// Наибольший номер сезона и серии, который умеет ratingKey (4 знака): большие номера провайдер не отдаёт и не принимает.
pub const MAX_KEY_NUMBER: u32 = 9999;
/// Сколько знаков у `MAX_KEY_NUMBER`.
const KEY_NUMBER_DIGITS: usize = MAX_KEY_NUMBER.ilog10() as usize + 1;

/// Число из цифр ASCII, не длиннее `max_len` знаков.
fn digits(s: &str, max_len: usize) -> Option<u32> {
    if !(1..=max_len).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Обратное: `kp-` и 1–9 цифр (не ноль); затем `-s` и 1–4 цифры (до `MAX_KEY_NUMBER`); затем `-e` и 1–4 цифры (не ноль). Ничего лишнего.
pub fn parse_tv_key(s: &str) -> Option<TvKey> {
    let mut parts = s.strip_prefix("kp-")?.split('-');
    let id = i64::from(digits(parts.next()?, 9)?);
    if id == 0 {
        return None;
    }
    let Some(season) = parts.next() else { return Some(TvKey::Show(id)) };
    let season = digits(season.strip_prefix('s')?, KEY_NUMBER_DIGITS)?;
    let Some(episode) = parts.next() else { return Some(TvKey::Season(id, season)) };
    let episode = digits(episode.strip_prefix('e')?, KEY_NUMBER_DIGITS).filter(|&e| e != 0)?;
    parts.next().is_none().then_some(TvKey::Episode(id, season, episode))
}

/// GUID: `…kinopoisk.tv://show/kp-1`, `…://season/kp-1-s2`, `…://episode/kp-1-s2-e3`.
pub fn tv_guid(k: &TvKey) -> String {
    let kind = match k {
        TvKey::Show(_) => "show",
        TvKey::Season(..) => "season",
        TvKey::Episode(..) => "episode",
    };
    format!("{TV_PROVIDER}://{kind}/{}", tv_key(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_and_guid() {
        assert_eq!(movie_key(41519), "kp-41519");
        assert_eq!(movie_guid(41519), "tv.plex.agents.custom.mrjosu.kinopoisk.movie://movie/kp-41519");
    }

    #[test]
    fn parse_key() {
        assert_eq!(parse_movie_key("kp-41519"), Some(41519));
        assert_eq!(parse_movie_key("kp-123456789"), Some(123456789));
        for bad in ["41519", "kp-", "kp-1/2", "kp-abc", "kp-1234567890", "kp-12 ", "KP-1", "kp--1", "kp-+1", "kp-0", "kp-000", ""] {
            assert_eq!(parse_movie_key(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn provider_definition() {
        let want = json!({"MediaProvider": {
            "identifier": "tv.plex.agents.custom.mrjosu.kinopoisk.movie",
            "title": "Кинопоиск — фильмы",
            "version": "0.1.0",
            "Types": [{"type": 1, "Scheme": [{"scheme": "tv.plex.agents.custom.mrjosu.kinopoisk.movie"}]}],
            "Feature": [
                {"type": "metadata", "key": "/library/metadata"},
                {"type": "match", "key": "/library/metadata/matches"}
            ]
        }});
        assert_eq!(movie_provider("0.1.0"), want);
    }
}
