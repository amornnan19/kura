//! The workspace side of structure editing: the table menu and the forms that open from the
//! structure view, the SQL preview that comes before every change, and folding the answer back
//! into the tables list and the open tabs. A change locks the tabs while it runs, like a file job.

use super::app::{Action, Dialog, Fx, Then};
use super::ddldlg::*;
use super::filedlg::FileDlg;
use super::model::*;
use super::workspace::*;
use super::wsfiles::number;
use crate::core::CoreError;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use std::sync::Arc;

impl Workspace {
    /// The table of the open tab when it may be changed now; otherwise says why not.
    fn changeable(&self, fx: &mut Fx) -> Option<TableEntry> {
        let Some(Tab::Data(d)) = self.tab() else {
            fx.note("Open a table first");
            return None;
        };
        if self.job.is_some() {
            fx.warn(BUSY);
            return None;
        }
        if d.busy(fx) {
            return None;
        }
        if d.entry.kind == "view" {
            fx.warn("A view's structure is not changed here; use a SQL tab");
            return None;
        }
        if d.pending() > 0 {
            fx.warn("Commit or discard the pending changes first");
            return None;
        }
        Some(d.entry.clone())
    }

    /// `+` or `c` on the tables pane, or its button: the new-table form.
    pub fn new_table_key(&mut self, fx: &mut Fx) {
        if self.job_running(fx) {
            return;
        }
        let schema = self.tables.iter().find(|t| !t.schema.is_empty()).map(|t| t.schema.clone()).unwrap_or_default();
        let d = NewTableDlg::new(&schema, &self.conn.conn.driver);
        self.open(FileDlg::NewTable(Box::new(d)), fx);
    }

    /// `m` on a table: rename, empty, drop.
    pub fn menu_key(&mut self, fx: &mut Fx) {
        if let Some(entry) = self.changeable(fx) {
            self.open(FileDlg::Menu(Box::new(MenuDlg::new(entry))), fx);
        }
    }

    pub fn structure_key(&mut self, k: KeyEvent, content: Rect, fx: &mut Fx) {
        let rows_vis = data_geo(content).grid.height.saturating_sub(1) as usize;
        let conn = self.conn.conn.id.clone();
        let Some(Tab::Data(d)) = self.tabs.get_mut(self.active) else { return };
        match k.code {
            KeyCode::Up => d.move_sel(-1, rows_vis),
            KeyCode::Down => d.move_sel(1, rows_vis),
            KeyCode::PageUp => d.move_sel(-(rows_vis.max(2) as isize - 1), rows_vis),
            KeyCode::PageDown => d.move_sel(rows_vis.max(2) as isize - 1, rows_vis),
            KeyCode::Home => d.move_sel(isize::MIN / 2, rows_vis),
            KeyCode::End => d.move_sel(isize::MAX / 2, rows_vis),
            KeyCode::Char('t') => d.toggle_view(&conn, fx),
            KeyCode::Char('R') => d.request_structure(&conn, fx),
            KeyCode::Char('a') => self.structure_act(StAct::Add, fx),
            KeyCode::Char('r') => self.structure_act(StAct::Rename, fx),
            KeyCode::Enter | KeyCode::Char('e') => self.structure_act(StAct::Alter, fx),
            KeyCode::Char('-') | KeyCode::Delete => self.structure_act(StAct::Drop, fx),
            _ => {}
        }
    }

    /// Start what a key or a click in the structure view asked: a form, or a question.
    pub fn structure_act(&mut self, a: StAct, fx: &mut Fx) {
        if a == StAct::Menu {
            return self.menu_key(fx);
        }
        let Some(entry) = self.changeable(fx) else { return };
        let driver = self.conn.conn.driver.clone();
        let Some(Tab::Data(d)) = self.tab() else { return };
        let col = d.st.cols.get(d.st.sel).cloned();
        if a != StAct::Add && col.is_none() {
            fx.warn(if d.st.loading { "The columns are still loading" } else { "No column selected" });
            return;
        }
        let Some(col) = col.or_else(|| (a == StAct::Add).then(StructCol::default)) else { return };
        match a {
            StAct::Add => self.open(FileDlg::Form(Box::new(FormDlg::add_column(&entry, &driver))), fx),
            StAct::Rename => self.open(FileDlg::Form(Box::new(FormDlg::rename_column(&entry, &col.name))), fx),
            StAct::Alter if driver == "mysql" && {
                let x = col.extra.to_ascii_lowercase();
                x.contains("auto_increment") || x.contains("on update")
            } =>
            {
                fx.dialog = Some(Dialog::Message {
                    title: "Change column".into(),
                    lines: vec!["This column has AUTO_INCREMENT/ON UPDATE — change it with a SQL query so the attribute is kept".into()],
                });
            }
            StAct::Alter => self.open(FileDlg::Form(Box::new(FormDlg::alter_column(&entry, &col, &driver))), fx),
            StAct::Drop => {
                let req = DdlReq { schema: entry.schema.clone(), entry: Some(entry.clone()), ops: vec![DdlSpec::DropColumn(col.name.clone())], what: format!("Dropped column {}", col.name) };
                fx.dialog = Some(Dialog::Confirm {
                    title: "Drop column".into(),
                    lines: vec![format!("Drop column \"{}\" of \"{}\"? Its data is deleted and can't be brought back.", col.name, entry.label())],
                    yes: "Drop column".into(),
                    then: Then::DdlAsk(Arc::new(req)),
                });
            }
            StAct::Menu => {}
        }
    }

    /// A choice in the table menu: the rename form, or the question for the two that delete.
    pub fn table_act(&mut self, act: TableAct, entry: TableEntry, fx: &mut Fx) {
        let label = entry.label();
        let (ops, what, title, line, yes) = match act {
            TableAct::Rename => return self.open(FileDlg::Form(Box::new(FormDlg::rename_table(&entry))), fx),
            TableAct::Truncate => (
                DdlSpec::TruncateTable,
                format!("Emptied table {label}"),
                "Empty table",
                format!("Delete every row of \"{label}\"? This can't be undone."),
                "Empty table",
            ),
            TableAct::Drop => (
                DdlSpec::DropTable,
                format!("Dropped table {label}"),
                "Drop table",
                format!("Drop \"{label}\"? The table and its data are deleted. This can't be undone."),
                "Drop table",
            ),
        };
        let req = DdlReq { schema: entry.schema.clone(), entry: Some(entry), ops: vec![ops], what };
        fx.dialog = Some(Dialog::Confirm { title: title.into(), lines: vec![line], yes: yes.into(), then: Then::DdlAsk(Arc::new(req)) });
    }

    // ------------------------------------------------------------ the two calls

    /// Ask `Core` for the SQL of a change, to show before it runs. `form` names the dialog
    /// waiting for the answer. False when a job is running (nothing was sent).
    pub fn ddl_preview(&mut self, req: Arc<DdlReq>, form: Option<u64>, fx: &mut Fx) -> bool {
        if self.job_running(fx) {
            return false;
        }
        self.set_job(Some("Previewing the SQL… (Esc does not cancel)"));
        fx.actions.push(Action::Ddl { gen: self.gen, conn: self.conn.conn.id.clone(), req, preview: true, confirmed: false, form });
        true
    }

    /// Run the change. `confirmed` is true when the user has seen these statements under Safe Mode.
    pub fn start_ddl(&mut self, req: Arc<DdlReq>, confirmed: bool, fx: &mut Fx) {
        if self.job_running(fx) {
            return;
        }
        self.set_job(Some("Changing the structure… (Esc does not cancel)"));
        fx.actions.push(Action::Ddl { gen: self.gen, conn: self.conn.conn.id.clone(), req, preview: false, confirmed, form: None });
    }

    // ------------------------------------------------------------ answers

    pub fn on_columns(&mut self, tab: u64, seq: u64, res: Result<Vec<StructCol>, CoreError>) {
        let Some(Tab::Data(d)) = self.find(tab) else { return };
        if d.st.seq != seq {
            return;
        }
        d.st.loading = false;
        match res {
            Ok(c) => {
                d.st.cols = c;
                d.st.loaded = true;
                d.st.error = None;
                d.st.sel = d.st.sel.min(d.st.cols.len().saturating_sub(1));
                d.st.off = d.st.off.min(d.st.sel);
            }
            Err(e) => d.st.error = Some(e.message),
        }
    }

    /// The first word of what a change does, for the button of its question.
    fn yes_label(req: &DdlReq) -> &'static str {
        match req.ops.as_slice() {
            [DdlSpec::DropTable] => "Drop table",
            [DdlSpec::TruncateTable] => "Empty table",
            [DdlSpec::DropColumn(_)] => "Drop column",
            _ => "Run",
        }
    }

    /// The statements of a change, listed for the user: Safe Mode's own question on level 1,
    /// otherwise the same list under a plain heading (and a warning on level 2, where `Core`
    /// will refuse).
    fn ddl_review(&self, req: Arc<DdlReq>, statements: Vec<String>) -> Dialog {
        let conn = self.conn.conn.name.clone();
        let level = self.conn.conn.safe_mode;
        let n = statements.len();
        let mut head = match level {
            0 => Some(format!("{} will run on {conn}:", number(n, "statement", "statements"))),
            1 => None,
            _ => Some(format!("Safe Mode is read-only on {conn}: this will most likely be refused:")),
        };
        // Several statements on MySQL are saved one by one: a failure part-way leaves some done.
        if n > 1 && self.mysql() {
            let h = head.get_or_insert_with(|| format!("Safe Mode asks before changes. {} will run on {conn}:", number(n, "statement", "statements")));
            h.push(' ');
            h.push_str(MYSQL_DDL_NOTE);
        }
        let yes = Self::yes_label(&req).to_string();
        Dialog::Review { conn, statements, yes, then: Then::Ddl { req, confirmed: level == 1 }, scroll: 0, head }
    }

    /// The answer of a change or of its preview.
    pub fn on_ddl(&mut self, req: Arc<DdlReq>, preview: bool, res: Result<DdlDone, CoreError>, fx: &mut Fx) {
        self.set_job(None);
        if preview {
            match res {
                Ok(out) if out.sql.is_empty() => fx.note("Nothing to change"),
                Ok(out) => fx.dialog = Some(self.ddl_review(req, out.sql)),
                Err(e) => self.failed("Could not prepare the change", e, fx),
            }
            return;
        }
        match res {
            Ok(out) => {
                let n = out.sql.len();
                self.after_ddl(&req, out.tables, fx);
                fx.note(format!("{} · {}", req.what, number(n, "statement", "statements")));
            }
            Err(e) => match e.needs_confirm {
                // Safe Mode level 1 asks about exactly these statements; a yes sends them confirmed.
                Some(statements) => {
                    let yes = Self::yes_label(&req).to_string();
                    fx.dialog = Some(Dialog::Review { conn: self.conn.conn.name.clone(), statements, yes, then: Then::Ddl { req, confirmed: true }, scroll: 0, head: None });
                }
                None => self.failed("Structure change failed", e, fx),
            },
        }
    }

    /// What a change did to the tabs: refresh the list of tables, and every tab of the table.
    fn after_ddl(&mut self, req: &DdlReq, tables: Option<Vec<TableEntry>>, fx: &mut Fx) {
        if let Some(t) = tables {
            self.set_tables(t);
        }
        let conn = self.conn.conn.id.clone();
        let at = req.entry.as_ref().and_then(|e| self.tabs.iter().position(|t| matches!(t, Tab::Data(d) if d.entry == *e)));
        for op in &req.ops {
            match op {
                DdlSpec::CreateTable { name, .. } => {
                    if let Some(i) = self.tables.iter().position(|t| t.name == *name) {
                        self.open_table(i, fx);
                        if let Some(Tab::Data(d)) = self.tabs.get_mut(self.active) {
                            d.view = TabView::Structure;
                            d.request_structure(&conn, fx);
                        }
                    }
                }
                DdlSpec::DropTable => {
                    if let Some(id) = at.and_then(|i| self.tabs.get(i)).map(Tab::id) {
                        self.close_tab_id(id);
                    }
                }
                _ => {
                    let Some(Tab::Data(d)) = at.and_then(|i| self.tabs.get_mut(i)) else { continue };
                    if let DdlSpec::RenameTable(to) = op {
                        d.entry.name = to.clone();
                    }
                    if !matches!(op, DdlSpec::RenameTable(_) | DdlSpec::TruncateTable) {
                        // The column the sort or the filter names may be gone or renamed.
                        d.sort = None;
                        d.filters.clear();
                        d.filter_text.clear();
                    }
                    d.cur = (0, 0);
                    d.row_off = 0;
                    d.col_off = 0;
                    d.clear_pending();
                    d.request(&conn, 0, fx);
                    d.request_structure(&conn, fx);
                }
            }
        }
    }
}
