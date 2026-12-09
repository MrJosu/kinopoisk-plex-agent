//! Названия серий: заглушки вместо названий не показываем, число предлагаемых номеров серий.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::kp::model::Episode;
use crate::plex::ids::MAX_KEY_NUMBER;

/// Сколько номеров серий предлагать сверх последней, известной Кинопоиску: серии выходят чаще, чем он их вносит.
const EXTRA: u32 = 30;
/// Столько номеров предлагаем всегда, даже если Кинопоиск знает меньше.
const MIN_OFFER: u32 = 150;

/// Сколько номеров сезонов предлагать сверх наибольшего, известного Кинопоиску (меньше 1000).
const SEASON_EXTRA: u32 = 5;
/// Столько сезонов подряд (`1..=N`) предлагаем всегда.
const MIN_SEASONS: u32 = 50;
/// Больше этого подряд не предлагаем никогда.
const MAX_SEASONS: u32 = 200;
/// Номера от этого и выше — не порядковые, а годы или иное: в «наибольший номер Кинопоиска» не входят.
const SEASON_YEAR_FLOOR: u32 = 1000;
/// Сезоны-годы («Сезон 2024», так папки называют передачи), которые предлагаем всегда.
const YEAR_SEASONS: std::ops::RangeInclusive<u32> = 1950..=2100;

/// «Серия 5», «5 серия», «Episode 5», «Эпизод 5», «Episode #2.1» (сезон.серия), «TBA» (TheTVDB, TVmaze) — не название,
/// а заглушка (бывает и на Кинопоиске).
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:(?:серия|эпизод|episode|ep\.?)\s*[№#]?\s*\d+(?:\.\d+)?|\d+\s*[-я]*\s*(?:серия|эпизод)|tba|tbd)\s*$").unwrap()
});

/// Пусто или заглушка: настоящего названия нет.
pub fn is_placeholder(name: &str) -> bool {
    name.trim().is_empty() || PLACEHOLDER.is_match(name)
}

/// Название серии: `nameRu` → `nameEn` → «Серия N»; заглушки считаются пустыми.
pub fn episode_title(e: Option<&Episode>, number: u32) -> String {
    let real = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !is_placeholder(s)).map(str::to_string);
    e.and_then(|e| real(&e.name_ru).or_else(|| real(&e.name_en))).unwrap_or_else(|| format!("Серия {number}"))
}

/// Сколько номеров серий предложить сезону: Plex привязывает серию только по номеру из списка сезона, а папка может
/// держать серии подряд через все сезоны Кинопоиска. Нужно покрыть наибольший номер сезона на Кинопоиске `season_max`
/// и число серий всего сериала `show_total` (оба считаются по настоящим номерам), плюс запас, но не меньше
/// `MIN_OFFER` и не больше `MAX_KEY_NUMBER` (дальше ratingKey не бывает).
pub fn numbers_to_offer(season_max: u32, show_total: u32) -> u32 {
    season_max.max(show_total).saturating_add(EXTRA).clamp(MIN_OFFER, MAX_KEY_NUMBER)
}

/// Какие номера сезонов предложить сериалу, у которого на Кинопоиске сезоны `kp`: Plex спрашивает только сезоны из
/// списка сериала, а у владельца бывают сезоны, которых там нет (нулевой, лишние, годы). По возрастанию, без повторов:
/// все номера Кинопоиска, `0`, `1..=N` и годы.
pub fn seasons_to_offer(kp: &[u32]) -> Vec<u32> {
    let top = kp.iter().copied().filter(|&n| n < SEASON_YEAR_FLOOR).max().map_or(0, |n| n + SEASON_EXTRA);
    let run = top.clamp(MIN_SEASONS, MAX_SEASONS);
    let mut all: BTreeSet<u32> = kp.iter().copied().collect();
    all.insert(0);
    all.extend(1..=run);
    all.extend(YEAR_SEASONS);
    all.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders() {
        // «Episode #2.1» — заглушка Кинопоиска у ещё не внесённого сезона
        for p in ["Серия 5", "5 серия", "5-я серия", "Episode 12", "Эпизод №3", "Episode #2.1", "Episode #2.10", "Episode 3.4", "Серия #7", "TBA", "tbd", "", "  ", "эпизод 3", "EPISODE 3"] {
            assert!(is_placeholder(p), "{p}");
        }
        for n in ["Гастролеры", "Серия ошибок", "Episode IV", "1917", "Пилотная серия"] {
            assert!(!is_placeholder(n), "{n}");
        }
    }

    #[test]
    fn offer_bounds() {
        assert_eq!(numbers_to_offer(0, 0), 150);
        assert_eq!(numbers_to_offer(120, 0), 150);
        assert_eq!(numbers_to_offer(121, 0), 151);
        assert_eq!(numbers_to_offer(990, 0), 1020);
        assert_eq!(numbers_to_offer(5000, 0), 5030);
        assert_eq!(numbers_to_offer(0, 5000), 5030);
        assert_eq!(numbers_to_offer(100, 255), 285);
        assert_eq!(numbers_to_offer(9969, 0), 9999);
        assert_eq!(numbers_to_offer(u32::MAX, 0), 9999);
        assert_eq!(numbers_to_offer(0, u32::MAX), 9999);
    }

    #[test]
    fn offer_covers_what_it_is_asked() {
        for season_max in (0..=10_000).step_by(37) {
            for show_total in (0..=10_000).step_by(211) {
                let n = numbers_to_offer(season_max, show_total);
                assert!(n >= season_max.max(show_total).min(9999), "{season_max}, {show_total}: {n}");
                assert!((150..=9999).contains(&n));
            }
        }
    }

    #[test]
    fn seasons_to_offer_bounds() {
        let run = |to: u32| -> Vec<u32> { std::iter::once(0).chain(1..=to).collect() };
        let years: Vec<u32> = (1950..=2100).collect();
        let with = |mut v: Vec<u32>, extra: &[u32]| {
            v.extend(&years);
            v.extend(extra);
            v.sort_unstable();
            v.dedup();
            v
        };
        let none = seasons_to_offer(&[]);
        assert_eq!(none.len(), 202);
        assert_eq!(none, with(run(50), &[]));
        assert_eq!(seasons_to_offer(&[1, 2, 3, 4, 5]), none);
        assert_eq!(seasons_to_offer(&[48]), with(run(53), &[]));
        assert_eq!(seasons_to_offer(&[300]), with(run(200), &[300]));
        assert_eq!(seasons_to_offer(&[2023, 2024]), with(run(50), &[]));
        assert_eq!(seasons_to_offer(&[5000]), with(run(50), &[5000]));
        // граница тысячи: 999 — ещё порядковый номер, 1000 — уже нет
        assert_eq!(seasons_to_offer(&[999]), with(run(200), &[999]));
        assert_eq!(seasons_to_offer(&[1000]), with(run(50), &[1000]));
        assert_eq!(seasons_to_offer(&[0, 7, 7, 3]), none);
        for list in [vec![], vec![48], vec![300], vec![2023, 2024], vec![5000, 1]] {
            let o = seasons_to_offer(&list);
            assert!(o.windows(2).all(|w| w[0] < w[1]), "по возрастанию, без повторов: {list:?}");
        }
    }
}
