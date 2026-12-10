//! Идентификатор провайдера, ratingKey и GUID. Не меняются никогда: на них держится вся библиотека Plex.

use serde_json::{Value, json};

/// Идентификатор провайдера фильмов (он же схема GUID).
pub const MOVIE_PROVIDER: &str = "tv.plex.agents.custom.mrjosu.kinopoisk.movie";
/// Идентификатор провайдера сериалов (он же схема GUID).
pub const TV_PROVIDER: &str = "tv.plex.agents.custom.mrjosu.kinopoisk.tv";

/// Откуда номер в ratingKey и GUID: Кинопоиск (`kp-41519`) или TMDB (`tmdb-603`) — для названий, которых на Кинопоиске
/// ещё нет. Семейства не пересекаются: по ключу всегда видно, чей это номер.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Family {
    #[default]
    Kp,
    Tmdb,
}

impl Family {
    fn prefix(self) -> &'static str {
        match self {
            Family::Kp => "kp-",
            Family::Tmdb => "tmdb-",
        }
    }

    /// ratingKey фильма: `kp-41519`, `tmdb-603`.
    pub fn movie_key(self, id: i64) -> String {
        format!("{}{id}", self.prefix())
    }

    /// GUID фильма: `…kinopoisk.movie://movie/kp-41519`, `…://movie/tmdb-603`.
    pub fn movie_guid(self, id: i64) -> String {
        format!("{MOVIE_PROVIDER}://movie/{}", self.movie_key(id))
    }

    /// Обратное `movie_key`: приставка семейства и 1–9 цифр, ничего больше; ноль — не номер.
    pub fn parse_movie_key(self, k: &str) -> Option<i64> {
        let id = i64::from(digits(k.strip_prefix(self.prefix())?, 9)?);
        (id != 0).then_some(id)
    }

    /// ratingKey сериала, сезона, серии: `kp-1`, `kp-1-s2`, `tmdb-1-s2-e3`.
    pub fn tv_key(self, k: &TvKey) -> String {
        let p = self.prefix();
        match k {
            TvKey::Show(id) => format!("{p}{id}"),
            TvKey::Season(id, s) => format!("{p}{id}-s{s}"),
            TvKey::Episode(id, s, e) => format!("{p}{id}-s{s}-e{e}"),
        }
    }

    /// GUID: `…kinopoisk.tv://show/kp-1`, `…://season/tmdb-1-s2`, `…://episode/kp-1-s2-e3`.
    pub fn tv_guid(self, k: &TvKey) -> String {
        let kind = match k {
            TvKey::Show(_) => "show",
            TvKey::Season(..) => "season",
            TvKey::Episode(..) => "episode",
        };
        format!("{TV_PROVIDER}://{kind}/{}", self.tv_key(k))
    }

    /// Обратное `tv_key`: приставка семейства и 1–9 цифр (не ноль); затем `-s` и 1–4 цифры (до `MAX_KEY_NUMBER`); затем
    /// `-e` и 1–4 цифры (не ноль). Ничего лишнего.
    pub fn parse_tv_key(self, s: &str) -> Option<TvKey> {
        let mut parts = s.strip_prefix(self.prefix())?.split('-');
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
}

/// ratingKey фильма: `kp-41519`. Знаки — только `[a-zA-Z0-9_-]`.
pub fn movie_key(id: i64) -> String {
    Family::Kp.movie_key(id)
}

/// Обратное: `kp-` и 1–9 цифр, ничего больше; ноль — не ID Кинопоиска.
pub fn parse_movie_key(k: &str) -> Option<i64> {
    Family::Kp.parse_movie_key(k)
}

/// GUID фильма: `tv.plex.agents.custom.mrjosu.kinopoisk.movie://movie/kp-41519`.
pub fn movie_guid(id: i64) -> String {
    Family::Kp.movie_guid(id)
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
    Family::Kp.tv_key(k)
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
    Family::Kp.parse_tv_key(s)
}

/// GUID: `…kinopoisk.tv://show/kp-1`, `…://season/kp-1-s2`, `…://episode/kp-1-s2-e3`.
pub fn tv_guid(k: &TvKey) -> String {
    Family::Kp.tv_guid(k)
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
    fn tmdb_family_keys_and_guids() {
        let t = Family::Tmdb;
        assert_eq!((t.movie_key(603), t.movie_guid(603)), ("tmdb-603".to_string(), "tv.plex.agents.custom.mrjosu.kinopoisk.movie://movie/tmdb-603".to_string()));
        assert_eq!(t.tv_key(&TvKey::Episode(7, 2, 3)), "tmdb-7-s2-e3");
        assert_eq!(t.tv_guid(&TvKey::Show(7)), "tv.plex.agents.custom.mrjosu.kinopoisk.tv://show/tmdb-7");
        assert_eq!(t.tv_guid(&TvKey::Season(7, 0)), "tv.plex.agents.custom.mrjosu.kinopoisk.tv://season/tmdb-7-s0");
        assert_eq!(t.parse_movie_key("tmdb-603"), Some(603));
        assert_eq!(t.parse_tv_key("tmdb-7-s2-e3"), Some(TvKey::Episode(7, 2, 3)));
        // семейства не пересекаются
        assert_eq!((t.parse_movie_key("kp-603"), parse_movie_key("tmdb-603"), parse_tv_key("tmdb-7")), (None, None, None));
        for bad in ["tmdb-", "tmdb-0", "tmdb-1-s", "tmdb-1-s1-e0", "tmdb-1x", "TMDB-1"] {
            assert_eq!((t.parse_movie_key(bad), t.parse_tv_key(bad)), (None, None), "{bad}");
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
