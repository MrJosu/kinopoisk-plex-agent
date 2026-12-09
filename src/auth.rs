//! Вход на страницу: логин и пароль, сессии в памяти, пауза после неудачных попыток.
//! Пока владелец не задал свои логин и пароль (и они не заданы переменными контейнера), входят как `admin` / `admin`;
//! страница просит это сменить, а пустой файл `reset-login` в папке данных возвращает вход к этому состоянию.
//! Пароль хранится только хешем Argon2id (строка PHC); ни пароль, ни хеш не попадают в `Debug` и в тексты ошибок.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};

use crate::settings::{AuthRecord, SettingsStore};

/// Имя cookie с сессией.
pub const COOKIE_NAME: &str = "kp_session";
/// Срок жизни сессии по умолчанию.
pub const SESSION_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Не больше стольких живых сессий; самая старая вытесняется.
pub const MAX_SESSIONS: usize = 50;
/// Столько неудачных входов подряд включают паузу.
pub const MAX_FAILURES: u32 = 5;
/// Пауза после `MAX_FAILURES` неудач.
pub const PAUSE: Duration = Duration::from_secs(60);
/// Столько адресов с неудачами помнится; самая давняя запись вытесняется.
pub const MAX_CLIENTS: usize = 1000;
/// Ключ для запросов, у которых адреса нет: все они делят одну корзину.
pub const UNKNOWN_CLIENT: &str = "неизвестный";
/// Логин и пароль, с которыми вход начинает жизнь.
pub const DEFAULT_USER: &str = "admin";
pub const DEFAULT_PASSWORD: &str = "admin";
/// Файлы, по которым вход сбрасывается: пустой файл с любым из двух имён в папке данных.
pub const RESET_FILES: [&str; 2] = ["reset-login", "reset-login.txt"];
/// Не чаще раза в столько смотрим, лежит ли файл сброса: опрашивающая страница входа не должна долбить диск.
pub const RESET_LOOK_GAP: Duration = Duration::from_secs(1);
/// Не чаще раза в столько пишем в stderr, что файл сброса не удалился.
const RESET_WARN_GAP: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    BadCredentials,
    /// Сколько ещё ждать.
    TooManyAttempts(Duration),
    WeakPassword,
    /// Новый пароль — тот самый `admin`, с которым вход начинает жизнь.
    DefaultPassword,
    /// При смене пароля старый не подошёл (не путать с «нужен вход»).
    WrongOldPassword,
    /// Логин пуст или длиннее 64 знаков.
    BadUser,
    PresetInContainer,
    /// Хеш не удалось посчитать или сохранить (текст — словами, без пароля и хеша).
    SaveFailed(String),
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthError::BadCredentials => f.write_str("неверный логин или пароль"),
            AuthError::TooManyAttempts(d) => {
                let secs = d.as_secs() + u64::from(d.subsec_nanos() > 0);
                write!(f, "слишком много неудачных попыток входа; подождите {secs} с")
            }
            AuthError::WrongOldPassword => f.write_str("старый пароль неверен"),
            AuthError::WeakPassword => f.write_str("пароль должен быть от 8 до 256 знаков"),
            AuthError::DefaultPassword => f.write_str("пароль admin годится только для первого входа: задайте другой"),
            AuthError::BadUser => f.write_str("логин должен быть от 1 до 64 знаков"),
            AuthError::PresetInContainer => f.write_str(
                "логин и пароль заданы в настройках контейнера (KP_UI_USER и KP_UI_PASSWORD); менять их можно только там",
            ),
            AuthError::SaveFailed(why) => write!(f, "пароль не сохранён: {why}"),
        }
    }
}

impl std::error::Error for AuthError {}

/// Неудачные входы с одного адреса.
struct Client {
    /// Неудач подряд.
    failures: u32,
    /// Пока не прошло это время, входить с этого адреса нельзя.
    paused_until: Option<Instant>,
    /// Порядковый номер последней неудачи: по нему вытесняется самая давняя запись.
    seq: u64,
}

#[derive(Default)]
struct State {
    /// Токен → когда сессия истекает.
    sessions: HashMap<String, Instant>,
    clients: HashMap<String, Client>,
    seq: u64,
}

pub struct Auth {
    settings: Arc<SettingsStore>,
    /// Логин и хеш из переменных контейнера: главнее сохранённых.
    preset: Option<AuthRecord>,
    state: Mutex<State>,
    /// Не даёт двум настройкам, сменам пароля и сбросам идти одновременно.
    write: Mutex<()>,
    /// Папка данных: в ней лежит файл сброса; `None` — хранилище в памяти, сбросить нечем.
    data_dir: Option<PathBuf>,
    reset_gap: Duration,
    /// Когда в последний раз смотрели, лежит ли файл сброса.
    reset_looked: Mutex<Option<Instant>>,
    /// Когда в последний раз писали в stderr, что файл сброса не удалился.
    reset_warned: Mutex<Option<Instant>>,
    warn_gap: Duration,
    /// Проверки пароля идут строго по одной: пауза видит все прежние неудачи, а память (около 19 МиБ на проверку) цела.
    gate: Arc<tokio::sync::Semaphore>,
    pause: Duration,
    session_ttl: Duration,
    /// Сколько тяжёлых проверок (хеш Argon2) идёт сейчас и сколько шло разом не более (для тестов).
    running: AtomicUsize,
    max_running: AtomicUsize,
}

impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Auth").field("preset", &self.preset.is_some()).finish_non_exhaustive()
    }
}

/// Хеш пароля по умолчанию: считается один раз (при запуске) и в файл настроек не пишется.
fn default_hash() -> Result<&'static str, String> {
    static HASH: OnceLock<String> = OnceLock::new();
    if let Some(hash) = HASH.get() {
        return Ok(hash);
    }
    let hash = hash_password(DEFAULT_PASSWORD)?;
    Ok(HASH.get_or_init(|| hash))
}

fn hash_password(password: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    rand::fill(&mut salt);
    Argon2::default()
        .hash_password_with_salt(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| "не удалось посчитать хеш пароля".to_string())
}

fn verify(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
}

fn check_user(user: &str) -> Result<String, AuthError> {
    let user = user.trim();
    match user.chars().count() {
        1..=64 => Ok(user.to_string()),
        _ => Err(AuthError::BadUser),
    }
}

fn check_password(password: &str) -> Result<(), AuthError> {
    if password == DEFAULT_PASSWORD {
        return Err(AuthError::DefaultPassword);
    }
    match password.chars().count() {
        8..=256 => Ok(()),
        _ => Err(AuthError::WeakPassword),
    }
}

/// Значение `Set-Cookie` для сессии; `Max-Age=0` стирает cookie.
pub fn cookie_header(token: &str, max_age: u64) -> String {
    format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}")
}

/// Токен сессии из заголовка `Cookie`.
pub fn token_from_cookies(header: &str) -> Option<&str> {
    header.split(';').filter_map(|part| part.trim().split_once('=')).find(|(name, _)| *name == COOKIE_NAME).map(|(_, v)| v)
}

impl Auth {
    /// Ошибка — только если хеш предустановки не посчитался (запуск тогда нужно остановить).
    /// `preset` — логин и пароль из `KP_UI_USER` и `KP_UI_PASSWORD`: пароль хешируется один раз здесь и проверяется
    /// тем же путём, что и сохранённый; в файл настроек ничего не пишется.
    pub fn new(settings: Arc<SettingsStore>, preset: Option<(String, String)>) -> Result<Auth, String> {
        // хеш пароля по умолчанию считается здесь, при запуске: вход не ждёт его первым посетителем
        default_hash().map_err(|why| format!("пароль по умолчанию не удалось взять в работу: {why}"))?;
        let preset = match preset {
            Some((user, password)) => {
                // не вышло посчитать хеш — запуск останавливается: иначе вход молча остался бы admin / admin
                let hash = hash_password(&password)
                    .map_err(|why| format!("логин и пароль из KP_UI_USER и KP_UI_PASSWORD не удалось взять в работу: {why}"))?;
                Some(AuthRecord { user: user.trim().to_string(), hash })
            }
            None => None,
        };
        Ok(Auth {
            settings,
            preset,
            state: Mutex::default(),
            write: Mutex::new(()),
            data_dir: None,
            reset_gap: RESET_LOOK_GAP,
            reset_looked: Mutex::new(None),
            reset_warned: Mutex::new(None),
            warn_gap: RESET_WARN_GAP,
            gate: Arc::new(tokio::sync::Semaphore::new(1)),
            pause: PAUSE,
            session_ttl: SESSION_TTL,
            running: AtomicUsize::new(0),
            max_running: AtomicUsize::new(0),
        })
    }

    /// Папка данных, где ищется файл сброса.
    pub fn with_data_dir(mut self, dir: PathBuf) -> Auth {
        self.data_dir = Some(dir);
        self
    }

    /// Другой промежуток между предупреждениями о неудалённом файле сброса (в тестах).
    pub fn with_reset_warn_gap(mut self, gap: Duration) -> Auth {
        self.warn_gap = gap;
        self
    }

    /// Другой промежуток между осмотрами файла сброса (в тестах).
    pub fn with_reset_gap(mut self, gap: Duration) -> Auth {
        self.reset_gap = gap;
        self
    }

    /// Замки переживают сбой другого потока: вход не должен ломаться из-за чужой паники.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn writing(&self) -> MutexGuard<'_, ()> {
        self.write.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Место в очереди на проверку пароля; пока оно в руках, другие проверки ждут.
    pub async fn exclusive(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.gate.clone().acquire_owned().await.expect("очередь проверок не закрывается")
    }

    /// Тяжёлая работа с паролем; счётчики показывают, не шло ли две проверки разом.
    fn heavy<T>(&self, work: impl FnOnce() -> T) -> T {
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_running.fetch_max(now, Ordering::SeqCst);
        let out = work();
        self.running.fetch_sub(1, Ordering::SeqCst);
        out
    }

    /// Сколько проверок пароля идёт сейчас.
    pub fn checks_running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }

    /// Наибольшее число проверок пароля, шедших разом.
    pub fn max_checks_at_once(&self) -> usize {
        self.max_running.load(Ordering::SeqCst)
    }

    /// Другая длина паузы (в тестах).
    pub fn with_pause(mut self, pause: Duration) -> Auth {
        self.pause = pause;
        self
    }

    /// Другой срок сессии (в тестах).
    pub fn with_session_ttl(mut self, ttl: Duration) -> Auth {
        self.session_ttl = ttl;
        self
    }

    /// Логин и пароль заданы переменными контейнера.
    pub fn is_preset(&self) -> bool {
        self.preset.is_some()
    }

    /// Действующая запись: из переменных, иначе сохранённая, иначе `admin` с хешем пароля по умолчанию.
    fn record(&self) -> AuthRecord {
        if let Some(r) = self.preset.clone().or_else(|| self.settings.get().auth) {
            return r;
        }
        // хеш уже посчитан в `new`; не вышло бы только при сбое там, а `new` тогда остановил запуск
        AuthRecord { user: DEFAULT_USER.to_string(), hash: default_hash().unwrap_or_default().to_string() }
    }

    /// Вход по умолчанию: ни переменных контейнера, ни сохранённых логина и пароля — входят как `admin` / `admin`.
    pub fn is_default(&self) -> bool {
        self.preset.is_none() && self.settings.get().auth.is_none()
    }

    /// Предупреждение, пока вход по умолчанию: страница открыта любому в сети. Владелец, который её не открывает,
    /// иначе не узнал бы, что пора задать свои логин и пароль.
    pub fn default_login_warning(&self) -> Option<String> {
        self.is_default().then(|| {
            "вход на страницу — по умолчанию admin / admin: откройте страницу и задайте свои логин и пароль (Настройки → Вход) или задайте KP_UI_USER и KP_UI_PASSWORD в настройках контейнера"
                .to_string()
        })
    }

    /// Имя пользователя страницы.
    pub fn user(&self) -> String {
        self.record().user
    }

    fn new_session(&self) -> String {
        let token: String = rand::random::<[u8; 32]>().iter().map(|b| format!("{b:02x}")).collect();
        let now = Instant::now();
        let mut st = self.state();
        st.sessions.retain(|_, expires| *expires > now);
        st.sessions.insert(token.clone(), now + self.session_ttl);
        while st.sessions.len() > MAX_SESSIONS {
            if let Some(oldest) = st.sessions.iter().min_by_key(|(_, e)| **e).map(|(t, _)| t.clone()) {
                st.sessions.remove(&oldest);
            }
        }
        token
    }

    /// Сохраняет запись; не вышло — прежняя запись возвращается, ничего не остаётся наполовину.
    fn store(&self, record: AuthRecord) -> Result<(), AuthError> {
        let before = self.settings.get().auth;
        self.settings.update(|s| s.auth = Some(record)).map_err(|why| {
            let _ = self.settings.update(|s| s.auth = before);
            AuthError::SaveFailed(why)
        })
    }

    /// Идёт ли пауза для адреса: тогда сколько ещё ждать; кончившаяся пауза обнуляет счёт.
    fn check_pause(&self, client: &str) -> Result<(), AuthError> {
        let mut st = self.state();
        if let Some(c) = st.clients.get_mut(client) {
            if let Some(until) = c.paused_until {
                let now = Instant::now();
                if until > now {
                    return Err(AuthError::TooManyAttempts(until - now));
                }
                c.paused_until = None;
                c.failures = 0;
            }
        }
        Ok(())
    }

    /// Запоминает неудачу адреса; пятая подряд включает паузу для этого адреса.
    fn register_failure(&self, client: &str) {
        let mut st = self.state();
        st.seq += 1;
        let seq = st.seq;
        let pause = self.pause;
        let entry = st.clients.entry(client.to_string()).or_insert(Client { failures: 0, paused_until: None, seq });
        entry.seq = seq;
        entry.failures += 1;
        if entry.failures >= MAX_FAILURES {
            entry.failures = 0;
            entry.paused_until = Some(Instant::now() + pause);
        }
        while st.clients.len() > MAX_CLIENTS {
            let Some(oldest) = st.clients.iter().min_by_key(|(_, c)| c.seq).map(|(k, _)| k.clone()) else { break };
            st.clients.remove(&oldest);
        }
    }

    /// Вход: возвращает токен сессии. `client` — адрес, с которого входят (счёт неудач и пауза ведутся по нему);
    /// без адреса — `UNKNOWN_CLIENT`. Пароль сверяется всегда, даже если логин не тот.
    pub fn login(&self, client: &str, user: &str, password: &str) -> Result<String, AuthError> {
        self.check_pause(client)?;
        let user = user.trim();
        let record = self.record();
        let password_ok = self.heavy(|| verify(password, &record.hash));
        let ok = password_ok && record.user.to_lowercase() == user.to_lowercase();
        if ok {
            self.state().clients.remove(client);
            return Ok(self.new_session());
        }
        self.register_failure(client);
        Err(AuthError::BadCredentials)
    }

    pub fn logout(&self, token: &str) {
        self.state().sessions.remove(token);
    }

    /// Есть ли живая сессия с таким токеном.
    pub fn valid(&self, token: &str) -> bool {
        let mut st = self.state();
        match st.sessions.get(token) {
            Some(expires) if *expires > Instant::now() => true,
            Some(_) => {
                st.sessions.remove(token);
                false
            }
            None => false,
        }
    }

    /// Смена логина и пароля: старый пароль проверяется как при входе (в режиме по умолчанию это `admin`), новый логин
    /// (без него логин остаётся) и пароль — по правилам; всё пишется в настройки, вход по умолчанию кончается,
    /// все сессии закрываются, вызывающему даётся новая (возвращает токен). `client` — адрес, с которого меняют:
    /// неверный старый пароль считается его неудачей, как неверный пароль при входе (пять подряд — пауза).
    pub fn change_login(&self, client: &str, old_password: &str, new_user: Option<&str>, new_password: &str) -> Result<String, AuthError> {
        if self.preset.is_some() {
            return Err(AuthError::PresetInContainer);
        }
        self.check_pause(client)?;
        let _writing = self.writing();
        let record = self.record();
        if !self.heavy(|| verify(old_password, &record.hash)) {
            self.register_failure(client);
            return Err(AuthError::WrongOldPassword);
        }
        self.state().clients.remove(client);
        let user = match new_user {
            Some(user) => check_user(user)?,
            None => record.user,
        };
        check_password(new_password)?;
        let hash = self.heavy(|| hash_password(new_password)).map_err(AuthError::SaveFailed)?;
        self.store(AuthRecord { user, hash })?;
        self.state().sessions.clear();
        Ok(self.new_session())
    }

    /// Сброс файлом: в папке данных лежит `reset-login` или `reset-login.txt` (содержимое любое; пустая папка с этим
    /// именем — то же самое, её убирают как файл). Файл (оба имени) удаляется; только если удаление удалось, сохранённые логин и пароль убираются из настроек, сессии закрываются,
    /// счётчики неверных попыток очищаются, и вход снова `admin` / `admin`. Не удалось удалить — ничего не сбрасывается,
    /// в stderr предупреждение не чаще раза в минуту. При логине из переменных файл обрабатывается так же, но действовать
    /// продолжает логин из переменных. Смотрит на диск не чаще раза в `reset_gap`. Возвращает, был ли сброс.
    pub fn reset_if_requested(&self) -> bool {
        self.reset_pending() && self.reset_now()
    }

    /// Файлы сброса, что лежат в папке данных.
    fn reset_files(&self) -> Vec<PathBuf> {
        let Some(dir) = &self.data_dir else { return Vec::new() };
        RESET_FILES.iter().map(|name| dir.join(name)).filter(|p| p.exists()).collect()
    }

    /// Дешёвый взгляд: лежит ли файл сброса. Диск смотрится не чаще раза в `reset_gap`.
    fn reset_pending(&self) -> bool {
        if self.data_dir.is_none() {
            return false;
        }
        {
            let mut looked = self.reset_looked.lock().unwrap_or_else(|p| p.into_inner());
            if looked.is_some_and(|at| at.elapsed() < self.reset_gap) {
                return false;
            }
            *looked = Some(Instant::now());
        }
        !self.reset_files().is_empty()
    }

    /// Сброс для обработчиков: взгляд на файл — сразу, сам сброс (удаление файла и запись настроек) — в очереди
    /// проверок пароля и на потоке для блокирующей работы. Вход, стоявший в очереди раньше, закончится до сброса,
    /// вставший позже проверит пароль уже по сброшенной записи.
    pub async fn reset_queued(self: &Arc<Auth>) -> bool {
        if !self.reset_pending() {
            return false;
        }
        let turn = self.exclusive().await;
        let auth = self.clone();
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            auth.reset_now()
        })
        .await
        .unwrap_or(false)
    }

    /// Пишет в stderr, что файл сброса не удалился, но не чаще раза в `warn_gap`; говорит, написал ли.
    fn warn_reset_failed(&self, why: &std::io::Error) -> bool {
        let mut warned = self.reset_warned.lock().unwrap_or_else(|p| p.into_inner());
        if warned.is_none_or(|at| at.elapsed() >= self.warn_gap) {
            *warned = Some(Instant::now());
            eprintln!("Предупреждение: файл сброса входа найден, но не удалился ({why}): вход не сброшен");
            return true;
        }
        false
    }

    /// Сам сброс: под тем же замком, что и смена пароля.
    fn reset_now(&self) -> bool {
        // под замком; второй запрос, пришедший следом, файла уже не увидит
        let _writing = self.writing();
        let files = self.reset_files();
        if files.is_empty() {
            return false;
        }
        for file in &files {
            // пустая папка с таким именем — тоже просьба о сбросе (непустая не удалится: предупреждение ниже)
            // вид пути — по самому пути, не по тому, на что он указывает: ссылка на папку удаляется как файл
            let is_dir = std::fs::symlink_metadata(file).is_ok_and(|m| m.is_dir());
            let removed = if is_dir { std::fs::remove_dir(file) } else { std::fs::remove_file(file) };
            match removed {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    self.warn_reset_failed(&e);
                    return false;
                }
            }
        }
        if self.settings.get().auth.is_some() {
            if let Err(why) = self.settings.update(|s| s.auth = None) {
                eprintln!("Предупреждение: вход сброшен в памяти, но файл настроек не записан: {why}");
            }
        }
        {
            let mut st = self.state();
            st.sessions.clear();
            st.clients.clear();
        }
        if self.preset.is_some() {
            eprintln!("файл reset-login обработан, но логин и пароль заданы в настройках контейнера (KP_UI_USER, KP_UI_PASSWORD) и остаются в силе");
        } else {
            eprintln!("вход сброшен файлом reset-login: снова admin / admin");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: &str = "тест";

    fn auth() -> Auth {
        Auth::new(Arc::new(SettingsStore::open(None).0), None).unwrap()
    }

    fn set_up() -> Auth {
        let a = auth();
        a.change_login(C, "admin", Some("  хозяин "), "правильный-пароль").unwrap();
        a
    }

    /// Вход с папкой данных, где проверка файла сброса не ждёт между осмотрами.
    fn with_dir(dir: &tempfile::TempDir) -> Auth {
        let settings = Arc::new(SettingsStore::open(Some(dir.path().join("settings.json"))).0);
        Auth::new(settings, None).unwrap().with_data_dir(dir.path().to_path_buf()).with_reset_gap(Duration::ZERO)
    }

    #[test]
    fn default_login_is_admin_admin_until_changed() {
        let a = auth();
        assert!(a.is_default());
        assert_eq!(a.user(), "admin");
        assert!(a.login(C, "admin", "admin").is_ok());
        assert!(a.login(C, " Admin ", "admin").is_ok(), "логин без учёта регистра, как у любого");
        assert_eq!(a.login(C, "admin", "Admin"), Err(AuthError::BadCredentials));
        assert_eq!(a.login(C, "хозяин", "admin"), Err(AuthError::BadCredentials));
        assert!(a.settings.get().auth.is_none(), "хеш пароля по умолчанию в настройки не пишется");
        let text = a.default_login_warning().expect("предупреждение");
        assert!(text.contains("по умолчанию admin / admin") && text.contains("Настройки → Вход") && text.contains("KP_UI_USER") && text.contains("KP_UI_PASSWORD"), "{text}");
        assert!(!text.contains("  "), "двойных пробелов нет: {text}");
        a.change_login(C, "admin", None, "правильный-пароль").unwrap();
        assert!(!a.is_default());
        assert_eq!(a.default_login_warning(), None);
    }

    #[test]
    fn change_login_rules() {
        let a = auth();
        assert_eq!(a.change_login(C, "не тот", Some("хозяин"), "правильный-пароль"), Err(AuthError::WrongOldPassword));
        assert_eq!(a.change_login(C, "admin", Some("   "), "правильный-пароль"), Err(AuthError::BadUser));
        assert_eq!(a.change_login(C, "admin", Some(&"я".repeat(65)), "правильный-пароль"), Err(AuthError::BadUser));
        assert_eq!(a.change_login(C, "admin", Some("хозяин"), "коротко"), Err(AuthError::WeakPassword), "7 знаков");
        assert_eq!(a.change_login(C, "admin", Some("хозяин"), &"п".repeat(257)), Err(AuthError::WeakPassword));
        assert_eq!(a.change_login(C, "admin", Some("хозяин"), "admin"), Err(AuthError::DefaultPassword));
        assert!(a.is_default(), "отказы ничего не сохранили");
        let token = a.change_login(C, "admin", Some("  хозяин "), "восемь!!").unwrap();
        assert!(a.valid(&token), "после смены уже вошли");
        assert!(!a.is_default());
        assert_eq!(a.user(), "хозяин", "логин без пробелов по краям");
        assert_eq!(a.login(C, "admin", "admin"), Err(AuthError::BadCredentials));
        // без `user` логин остаётся
        a.change_login(C, "восемь!!", None, "новый-пароль-1").unwrap();
        assert_eq!(a.user(), "хозяин");
        assert!(a.login(C, "хозяин", "новый-пароль-1").is_ok());
    }

    #[test]
    fn stored_record_is_a_hash_not_the_password() {
        let a = set_up();
        let stored = a.settings.get().auth.unwrap();
        assert!(stored.hash.starts_with("$argon2id$"), "{}", stored.hash);
        assert!(!stored.hash.contains("правильный-пароль"));
        let shown = format!("{a:?} {stored:?}");
        assert!(!shown.contains("argon2"), "{shown}");
    }

    #[test]
    fn login_checks_user_and_password() {
        let a = set_up();
        assert!(a.login(C, " хозяин", "правильный-пароль").is_ok());
        assert!(a.login(C, "Хозяин", "правильный-пароль").is_ok(), "логин без учёта регистра: телефон пишет первую букву заглавной");
        assert!(a.login(C, "ХОЗЯИН", "правильный-пароль").is_ok());
        assert_eq!(a.login(C, "хозяин", "Правильный-пароль"), Err(AuthError::BadCredentials), "пароль — точно, с учётом регистра");
        assert_eq!(a.user(), "хозяин", "сохранённое имя пишется как задано");
        assert_eq!(a.login(C, "хозяин", "неверный-пароль"), Err(AuthError::BadCredentials));
    }

    #[test]
    fn throttle_pauses_then_starts_over() {
        let a = set_up().with_pause(Duration::from_millis(300));
        for _ in 0..4 {
            assert_eq!(a.login(C, "хозяин", "не тот"), Err(AuthError::BadCredentials));
        }
        // успех сбрасывает счёт
        assert!(a.login(C, "хозяин", "правильный-пароль").is_ok());
        for _ in 0..5 {
            assert_eq!(a.login(C, "кто-то", "не тот"), Err(AuthError::BadCredentials));
        }
        match a.login(C, "хозяин", "правильный-пароль") {
            Err(AuthError::TooManyAttempts(left)) => assert!(left <= Duration::from_millis(300) && !left.is_zero()),
            other => panic!("{other:?}"),
        }
        std::thread::sleep(Duration::from_millis(350));
        assert_eq!(a.login(C, "хозяин", "не тот"), Err(AuthError::BadCredentials), "после паузы счёт начат заново");
        for _ in 0..3 {
            a.login(C, "хозяин", "не тот").unwrap_err();
        }
        assert!(a.login(C, "хозяин", "правильный-пароль").is_ok(), "четыре неудачи — ещё не пауза");
    }

    #[test]
    fn default_login_is_throttled_like_any_other() {
        let a = auth();
        for _ in 0..5 {
            assert_eq!(a.login(C, "admin", "не тот"), Err(AuthError::BadCredentials));
        }
        assert!(matches!(a.login(C, "admin", "admin"), Err(AuthError::TooManyAttempts(_))), "верный admin / admin во время паузы тоже ждёт");
        assert!(a.login("другой адрес", "admin", "admin").is_ok());
    }

    #[test]
    fn throttle_is_per_client() {
        let a = set_up();
        for _ in 0..5 {
            a.login("A", "хозяин", "не тот").unwrap_err();
        }
        assert!(matches!(a.login("A", "хозяин", "правильный-пароль"), Err(AuthError::TooManyAttempts(_))));
        assert!(a.login("B", "хозяин", "правильный-пароль").is_ok());
    }

    #[test]
    fn remembers_at_most_max_clients() {
        let a = set_up();
        for n in 0..(MAX_CLIENTS + 50) {
            a.register_failure(&format!("адрес-{n}"));
        }
        let st = a.state.lock().unwrap();
        assert_eq!(st.clients.len(), MAX_CLIENTS);
        assert!(!st.clients.contains_key("адрес-0"), "самая давняя запись вытеснена");
        assert!(st.clients.contains_key(&format!("адрес-{}", MAX_CLIENTS + 49)));
    }

    #[test]
    fn pause_text_says_seconds() {
        let text = AuthError::TooManyAttempts(Duration::from_millis(41_200)).to_string();
        assert!(text.contains("42 с"), "{text}");
    }

    #[test]
    fn sessions_expire_and_are_capped() {
        let a = set_up().with_session_ttl(Duration::from_millis(80));
        let token = a.login(C, "хозяин", "правильный-пароль").unwrap();
        assert_eq!(token.len(), 64);
        assert!(a.valid(&token));
        assert!(!a.valid("выдуманный"));
        std::thread::sleep(Duration::from_millis(120));
        assert!(!a.valid(&token), "просрочена");

        let a = set_up();
        let first = a.login(C, "хозяин", "правильный-пароль").unwrap();
        let mut last = String::new();
        for _ in 0..MAX_SESSIONS {
            last = a.login(C, "хозяин", "правильный-пароль").unwrap();
        }
        assert!(!a.valid(&first), "самая старая вытеснена");
        assert!(a.valid(&last));
        let live = a.state.lock().unwrap().sessions.len();
        assert!(live <= MAX_SESSIONS, "{live}");
    }

    #[test]
    fn logout_removes_session() {
        let a = set_up();
        let token = a.login(C, "хозяин", "правильный-пароль").unwrap();
        a.logout(&token);
        assert!(!a.valid(&token));
    }

    #[test]
    fn change_login_drops_sessions() {
        let a = set_up();
        let old_session = a.login(C, "хозяин", "правильный-пароль").unwrap();
        assert_eq!(a.change_login(C, "не тот", None, "новый-пароль-1"), Err(AuthError::WrongOldPassword));
        assert_eq!(a.change_login(C, "правильный-пароль", None, "мал"), Err(AuthError::WeakPassword));
        assert!(a.valid(&old_session), "отказы сессии не трогают");
        let fresh = a.change_login(C, "правильный-пароль", None, "новый-пароль-1").unwrap();
        assert!(!a.valid(&old_session));
        assert!(a.valid(&fresh));
        assert!(a.login(C, "хозяин", "новый-пароль-1").is_ok());
        assert_eq!(a.login(C, "хозяин", "правильный-пароль"), Err(AuthError::BadCredentials));
    }

    #[test]
    fn preset_wins_and_cannot_be_changed() {
        let settings = Arc::new(SettingsStore::open(None).0);
        let a = Auth::new(settings.clone(), Some(("админ".into(), "из-контейнера".into()))).unwrap();
        assert!(a.is_preset() && !a.is_default());
        assert_eq!(a.user(), "админ");
        assert_eq!(a.login(C, "admin", "admin"), Err(AuthError::BadCredentials), "admin / admin при логине из переменных не входит");
        assert!(a.login(C, "админ", "из-контейнера").is_ok());
        assert_eq!(a.change_login(C, "из-контейнера", None, "новый-пароль-1"), Err(AuthError::PresetInContainer));
        assert!(settings.get().auth.is_none(), "в настройки ничего не пишется");
        assert_eq!(a.default_login_warning(), None);
    }

    #[test]
    fn failed_save_leaves_nothing_half_applied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let a = Auth::new(Arc::new(SettingsStore::open(Some(path.clone())).0), None).unwrap();
        // на месте файла настроек оказалась папка: заменить её файлом не удастся
        std::fs::create_dir(&path).unwrap();
        match a.change_login(C, "admin", Some("хозяин"), "правильный-пароль") {
            Err(AuthError::SaveFailed(why)) => assert!(!why.contains("argon2"), "{why}"),
            other => panic!("{other:?}"),
        }
        assert!(a.is_default(), "в памяти тоже ничего");
    }

    #[test]
    fn user_name_is_compared_without_case_and_stored_as_typed() {
        let a = auth();
        a.change_login(C, "admin", Some("Admin"), "правильный-пароль").unwrap();
        assert_eq!(a.user(), "Admin");
        assert!(a.login(C, "admin", "правильный-пароль").is_ok());
        assert!(a.login(C, " ADMIN ", "правильный-пароль").is_ok());
        assert_eq!(a.login(C, "admin2", "правильный-пароль"), Err(AuthError::BadCredentials));
    }

    #[test]
    fn poisoned_locks_do_not_break_login() {
        let a = Arc::new(set_up());
        let b = a.clone();
        let _ = std::thread::spawn(move || {
            let _g = b.state.lock().unwrap();
            panic!("сбой с замком в руках");
        })
        .join();
        let b = a.clone();
        let _ = std::thread::spawn(move || {
            let _g = b.write.lock().unwrap();
            panic!("сбой с замком в руках");
        })
        .join();
        let token = a.login(C, "хозяин", "правильный-пароль").unwrap();
        assert!(a.valid(&token));
        a.logout(&token);
        assert!(a.change_login(C, "правильный-пароль", None, "новый-пароль-1").is_ok());
    }

    #[test]
    fn cookie_helpers() {
        let c = cookie_header("abc", 2_592_000);
        assert_eq!(c, "kp_session=abc; Path=/; HttpOnly; SameSite=Strict; Max-Age=2592000");
        assert_eq!(token_from_cookies("a=1; kp_session=abc; b=2"), Some("abc"));
        assert_eq!(token_from_cookies("a=1"), None);
        assert_eq!(token_from_cookies("xkp_session=abc"), None);
    }

    #[test]
    fn reset_file_returns_the_default_and_is_removed() {
        for name in RESET_FILES {
            let dir = tempfile::tempdir().unwrap();
            let a = with_dir(&dir);
            assert!(!a.reset_if_requested(), "файла нет — сбрасывать нечего");
            let session = a.change_login(C, "admin", Some("хозяин"), "правильный-пароль").unwrap();
            a.register_failure(C);
            std::fs::write(dir.path().join(name), "что угодно").unwrap();
            assert!(a.reset_if_requested(), "{name}");
            assert!(!dir.path().join(name).exists(), "{name} удалён");
            assert!(a.is_default());
            assert!(!a.valid(&session), "сессии закрыты");
            assert!(a.state().clients.is_empty(), "счётчики неверных попыток очищены");
            let on_disk = std::fs::read_to_string(dir.path().join("settings.json")).unwrap();
            assert!(!on_disk.contains("argon2"), "раздела auth в файле больше нет: {on_disk}");
            assert!(a.login(C, "admin", "admin").is_ok());
            assert!(!a.reset_if_requested(), "второй раз — нечего");
        }
    }

    #[test]
    fn both_reset_files_go_together() {
        let dir = tempfile::tempdir().unwrap();
        let a = with_dir(&dir);
        std::fs::write(dir.path().join("reset-login"), "").unwrap();
        std::fs::write(dir.path().join("reset-login.txt"), "").unwrap();
        assert!(a.reset_if_requested());
        assert!(!dir.path().join("reset-login").exists() && !dir.path().join("reset-login.txt").exists());
    }

    #[test]
    fn undeletable_reset_file_resets_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let a = with_dir(&dir);
        a.change_login(C, "admin", Some("хозяин"), "правильный-пароль").unwrap();
        // непустая папка с этим именем: `exists` видит её, а удалить как файл нельзя
        let stuck = dir.path().join("reset-login");
        std::fs::create_dir(&stuck).unwrap();
        std::fs::write(stuck.join("держит"), "").unwrap();
        assert!(!a.reset_if_requested());
        assert!(!a.is_default(), "ничего не сброшено");
        assert!(a.login(C, "хозяин", "правильный-пароль").is_ok());
    }

    #[test]
    fn empty_folder_named_like_the_reset_file_is_a_reset_request() {
        // папку вместо файла легко создать в файловом менеджере: пустая убирается и считается просьбой о сбросе
        for name in ["reset-login", "reset-login.txt"] {
            let dir = tempfile::tempdir().unwrap();
            let a = with_dir(&dir);
            a.change_login(C, "admin", Some("хозяин"), "правильный-пароль").unwrap();
            std::fs::create_dir(dir.path().join(name)).unwrap();
            assert!(a.reset_if_requested(), "{name}");
            assert!(!dir.path().join(name).exists(), "{name}");
            assert!(a.is_default(), "{name}: вход снова admin / admin");
        }
        // файл и пустая папка вместе — убираются оба
        let dir = tempfile::tempdir().unwrap();
        let a = with_dir(&dir);
        std::fs::write(dir.path().join("reset-login"), "").unwrap();
        std::fs::create_dir(dir.path().join("reset-login.txt")).unwrap();
        assert!(a.reset_if_requested());
        assert!(!dir.path().join("reset-login").exists() && !dir.path().join("reset-login.txt").exists());
    }

    #[test]
    fn reset_file_with_preset_login_keeps_the_preset() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(SettingsStore::open(Some(dir.path().join("settings.json"))).0);
        let a = Auth::new(settings, Some(("админ".into(), "из-контейнера".into()))).unwrap().with_data_dir(dir.path().to_path_buf()).with_reset_gap(Duration::ZERO);
        let session = a.login(C, "админ", "из-контейнера").unwrap();
        std::fs::write(dir.path().join("reset-login"), "").unwrap();
        assert!(a.reset_if_requested());
        assert!(!dir.path().join("reset-login").exists());
        assert!(!a.valid(&session), "сессии закрыты и здесь");
        assert!(a.is_preset() && !a.is_default());
        assert!(a.login(C, "админ", "из-контейнера").is_ok(), "действует логин из переменных");
        assert_eq!(a.login(C, "admin", "admin"), Err(AuthError::BadCredentials));
    }

    #[test]
    fn reset_without_a_data_dir_does_nothing() {
        let a = auth();
        assert!(!a.reset_if_requested());
    }

    #[test]
    fn reset_file_is_looked_for_at_most_once_a_gap() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(SettingsStore::open(Some(dir.path().join("settings.json"))).0);
        let a = Auth::new(settings, None).unwrap().with_data_dir(dir.path().to_path_buf()).with_reset_gap(Duration::from_secs(10));
        assert!(!a.reset_if_requested(), "осмотр: файла нет");
        std::fs::write(dir.path().join("reset-login"), "").unwrap();
        assert!(!a.reset_if_requested(), "второй осмотр внутри промежутка пропущен");
        assert!(dir.path().join("reset-login").exists());
        // «после промежутка»: тот же файл, осмотр без промежутка (время в тесте не ждём)
        // тот же экземпляр, что уже смотрел один раз: промежуток стал нулевым, значит, смотрит снова
        let a = a.with_reset_gap(Duration::ZERO);
        assert!(a.reset_if_requested(), "после промежутка тот же экземпляр смотрит снова");
        assert!(!dir.path().join("reset-login").exists());
    }

    #[test]
    fn undeletable_reset_file_warning_is_not_repeated_within_the_gap() {
        let dir = tempfile::tempdir().unwrap();
        let err = std::io::Error::other("не удалился");
        let a = with_dir(&dir).with_reset_warn_gap(Duration::from_secs(60));
        assert!(a.warn_reset_failed(&err), "первое предупреждение пишется");
        assert!(!a.warn_reset_failed(&err), "второе внутри промежутка — нет");
        let b = with_dir(&dir).with_reset_warn_gap(Duration::ZERO);
        assert!(b.warn_reset_failed(&err));
        assert!(b.warn_reset_failed(&err), "без промежутка пишется каждый раз");
    }

    #[test]
    fn wrong_old_password_counts_toward_the_pause_of_its_address() {
        let a = set_up().with_pause(Duration::from_secs(60));
        for _ in 0..5 {
            assert_eq!(a.change_login("A", "не тот", None, "новый-пароль-1"), Err(AuthError::WrongOldPassword));
        }
        assert!(matches!(a.change_login("A", "правильный-пароль", None, "новый-пароль-1"), Err(AuthError::TooManyAttempts(_))));
        assert!(matches!(a.login("A", "хозяин", "правильный-пароль"), Err(AuthError::TooManyAttempts(_))), "счёт общий со входом");
        assert!(a.change_login("B", "правильный-пароль", None, "новый-пароль-1").is_ok(), "чужой адрес не задет");
    }
}
