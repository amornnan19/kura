//! The workspace side of the file features: opening the dialogs, starting the actions they ask
//! for, and folding the answers back in. A file job (export, import, backup, restore, reading
//! a file) locks the tabs for its duration, so nothing else touches the database meanwhile.

use super::app::{Action, Dialog, Fx, Then};
use super::filedlg::*;
use super::files::*;
use super::model::*;
use super::workspace::*;
use crate::core::CoreError;
use std::path::PathBuf;
use std::sync::Arc;

/// What the file features need to know about the machine; tests give their own.
#[derive(Clone, Debug, Default)]
pub struct FileEnv {
    pub home: Option<PathBuf>,
    /// Where exports and backups go unless the path is changed.
    pub dir: PathBuf,
    /// The time stamp of backup file names; the clock when unset.
    pub stamp: Option<String>,
    /// Kura's own data folder: nothing is exported or backed up into it.
    pub data_dir: Option<PathBuf>,
}

impl FileEnv {
    pub fn system() -> Self {
        let home = dirs::home_dir();
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        FileEnv { dir: default_dir(home.as_deref(), &cwd), home, stamp: None, data_dir: None }
    }
}

/// Said when a job is asked for while a sync runs.
pub const SYNC_RUNNING: &str = "A sync is running — wait for it to finish";

/// A file read for an import or a restore, already parsed.
#[derive(Debug)]
pub enum Loaded {
    /// A CSV, with the tables as they are now when they could be read.
    Csv { csv: Arc<Csv>, tables: Option<Vec<TableEntry>> },
    Sql { text: Arc<String>, count: usize, head: Vec<String> },
}

pub(super) fn number(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", thousands(n as u64), if n == 1 { one } else { many })
}

impl Workspace {
    /// True (with a status message) while a file job runs.
    pub(super) fn job_running(&self, fx: &mut Fx) -> bool {
        if let Some(j) = &self.job {
            fx.warn(if j.starts_with("Syncing") { SYNC_RUNNING } else { BUSY });
            true
        } else {
            false
        }
    }

    /// Lock or unlock every tab; tabs opened meanwhile start with the same state.
    pub(super) fn set_job(&mut self, job: Option<&str>) {
        self.job = job.map(str::to_string);
        for t in &mut self.tabs {
            match t {
                Tab::Data(d) => d.locked = job.is_some(),
                Tab::Sql(s) => s.locked = job.is_some(),
            }
        }
    }

    /// A job's answer never came (its task failed): unlock the tabs.
    pub fn end_job(&mut self) {
        self.set_job(None);
    }

    pub(super) fn open(&mut self, d: FileDlg, fx: &mut Fx) {
        fx.dialog = Some(Dialog::File(Box::new(d)));
    }

    pub(super) fn mysql(&self) -> bool {
        self.conn.conn.driver == "mysql"
    }

    // ------------------------------------------------------------ opening a dialog

    /// Ctrl+X or [Export]: the table of the open tab with its filter and sort, or the result on screen.
    pub fn export_key(&mut self, fx: &mut Fx) {
        if self.job_running(fx) {
            return;
        }
        let env = self.env.clone();
        let dlg = match self.tabs.get(self.active) {
            Some(Tab::Data(d)) => {
                if d.busy(fx) {
                    return;
                }
                let mut scope = vec![format!("Table {}: every row that matches the filter, up to {}", d.entry.label(), thousands(crate::db::EXPORT_ROW_CAP as u64))];
                scope.push(format!("Filter: {}", if d.filter_text.is_empty() { "none".to_string() } else { d.filter_text.clone() }));
                scope.push(match &d.sort {
                    Some((c, desc)) => format!("Sorted by {c} {}", if *desc { "descending" } else { "ascending" }),
                    None => "Sorted as the table is stored".into(),
                });
                let source = ExportSource::Table { entry: d.entry.clone(), sort: d.sort.clone(), filters: d.filters.clone() };
                let mut dlg = ExportDlg::new(source, &d.entry.name, scope, env.dir, env.home);
                dlg.prompt.forbid = env.data_dir.clone();
                dlg
            }
            Some(Tab::Sql(s)) => match s.results.get(s.active).filter(|r| !r.columns.is_empty()) {
                Some(r) => {
                    let scope = vec![format!("The result on screen: {} · {}{}", number(r.columns.len(), "column", "columns"), number(r.rows.len(), "row", "rows"), if r.truncated { " (the first rows only)" } else { "" })];
                    let source = ExportSource::Rows { columns: Arc::new(r.columns.clone()), rows: Arc::new(r.rows.clone()), truncated: r.truncated };
                    let mut dlg = ExportDlg::new(source, "result", scope, env.dir, env.home);
                    dlg.prompt.forbid = env.data_dir.clone();
                    dlg
                }
                None => return fx.note("Nothing to export: run a query that returns rows first"),
            },
            None => return fx.note("Nothing to export: open a table or run a query first"),
        };
        self.open(FileDlg::Export(Box::new(dlg)), fx);
    }

    /// Ctrl+O or [Import]: choose the CSV file.
    pub fn import_key(&mut self, fx: &mut Fx) {
        if self.job_running(fx) {
            return;
        }
        let d = OpenDlg::new(ReadFor::Import, &self.env.dir.clone(), "Comma, semicolon, tab or pipe separated; the first row is the column names.", self.env.home.clone());
        self.open(FileDlg::Open(Box::new(d)), fx);
    }

    /// Ctrl+L or [Restore]: choose the .sql file.
    pub fn restore_key(&mut self, fx: &mut Fx) {
        if self.job_running(fx) {
            return;
        }
        let note = format!("Runs the statements of a .sql file on {}.", self.conn.conn.name);
        let d = OpenDlg::new(ReadFor::Restore, &self.env.dir.clone(), &note, self.env.home.clone());
        self.open(FileDlg::Open(Box::new(d)), fx);
    }

    /// Ctrl+B or [Backup]: tables, options and where to save.
    pub fn backup_key(&mut self, fx: &mut Fx) {
        if self.job_running(fx) {
            return;
        }
        self.set_job(Some("Reading the tables… (Esc does not cancel)"));
        fx.actions.push(Action::Tables { gen: self.gen, conn: self.conn.conn.id.clone() });
    }

    /// The tables are here: keep them as the list and ask what to back up.
    pub fn on_tables(&mut self, res: Result<Vec<TableEntry>, CoreError>, fx: &mut Fx) {
        self.set_job(None);
        match res {
            Ok(tables) => {
                self.set_tables(tables);
                let stamp = self.env.stamp.clone().unwrap_or_else(stamp_now);
                let mut d = BackupDlg::new(self.tables.clone(), &self.conn.conn.name, &stamp, &self.env.dir.clone(), self.env.home.clone());
                d.prompt.forbid = self.env.data_dir.clone();
                self.open(FileDlg::Backup(Box::new(d)), fx);
            }
            Err(e) => self.failed("Could not list the tables", e, fx),
        }
    }

    pub(super) fn set_tables(&mut self, tables: Vec<TableEntry>) {
        self.tables = tables;
        self.tsel = self.tsel.min(self.tables.len().saturating_sub(1));
        self.tscroll = self.tscroll.min(self.tsel);
    }

    // ------------------------------------------------------------ starting a job

    /// Carry out what a dialog asked for.
    pub fn run_out(&mut self, out: Out, fx: &mut Fx) {
        let conn = self.conn.conn.id.clone();
        let gen = self.gen;
        match out {
            Out::Stay | Out::Close => {}
            Out::Export { source, fmt, path } => {
                self.set_job(Some("Exporting… (Esc does not cancel)"));
                fx.actions.push(Action::Export { gen, conn, source, fmt, path });
            }
            Out::Backup { opts, path } => {
                self.set_job(Some("Backing up… (Esc does not cancel)"));
                fx.actions.push(Action::Backup { gen, conn, opts, path });
            }
            Out::Read { purpose, path } => {
                self.set_job(Some("Reading the file… (Esc does not cancel)"));
                fx.actions.push(Action::ReadFile { gen, conn, path, purpose, driver: self.conn.conn.driver.clone() });
            }
            Out::Import(req) => self.start_import(req, false, fx),
            Out::Restore(sql) => self.start_restore(sql, false, fx),
            Out::Structure { entry, seq } => fx.actions.push(Action::Structure { gen, conn, entry, seq }),
            // These are the app's: they need the saved connections or the dialog that asked.
            Out::Sync { .. } | Out::Ddl(_) | Out::Table(..) => {}
        }
    }

    pub fn start_import(&mut self, req: Arc<ImportReq>, confirmed: bool, fx: &mut Fx) {
        if self.job_running(fx) {
            return;
        }
        self.set_job(Some("Importing… (Esc does not cancel)"));
        fx.actions.push(Action::Import { gen: self.gen, conn: self.conn.conn.id.clone(), req, confirmed });
    }

    pub fn start_restore(&mut self, sql: Arc<String>, confirmed: bool, fx: &mut Fx) {
        if self.job_running(fx) {
            return;
        }
        self.set_job(Some("Restoring… (Esc does not cancel)"));
        fx.actions.push(Action::Restore { gen: self.gen, conn: self.conn.conn.id.clone(), sql, confirmed });
    }

    // ------------------------------------------------------------ answers

    pub(super) fn failed(&mut self, title: &str, e: CoreError, fx: &mut Fx) {
        fx.dialog = Some(Dialog::Message { title: title.into(), lines: vec![e.message] });
    }

    pub fn on_file_read(&mut self, file: String, res: Result<Loaded, String>, fx: &mut Fx) {
        self.set_job(None);
        match res {
            Err(e) => fx.dialog = Some(Dialog::Message { title: "Could not read the file".into(), lines: vec![e] }),
            Ok(Loaded::Csv { csv, tables }) => {
                if let Some(t) = tables {
                    self.set_tables(t);
                }
                let current = match self.tab() {
                    Some(Tab::Data(d)) => Some(d.entry.clone()),
                    _ => None,
                };
                let mut d = ImportDlg::new(&file, csv, &self.tables, current.as_ref(), self.mysql());
                if let Some(out) = d.need_columns() {
                    self.run_out(out, fx);
                }
                self.open(FileDlg::Import(Box::new(d)), fx);
            }
            Ok(Loaded::Sql { text, count, head }) => {
                let warn = dialect_warning(&text, dialect_of(&self.conn.conn.driver));
                let d = RestoreDlg { file, conn: self.conn.conn.name.clone(), sql: text, count, head, mysql: self.mysql(), warn };
                self.open(FileDlg::Restore(Box::new(d)), fx);
            }
        }
    }

    pub fn on_exported(&mut self, res: Result<Written, CoreError>, fx: &mut Fx) {
        self.set_job(None);
        match res {
            Ok(w) => {
                let cut = w.cap.map(|c| format!(" (first {})", thousands(c))).unwrap_or_default();
                fx.note(format!("Exported {} to {}{cut}", number(w.rows, "row", "rows"), w.path));
            }
            Err(e) => self.failed("Export failed", e, fx),
        }
    }

    pub fn on_backed_up(&mut self, res: Result<Written, CoreError>, fx: &mut Fx) {
        self.set_job(None);
        match res {
            Ok(w) => fx.note(format!("Backup saved to {} ({})", w.path, human_size(w.bytes))),
            Err(e) => self.failed("Backup failed", e, fx),
        }
    }

    /// Reload what an import or a restore may have changed: the tables list, and every open
    /// table that has nothing pending (one with edits keeps them until the user decides).
    fn refresh_after_write(&mut self, tables: Vec<TableEntry>, only: Option<&str>, fx: &mut Fx) {
        let conn = self.conn.conn.id.clone();
        self.set_tables(tables);
        let mut kept = 0;
        for t in &mut self.tabs {
            if let Tab::Data(d) = t {
                if only.is_some_and(|n| n != d.entry.name) {
                    continue;
                }
                if d.pending() > 0 {
                    kept += 1;
                } else {
                    d.reload_quietly(&conn, fx);
                }
            }
        }
        if kept > 0 {
            fx.warn(format!("{} still hold pending changes and were not reloaded", number(kept, "table", "tables")));
        }
    }

    pub fn on_imported(&mut self, req: Arc<ImportReq>, res: Result<Ran, CoreError>, fx: &mut Fx) {
        self.set_job(None);
        match res {
            Ok(r) => {
                self.refresh_after_write(r.tables, Some(&req.table), fx);
                let skipped = req.skipped.clone();
                let skip = if skipped.is_empty() { String::new() } else { format!(" · skipped columns: {}", skipped.join(", ")) };
                let msg = format!("Imported {} into {} ({} ms){skip}", number(r.rows as usize, "row", "rows"), req.table, r.ms);
                self.say_with_reload_note(msg, fx);
            }
            Err(e) => self.refused("Import failed", "Import", e, Then::Import(req), fx),
        }
    }

    pub fn on_restored(&mut self, sql: Arc<String>, res: Result<Ran, CoreError>, fx: &mut Fx) {
        self.set_job(None);
        match res {
            Ok(r) => {
                self.refresh_after_write(r.tables, None, fx);
                let msg = format!("Restored {} in {} ms", number(r.statements as usize, "statement", "statements"), r.ms);
                self.say_with_reload_note(msg, fx);
            }
            Err(e) => self.refused("Restore failed", "Restore", e, Then::Restore(sql), fx),
        }
    }

    /// The result, plus the note about tabs that were not reloaded when there is one.
    pub(super) fn say_with_reload_note(&mut self, msg: String, fx: &mut Fx) {
        match fx.status.take() {
            Some((warn, _)) => fx.warn(format!("{msg} · {warn}")),
            None => fx.note(msg),
        }
    }

    /// An error from `Core`: Safe Mode level 1 wants the statements confirmed (what runs is
    /// the request just sent, resent as confirmed), anything else is shown. `Core` lists only
    /// the first statements of a restore and one line for an import, so the header says what
    /// really runs.
    fn refused(&mut self, title: &str, yes: &str, e: CoreError, then: Then, fx: &mut Fx) {
        let Some(mut statements) = e.needs_confirm else {
            fx.dialog = Some(Dialog::Message { title: title.into(), lines: vec![e.message] });
            return;
        };
        let conn = self.conn.conn.name.clone();
        let lead = "Safe Mode asks before changes.";
        let head = match &then {
            Then::Restore(text) => {
                let d = dialect_of(&self.conn.conn.driver);
                let total = crate::ops::split_sql_for(d, text).len();
                let shown = statements.len();
                let mut head = if total > shown {
                    statements.push(format!("… and {} more not shown", total - shown));
                    format!("{lead} {} will run on {conn} — the first {shown} are listed:", number(total, "statement", "statements"))
                } else {
                    format!("{lead} {} will run on {conn}:", number(total, "statement", "statements"))
                };
                if let Some(w) = dialect_warning(text, d) {
                    head.push(' ');
                    head.push_str(&w);
                }
                Some(head)
            }
            Then::Import(req) => {
                let rows = number(req.rows.len(), "row", "rows");
                Some(if req.create {
                    format!("{lead} This creates table {} and inserts {rows} on {conn}:", req.table)
                } else {
                    format!("{lead} This inserts {rows} into {} on {conn}:", req.table)
                })
            }
            _ => None,
        };
        fx.dialog = Some(Dialog::Review { conn, statements, yes: yes.into(), then, scroll: 0, head });
    }

    /// What the running job is called in a question ("restore", "import", …).
    pub fn job_name(&self) -> Option<&'static str> {
        let j = self.job.as_deref()?;
        Some(match j.split_whitespace().next().unwrap_or("") {
            "Exporting…" => "export",
            "Importing…" => "import",
            "Backing" => "backup",
            "Restoring…" => "restore",
            "Syncing:" | "Syncing…" => "sync",
            "Previewing" => "SQL preview",
            "Changing" => "structure change",
            _ => "file read",
        })
    }
}
