/// Для сравнения названий: без регистра, ё = е и э = е, без знаков препинания. Кинопоиск пишет «Эрик», в имени папки —
/// «Ерик»: без «э = е» точного совпадения не было бы, и автопоиск брал бы посторонний фильм.
pub fn norm(n: &str) -> String {
    let s: String = n
        .to_lowercase()
        .replace(['ё', 'э'], "е")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Для названий из транслита: латиница не различает «быт» и «быть», «и» и «й», «е» и «э» —
/// сравниваем без мягкого и твёрдого знаков и с одинаковыми парами букв.
pub fn loose(n: &str) -> String {
    norm(n).chars().filter(|c| !matches!(c, 'ь' | 'ъ')).map(|c| match c { 'й' => 'и', 'э' => 'е', c => c }).collect()
}

/// Совпадает ли название фильма (рус./англ.) с одним из запросов; для запросов из транслита сравнивает мягче (`loose`).
pub fn names_match(ru: &str, en: &str, queries: &[String]) -> bool {
    let (ru, en) = (norm(ru), norm(en));
    // название пришло латиницей (имя файла) — русские варианты в запросах получены обратным транслитом
    let translit = queries.iter().any(|q| q.chars().any(|c| c.is_ascii_alphabetic()));
    let ru_loose = loose(&ru);
    queries.iter().any(|q| {
        let n = norm(q);
        !n.is_empty() && (n == ru || n == en || (translit && !ru_loose.is_empty() && loose(q) == ru_loose))
    })
}

/// Название до подзаголовка: «Старый дом. Первая часть» → «Старый дом». Нет подзаголовка — None.
pub fn head(name: &str) -> Option<&str> {
    const SEPS: [&str; 5] = [". ", ": ", " — ", " – ", " - "];
    SEPS.iter().filter_map(|s| name.find(s)).min().map(|i| name[..i].trim()).filter(|h| !h.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_rules() {
        assert_eq!(norm("Эрик"), norm("Ерик"));
        assert_eq!(norm("Ёжик в тумане"), "ежик в тумане");
        assert_eq!(norm("Здравствуйте,я ваша тётя!"), "здравствуйте я ваша тетя");
        assert_eq!(head("Старый дом. Первая часть"), Some("Старый дом"));
        assert_eq!(head("Брат"), None);
    }

    #[test]
    fn loose_ignores_signs_and_paired_letters() {
        assert_eq!(loose("Быт"), loose("Быть"));
        assert_eq!(loose("Крайний"), loose("Краинии"));
        assert_eq!(loose("Эрик"), "ерик");
    }

    #[test]
    fn names_match_exact_ru_and_en() {
        let q = |s: &str| vec![s.to_string()];
        assert!(names_match("Брат", "Brother", &q("брат")));
        assert!(names_match("Брат", "Brother", &q("Brother!")));
        assert!(!names_match("Брат", "Brother", &q("Брат 2")));
        assert!(!names_match("", "", &q("Брат")));
    }

    #[test]
    fn names_match_translit_is_loose() {
        // запросы из имени файла: как есть и обратный транслит; «Быт» ≠ «Быть» только мягким знаком
        let queries = crate::kp::translit::queries("Byt");
        assert!(names_match("Быть", "", &queries));
        // без латиницы в запросах «loose» не работает: русское название — только точное
        assert!(!names_match("Быть", "", &["Быт".to_string()]));
    }
}
