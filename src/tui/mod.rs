//! `kura tui`: a mouse- and keyboard-driven terminal front end. It calls `Core` directly, so
//! Safe Mode, read-only pools, commit key checks and history behave as on the web.
//!
//! `app` and `workspace` hold the state and turn input into `Action`s, `ui` paints, and this
//! file owns the terminal and runs each `Action` as a task whose answer comes back as a `Msg`.

mod app;
mod appsync;
mod clip;
mod ddldlg;
mod filedlg;
mod files;
mod groups;
mod history;
mod model;
mod ui;
mod widgets;
mod workspace;
mod wsddl;
mod wsfiles;

use crate::core::{Core, CoreError, SyncRequest, TableQuery};
use crate::{db, ops};
use app::{Action, App, Msg};
use model::Written;
use filedlg::{BackupOpts, ExportSource, Format, ReadFor};
use files::{csv_write, json_write, Csv, ImportReq};
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;
use wsfiles::Loaded;
use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, EventStream};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use futures_util::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::Stdout;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;

/// Set once the terminal is back to normal, so the panic hook and the guard do not both do it:
/// leaving the alternate screen twice moves the cursor back to where the first one put it.
static RESTORED: AtomicBool = AtomicBool::new(true);

/// Leave the alternate screen, raw mode and mouse capture. Does nothing the second time.
fn restore_terminal() {
    if RESTORED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = disable_raw_mode();
    let _ = execute!(std::io::stdout(), DisableBracketedPaste, DisableMouseCapture, LeaveAlternateScreen);
}

/// Puts the terminal back when dropped, so every way out of `run` (return, `?`, unwinding) restores it.
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn enter_terminal() -> anyhow::Result<(Terminal<CrosstermBackend<Stdout>>, TerminalGuard)> {
    enable_raw_mode()?;
    // From here on the guard owns cleanup, even if a later step fails.
    RESTORED.store(false, Ordering::SeqCst);
    let guard = TerminalGuard;
    execute!(std::io::stdout(), EnterAlternateScreen, EnableMouseCapture, EnableBracketedPaste)?;
    let terminal = Terminal::new(CrosstermBackend::new(std::io::stdout()))?;
    Ok((terminal, guard))
}

/// A panic on the UI thread must leave the terminal usable before its message is printed.
/// Panics on worker threads are caught by tokio and shown by the UI, so they leave it alone.
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some("main") {
            restore_terminal();
            previous(info);
        }
    }));
}

/// SIGTERM and SIGHUP, so being killed or losing the terminal still leaves it usable.
struct Signals {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(unix)]
    hup: tokio::signal::unix::Signal,
}

impl Signals {
    fn new() -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            Ok(Signals { term: signal(SignalKind::terminate())?, hup: signal(SignalKind::hangup())? })
        }
        #[cfg(not(unix))]
        Ok(Signals {})
    }

    async fn next(&mut self) {
        #[cfg(unix)]
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.hup.recv() => {}
        }
        #[cfg(not(unix))]
        std::future::pending::<()>().await
    }
}

pub async fn run(core: Core) -> anyhow::Result<()> {
    install_panic_hook();
    let core = Arc::new(core);
    let mut signals = Signals::new()?;
    let (mut terminal, _guard) = enter_terminal()?;
    let size = terminal.size()?;
    let mut app = App::new(Rect::new(0, 0, size.width, size.height));
    app.set_data_dir(core.data_dir().to_path_buf());
    let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();
    let mut events = EventStream::new();
    let mut pending = app.start();
    loop {
        let mut quit = false;
        for a in pending.drain(..) {
            if matches!(a, Action::Quit) {
                quit = true;
            } else {
                spawn_action(core.clone(), a, tx.clone());
            }
        }
        if quit {
            break Ok(());
        }
        if let Ok(s) = terminal.size() {
            app.set_size(Rect::new(0, 0, s.width, s.height));
        }
        if let Err(e) = terminal.draw(|f| ui::draw(f, &app)) {
            break Err(e.into());
        }
        tokio::select! {
            _ = signals.next() => break Ok(()),
            ev = events.next() => match ev {
                // One event per redraw: polling the stream with a throwaway waker to batch
                // them would stop crossterm waking the real one.
                Some(Ok(ev)) => pending.extend(app.handle(ev)),
                Some(Err(e)) => break Err(e.into()),
                None => break Ok(()),
            },
            Some(mut msg) = rx.recv() => {
                send_osc52(&mut terminal, &mut msg);
                pending.extend(app.on_msg(msg));
                while let Ok(mut more) = rx.try_recv() {
                    send_osc52(&mut terminal, &mut more);
                    pending.extend(app.on_msg(more));
                }
            }
        }
    }
}

/// A copy that fell back to OSC 52 left its sequence in the answer: write it to the terminal
/// here, between two draws, so it cannot land in the middle of one.
fn send_osc52(terminal: &mut Terminal<CrosstermBackend<Stdout>>, msg: &mut Msg) {
    use std::io::Write;
    if let Msg::Copied { res: Ok(done) } = msg {
        if let Some(seq) = done.osc52.take() {
            let out = terminal.backend_mut();
            let _ = out.write_all(seq.as_bytes());
            let _ = out.flush();
        }
    }
}

fn spawn_action(core: Arc<Core>, action: Action, tx: mpsc::UnboundedSender<Msg>) {
    let gen = action.gen();
    // Nobody is waiting for a disconnect: if it panics there is nothing to report.
    let closing = matches!(action, Action::Disconnect(_));
    // A sync is not tied to a workspace, so its failure goes to its own token.
    let sync_token = match &action {
        Action::SyncTables { token, .. } | Action::Sync { token, .. } => Some(*token),
        _ => None,
    };
    let ddl_req = match &action {
        Action::Ddl { req, preview, form, .. } => Some((req.clone(), *preview, *form)),
        _ => None,
    };
    let sync_req = match &action {
        Action::Sync { req, step, .. } => Some((req.clone(), *step)),
        _ => None,
    };
    tokio::spawn(async move {
        // A panic inside a task must not take the UI down; report it as an error instead.
        let task = tokio::spawn(async move { exec(&core, action).await });
        let msg = task.await.unwrap_or_else(|_| {
            let internal = || plain("Internal error while running that action");
            match (sync_token, sync_req) {
                (Some(token), Some((req, step))) => Msg::Synced { token, req, step, res: Err(internal()) },
                (Some(token), None) => Msg::SyncTables { token, res: Err(internal()) },
                // A change that panicked answers like one that failed: its form shows the error.
                _ if ddl_req.is_some() => match (gen, ddl_req) {
                    (Some(gen), Some((req, preview, form))) => Msg::Ddl { gen, form, req, preview, res: Err(internal()) },
                    _ => Msg::Failed { gen, message: "Internal error while running that action".into() },
                },
                _ if closing => Msg::Closed,
                _ => Msg::Failed { gen, message: "Internal error while running that action".into() },
            }
        });
        let _ = tx.send(msg);
    });
}

fn typed<T: DeserializeOwned>(v: Result<Value, CoreError>) -> Result<T, CoreError> {
    Ok(serde_json::from_value(v?)?)
}

fn unit(v: Result<Value, CoreError>) -> Result<(), CoreError> {
    v.map(|_| ())
}

/// Run one action against `Core`. Every database effect goes through its public methods.
async fn exec(core: &Core, action: Action) -> Msg {
    match action {
        Action::Quit => Msg::Closed,
        Action::LoadConnections => Msg::Connections(typed(core.list_connections().await)),
        Action::Connect(id) => {
            Msg::Opened(typed(core.open_session(&id).await))
        }
        Action::Disconnect(id) => {
            let _ = core.close_session(&id).await;
            Msg::Closed
        }
        Action::SaveConnection { id, conn, clear_password } => Msg::Saved(unit(match id {
            Some(id) => core.update_connection(&id, conn, clear_password).await,
            None => core.create_connection(conn).await,
        })),
        Action::TestConnection(conn) => Msg::Tested(typed(core.test_connection(conn).await)),
        Action::DeleteConnection(id) => Msg::Deleted(unit(core.delete_connection(&id).await)),
        Action::SetSafeMode { gen, id, level } => Msg::Safe { gen, res: typed(core.set_safe_mode(&id, level).await) },
        Action::RefreshConn { gen, epoch, id } => {
            let res = typed::<model::ConnList>(core.list_connections().await).map(|l| l.connections.into_iter().find(|c| c.conn.id == id));
            Msg::ConnInfo { gen, epoch, res }
        }
        Action::LoadPage { gen, conn, tab, seq, entry, page, sort, filters } => {
            let q = TableQuery {
                table: entry.name,
                schema: entry.schema,
                page,
                sort: sort.as_ref().map(|s| s.0.clone()).unwrap_or_default(),
                desc: sort.is_some_and(|s| s.1),
                filters: model::filters_json(&filters),
            };
            Msg::Page { gen, tab, seq, res: typed(core.table_page(&conn, &q).await) }
        }
        Action::Commit { gen, conn, tab, seq, schema, table, changes, confirmed } => {
            let json = Value::Array(changes.iter().map(model::ChangeSpec::to_json).collect());
            let res = match serde_json::from_value::<Vec<db::Change>>(json) {
                Ok(c) => typed(core.commit(&conn, &schema, &table, &c, false, confirmed).await),
                Err(e) => Err(e.into()),
            };
            Msg::Committed { gen, tab, seq, res }
        }
        Action::RunSql { gen, conn, tab, seq, sql, confirmed } => Msg::Query { gen, tab, seq, res: typed(core.run_query(&conn, &sql, confirmed).await) },
        Action::Export { gen, conn, source, fmt, path } => Msg::Exported { gen, res: export(core, &conn, source, fmt, &path).await },
        Action::Backup { gen, conn, opts, path } => Msg::BackedUp { gen, res: backup(core, &conn, &opts, &path).await },
        Action::Tables { gen, conn } => Msg::Tables { gen, res: typed::<model::TableList>(core.tables(&conn).await).map(|l| l.tables) },
        Action::ReadFile { gen, conn, path, purpose, driver } => {
            let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let mut res = read_file(path, purpose, driver).await;
            // An import lists the tables it can go into: the list on screen may be out of date.
            if let Ok(Loaded::Csv { tables, .. }) = &mut res {
                *tables = typed::<model::TableList>(core.tables(&conn).await).ok().map(|l| l.tables);
            }
            Msg::FileRead { gen, file, res }
        }
        Action::Import { gen, conn, req, confirmed } => {
            let (req, res) = import(core, &conn, req, confirmed).await;
            Msg::Imported { gen, req, res }
        }
        Action::Restore { gen, conn, sql, confirmed } => {
            let res = typed(core.restore(&conn, &sql, confirmed).await);
            Msg::Restored { gen, sql, res }
        }
        Action::SyncTables { token, conn } => Msg::SyncTables { token, res: typed::<model::TableList>(core.tables(&conn).await).map(|l| l.tables) },
        Action::Sync { token, req, step } => {
            let body = SyncRequest {
                source: req.source.clone(),
                target: req.target.clone(),
                tables: req.tables.clone(),
                structure: req.structure,
                data: req.data,
                drop: req.drop,
                preview: !matches!(step, model::SyncStep::Run { .. }),
                confirmed: matches!(step, model::SyncStep::Run { confirmed: true }),
            };
            let res = typed(core.sync(&body).await);
            Msg::Synced { token, req, step, res }
        }
        Action::Columns { gen, conn, tab, seq, entry } => {
            let res = typed::<model::StructureFull>(core.table_structure(&conn, &entry.schema, &entry.name).await).map(|s| s.columns);
            Msg::Columns { gen, tab, seq, res }
        }
        Action::Ddl { gen, conn, req, preview, confirmed, form } => {
            let ops: Vec<ops::Ddl> = req.ops.iter().map(model::DdlSpec::to_op).collect();
            let table = req.entry.as_ref().map(|e| e.name.clone()).unwrap_or_default();
            let res = typed(core.ddl(&conn, &req.schema, &table, &ops, preview, confirmed).await);
            Msg::Ddl { gen, form, req, preview, res }
        }
        Action::LoadHistory { seq } => {
            let res = typed::<model::HistoryList>(core.history().await).map(|l| l.history);
            let offset = tokio::task::spawn_blocking(history::local_offset).await.unwrap_or(0);
            Msg::History { seq, offset, res }
        }
        Action::ClearHistory => Msg::HistoryCleared(unit(core.clear_history().await)),
        Action::Copy { text } => Msg::Copied { res: clip::copy(text).await.map_err(plain) },
        Action::Group { name, op } => {
            let (rename_to, delete) = match &op {
                app::GroupOp::New => (None, false),
                app::GroupOp::Rename(to) => (Some(to.clone()), false),
                app::GroupOp::Delete => (None, true),
            };
            let res = unit(core.group_action(&name, rename_to, delete).await);
            Msg::Grouped { name, op, res }
        }
        Action::Duplicate { conn } => Msg::Duplicated(typed(core.create_connection(conn).await)),
        Action::Structure { gen, conn, entry, seq } => {
            let table = entry.label();
            let res = typed::<model::Structure>(core.table_structure(&conn, &entry.schema, &entry.name).await).map(|s| s.columns.into_iter().map(|c| c.name).collect());
            Msg::Structure { gen, seq, table, res }
        }
    }
}

fn plain(message: impl Into<String>) -> CoreError {
    CoreError { message: message.into(), needs_confirm: None }
}

/// Write `bytes` to `path` through a temporary file in the same folder, flushed to disk and then
/// renamed over the target, so a failure never leaves half a file where a good one was. A new
/// file gets mode 0644; an existing one keeps its mode. The temporary file goes on any error.
async fn write_file(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    let fail = |e: std::io::Error| plain(format!("Could not write {}: {e}", path.display()));
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.kura-tmp-{}", uuid::Uuid::new_v4()));
    let res: std::io::Result<()> = async {
        let mut o = tokio::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        o.mode(0o644);
        let mut f = o.open(&tmp).await?;
        f.write_all(bytes).await?;
        f.flush().await?;
        if let Ok(meta) = tokio::fs::metadata(path).await {
            f.set_permissions(meta.permissions()).await?;
        }
        f.sync_all().await?;
        drop(f);
        tokio::fs::rename(&tmp, path).await
    }
    .await;
    if let Err(e) = res {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(fail(e));
    }
    Ok(())
}

/// Refuse a path inside Kura's own data folder.
fn outside_data_dir(core: &Core, path: &Path) -> Result<(), CoreError> {
    if files::inside_dir(core.data_dir(), path) {
        return Err(plain(filedlg::DATA_FOLDER));
    }
    Ok(())
}

async fn export(core: &Core, conn: &str, source: ExportSource, fmt: Format, path: &Path) -> Result<Written, CoreError> {
    outside_data_dir(core, path)?;
    let (columns, rows, cap) = match source {
        ExportSource::Table { entry, sort, filters } => {
            let q = TableQuery {
                table: entry.name,
                schema: entry.schema,
                page: 0,
                sort: sort.as_ref().map(|s| s.0.clone()).unwrap_or_default(),
                desc: sort.is_some_and(|s| s.1),
                filters: model::filters_json(&filters),
            };
            let d: model::TableData = typed(core.table_export(conn, &q).await)?;
            let cap = d.truncated.then_some(d.cap);
            (Arc::new(d.columns), Arc::new(d.rows), cap)
        }
        ExportSource::Rows { columns, rows, truncated } => (columns, rows, truncated.then_some(db::QUERY_ROW_CAP as u64)),
    };
    let n = rows.len();
    let text = tokio::task::spawn_blocking(move || match fmt {
        Format::Csv => csv_write(&columns, &rows),
        Format::Json => json_write(&columns, &rows),
    })
    .await
    .map_err(|_| plain("Could not build the file"))?;
    write_file(path, text.as_bytes()).await?;
    Ok(model::Written { path: path.display().to_string(), bytes: text.len(), rows: n, cap })
}

async fn backup(core: &Core, conn: &str, opts: &BackupOpts, path: &Path) -> Result<Written, CoreError> {
    outside_data_dir(core, path)?;
    let dump = ops::DumpOptions { structure: opts.structure, data: opts.data, drop: opts.drop };
    let (_, text) = core.backup(conn, &opts.names, &dump).await?;
    write_file(path, text.as_bytes()).await?;
    Ok(model::Written { path: path.display().to_string(), bytes: text.len(), rows: 0, cap: None })
}

/// The biggest file read into memory for a restore, and for an import (a CSV costs several
/// times its size once it is parsed).
const MAX_SQL_FILE: u64 = 256 * 1024 * 1024;
const MAX_CSV_FILE: u64 = 64 * 1024 * 1024;

async fn read_file(path: PathBuf, purpose: ReadFor, driver: String) -> Result<Loaded, String> {
    let shown = path.display().to_string();
    let meta = tokio::fs::metadata(&path).await.map_err(|e| format!("Could not read {shown}: {e}"))?;
    if purpose == ReadFor::Import && meta.len() > MAX_CSV_FILE {
        return Err("CSV files over 64 MB are not supported yet; split the file".into());
    }
    if meta.len() > MAX_SQL_FILE {
        return Err(format!("{shown} is larger than {} MB", MAX_SQL_FILE / 1024 / 1024));
    }
    let bytes = tokio::fs::read(&path).await.map_err(|e| format!("Could not read {shown}: {e}"))?;
    let mut text = String::from_utf8(bytes).map_err(|_| format!("{shown} is not UTF-8 text"))?;
    // A byte order mark (Excel and some editors write one) is not part of the first statement or header.
    if text.starts_with('\u{feff}') {
        text.drain(..'\u{feff}'.len_utf8());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    tokio::task::spawn_blocking(move || match purpose {
        ReadFor::Import => Csv::parse(&text, &name).map(|c| Loaded::Csv { csv: Arc::new(c), tables: None }),
        ReadFor::Restore => {
            let stmts = ops::split_sql_for(files::dialect_of(&driver), &text);
            if stmts.is_empty() {
                return Err("The file has no SQL statements".to_string());
            }
            let head = stmts.iter().take(3).map(|s| s.chars().take(300).collect()).collect();
            Ok(Loaded::Sql { count: stmts.len(), head, text: Arc::new(text) })
        }
    })
    .await
    .map_err(|_| "Could not read the file".to_string())?
}

/// Send the import. The rows are moved into the body and, when `Core` asks for a confirmation
/// instead, moved back, so the same request can be sent again without a second copy.
async fn import(core: &Core, conn: &str, req: Arc<ImportReq>, confirmed: bool) -> (Arc<ImportReq>, Result<model::Ran, CoreError>) {
    let r = Arc::try_unwrap(req).unwrap_or_else(|a| ImportReq { table: a.table.clone(), schema: a.schema.clone(), create: a.create, columns: a.columns.clone(), rows: a.rows.clone(), skipped: a.skipped.clone() });
    let body = ops::ImportBody { table: r.table, schema: r.schema, columns: r.columns, rows: r.rows, create: r.create, confirmed };
    let res = typed(core.import(conn, &body).await);
    let back = ImportReq { table: body.table, schema: body.schema, create: body.create, columns: body.columns, rows: body.rows, skipped: r.skipped };
    (Arc::new(back), res)
}

#[cfg(test)]
mod tests;
