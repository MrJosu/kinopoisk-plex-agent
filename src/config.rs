use std::path::PathBuf;

/// Настройки из переменных окружения.
#[derive(Clone)]
pub struct Config {
    pub api_key: Option<String>,
    pub port: u16,
    pub data_dir: PathBuf,
    pub summary_ratings: bool,
    /// `KP_EXACT_DATES=0`: не спрашивать у Кинопоиска даты выхода (на запрос меньше на каждый фильм и на сериал, у которого
    /// в списке серий нет даты первой серии); в карточке фильма остаётся только год, у сериала — дата первой серии, иначе
    /// самой ранней серии первого сезона. По умолчанию включено.
    pub exact_dates: bool,
    /// `KP_FOREIGN_TITLES=original`: зарубежное кино называть по оригиналу.
    pub foreign_original: bool,
    pub kp_base: String,
    /// `KP_PUBLIC_URL`: общедоступный адрес провайдера (без завершающего `/`); нужен только режиму `KP_PERSON_PHOTOS=own`.
    pub public_url: Option<String>,
    /// `KP_ALLOWED_HOSTS`: имена (через запятую), по которым страницу можно открывать, кроме домашних адресов и имён
    /// и хоста из `KP_PUBLIC_URL`. В списке без порта, строчными буквами. Например `kp.example.org, nas.example.net`.
    pub allowed_hosts: Vec<String>,
    /// `KP_PERSON_PHOTOS`: что отдавать в `thumb` у людей.
    pub person_photos: PersonPhotos,
    /// `KP_IMAGE_PROXY`: шаблон адреса сервиса картинок с `{url}` на месте исходного адреса.
    pub image_proxy: String,
    /// Файл из `KP_API_KEY_FILE`, если переменная задана (для объяснения, почему нет ключа).
    pub key_file: Option<PathBuf>,
    /// Ключ из переменных найден, но негоден (пробелы, не латиница): причина «нет ключа» не «файл не прочитан».
    key_rejected: bool,
    /// `KP_UI_USER` и `KP_UI_PASSWORD` (обе заданы): логин и пароль для входа на страницу.
    pub ui_login: Option<(String, String)>,
    /// Предупреждение о непишущейся папке данных; его ставит запуск после пробной записи (`data_dir_warning`).
    /// Из переменных не читается: в тестах без папки данных его нет.
    pub data_dir_warning: Option<String>,
    /// Предупреждения о негодных настройках, найденные при разборе (выводятся при запуске).
    warnings: Vec<String>,
    /// `KP_TMDB_KEY` или файл из `KP_TMDB_KEY_FILE`: ключ TMDB для фото людей (необязательно). Нет ключа — фото только
    /// с Кинопоиска, в TMDB и Викиданные запросов нет.
    pub tmdb_key: Option<String>,
    /// `KP_TMDB_BASE_URL`: адрес API TMDB (для тестов, как `KP_BASE_URL`).
    pub tmdb_base: String,
    /// `KP_WIKIDATA_URL`: адрес запросов SPARQL Викиданных (для тестов).
    pub wikidata_url: String,
}

/// Ключ и пароль в `Debug` не попадают.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("api_key", &self.api_key.is_some())
            .field("port", &self.port)
            .field("data_dir", &self.data_dir)
            .field("summary_ratings", &self.summary_ratings)
            .field("exact_dates", &self.exact_dates)
            .field("foreign_original", &self.foreign_original)
            .field("kp_base", &self.kp_base)
            .field("public_url", &self.public_url)
            .field("allowed_hosts", &self.allowed_hosts)
            .field("person_photos", &self.person_photos)
            .field("image_proxy", &self.image_proxy)
            .field("key_file", &self.key_file)
            .field("ui_login", &self.ui_login.as_ref().map(|(user, _)| user))
            .field("data_dir_warning", &self.data_dir_warning)
            .field("warnings", &self.warnings)
            .field("tmdb_key", &self.tmdb_key.is_some())
            .field("tmdb_base", &self.tmdb_base)
            .field("wikidata_url", &self.wikidata_url)
            .finish()
    }
}

/// Конец предупреждения о негодном ключе; по нему обзор находит его и убирает, когда ключ задан на странице.
pub const KEY_JUNK: &str = "не похож на ключ (в нём пробелы или не латинские знаки) и пропущен; задайте ключ заново или введите его на странице";
/// То же про ключ TMDB: на странице его не задать, а без него фото просто с Кинопоиска.
const TMDB_KEY_JUNK: &str = "не похож на ключ (в нём пробелы или не латинские знаки) и пропущен: фото людей берутся с Кинопоиска";

/// API TMDB и запросы к Викиданным по умолчанию.
pub const DEFAULT_TMDB_BASE: &str = "https://api.themoviedb.org/3";
pub const DEFAULT_WIKIDATA_URL: &str = "https://query.wikidata.org/sparql";
/// Начало адреса фото TMDB: к нему дописывается `profile_path` (`/abc.jpg`); h632 — портрет высотой 632 точки.
pub const TMDB_IMAGE_BASE: &str = "https://image.tmdb.org/t/p/h632";
/// Фон и обложка названия из TMDB: к началу дописываются `backdrop_path` и `poster_path`.
pub const TMDB_BACKDROP_BASE: &str = "https://image.tmdb.org/t/p/w1280";
pub const TMDB_POSTER_BASE: &str = "https://image.tmdb.org/t/p/w780";
/// Шаблон сервиса картинок для фото TMDB: квадрат 400×400, лицо у верхнего края. Портрет TMDB свободнее, чем у
/// Кинопоиска, поэтому его не вписывают с полями, а обрезают сверху вниз.
pub const TMDB_IMAGE_PROXY: &str = "https://wsrv.nl/?url={url}&w=400&h=460&fit=cover&a=top&output=jpg&q=85";

/// Шаблон сервиса картинок для фото с найденным лицом: сервис сначала вырезает прямоугольник вокруг лица (`cx`, `cy`,
/// `cw`, `ch` в точках исходника), потом вписывает его в квадрат 400×400 с тёмными полями по бокам.
pub const FACE_IMAGE_PROXY: &str =
    "https://wsrv.nl/?url={url}&cx={cx}&cy={cy}&cw={cw}&ch={ch}&precrop&w=400&h=400&fit=contain&cbg=202020&output=jpg&q=85";

/// Шаблон сервиса картинок по умолчанию: полотно 400×500 с портретом целиком и узкими тёмными полями по бокам.
/// Plex вырезает круг из середины — лицо выходит крупнее, а срезаются только макушка и шея.
pub const DEFAULT_IMAGE_PROXY: &str = "https://wsrv.nl/?url={url}&w=400&h=500&fit=contain&cbg=202020&output=jpg&q=85";
/// Режим `full`: квадрат 400×400, портрет целиком, поля по бокам шире.
pub const FULL_IMAGE_PROXY: &str = "https://wsrv.nl/?url={url}&w=400&h=400&fit=contain&cbg=202020&output=jpg&q=85";

/// Фото людей в `thumb`: через сервис картинок (лицо крупнее или портрет целиком), с самого провайдера или как у Кинопоиска.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PersonPhotos {
    Proxy,
    Full,
    Own,
    Original,
}

impl Config {
    /// `var` отдаёт значение переменной окружения (в тестах — подставной).
    pub fn from_env(var: impl Fn(&str) -> Option<String>) -> Config {
        let non_empty = |name: &str| var(name).filter(|v| !v.trim().is_empty());

        let mut warnings = Vec::new();
        let (api_key, key_rejected) = read_key(&non_empty, "KP_API_KEY", "KP_API_KEY_FILE", KEY_JUNK, &mut warnings);

        let summary_ratings = !matches!(
            non_empty("KP_SUMMARY_RATINGS")
                .map(|v| v.trim().to_lowercase())
                .as_deref(),
            Some("0" | "false" | "no")
        );

        let exact_dates = !matches!(
            non_empty("KP_EXACT_DATES")
                .map(|v| v.trim().to_lowercase())
                .as_deref(),
            Some("0" | "false" | "no")
        );

        let foreign_original = non_empty("KP_FOREIGN_TITLES")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("original"));

        let public_url = non_empty("KP_PUBLIC_URL").and_then(|v| normalize_public_url(v.trim()));
        if non_empty("KP_PUBLIC_URL").is_some() && public_url.is_none() {
            warnings.push(
                "KP_PUBLIC_URL должен начинаться с http:// или https:// (например https://kp.example.org); настройка не используется"
                    .to_string(),
            );
        }

        let mut allowed_hosts: Vec<String> = Vec::new();
        for entry in non_empty("KP_ALLOWED_HOSTS").iter().flat_map(|v| v.split(',')).map(str::trim).filter(|e| !e.is_empty()) {
            match host_name(entry) {
                Some(name) => allowed_hosts.push(name),
                None => warnings.push(format!(
                    "KP_ALLOWED_HOSTS: запись «{entry}» не похожа на имя хоста и пропущена (нужны имена через запятую, без звёздочек и адресов страниц)"
                )),
            }
        }

        let mut person_photos = match non_empty("KP_PERSON_PHOTOS").map(|v| v.trim().to_lowercase()).as_deref() {
            None | Some("proxy" | "fit") => PersonPhotos::Proxy,
            Some("full") => PersonPhotos::Full,
            Some("own") => PersonPhotos::Own,
            Some("original") => PersonPhotos::Original,
            Some(other) => {
                warnings.push(format!("KP_PERSON_PHOTOS={other}: неизвестное значение (proxy, full, own или original); используется proxy"));
                PersonPhotos::Proxy
            }
        };
        if person_photos == PersonPhotos::Own && public_url.is_none() {
            warnings.push(
                "KP_PERSON_PHOTOS=own требует KP_PUBLIC_URL с общедоступным адресом: Plex не забирает картинки из локальной сети"
                    .to_string(),
            );
            person_photos = PersonPhotos::Proxy;
        }

        let image_proxy = match non_empty("KP_IMAGE_PROXY").map(|v| v.trim().to_string()) {
            None => DEFAULT_IMAGE_PROXY.to_string(),
            Some(t) if t.starts_with("https://") && t.contains("{url}") => t,
            Some(_) => {
                warnings.push("KP_IMAGE_PROXY должен начинаться с https:// и содержать {url}; используется шаблон по умолчанию".to_string());
                DEFAULT_IMAGE_PROXY.to_string()
            }
        };

        let ui_user = non_empty("KP_UI_USER");
        let ui_password = non_empty("KP_UI_PASSWORD");
        let ui_login = match (ui_user, ui_password) {
            (Some(user), Some(password)) => {
                if password.chars().count() < 8 {
                    warnings.push("KP_UI_PASSWORD короче 8 знаков: вход с ним работает, но лучше взять пароль подлиннее".to_string());
                }
                Some((user.trim().to_string(), password))
            }
            (None, None) => None,
            _ => {
                warnings.push(
                    "KP_UI_USER и KP_UI_PASSWORD задаются вместе; задана только одна, поэтому логин и пароль настраиваются на странице"
                        .to_string(),
                );
                None
            }
        };

        // ключ TMDB по тем же правилам, что ключ Кинопоиска; файл задан, но ключа в нём нет — предупреждение
        let (tmdb_key, tmdb_junk) = read_key(&non_empty, "KP_TMDB_KEY", "KP_TMDB_KEY_FILE", TMDB_KEY_JUNK, &mut warnings);
        if let (None, false, Some(path)) = (&tmdb_key, tmdb_junk, non_empty("KP_TMDB_KEY_FILE")) {
            warnings.push(format!(
                "задана переменная KP_TMDB_KEY_FILE ({}), но файл не удалось прочитать или он пуст: фото людей берутся с Кинопоиска",
                path.trim()
            ));
        }
        let url_or = |name: &str, default: &str| {
            non_empty(name).map(|u| u.trim().trim_end_matches('/').to_string()).unwrap_or_else(|| default.to_string())
        };

        Config {
            tmdb_key,
            tmdb_base: url_or("KP_TMDB_BASE_URL", DEFAULT_TMDB_BASE),
            wikidata_url: url_or("KP_WIKIDATA_URL", DEFAULT_WIKIDATA_URL),
            ui_login,
            data_dir_warning: None,
            public_url,
            allowed_hosts,
            person_photos,
            image_proxy,
            warnings,
            api_key,
            key_rejected,
            key_file: non_empty("KP_API_KEY_FILE").map(|p| PathBuf::from(p.trim())),
            foreign_original,
            port: non_empty("KP_PORT")
                .and_then(|p| p.trim().parse().ok())
                .unwrap_or(8485),
            data_dir: non_empty("KP_DATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/config")),
            summary_ratings,
            exact_dates,
            kp_base: non_empty("KP_BASE_URL")
                .map(|u| u.trim().trim_end_matches('/').to_string())
                .unwrap_or_else(|| "https://kinopoiskapiunofficial.tech".to_string()),
        }
    }
}

/// Ключ из переменной `var`, а если её нет или ключ в ней негоден — из файла, путь к которому в `file_var`. Ключ —
/// печатные латинские знаки без пробелов; заготовка вроде «вставьте-ключ» ключом не считается: она пропускается с
/// предупреждением (`… {junk}`), само значение не выводится. Второе значение — ключ нашёлся, но негоден.
fn read_key(
    non_empty: &impl Fn(&str) -> Option<String>,
    var: &str,
    file_var: &str,
    junk: &str,
    warnings: &mut Vec<String>,
) -> (Option<String>, bool) {
    let mut rejected = false;
    if let Some(k) = non_empty(var).map(|k| k.trim().to_string()) {
        if k.bytes().all(|b| b.is_ascii_graphic()) {
            return (Some(k), false);
        }
        rejected = true;
        warnings.push(format!("{var} {junk}"));
    }
    let from_file = non_empty(file_var).and_then(|path| {
        let text = std::fs::read_to_string(path.trim()).ok()?;
        // файл из Блокнота может начинаться с метки порядка байтов
        let key = text.trim_start_matches('\u{feff}').trim().to_string();
        (!key.is_empty()).then_some(key)
    });
    match from_file {
        Some(k) if k.bytes().all(|b| b.is_ascii_graphic()) => (Some(k), rejected),
        Some(_) => {
            warnings.push(format!("Ключ в файле из {file_var} {junk}"));
            (None, true)
        }
        None => (None, rejected),
    }
}

/// Подсказка, когда папка данных или кэша не создаётся и не пишется.
pub const PERMISSIONS_HINT: &str = "Дайте пользователю контейнера (99:100) права на папку или используйте том Docker";

/// Пробная запись в папку данных: пишет и удаляет маленький временный файл. Не удалась — текст предупреждения
/// (папка при этом не нужна для работы: программа продолжает, но настройки, журнал и кэш не сохраняются).
pub fn data_dir_warning(dir: &std::path::Path) -> Option<String> {
    use std::io::Write;
    // имя каждый раз новое: в контейнере pid всегда 1, и остатки прежних запусков не должны мешать
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let probe = dir.join(format!(".kp-write-test-{}-{nanos}", std::process::id()));
    let written = std::fs::OpenOptions::new().write(true).create_new(true).open(&probe).and_then(|mut f| f.write_all(b"kp-provider")).is_ok();
    // убирается всегда (файл мог создаться, а запись не удаться); «уже нет» — не беда
    let removed = match std::fs::remove_file(&probe) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    (!(written && removed)).then(|| {
        format!("Папка данных {} не пишется: настройки, журнал и кэш не сохраняются. {PERMISSIONS_HINT}", dir.display())
    })
}

/// Имя хоста из значения вида `Host` или из адреса: без схемы, пути и порта, без скобок IPv6, строчными буквами,
/// без точки в конце. Пусто или в имени есть что-то кроме букв, цифр, `-`, `_`, `.`, `:` — `None`. Скобки и порт разбираются так же, как в заголовке `Host`.
pub fn host_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let raw = raw.split(['/', '?', '#']).next().unwrap_or("");
    let name = if let Some(inner) = raw.strip_prefix('[') {
        // [IPv6] или [IPv6]:порт
        let (addr, rest) = inner.split_once(']')?;
        if !(rest.is_empty() || rest.starts_with(':')) {
            return None;
        }
        addr
    } else if raw.parse::<std::net::Ipv6Addr>().is_ok() {
        // IPv6 без скобок: двоеточия — часть адреса, порта нет
        raw
    } else {
        match raw.rsplit_once(':') {
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
            Some(_) => return None,
            None => raw,
        }
    };
    let name = name.trim_end_matches('.').to_lowercase();
    let clean = name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'));
    (!name.is_empty() && clean).then_some(name)
}

/// Адрес для ссылок: только `http://` или `https://`, без завершающего `/`; иначе `None`.
fn normalize_public_url(v: &str) -> Option<String> {
    let rest = v.strip_prefix("http://").or_else(|| v.strip_prefix("https://"))?;
    let v = v.trim_end_matches('/');
    (!rest.trim_end_matches('/').is_empty() && !v.chars().any(char::is_whitespace)).then(|| v.to_string())
}

impl Config {
    /// Все предупреждения при запуске: первым — про папку данных, затем про ключ, затем про негодные настройки. Ключ и содержимое файла не упоминаются.
    pub fn startup_warnings(&self) -> Vec<String> {
        self.data_dir_warning.iter().cloned().chain(self.no_key_reason()).chain(self.warnings.iter().cloned()).collect()
    }

    /// Почему нет ключа (для предупреждения при запуске); `None`, если ключ есть. Сам ключ и содержимое файла не упоминаются.
    pub fn no_key_reason(&self) -> Option<String> {
        if self.api_key.is_some() {
            return None;
        }
        if self.key_rejected {
            return Some("ключ из переменных не подошёл (см. предупреждение ниже)".to_string());
        }
        Some(match &self.key_file {
            Some(path) => format!(
                "задана переменная KP_API_KEY_FILE ({}), но файл не удалось прочитать или он пуст",
                path.display()
            ),
            None => "ключ Кинопоиска не задан (KP_API_KEY или KP_API_KEY_FILE) — или задайте ключ на странице: Настройки → Ключ Кинопоиска".to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let c = Config::from_env(|_| None);
        assert_eq!(c.port, 8485);
        assert_eq!(c.data_dir, PathBuf::from("/config"));
        assert!(c.summary_ratings);
        assert_eq!(c.api_key, None);
        assert_eq!(c.kp_base, "https://kinopoiskapiunofficial.tech");
    }

    #[test]
    fn key_from_file_and_flags() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("k");
        std::fs::write(&f, "  abc123\n").unwrap();
        let p = f.to_string_lossy().to_string();
        let c = Config::from_env(|k| match k {
            "KP_API_KEY_FILE" => Some(p.clone()),
            "KP_SUMMARY_RATINGS" => Some("0".into()),
            _ => None,
        });
        assert_eq!(c.api_key.as_deref(), Some("abc123"));
        assert!(!c.summary_ratings);
    }

    #[test]
    fn foreign_titles_setting() {
        let with = |v: Option<&str>| Config::from_env(|k| (k == "KP_FOREIGN_TITLES").then(|| v.map(String::from)).flatten());
        assert!(with(Some("original")).foreign_original);
        assert!(with(Some(" Original ")).foreign_original);
        assert!(!with(Some("ru")).foreign_original);
        assert!(!with(Some("")).foreign_original);
        assert!(!with(None).foreign_original);
    }

    #[test]
    fn public_url_setting() {
        let with = |name: &'static str, v: &'static str| Config::from_env(move |k| (k == name).then(|| v.to_string()));
        assert_eq!(with("KP_PUBLIC_URL", " http://10.0.0.78:7485/ ").public_url.as_deref(), Some("http://10.0.0.78:7485"));
        assert_eq!(with("KP_PUBLIC_URL", "https://kp.example.com").public_url.as_deref(), Some("https://kp.example.com"));
        assert_eq!(with("KP_PUBLIC_URL", "10.0.0.78:7485").public_url, None);
        assert_eq!(with("KP_PUBLIC_URL", "ftp://x").public_url, None);
        assert_eq!(with("KP_PUBLIC_URL", "http://").public_url, None);
        assert_eq!(Config::from_env(|_| None).public_url, None);
        assert_eq!(Config::from_env(|_| None).startup_warnings().len(), 1, "только про ключ");
        let w = Config::from_env(|k| (k == "KP_PUBLIC_URL").then(|| "10.0.0.78".to_string())).startup_warnings();
        assert!(w.iter().any(|t| t.contains("KP_PUBLIC_URL должен начинаться с http://")), "{w:?}");
        let w = Config::from_env(|k| (k == "KP_PUBLIC_URL").then(|| "http://a:1".to_string())).startup_warnings();
        assert!(!w.iter().any(|t| t.contains("KP_PUBLIC_URL")), "{w:?}");
    }

    #[test]
    fn person_photo_modes() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            Config::from_env(move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()))
        };
        let warnings = |c: &Config| c.warnings.clone();
        // нет переменной, «fit» (прежнее имя), «proxy» — Proxy, без предупреждений
        for c in [env(&[]), env(&[("KP_PERSON_PHOTOS", "fit")]), env(&[("KP_PERSON_PHOTOS", " Proxy ")])] {
            assert_eq!(c.person_photos, PersonPhotos::Proxy);
            assert!(warnings(&c).is_empty());
        }
        assert_eq!(env(&[("KP_PERSON_PHOTOS", " Original ")]).person_photos, PersonPhotos::Original);
        assert_eq!(env(&[("KP_PERSON_PHOTOS", "Full")]).person_photos, PersonPhotos::Full);
        assert!(DEFAULT_IMAGE_PROXY.contains("&w=400&h=500&") && FULL_IMAGE_PROXY.contains("&w=400&h=400&"));
        let c = env(&[("KP_PERSON_PHOTOS", "OWN"), ("KP_PUBLIC_URL", "https://kp.example.org/")]);
        assert_eq!(c.person_photos, PersonPhotos::Own);
        assert_eq!(c.public_url.as_deref(), Some("https://kp.example.org"));
        assert!(warnings(&c).is_empty());

        let c = env(&[("KP_PERSON_PHOTOS", "own")]);
        assert_eq!(c.person_photos, PersonPhotos::Proxy);
        assert_eq!(
            warnings(&c),
            ["KP_PERSON_PHOTOS=own требует KP_PUBLIC_URL с общедоступным адресом: Plex не забирает картинки из локальной сети"]
        );
        // «own» с негодным адресом — тоже без адреса
        let c = env(&[("KP_PERSON_PHOTOS", "own"), ("KP_PUBLIC_URL", "10.0.0.78")]);
        assert_eq!(c.person_photos, PersonPhotos::Proxy);
        assert_eq!(warnings(&c).len(), 2);

        let c = env(&[("KP_PERSON_PHOTOS", "чушь")]);
        assert_eq!(c.person_photos, PersonPhotos::Proxy);
        assert_eq!(warnings(&c), ["KP_PERSON_PHOTOS=чушь: неизвестное значение (proxy, full, own или original); используется proxy"]);

        // шаблон сервиса картинок
        assert_eq!(env(&[]).image_proxy, DEFAULT_IMAGE_PROXY);
        let bad = "KP_IMAGE_PROXY должен начинаться с https:// и содержать {url}; используется шаблон по умолчанию";
        for t in ["http://x/?u={url}", "https://x/?u=", "ftp://x/{url}"] {
            let c = Config::from_env(move |k| (k == "KP_IMAGE_PROXY").then(|| t.to_string()));
            assert_eq!(c.image_proxy, DEFAULT_IMAGE_PROXY, "{t}");
            assert_eq!(warnings(&c), [bad], "{t}");
        }
        let c = env(&[("KP_IMAGE_PROXY", "https://img.example/?u={url}")]);
        assert_eq!(c.image_proxy, "https://img.example/?u={url}");
        assert!(warnings(&c).is_empty());
    }

    #[test]
    fn ui_login_needs_both_variables() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            Config::from_env(move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()))
        };
        let both = env(&[("KP_UI_USER", " хозяин "), ("KP_UI_PASSWORD", "секрет-пароль")]);
        assert_eq!(both.ui_login, Some(("хозяин".to_string(), "секрет-пароль".to_string())));
        assert!(!both.startup_warnings().iter().any(|w| w.contains("KP_UI")));
        assert!(!format!("{both:?}").contains("секрет-пароль"), "пароля нет в Debug");
        let short = env(&[("KP_UI_USER", "хозяин"), ("KP_UI_PASSWORD", "коротко")]);
        assert!(short.ui_login.is_some(), "короткий пароль всё равно работает");
        let w = short.startup_warnings();
        assert!(w.iter().any(|t| t.contains("KP_UI_PASSWORD короче 8 знаков")), "{w:?}");
        assert!(!w.iter().any(|t| t.contains("коротко")), "пароля в предупреждении нет");
        assert!(!both.startup_warnings().iter().any(|t| t.contains("короче")));
        assert_eq!(env(&[]).ui_login, None);
        assert!(!env(&[]).startup_warnings().iter().any(|w| w.contains("KP_UI")));
        for one in [env(&[("KP_UI_USER", "хозяин")]), env(&[("KP_UI_PASSWORD", "секрет-пароль")]), env(&[("KP_UI_USER", "хозяин"), ("KP_UI_PASSWORD", "  ")])] {
            assert_eq!(one.ui_login, None);
            let w = one.startup_warnings();
            assert!(w.iter().any(|t| t.contains("KP_UI_USER и KP_UI_PASSWORD")), "{w:?}");
            assert!(!w.iter().any(|t| t.contains("секрет-пароль")));
        }
    }

    #[test]
    fn placeholder_or_spaced_key_is_ignored_with_warning() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("k");
        let path = file.to_string_lossy().to_string();
        for bad in ["вставьте-ключ", "ключ с пробелом", "abc def", "abc\tdef", "abc\u{a0}def"] {
            let c = Config::from_env(|k| (k == "KP_API_KEY").then(|| bad.to_string()));
            assert_eq!(c.api_key, None, "{bad}");
            let w = c.startup_warnings();
            assert!(w.iter().any(|t| t.contains("KP_API_KEY не похож на ключ")), "{w:?}");
            assert!(!w.iter().any(|t| t.contains(bad)), "значение не выводится: {w:?}");
            std::fs::write(&file, format!("{bad}\n")).unwrap();
            let c = Config::from_env(|k| (k == "KP_API_KEY_FILE").then(|| path.clone()));
            assert_eq!(c.api_key, None, "файл: {bad}");
            assert!(c.startup_warnings().iter().any(|t| t.contains("не похож на ключ")));
        }
        let c = Config::from_env(|k| (k == "KP_API_KEY").then(|| " abc-123_XYZ.q ".to_string()));
        assert_eq!(c.api_key.as_deref(), Some("abc-123_XYZ.q"));
        assert!(!c.startup_warnings().iter().any(|t| t.contains("не похож")));
        std::fs::write(&file, "good-key-1\n").unwrap();
        let c = Config::from_env(|k| (k == "KP_API_KEY_FILE").then(|| path.clone()));
        assert_eq!(c.api_key.as_deref(), Some("good-key-1"));
    }

    #[test]
    fn rejected_key_names_its_source_and_falls_through_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("k");
        let path = file.to_string_lossy().to_string();
        let env = |pairs: Vec<(&'static str, String)>| {
            Config::from_env(move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone()))
        };
        // негодный KP_API_KEY + годный файл: берётся файл; предупреждение называет KP_API_KEY, значения в нём нет
        std::fs::write(&file, "file-key-1\n").unwrap();
        let c = env(vec![("KP_API_KEY", "вставьте-ключ".into()), ("KP_API_KEY_FILE", path.clone())]);
        assert_eq!(c.api_key.as_deref(), Some("file-key-1"));
        let w = c.startup_warnings();
        assert!(w.iter().any(|t| t.starts_with("KP_API_KEY не похож на ключ")), "{w:?}");
        assert!(!w.iter().any(|t| t.contains("вставьте")), "{w:?}");
        // негоден файл: предупреждение называет файл, причина «нет ключа» не врёт про нечитаемый файл
        std::fs::write(&file, "два слова\n").unwrap();
        let c = env(vec![("KP_API_KEY_FILE", path.clone())]);
        assert_eq!(c.api_key, None);
        let w = c.startup_warnings();
        assert!(w.iter().any(|t| t.contains("файле из KP_API_KEY_FILE не похож на ключ")), "{w:?}");
        assert!(!w.iter().any(|t| t.contains("не удалось прочитать")), "{w:?}");
        assert!(!w.iter().any(|t| t.contains("два слова")), "{w:?}");
        // оба негодны: два предупреждения
        let c = env(vec![("KP_API_KEY", "a b".into()), ("KP_API_KEY_FILE", path.clone())]);
        assert_eq!(c.api_key, None);
        assert_eq!(c.startup_warnings().iter().filter(|t| t.contains("не похож на ключ")).count(), 2);
        // метка порядка байтов в начале файла (Блокнот) не мешает
        std::fs::write(&file, "\u{feff}bom-key-2\n").unwrap();
        let c = env(vec![("KP_API_KEY_FILE", path)]);
        assert_eq!(c.api_key.as_deref(), Some("bom-key-2"));
        assert!(c.startup_warnings().iter().all(|t| !t.contains("не похож")));
    }

    #[test]
    fn tmdb_key_is_read_like_the_kinopoisk_key_and_never_shown() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tmdb");
        let path = file.to_string_lossy().to_string();
        let env = |pairs: Vec<(&'static str, String)>| {
            Config::from_env(move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone()))
        };
        // по умолчанию ключа нет, адреса — настоящие, предупреждений про TMDB нет
        let c = env(vec![]);
        assert_eq!(c.tmdb_key, None);
        assert_eq!((c.tmdb_base.as_str(), c.wikidata_url.as_str()), (DEFAULT_TMDB_BASE, DEFAULT_WIKIDATA_URL));
        assert!(!c.startup_warnings().iter().any(|w| w.contains("TMDB")));
        // из переменной: без пробелов по краям; пустая — нет ключа
        let c = env(vec![("KP_TMDB_KEY", "  tmdb-secret-0042 \n".into())]);
        assert_eq!(c.tmdb_key.as_deref(), Some("tmdb-secret-0042"));
        assert!(!format!("{c:?}").contains("tmdb-secret-0042"), "ключа TMDB нет в Debug");
        assert_eq!(env(vec![("KP_TMDB_KEY", "   ".into())]).tmdb_key, None);
        // из файла (с меткой порядка байтов)
        std::fs::write(&file, "\u{feff}tmdb-file-0043\n").unwrap();
        let c = env(vec![("KP_TMDB_KEY_FILE", path.clone())]);
        assert_eq!(c.tmdb_key.as_deref(), Some("tmdb-file-0043"));
        assert!(!format!("{c:?}").contains("tmdb-file-0043"));
        // негодный — пропущен с предупреждением без значения; ключ Кинопоиска это не трогает
        let c = env(vec![("KP_TMDB_KEY", "вставьте ключ".into()), ("KP_API_KEY", "kp-key-1".into())]);
        assert_eq!(c.tmdb_key, None);
        assert_eq!(c.api_key.as_deref(), Some("kp-key-1"));
        let w = c.startup_warnings();
        assert!(w.iter().any(|t| t.starts_with("KP_TMDB_KEY не похож на ключ") && t.contains("с Кинопоиска")), "{w:?}");
        assert!(!w.iter().any(|t| t.contains("вставьте")), "{w:?}");
        // файл задан, но его нет
        let missing = dir.path().join("нет-такого").to_string_lossy().to_string();
        let w = env(vec![("KP_TMDB_KEY_FILE", missing)]).startup_warnings();
        assert!(w.iter().any(|t| t.contains("KP_TMDB_KEY_FILE") && t.contains("не удалось прочитать")), "{w:?}");
        // адреса для тестов: без завершающего `/`
        let c = env(vec![("KP_TMDB_BASE_URL", "http://127.0.0.1:9/3/".into()), ("KP_WIKIDATA_URL", " http://127.0.0.1:9/sparql ".into())]);
        assert_eq!((c.tmdb_base.as_str(), c.wikidata_url.as_str()), ("http://127.0.0.1:9/3", "http://127.0.0.1:9/sparql"));
    }

    #[test]
    fn explains_why_there_is_no_key() {
        let env = |pairs: Vec<(&'static str, String)>| {
            Config::from_env(move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone()))
        };
        // ничего не задано
        let reason = env(vec![]).no_key_reason().unwrap();
        assert!(reason.contains("не задан"), "{reason}");

        let dir = tempfile::tempdir().unwrap();
        // файла нет
        let missing = dir.path().join("нет-такого").to_string_lossy().to_string();
        let reason = env(vec![("KP_API_KEY_FILE", missing)]).no_key_reason().unwrap();
        assert!(reason.contains("KP_API_KEY_FILE") && reason.contains("не удалось прочитать или он пуст"), "{reason}");

        // файл пуст
        let empty = dir.path().join("empty");
        std::fs::write(&empty, " \n").unwrap();
        let reason = env(vec![("KP_API_KEY_FILE", empty.to_string_lossy().to_string())]).no_key_reason().unwrap();
        assert!(reason.contains("KP_API_KEY_FILE"), "{reason}");

        // ключ есть — причины нет; содержимое файла в причину не попадает
        let good = dir.path().join("good");
        std::fs::write(&good, "sekret-777").unwrap();
        let c = env(vec![("KP_API_KEY_FILE", good.to_string_lossy().to_string())]);
        assert_eq!(c.no_key_reason(), None);
        let c = env(vec![("KP_API_KEY", "  ".into()), ("KP_API_KEY_FILE", dir.path().to_string_lossy().to_string())]);
        assert!(!c.no_key_reason().unwrap().contains("sekret"));
    }
}
