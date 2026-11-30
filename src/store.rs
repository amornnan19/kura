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

impl Store {
    pub fn new(dir: PathBuf) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn write_json<T: Serialize>(&self, name: &str, value: &T) -> anyhow::Result<()> {
        let tmp = self.path(&format!("{name}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
        std::fs::rename(tmp, self.path(name))?;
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
