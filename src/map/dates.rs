//! Дата премьеры из прокатных данных.

use chrono::{Datelike, NaiveDate};

use crate::kp::model::Distribution;

/// Год фильма: значение меньше 1 (Кинопоиск отдаёт `0` для неизвестного года) считается отсутствующим.
pub fn known_year(year: Option<i32>) -> Option<i32> {
    year.filter(|y| *y >= 1)
}

/// 31 декабря года; года нет (или он не настоящий) — `None`.
pub fn year_end(year: Option<i32>) -> Option<NaiveDate> {
    known_year(year).and_then(|y| NaiveDate::from_ymd_opt(y, 12, 31))
}

/// Точка отсчёта возраста фильма: дата, которую получает карточка (`premiere_date`); её нет — 31 декабря года выпуска;
/// нет и года — точки нет.
pub fn film_age_reference(dist: &[Distribution], year: Option<i32>) -> Option<NaiveDate> {
    premiere_date(dist, year).and_then(|d| NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok()).or_else(|| year_end(year))
}

/// Дата `YYYY-MM-DD` из первых 10 знаков; всё, что не календарная дата, — `None`.
fn parse(d: &Distribution) -> Option<NaiveDate> {
    let s = d.date.as_deref()?.trim();
    let head = s.get(..10)?;
    NaiveDate::parse_from_str(head, "%Y-%m-%d").ok()
}

/// Самая ранняя дата среди записей, подходящих под `pred` (перевыпуски и кривые даты не в счёт).
fn earliest(dist: &[Distribution], pred: impl Fn(&Distribution) -> bool) -> Option<NaiveDate> {
    dist.iter().filter(|d| d.re_release != Some(true) && pred(d)).filter_map(parse).min()
}

/// Запись о стране «Россия» или «СССР».
fn is_russian(d: &Distribution) -> bool {
    let name = d.country.as_ref().and_then(|c| c.country.as_deref()).map(str::trim);
    matches!(name, Some("Россия" | "СССР"))
}

/// Премьера в России → самая ранняя премьера любой страны → прочие записи. Перевыпуски не в счёт нигде.
///
/// 1. Запись «Россия»/«СССР» вида `PREMIERE` или `COUNTRY_SPECIFIC`, у которой `subType` пуст или `CINEMA` (диски и сеть —
///    не премьера). Если год фильма известен, запись с датой дальше 3 лет от него — не российская премьера (старый
///    зарубежный фильм, впервые показанный в России через десятилетия); окно применяется к каждой записи до выбора
///    самой ранней.
/// 2. `WORLD_PREMIER` и `PREMIERE` любой страны.
/// 3. Прочие записи годятся, только если их год отличается от года фильма не больше чем на год: мини-сериал 2005 года
///    с выходом на DVD в 2007-м получил бы чужую дату. Год неизвестен — без этой проверки.
pub fn premiere_date(dist: &[Distribution], year: Option<i32>) -> Option<String> {
    let year = known_year(year);
    let kind = |d: &Distribution, k: &str| d.kind.as_deref() == Some(k);
    let within = |d: &NaiveDate, years: i32| year.is_none_or(|y| (d.year() - y).abs() <= years);
    earliest(dist, |d| {
        is_russian(d)
            && (kind(d, "PREMIERE") || kind(d, "COUNTRY_SPECIFIC"))
            && matches!(d.sub_type.as_deref().map(str::trim), None | Some("" | "CINEMA"))
            && parse(d).is_some_and(|date| within(&date, 3))
    })
    .or_else(|| earliest(dist, |d| kind(d, "WORLD_PREMIER") || kind(d, "PREMIERE")))
    .or_else(|| earliest(dist, |_| true).filter(|d| within(d, 1)))
    .map(|d| d.format("%Y-%m-%d").to_string())
}
