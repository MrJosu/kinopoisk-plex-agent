//! «Подмены»: откуда взяты части карточек, которые пришли не с карточки Кинопоиска, — вся карточка из TMDB, обложка
//! из TMDB, фон из TMDB или кадр Кинопоиска вместо фона, фото людей из TMDB (обрезка по лицу — не подмена). Запись на
//! название обновляется при каждой сборке карточки фильма или сериала; название, у которого всё с Кинопоиска, из списка
//! уходит. Хранится в `substitutes.json` в папке данных, как список «Требует внимания»: в памяти, в файл — через
//! временный файл и переименование, не чаще раза в 2 секунды (и при остановке). Не больше 5000 названий: самые
//! давние уходят. «Очистить кэш» список не трогает — он сам обновляется по мере обновления карточек.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Имя файла в папке данных.
pub const FILE: &str = "substitutes.json";
/// Названий в списке не больше стольких.
const MAX_TITLES: usize = 5000;
/// Не чаще чем раз в столько список пишется в файл.
const SAVE_GAP: Duration = Duration::from_secs(2);

/// Фильм или сериал.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TitleType {
    Movie,
    Show,
}

/// Откуда вся карточка.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CardSource {
    Kinopoisk,
    Tmdb,
}

/// Откуда обложка (`none` — её нет вовсе).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PosterSource {
    Kinopoisk,
    Tmdb,
    None,
}

/// Откуда фон: обложка-фон Кинопоиска, фон TMDB, первый кадр Кинопоиска или фона нет.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackgroundSource {
    Kinopoisk,
    Tmdb,
    Still,
    None,
}

/// Откуда части одной карточки.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    /// ratingKey карточки: `kp-41519` или `tmdb-603`.
    pub key: String,
    pub kind: TitleType,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    pub card: CardSource,
    pub poster: PosterSource,
    pub background: BackgroundSource,
    /// Людей с фото из TMDB и всего людей в карточке.
    pub photos_tmdb: usize,
    pub photos_total: usize,
    /// Unix-время последней сборки карточки, секунды.
    pub ts: i64,
}

/// Какая часть подменена — для отбора в API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Card,
    Poster,
    Background,
    Still,
    Photos,
}

impl Part {
    pub fn parse(s: &str) -> Option<Part> {
        Some(match s {
            "card" => Part::Card,
            "poster" => Part::Poster,
            "background" => Part::Background,
            "still" => Part::Still,
            "photos" => Part::Photos,
            _ => return None,
        })
    }
}

impl Record {
    /// Название и вид в ключе списка: у фильма и сериала номера не пересекаются, но вид всё равно в ключе.
    fn id(&self) -> String {
        let kind = match self.kind {
            TitleType::Movie => "movie",
            TitleType::Show => "show",
        };
        format!("{kind}:{}", self.key)
    }

    /// Есть ли эта подмена.
    pub fn has(&self, part: Part) -> bool {
        match part {
            Part::Card => self.card == CardSource::Tmdb,
            Part::Poster => self.poster == PosterSource::Tmdb,
            Part::Background => self.background == BackgroundSource::Tmdb,
            Part::Still => self.background == BackgroundSource::Still,
            Part::Photos => self.photos_tmdb > 0,
        }
    }

    /// Всё с Кинопоиска (или части нет вовсе): подмен нет.
    pub fn plain(&self) -> bool {
        ![Part::Card, Part::Poster, Part::Background, Part::Still, Part::Photos].into_iter().any(|p| self.has(p))
    }

    /// Подмены словами, через запятую: «карточка — TMDB, фон — кадр с Кинопоиска, фото актёров — TMDB: 22 из 30».
    /// Подмен нет — `None`.
    pub fn summary(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if self.has(Part::Card) {
            parts.push("карточка — TMDB".into());
        }
        if self.has(Part::Poster) {
            parts.push("обложка — TMDB".into());
        }
        if self.has(Part::Background) {
            parts.push("фон — TMDB".into());
        }
        if self.has(Part::Still) {
            parts.push("фон — кадр с Кинопоиска".into());
        }
        if self.has(Part::Photos) {
            parts.push(format!("фото актёров — TMDB: {} из {}", self.photos_tmdb, self.photos_total));
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// Сколько названий с каждой подменой.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub titles: usize,
    pub card: usize,
    pub poster: usize,
    pub background: usize,
    pub still: usize,
    pub photos: usize,
}

struct State {
    map: HashMap<String, Record>,
    dirty: bool,
    saved: Option<Instant>,
}

pub struct SubstituteStore {
    path: Option<PathBuf>,
    gap: Duration,
    inner: Mutex<State>,
}

impl SubstituteStore {
    /// Список из файла (`None` — только в памяти). Файла нет или он негоден — список пуст.
    pub fn open(path: Option<PathBuf>) -> SubstituteStore {
        let map = path
            .as_deref()
            .and_then(|p| fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<Vec<Record>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|r| !r.plain())
            .map(|r| (r.id(), r))
            .collect();
        let mut state = State { map, dirty: false, saved: None };
        trim(&mut state.map);
        SubstituteStore { path, gap: SAVE_GAP, inner: Mutex::new(state) }
    }

    /// Другой промежуток между записями файла (в тестах).
    pub fn with_save_gap(mut self, gap: Duration) -> SubstituteStore {
        self.gap = gap;
        self
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Запись о карточке: с подменами — ставится (заменяет прежнюю), без подмен — прежняя убирается.
    pub fn record(&self, r: Record) {
        let mut g = self.lock();
        let id = r.id();
        if r.plain() {
            if g.map.remove(&id).is_none() {
                return;
            }
        } else {
            g.map.insert(id, r);
            trim(&mut g.map);
        }
        g.dirty = true;
        self.flush_if_due(&mut g);
    }

    /// Названия с подменами, новые первыми.
    pub fn list(&self) -> Vec<Record> {
        let mut g = self.lock();
        self.flush_if_due(&mut g);
        let mut list: Vec<Record> = g.map.values().cloned().collect();
        list.sort_by(|a, b| b.ts.cmp(&a.ts).then_with(|| a.key.cmp(&b.key)));
        list
    }

    /// Сколько названий с каждой подменой.
    pub fn totals(&self) -> Totals {
        let g = self.lock();
        let count = |p: Part| g.map.values().filter(|r| r.has(p)).count();
        Totals { titles: g.map.len(), card: count(Part::Card), poster: count(Part::Poster), background: count(Part::Background), still: count(Part::Still), photos: count(Part::Photos) }
    }

    fn flush_if_due(&self, g: &mut State) {
        if g.dirty && g.saved.is_none_or(|at| at.elapsed() >= self.gap) {
            self.save(g);
        }
    }

    /// Через временный файл и переименование: читающий не увидит недописанного. Не записалось — не беда.
    fn save(&self, g: &mut State) {
        g.dirty = false;
        g.saved = Some(Instant::now());
        let Some(path) = &self.path else { return };
        let mut rows: Vec<&Record> = g.map.values().collect();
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
            fs::rename(&tmp, path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}

impl Drop for SubstituteStore {
    fn drop(&mut self) {
        let mut g = self.lock();
        if g.dirty {
            self.save(&mut g);
        }
    }
}

/// Больше `MAX_TITLES` — самые давние уходят.
fn trim(map: &mut HashMap<String, Record>) {
    if map.len() <= MAX_TITLES {
        return;
    }
    let mut by_age: Vec<(i64, String)> = map.iter().map(|(id, r)| (r.ts, id.clone())).collect();
    by_age.sort();
    for (_, id) in by_age.into_iter().take(map.len() - MAX_TITLES) {
        map.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(key: &str, ts: i64, background: BackgroundSource, photos: usize) -> Record {
        Record {
            key: key.into(),
            kind: TitleType::Movie,
            title: format!("Название {key}"),
            year: Some(1997),
            card: CardSource::Kinopoisk,
            poster: PosterSource::Kinopoisk,
            background,
            photos_tmdb: photos,
            photos_total: 30,
            ts,
        }
    }

    #[test]
    fn plain_cards_leave_the_list_and_substitutes_stay() {
        let store = SubstituteStore::open(None);
        store.record(rec("kp-1", 1, BackgroundSource::Kinopoisk, 0));
        assert!(store.list().is_empty(), "всё с Кинопоиска — в список не попадает");
        store.record(rec("kp-1", 2, BackgroundSource::Still, 0));
        store.record(rec("kp-2", 3, BackgroundSource::None, 22));
        let list = store.list();
        assert_eq!(list.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["kp-2", "kp-1"], "новые первыми");
        assert_eq!(list[0].summary().as_deref(), Some("фото актёров — TMDB: 22 из 30"));
        assert_eq!(list[1].summary().as_deref(), Some("фон — кадр с Кинопоиска"));
        // обновление той же карточки заменяет запись; стала чистой — уходит
        store.record(rec("kp-1", 4, BackgroundSource::Tmdb, 0));
        assert_eq!(store.list().iter().find(|r| r.key == "kp-1").unwrap().background, BackgroundSource::Tmdb);
        store.record(rec("kp-1", 5, BackgroundSource::Kinopoisk, 0));
        assert_eq!(store.list().len(), 1);
        assert_eq!(store.totals(), Totals { titles: 1, photos: 1, ..Default::default() });
        // фильм и сериал с одним ключом — разные записи
        store.record(Record { kind: TitleType::Show, ..rec("kp-2", 6, BackgroundSource::Still, 0) });
        assert_eq!(store.list().len(), 2);
        let all = Record { card: CardSource::Tmdb, poster: PosterSource::Tmdb, ..rec("tmdb-9", 7, BackgroundSource::Tmdb, 3) };
        assert_eq!(all.summary().as_deref(), Some("карточка — TMDB, обложка — TMDB, фон — TMDB, фото актёров — TMDB: 3 из 30"));
    }

    #[test]
    fn list_is_capped_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        {
            let store = SubstituteStore::open(Some(path.clone())).with_save_gap(Duration::from_secs(3600));
            for i in 0..(MAX_TITLES + 3) {
                store.record(rec(&format!("kp-{i}"), i as i64, BackgroundSource::Still, 0));
            }
            assert_eq!(store.list().len(), MAX_TITLES);
            assert!(store.list().iter().all(|r| r.key != "kp-0" && r.key != "kp-2"), "самые давние ушли");
        }
        // при остановке дописано; после перезапуска — то же
        let store = SubstituteStore::open(Some(path.clone()));
        assert_eq!(store.list().len(), MAX_TITLES);
        assert_eq!(store.list()[0].key, format!("kp-{}", MAX_TITLES + 2));
        assert!(!dir.path().join("substitutes.json.tmp").exists());
        // негодный файл — пустой список, не сбой
        drop(store);
        fs::write(&path, "не json").unwrap();
        assert!(SubstituteStore::open(Some(path)).list().is_empty());
    }
}
