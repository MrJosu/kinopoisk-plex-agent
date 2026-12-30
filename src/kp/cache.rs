//! Дисковый кэш сырых ответов Кинопоиска: один JSON-файл на ключ.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use serde::{Deserialize, Serialize};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
struct Entry {
    at: i64,
    body: String,
}

/// Сколько помнится подсчёт записей и размера кэша.
const STATS_MEMORY: std::time::Duration = std::time::Duration::from_secs(30);

pub struct DiskCache {
    dir: PathBuf,
    /// Запоминается, когда и что насчитано: страница спрашивает об этом каждые 10 с у каждой открытой вкладки.
    stats: Mutex<Option<(Instant, CacheStats)>>,
}

/// Сколько в кэше записей и байтов.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    pub entries: usize,
    pub bytes: u64,
}

impl DiskCache {
    pub fn new(dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        Ok(Self { dir, stats: Mutex::new(None) })
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{}.json", key.replace(':', "_")))
    }

    fn read(&self, key: &str) -> Option<Entry> {
        let raw = fs::read_to_string(self.path(key)).ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// Свежая запись; устаревшую не удаляет — она нужна `get_stale` при сбое API.
    pub fn get(&self, key: &str, ttl_secs: i64, now: i64) -> Option<String> {
        let e = self.read(key)?;
        (now.saturating_sub(e.at) <= ttl_secs).then_some(e.body)
    }

    /// Запись любого возраста.
    pub fn get_stale(&self, key: &str) -> Option<String> {
        self.read(key).map(|e| e.body)
    }

    pub fn put(&self, key: &str, body: &str, now: i64) -> io::Result<()> {
        let json = serde_json::to_string(&Entry { at: now, body: body.to_owned() })
            .map_err(io::Error::other)?;
        let target = self.path(key);
        // уникальное имя: параллельные put одного ключа не делят временный файл
        let tmp = self.dir.join(format!(
            "{}.{}.{}.tmp",
            key.replace(':', "_"),
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&tmp, json)?;
        let mut res = fs::rename(&tmp, &target);
        // на Windows замена файла, который читают в этот момент, может ненадолго отказать
        for _ in 0..5 {
            if res.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            res = fs::rename(&tmp, &target);
        }
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }

    /// Удаляет всё, что кэшировано про фильм; возвращает число удалённых файлов.
    pub fn forget_film(&self, id: i64) -> usize {
        let exact = [
            format!("film_{id}.json"),
            format!("staff_{id}.json"),
            format!("dist_{id}.json"),
            format!("seasons_{id}.json"),
            // точка отсчёта возраста и отметка «такого номера нет»
            format!("age_{id}.json"),
            format!("missing_{id}.json"),
            // настоящая ли обложка: у свежего названия она могла появиться
            format!("poster-ok2-{id}.json"),
        ];
        let images = format!("images_{id}_");
        let mut n = 0;
        for (name, path) in self.files() {
            let hit = exact.contains(&name) || (name.starts_with(&images) && name.ends_with(".json"));
            if hit && fs::remove_file(path).is_ok() {
                n += 1;
            }
        }
        self.forget_stats();
        n
    }

    /// Убирает записи, у которых имя файла начинается с одного из `prefixes` (ключ с `_` вместо `:`), а время записи
    /// старше `max_age_secs`; сколько убрано. Запись, которую не прочесть, не трогается. Обход папки и чтение файлов —
    /// работа с диском: вызывать из `spawn_blocking`.
    pub fn forget_older_than(&self, prefixes: &[&str], max_age_secs: i64, now: i64) -> usize {
        let mut n = 0;
        for (name, path) in self.files() {
            if !prefixes.iter().any(|p| name.starts_with(p)) {
                continue;
            }
            let Some(entry) = fs::read_to_string(&path).ok().and_then(|raw| serde_json::from_str::<Entry>(&raw).ok()) else { continue };
            if now.saturating_sub(entry.at) > max_age_secs && fs::remove_file(&path).is_ok() {
                n += 1;
            }
        }
        self.forget_stats();
        n
    }

    /// Убирает все отметки «такого номера нет» (`missing:*`) любого возраста; сколько убрано. Вызывается при запуске:
    /// после перезапуска Кинопоиск всегда спрашивается заново. Остальные записи не трогаются. Работа с диском.
    pub fn forget_missing(&self) -> usize {
        self.forget_prefix("missing_")
    }

    /// Убирает записи любого возраста, у которых имя файла начинается с `prefix`; сколько убрано. Работа с диском.
    pub fn forget_prefix(&self, prefix: &str) -> usize {
        let mut n = 0;
        for (name, path) in self.files() {
            if name.starts_with(prefix) && fs::remove_file(&path).is_ok() {
                n += 1;
            }
        }
        self.forget_stats();
        n
    }

    pub fn clear(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        for (_, path) in self.files() {
            let _ = fs::remove_file(path);
        }
        self.forget_stats();
        Ok(())
    }

    /// Сколько записей (файлов) в кэше.
    pub fn entries(&self) -> usize {
        self.files().count()
    }

    pub fn size_bytes(&self) -> u64 {
        self.files()
            .filter_map(|(_, p)| fs::metadata(p).ok())
            .map(|m| m.len())
            .sum()
    }

    /// Один обход папки: сколько записей и байтов.
    pub fn stats(&self) -> CacheStats {
        let (mut entries, mut bytes) = (0, 0);
        for (_, path) in self.files() {
            entries += 1;
            bytes += fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        }
        CacheStats { entries, bytes }
    }

    /// То же, но не чаще раза в 30 с (и сразу заново после очистки или «забыть»). Обход папки — работа с диском:
    /// вызывать из `spawn_blocking`.
    pub fn stats_remembered(&self) -> CacheStats {
        if let Some((at, s)) = *self.stats.lock().unwrap_or_else(|p| p.into_inner()) {
            if at.elapsed() < STATS_MEMORY {
                return s;
            }
        }
        let s = self.stats();
        *self.stats.lock().unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), s));
        s
    }

    fn forget_stats(&self) {
        *self.stats.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Файлы кэша (без временных): имя и путь.
    fn files(&self) -> impl Iterator<Item = (String, PathBuf)> {
        fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.ends_with(".json").then(|| (name, e.path()))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache() -> (tempfile::TempDir, DiskCache) {
        let d = tempfile::tempdir().unwrap();
        let c = DiskCache::new(d.path().join("cache")).unwrap();
        (d, c)
    }

    #[test]
    fn fresh_stale_and_forget() {
        let d = tempfile::tempdir().unwrap();
        let c = DiskCache::new(d.path().join("cache")).unwrap();
        c.put("film:41519", "{\"a\":1}", 1000).unwrap();
        assert_eq!(c.get("film:41519", 100, 1050).as_deref(), Some("{\"a\":1}"));
        assert_eq!(c.get("film:41519", 100, 1101), None); // устарело
        assert_eq!(c.get_stale("film:41519").as_deref(), Some("{\"a\":1}"));
        c.put("images:41519:POSTER", "[]", 1000).unwrap();
        c.put("film:415190", "{}", 1000).unwrap();
        assert_eq!(c.forget_film(41519), 2); // 415190 не тронут
        assert!(c.get_stale("film:415190").is_some());
    }

    #[test]
    fn stats_are_one_walk_remembered_and_dropped_by_clear_and_forget() {
        let (_d, c) = cache();
        c.put("film:1", "{}", 1).unwrap();
        let first = c.stats_remembered();
        assert_eq!((first.entries, first.bytes > 0), (1, true));
        assert_eq!(first, c.stats());
        c.put("film:2", "{}", 1).unwrap();
        assert_eq!(c.stats_remembered().entries, 1, "помнится 30 с");
        assert_eq!(c.stats().entries, 2);
        c.forget_film(1);
        assert_eq!(c.stats_remembered().entries, 1, "после «забыть» посчитано заново");
        c.put("film:3", "{}", 1).unwrap();
        c.clear().unwrap();
        assert_eq!(c.stats_remembered(), CacheStats { entries: 0, bytes: 0 });
    }

    #[test]
    fn forget_film_removes_all_kinds_of_one_film() {
        let (_d, c) = cache();
        for k in ["film:7", "staff:7", "dist:7", "images:7:POSTER", "images:7:STILL", "staff:77", "images:77:POSTER"] {
            c.put(k, "{}", 1).unwrap();
        }
        assert_eq!(c.forget_film(7), 5);
        assert!(c.get_stale("staff:77").is_some());
        assert!(c.get_stale("images:77:POSTER").is_some());
        assert_eq!(c.get_stale("images:7:STILL"), None);
    }

    #[test]
    fn forget_film_drops_seasons() {
        let (_d, c) = cache();
        for k in ["film:7", "seasons:7", "seasons:77"] {
            c.put(k, "{}", 1).unwrap();
        }
        assert_eq!(c.forget_film(7), 2);
        assert_eq!(c.get_stale("seasons:7"), None);
        assert!(c.get_stale("seasons:77").is_some());
    }

    #[test]
    fn broken_file_is_a_miss() {
        let (d, c) = cache();
        fs::write(d.path().join("cache").join("film_1.json"), "это не json {{{").unwrap();
        assert_eq!(c.get("film:1", 100, 10), None);
        assert_eq!(c.get_stale("film:1"), None);
        // пустой файл и JSON не того вида — тоже промах
        fs::write(d.path().join("cache").join("film_2.json"), "").unwrap();
        fs::write(d.path().join("cache").join("film_3.json"), "{\"x\":1}").unwrap();
        assert_eq!(c.get_stale("film:2"), None);
        assert_eq!(c.get_stale("film:3"), None);
    }

    #[test]
    fn garbage_at_does_not_overflow_and_is_stale() {
        let (d, c) = cache();
        let dir = d.path().join("cache");
        fs::write(dir.join("film_1.json"), format!("{{\"at\":{},\"body\":\"x\"}}", i64::MIN)).unwrap();
        assert_eq!(c.get("film:1", 100, 10), None);
        assert_eq!(c.get_stale("film:1").as_deref(), Some("x"));
        assert_eq!(c.get("film:1", 100, i64::MAX), None); // разность тоже не переполняется
    }

    #[test]
    fn missing_key_is_a_miss() {
        let (_d, c) = cache();
        assert_eq!(c.get("film:9", 100, 10), None);
        assert_eq!(c.get_stale("film:9"), None);
    }

    #[test]
    fn put_overwrites_existing_key() {
        let (_d, c) = cache();
        c.put("film:1", "old", 1000).unwrap();
        c.put("film:1", "new", 2000).unwrap();
        assert_eq!(c.get("film:1", 100, 2050).as_deref(), Some("new"));
        assert_eq!(c.get("film:1", 100, 1050), Some("new".into())); // at=2000, now раньше at — ещё свежо
    }

    #[test]
    fn put_leaves_no_temp_files() {
        let (d, c) = cache();
        c.put("film:1", "a", 1).unwrap();
        c.put("film:1", "b", 2).unwrap();
        let names: Vec<_> = fs::read_dir(d.path().join("cache"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["film_1.json".to_string()]);
    }

    #[test]
    fn concurrent_puts_of_one_key_stay_valid() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (_d, c) = cache();
        let ok = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for i in 0..8 {
                let (c, ok) = (&c, &ok);
                s.spawn(move || {
                    for j in 0..20 {
                        // в Windows замена файла может не удаться, пока другая нить держит его: боевой код ошибки записи
                        // игнорирует, поэтому тут важно не «каждая запись удалась», а «файл после гонки целый»
                        if c.put("film:1", &format!("{{\"w\":{i},\"n\":{j}}}"), 5).is_ok() {
                            ok.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                });
            }
        });
        assert!(ok.load(Ordering::Relaxed) > 0, "хотя бы одна запись удалась");
        let body = c.get_stale("film:1").expect("файл целый");
        let written: Vec<String> = (0..8).flat_map(|i| (0..20).map(move |j| format!("{{\"w\":{i},\"n\":{j}}}"))).collect();
        assert!(written.contains(&body), "в файле ровно одно из записанных тел, а не обрывок: {body}");
    }

    #[test]
    fn clear_removes_files_but_keeps_dir_usable() {
        let (d, c) = cache();
        c.put("film:1", "{}", 1).unwrap();
        c.put("search:abc", "{}", 1).unwrap();
        c.clear().unwrap();
        assert_eq!(c.get_stale("film:1"), None);
        assert_eq!(c.size_bytes(), 0);
        assert!(d.path().join("cache").is_dir());
        c.put("film:1", "{}", 2).unwrap();
        assert!(c.get_stale("film:1").is_some());
    }

    #[test]
    fn size_bytes_sums_cache_files() {
        let (d, c) = cache();
        assert_eq!(c.size_bytes(), 0);
        c.put("film:1", "aaaa", 1).unwrap();
        c.put("film:2", "bbbbbb", 1).unwrap();
        let expected: u64 = fs::read_dir(d.path().join("cache"))
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len())
            .sum();
        assert!(expected > 10);
        assert_eq!(c.size_bytes(), expected);
    }
}
