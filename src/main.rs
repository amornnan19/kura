//! Kura (蔵) — a local web database client.
//!
//! Runs a small web server on 127.0.0.1 and opens the browser at it.
//! `kura tui` opens a terminal UI on the same saved connections instead (see `tui`).
//! `--screenshot <file.png>` renders the page in headless Chrome, saves it and exits.
//! The rules (Safe Mode, pools, history) live in `core`; this file is only HTTP.

mod core;
mod db;
mod ops;
mod screenshot;
mod store;
mod tui;
mod update;

use crate::core::{Core, CoreError, SyncRequest, TableQuery};
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

pub const APP_NAME: &str = "Kura";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Port the server listens on unless `--port` says otherwise.
pub const DEFAULT_PORT: u16 = 4649;

type Shared = Arc<Core>;

// ---------------------------------------------------------------- errors

struct ApiError(CoreError);

impl<E: Into<CoreError>> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(e.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self.0.needs_confirm {
            Some(sql) => {
                let v = json!({ "error": self.0.message, "needs_confirm": true, "sql": sql });
                (StatusCode::CONFLICT, Json(v)).into_response()
            }
            None => (StatusCode::BAD_REQUEST, Json(json!({ "error": self.0.message }))).into_response(),
        }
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

// ---------------------------------------------------------------- handlers

async fn info(State(s): State<Shared>) -> ApiResult {
    Ok(Json(json!({
        "name": APP_NAME,
        "version": VERSION,
        "data_dir": s.data_dir(),
        "page_size": db::PAGE_SIZE,
        "default_ports": { "postgres": db::PG_DEFAULT_PORT, "mysql": db::MYSQL_DEFAULT_PORT },
    })))
}

async fn list_connections(State(s): State<Shared>) -> ApiResult {
    Ok(Json(s.list_connections().await?))
}

/// Body of create/update/test: a connection plus the request-only `clear_password` flag.
#[derive(Deserialize)]
struct ConnectionBody {
    #[serde(flatten)]
    conn: store::Connection,
    #[serde(default)]
    clear_password: bool,
}

async fn create_connection(State(s): State<Shared>, Json(b): Json<ConnectionBody>) -> ApiResult {
    Ok(Json(s.create_connection(b.conn).await?))
}

async fn update_connection(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<ConnectionBody>) -> ApiResult {
    Ok(Json(s.update_connection(&id, b.conn, b.clear_password).await?))
}

async fn delete_connection(State(s): State<Shared>, Path(id): Path<String>) -> ApiResult {
    Ok(Json(s.delete_connection(&id).await?))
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
    Ok(Json(s.group_action(&b.name, b.rename_to, b.delete).await?))
}

async fn test_connection(State(s): State<Shared>, Json(b): Json<ConnectionBody>) -> ApiResult {
    Ok(Json(s.test_connection(b.conn).await?))
}

async fn open_session(State(s): State<Shared>, Path(id): Path<String>) -> ApiResult {
    Ok(Json(s.open_session(&id).await?))
}

async fn close_session(State(s): State<Shared>, Path(id): Path<String>) -> ApiResult {
    Ok(Json(s.close_session(&id).await?))
}

async fn tables(State(s): State<Shared>, Path(id): Path<String>) -> ApiResult {
    Ok(Json(s.tables(&id).await?))
}

async fn table_data(State(s): State<Shared>, Path(id): Path<String>, Query(q): Query<TableQuery>) -> ApiResult {
    Ok(Json(s.table_page(&id, &q).await?))
}

async fn table_structure(State(s): State<Shared>, Path(id): Path<String>, Query(q): Query<TableQuery>) -> ApiResult {
    Ok(Json(s.table_structure(&id, &q.schema, &q.table).await?))
}

async fn table_export(State(s): State<Shared>, Path(id): Path<String>, Query(q): Query<TableQuery>) -> ApiResult {
    Ok(Json(s.table_export(&id, &q).await?))
}

#[derive(Deserialize)]
struct SqlBody {
    sql: String,
    #[serde(default)]
    confirmed: bool,
}

async fn run_query(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<SqlBody>) -> ApiResult {
    Ok(Json(s.run_query(&id, &b.sql, b.confirmed).await?))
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
    Ok(Json(s.commit(&id, &b.schema, &b.table, &b.changes, b.preview, b.confirmed).await?))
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
    Ok(Json(s.ddl(&id, &b.schema, &b.table, &b.ops, b.preview, b.confirmed).await?))
}

async fn import(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<ops::ImportBody>) -> ApiResult {
    Ok(Json(s.import(&id, &b).await?))
}

async fn restore(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<SqlBody>) -> ApiResult {
    Ok(Json(s.restore(&id, &b.sql, b.confirmed).await?))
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

async fn backup(State(s): State<Shared>, Path(id): Path<String>, Query(q): Query<BackupQuery>) -> Result<Response, ApiError> {
    let names: Vec<String> = q.tables.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
    let opt = ops::DumpOptions { structure: q.structure, data: q.data, drop: q.drop };
    let (file, text) = s.backup(&id, &names, &opt).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/sql; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\"")),
        ],
        text,
    )
        .into_response())
}

async fn sync(State(s): State<Shared>, Json(b): Json<SyncRequest>) -> ApiResult {
    Ok(Json(s.sync(&b).await?))
}

#[derive(Deserialize)]
struct SafeBody {
    level: u8,
}

async fn set_safe_mode(State(s): State<Shared>, Path(id): Path<String>, Json(b): Json<SafeBody>) -> ApiResult {
    Ok(Json(s.set_safe_mode(&id, b.level).await?))
}

async fn history(State(s): State<Shared>) -> ApiResult {
    Ok(Json(s.history().await?))
}

async fn clear_history(State(s): State<Shared>) -> ApiResult {
    Ok(Json(s.clear_history().await?))
}

async fn demo(State(s): State<Shared>) -> ApiResult {
    Ok(Json(s.demo().await?))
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
    tui: bool,
    /// `kura update`: rebuild and reinstall from the source folder.
    update: bool,
    /// `kura update --no-pull`: rebuild what is in the source folder now.
    no_pull: bool,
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
        tui: false,
        update: false,
        no_pull: false,
    };
    let mut it = args.peekable();
    if it.next_if(|a| a == "tui").is_some() {
        a.tui = true;
    } else if it.next_if(|a| a == "update").is_some() {
        a.update = true;
        for arg in it {
            match arg.as_str() {
                "--no-pull" => a.no_pull = true,
                other => return Err(format!("update does not take {other} (only --no-pull)")),
            }
        }
        return Ok(a);
    }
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
            "-V" | "--version" => {
                println!("{APP_NAME} {VERSION} ({})", update::COMMIT);
                std::process::exit(0);
            }
            "-h" | "--help" => {
                println!(
                    "{APP_NAME} {VERSION} — local web database client\n\n\
                     Usage: kura [--port N] [--data-dir DIR] [--no-open] [--demo]\n\
                     \x20      kura tui [--data-dir DIR] [--demo]\n\
                     \x20      kura update [--no-pull]   rebuild and reinstall from the source folder\n\
                     \x20      kura --version\n\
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
    if args.update {
        return update::run(!args.no_pull);
    }
    let shooting = args.screenshot.is_some();

    // A screenshot run uses a fresh, empty data folder so it never touches saved connections.
    let data_dir = match (&args.data_dir, shooting) {
        (Some(d), _) => d.clone(),
        (None, true) => std::env::temp_dir().join(format!("kura-shot-{}", uuid::Uuid::new_v4())),
        (None, false) => dirs::data_dir().unwrap_or_else(std::env::temp_dir).join(APP_NAME),
    };
    let st = store::Store::new(data_dir.clone())?;
    if args.demo {
        core::seed_demo(&st).await?;
    }
    if args.tui {
        return tui::run(Core::new(st)).await;
    }
    // Local only: never listen on other interfaces.
    let port = if shooting { 0 } else { args.port.unwrap_or(DEFAULT_PORT) };
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}/");
    let allowed = Arc::new(allowed_hosts(addr.port()));

    let state: Shared = Arc::new(Core::new(st));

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
    fn tui_subcommand_takes_the_data_dir() {
        let a = parse(&["tui", "--data-dir", "/x", "--demo"]).unwrap();
        assert!(a.tui && a.demo);
        assert_eq!(a.data_dir, Some(PathBuf::from("/x")));
        assert!(!parse(&["--data-dir", "/x"]).unwrap().tui);
        // `tui` only counts as the first word.
        assert!(!parse(&["--demo", "tui"]).unwrap().tui);
    }

    #[test]
    fn update_subcommand_takes_only_no_pull() {
        let a = parse(&["update"]).unwrap();
        assert!(a.update && !a.no_pull && !a.tui);
        assert!(parse(&["update", "--no-pull"]).unwrap().no_pull);
        assert!(parse(&["update", "--port", "1"]).is_err());
        assert!(!parse(&["--demo", "update"]).unwrap().update);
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
