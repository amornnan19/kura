//! Saved connections, groups and query history, kept as JSON files in the data folder.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// How many history entries are kept (oldest dropped first).
pub const HISTORY_LIMIT: usize = 500;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Connection {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// "sqlite" | "postgres" | "mysql"
    pub driver: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub database: String,
    /// SQLite file path.
    #[serde(default)]
    pub file: String,
    /// "local" | "testing" | "development" | "staging" | "production"
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub group: String,
    /// Postgres/MySQL: require TLS.
    #[serde(default)]
    pub ssl: bool,
    /// 0 = off, 1 = ask before every change, 2 = read only.
    #[serde(default)]
    pub safe_mode: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct HistoryEntry {
    pub connection_id: String,
    pub connection_name: String,
    pub sql: String,
    pub at_ms: u64,
    pub ok: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Saved {
    #[serde(default)]
    pub connections: Vec<Connection>,
    #[serde(default)]
    pub groups: Vec<String>,
}

pub struct Store {
    dir: PathBuf,
    /// Held for each load, change, save of a JSON file so overlapping requests cannot lose updates.
    lock: Mutex<()>,
}

/// Both locks of a write: the in-process mutex and an advisory lock on `<dir>/.lock`, so a
/// second Kura process (two terminal UIs on one folder) cannot interleave its own
/// load-change-save. The file lock is released when this is dropped.
struct WriteGuard<'a> {
    file: std::fs::File,
    _mutex: MutexGuard<'a, ()>,
}

impl Drop for WriteGuard<'_> {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Create the data folder (and parents); on unix the last level is owner-only (0700).
fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    // An existing folder is tightened only when it is already Kura's own (it holds our
    // files); a folder passed with --data-dir that Kura did not make is left alone.
    let existed = dir.exists();
    let ours = ["connections.json", "history.json"].iter().any(|n| dir.join(n).exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir)?;
    if !existed || ours {
        restrict(dir, 0o700);
    }
    Ok(())
}

/// Write a new file readable by the owner only (unix).
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(bytes)
}

/// Tighten an existing path to `mode` (unix only; ignored if the path is missing).
fn restrict(path: &std::path::Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

fn unreadable(e: &dyn std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("Kura could not read connections.json ({e}). The file was left untouched; fix it, or restore the previous version from connections.json.bak, then reload.")
}

impl Store {
    pub fn new(dir: PathBuf) -> anyhow::Result<Self> {
        create_private_dir(&dir)?;
        let store = Self { dir, lock: Mutex::new(()) };
        for name in ["connections.json", "history.json"] {
            restrict(&store.path(name), 0o600);
        }
        Ok(store)
    }

    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The lock guards plain data on disk, so a panic elsewhere must not wedge it.
    fn guard(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take the in-process lock, then the cross-process one. Reads do not call this.
    fn write_guard(&self) -> anyhow::Result<WriteGuard<'_>> {
        let mutex = self.guard();
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(self.path(".lock"))?;
        file.lock()?;
        Ok(WriteGuard { file, _mutex: mutex })
    }

    fn write_bytes(&self, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
        let tmp = self.path(&format!("{name}.{}.tmp", uuid::Uuid::new_v4()));
        let written = write_private(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, self.path(name)));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written?;
        Ok(())
    }

    fn write_json<T: Serialize>(&self, name: &str, value: &T) -> anyhow::Result<()> {
        self.write_bytes(name, &serde_json::to_vec_pretty(value)?)
    }

    /// Saved connections. A missing file is empty; an unreadable one is an error and is never overwritten.
    pub fn load(&self) -> anyhow::Result<Saved> {
        let bytes = match std::fs::read(self.path("connections.json")) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Saved::default()),
            Err(e) => return Err(unreadable(&e)),
        };
        serde_json::from_slice(&bytes).map_err(|e| unreadable(&e))
    }

    /// Load, change and save `connections.json` as one step; the change must not `.await`.
    pub fn update<F, T>(&self, f: F) -> anyhow::Result<T>
    where
        F: FnOnce(&mut Saved) -> anyhow::Result<T>,
    {
        let _guard = self.write_guard()?;
        let mut saved = self.load()?;
        let out = f(&mut saved)?;
        self.save(&saved)?;
        Ok(out)
    }

    /// Write `connections.json`, first keeping the previous file as `connections.json.bak`.
    fn save(&self, saved: &Saved) -> anyhow::Result<()> {
        if let Ok(old) = std::fs::read(self.path("connections.json")) {
            self.write_bytes("connections.json.bak", &old)?;
        }
        self.write_json("connections.json", saved)
    }

    /// Query history. A file that does not parse is moved aside and history starts over;
    /// any other read error is returned and the file is left alone.
    #[allow(dead_code)] // reached through Core::history, which the terminal UI does not call yet
    pub fn history(&self) -> anyhow::Result<Vec<HistoryEntry>> {
        let _guard = self.guard();
        self.history_locked()
    }

    /// `history` for a caller that already holds the store lock.
    fn history_locked(&self) -> anyhow::Result<Vec<HistoryEntry>> {
        let path = self.path("history.json");
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => anyhow::bail!("Kura could not read history.json ({e}). The file was left untouched."),
        };
        match serde_json::from_slice(&bytes) {
            Ok(h) => Ok(h),
            Err(e) => {
                let mut aside = format!("history.json.corrupt-{}", now_ms());
                if self.path(&aside).exists() {
                    aside = format!("{aside}-{}", uuid::Uuid::new_v4());
                }
                let _ = std::fs::rename(&path, self.path(&aside));
                eprintln!("kura: history.json could not be read ({e}); moved it to {aside} and started a new history");
                Ok(Vec::new())
            }
        }
    }

    /// Append an entry. Callers ignore the result, so a failure is also logged here.
    pub fn push_history(&self, entry: HistoryEntry) -> anyhow::Result<()> {
        let r = self.push_history_inner(entry);
        if let Err(e) = &r {
            eprintln!("kura: history not saved: {e}");
        }
        r
    }

    fn push_history_inner(&self, entry: HistoryEntry) -> anyhow::Result<()> {
        let _guard = self.write_guard()?;
        let mut all = self.history_locked()?;
        all.push(entry);
        if all.len() > HISTORY_LIMIT {
            let drop = all.len() - HISTORY_LIMIT;
            all.drain(0..drop);
        }
        self.write_json("history.json", &all)
    }

    #[allow(dead_code)] // reached through Core::history, which the terminal UI does not call yet
    pub fn clear_history(&self) -> anyhow::Result<()> {
        let _guard = self.write_guard()?;
        self.write_json("history.json", &Vec::<HistoryEntry>::new())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(p: &std::path::Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kura-store-{tag}-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn files_and_dir_are_owner_only() {
        let dir = temp_dir("new");
        let store = Store::new(dir.clone()).unwrap();
        let saved = Saved { connections: vec![Connection { id: "a".into(), driver: "sqlite".into(), password: "pw".into(), ..Default::default() }], groups: vec![] };
        store.update(|s| { *s = saved.clone(); Ok(()) }).unwrap();
        store.push_history(HistoryEntry::default()).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("connections.json")), 0o600);
        assert_eq!(mode(&dir.join("history.json")), 0o600);
        let leftovers = std::fs::read_dir(&dir).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".tmp")).count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_tightens_existing_files() {
        let dir = temp_dir("old");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["connections.json", "history.json"] {
            std::fs::write(dir.join(name), "[]").unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        Store::new(dir.clone()).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("connections.json")), 0o600);
        assert_eq!(mode(&dir.join("history.json")), 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_leaves_a_foreign_folder_alone() {
        let dir = temp_dir("foreign");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        Store::new(dir.clone()).unwrap();
        assert_eq!(mode(&dir), 0o755);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_connections_file_is_never_overwritten() {
        let dir = temp_dir("corrupt");
        let store = Store::new(dir.clone()).unwrap();
        let file = dir.join("connections.json");
        std::fs::write(&file, b"{ not json").unwrap();
        let err = store.load().unwrap_err().to_string();
        assert!(err.contains("could not read connections.json") && err.contains("left untouched"), "{err}");
        assert!(store.update(|s| { s.groups.push("g".into()); Ok(()) }).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{ not json");
        assert!(!dir.join("connections.json.bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_connections_file_is_empty() {
        let dir = temp_dir("missing");
        let store = Store::new(dir.clone()).unwrap();
        assert!(store.load().unwrap().connections.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_keeps_a_private_backup_of_the_previous_file() {
        let dir = temp_dir("bak");
        let store = Store::new(dir.clone()).unwrap();
        store.update(|s| { s.groups.push("one".into()); Ok(()) }).unwrap();
        let before = std::fs::read(dir.join("connections.json")).unwrap();
        store.update(|s| { s.groups.push("two".into()); Ok(()) }).unwrap();
        let bak = dir.join("connections.json.bak");
        assert_eq!(std::fs::read(&bak).unwrap(), before);
        assert_eq!(mode(&bak), 0o600);
        assert_eq!(store.load().unwrap().groups, vec!["one", "two"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlapping_updates_do_not_lose_each_other() {
        let dir = temp_dir("race");
        let store = std::sync::Arc::new(Store::new(dir.clone()).unwrap());
        let handles: Vec<_> = (0..20)
            .map(|i| {
                let store = store.clone();
                std::thread::spawn(move || {
                    store
                        .update(|s| {
                            s.connections.push(Connection { id: i.to_string(), driver: "sqlite".into(), ..Default::default() });
                            Ok(())
                        })
                        .unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(store.load().unwrap().connections.len(), 20);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_stores_on_one_folder_do_not_lose_updates() {
        let dir = temp_dir("twostores");
        let a = std::sync::Arc::new(Store::new(dir.clone()).unwrap());
        let b = std::sync::Arc::new(Store::new(dir.clone()).unwrap());
        let handles: Vec<_> = (0..40)
            .map(|i| {
                let store = if i % 2 == 0 { a.clone() } else { b.clone() };
                std::thread::spawn(move || {
                    store
                        .update(|s| {
                            s.connections.push(Connection { id: i.to_string(), driver: "sqlite".into(), ..Default::default() });
                            Ok(())
                        })
                        .unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(a.load().unwrap().connections.len(), 40);
        assert_eq!(b.load().unwrap().connections.len(), 40);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_history_is_moved_aside_and_restarted() {
        let dir = temp_dir("hist");
        let store = Store::new(dir.clone()).unwrap();
        std::fs::write(dir.join("history.json"), b"garbage").unwrap();
        assert!(store.history().unwrap().is_empty());
        let aside: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("history.json.corrupt-"))
            .collect();
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert_eq!(std::fs::read(dir.join(&aside[0])).unwrap(), b"garbage");
        store.push_history(HistoryEntry { sql: "select 1".into(), ..Default::default() }).unwrap();
        assert_eq!(store.history().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_history_is_an_error_and_never_overwritten() {
        let dir = temp_dir("histro");
        let store = Store::new(dir.clone()).unwrap();
        store.push_history(HistoryEntry { sql: "select 1".into(), ..Default::default() }).unwrap();
        let path = dir.join("history.json");
        let before = std::fs::read(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root can read a 000 file; then the case cannot be built here.
        if std::fs::read(&path).is_ok() {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        assert!(store.history().is_err());
        assert!(store.push_history(HistoryEntry { sql: "select 2".into(), ..Default::default() }).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_corrupt_renames_in_one_millisecond_keep_both_files() {
        let dir = temp_dir("histtwo");
        let store = Store::new(dir.clone()).unwrap();
        // Pre-create the name a rename in this millisecond would pick, for every nearby ms.
        let now = now_ms();
        for ms in now..now + 2000 {
            std::fs::write(dir.join(format!("history.json.corrupt-{ms}")), b"old").unwrap();
        }
        std::fs::write(dir.join("history.json"), b"garbage").unwrap();
        assert!(store.history().unwrap().is_empty());
        let aside: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("history.json.corrupt-"))
            .collect();
        assert_eq!(aside.len(), 2001, "{}", aside.len());
        assert_eq!(aside.iter().filter(|n| std::fs::read(dir.join(n)).unwrap() == b"garbage").count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
