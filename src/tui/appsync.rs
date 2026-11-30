//! The app side of sync, and of the answers that need to know which dialog asked. A sync can
//! start from the connections screen, so its state is the app's (`sync_job`), not a workspace's;
//! the tabs of the workspace it started from are locked for as long as it runs, like a file job.

use super::app::{App, Dialog, Fx, SyncJob, Then};
use super::ddldlg::{SyncDlg, MYSQL_DDL_NOTE};
use super::filedlg::FileDlg;
use super::model::*;
use super::workspace::{next_id, BUSY};
use super::wsfiles::number;
use crate::core::CoreError;
use std::sync::Arc;

/// Most statements listed in a question or a preview; `Core` lists the same count to the Safe Mode question.
const LISTED: usize = 20;
/// Most statements the preview box holds.
const PREVIEW_MAX: usize = 2000;

impl App {
    /// Begin a step of a sync: lock the workspace tabs and show what is going on.
    fn begin_sync(&mut self, token: u64, label: &str, source: Option<ConnItem>) {
        // Only a workspace with no job of its own is locked, and remembered as locked by this
        // sync: what another job holds is never taken over or released by it.
        let ws_gen = self.ws.as_mut().filter(|w| w.job.is_none()).map(|w| {
            w.set_job(Some(label));
            w.gen
        });
        self.sync_job = Some(SyncJob { token, label: label.to_string(), ws_gen, source });
    }

    /// A step is over: unlock the tabs it locked (if that workspace is still the one open).
    fn end_sync(&mut self) {
        if let Some(job) = self.sync_job.take() {
            let ours = |w: &&mut super::workspace::Workspace| Some(w.gen) == job.ws_gen && w.job.as_deref() == Some(job.label.as_str());
            if let Some(w) = self.ws.as_mut().filter(ours) {
                w.end_job();
            }
        }
    }

    /// The job of this answer, when it is the one in flight.
    fn sync_token(&self, token: u64) -> bool {
        self.sync_job.as_ref().is_some_and(|j| j.token == token)
    }

    /// `y` on the connections screen, Ctrl+Y or [Sync] on a workspace: read the tables of
    /// `source`, then ask where to copy them to.
    pub(super) fn start_sync(&mut self, source: ConnItem, fx: &mut Fx) {
        if self.sync_job.is_some() || self.ws.as_ref().is_some_and(|w| w.job.is_some()) {
            return fx.warn(BUSY);
        }
        if self.list.items.iter().all(|c| c.conn.id == source.conn.id) {
            return fx.note("Sync needs a second saved connection: add one first");
        }
        let token = next_id();
        let id = source.conn.id.clone();
        self.begin_sync(token, "Syncing: reading the tables… (Esc does not cancel)", Some(source));
        fx.actions.push(super::app::Action::SyncTables { token, conn: id });
    }

    pub(super) fn on_sync_tables(&mut self, token: u64, res: Result<Vec<TableEntry>, CoreError>, fx: &mut Fx) {
        if !self.sync_token(token) {
            return;
        }
        let source = self.sync_job.as_ref().and_then(|j| j.source.clone());
        self.end_sync();
        fx.awaited = true;
        let Some(source) = source else { return };
        match res {
            Ok(tables) if tables.is_empty() => {
                fx.dialog = Some(Dialog::Message { title: "Nothing to sync".into(), lines: vec![format!("{} has no tables.", source.conn.name)] });
            }
            Ok(tables) => {
                let targets: Vec<ConnItem> = self.list.items.iter().filter(|c| c.conn.id != source.conn.id).cloned().collect();
                fx.dialog = Some(Dialog::File(Box::new(FileDlg::Sync(Box::new(SyncDlg::new(&source, targets, tables))))));
            }
            Err(e) => fx.dialog = Some(Dialog::Message { title: "Could not read the tables".into(), lines: vec![e.message] }),
        }
    }

    /// The sync form asked for the SQL (`show`) or the sync itself. The preview keeps the form
    /// open for its answer; a sync closes it and runs.
    pub(super) fn sync_go(&mut self, req: Arc<SyncReq>, show: bool, fx: &mut Fx) {
        if self.sync_job.is_some() || self.ws.as_ref().is_some_and(|w| w.job.is_some()) {
            return fx.warn(BUSY);
        }
        if show {
            let token = next_id();
            if let Some(Dialog::File(d)) = self.dialog.as_mut() {
                d.set_awaiting(Some(token));
            }
            self.begin_sync(token, "Syncing: reading the SQL… (Esc does not cancel)", None);
            fx.actions.push(super::app::Action::Sync { token, req, step: SyncStep::Show });
        } else {
            self.dialog = None;
            self.run_sync(req, false, fx);
        }
    }

    pub(super) fn run_sync(&mut self, req: Arc<SyncReq>, confirmed: bool, fx: &mut Fx) {
        if self.sync_job.is_some() || self.ws.as_ref().is_some_and(|w| w.job.is_some()) {
            return fx.warn(BUSY);
        }
        let token = next_id();
        self.begin_sync(token, "Syncing… (Esc does not cancel)", None);
        fx.actions.push(super::app::Action::Sync { token, req, step: SyncStep::Run { confirmed } });
    }

    /// Safe Mode's question about a sync, with the statement count in its heading. `statements`
    /// is every statement the sync would run (`all`), or only the first ones `Core` listed.
    fn sync_review(&self, req: Arc<SyncReq>, statements: Vec<String>, total: usize) -> Dialog {
        let conn = req.target_name.clone();
        let shown = statements.len().min(LISTED);
        let mut list: Vec<String> = statements.into_iter().take(LISTED).map(|s| s.chars().take(300).collect()).collect();
        let mut head = if total > shown {
            list.push(format!("… and {} more not shown", total - shown));
            format!("Safe Mode asks before changes. {} will run on {conn} — the first {shown} are listed:", number(total, "statement", "statements"))
        } else {
            format!("Safe Mode asks before changes. {} will run on {conn}:", number(total, "statement", "statements"))
        };
        if req.target_driver == "mysql" && (req.structure || req.drop) {
            head.push(' ');
            head.push_str(MYSQL_DDL_NOTE);
        }
        Dialog::Review { conn, statements: list, yes: "Sync".into(), then: Then::Sync(req), scroll: 0, head: Some(head) }
    }

    pub(super) fn on_synced(&mut self, token: u64, req: Arc<SyncReq>, step: SyncStep, res: Result<SyncOut, CoreError>, fx: &mut Fx) {
        if !self.sync_token(token) {
            return;
        }
        self.end_sync();
        fx.awaited = true;
        match step {
            SyncStep::Show => {
                // The form that asked is taken out; if it was closed meanwhile, nobody wants this.
                let form = match self.dialog.take() {
                    Some(Dialog::File(f)) if f.awaiting() == Some(token) => Some(f),
                    other => {
                        self.dialog = other;
                        None
                    }
                };
                let Some(mut form) = form else { return fx.note("SQL preview dropped: the dialog was closed") };
                form.set_awaiting(None);
                match res {
                    Ok(out) => {
                        let n = out.sql.len();
                        let mut text = out.sql.iter().take(PREVIEW_MAX).map(|s| format!("{s};")).collect::<Vec<_>>().join("\n");
                        if n > PREVIEW_MAX {
                            text.push_str(&format!("\n-- … and {} more statements not shown", n - PREVIEW_MAX));
                        }
                        let title = format!("Sync preview · {} for {}", number(n, "statement", "statements"), req.target_name);
                        let mut v = super::app::ValueDlg::new(title, None, &text, false, None, false);
                        v.back = Some(form);
                        fx.dialog = Some(Dialog::Value(Box::new(v)));
                    }
                    Err(e) => {
                        form.set_error(e.message);
                        self.dialog = Some(Dialog::File(form));
                    }
                }
            }
            SyncStep::Count => match res {
                Ok(out) => {
                    let total = out.sql.len();
                    fx.dialog = Some(self.sync_review(req, out.sql, total));
                }
                Err(e) => fx.dialog = Some(Dialog::Message { title: "Sync failed".into(), lines: vec![e.message] }),
            },
            SyncStep::Run { .. } => match res {
                Ok(out) => fx.note(format!("Synced {} to {} · {} · {} ms", number(out.tables as usize, "table", "tables"), req.target_name, number(out.statements as usize, "statement", "statements"), out.ms)),
                Err(e) => match e.needs_confirm {
                    // Core lists at most LISTED statements: fewer means that is all of them.
                    Some(list) if list.len() < LISTED => {
                        let total = list.len();
                        fx.dialog = Some(self.sync_review(req, list, total));
                    }
                    // More: count them, so the question says how many really run.
                    Some(_) => {
                        let token = next_id();
                        self.begin_sync(token, "Syncing: counting the statements… (Esc does not cancel)", None);
                        fx.actions.push(super::app::Action::Sync { token, req, step: SyncStep::Count });
                    }
                    None => fx.dialog = Some(Dialog::Message { title: "Sync failed".into(), lines: vec![e.message] }),
                },
            },
        }
    }

    /// The answer of a structure change or of its preview. A preview asked by a form goes to
    /// that form while it is open: a SQL list replaces it, an error is written into it.
    pub(super) fn on_ddl_msg(&mut self, gen: u64, form: Option<u64>, req: Arc<DdlReq>, preview: bool, res: Result<DdlDone, CoreError>, fx: &mut Fx) {
        if !self.ws.as_ref().is_some_and(|w| w.gen == gen) {
            return;
        }
        if let Some(id) = form {
            let open = matches!(&self.dialog, Some(Dialog::File(f)) if f.awaiting() == Some(id));
            if !open {
                if let Some(ws) = self.ws.as_mut() {
                    ws.end_job();
                }
                return fx.note("SQL preview dropped: the dialog was closed");
            }
            match &res {
                Ok(_) => self.dialog = None,
                Err(e) => {
                    if let Some(ws) = self.ws.as_mut() {
                        ws.end_job();
                    }
                    if let Some(Dialog::File(d)) = self.dialog.as_mut() {
                        d.set_awaiting(None);
                        d.set_error(e.message.clone());
                    }
                    return;
                }
            }
        }
        if let Some(ws) = self.ws.as_mut() {
            ws.on_ddl(req, preview, res, fx);
        }
    }

    /// The label the connections screen shows while a sync runs.
    pub fn sync_label(&self) -> Option<&str> {
        self.sync_job.as_ref().map(|j| j.label.as_str())
    }
}
