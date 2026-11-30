//! Kura (蔵) — a local web database client.
//!
//! Runs a small web server on 127.0.0.1 and opens the browser at it.
//! `--screenshot <file.png>` renders the page in headless Chrome, saves it and exits.

mod db;
mod ops;
mod screenshot;
mod store;

use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::RwLock;

pub const APP_NAME: &str = "Kura";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Port the server listens on unless `--port` says otherwise.
pub const DEFAULT_PORT: u16 = 4649;

struct AppState {
    store: store::Store,
    sessions: RwLock<HashMap<String, db::Pool>>,
    /// Read-only pools for `/query` at Safe Mode level 2, opened on demand.
    sessions_ro: RwLock<HashMap<String, db::Pool>>,
}

type Shared = Arc<AppState>;

// ---------------------------------------------------------------- errors

struct ApiError(String, Option<Value>);

impl<E: std::fmt::Display> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(e.to_string(), None)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self.1 {
            Some(extra) => {
                let mut v = json!({ "error": self.0 });
                if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
                    o.extend(e.clone());
                }
                (StatusCode::CONFLICT, Json(v)).into_response()
            }
            None => (StatusCode::BAD_REQUEST, Json(json!({ "error": self.0 }))).into_response(),
        }
    }
}

fn err(msg: &str) -> ApiError {
    ApiError(msg.to_string(), None)
}

/// Apply the connection's Safe Mode to SQL about to run.
fn guard(c: &store::Connection, writes: bool, confirmed: bool, sql: &[String]) -> Result<(), ApiError> {
    match ops::safe_check(c.safe_mode, writes, confirmed) {
        ops::SafeVerdict::Go => Ok(()),
        ops::SafeVerdict::Refused => Err(err(&format!(
            "Safe Mode: \"{}\" is read-only. Turn Safe Mode off to change data or structure.",
            c.name
        ))),
        ops::SafeVerdict::NeedsConfirm => Err(ApiError(
            format!("Safe Mode: confirm these changes to \"{}\"", c.name),
            Some(json!({ "needs_confirm": true, "sql": sql })),
        )),
    }
}

type ApiResult = Result<Json<Value>, ApiError>;

// ---------------------------------------------------------------- static files

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_CSS: &str = include_str!("../web/app.css");
const APP_JS: &str = include_str!("../web/app.js");
const LOGO_SVG: &str = include_str!("../web/logo.svg");

fn asset(ct: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

// ---------------------------------------------------------------- host / origin check

/// Host header values Kura answers to, built from the port it really bound.
fn allowed_hosts(port: u16) -> Vec<String> {
    let mut v: Vec<String> = ["127.0.0.1", "localhost", "[::1]"].iter().map(|h| format!("{h}:{port}")).collect();
    if port == 80 {
        v.extend(["127.0.0.1", "localhost", "[::1]"].iter().map(|h| h.to_string()));
    }
    v
}

fn blocked() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({ "error": "Blocked: this request did not come from Kura's own page" })),
    )
        .into_response()
}

/// Refuse any request whose Host, Origin or Sec-Fetch-Site says it did not come from Kura's
/// own page: stops other sites and DNS-rebound host names from driving the API.
async fn host_guard(State(allowed): State<Arc<Vec<String>>>, req: Request, next: Next) -> Response {
    let h = req.headers();
    let host_ok = h.get(header::HOST).and_then(|v| v.to_str().ok()).is_some_and(|v| allowed.iter().any(|a| a == v));
    let origin_ok = match h.get(header::ORIGIN) {
        None => true,
        Some(o) => o.to_str().ok().is_some_and(|o| allowed.iter().any(|a| o == format!("http://{a}"))),
    };
    let fetch_ok = match h.get("sec-fetch-site") {
        None => true,
        Some(v) => matches!(v.to_str(), Ok("same-origin") | Ok("none")),
    };
    if host_ok && origin_ok && fetch_ok {
        next.run(req).await
    } else {
        blocked()
    }
}

// ---------------------------------------------------------------- connections

async fn info(State(s): State<Shared>) -> ApiResult {
    Ok(Json(json!({
        "name": APP_NAME,
        "version": VERSION,
        "data_dir": s.store.dir(),
        "page_size": db::PAGE_SIZE,
        "default_ports": { "postgres": db::PG_DEFAULT_PORT, "mysql": db::MYSQL_DEFAULT_PORT },
    })))
}

async fn list_connections(State(s): State<Shared>) -> ApiResult {
    let saved = s.store.load()?;
    let open = s.sessions.read().await;
    let conns: Vec<Value> = saved
        .connections
        .iter()
        .map(|c| {
            let mut v = public_connection(c);
            v["connected"] = json!(open.contains_key(&c.id));
            v
        })
        .collect();
    Ok(Json(json!({ "connections": conns, "groups": saved.groups })))
}

/// Connection JSON for the browser: never carries the password, only `has_password`.
fn public_connection(c: &store::Connection) -> Value {
    let mut v = serde_json::to_value(c).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.remove("password");
        o.insert("has_password".into(), json!(!c.password.is_empty()));
    }
    v
}

/// Body of create/update/test: a connection plus the request-only `clear_password` flag.
#[derive(Deserialize)]
struct ConnectionBody {
    #[serde(flatten)]
    conn: store::Connection,
    #[serde(default)]
    clear_password: bool,
}

/// Password to store on update: empty keeps the stored one, `clear` empties it, otherwise the new one.
/// A stored password is reused only while the connection still points at the same
/// server and user it was saved for; otherwise an empty box means an empty password,
/// so a changed host can never receive the old secret.
fn merge_password(stored: &store::Connection, new: &store::Connection, clear: bool) -> String {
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

async fn create_connection(State(s): State<Shared>, Json(b): Json<ConnectionBody>) -> ApiResult {
    let mut c = clean(b.conn);
    c.id = uuid::Uuid::new_v4().to_string();
    s.store.update(|saved| {
        if !c.group.is_empty() && !saved.groups.contains(&c.group) {
            saved.groups.push(c.group.clone());
        }
        saved.connections.push(c.clone());
        Ok(())
    })?;
    Ok(Json(public_connection(&c)))
}

async fn update_connection(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<ConnectionBody>) -> ApiResult {
    let mut c = clean(b.conn);
    c.id = id.clone();
    s.store.update(|saved| {
        let slot = saved
            .connections
            .iter_mut()
            .find(|x| x.id == id)
            .ok_or_else(|| anyhow::anyhow!("The connection is missing"))?;
        c.password = merge_password(slot, &c, b.clear_password);
        *slot = c.clone();
        if !c.group.is_empty() && !saved.groups.contains(&c.group) {
            saved.groups.push(c.group.clone());
        }
        Ok(())
    })?;
    // Settings changed: the next open uses them.
    if let Some(p) = s.sessions.write().await.remove(&id) {
        close_pool(p).await;
    }
    close_ro(&s, &id).await;
    Ok(Json(public_connection(&c)))
}

async fn delete_connection(State(s): State<Shared>, Path(id): Path<String>) -> ApiResult {
    s.store.update(|saved| {
        saved.connections.retain(|c| c.id != id);
        Ok(())
    })?;
    if let Some(p) = s.sessions.write().await.remove(&id) {
        close_pool(p).await;
    }
    close_ro(&s, &id).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct GroupBody {
    name: String,
    #[serde(default)]
    rename_to: Option<String>,
    #[serde(default)]
    delete: bool,
}

async fn group_action(State(s): State<Shared>, Json(b): Json<GroupBody>) -> ApiResult {
    let name = b.name.trim().to_string();
    if name.is_empty() {
        return Err(err("Enter a group name"));
    }
    let groups = s.store.update(|saved| {
        if b.delete {
            saved.groups.retain(|g| g != &name);
            for c in saved.connections.iter_mut().filter(|c| c.group == name) {
                c.group.clear();
            }
        } else if let Some(to) = b.rename_to.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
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
    Ok(Json(json!({ "groups": groups })))
}

async fn test_connection(State(s): State<Shared>, Json(b): Json<ConnectionBody>) -> ApiResult {
    let mut c = b.conn;
    if c.password.is_empty() && !c.id.is_empty() {
        if let Some(stored) = s.store.load()?.connections.into_iter().find(|x| x.id == c.id) {
            c.password = merge_password(&stored, &c, false);
        }
    }
    let start = Instant::now();
    let pool = db::connect(&c).await?;
    let probe = db::query_rows(&pool, "SELECT 1").await;
    close_pool(pool).await;
    probe?;
    Ok(Json(json!({ "ok": true, "ms": db::elapsed_ms(start) })))
}

/// Drop the connection's read-only pool, if one is open.
async fn close_ro(s: &AppState, id: &str) {
    if let Some(p) = s.sessions_ro.write().await.remove(id) {
        close_pool(p).await;
    }
}

async fn close_pool(p: db::Pool) {
    match p {
        db::Pool::Sqlite(p) => p.close().await,
        db::Pool::Pg(p) => p.close().await,
        db::Pool::My(p) => p.close().await,
    }
}

// ---------------------------------------------------------------- sessions

fn find_conn(s: &AppState, id: &str) -> Result<store::Connection, ApiError> {
    s.store
        .load()?
        .connections
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| err("The connection is missing"))
}

async fn pool_for(s: &AppState, id: &str) -> Result<db::Pool, ApiError> {
    if let Some(p) = s.sessions.read().await.get(id) {
        return Ok(p.clone());
    }
    let c = find_conn(s, id)?;
    let p = db::connect(&c).await?;
    s.sessions.write().await.insert(id.to_string(), p.clone());
    Ok(p)
}

async fn pool_ro_for(s: &AppState, id: &str) -> Result<db::Pool, ApiError> {
    if let Some(p) = s.sessions_ro.read().await.get(id) {
        return Ok(p.clone());
    }
    let c = find_conn(s, id)?;
    let p = db::connect_ro(&c).await?;
    s.sessions_ro.write().await.insert(id.to_string(), p.clone());
    Ok(p)
}

async fn open_session(State(s): State<Shared>, Path(id): Path<String>) -> ApiResult {
    let c = find_conn(&s, &id)?;
    let p = pool_for(&s, &id).await?;
    let tables = db::list_tables(&p).await?;
    Ok(Json(json!({ "connection": public_connection(&c), "tables": tables })))
}

async fn close_session(State(s): State<Shared>, Path(id): Path<String>) -> ApiResult {
    if let Some(p) = s.sessions.write().await.remove(&id) {
        close_pool(p).await;
    }
    close_ro(&s, &id).await;
    Ok(Json(json!({ "ok": true })))
}

async fn tables(State(s): State<Shared>, Path(id): Path<String>) -> ApiResult {
    let p = pool_for(&s, &id).await?;
    Ok(Json(json!({ "tables": db::list_tables(&p).await? })))
}

#[derive(Deserialize)]
struct TableQuery {
    table: String,
    #[serde(default)]
    schema: String,
    #[serde(default)]
    page: u64,
    #[serde(default)]
    sort: String,
    #[serde(default)]
    desc: bool,
    /// JSON array of filters.
    #[serde(default)]
    filters: String,
}

async fn table_data(State(s): State<Shared>, Path(id): Path<String>, Query(q): Query<TableQuery>) -> ApiResult {
    let p = pool_for(&s, &id).await?;
    let filters: Vec<db::Filter> = if q.filters.is_empty() { vec![] } else { serde_json::from_str(&q.filters)? };
    let start = Instant::now();
    let sort = if q.sort.is_empty() { None } else { Some((q.sort.as_str(), !q.desc)) };
    let page = db::table_page(&p, &q.schema, &q.table, q.page, sort, &filters).await?;
    let mut v = serde_json::to_value(page)?;
    v["ms"] = json!(db::elapsed_ms(start));
    Ok(Json(v))
}

async fn table_structure(State(s): State<Shared>, Path(id): Path<String>, Query(q): Query<TableQuery>) -> ApiResult {
    let p = pool_for(&s, &id).await?;
    Ok(Json(json!({ "columns": db::table_columns(&p, &q.schema, &q.table).await? })))
}

async fn table_export(State(s): State<Shared>, Path(id): Path<String>, Query(q): Query<TableQuery>) -> ApiResult {
    let p = pool_for(&s, &id).await?;
    let filters: Vec<db::Filter> = if q.filters.is_empty() { vec![] } else { serde_json::from_str(&q.filters)? };
    let sort = if q.sort.is_empty() { None } else { Some((q.sort.as_str(), !q.desc)) };
    let r = db::table_export(&p, &q.schema, &q.table, sort, &filters).await?;
    let mut v = serde_json::to_value(r)?;
    v["cap"] = json!(db::EXPORT_ROW_CAP);
    Ok(Json(v))
}

#[derive(Deserialize)]
struct SqlBody {
    sql: String,
    #[serde(default)]
    confirmed: bool,
}

async fn run_query(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<SqlBody>) -> ApiResult {
    let c = find_conn(&s, &id)?;
    let split = ops::split_sql(&b.sql);
    // `is_write` is only a guess, used for the friendly message and the level-1 confirm.
    // At level 2 the database enforces read-only below, whatever the guess says.
    guard(&c, ops::is_write(&b.sql), b.confirmed, &split)?;
    let start = Instant::now();
    let res = if c.safe_mode >= ops::SAFE_READ_ONLY {
        let p = pool_ro_for(&s, &id).await?;
        db::run_sql_readonly(&p, &b.sql, &split).await
    } else {
        let p = pool_for(&s, &id).await?;
        db::run_sql(&p, &b.sql).await
    };
    let _ = s.store.push_history(store::HistoryEntry {
        connection_id: id.clone(),
        connection_name: c.name.clone(),
        sql: b.sql.trim().to_string(),
        at_ms: store::now_ms(),
        ok: res.is_ok(),
    });
    let results = res?;
    Ok(Json(json!({ "results": results, "ms": db::elapsed_ms(start) })))
}

#[derive(Deserialize)]
struct CommitBody {
    table: String,
    #[serde(default)]
    schema: String,
    changes: Vec<db::Change>,
    /// Only build the SQL (for the "preview" view), don't run it.
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    confirmed: bool,
}

async fn commit(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<CommitBody>) -> ApiResult {
    let p = pool_for(&s, &id).await?;
    let (stmts, expect_one) = db::changes_to_sql_checked(p.dialect(), &b.schema, &b.table, &b.changes)?;
    if b.changes.iter().any(|c| !matches!(c, db::Change::Insert { .. })) {
        let pk: Vec<String> = db::table_columns(&p, &b.schema, &b.table).await?.into_iter().filter(|c| c.primary_key).map(|c| c.name).collect();
        db::check_keys(&pk, &b.changes)?;
    }
    if b.preview {
        return Ok(Json(json!({ "sql": stmts })));
    }
    let c = find_conn(&s, &id)?;
    guard(&c, true, b.confirmed, &stmts)?;
    let affected = db::run_in_transaction_checked(&p, &stmts, &expect_one).await?;
    let _ = s.store.push_history(store::HistoryEntry {
        connection_id: id.clone(),
        connection_name: c.name,
        sql: stmts.join(";\n"),
        at_ms: store::now_ms(),
        ok: true,
    });
    Ok(Json(json!({ "ok": true, "affected": affected, "sql": stmts })))
}

fn log(s: &AppState, c: &store::Connection, stmts: &[String], ok: bool) {
    let _ = s.store.push_history(store::HistoryEntry {
        connection_id: c.id.clone(),
        connection_name: c.name.clone(),
        sql: stmts.join(";\n"),
        at_ms: store::now_ms(),
        ok,
    });
}

#[derive(Deserialize)]
struct DdlBody {
    #[serde(default)]
    table: String,
    #[serde(default)]
    schema: String,
    ops: Vec<ops::Ddl>,
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    confirmed: bool,
}

async fn ddl(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<DdlBody>) -> ApiResult {
    let c = find_conn(&s, &id)?;
    let p = pool_for(&s, &id).await?;
    let stmts = ops::ddl_to_sql(p.dialect(), &b.schema, &b.table, &b.ops)?;
    if b.preview || stmts.is_empty() {
        return Ok(Json(json!({ "sql": stmts })));
    }
    guard(&c, true, b.confirmed, &stmts)?;
    let res = db::run_in_transaction(&p, &stmts).await;
    log(&s, &c, &stmts, res.is_ok());
    res?;
    Ok(Json(json!({ "ok": true, "sql": stmts, "tables": db::list_tables(&p).await? })))
}

async fn import(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<ops::ImportBody>) -> ApiResult {
    let c = find_conn(&s, &id)?;
    let p = pool_for(&s, &id).await?;
    let stmts = ops::import_sql(p.dialect(), &b)?;
    guard(&c, true, b.confirmed, &[format!("{} ({} rows)", stmts.first().cloned().unwrap_or_default().chars().take(200).collect::<String>(), b.rows.len())])?;
    let start = Instant::now();
    db::run_in_transaction(&p, &stmts).await?;
    log(&s, &c, &[format!("-- import {} rows into {}", b.rows.len(), b.table)], true);
    Ok(Json(json!({ "ok": true, "rows": b.rows.len(), "ms": db::elapsed_ms(start), "tables": db::list_tables(&p).await? })))
}

async fn restore(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<SqlBody>) -> ApiResult {
    let c = find_conn(&s, &id)?;
    let p = pool_for(&s, &id).await?;
    // Split the way this database lexes: a SQLite/Postgres text ending in `\` must not be
    // read as an escaped quote, or later rows are cut and comments stripped silently.
    let stmts = ops::split_sql_for(p.dialect(), &b.sql);
    if stmts.is_empty() {
        return Err(err("The file has no SQL statements"));
    }
    let preview: Vec<String> = stmts.iter().take(20).map(|x| x.chars().take(300).collect()).collect();
    // A restore is always a write; never let the text classifier decide this.
    guard(&c, true, b.confirmed, &preview)?;
    let start = Instant::now();
    db::run_in_transaction(&p, &stmts).await?;
    log(&s, &c, &[format!("-- restore {} statements", stmts.len())], true);
    Ok(Json(json!({ "ok": true, "statements": stmts.len(), "ms": db::elapsed_ms(start), "tables": db::list_tables(&p).await? })))
}

#[derive(Deserialize)]
struct BackupQuery {
    /// Comma-separated table names; empty = every table and view.
    #[serde(default)]
    tables: String,
    #[serde(default = "yes")]
    structure: bool,
    #[serde(default = "yes")]
    data: bool,
    #[serde(default)]
    drop: bool,
}
fn yes() -> bool {
    true
}

fn pick_tables(all: Vec<db::TableInfo>, names: &[String]) -> Vec<db::TableInfo> {
    if names.is_empty() {
        all
    } else {
        all.into_iter().filter(|t| names.contains(&t.name)).collect()
    }
}

async fn backup(State(s): State<Shared>, Path(id): Path<String>, Query(q): Query<BackupQuery>) -> Result<Response, ApiError> {
    let c = find_conn(&s, &id)?;
    let p = pool_for(&s, &id).await?;
    let names: Vec<String> = q.tables.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
    let tables = pick_tables(db::list_tables(&p).await?, &names);
    let opt = ops::DumpOptions { structure: q.structure, data: q.data, drop: q.drop };
    let stmts = ops::dump(&p, &tables, p.dialect(), &opt).await?;
    let text = ops::script_text(&c.name, p.dialect(), &stmts);
    let file = format!(
        "{}-{}.sql",
        c.name.chars().map(|ch| if ch.is_alphanumeric() || ch == '-' || ch == '_' { ch } else { '_' }).collect::<String>(),
        store::now_ms() / 1000
    );
    Ok((
        [
            (header::CONTENT_TYPE, "application/sql; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\"")),
        ],
        text,
    )
        .into_response())
}

#[derive(Deserialize)]
struct SyncBody {
    source: String,
    target: String,
    #[serde(default)]
    tables: Vec<String>,
    #[serde(default = "yes")]
    structure: bool,
    #[serde(default = "yes")]
    data: bool,
    #[serde(default)]
    drop: bool,
    #[serde(default)]
    preview: bool,
    #[serde(default)]
    confirmed: bool,
}

async fn sync(State(s): State<Shared>, Json(b): Json<SyncBody>) -> ApiResult {
    if b.source == b.target {
        return Err(err("Choose two different connections"));
    }
    let tc = find_conn(&s, &b.target)?;
    let sp = pool_for(&s, &b.source).await?;
    let tp = pool_for(&s, &b.target).await?;
    let tables = pick_tables(db::list_tables(&sp).await?, &b.tables);
    if tables.is_empty() {
        return Err(err("Choose at least one table"));
    }
    let opt = ops::DumpOptions { structure: b.structure, data: b.data, drop: b.drop };
    let stmts = ops::dump(&sp, &tables, tp.dialect(), &opt).await?;
    if b.preview {
        return Ok(Json(json!({ "sql": stmts })));
    }
    let preview: Vec<String> = stmts.iter().take(20).map(|x| x.chars().take(300).collect()).collect();
    guard(&tc, true, b.confirmed, &preview)?;
    let start = Instant::now();
    db::run_in_transaction(&tp, &stmts).await?;
    log(&s, &tc, &[format!("-- sync {} table(s) from another connection", tables.len())], true);
    Ok(Json(json!({ "ok": true, "tables": tables.len(), "statements": stmts.len(), "ms": db::elapsed_ms(start) })))
}

#[derive(Deserialize)]
struct SafeBody {
    level: u8,
}

async fn set_safe_mode(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<SafeBody>) -> ApiResult {
    let level = s.store.update(|saved| {
        let c = saved.connections.iter_mut().find(|c| c.id == id).ok_or_else(|| anyhow::anyhow!("The connection is missing"))?;
        c.safe_mode = b.level.min(ops::SAFE_READ_ONLY);
        Ok(c.safe_mode)
    })?;
    close_ro(&s, &id).await;
    Ok(Json(json!({ "safe_mode": level })))
}

async fn history(State(s): State<Shared>) -> ApiResult {
    let mut h = s.store.history()?;
    h.reverse();
    Ok(Json(json!({ "history": h })))
}

async fn clear_history(State(s): State<Shared>) -> ApiResult {
    s.store.clear_history()?;
    Ok(Json(json!({ "ok": true })))
}

// ---------------------------------------------------------------- demo data

/// Create a small sample SQLite database and a saved connection to it.
async fn seed_demo(st: &store::Store) -> anyhow::Result<String> {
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

async fn demo(State(s): State<Shared>) -> ApiResult {
    let id = seed_demo(&s.store).await?;
    Ok(Json(json!({ "id": id })))
}

// ---------------------------------------------------------------- main

struct Args {
    port: Option<u16>,
    data_dir: Option<PathBuf>,
    open: bool,
    screenshot: Option<PathBuf>,
    shot_route: String,
    shot_size: (u32, u32),
    demo: bool,
}

fn parse_args() -> Args {
    parse_args_from(std::env::args().skip(1)).unwrap_or_else(|msg| {
        eprintln!("kura: {msg}");
        std::process::exit(2);
    })
}

/// Read the command line (without the program name); the `Err` text is what to tell the user.
fn parse_args_from(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args {
        port: None,
        data_dir: None,
        open: true,
        screenshot: None,
        shot_route: String::new(),
        shot_size: (760, 500),
        demo: false,
    };
    let mut it = args;
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--port" => {
                let port = it.next().and_then(|v| v.parse::<u16>().ok()).filter(|p| *p >= 1);
                a.port = Some(port.ok_or("--port needs a number from 1 to 65535")?);
            }
            "--data-dir" => a.data_dir = Some(it.next().map(PathBuf::from).ok_or("--data-dir needs a folder")?),
            "--no-open" => a.open = false,
            "--screenshot" => a.screenshot = it.next().map(PathBuf::from),
            "--shot-route" => a.shot_route = it.next().unwrap_or_default(),
            "--shot-size" => {
                if let Some((w, h)) = it.next().as_deref().and_then(|v| v.split_once('x')) {
                    a.shot_size = (w.parse().unwrap_or(760), h.parse().unwrap_or(500));
                }
            }
            "--demo" => a.demo = true,
            "-h" | "--help" => {
                println!(
                    "{APP_NAME} {VERSION} — local web database client\n\n\
                     Usage: kura [--port N] [--data-dir DIR] [--no-open] [--demo]\n\
                     \x20      kura --screenshot out.png [--shot-route '#/...'] [--shot-size 760x500]"
                );
                std::process::exit(0);
            }
            other => eprintln!("kura: ignoring unknown option {other}"),
        }
    }
    Ok(a)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = parse_args();
    let shooting = args.screenshot.is_some();

    // A screenshot run uses a fresh, empty data folder so it never touches saved connections.
    let data_dir = match (&args.data_dir, shooting) {
        (Some(d), _) => d.clone(),
        (None, true) => std::env::temp_dir().join(format!("kura-shot-{}", uuid::Uuid::new_v4())),
        (None, false) => dirs::data_dir().unwrap_or_else(std::env::temp_dir).join(APP_NAME),
    };
    let st = store::Store::new(data_dir.clone())?;
    if args.demo {
        seed_demo(&st).await?;
    }
    // Local only: never listen on other interfaces.
    let port = if shooting { 0 } else { args.port.unwrap_or(DEFAULT_PORT) };
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}/");
    let allowed = Arc::new(allowed_hosts(addr.port()));

    let state: Shared = Arc::new(AppState {
        store: st,
        sessions: RwLock::new(HashMap::new()),
        sessions_ro: RwLock::new(HashMap::new()),
    });

    let api = Router::new()
        .route("/info", get(info))
        .route("/connections", get(list_connections).post(create_connection))
        .route("/connections/test", post(test_connection))
        .route("/connections/{id}", put(update_connection).delete(delete_connection))
        .route("/groups", post(group_action))
        .route("/sessions/{id}", post(open_session).delete(close_session))
        .route("/sessions/{id}/tables", get(tables))
        .route("/sessions/{id}/data", get(table_data))
        .route("/sessions/{id}/structure", get(table_structure))
        .route("/sessions/{id}/export", get(table_export))
        .route("/sessions/{id}/query", post(run_query))
        .route("/sessions/{id}/commit", post(commit))
        .route("/sessions/{id}/ddl", post(ddl))
        .route("/sessions/{id}/import", post(import))
        .route("/sessions/{id}/restore", post(restore))
        .route("/sessions/{id}/backup", get(backup))
        .route("/connections/{id}/safe-mode", post(set_safe_mode))
        .route("/sync", post(sync))
        .route("/history", get(history).delete(clear_history))
        .route("/demo", post(demo));

    let app = Router::new()
        .route("/", get(|| async { asset("text/html; charset=utf-8", INDEX_HTML) }))
        .route("/app.css", get(|| async { asset("text/css; charset=utf-8", APP_CSS) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", APP_JS) }))
        .route("/logo.svg", get(|| async { asset("image/svg+xml", LOGO_SVG) }))
        .nest("/api", api.layer(axum::extract::DefaultBodyLimit::max(512 * 1024 * 1024)))
        .with_state(state)
        .layer(from_fn_with_state(allowed, host_guard));


    if let Some(out) = args.screenshot.clone() {
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let target = format!("{url}{}", args.shot_route);
        let res = screenshot::capture(&target, &out, args.shot_size).await;
        server.abort();
        if args.data_dir.is_none() {
            let _ = std::fs::remove_dir_all(&data_dir);
        }
        match res {
            Ok(()) => {
                println!("saved {}", out.display());
                return Ok(());
            }
            Err(e) => {
                eprintln!("kura: screenshot failed: {e}");
                std::process::exit(1);
            }
        }
    }

    println!("{APP_NAME} {VERSION} is running at {url}");
    println!("Data folder: {}", data_dir.display());
    println!("Press Ctrl+C to stop.");
    if args.open {
        open_browser(&url);
    }
    axum::serve(listener, app).await?;
    Ok(())
}

fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        eprintln!("Open {url} in your browser ({e})");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    const PORT: u16 = 4651;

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

    fn parse(args: &[&str]) -> Result<Args, String> {
        parse_args_from(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn port_and_data_dir_are_checked() {
        assert_eq!(parse(&["--port", "5000"]).unwrap().port, Some(5000));
        assert_eq!(parse(&["--port", "65535"]).unwrap().port, Some(65535));
        assert_eq!(parse(&["--data-dir", "/x"]).unwrap().data_dir, Some(PathBuf::from("/x")));
        assert!(parse(&[]).unwrap().port.is_none());
        for bad in [&["--port", "abc"][..], &["--port", "0"], &["--port", "70000"], &["--port"]] {
            assert_eq!(parse(bad).err().as_deref(), Some("--port needs a number from 1 to 65535"), "{bad:?}");
        }
        assert_eq!(parse(&["--data-dir"]).err().as_deref(), Some("--data-dir needs a folder"));
    }

    #[test]
    fn connection_body_reads_clear_flag() {
        let b: ConnectionBody = serde_json::from_str(r#"{"driver":"sqlite","file":"x","clear_password":true,"has_password":true}"#).unwrap();
        assert!(b.clear_password);
        assert_eq!(b.conn.file, "x");
        let b: ConnectionBody = serde_json::from_str(r#"{"driver":"sqlite"}"#).unwrap();
        assert!(!b.clear_password);
    }

    fn app() -> Router {
        Router::new()
            .route("/", get(|| async { "ok" }))
            .route("/api/x", post(|| async { "ok" }))
            .layer(from_fn_with_state(Arc::new(allowed_hosts(PORT)), host_guard))
    }

    async fn status(method: &str, headers: &[(&str, &str)]) -> StatusCode {
        let mut r = axum::http::Request::builder().method(method).uri(if method == "POST" { "/api/x" } else { "/" });
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        app().oneshot(r.body(Body::empty()).unwrap()).await.unwrap().status()
    }

    #[tokio::test]
    async fn allows_own_hosts() {
        for h in ["127.0.0.1:4651", "localhost:4651", "[::1]:4651"] {
            assert_eq!(status("GET", &[("host", h)]).await, StatusCode::OK, "{h}");
        }
    }

    #[tokio::test]
    async fn rejects_foreign_or_missing_host() {
        assert_eq!(status("GET", &[("host", "evil.example.com")]).await, StatusCode::FORBIDDEN);
        assert_eq!(status("GET", &[("host", "127.0.0.1:9999")]).await, StatusCode::FORBIDDEN);
        assert_eq!(status("GET", &[("host", "127.0.0.1")]).await, StatusCode::FORBIDDEN);
        assert_eq!(status("GET", &[]).await, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn checks_origin() {
        let host = ("host", "127.0.0.1:4651");
        assert_eq!(status("POST", &[host, ("origin", "http://evil.example")]).await, StatusCode::FORBIDDEN);
        assert_eq!(status("POST", &[host, ("origin", "null")]).await, StatusCode::FORBIDDEN);
        assert_eq!(status("POST", &[host, ("origin", "http://127.0.0.1:4651")]).await, StatusCode::OK);
        assert_eq!(status("POST", &[host]).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn checks_sec_fetch_site() {
        let host = ("host", "127.0.0.1:4651");
        assert_eq!(status("GET", &[host, ("sec-fetch-site", "cross-site")]).await, StatusCode::FORBIDDEN);
        assert_eq!(status("GET", &[host, ("sec-fetch-site", "same-site")]).await, StatusCode::FORBIDDEN);
        assert_eq!(status("GET", &[host, ("sec-fetch-site", "same-origin")]).await, StatusCode::OK);
        assert_eq!(status("GET", &[host, ("sec-fetch-site", "none")]).await, StatusCode::OK);
    }

    #[test]
    fn bare_hosts_only_on_port_80() {
        assert!(!allowed_hosts(4651).iter().any(|h| h == "localhost"));
        assert!(allowed_hosts(80).iter().any(|h| h == "localhost"));
    }
}
