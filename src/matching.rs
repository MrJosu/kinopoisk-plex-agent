//! Сопоставление: что Plex знает о файле (путь, название, год, GUID) → ID на Кинопоиске.
//! Явный ID — в первую очередь (свой GUID, kp-ID в пути, метка IMDb), название — обходной путь.
//! Когда подходят несколько одинаково, не угадываем: лучше «не сопоставлено», чем тихое неверное совпадение.

use std::collections::HashSet;
use std::sync::{LazyLock, OnceLock};

use regex::Regex;

use crate::kp::client::{KpClient, KpError};
use crate::kp::model::SearchFilm;
use crate::kp::text::{head, names_match};
use crate::kp::translit::queries;
use crate::plex::ids::{Family, MOVIE_PROVIDER, TV_PROVIDER, TvKey, parse_movie_key, parse_tv_key};

/// Что ищем: фильм или сериал.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Movie,
    Series,
}

/// Подсказки от Plex. `filename` — путь к файлу, `guid` — GUID, который Plex уже знает (свой или `imdb://tt…`).
/// `manual` — человек сам ищет в окне Plex: нужны варианты на выбор.
#[derive(Debug, Clone, Default)]
pub struct MatchHint {
    pub title: Option<String>,
    pub year: Option<i32>,
    pub filename: Option<String>,
    pub guid: Option<String>,
    pub manual: bool,
}

/// По чему сопоставили.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    OwnGuid,
    PathId,
    Imdb,
    /// Номер, вписанный в строку поиска Plex вместо названия.
    TitleId,
    Title,
}

#[derive(Debug, Clone, Default)]
pub struct MatchResult {
    pub best: Option<(i64, Via)>,
    pub candidates: Vec<SearchFilm>,
}

const MAX_CANDIDATES: usize = 10;

fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

/// Части пути с конца: разделитель — `/` или `\`.
fn parts_from_end(path: &str) -> impl Iterator<Item = &str> {
    path.rsplit(['/', '\\']).filter(|p| !p.is_empty())
}

/// Последнее совпадение шаблона в строке с границами: до — не буква и не цифра, после тоже. Цифры — группа 2.
fn last_tagged<'a>(re: &Regex, s: &'a str, digits: std::ops::RangeInclusive<usize>) -> Option<&'a str> {
    re.captures_iter(s)
        .filter_map(|c| {
            let (whole, num) = (c.get(0)?, c.get(2)?);
            let before_ok = s[..whole.start()].chars().next_back().is_none_or(|ch| !is_word(ch));
            let after_ok = s[whole.end()..].chars().next().is_none_or(|ch| !is_word(ch));
            (before_ok && after_ok && digits.contains(&num.as_str().len())).then_some(num.as_str())
        })
        .last()
}

/// kp-ID в пути: `kp-1366040`, `KP_41519`, `kinopoisk 41519`, `kp41519` (без учёта регистра); 1–9 цифр,
/// по обе стороны — не буква и не цифра (`skp-123` не метка). Ищем во всех частях пути, с конца.
pub fn kp_id_from_path(path: &str) -> Option<i64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)(kp|kinopoisk)[-_ ]?([0-9]+)").unwrap());
    parts_from_end(path).find_map(|p| last_tagged(re, p, 1..=9)).and_then(|n| n.parse().ok()).filter(|&id| id != 0)
}

/// Номер IMDb из метки в пути: `{imdb-tt0133093}`, `[imdbid-tt0133093]`, `imdb-tt…` (без учёта регистра);
/// `tt` и 7–9 цифр. Голое `tt0133093` без слова `imdb` — не метка. Ищем во всех частях пути, с конца.
pub fn imdb_id_from_path(path: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)(imdb(?:id)?)[-_ ]?tt([0-9]+)").unwrap());
    parts_from_end(path).find_map(|p| last_tagged(re, p, 7..=9)).map(|n| format!("tt{n}"))
}

/// Расширения видеофайлов: по ним путь отличается от названия, и они отрезаются от имени файла.
pub static VIDEO_EXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(?:mkv|mp4|avi|m4v|mov|wmv|mpg|mpeg|ts|m2ts|flv|webm|vob|divx)$").unwrap());

/// Что не так с именем файла серии: Plex читает номер серии из `S01E02`, `1x02`, даты; без метки он ошибётся.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameProblem {
    /// Нумерация «по-русски» («01 серия из 24»): Plex возьмёт за номер не то число.
    Misread,
    /// Номеров в имени нет вовсе (или только в скобках): Plex не разберёт серию.
    Unreadable,
}

impl NameProblem {
    /// Совет по-русски: что не так и как исправить.
    pub fn text(self) -> &'static str {
        match self {
            NameProblem::Misread => "Plex может неверно прочитать номера серий: в имени файла нет S01E01. Переименуйте файлы в вид «Название - S01E01» и пересканируйте библиотеку",
            NameProblem::Unreadable => "Plex не сможет прочитать номера серий: в имени файла нет S01E01. Переименуйте файлы в вид «Название - S01E01» и пересканируйте библиотеку",
        }
    }
}

/// Понятная сканеру Plex метка серии в имени: `S01E02` (части через пробел, точку или дефис; к буквам впритык тоже
/// годится), `1x02`, дата `2007-12-02`.
fn has_plex_episode_mark(stem: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:s\d{1,4}[\s._-]*e\d{1,4}|(?:^|[^\p{L}\p{N}])(?:\d{1,2}x\d{2,3}|(?:19|20)\d{2}[-.]\d{2}[-.]\d{2}))(?:[^\p{L}\p{N}]|$)",
        )
        .unwrap()
    });
    re.is_match(stem)
}

/// Нумерация «по-русски»: число рядом со словом «серия» («01 серия из 24», «серия 3», `03.seriya`), число — до трёх цифр.
fn has_russian_numbering(stem: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        let word = r"(?:серия|серии|серий|сер\.|seriya|serija|seriia|serya|serij|seriy|ser\.)";
        let sep = r"[\s._()\[\]\-–—:#№]*";
        Regex::new(&format!(
            r"(?i)(?:(?:^|[^\p{{L}}\p{{N}}])\d{{1,3}}{sep}{word}(?:[^\p{{L}}]|$)|(?:^|[^\p{{L}}]){word}{sep}\d{{1,3}}(?:[^\p{{L}}\p{{N}}]|$))"
        ))
        .unwrap()
    });
    re.is_match(stem)
}

/// Подсказка об имени файла серии. Смотрит на последнюю часть пути без расширения; путь не к видеофайлу и пустая строка —
/// `None`. Есть метка, которую читает Plex, — `None`. Нет метки, но есть нумерация «по-русски» — `Misread`. Нет ни того,
/// ни другого, а в имени (вне скобок и меток kp/IMDb) нет ни одной цифры — `Unreadable`; цифры вне скобок — не наше дело.
pub fn episode_name_problem(path: &str) -> Option<NameProblem> {
    let name = parts_from_end(path).next()?.trim();
    let m = VIDEO_EXT.find(name)?;
    let stem = &name[..m.start()];
    if has_plex_episode_mark(stem) {
        return None;
    }
    if has_russian_numbering(stem) {
        return Some(NameProblem::Misread);
    }
    static CUT: OnceLock<Regex> = OnceLock::new();
    let cut = CUT.get_or_init(|| {
        Regex::new(r"(?i)\([^)]*\)|\[[^\]]*\]|\{[^}]*\}|(?:kp|kinopoisk)[-_ ]?\d+|imdb(?:id)?[-_ ]?tt\d+").unwrap()
    });
    (!cut.replace_all(stem, " ").chars().any(|c| c.is_numeric())).then_some(NameProblem::Unreadable)
}

/// Номер, вписанный в строку поиска Plex: `title` целиком — метка (`kp-123456`, `kp123456`, `kinopoisk-123456`,
/// разделители — как у метки в пути, без учёта регистра) или адрес `https://www.kinopoisk.ru/film/123456/`
/// (`/series/`, без `www.`, без `/` в конце). Пробелы по краям не в счёт; название, где метка лишь встречается, — не номер.
pub fn kp_id_from_title(title: &str) -> Option<i64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:(?:kp|kinopoisk)[-_ ]?([0-9]{1,9})|https://(?:www\.)?kinopoisk\.ru/(?:film|series)/([0-9]{1,9})/?)$")
            .unwrap()
    });
    let c = re.captures(title.trim())?;
    c.get(1).or(c.get(2))?.as_str().parse().ok().filter(|&id| id != 0)
}

/// Наш GUID → номер на Кинопоиске: `…kinopoisk.movie://movie/kp-{id}`; у сериалов — `…kinopoisk.tv://show/kp-{id}`,
/// `…://season/kp-{id}-s{n}`, `…://episode/kp-{id}-s{n}-e{m}` (всегда номер сериала). Ключ после вида — только
/// правильный и только того вида, что в GUID.
pub fn id_from_own_guid(guid: &str) -> Option<i64> {
    let guid = guid.trim();
    if let Some(key) = guid.strip_prefix(MOVIE_PROVIDER).and_then(|r| r.strip_prefix("://movie/")) {
        return parse_movie_key(key);
    }
    let (kind, key) = guid.strip_prefix(TV_PROVIDER)?.strip_prefix("://")?.split_once('/')?;
    match (kind, parse_tv_key(key)?) {
        ("show", TvKey::Show(id)) | ("season", TvKey::Season(id, _)) | ("episode", TvKey::Episode(id, ..)) => Some(id),
        _ => None,
    }
}

/// Наш GUID карточки из TMDB → номер TMDB: `…movie://movie/tmdb-{id}`, `…tv://show/tmdb-{id}` (и сезон, и серия —
/// номер сериала). Так же строго, как `id_from_own_guid`.
pub fn tmdb_id_from_own_guid(guid: &str) -> Option<i64> {
    let guid = guid.trim();
    if let Some(key) = guid.strip_prefix(MOVIE_PROVIDER).and_then(|r| r.strip_prefix("://movie/")) {
        return Family::Tmdb.parse_movie_key(key);
    }
    let (kind, key) = guid.strip_prefix(TV_PROVIDER)?.strip_prefix("://")?.split_once('/')?;
    match (kind, Family::Tmdb.parse_tv_key(key)?) {
        ("show", TvKey::Show(id)) | ("season", TvKey::Season(id, _)) | ("episode", TvKey::Episode(id, ..)) => Some(id),
        _ => None,
    }
}

/// `imdb://tt0133093` в GUID, который Plex уже знает.
fn imdb_id_from_guid(guid: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)imdb://tt([0-9]+)").unwrap());
    let c = re.captures(guid)?;
    let (whole, num) = (c.get(0)?, c.get(1)?);
    let after_ok = guid[whole.end()..].chars().next().is_none_or(|ch| !is_word(ch));
    ((7..=9).contains(&num.as_str().len()) && after_ok).then(|| format!("tt{}", num.as_str()))
}

/// Название совпало с запросом: русское сравниваем с английским и с оригинальным (двумя вызовами — `names_match` берёт два имени).
fn title_is(f: &SearchFilm, queries: &[String]) -> bool {
    let (ru, en, orig) = (f.name_ru.as_deref().unwrap_or(""), f.name_en.as_deref().unwrap_or(""), f.name_original.as_deref().unwrap_or(""));
    names_match(ru, en, queries) || names_match(ru, orig, queries)
}

/// Запрос — это название без подзаголовка: в имени папки его обычно опускают («Staryi.dom.S01»).
fn head_is(f: &SearchFilm, queries: &[String]) -> bool {
    let ru = f.name_ru.as_deref().and_then(head);
    let en = f.name_en.as_deref().and_then(head);
    let orig = f.name_original.as_deref().and_then(head);
    (ru.is_some() || en.is_some() || orig.is_some())
        && (names_match(ru.unwrap_or(""), en.unwrap_or(""), queries) || names_match(ru.unwrap_or(""), orig.unwrap_or(""), queries))
}

/// Известные — вперёд, за ними найденное по слову; без повторов. Одно и то же берём из поиска по слову.
fn merge(popular: Vec<SearchFilm>, found: Vec<SearchFilm>) -> Vec<SearchFilm> {
    let mut out: Vec<SearchFilm> = Vec::with_capacity(popular.len() + found.len());
    for p in popular {
        if !out.iter().any(|x| x.id == p.id) {
            out.push(found.iter().find(|f| f.id == p.id).cloned().unwrap_or(p));
        }
    }
    for f in found {
        if !out.iter().any(|x| x.id == f.id) {
            out.push(f);
        }
    }
    out
}

/// Автопоиск по угаданному названию. Однозначно — когда ровно один фильм (сериал) называется точно так же
/// (при нескольких одноимённых решает совпавший год). Точного названия нет — годится единственный, у которого
/// оно стоит до подзаголовка («Старый дом. Первая часть»). Решение без сети.
/// Второе — кандидаты по порядку (`rank`).
pub fn pick(all: Vec<SearchFilm>, queries: &[String], year: &str, kind: Kind) -> (Option<SearchFilm>, Vec<SearchFilm>) {
    let movie = kind == Kind::Movie;
    let wanted = |f: &SearchFilm| f.is_series() != movie;
    // год из имени папки — год самого фильма или сериала (у сериала Plex отдаёт год папки сериала): с другим годом
    // (больше чем на год: фестиваль и прокат) это не он; года нет или у записи его нет — не отсекаем
    let near = |f: &SearchFilm| match (year.parse::<i32>(), f.year_text().parse::<i32>()) {
        (Ok(a), Ok(b)) => (a - b).abs() <= 1,
        _ => true,
    };
    // один подходящий — он; несколько — решает год
    let only = |mut found: Vec<&SearchFilm>| {
        // фильму год сверяем всегда; сериалу — только когда одноимённый один: при нескольких решает точный год ниже
        if !year.is_empty() && (movie || found.len() == 1) {
            found.retain(|f| near(f));
        }
        if found.len() > 1 && !year.is_empty() {
            let exact: Vec<&SearchFilm> = found.iter().filter(|f| f.year_text() == year).copied().collect();
            if !exact.is_empty() || !movie {
                found = exact;
            }
        }
        if found.len() == 1 { Some(found[0].clone()) } else { None }
    };
    let exact: Vec<&SearchFilm> = all.iter().filter(|f| wanted(f) && title_is(f, queries)).collect();
    let best = if exact.is_empty() { only(all.iter().filter(|f| wanted(f) && head_is(f, queries)).collect()) } else { only(exact) };
    (best, rank(all, queries, year, kind))
}

/// Сначала точное совпадение названия, за ним — название с подзаголовком, потом нужный вид (фильм или сериал)
/// выше другого, потом совпавший год, дальше как отдал Кинопоиск (сортировка стабильная).
fn rank(films: Vec<SearchFilm>, queries: &[String], year: &str, kind: Kind) -> Vec<SearchFilm> {
    let movie = kind == Kind::Movie;
    let mut v: Vec<(usize, SearchFilm)> = films.into_iter().enumerate().collect();
    v.sort_by_key(|(i, f)| {
        (
            if title_is(f, queries) { 0 } else if head_is(f, queries) { 1 } else { 2 },
            if f.is_series() != movie { 0 } else { 1 },
            if !year.is_empty() && f.year_text() == year { 0 } else { 1 },
            *i,
        )
    });
    v.into_iter().map(|(_, f)| f).collect()
}

/// Поиск по всем вариантам названия (как есть, обратный транслит…), без повторов. `NotFound` — «ничего».
async fn search_all(kp: &KpClient, queries: &[String]) -> Result<Vec<SearchFilm>, KpError> {
    let mut all = Vec::new();
    let mut seen = HashSet::new();
    for q in queries {
        let found = match kp.search_keyword(q).await {
            Ok(r) => r.value,
            Err(KpError::NotFound) => continue,
            Err(e) => return Err(e),
        };
        for f in found {
            if seen.insert(f.id) {
                all.push(f);
            }
        }
    }
    Ok(all)
}

/// Самые известные с этим названием; ошибка запроса — конец (то, что уже нашли, остаётся), наружу не идёт.
async fn popular_all(kp: &KpClient, queries: &[String], kind: Kind) -> Vec<SearchFilm> {
    let mut all: Vec<SearchFilm> = Vec::new();
    for q in queries {
        let Ok(found) = kp.popular(q, kind == Kind::Movie).await else { break };
        for f in found.value {
            if !all.iter().any(|x| x.id == f.id) {
                all.push(f);
            }
        }
    }
    all
}

/// По названию. Поиск по слову не определил (у короткого названия вроде «Брат» на первой странице одно постороннее) —
/// добавляем самые известные с этим названием: либо нужный определится, либо хотя бы окажется среди вариантов.
async fn by_title(kp: &KpClient, title: &str, year: &str, kind: Kind) -> Result<(Option<SearchFilm>, Vec<SearchFilm>), KpError> {
    let queries = queries(title);
    if queries.is_empty() {
        return Ok((None, Vec::new()));
    }
    let all = search_all(kp, &queries).await?;
    let m = pick(all.clone(), &queries, year, kind);
    if m.0.is_some() {
        return Ok(m);
    }
    let known = popular_all(kp, &queries, kind).await;
    Ok(if known.is_empty() { m } else { pick(merge(known, all), &queries, year, kind) })
}

async fn imdb_to_kp(kp: &KpClient, imdb: &str) -> Result<Option<i64>, KpError> {
    match kp.by_imdb(imdb).await {
        Err(KpError::NotFound) => Ok(None),
        other => other,
    }
}

/// Явный ID из того, что Plex знает о файле: свой GUID → kp-ID в пути → метка IMDb в пути (не нашлась — дальше) →
/// `imdb://` в GUID.
async fn known_id(kp: &KpClient, hint: &MatchHint) -> Result<Option<(i64, Via)>, KpError> {
    let guid = hint.guid.as_deref().unwrap_or("");
    let filename = hint.filename.as_deref().unwrap_or("");
    if let Some(id) = id_from_own_guid(guid) {
        return Ok(Some((id, Via::OwnGuid)));
    }
    if let Some(id) = kp_id_from_path(filename) {
        return Ok(Some((id, Via::PathId)));
    }
    for imdb in [imdb_id_from_path(filename), imdb_id_from_guid(guid)].into_iter().flatten() {
        if let Some(id) = imdb_to_kp(kp, &imdb).await? {
            return Ok(Some((id, Via::Imdb)));
        }
    }
    Ok(None)
}

/// Только поиск по названию и году из подсказки, как если бы номеров в пути и GUID не было: номер единственного
/// уверенно выбранного совпадения. Названия нет, оно — вписанный номер или выбор неоднозначен — `None`.
pub async fn find_by_title(kp: &KpClient, hint: &MatchHint, kind: Kind) -> Result<Option<i64>, KpError> {
    let Some(title) = hint.title.as_deref().map(str::trim).filter(|t| !t.is_empty() && kp_id_from_title(t).is_none()) else {
        return Ok(None);
    };
    let year = hint.year.map(|y| y.to_string()).unwrap_or_default();
    Ok(by_title(kp, title, &year, kind).await?.0.map(|f| f.id))
}

/// Найти ID на Кинопоиске: свой GUID → kp-ID в пути → метка IMDb → номер, вписанный вместо названия → название.
/// Явный ID принимается без проверки вида. Одинаково подходящих несколько — `best: None`.
/// Кандидаты — только при `manual` (до 10, нужный вид выше). При `manual` вписанный номер главнее всех прочих
/// (человек исправляет совпадение, а в имени файла остался старый номер); явный номер из файла поиск по названию
/// не отменяет: он лучший, варианты поиска — за ним (без него, всего до 10), поиск не удался — без вариантов.
pub async fn find(kp: &KpClient, hint: &MatchHint, kind: Kind) -> Result<MatchResult, KpError> {
    let title = hint.title.as_deref().map(str::trim).filter(|t| !t.is_empty());
    let typed = title.and_then(kp_id_from_title).map(|id| (id, Via::TitleId));
    let explicit = if hint.manual && typed.is_some() { typed } else { known_id(kp, hint).await?.or(typed) };
    let year = hint.year.map(|y| y.to_string()).unwrap_or_default();
    // сериалу фильмы не варианты: отбираем их до обрезки списка, иначе фильмы впереди съедят все места
    let only_kind = |ranked: Vec<SearchFilm>| -> Vec<SearchFilm> {
        if kind == Kind::Series { ranked.into_iter().filter(SearchFilm::is_series).collect() } else { ranked }
    };
    match (explicit, title) {
        (Some((id, via)), Some(title)) if hint.manual && via != Via::TitleId => {
            let ranked = by_title(kp, title, &year, kind).await.map(|(_, ranked)| only_kind(ranked)).unwrap_or_default();
            let candidates = ranked.into_iter().filter(|f| f.id != id).take(MAX_CANDIDATES - 1).collect();
            Ok(MatchResult { best: Some((id, via)), candidates })
        }
        (Some(best), _) => Ok(MatchResult { best: Some(best), candidates: Vec::new() }),
        (None, None) => Ok(MatchResult::default()),
        (None, Some(title)) => {
            let (best, ranked) = by_title(kp, title, &year, kind).await?;
            Ok(MatchResult {
                best: best.map(|f| (f.id, Via::Title)),
                candidates: if hint.manual { only_kind(ranked).into_iter().take(MAX_CANDIDATES).collect() } else { Vec::new() },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kp::model::parse_film_list;

    fn film(id: i64, ru: &str, kind: &str, year: &str) -> SearchFilm {
        SearchFilm { id, name_ru: Some(ru.into()), kind: Some(kind.into()), year: Some(year.into()), ..Default::default() }
    }

    fn ids(v: &[SearchFilm]) -> Vec<i64> {
        v.iter().map(|f| f.id).collect()
    }

    fn best_id(m: &(Option<SearchFilm>, Vec<SearchFilm>)) -> Option<i64> {
        m.0.as_ref().map(|f| f.id)
    }

    #[test]
    fn kp_id_from_path_variants() {
        assert_eq!(kp_id_from_path("/movies/Брат 2 (2000) kp-41520.mkv"), Some(41520));
        assert_eq!(kp_id_from_path(r"Kino\Брат (1997) KP-41519.mkv"), Some(41519));
        assert_eq!(kp_id_from_path("Брат (1997) kinopoisk_41519/Брат.mkv"), Some(41519));
        assert_eq!(kp_id_from_path("Брат kp41519.mkv"), Some(41519));
        assert_eq!(kp_id_from_path("/tv/Бригада (2002) kp-/Season 1/x.mkv"), None);
        assert_eq!(kp_id_from_path("/x/skp-123.mkv"), None);
        // слишком длинный номер и цифра сразу за ним — не метка
        assert_eq!(kp_id_from_path("/x/kp-1234567890.mkv"), None);
        assert_eq!(kp_id_from_path("/x/kp-123abc.mkv"), None);
        // ноль — не ID Кинопоиска
        assert_eq!(kp_id_from_path("/x/Брат kp-0.mkv"), None);
        assert_eq!(kp_id_from_path("/x/Брат kp-000.mkv"), None);
        // ищем с конца: имя файла сильнее папки
        assert_eq!(kp_id_from_path("/Брат kp-1/Брат kp-2.mkv"), Some(2));
        assert_eq!(kp_id_from_path("/Брат kp-1/Season 1/x.mkv"), Some(1));
    }

    #[test]
    fn number_typed_as_title() {
        let yes = [
            ("kp-41519", 41519),
            ("kp41519", 41519),
            ("kinopoisk-41519", 41519),
            ("  KP-41519 ", 41519),
            ("Kinopoisk-79429", 79429),
            ("kp_41519", 41519),
            ("https://www.kinopoisk.ru/film/41519/", 41519),
            ("https://www.kinopoisk.ru/film/41519", 41519),
            ("https://kinopoisk.ru/film/41519/", 41519),
            ("https://kinopoisk.ru/series/79429", 79429),
            (" https://www.kinopoisk.ru/series/79429/ ", 79429),
        ];
        for (t, id) in yes {
            assert_eq!(kp_id_from_title(t), Some(id), "{t:?}");
        }
        let no = [
            "",
            "Брат",
            // метка лишь встречается в названии — это название, а не номер
            "Здравствуйте,я ваша тётя! Kp 1189865",
            "Брат kp-41519",
            "kp-41519 Брат",
            "kp-",
            "kp-0",
            "kp-1234567890",
            "skp-41519",
            "kp-41519a",
            "kp-41519/",
            "https://www.kinopoisk.ru/name/41519/",
            "https://www.kinopoisk.ru/film/41519/cast/",
            "https://www.kinopoisk.ru/film/0/",
            "https://www.kinopoisk.ru/film/abc/",
            "https://example.com/https://www.kinopoisk.ru/film/1/",
            "Брат https://www.kinopoisk.ru/film/41519/",
        ];
        for t in no {
            assert_eq!(kp_id_from_title(t), None, "{t:?}");
        }
    }

    #[test]
    fn own_guid() {
        assert_eq!(id_from_own_guid("tv.plex.agents.custom.mrjosu.kinopoisk.movie://movie/kp-41519"), Some(41519));
        assert_eq!(id_from_own_guid("tv.plex.agents.custom.mrjosu.kinopoisk.tv://show/kp-77"), Some(77));
        assert_eq!(id_from_own_guid("tv.plex.agents.custom.other.kinopoisk.movie://movie/kp-41519"), None);
        assert_eq!(id_from_own_guid("imdb://tt0133093"), None);
        assert_eq!(id_from_own_guid("tv.plex.agents.custom.mrjosu.kinopoisk.movie://movie/kp-"), None);
        assert_eq!(id_from_own_guid("tv.plex.agents.custom.mrjosu.kinopoisk.movie://movie/kp-0"), None);
        assert_eq!(id_from_own_guid("tv.plex.agents.custom.mrjosu.kinopoisk.movie://show/kp-1"), None);
        assert_eq!(id_from_own_guid("tv.plex.agents.custom.mrjosu.kinopoisk.movie://movie/kp-1234567890"), None);
        assert_eq!(id_from_own_guid("  tv.plex.agents.custom.mrjosu.kinopoisk.movie://movie/kp-5 "), Some(5));
    }

    #[test]
    fn own_guid_of_series_parts() {
        let tv = "tv.plex.agents.custom.mrjosu.kinopoisk.tv";
        assert_eq!(id_from_own_guid(&format!("{tv}://show/kp-7700001")), Some(7700001));
        assert_eq!(id_from_own_guid(&format!("{tv}://season/kp-7700001-s1")), Some(7700001));
        assert_eq!(id_from_own_guid(&format!("{tv}://season/kp-7700001-s0")), Some(7700001));
        assert_eq!(id_from_own_guid(&format!("{tv}://episode/kp-7700001-s1-e12")), Some(7700001));
        assert_eq!(id_from_own_guid(&format!(" {tv}://episode/kp-5-s2-e3 ")), Some(5));
        // вид не подходит к ключу, ключ кривой, лишнее после ключа
        for bad in [
            "show/kp-1-s1",
            "show/kp-1-s1-e1",
            "season/kp-1",
            "season/kp-1-s1-e1",
            "episode/kp-1",
            "episode/kp-1-s1",
            "episode/kp-1-s1-e0",
            "season/kp-1-sx",
            "season/kp-0-s1",
            "show/kp-1234567890",
            "show/kp-1/",
            "show/kp-1/x",
            "movie/kp-1",
            "show",
            "",
        ] {
            assert_eq!(id_from_own_guid(&format!("{tv}://{bad}")), None, "{bad:?}");
        }
        // у фильма — только `movie/kp-N`
        let movie = "tv.plex.agents.custom.mrjosu.kinopoisk.movie";
        assert_eq!(id_from_own_guid(&format!("{movie}://season/kp-1-s1")), None);
        assert_eq!(id_from_own_guid(&format!("{movie}://movie/kp-1-s1")), None);
        assert_eq!(id_from_own_guid(&format!("{tv}://movie/kp-1")), None);
    }

    #[test]
    fn imdb_from_path_variants() {
        assert_eq!(imdb_id_from_path("/Movies/The Matrix (1999) {imdb-tt0133093}/The Matrix.mkv").as_deref(), Some("tt0133093"));
        assert_eq!(imdb_id_from_path("The Matrix (1999) [imdbid-tt0133093].mkv").as_deref(), Some("tt0133093"));
        assert_eq!(imdb_id_from_path("Movie (2020) {tmdb-12345}.mkv"), None);
        assert_eq!(imdb_id_from_path("Movie tt0133093.mkv"), None);
        assert_eq!(imdb_id_from_path("Movie (2020) {IMDB-TT0133093}.mkv").as_deref(), Some("tt0133093"));
        assert_eq!(imdb_id_from_path("Movie imdb-tt013309.mkv"), None, "меньше семи цифр");
        assert_eq!(imdb_id_from_path("Movie imdb-tt0133093123.mkv"), None, "больше девяти цифр");
    }

    #[test]
    fn imdb_from_guid() {
        assert_eq!(imdb_id_from_guid("imdb://tt0133093").as_deref(), Some("tt0133093"));
        assert_eq!(imdb_id_from_guid("com.plexapp.agents.imdb://tt0133093?lang=en").as_deref(), Some("tt0133093"));
        assert_eq!(imdb_id_from_guid("tmdb://603"), None);
    }

    #[test]
    fn movie_year_is_not_ignored() {
        // папка «Ерик (2001)»: Кинопоиск пишет «Эрик»; без «э = е» точного совпадения нет, и автопоиск взял бы единственный
        // фильм с «Ерик» до подзаголовка — «Ерик: Тридцать три несчастья» (2011): фильм лёг бы под чужим именем
        let mut all = vec![
            film(9001, "Ерик: Тридцать три несчастья", "FILM", "2011"),
            film(9430, "Эрик", "FILM", "2001"),
            film(9273, "Эрик 2", "FILM", "2004"),
            film(9020, "Эрик Третий", "FILM", "2007"),
        ];
        let q = vec!["Ерик".to_string()];
        // «э» и «е» — одно название (как «ё» и «е»)
        assert_eq!(best_id(&pick(all.clone(), &q, "2001", Kind::Movie)), Some(9430));
        // нужного нет совсем — посторонний с другим годом не подставляется: лучше спросить
        all.retain(|f| f.id != 9430);
        assert!(pick(all.clone(), &q, "2001", Kind::Movie).0.is_none());
        // год сходится с точностью до года (премьера на фестивале и в прокате) — годится
        assert_eq!(best_id(&pick(all.clone(), &q, "2012", Kind::Movie)), Some(9001));
        // года в имени папки нет — как раньше
        assert_eq!(best_id(&pick(all.clone(), &q, "", Kind::Movie)), Some(9001));
        // у сериала год в имени папки — год самого сериала: единственный одноимённый сериал с другим годом
        // не берём (папка «X (2006)» не должна слиться со старым «X»), но в вариантах он остаётся
        let q = vec!["Старый дом".to_string()];
        let shows = vec![film(1, "Старый дом. Первая часть", "TV_SERIES", "2003")];
        let m = pick(shows.clone(), &q, "2006", Kind::Series);
        assert!(m.0.is_none());
        assert_eq!(ids(&m.1), vec![1]);
        // год сходится с точностью до года — годится; года нет — как раньше
        assert_eq!(best_id(&pick(shows.clone(), &q, "2004", Kind::Series)), Some(1));
        assert_eq!(best_id(&pick(shows.clone(), &q, "2002", Kind::Series)), Some(1));
        assert!(pick(shows.clone(), &q, "2005", Kind::Series).0.is_none());
        assert_eq!(best_id(&pick(shows, &q, "", Kind::Series)), Some(1));
        // у записи Кинопоиска года нет — не отсекаем
        let undated = vec![film(2, "Старый дом", "TV_SERIES", "null")];
        assert_eq!(best_id(&pick(undated, &q, "2006", Kind::Series)), Some(2));
    }

    #[test]
    fn translit_loses_soft_sign() {
        // «Trudno.byt.bogom» → «Трудно быт богом»: мягкого знака в латинице нет
        let all = vec![
            film(1, "Трудно быть богом", "FILM", "2003"),
            film(2, "Трудно быть богом", "TV_SERIES", "2006"),
            film(3, "Трудно быть богом", "FILM", "1989"),
            film(4, "Трудно быть", "TV_SERIES", "2000"),
        ];
        let q = queries("Trudno byt bogom");
        assert_eq!(best_id(&pick(all.clone(), &q, "2006", Kind::Series)), Some(2), "запросы: {q:?}");
        assert!(pick(all.clone(), &q, "", Kind::Movie).0.is_none(), "два фильма без года — не угадываем");
        assert_eq!(best_id(&pick(all.clone(), &q, "1989", Kind::Movie)), Some(3));
        // кириллицей вписано точно — «быт» и «быть» разные названия
        let cyr = vec!["Трудно быт богом".to_string()];
        assert!(pick(all, &cyr, "2006", Kind::Series).0.is_none());
    }

    #[test]
    fn subtitle_is_left_out_of_the_folder_name() {
        // «Staryi.dom.S01» — на Кинопоиске «Старый дом. Первая часть»
        let all = vec![
            film(1, "Старый дом. Первая часть", "TV_SERIES", "2003"),
            film(2, "Старый дом. Первая часть. Фильм о съёмках", "FILM", "2004"),
            film(3, "Черный двор", "TV_SERIES", "2003"),
        ];
        let q = queries("Staryi dom");
        let m = pick(all.clone(), &q, "", Kind::Series);
        assert_eq!(best_id(&m), Some(1), "запросы: {q:?}");
        assert_eq!(ids(&m.1), vec![1, 2, 3]);
        assert_eq!(best_id(&pick(all.clone(), &q, "", Kind::Movie)), Some(2), "фильм с таким началом тоже один");
        // есть сериал с точным названием — подзаголовки не рассматриваем
        let mut with_exact = all.clone();
        with_exact.push(film(4, "Старый дом", "TV_SERIES", "1990"));
        assert_eq!(best_id(&pick(with_exact, &q, "", Kind::Series)), Some(4));
        // два сериала с подзаголовком — решает год, без года не угадываем
        let two = vec![film(1, "Кухня. Ночная смена", "TV_SERIES", "1999"), film(2, "Кухня: Утренняя смена", "TV_SERIES", "1997")];
        let q = queries("Kukhnya");
        assert!(pick(two.clone(), &q, "", Kind::Series).0.is_none());
        assert_eq!(best_id(&pick(two, &q, "1999", Kind::Series)), Some(1));
        // начало совпало, но это не подзаголовок — не то же название
        let other = vec![film(1, "Старый дом навсегда", "TV_SERIES", "2005")];
        assert!(pick(other, &queries("Staryi dom"), "", Kind::Series).0.is_none());
        // английское название с подзаголовком
        let en = vec![SearchFilm {
            id: 7,
            name_ru: Some("Аватар: Легенда об Аанге".into()),
            name_en: Some("Avatar: The Last Airbender".into()),
            kind: Some("TV_SERIES".into()),
            ..Default::default()
        }];
        assert_eq!(best_id(&pick(en, &queries("Avatar"), "", Kind::Series)), Some(7));
    }

    #[test]
    fn original_name_counts_too() {
        // в списке «известных» английское название лежит в nameOriginal, а не в nameEn
        let list = vec![
            SearchFilm { id: 301, name_ru: Some("Матрица".into()), name_original: Some("The Matrix".into()), ..film(301, "Матрица", "FILM", "1999") },
            SearchFilm { id: 302, name_ru: Some("Матрица: Перезагрузка".into()), name_original: Some("The Matrix Reloaded".into()), ..film(302, "", "FILM", "2003") },
        ];
        let q = queries("The Matrix");
        assert_eq!(best_id(&pick(list.clone(), &q, "1999", Kind::Movie)), Some(301));
        // подзаголовок оригинального названия: «Alien: Resurrection» ← «Alien»
        let alien = vec![SearchFilm { name_original: Some("Alien: Resurrection".into()), ..film(9, "", "FILM", "1997") }];
        assert_eq!(best_id(&pick(alien, &queries("Alien"), "", Kind::Movie)), Some(9));
    }

    #[test]
    fn well_known_films_fill_in_for_a_poor_keyword_search() {
        // «Брат (1997)»: поиск по слову отдаёт постороннее (ответ Кинопоиска), нужного на странице нет
        let found = vec![
            film(7700535, "Мой брат – плотник", "FILM", "2004"),
            film(7330494, "До последнего вздоха", "FILM", "2003"),
            film(7150884, "Big Fox", "TV_SERIES", "2005"),
        ];
        let q = queries("Брат");
        let alone = pick(found.clone(), &q, "1997", Kind::Movie);
        assert!(alone.0.is_none());
        assert_eq!(alone.1[0].id, 7700535, "вариантов на выбор — одни посторонние");
        // список «по числу оценок» в том виде, как его отдаёт Кинопоиск: «Брат» первый; одноимённый фильм
        // 2003 года дописан сюда для проверки выбора по году
        let known = parse_film_list(
            r#"{"total":100,"totalPages":5,"items":[
            {"kinopoiskId":41519,"imdbId":"tt0118767","nameRu":"Брат","nameEn":null,"nameOriginal":null,"year":1997,"type":"FILM"},
            {"kinopoiskId":41520,"nameRu":"Брат 2","nameEn":null,"nameOriginal":null,"year":2000,"type":"FILM"},
            {"kinopoiskId":7700535,"nameRu":"Мой брат – плотник","nameOriginal":"Moi brat","year":2004,"type":"FILM"},
            {"kinopoiskId":5000001,"nameRu":"Брат","nameEn":null,"nameOriginal":"Brat","year":2003,"type":"FILM"}]}"#,
        )
        .unwrap();
        let all = merge(known, found);
        assert_eq!(ids(&all), vec![41519, 41520, 7700535, 5000001, 7330494, 7150884], "известные — вперёд, без повторов");
        // год из имени папки решает между двумя «Братьями»
        assert_eq!(best_id(&pick(all.clone(), &q, "1997", Kind::Movie)), Some(41519));
        // года нет — выбирать человеку, но нужные стоят первыми
        let m = pick(all, &q, "", Kind::Movie);
        assert!(m.0.is_none());
        assert_eq!(ids(&m.1[..2]), vec![41519, 5000001]);
    }

    #[test]
    fn pick_and_rank() {
        let q = queries("Ликвидация");
        let all = vec![
            film(1, "Старый друг", "TV_SERIES", "1992"),
            film(2, "Ликвидация", "FILM", "2002"),
            film(3, "Ликвидация", "TV_SERIES", "null"),
        ];
        let m = pick(all.clone(), &q, "2006", Kind::Series);
        assert_eq!(best_id(&m), Some(3));
        assert_eq!(ids(&m.1), vec![3, 2, 1]);
        // ищем фильм — найдётся короткометражка, и фильмы выше сериалов
        let m = pick(all, &q, "", Kind::Movie);
        assert_eq!(best_id(&m), Some(2));
        assert_eq!(ids(&m.1), vec![2, 3, 1]);

        // одноимённые сериалы: решает год, без года — выбор за человеком
        let q = queries("Офис");
        let all = vec![film(1, "Офис", "TV_SERIES", "2005"), film(2, "Офис", "TV_SERIES", "2001")];
        assert_eq!(best_id(&pick(all.clone(), &q, "2001", Kind::Series)), Some(2));
        assert!(pick(all.clone(), &q, "", Kind::Series).0.is_none());
        // несколько одноимённых без точного года: ±1 год не выручает (один подходящий по году — всё равно не угадываем)
        assert!(pick(all, &q, "2002", Kind::Series).0.is_none());
        // один одноимённый без года и другой с далёким годом — тоже не угадываем
        let undated = vec![film(1, "Офис", "TV_SERIES", "2005"), film(2, "Офис", "TV_SERIES", "null")];
        assert!(pick(undated, &q, "2006", Kind::Series).0.is_none());

        // транслит + ё
        let q = queries("Mertvyi sezon");
        let m = pick(vec![film(9, "Мёртвый сезон", "FILM", "1968")], &q, "1968", Kind::Movie);
        assert_eq!(best_id(&m), Some(9));
    }
}
