//! `kura tui`: a mouse- and keyboard-driven terminal front end. It calls `Core` directly, so
//! Safe Mode, read-only pools, commit key checks and history behave as on the web.
//!
//! `app` and `workspace` hold the state and turn input into `Action`s, `ui` paints, and this
//! file owns the terminal and runs each `Action` as a task whose answer comes back as a `Msg`.

mod app;
mod model;
mod ui;
mod widgets;
mod workspace;

use crate::core::{Core, CoreError, TableQuery};
use crate::db;
use app::{Action, App, Msg};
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
            Some(msg) = rx.recv() => {
                pending.extend(app.on_msg(msg));
                while let Ok(more) = rx.try_recv() {
                    pending.extend(app.on_msg(more));
                }
            }
        }
    }
}

fn spawn_action(core: Arc<Core>, action: Action, tx: mpsc::UnboundedSender<Msg>) {
    let gen = action.gen();
    // Nobody is waiting for a disconnect: if it panics there is nothing to report.
    let closing = matches!(action, Action::Disconnect(_));
    tokio::spawn(async move {
        // A panic inside a task must not take the UI down; report it as an error instead.
        let task = tokio::spawn(async move { exec(&core, action).await });
        let msg = task.await.unwrap_or_else(|_| if closing { Msg::Closed } else { Msg::Failed { gen, message: "Internal error while running that action".into() } });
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
    }
}

#[cfg(test)]
mod tests;
