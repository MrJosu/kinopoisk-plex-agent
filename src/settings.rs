//! Настройки со страницы: файл `settings.json` в папке данных. Значения оттуда главнее переменных окружения
//! (те остаются значениями по умолчанию). Ключи Кинопоиска и хеш пароля в `Debug` и в тексты ошибок не попадают.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::config::{Config, PersonPhotos};

/// Ключ Кинопоиска. В прежних файлах настроек были и другие поля: они читаются без ошибки,
/// игнорируются и при следующем сохранении исчезают.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Keys {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Cards {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_ratings: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreign_original: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person_photos: Option<PersonPhotos>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exact_dates: Option<bool>,
    /// «Фото из TMDB, где они есть»; переменной окружения для неё нет, по умолчанию включено.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmdb_photos: Option<bool>,
    /// «Обрезка по лицу»; переменной окружения для неё нет, по умолчанию включено.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub face_crop: Option<bool>,
    /// «Фоны и обложки из TMDB»; переменной окружения нет, по умолчанию включено.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmdb_art: Option<bool>,
    /// «Кадр вместо фона»; переменной окружения нет, по умолчанию включено.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kp_stills: Option<bool>,
    /// «Карточки из TMDB для новинок»; переменной окружения нет, по умолчанию включено.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmdb_cards: Option<bool>,
}

/// Пользователь страницы и хеш его пароля.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthRecord {
    pub user: String,
    pub hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub keys: Keys,
    pub cards: Cards,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthRecord>,
    pub hidden: Vec<String>,
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keys").field("primary", &self.primary.is_some()).finish()
    }
}

impl fmt::Debug for AuthRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthRecord").field("user", &self.user).finish_non_exhaustive()
    }
}

/// Пустая или из одних пробелов строка — «нет значения»; остальное без пробелов по краям.
fn clean(v: &mut Option<String>) {
    if let Some(s) = v {
        let t = s.trim();
        if t.is_empty() {
            *v = None;
        } else if t.len() != s.len() {
            *v = Some(t.to_string());
        }
    }
}

impl Settings {
    fn normalize(&mut self) {
        clean(&mut self.keys.primary);
    }
}

/// Действующие значения: страничные, а где их нет — из переменных окружения.
#[derive(Clone)]
pub struct Effective {
    pub primary_key: Option<String>,
    pub primary_from_page: bool,
    pub summary_ratings: bool,
    pub foreign_original: bool,
    pub person_photos: PersonPhotos,
    pub exact_dates: bool,
    /// Брать фото людей из TMDB, где они есть (действует, только если задан ключ TMDB).
    pub tmdb_photos: bool,
    /// Обрезать фото актёров по лицу (действует только в режиме «лицо крупнее» со встроенным шаблоном).
    pub face_crop: bool,
    /// Брать фон и обложку из TMDB, когда на Кинопоиске их нет (действует, только если задан ключ TMDB).
    pub tmdb_art: bool,
    /// Ставить первый кадр Кинопоиска, когда фона нет нигде.
    pub kp_stills: bool,
    /// Собирать карточку из TMDB, если на Кинопоиске названия нет (действует, только если задан ключ TMDB).
    pub tmdb_cards: bool,
}

impl fmt::Debug for Effective {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Effective")
            .field("primary_key", &self.primary_key.is_some())
            .field("primary_from_page", &self.primary_from_page)
            .field("summary_ratings", &self.summary_ratings)
            .field("foreign_original", &self.foreign_original)
            .field("person_photos", &self.person_photos)
            .field("exact_dates", &self.exact_dates)
            .field("tmdb_photos", &self.tmdb_photos)
            .field("face_crop", &self.face_crop)
            .field("tmdb_art", &self.tmdb_art)
            .field("kp_stills", &self.kp_stills)
            .field("tmdb_cards", &self.tmdb_cards)
            .finish()
    }
}

/// Предупреждения при запуске: как у `Config`, но «ключ не задан» — только если нет ключа среди действующих
/// (со страницы или из переменных).
pub fn startup_warnings(cfg: &Config, eff: &Effective) -> Vec<String> {
    let mut warnings = cfg.startup_warnings();
    if eff.primary_key.is_some() {
        if let Some(reason) = cfg.no_key_reason() {
            warnings.retain(|w| *w != reason);
        }
    }
    // ключ со страницы главнее негодного ключа из переменных: напоминать о нём незачем
    if eff.primary_from_page {
        warnings.retain(|w| !w.contains(crate::config::KEY_JUNK));
    }
    warnings
}

/// Настройки в памяти; каждое изменение сразу пишется в файл.
pub struct SettingsStore {
    path: Option<PathBuf>,
    /// Файл не прочитать и не отложить: настройки только в памяти, сохранение отказывает (файл не затирается).
    locked: Option<String>,
    /// Что случилось с файлом при открытии (негодный файл, отложен или нет); `None` — всё в порядке.
    notice: Option<String>,
    /// Негодный файл отложен в `.bad`, настройки начаты заново.
    aside: bool,
    inner: Mutex<Settings>,
}

impl SettingsStore {
    /// `path` — файл настроек; `None` — только память (тесты и неписаемая папка данных). Негодный файл откладывается
    /// в `<файл>.bad` (прежний `.bad` заменяется), настройки начинаются пустыми, предупреждение — во втором значении.
    pub fn open(path: Option<PathBuf>) -> (SettingsStore, Option<String>) {
        let mut warning = None;
        let mut locked = None;
        let mut aside = false;
        let mut settings = Settings::default();
        if let Some(p) = &path {
            // байты, а не текст: оборванный посреди символа файл — такая же негодность, как негодный JSON
            match std::fs::read(p) {
                Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
                    Ok(s) => settings = s,
                    Err(_) => match set_aside(p) {
                        Ok(text) => {
                            warning = Some(text);
                            aside = true;
                        }
                        Err(text) => {
                            warning = Some(text.clone());
                            locked = Some(text);
                        }
                    },
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    // не прочитать (права, сбой диска): откладываем; не вышло — не пишем поверх
                    let note = format!("не удалось прочитать файл настроек {}: {e}", p.display());
                    match set_aside(p) {
                        Ok(text) => {
                            warning = Some(format!("{note}; {text}"));
                            aside = true;
                        }
                        Err(_) => {
                            let text = format!("{note}; файл нельзя ни прочитать, ни заменить, настройки хранятся только в памяти");
                            warning = Some(text.clone());
                            locked = Some(text);
                        }
                    }
                }
            }
        }
        settings.normalize();
        (SettingsStore { path, locked, notice: warning.clone(), aside, inner: Mutex::new(settings) }, warning)
    }

    /// Что случилось с файлом настроек при открытии: тот же текст, что вернул `open`; файл в порядке — `None`.
    pub fn notice(&self) -> Option<String> {
        self.notice.clone()
    }

    /// Негодный файл настроек был отложен в `.bad`, а настройки начаты заново.
    pub fn was_set_aside(&self) -> bool {
        self.aside
    }

    /// Замок, который переживает сбой другого потока: настройки читает каждый запрос Plex.
    fn lock(&self) -> MutexGuard<'_, Settings> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn get(&self) -> Settings {
        self.lock().clone()
    }

    /// Меняет настройки и сохраняет файл. Память меняется всегда; не вышло записать — текст ошибки словами.
    pub fn update(&self, change: impl FnOnce(&mut Settings)) -> Result<(), String> {
        let mut guard = self.lock();
        change(&mut guard);
        guard.normalize();
        match (&self.path, &self.locked) {
            (Some(_), Some(why)) => Err(format!("настройки не сохранены: {why}")),
            (Some(path), None) => write_atomic(path, &guard),
            (None, _) => Ok(()),
        }
    }

    pub fn effective(&self, cfg: &Config) -> Effective {
        // нужные поля читаются под замком: весь `Settings` (до 500 скрытых ключей) на каждый запрос Plex не копируется
        let s = self.lock();
        Effective {
            primary_from_page: s.keys.primary.is_some(),
            primary_key: s.keys.primary.clone().or_else(|| cfg.api_key.clone()),
            summary_ratings: s.cards.summary_ratings.unwrap_or(cfg.summary_ratings),
            foreign_original: s.cards.foreign_original.unwrap_or(cfg.foreign_original),
            person_photos: s.cards.person_photos.unwrap_or(cfg.person_photos),
            exact_dates: s.cards.exact_dates.unwrap_or(cfg.exact_dates),
            tmdb_photos: s.cards.tmdb_photos.unwrap_or(true),
            face_crop: s.cards.face_crop.unwrap_or(true),
            tmdb_art: s.cards.tmdb_art.unwrap_or(true),
            kp_stills: s.cards.kp_stills.unwrap_or(true),
            tmdb_cards: s.cards.tmdb_cards.unwrap_or(true),
        }
    }
}

/// Файл с этим именем и добавкой в конец: `settings.json` → `settings.json.bad`.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Откладывает файл в `.bad`: `Ok` — сообщение об этом, `Err` — сообщение, что не вышло.
fn set_aside(path: &Path) -> Result<String, String> {
    // прежний `.bad` заменяет само переименование; не вышло — старая копия остаётся на месте
    let bad = sibling(path, ".bad");
    match std::fs::rename(path, &bad) {
        Ok(()) => Ok(format!("файл настроек {} не разобрался; он отложен в {}, настройки начаты заново", path.display(), bad.display())),
        Err(e) => Err(format!("файл настроек {} не разобрался и не отложен ({e}); настройки хранятся только в памяти", path.display())),
    }
}

/// Пишет во временный файл рядом, сбрасывает на диск и переименовывает поверх настоящего.
fn write_atomic(path: &Path, settings: &Settings) -> Result<(), String> {
    use std::io::Write;
    let text = serde_json::to_string_pretty(settings).map_err(|e| format!("настройки не записаны: {e}"))?;
    let tmp = sibling(path, ".tmp");
    let fail = |e: std::io::Error| {
        let _ = std::fs::remove_file(&tmp);
        format!("настройки не записаны в {}: {e}", path.display())
    };
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp).map_err(fail)?;
    file.write_all(text.as_bytes()).and_then(|_| file.flush()).and_then(|_| file.sync_all()).map_err(fail)?;
    drop(file);
    std::fs::rename(&tmp, path).map_err(fail)
}
