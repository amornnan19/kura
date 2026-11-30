//! Saved connections, groups and query history, kept as JSON files in the data folder.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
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

impl Store {
    pub fn new(dir: PathBuf) -> anyhow::Result<Self> {
        create_private_dir(&dir)?;
        let store = Self { dir };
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

    fn write_json<T: Serialize>(&self, name: &str, value: &T) -> anyhow::Result<()> {
        let tmp = self.path(&format!("{name}.{}.tmp", uuid::Uuid::new_v4()));
        let bytes = serde_json::to_vec_pretty(value)?;
        let written = write_private(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, self.path(name)));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written?;
        Ok(())
    }

    pub fn load(&self) -> Saved {
        std::fs::read(self.path("connections.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, saved: &Saved) -> anyhow::Result<()> {
        self.write_json("connections.json", saved)
    }

    pub fn history(&self) -> Vec<HistoryEntry> {
        std::fs::read(self.path("history.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn push_history(&self, entry: HistoryEntry) -> anyhow::Result<()> {
        let mut all = self.history();
        all.push(entry);
        if all.len() > HISTORY_LIMIT {
            let drop = all.len() - HISTORY_LIMIT;
            all.drain(0..drop);
        }
        self.write_json("history.json", &all)
    }

    pub fn clear_history(&self) -> anyhow::Result<()> {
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
        store.save(&saved).unwrap();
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
}
