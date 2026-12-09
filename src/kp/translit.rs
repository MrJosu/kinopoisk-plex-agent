//! Обратный транслит: «Tikhii Don» → «Тихий Дон», «Opasnyj» → «Опасный».
//! Схем транслита несколько (ГОСТ, Яндекс, «паспортная»), в именах файлов встречаются все, поэтому принимаем основные варианты.

use regex::Regex;
use std::sync::LazyLock;

// окончания слов — до общих правил, иначе «yi»/«ij» распадутся на «ыи»/«ий» неправильно
const ENDINGS: &[(&str, &str)] = &[
    ("yaya", "яя"), ("iaia", "яя"),
    ("aya", "ая"), ("aia", "ая"), ("aja", "ая"),
    ("yj", "ый"), ("yi", "ый"), ("yy", "ый"),
    ("ij", "ий"), ("iy", "ий"), ("ii", "ий"),
    ("oj", "ой"), ("oi", "ой"), ("oy", "ой"),
    ("ye", "ые"), ("ie", "ие"),
];

// порядок важен: длинные сочетания раньше коротких
const PAIRS: &[(&str, &str)] = &[
    ("shch", "щ"), ("sch", "щ"),
    ("zh", "ж"), ("kh", "х"), ("ts", "ц"), ("tc", "ц"),
    ("ch", "ч"), ("sh", "ш"),
    ("yu", "ю"), ("iu", "ю"), ("ju", "ю"),
    ("ya", "я"), ("ia", "я"), ("ja", "я"),
    ("yo", "е"), ("jo", "е"), ("io", "е"),
    ("ye", "е"), ("je", "е"),
    ("a", "а"), ("b", "б"), ("v", "в"), ("w", "в"), ("g", "г"),
    ("d", "д"), ("e", "е"), ("z", "з"), ("i", "и"), ("j", "й"),
    ("k", "к"), ("q", "к"), ("l", "л"), ("m", "м"), ("n", "н"),
    ("o", "о"), ("p", "п"), ("r", "р"), ("s", "с"), ("t", "т"),
    ("u", "у"), ("f", "ф"), ("h", "х"), ("c", "ц"), ("x", "кс"),
    ("y", "ы"), ("'", "ь"), ("\u{2019}", "ь"),
];

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z'\x{2019}]+").unwrap());
static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static LATIN_RUNS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z][A-Za-z'\s]*").unwrap());
static CYR_RUNS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[А-Яа-яЁё][А-Яа-яЁё\s]*").unwrap());

pub fn is_latin(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().any(|c| c.is_alphabetic()) && s.chars().filter(|c| c.is_alphabetic()).all(|c| (c as u32) < 128)
}

pub fn to_cyrillic(latin: &str) -> String {
    WORD.replace_all(latin, |c: &regex::Captures| convert_word(&c[0])).into_owned()
}

fn convert_word(w: &str) -> String {
    let mut lw = w.to_lowercase();
    let mut ending = "";
    for (lat, cyr) in ENDINGS {
        if lw.chars().count() > lat.len() + 1 && lw.ends_with(lat) {
            ending = cyr;
            lw.truncate(lw.len() - lat.len());
            break;
        }
    }

    let b = lw.as_bytes(); // после lowercase в слове только ASCII и «’» (3 байта) — работаем по байтам
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        // «e» в начале слова — «э» (Ekipazh → Экипаж)
        if i == 0 && b[0] == b'e' && !lw.starts_with("ye") && !lw.starts_with("e'") {
            out.push('э');
            i += 1;
            continue;
        }
        // «y» после гласной и не перед гласной — «й» (Ayda → Айда, Sergey → Сергей)
        if b[i] == b'y' && i > 0 && b"aeiouy".contains(&b[i - 1]) && (i + 1 == b.len() || !b"aeiou".contains(&b[i + 1])) {
            out.push('й');
            i += 1;
            continue;
        }
        match PAIRS.iter().find(|(lat, _)| lw[i..].starts_with(lat)) {
            Some((lat, cyr)) => {
                out += cyr;
                i += lat.len();
            }
            None => {
                let ch = lw[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out += ending;

    if w.chars().next().is_some_and(|c| c.is_uppercase()) {
        let mut cs = out.chars();
        if let Some(f) = cs.next() {
            return f.to_uppercase().collect::<String>() + cs.as_str();
        }
    }
    out
}

// признаки русского транслита: окончания прилагательных/фамилий и сочетания, которых почти нет в английском
static RU_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:zh|kh|shch|ya|yu|iu|ia|ts(?:[aeiouy]|$)|(?:yi|yj|iy|ij|ii|aya|aia|oye|ogo|ov|ova|ev|eva|in|ina|nik|ka|ki)$)").unwrap()
});
static RU_STOP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:the|of|and|in|on|at|to|a|an|king|man|men|kin|skin|in)$").unwrap());

/// Похоже ли латинское название на русский транслит («Tikhii Don», «Poliarnyi» — да; «Braveheart», «Top Gun» — нет).
/// Нужно, когда Кинопоиска нет: тогда переводим в кириллицу только то, что явно русское.
pub fn looks_russian(title: &str) -> bool {
    if !is_latin(title) {
        return false;
    }
    let words: Vec<&str> = WORD.find_iter(title).map(|m| m.as_str()).filter(|w| w.len() >= 2).collect();
    let hits = words.iter().filter(|w| !RU_STOP.is_match(w) && RU_WORD.is_match(w)).count();
    !words.is_empty() && hits * 2 >= words.len()
}

static IY_YY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([а-яё])(ий|ый)\b").unwrap());

/// «-iy» в именах файлов — и «ий», и «ый» («Opasniy» — Опасный, «Siniy» — Синий), так что пробуем и второй вариант:
/// «Опасний» → «Опасный», «Синый» → «Синий». После г, к, х, ж, ш, ч, щ «ый» не бывает — там не меняем.
pub fn swap_adjective_endings(cyr: &str) -> String {
    IY_YY
        .replace_all(cyr, |c: &regex::Captures| {
            let prev = c[1].chars().next().unwrap();
            let vowel = "аеёиоуыэюяйьъ".contains(prev);
            let only_iy = "гкхжшчщ".contains(prev);
            let end = match &c[2] {
                "ий" if !vowel && !only_iy => "ый",
                "ый" if !vowel => "ий",
                e => return format!("{}{}", &c[1], e),
            };
            format!("{}{}", &c[1], end)
        })
        .into_owned()
}

/// Какие запросы пробовать на Кинопоиске для угаданного названия:
/// как есть, обратный транслит, и по отдельности кириллическая/латинская части («Ирония судьбы Irony of Fate»).
pub fn queries(title: &str) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    let mut add = |q: &str| {
        let q = WS.replace_all(q, " ");
        let q = q.trim_matches(|c| matches!(c, ' ' | '-' | '.' | ','));
        if q.chars().filter(|c| c.is_alphabetic()).count() >= 2 && !list.iter().any(|x| x.to_lowercase() == q.to_lowercase()) {
            list.push(q.to_string());
        }
    };
    let title = title.trim();
    let has_cyr = title.chars().any(|c| ('А'..='я').contains(&c) || c == 'ё' || c == 'Ё');
    let has_lat = title.chars().any(|c| c.is_ascii_alphabetic());
    if has_cyr && has_lat {
        add(&LATIN_RUNS.replace_all(title, " "));
        add(&CYR_RUNS.replace_all(title, " "));
    } else {
        add(title);
        if is_latin(title) {
            let cyr = to_cyrillic(title);
            add(&cyr);
            add(&swap_adjective_endings(&cyr));
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translit_words() {
        for (lat, cyr) in [
            ("Tikhii Don", "Тихий Дон"),
            ("Poliarnyi", "Полярный"),
            ("Opasnyj", "Опасный"),
            ("Ayda", "Айда"),
            ("Sinyaya", "Синяя"),
            ("Bolshaya", "Болшая"),
            ("Ekipazh", "Экипаж"),
            ("Shchit", "Щит"),
            ("Vasilii", "Василий"),
            ("Novye", "Новые"),
            ("Zhenshchina", "Женщина"),
            ("Chernozem", "Чернозем"),
            ("Liubov i golubi", "Любов и голуби"),
        ] {
            assert_eq!(to_cyrillic(lat), cyr, "{lat}");
        }
    }

    #[test]
    fn russian_or_not() {
        for t in ["Tikhii Don", "Poliarnyi", "Opasnyj", "Deviataya planeta", "Ekipazh", "Zhenshchina", "Sinyaya ptitsa"] {
            assert!(looks_russian(t), "{t}");
        }
        for t in ["Braveheart", "Top Gun", "Brothers", "Street Fighter", "Pulp Fiction", "Overlord", "Полярный", "The Office"] {
            assert!(!looks_russian(t), "{t}");
        }
    }

    #[test]
    fn query_variants() {
        assert_eq!(queries("Tikhii Don"), vec!["Tikhii Don", "Тихий Дон"]);
        // «-iy» — и «ий», и «ый»
        assert_eq!(queries("Opasniy"), vec!["Opasniy", "Опасний", "Опасный"]);
        assert_eq!(queries("Sinyi"), vec!["Sinyi", "Синый", "Синий"]);
        assert_eq!(queries("Velikiy"), vec!["Velikiy", "Великий"], "после к — только «ий»");
        assert_eq!(queries("Ayda!"), vec!["Ayda!", "Айда!"]);
        assert_eq!(queries("Ирония судьбы Irony of Fate"), vec!["Ирония судьбы", "Irony of Fate"]);
        assert_eq!(queries("Ликвидация"), vec!["Ликвидация"]);
        assert!(queries("1").is_empty());
        // «x» сам по себе не запрос, но его транслит «кс» — уже две буквы
        assert_eq!(queries("x"), vec!["кс"]);
    }
}
