//! Журнал запросов Plex: каждый запрос — запись с видом и классом итога; хранится в файле `journal.jsonl` (по JSON на
//! строку), а в памяти — последние записи. По журналу ищут, фильтруют, считают итоги и находят папки, которые Plex не
//! смог сопоставить («требует внимания»).

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::kp::text::norm;
use crate::matching::NameProblem;

/// Сколько записей держим в памяти и оставляем при сжатии файла.
const KEEP: usize = 20_000;
/// Строк в файле больше стольких — файл переписывается: остаются `KEEP` последних.
const MAX_LINES: usize = 40_000;
/// Записи старше этого срока (в секундах, 90 суток) при чтении файла отбрасываются.
const MAX_AGE_SECS: i64 = 90 * 24 * 3600;
/// Строк в списке «Требует внимания» не больше стольких; самые давние отбрасываются.
const MAX_ATTENTION: usize = 2_000;
/// Список «Требует внимания» хранится в этом файле рядом с журналом.
const ATTENTION_FILE: &str = "attention.json";
/// Список не пишется в файл чаще, чем раз в столько: при разборе большой папки с неудачами каждый запрос иначе
/// переписывал бы файл целиком. Что не успело записаться, пишется при закрытии журнала.
const ATTENTION_SAVE_GAP: std::time::Duration = std::time::Duration::from_secs(2);
/// Ключ строки об именах файлов — ключ папки с этой приставкой.
const NAMING_PREFIX: &str = "naming:";
/// Путь к файлу-образцу в строке об именах файлов — не длиннее стольких знаков (берётся конец пути).
const MAX_SAMPLE: usize = 200;
/// Текст строки «Требует внимания» о карточке из TMDB.
pub const TMDB_ROW: &str = "Карточка из TMDB: на Кинопоиске записи пока нет";
/// Приписка к итогу сопоставления сезона, когда Plex может неверно прочитать номера серий.
pub const NAMING_NOTE: &str = "; имена файлов: Plex может неверно прочитать номера серий";
/// Подсказка, итог и название — не длиннее стольких знаков.
const MAX_TEXT: usize = 300;
/// Файл читается с конца блоками такого размера.
const BLOCK: usize = 64 * 1024;

/// Что за запрос. `label()` — слова журнала, как они видны человеку.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Definition,
    MatchMovie,
    MatchShow,
    MatchSeason,
    MatchEpisode,
    Movie,
    Show,
    Season,
    Episode,
    Children,
    Images,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Definition => "описание провайдера",
            Kind::MatchMovie => "сопоставление",
            Kind::MatchShow => "сопоставление сериала",
            Kind::MatchSeason => "сопоставление сезона",
            Kind::MatchEpisode => "сопоставление серии",
            Kind::Movie => "карточка",
            Kind::Show => "сериал",
            Kind::Season => "сезон",
            Kind::Episode => "серия",
            Kind::Children => "дочерние элементы",
            Kind::Images => "картинки",
        }
    }

    /// Запрос сопоставления («это какой фильм или сериал?»).
    pub fn is_match(self) -> bool {
        matches!(self, Kind::MatchMovie | Kind::MatchShow | Kind::MatchSeason | Kind::MatchEpisode)
    }

    /// Запрос карточки (фильм, сериал, сезон, серия).
    fn is_card(self) -> bool {
        matches!(self, Kind::Movie | Kind::Show | Kind::Season | Kind::Episode)
    }
}

/// Чем кончился запрос.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Class {
    /// Plex получил запись или список.
    Found,
    /// Сопоставление ничего не дало или не смогло выбрать.
    NotFound,
    /// Сбой: кривой запрос, ключ, 404 на карточку, 503, срок вышел.
    Error,
    /// Не итог поиска: описание провайдера.
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Unix-время, секунды.
    pub ts: i64,
    /// Местное время: `2026-12-07 21:04:05`.
    #[serde(default)]
    pub at: String,
    pub kind: Kind,
    /// Слова вида запроса: «сопоставление», «карточка», «картинки»; всегда `kind.label()`.
    #[serde(default)]
    pub what: String,
    pub class: Class,
    pub hint: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kp_id: Option<i64>,
    /// Название фильма или сериала, если известно.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Как найдено: «по kp-ID в пути», «по названию», …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default)]
    pub from_cache: bool,
    #[serde(default)]
    pub ms: u64,
    /// Сопоставление сезона: что известно об имени файла серии. Нет сведений — поля нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming: Option<Naming>,
    /// Ответ собран из TMDB: на Кинопоиске названия нет (номер в ключе — номер TMDB, `kp_id` пуст).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tmdb: bool,
}

/// Имя файла серии, которое Plex прислал при сопоставлении сезона.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Naming {
    /// Plex, скорее всего, неверно прочитает номера серий по такому имени.
    pub misread: bool,
    /// Путь к файлу-образцу; есть, только если имя прочитано неверно. В журнале — очищенный и не длиннее
    /// `MAX_SAMPLE` знаков с конца (это делает `Journal::record`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

impl Entry {
    /// Запись со временем «сейчас».
    pub fn now(kind: Kind, class: Class, hint: &str, outcome: &str, from_cache: bool, ms: u64) -> Entry {
        let now = chrono::Local::now();
        Entry {
            ts: now.timestamp(),
            at: now.format("%Y-%m-%d %H:%M:%S").to_string(),
            kind,
            what: kind.label().into(),
            class,
            hint: hint.into(),
            outcome: outcome.into(),
            kp_id: None,
            title: None,
            via: None,
            from_cache,
            ms,
            naming: None,
            tmdb: false,
        }
    }
}

/// Управляющие знаки — пробелами; длиннее `MAX_TEXT` знаков — обрезано по границе знака, в конце «…».
fn tidy(s: &str) -> String {
    tidy_to(s, MAX_TEXT)
}

/// То же, но не длиннее `max` знаков.
fn tidy_to(s: &str, max: usize) -> String {
    let clean: String = s.chars().take(max + 1).map(|c| if c.is_control() { ' ' } else { c }).collect();
    if clean.chars().count() <= max {
        return clean;
    }
    let mut cut: String = clean.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

/// Отбор записей. Все условия — через «и». `limit` 0 — без предела.
#[derive(Debug, Clone, Default)]
pub struct Query {
    /// Подстрока без учёта регистра и «ё»: ищется в подсказке, итоге, названии и в `kp-<номер>`.
    pub text: Option<String>,
    pub class: Option<Class>,
    pub kind: Option<Kind>,
    pub from_cache: Option<bool>,
    /// Unix-время, секунды: не раньше.
    pub since: Option<i64>,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    /// Сколько записей подошло — до деления на страницы.
    pub total: usize,
    pub items: Vec<Entry>,
}

/// Итоги за период. Описания провайдера (`Info`) не считаются.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub total: usize,
    pub found: usize,
    pub not_found: usize,
    pub errors: usize,
    pub avg_ms: u64,
    pub max_ms: u64,
    pub last_ts: Option<i64>,
}

/// Что за строка в «Требует внимания».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AttentionClass {
    /// Plex не смог сопоставить папку.
    NotFound,
    /// Сериал найден, но Plex может неверно прочитать номера серий по именам файлов.
    Naming,
    /// Карточка собрана из TMDB: на Кинопоиске записи нет. Когда она там появится, совпадение исправляют вручную.
    Tmdb,
}

/// Строка «Требует внимания»: папка, которую Plex не смог сопоставить, или сериал с именами файлов, которые Plex читает неверно.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attention {
    /// `movie:` или `show:` и нормализованная подсказка без «, сезон N»; у строки об именах файлов впереди `naming:`.
    pub key: String,
    /// Подсказка, как она была, без «, сезон N».
    pub title: String,
    /// Итог последней попытки.
    pub reason: String,
    pub class: AttentionClass,
    pub ts: i64,
    pub kind: Kind,
    pub kp_id: Option<i64>,
    /// У строки об именах файлов — путь к файлу-образцу, чтобы проверить его на странице.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// Найденное: фильм или сериал, который Plex недавно получил.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub kp_id: i64,
    pub title: Option<String>,
    pub via: Option<String>,
    pub kind: Kind,
    pub ts: i64,
}

struct Inner {
    entries: VecDeque<Entry>,
    /// Открытый для дописывания файл; `None` — ещё не открыт или не удалось.
    file: Option<File>,
    /// Строк в файле (считаем сами).
    lines: usize,
    /// «Требует внимания»: ключ папки → последняя неудачная попытка сопоставления (и строки об именах файлов серий).
    /// Живёт сам по себе, не зависит от окна `entries`: папка без ответа молчит, а запросы по другим папкам окно вытесняют.
    attention: HashMap<String, Attention>,
    /// Список изменился после последней записи в файл.
    attention_dirty: bool,
    /// Когда список писался в файл в последний раз.
    attention_saved: Option<std::time::Instant>,
}

pub struct Journal {
    inner: Mutex<Inner>,
    path: Option<PathBuf>,
    /// Не чаще чем раз в столько список «Требует внимания» пишется в файл.
    attention_gap: std::time::Duration,
}

impl Journal {
    /// Журнал из файла (читается только хвост) или, без пути, только в памяти.
    pub fn open(path: Option<PathBuf>) -> Journal {
        let now = chrono::Utc::now().timestamp();
        let (entries, lines, whole) = match &path {
            Some(p) => load_tail(p, now),
            None => (VecDeque::new(), 0, true),
        };
        let (attention, rebuilt) = match path.as_deref().map(attention_path).and_then(|p| load_attention(&p, now)) {
            Some(map) => (map, false),
            // файла нет (прежняя сборка) или он негоден: список строится один раз по окну журнала
            None => {
                let mut map = HashMap::new();
                for e in entries.iter() {
                    apply_attention(&mut map, e);
                }
                (map, true)
            }
        };
        let j = Journal { inner: Mutex::new(Inner { entries, file: None, lines, attention, attention_dirty: false, attention_saved: None }), path, attention_gap: ATTENTION_SAVE_GAP };
        if rebuilt && j.path.is_some() {
            let mut g = j.lock();
            j.save_attention(&mut g);
        }
        if !whole {
            // в файле больше, чем прочитано: сразу оставляем в нём только хвост
            let mut g = j.lock();
            j.compact(&mut g);
        }
        j
    }

    /// Другой промежуток между записями списка «Требует внимания» (в тестах).
    pub fn with_attention_gap(mut self, gap: std::time::Duration) -> Journal {
        self.attention_gap = gap;
        self
    }

    /// Меняет промежуток у уже открытого журнала: тест держит изменение внутри длинного промежутка, затем «заканчивает» его.
    pub fn set_attention_gap(&mut self, gap: std::time::Duration) {
        self.attention_gap = gap;
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Пишет список в файл, если он изменился после прошлой записи и с неё прошёл промежуток: изменение внутри
    /// промежутка иначе дожидалось бы следующего изменения списка или остановки.
    fn flush_attention_if_due(&self, g: &mut Inner) {
        if g.attention_dirty && g.attention_saved.is_none_or(|at| at.elapsed() >= self.attention_gap) {
            self.save_attention(g);
        }
    }

    /// Подсказка, итог и название записываются опрятными (см. `tidy`) — и в память, и в файл. Ошибка записи в файл
    /// не должна портить ответ Plex, поэтому молча гасится.
    pub fn record(&self, mut e: Entry) {
        e.hint = tidy(&e.hint);
        e.outcome = tidy(&e.outcome);
        if let Some(naming) = &mut e.naming {
            // образец имени — только у неверно читаемого, очищенный, с конца пути; приписка к итогу — после обрезки
            naming.file = naming.file.take().filter(|_| naming.misread).map(|f| tail_chars(&f.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>(), MAX_SAMPLE));
            if naming.misread && !e.outcome.ends_with(NAMING_NOTE) {
                e.outcome = format!("{}{NAMING_NOTE}", tidy_to(&e.outcome, MAX_TEXT - NAMING_NOTE.chars().count()));
            }
        }
        e.title = e.title.as_deref().map(tidy);
        e.what = e.kind.label().into();
        let mut g = self.lock();
        self.append_to_file(&mut g, &e);
        let changed = apply_attention(&mut g.attention, &e);
        let oldest = chrono::Utc::now().timestamp() - MAX_AGE_SECS;
        g.entries.push_back(e);
        while g.entries.len() > KEEP {
            g.entries.pop_front();
        }
        // не только при чтении файла: записи старше 90 суток уходят и из памяти (достаточно смотреть на начало очереди)
        while g.entries.front().is_some_and(|f| f.ts < oldest) {
            g.entries.pop_front();
        }
        if changed {
            g.attention_dirty = true;
        }
        self.flush_attention_if_due(&mut g);
        if g.lines > MAX_LINES {
            self.compact(&mut g);
        }
    }

    /// До `n` последних записей, новые первыми.
    pub fn last(&self, n: usize) -> Vec<Entry> {
        self.lock().entries.iter().rev().take(n).cloned().collect()
    }

    pub fn query(&self, q: &Query) -> Page {
        let needle = q.text.as_deref().map(norm).filter(|t| !t.is_empty());
        let g = self.lock();
        let mut total = 0;
        let mut items = Vec::new();
        for e in g.entries.iter().rev() {
            if q.class.is_some_and(|c| c != e.class)
                || q.kind.is_some_and(|k| k != e.kind)
                || q.from_cache.is_some_and(|f| f != e.from_cache)
                || q.since.is_some_and(|s| e.ts < s)
                || needle.as_deref().is_some_and(|n| !mentions(e, n))
            {
                continue;
            }
            if total >= q.offset && (q.limit == 0 || items.len() < q.limit) {
                items.push(e.clone());
            }
            total += 1;
        }
        Page { total, items }
    }

    pub fn stats(&self, since: Option<i64>) -> Stats {
        let g = self.lock();
        let mut s = Stats::default();
        let mut sum_ms: u128 = 0;
        for e in g.entries.iter().filter(|e| e.class != Class::Info && since.is_none_or(|t| e.ts >= t)) {
            s.total += 1;
            match e.class {
                Class::Found => s.found += 1,
                Class::NotFound => s.not_found += 1,
                Class::Error => s.errors += 1,
                Class::Info => {}
            }
            sum_ms += u128::from(e.ms);
            s.max_ms = s.max_ms.max(e.ms);
            s.last_ts = Some(s.last_ts.map_or(e.ts, |t| t.max(e.ts)));
        }
        if s.total > 0 {
            s.avg_ms = (sum_ms / s.total as u128) as u64;
        }
        s
    }

    /// Папки, у которых последняя попытка сопоставления ничего не дала, и сериалы с именами файлов, которые Plex читает
    /// неверно, новые первыми. Сбои (Кинопоиск недоступен) ни добавляют папку, ни убирают. `hidden` — ключи, которые человек скрыл.
    pub fn attention(&self, hidden: &[String]) -> Vec<Attention> {
        let mut g = self.lock();
        // обзор спрашивает список каждые 10 с: это и есть случай дописать хвост изменений
        self.flush_attention_if_due(&mut g);
        let mut list: Vec<Attention> = g.attention.values().filter(|a| !hidden.contains(&a.key)).cloned().collect();
        list.sort_by(|a, b| b.ts.cmp(&a.ts).then_with(|| a.key.cmp(&b.key)));
        list
    }

    /// Последние `n` найденных фильмов и сериалов (сопоставление и карточка), по одному на номер, новые первыми.
    /// Запись карточки не знает, как найден фильм, — это узнаётся из более ранней записи сопоставления того же номера.
    pub fn recent_found(&self, n: usize) -> Vec<Found> {
        let g = self.lock();
        let mut out: Vec<Found> = Vec::new();
        for e in g.entries.iter().rev() {
            let Some(kp_id) = e.kp_id else { continue };
            if e.class != Class::Found || !(e.kind.is_match() || e.kind.is_card()) {
                continue;
            }
            if let Some(f) = out.iter_mut().find(|f| f.kp_id == kp_id) {
                if f.via.is_none() {
                    f.via = e.via.clone();
                }
            } else if out.len() < n {
                out.push(Found { kp_id, title: e.title.clone(), via: e.via.clone(), kind: e.kind, ts: e.ts });
            }
        }
        out
    }

    fn append_to_file(&self, g: &mut Inner, e: &Entry) {
        let Some(path) = &self.path else { return };
        let Ok(mut line) = serde_json::to_string(e) else { return };
        line.push('\n');
        if g.file.is_none() {
            g.file = open_for_append(path);
        }
        let Some(f) = g.file.as_mut() else { return };
        if f.write_all(line.as_bytes()).is_ok() {
            g.lines += 1;
        } else {
            g.file = None;
        }
    }

    /// Файл переписывается новейшими записями: через временный файл и переименование.
    fn compact(&self, g: &mut Inner) {
        let Some(path) = &self.path else { return };
        // открытый файл мешает переименованию (Windows)
        g.file = None;
        let mut tmp = path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let skip = g.entries.len().saturating_sub(KEEP);
        let written = (|| -> std::io::Result<()> {
            let mut f = std::io::BufWriter::new(File::create(&tmp)?);
            for e in g.entries.iter().skip(skip) {
                let line = serde_json::to_string(e).map_err(std::io::Error::other)?;
                f.write_all(line.as_bytes())?;
                f.write_all(b"\n")?;
            }
            f.flush()?;
            // на диск до переименования: иначе сбой питания может оставить пустой журнал вместо старого
            f.get_ref().sync_all()?;
            drop(f);
            fs::rename(&tmp, path)
        })();
        if written.is_ok() {
            g.lines = g.entries.len() - skip;
        } else {
            let _ = fs::remove_file(&tmp);
            // не вышло: попробуем снова через тысячу записей, не на каждой
            g.lines = MAX_LINES - 1000;
        }
    }

    /// Список «Требует внимания» — в файл рядом с журналом, через временный файл и переименование. Ошибка записи
    /// не должна портить ответ Plex, поэтому молча гасится.
    fn save_attention(&self, g: &mut Inner) {
        let Some(path) = self.path.as_deref().map(attention_path) else { return };
        let mut rows: Vec<&Attention> = g.attention.values().collect();
        rows.sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.key.cmp(&b.key)));
        let Ok(text) = serde_json::to_string(&rows) else { return };
        let mut tmp = path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let written = (|| -> std::io::Result<()> {
            let mut f = File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.flush()?;
            drop(f);
            fs::rename(&tmp, &path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        g.attention_dirty = false;
        g.attention_saved = Some(std::time::Instant::now());
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        let mut g = self.lock();
        if g.attention_dirty {
            self.save_attention(&mut g);
        }
    }
}

/// Файл списка «Требует внимания» лежит рядом с файлом журнала.
fn attention_path(journal: &Path) -> PathBuf {
    journal.with_file_name(ATTENTION_FILE)
}

/// Список из файла; нет файла или он негоден — `None`. Строки старше 90 суток отбрасываются, строк не больше `MAX_ATTENTION`.
fn load_attention(path: &Path, now: i64) -> Option<HashMap<String, Attention>> {
    let rows: Vec<Attention> = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let mut map: HashMap<String, Attention> = rows.into_iter().filter(|a| a.ts >= now - MAX_AGE_SECS).map(|a| (a.key.clone(), a)).collect();
    trim_attention(&mut map);
    Some(map)
}

/// Больше `MAX_ATTENTION` строк — самые давние отбрасываются.
fn trim_attention(map: &mut HashMap<String, Attention>) {
    while map.len() > MAX_ATTENTION {
        let Some(oldest) = map.values().min_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.key.cmp(&b.key))).map(|a| a.key.clone()) else { break };
        map.remove(&oldest);
    }
}

/// Запись сопоставления меняет список: «не нашлось» ставит или заменяет строку папки, «нашлось» убирает, сбой и
/// описание провайдера не трогают. Сезон с известным именем файла ставит строку об именах (ключ с `naming:`) или,
/// если имя понятное, убирает её; эти строки с «не нашлось» друг друга не трогают. Возвращает, изменился ли список.
fn apply_attention(map: &mut HashMap<String, Attention>, e: &Entry) -> bool {
    if !e.kind.is_match() {
        return false;
    }
    let Some((key, title)) = folder_key(e) else { return false };
    match e.class {
        Class::Found => {
            // найдено из TMDB: строка остаётся, но уже другая — напоминание перенести карточку на Кинопоиск
            let mut changed = if e.tmdb {
                let row = Attention { key: key.clone(), title: title.clone(), reason: TMDB_ROW.to_string(), class: AttentionClass::Tmdb, ts: e.ts, kind: e.kind, kp_id: None, file: None };
                map.insert(key.clone(), row);
                trim_attention(map);
                true
            } else {
                map.remove(&key).is_some()
            };
            if let (Kind::MatchSeason, Some(naming)) = (e.kind, &e.naming) {
                let naming_key = format!("{NAMING_PREFIX}{key}");
                if naming.misread {
                    let file = naming.file.clone();
                    let reason = NameProblem::Misread.text().to_string();
                    let row = Attention { key: naming_key.clone(), title, reason, class: AttentionClass::Naming, ts: e.ts, kind: e.kind, kp_id: e.kp_id, file };
                    map.insert(naming_key, row);
                    trim_attention(map);
                    changed = true;
                } else {
                    changed |= map.remove(&naming_key).is_some();
                }
            }
            changed
        }
        Class::NotFound => {
            let row = Attention { key: key.clone(), title, reason: e.outcome.clone(), class: AttentionClass::NotFound, ts: e.ts, kind: e.kind, kp_id: e.kp_id, file: None };
            map.insert(key, row);
            trim_attention(map);
            true
        }
        Class::Error | Class::Info => false,
    }
}

/// Последние `n` знаков строки.
fn tail_chars(s: &str, n: usize) -> String {
    let count = s.chars().count();
    s.chars().skip(count.saturating_sub(n)).collect()
}

/// Файл для дописывания. Оборванная последняя строка (нет перевода строки) закрывается, чтобы новая не склеилась с ней.
fn open_for_append(path: &Path) -> Option<File> {
    let mut f = OpenOptions::new().create(true).read(true).append(true).open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len > 0 {
        let mut last = [0u8; 1];
        f.seek(SeekFrom::Start(len - 1)).ok()?;
        f.read_exact(&mut last).ok()?;
        if last[0] != b'\n' {
            f.write_all(b"\n").ok()?;
        }
    }
    Some(f)
}

/// Разбор одной строки файла; негодная (не JSON, обрывок, чужая форма) — `None`.
fn parse_line(raw: &[u8]) -> Option<Entry> {
    let mut e: Entry = serde_json::from_slice(raw).ok()?;
    e.what = e.kind.label().into();
    Some(e)
}

/// Хвост файла: не больше `KEEP` годных записей, читая с конца блоками. Возвращает записи (старые первыми), число
/// просмотренных непустых строк и признак «прочитан весь файл».
fn load_tail(path: &Path, now: i64) -> (VecDeque<Entry>, usize, bool) {
    let empty = (VecDeque::new(), 0, true);
    let Ok(mut f) = File::open(path) else { return empty };
    let Ok(len) = f.metadata().map(|m| m.len()) else { return empty };
    let oldest = now - MAX_AGE_SECS;
    let mut newest_first: Vec<Entry> = Vec::new();
    let mut seen = 0usize;
    // Одна строка: пустая — пропуск; годная и не старая — в список.
    fn take(raw: &[u8], oldest: i64, out: &mut Vec<Entry>, seen: &mut usize) {
        if raw.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        *seen += 1;
        if let Some(e) = parse_line(raw) {
            if e.ts >= oldest {
                out.push(e);
            }
        }
    }
    let mut pos = len;
    // начало строки, которая продолжается в предыдущем блоке
    let mut carry: Vec<u8> = Vec::new();
    // набрали `KEEP`, а нечитанное осталось
    let mut early = false;
    while pos > 0 {
        if newest_first.len() >= KEEP {
            early = true;
            break;
        }
        let size = (pos as usize).min(BLOCK);
        pos -= size as u64;
        let mut buf = vec![0u8; size];
        if f.seek(SeekFrom::Start(pos)).is_err() || f.read_exact(&mut buf).is_err() {
            return empty;
        }
        buf.extend_from_slice(&carry);
        let mut parts = buf.split(|b| *b == b'\n');
        // первый кусок может оказаться неполной строкой: ждёт предыдущий блок
        let head = parts.next().unwrap_or(&[]).to_vec();
        let rest: Vec<&[u8]> = parts.collect();
        for raw in rest.into_iter().rev() {
            if newest_first.len() >= KEEP {
                early = true;
                break;
            }
            take(raw, oldest, &mut newest_first, &mut seen);
        }
        carry = head;
    }
    if !early && pos == 0 {
        if newest_first.len() < KEEP {
            take(&carry, oldest, &mut newest_first, &mut seen);
        } else if !carry.iter().all(u8::is_ascii_whitespace) {
            early = true;
        }
    }
    let whole = !early && pos == 0;
    newest_first.reverse();
    (newest_first.into(), seen, whole)
}

/// Есть ли `needle` (уже нормализованный) в подсказке, итоге, названии или `kp-<номер>`.
fn mentions(e: &Entry, needle: &str) -> bool {
    norm(&e.hint).contains(needle)
        || norm(&e.outcome).contains(needle)
        || e.title.as_deref().is_some_and(|t| norm(t).contains(needle))
        || e.kp_id.is_some_and(|id| norm(&format!("kp-{id}")).contains(needle))
}

/// Ключ папки и её подсказка без «, сезон N[, серия M]»; `movie:` / `show:` разводят фильм и сериал с одним названием.
fn folder_key(e: &Entry) -> Option<(String, String)> {
    let mut title = e.hint.as_str();
    if let Some(i) = title.rfind(", сезон ") {
        if title[i + ", сезон ".len()..].starts_with(|c: char| c.is_ascii_digit()) {
            title = &title[..i];
        }
    }
    let n = norm(title);
    if n.is_empty() {
        return None;
    }
    let prefix = if e.kind == Kind::MatchMovie { "movie" } else { "show" };
    Some((format!("{prefix}:{n}"), title.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_and_control_text_is_cleaned() {
        let j = Journal::open(None);
        let messy = "a\u{1b}[31mb\0c\td\r\ne\u{7f}f\u{85}g";
        let clean = "a [31mb c d  e f g";
        j.record(Entry::now(Kind::Movie, Class::Found, messy, &"я".repeat(1000), false, 1));
        let e = &j.last(1)[0];
        assert_eq!(e.hint, clean, "управляющие знаки — пробелами");
        assert_eq!(e.outcome.chars().count(), 300, "не длиннее 300 знаков");
        assert_eq!(e.outcome, format!("{}…", "я".repeat(299)), "обрезано по границе знака, в конце «…»");
        j.record(Entry::now(Kind::Movie, Class::Found, &"ж".repeat(300), messy, false, 1));
        assert_eq!(j.last(1)[0].hint, "ж".repeat(300));
        assert_eq!(j.last(1)[0].outcome, clean);
    }

    #[test]
    fn unwritable_log_does_not_fail() {
        let dir = tempfile::tempdir().unwrap();
        // путь — это папка: открыть как файл нельзя; список «Требует внимания» ложится рядом, поэтому папка своя
        let path = dir.path().join("journal.jsonl");
        std::fs::create_dir(&path).unwrap();
        let j = Journal::open(Some(path));
        j.record(Entry::now(Kind::MatchMovie, Class::NotFound, "фильм", "не нашёл", false, 5));
        assert_eq!(j.last(1).len(), 1);
    }

    #[test]
    fn entry_serializes_camel_case() {
        let mut e = Entry::now(Kind::MatchSeason, Class::NotFound, "х", "у", true, 3);
        e.kp_id = Some(7);
        let v = serde_json::to_value(&e).unwrap();
        assert!(v.get("fromCache").is_some() && v.get("ms").is_some() && v.get("what").is_some());
        assert_eq!((v["kind"].as_str(), v["class"].as_str(), v["kpId"].as_i64()), (Some("matchSeason"), Some("notFound"), Some(7)));
        assert_eq!(v["what"], "сопоставление сезона");
    }

    #[test]
    fn folder_key_drops_season_part() {
        let mut e = Entry::now(Kind::MatchEpisode, Class::NotFound, "Место встречи Первая серия (1979), сезон 1, серия 2", "", false, 1);
        let (key, title) = folder_key(&e).unwrap();
        assert_eq!(title, "Место встречи Первая серия (1979)");
        assert_eq!(key, "show:место встречи первая серия 1979");
        e.kind = Kind::MatchMovie;
        assert!(folder_key(&e).unwrap().0.starts_with("movie:"));
        e.hint = String::new();
        assert!(folder_key(&e).is_none());
    }
}
