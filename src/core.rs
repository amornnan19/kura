//! Kura's rules, independent of any front end: Safe Mode, read-only pools, key checks on
//! commit, password handling, history and the open sessions. The terminal UI calls these
//! methods; so can any other front end.

use crate::{db, ops, store};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Instant;
use tokio::sync::RwLock;

/// Why an operation failed. `needs_confirm` carries the SQL a Safe Mode level 1 connection
/// wants confirmed before it runs.
#[derive(Debug, Clone)]
pub struct CoreError {
    pub message: String,
    pub needs_confirm: Option<Vec<String>>,
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CoreError {}

impl CoreError {
    fn plain(e: impl std::fmt::Display) -> Self {
        CoreError { message: e.to_string(), needs_confirm: None }
    }
}

impl From<anyhow::Error> for CoreError {
    fn from(e: anyhow::Error) -> Self {
        CoreError::plain(e)
    }
}

impl From<sqlx::Error> for CoreError {
    fn from(e: sqlx::Error) -> Self {
        CoreError::plain(e)
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(e: serde_json::Error) -> Self {
        CoreError::plain(e)
    }
}

fn err(msg: &str) -> CoreError {
    CoreError { message: msg.to_string(), needs_confirm: None }
}

pub type CoreResult = Result<Value, CoreError>;

/// Apply the connection's Safe Mode to SQL about to run.
fn guard(c: &store::Connection, writes: bool, confirmed: bool, sql: &[String]) -> Result<(), CoreError> {
    match ops::safe_check(c.safe_mode, writes, confirmed) {
        ops::SafeVerdict::Go => Ok(()),
        ops::SafeVerdict::Refused => Err(err(&format!(
            "Safe Mode: \"{}\" is read-only. Turn Safe Mode off to change data or structure.",
            c.name
        ))),
        ops::SafeVerdict::NeedsConfirm => Err(CoreError {
            message: format!("Safe Mode: confirm these changes to \"{}\"", c.name),
            needs_confirm: Some(sql.to_vec()),
        }),
    }
}

/// Connection JSON for a front end: never carries the password, only `has_password`.
pub fn public_connection(c: &store::Connection) -> Value {
    let mut v = serde_json::to_value(c).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.remove("password");
        o.insert("has_password".into(), json!(!c.password.is_empty()));
    }
    v
}

/// Password to store on update: empty keeps the stored one, `clear` empties it, otherwise the new one.
/// A stored password is reused only while the connection still points at the same
/// server and user it was saved for; otherwise an empty box means an empty password,
/// so a changed host can never receive the old secret.
pub fn merge_password(stored: &store::Connection, new: &store::Connection, clear: bool) -> String {
    if clear {
        String::new()
    } else if !new.password.is_empty() {
        new.password.clone()
    } else if same_target(stored, new) {
        stored.password.clone()
    } else {
        String::new()
    }
}

fn same_target(a: &store::Connection, b: &store::Connection) -> bool {
    a.driver == b.driver && a.host.trim() == b.host.trim() && a.port == b.port && a.user == b.user
}

fn clean(mut c: store::Connection) -> store::Connection {
    c.name = c.name.trim().to_string();
    if c.name.is_empty() {
        c.name = match c.driver.as_str() {
            "sqlite" => std::path::Path::new(&c.file)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| "SQLite".into()),
            _ => format!("{}@{}", if c.user.is_empty() { "user" } else { &c.user }, if c.host.is_empty() { "127.0.0.1" } else { &c.host }),
        };
    }
    if c.tag.is_empty() {
        c.tag = "local".into();
    }
    c
}

async fn close_pool(p: db::Pool) {
    match p {
        db::Pool::Sqlite(p) => p.close().await,
        db::Pool::Pg(p) => p.close().await,
        db::Pool::My(p) => p.close().await,
    }
}

fn pick_tables(all: Vec<db::TableInfo>, names: &[String]) -> Vec<db::TableInfo> {
    if names.is_empty() {
        all
    } else {
        all.into_iter().filter(|t| names.contains(&t.name)).collect()
    }
}

/// Which rows of which table to read: shared by the data, structure and export operations.
#[derive(Deserialize)]
pub struct TableQuery {
    pub table: String,
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub page: u64,
    #[serde(default)]
    pub sort: String,
    #[serde(default)]
    pub desc: bool,
    /// JSON array of filters.
    #[serde(default)]
    pub filters: String,
}

fn yes() -> bool {
    true
}

/// A sync from one saved connection to another.
#[derive(Deserialize)]
pub struct SyncRequest {
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub tables: Vec<String>,
    #[serde(default = "yes")]
    pub structure: bool,
    #[serde(default = "yes")]
    pub data: bool,
    #[serde(default)]
    pub drop: bool,
    #[serde(default)]
    pub preview: bool,
    #[serde(default)]
    pub confirmed: bool,
}

pub struct Core {
    store: store::Store,
    sessions: RwLock<HashMap<String, db::Pool>>,
    /// Read-only pools for `run_query` at Safe Mode level 2, opened on demand.
    sessions_ro: RwLock<HashMap<String, db::Pool>>,
}

impl Core {
    pub fn new(store: store::Store) -> Self {
        Core { store, sessions: RwLock::new(HashMap::new()), sessions_ro: RwLock::new(HashMap::new()) }
    }

    pub fn data_dir(&self) -> &std::path::Path {
        self.store.dir()
    }

    // ------------------------------------------------------------ plumbing

    fn find_conn(&self, id: &str) -> Result<store::Connection, CoreError> {
        self.store
            .load()?
            .connections
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| err("The connection is missing"))
    }

    async fn pool_for(&self, id: &str) -> Result<db::Pool, CoreError> {
        if let Some(p) = self.sessions.read().await.get(id) {
            return Ok(p.clone());
        }
        let c = self.find_conn(id)?;
        let p = db::connect(&c).await?;
        self.sessions.write().await.insert(id.to_string(), p.clone());
        Ok(p)
    }

    async fn pool_ro_for(&self, id: &str) -> Result<db::Pool, CoreError> {
        if let Some(p) = self.sessions_ro.read().await.get(id) {
            return Ok(p.clone());
        }
        let c = self.find_conn(id)?;
        let p = db::connect_ro(&c).await?;
        self.sessions_ro.write().await.insert(id.to_string(), p.clone());
        Ok(p)
    }

    /// Drop the connection's read-only pool, if one is open.
    async fn close_ro(&self, id: &str) {
        // Take it out first: the lock must not be held while the pool closes (that waits for running queries).
        let removed = self.sessions_ro.write().await.remove(id);
        if let Some(p) = removed {
            close_pool(p).await;
        }
    }

    fn log(&self, c: &store::Connection, stmts: &[String], ok: bool) {
        let _ = self.store.push_history(store::HistoryEntry {
            connection_id: c.id.clone(),
            connection_name: c.name.clone(),
            sql: stmts.join(";\n"),
            at_ms: store::now_ms(),
            ok,
        });
    }

    // ------------------------------------------------------------ connections

    pub async fn list_connections(&self) -> CoreResult {
        let saved = self.store.load()?;
        let open = self.sessions.read().await;
        let conns: Vec<Value> = saved
            .connections
            .iter()
            .map(|c| {
                let mut v = public_connection(c);
                v["connected"] = json!(open.contains_key(&c.id));
                v
            })
            .collect();
        Ok(json!({ "connections": conns, "groups": saved.groups }))
    }

    pub async fn create_connection(&self, conn: store::Connection) -> CoreResult {
        let mut c = clean(conn);
        c.id = uuid::Uuid::new_v4().to_string();
        self.store.update(|saved| {
            if !c.group.is_empty() && !saved.groups.contains(&c.group) {
                saved.groups.push(c.group.clone());
            }
            saved.connections.push(c.clone());
            Ok(())
        })?;
        Ok(public_connection(&c))
    }

    pub async fn update_connection(&self, id: &str, conn: store::Connection, clear_password: bool) -> CoreResult {
        let mut c = clean(conn);
        c.id = id.to_string();
        self.store.update(|saved| {
            let slot = saved
                .connections
                .iter_mut()
                .find(|x| x.id == id)
                .ok_or_else(|| anyhow::anyhow!("The connection is missing"))?;
            c.password = merge_password(slot, &c, clear_password);
            *slot = c.clone();
            if !c.group.is_empty() && !saved.groups.contains(&c.group) {
                saved.groups.push(c.group.clone());
            }
            Ok(())
        })?;
        // Settings changed: the next open uses them.
        // Take it out first: the lock must not be held while the pool closes (that waits for running queries).
        let removed = self.sessions.write().await.remove(id);
        if let Some(p) = removed {
            close_pool(p).await;
        }
        self.close_ro(id).await;
        Ok(public_connection(&c))
    }

    pub async fn delete_connection(&self, id: &str) -> CoreResult {
        self.store.update(|saved| {
            saved.connections.retain(|c| c.id != id);
            Ok(())
        })?;
        // Take it out first: the lock must not be held while the pool closes (that waits for running queries).
        let removed = self.sessions.write().await.remove(id);
        if let Some(p) = removed {
            close_pool(p).await;
        }
        self.close_ro(id).await;
        Ok(json!({ "ok": true }))
    }

    #[allow(dead_code)] // part of Core's API; the terminal UI does not use it yet
    pub async fn group_action(&self, name: &str, rename_to: Option<String>, delete: bool) -> CoreResult {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(err("Enter a group name"));
        }
        let groups = self.store.update(|saved| {
            if delete {
                saved.groups.retain(|g| g != &name);
                for c in saved.connections.iter_mut().filter(|c| c.group == name) {
                    c.group.clear();
                }
            } else if let Some(to) = rename_to.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
                for g in saved.groups.iter_mut().filter(|g| **g == name) {
                    *g = to.clone();
                }
                for c in saved.connections.iter_mut().filter(|c| c.group == name) {
                    c.group = to.clone();
                }
            } else if !saved.groups.contains(&name) {
                saved.groups.push(name);
            }
            Ok(saved.groups.clone())
        })?;
        Ok(json!({ "groups": groups }))
    }

    pub async fn test_connection(&self, mut c: store::Connection) -> CoreResult {
        if c.password.is_empty() && !c.id.is_empty() {
            if let Some(stored) = self.store.load()?.connections.into_iter().find(|x| x.id == c.id) {
                c.password = merge_password(&stored, &c, false);
            }
        }
        let start = Instant::now();
        let pool = db::connect(&c).await?;
        let probe = db::query_rows(&pool, "SELECT 1").await;
        close_pool(pool).await;
        probe?;
        Ok(json!({ "ok": true, "ms": db::elapsed_ms(start) }))
    }

    pub async fn set_safe_mode(&self, id: &str, level: u8) -> CoreResult {
        let level = self.store.update(|saved| {
            let c = saved.connections.iter_mut().find(|c| c.id == id).ok_or_else(|| anyhow::anyhow!("The connection is missing"))?;
            c.safe_mode = level.min(ops::SAFE_READ_ONLY);
            Ok(c.safe_mode)
        })?;
        self.close_ro(id).await;
        Ok(json!({ "safe_mode": level }))
    }

    // ------------------------------------------------------------ sessions

    pub async fn open_session(&self, id: &str) -> CoreResult {
        let c = self.find_conn(id)?;
        let p = self.pool_for(id).await?;
        let tables = db::list_tables(&p).await?;
        Ok(json!({ "connection": public_connection(&c), "tables": tables }))
    }

    pub async fn close_session(&self, id: &str) -> CoreResult {
        // Take it out first: the lock must not be held while the pool closes (that waits for running queries).
        let removed = self.sessions.write().await.remove(id);
        if let Some(p) = removed {
            close_pool(p).await;
        }
        self.close_ro(id).await;
        Ok(json!({ "ok": true }))
    }

    pub async fn tables(&self, id: &str) -> CoreResult {
        let p = self.pool_for(id).await?;
        Ok(json!({ "tables": db::list_tables(&p).await? }))
    }

    pub async fn table_page(&self, id: &str, q: &TableQuery) -> CoreResult {
        let p = self.pool_for(id).await?;
        let filters: Vec<db::Filter> = if q.filters.is_empty() { vec![] } else { serde_json::from_str(&q.filters)? };
        let start = Instant::now();
        let sort = if q.sort.is_empty() { None } else { Some((q.sort.as_str(), !q.desc)) };
        let page = db::table_page(&p, &q.schema, &q.table, q.page, sort, &filters).await?;
        let mut v = serde_json::to_value(page)?;
        v["ms"] = json!(db::elapsed_ms(start));
        Ok(v)
    }

    pub async fn table_structure(&self, id: &str, schema: &str, table: &str) -> CoreResult {
        let p = self.pool_for(id).await?;
        Ok(json!({ "columns": db::table_columns(&p, schema, table).await? }))
    }

    pub async fn table_export(&self, id: &str, q: &TableQuery) -> CoreResult {
        let p = self.pool_for(id).await?;
        let filters: Vec<db::Filter> = if q.filters.is_empty() { vec![] } else { serde_json::from_str(&q.filters)? };
        let sort = if q.sort.is_empty() { None } else { Some((q.sort.as_str(), !q.desc)) };
        let r = db::table_export(&p, &q.schema, &q.table, sort, &filters).await?;
        let mut v = serde_json::to_value(r)?;
        v["cap"] = json!(db::EXPORT_ROW_CAP);
        Ok(v)
    }

    // ------------------------------------------------------------ running SQL

    pub async fn run_query(&self, id: &str, sql: &str, confirmed: bool) -> CoreResult {
        let c = self.find_conn(id)?;
        let split = ops::split_sql(sql);
        // `is_write` is only a guess, used for the friendly message and the level-1 confirm.
        // At level 2 the database enforces read-only below, whatever the guess says.
        guard(&c, ops::is_write(sql), confirmed, &split)?;
        let start = Instant::now();
        let res = if c.safe_mode >= ops::SAFE_READ_ONLY {
            let p = self.pool_ro_for(id).await?;
            db::run_sql_readonly(&p, sql, &split).await
        } else {
            let p = self.pool_for(id).await?;
            db::run_sql(&p, sql).await
        };
        let _ = self.store.push_history(store::HistoryEntry {
            connection_id: id.to_string(),
            connection_name: c.name.clone(),
            sql: sql.trim().to_string(),
            at_ms: store::now_ms(),
            ok: res.is_ok(),
        });
        let results = res?;
        Ok(json!({ "results": results, "ms": db::elapsed_ms(start) }))
    }

    pub async fn commit(&self, id: &str, schema: &str, table: &str, changes: &[db::Change], preview: bool, confirmed: bool) -> CoreResult {
        let p = self.pool_for(id).await?;
        let (stmts, expect_one) = db::changes_to_sql_checked(p.dialect(), schema, table, changes)?;
        if changes.iter().any(|c| !matches!(c, db::Change::Insert { .. })) {
            let pk: Vec<String> = db::table_columns(&p, schema, table).await?.into_iter().filter(|c| c.primary_key).map(|c| c.name).collect();
            db::check_keys(&pk, changes)?;
        }
        if preview {
            return Ok(json!({ "sql": stmts }));
        }
        let c = self.find_conn(id)?;
        guard(&c, true, confirmed, &stmts)?;
        let affected = db::run_in_transaction_checked(&p, &stmts, &expect_one).await?;
        let _ = self.store.push_history(store::HistoryEntry {
            connection_id: id.to_string(),
            connection_name: c.name,
            sql: stmts.join(";\n"),
            at_ms: store::now_ms(),
            ok: true,
        });
        Ok(json!({ "ok": true, "affected": affected, "sql": stmts }))
    }

    pub async fn ddl(&self, id: &str, schema: &str, table: &str, ddl_ops: &[ops::Ddl], preview: bool, confirmed: bool) -> CoreResult {
        let c = self.find_conn(id)?;
        let p = self.pool_for(id).await?;
        let stmts = ops::ddl_to_sql(p.dialect(), schema, table, ddl_ops)?;
        if preview || stmts.is_empty() {
            return Ok(json!({ "sql": stmts }));
        }
        guard(&c, true, confirmed, &stmts)?;
        let res = db::run_in_transaction(&p, &stmts).await;
        self.log(&c, &stmts, res.is_ok());
        res?;
        Ok(json!({ "ok": true, "sql": stmts, "tables": db::list_tables(&p).await? }))
    }

    pub async fn import(&self, id: &str, b: &ops::ImportBody) -> CoreResult {
        let c = self.find_conn(id)?;
        let p = self.pool_for(id).await?;
        let stmts = ops::import_sql(p.dialect(), b)?;
        guard(&c, true, b.confirmed, &[format!("{} ({} rows)", stmts.first().cloned().unwrap_or_default().chars().take(200).collect::<String>(), b.rows.len())])?;
        let start = Instant::now();
        db::run_in_transaction(&p, &stmts).await?;
        self.log(&c, &[format!("-- import {} rows into {}", b.rows.len(), b.table)], true);
        Ok(json!({ "ok": true, "rows": b.rows.len(), "ms": db::elapsed_ms(start), "tables": db::list_tables(&p).await? }))
    }

    pub async fn restore(&self, id: &str, sql: &str, confirmed: bool) -> CoreResult {
        let c = self.find_conn(id)?;
        let p = self.pool_for(id).await?;
        // Split the way this database lexes: a SQLite/Postgres text ending in `\` must not be
        // read as an escaped quote, or later rows are cut and comments stripped silently.
        let stmts = ops::split_sql_for(p.dialect(), sql);
        if stmts.is_empty() {
            return Err(err("The file has no SQL statements"));
        }
        let preview: Vec<String> = stmts.iter().take(20).map(|x| x.chars().take(300).collect()).collect();
        // A restore is always a write; never let the text classifier decide this.
        guard(&c, true, confirmed, &preview)?;
        let start = Instant::now();
        db::run_in_transaction(&p, &stmts).await?;
        self.log(&c, &[format!("-- restore {} statements", stmts.len())], true);
        Ok(json!({ "ok": true, "statements": stmts.len(), "ms": db::elapsed_ms(start), "tables": db::list_tables(&p).await? }))
    }

    /// A SQL dump of the connection: the suggested file name and the script text.
    pub async fn backup(&self, id: &str, names: &[String], opt: &ops::DumpOptions) -> Result<(String, String), CoreError> {
        let c = self.find_conn(id)?;
        let p = self.pool_for(id).await?;
        let tables = pick_tables(db::list_tables(&p).await?, names);
        let stmts = ops::dump(&p, &tables, p.dialect(), opt).await?;
        let text = ops::script_text(&c.name, p.dialect(), &stmts);
        let file = format!(
            "{}-{}.sql",
            c.name.chars().map(|ch| if ch.is_alphanumeric() || ch == '-' || ch == '_' { ch } else { '_' }).collect::<String>(),
            store::now_ms() / 1000
        );
        Ok((file, text))
    }

    pub async fn sync(&self, b: &SyncRequest) -> CoreResult {
        if b.source == b.target {
            return Err(err("Choose two different connections"));
        }
        let tc = self.find_conn(&b.target)?;
        let sp = self.pool_for(&b.source).await?;
        let tp = self.pool_for(&b.target).await?;
        let tables = pick_tables(db::list_tables(&sp).await?, &b.tables);
        if tables.is_empty() {
            return Err(err("Choose at least one table"));
        }
        let opt = ops::DumpOptions { structure: b.structure, data: b.data, drop: b.drop };
        let stmts = ops::dump(&sp, &tables, tp.dialect(), &opt).await?;
        if b.preview {
            return Ok(json!({ "sql": stmts }));
        }
        let preview: Vec<String> = stmts.iter().take(20).map(|x| x.chars().take(300).collect()).collect();
        guard(&tc, true, b.confirmed, &preview)?;
        let start = Instant::now();
        db::run_in_transaction(&tp, &stmts).await?;
        self.log(&tc, &[format!("-- sync {} table(s) from another connection", tables.len())], true);
        Ok(json!({ "ok": true, "tables": tables.len(), "statements": stmts.len(), "ms": db::elapsed_ms(start) }))
    }

    // ------------------------------------------------------------ history and demo

    #[allow(dead_code)] // part of Core's API; the terminal UI does not use it yet
    pub async fn history(&self) -> CoreResult {
        let mut h = self.store.history()?;
        h.reverse();
        Ok(json!({ "history": h }))
    }

    #[allow(dead_code)] // part of Core's API; the terminal UI does not use it yet
    pub async fn clear_history(&self) -> CoreResult {
        self.store.clear_history()?;
        Ok(json!({ "ok": true }))
    }

    #[allow(dead_code)] // part of Core's API; the terminal UI does not use it yet
    pub async fn demo(&self) -> CoreResult {
        let id = seed_demo(&self.store).await?;
        Ok(json!({ "id": id }))
    }
}

// ---------------------------------------------------------------- demo data

/// Create a small sample SQLite database and a saved connection to it.
pub async fn seed_demo(st: &store::Store) -> anyhow::Result<String> {
    let path = st.dir().join("sample.sqlite");
    if let Some(c) = st.load()?.connections.iter().find(|c| c.file == path.to_string_lossy()) {
        if path.exists() {
            return Ok(c.id.clone());
        }
    }
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(&path).create_if_missing(true))
        .await?;
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT, city TEXT, created_at TEXT DEFAULT CURRENT_TIMESTAMP);
         CREATE TABLE IF NOT EXISTS orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), total REAL, status TEXT);
         CREATE VIEW IF NOT EXISTS big_orders AS SELECT * FROM orders WHERE total > 100;
         INSERT INTO customers (name, email, city) VALUES
          ('Aiko Tanaka','aiko@example.com','Osaka'),('Somchai Dee','somchai@example.com','Bangkok'),
          ('Mina Park','mina@example.com','Seoul'),('Lucas Silva',NULL,'Lisbon'),('Nara Wong','nara@example.com','Chiang Mai');
         INSERT INTO orders (customer_id, total, status) VALUES (1, 120.5, 'paid'),(2, 45.0, 'pending'),(2, 310.0, 'paid'),(3, 18.25, 'refunded'),(5, 99.9, 'paid');",
    )
    .execute(&pool)
    .await?;
    pool.close().await;
    let id = uuid::Uuid::new_v4().to_string();
    st.update(|saved| {
        saved.connections.retain(|c| c.file != path.to_string_lossy());
        saved.connections.push(store::Connection {
            id: id.clone(),
            name: "Sample shop".into(),
            driver: "sqlite".into(),
            file: path.to_string_lossy().into_owned(),
            tag: "local".into(),
            ..Default::default()
        });
        Ok(())
    })?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_connection_hides_password() {
        let with = store::Connection { driver: "postgres".into(), password: "secret".into(), ..Default::default() };
        let v = public_connection(&with);
        assert!(v.get("password").is_none());
        assert_eq!(v["has_password"], json!(true));
        assert!(!v.to_string().contains("secret"));
        let without = store::Connection { driver: "postgres".into(), ..Default::default() };
        let v = public_connection(&without);
        assert!(v.get("password").is_none());
        assert_eq!(v["has_password"], json!(false));
    }

    #[test]
    fn core_error_is_a_std_error_that_shows_its_message() {
        let e: Box<dyn std::error::Error> = Box::new(CoreError::from(anyhow::anyhow!("no luck")));
        assert_eq!(e.to_string(), "no luck");
        let from_json = CoreError::from(serde_json::from_str::<Value>("{").unwrap_err());
        assert!(from_json.message.contains("EOF"), "{}", from_json.message);
        assert!(from_json.needs_confirm.is_none());
        assert!(CoreError::from(sqlx::Error::RowNotFound).message.contains("no rows"));
    }

    /// Disconnecting a connection that is still running a query used to hold the session map's
    /// write lock until that query ended, freezing every other connection meanwhile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn closing_a_busy_connection_does_not_block_the_others() {
        let dir = std::env::temp_dir().join(format!("kura-core-{}", uuid::Uuid::new_v4()));
        let st = store::Store::new(dir.clone()).unwrap();
        let b = seed_demo(&st).await.unwrap();
        let core = std::sync::Arc::new(Core::new(st));
        let file = dir.join("slow.sqlite");
        std::fs::write(&file, b"").unwrap();
        let a = core.create_connection(store::Connection { driver: "sqlite".into(), file: file.to_string_lossy().into_owned(), ..Default::default() }).await.unwrap()["id"].as_str().unwrap().to_string();
        // The scenario needs the close to be waiting on a running query. On a loaded machine the
        // timing can miss (the query not started yet, or already over), so it is tried again.
        let mut proven = false;
        for _attempt in 0..6 {
            core.open_session(&a).await.unwrap();
            let slow = {
                let core = core.clone();
                let a = a.clone();
                tokio::spawn(async move {
                    core.run_query(&a, "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 10000000) SELECT count(*) FROM c", false).await
                })
            };
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let closer = {
                let core = core.clone();
                let a = a.clone();
                tokio::spawn(async move { core.close_session(&a).await })
            };
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            if slow.is_finished() || closer.is_finished() {
                let _ = slow.await;
                let _ = closer.await;
                continue;
            }
            // The close is waiting for the query: nothing else may wait with it.
            let t = Instant::now();
            core.list_connections().await.unwrap();
            let listed = t.elapsed();
            let t = Instant::now();
            core.open_session(&b).await.unwrap();
            let opened = t.elapsed();
            assert!(listed < std::time::Duration::from_millis(500), "list_connections took {listed:?}");
            assert!(opened < std::time::Duration::from_millis(500), "open_session took {opened:?}");
            let _ = slow.await;
            let _ = closer.await;
            proven = true;
            break;
        }
        assert!(proven, "the close never waited on the running query, so nothing was checked");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_password_rules() {
        let mk = |host: &str, user: &str, pw: &str| store::Connection {
            driver: "postgres".into(),
            host: host.into(),
            port: Some(5432),
            user: user.into(),
            password: pw.into(),
            ..Default::default()
        };
        let stored = mk("db.local", "app", "old");
        assert_eq!(merge_password(&stored, &mk("db.local", "app", ""), false), "old");
        assert_eq!(merge_password(&stored, &mk("db.local", "app", "new"), false), "new");
        assert_eq!(merge_password(&stored, &mk("db.local", "app", ""), true), "");
        assert_eq!(merge_password(&stored, &mk("db.local", "app", "new"), true), "");
        // Pointing the connection somewhere else must not carry the old secret along.
        assert_eq!(merge_password(&stored, &mk("evil.example", "app", ""), false), "");
        assert_eq!(merge_password(&stored, &mk("db.local", "root", ""), false), "");
        let mut other_port = mk("db.local", "app", "");
        other_port.port = Some(5999);
        assert_eq!(merge_password(&stored, &other_port, false), "");
        let mut other_driver = mk("db.local", "app", "");
        other_driver.driver = "mysql".into();
        assert_eq!(merge_password(&stored, &other_driver, false), "");
    }
}
