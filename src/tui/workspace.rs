//! The workspace screen: tables pane, tabs, the data tab and the SQL tab. Everything here
//! reacts to input by changing its own state and filling an `Fx` (actions for the runner,
//! a status line, a dialog to open); nothing here touches the database.

use super::app::{Action, Dialog, Fx, Then, ValueDlg, ValueTarget};
use super::clip;
use super::wsfiles::FileEnv;
use super::model::*;
use super::widgets::*;
use crate::core::CoreError;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui_textarea::{CursorMove, Input, Key, TextArea};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

/// Workspace generations and tab ids come from one counter that never repeats, so an answer
/// to a request of a closed workspace or tab can never be taken for a live one.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

pub const BUSY: &str = "Busy — wait for the last action to finish";
pub const OPENING: &str = "Opening the editor when the page is ready… (Esc cancels)";

// ---------------------------------------------------------------- geometry

pub struct WsGeo {
    pub top: Rect,
    pub left: Rect,
    pub divider: Rect,
    pub tabbar: Rect,
    pub content: Rect,
    pub status: Rect,
}

fn default_left(w: u16) -> u16 {
    (w / 4).clamp(10, 30)
}

pub fn geo(size: Rect, left_user: Option<u16>) -> WsGeo {
    let (w, h) = (size.width, size.height);
    let lw = match left_user {
        Some(l) => l.clamp(8, w.saturating_sub(24).max(8)),
        None => default_left(w),
    }
    .min(w.saturating_sub(1));
    let body_h = h.saturating_sub(2);
    let rx = lw + 1;
    let rw = w.saturating_sub(rx);
    WsGeo {
        top: Rect::new(0, 0, w, 1.min(h)),
        left: Rect::new(0, 1, lw, body_h),
        divider: Rect::new(lw, 1, 1, body_h),
        tabbar: Rect::new(rx, 1, rw, 1.min(body_h)),
        content: Rect::new(rx, 2, rw, body_h.saturating_sub(1)),
        status: Rect::new(0, h.saturating_sub(1), w, 1.min(h)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TopBtn {
    Backup,
    Restore,
    Sync,
    History,
    Safe,
    Disconnect,
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DBtn {
    Prev,
    Next,
    Reload,
    Filter,
    Add,
    Del,
    Commit,
    Discard,
    Export,
    Import,
    Structure,
}

/// What a key or a click in the structure view asks the workspace to start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StAct {
    Add,
    Rename,
    Alter,
    Drop,
    Menu,
}

/// The buttons of the structure view of a data tab.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StBtn {
    Data,
    Reload,
    Add,
    Rename,
    Change,
    Drop,
    Table,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SBtn {
    Run,
    RunAll,
    Export,
    PrevResult,
    NextResult,
}

#[derive(Clone, Copy, Debug)]
pub struct DataGeo {
    pub tb1: Rect,
    pub tb2: Rect,
    pub grid: Rect,
    pub footer: Rect,
}

pub fn data_geo(c: Rect) -> DataGeo {
    let h = c.height;
    DataGeo {
        tb1: Rect::new(c.x, c.y, c.width, 1.min(h)),
        tb2: Rect::new(c.x, c.y + 1.min(h), c.width, 1.min(h.saturating_sub(1))),
        grid: Rect::new(c.x, c.y + 2.min(h), c.width, h.saturating_sub(3)),
        footer: Rect::new(c.x, c.y + h.saturating_sub(1), c.width, 1.min(h)),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SqlGeo {
    pub toolbar: Rect,
    pub editor: Rect,
    pub res_head: Rect,
    pub res_grid: Rect,
}

pub fn sql_geo(c: Rect) -> SqlGeo {
    let h = c.height;
    let rest = h.saturating_sub(1);
    let editor_h = (rest * 2 / 5).max(3).min(rest);
    let after = rest - editor_h;
    SqlGeo {
        toolbar: Rect::new(c.x, c.y, c.width, 1.min(h)),
        editor: Rect::new(c.x, c.y + 1.min(h), c.width, editor_h),
        res_head: Rect::new(c.x, c.y + 1 + editor_h.min(rest), c.width, 1.min(after)),
        res_grid: Rect::new(c.x, c.y + 2 + editor_h.min(rest), c.width, after.saturating_sub(1)),
    }
}

/// The top bar with every button that fits (the tests' view of it; the screen uses `Workspace::top_bar`).
#[cfg(test)]
pub fn top_buttons(top: Rect, safe_label: &str) -> Vec<Placed<TopBtn>> {
    top_buttons_with(top, safe_label, true)
}

fn top_buttons_with(top: Rect, safe_label: &str, history: bool) -> Vec<Placed<TopBtn>> {
    let mut items = vec![(safe_label, TopBtn::Safe), ("Disconnect", TopBtn::Disconnect), ("?", TopBtn::Help)];
    // Backup and Restore only where the connection name still has room; Ctrl+B and Ctrl+L work anywhere.
    if top.width >= 76 {
        items.splice(0..0, [("Backup", TopBtn::Backup), ("Restore", TopBtn::Restore)]);
    }
    // Sync only on a wider bar still; Ctrl+Y works anywhere.
    if top.width >= 88 {
        items.insert(2, ("Sync", TopBtn::Sync));
    }
    // History where the name keeps some room; `H` works anywhere outside a text field.
    if history && top.width >= 50 {
        items.splice(0..0, [("History H", TopBtn::History)]);
    }
    buttons_right(top.x, top.y, top.x + top.width, &items)
}

/// The `[Import]` button in the header of the tables pane, when the pane is wide enough for it.
pub fn import_button(left: Rect) -> Option<Placed<()>> {
    let b = buttons_right(left.x, left.y, left.x + left.width, &[("Import", ())]).into_iter().next()?;
    (b.rect.x >= left.x + 13).then_some(b)
}

/// The `[+]` button (new table) in the header of the tables pane, left of `[Import]` or alone.
pub fn new_table_button(left: Rect) -> Option<Placed<()>> {
    let right = import_button(left).map_or(left.x + left.width, |b| b.rect.x.saturating_sub(1));
    let b = buttons_right(left.x, left.y, right, &[("+", ())]).into_iter().next()?;
    (b.rect.x >= left.x + 12).then_some(b)
}

/// The toolbars of the structure view.
pub fn structure_buttons(g: &DataGeo) -> (Vec<Placed<StBtn>>, Vec<Placed<StBtn>>) {
    let one = buttons(g.tb1.x, g.tb1.y, g.tb1.x + g.tb1.width, &[("Data t", StBtn::Data), ("Reload R", StBtn::Reload)]);
    let narrow = g.tb2.width < 56;
    let items: &[(&str, StBtn)] = if narrow {
        &[("+ Col", StBtn::Add), ("Rename", StBtn::Rename), ("Change", StBtn::Change), ("Drop", StBtn::Drop), ("Table", StBtn::Table)]
    } else {
        &[("+ Column a", StBtn::Add), ("Rename r", StBtn::Rename), ("Change e", StBtn::Change), ("Drop -", StBtn::Drop), ("Table m", StBtn::Table)]
    };
    (one, buttons(g.tb2.x, g.tb2.y, g.tb2.x + g.tb2.width, items))
}

pub fn data_buttons(g: &DataGeo, pending: usize) -> (Vec<Placed<DBtn>>, Vec<Placed<DBtn>>) {
    let mut one = buttons(g.tb1.x, g.tb1.y, g.tb1.x + g.tb1.width, &[("‹", DBtn::Prev), ("›", DBtn::Next), ("Reload", DBtn::Reload)]);
    one.extend(buttons_right(g.tb1.x + 16, g.tb1.y, g.tb1.x + g.tb1.width, &[("Structure t", DBtn::Structure), ("Filter", DBtn::Filter)]));
    // Commit and Discard come first so a narrow terminal drops the row buttons, not these.
    let narrow = g.tb2.width < 44;
    let commit = match (narrow, pending) {
        (true, 0) => "Commit".to_string(),
        (true, n) => format!("Commit ({n})"),
        (false, 0) => "Commit ^S".to_string(),
        (false, n) => format!("Commit ^S ({n})"),
    };
    let (add, del) = if narrow { ("+", "-") } else { ("+ Row", "- Row") };
    let export = if narrow { "Export" } else { "Export ^X" };
    let two = buttons(
        g.tb2.x,
        g.tb2.y,
        g.tb2.x + g.tb2.width,
        &[(commit.as_str(), DBtn::Commit), ("Discard", DBtn::Discard), (add, DBtn::Add), (del, DBtn::Del), (export, DBtn::Export), ("Import", DBtn::Import)],
    );
    (one, two)
}

pub fn sql_buttons(g: &SqlGeo, results: usize) -> (Vec<Placed<SBtn>>, Vec<Placed<SBtn>>) {
    let run = buttons(g.toolbar.x, g.toolbar.y, g.toolbar.x + g.toolbar.width, &[("Run F5", SBtn::Run), ("Run all F6", SBtn::RunAll), ("Export ^X", SBtn::Export)]);
    let nav = if results > 1 {
        buttons(g.res_head.x, g.res_head.y, g.res_head.x + g.res_head.width, &[("‹", SBtn::PrevResult), ("›", SBtn::NextResult)])
    } else {
        Vec::new()
    };
    (run, nav)
}

/// Where the filter editor sits in the first toolbar row.
pub fn filter_rect(g: &DataGeo) -> Rect {
    let x = g.tb1.x + 16;
    Rect::new(x, g.tb1.y, (g.tb1.x + g.tb1.width).saturating_sub(x), 1)
}

pub struct TabHit {
    pub index: usize,
    pub title: Rect,
    pub close: Rect,
}

// ---------------------------------------------------------------- tabs

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Focus {
    Tables,
    Content,
}

pub enum Tab {
    Data(Box<DataTab>),
    Sql(Box<SqlTab>),
}

impl Tab {
    pub fn id(&self) -> u64 {
        match self {
            Tab::Data(t) => t.id,
            Tab::Sql(t) => t.id,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Tab::Data(t) => t.entry.label(),
            Tab::Sql(t) => format!("SQL {}", t.n),
        }
    }

    pub fn pending(&self) -> usize {
        match self {
            Tab::Data(t) => t.pending(),
            Tab::Sql(_) => 0,
        }
    }
}

/// Where the inline editor of `ed` is drawn: at its cell, at least 24 wide, to the grid's edge.
/// None while the cell is scrolled out of sight.
pub fn editor_rect(d: &DataTab, grid: Rect, ed: &CellEditor) -> Option<Rect> {
    let gutter = d.gutter();
    let (_, cx, w) = visible_cols(&d.widths, d.col_off, grid.width.saturating_sub(gutter)).into_iter().find(|(i, _, _)| *i == ed.col)?;
    if ed.row < d.row_off || ed.row >= d.row_off + grid.height.saturating_sub(1) as usize {
        return None;
    }
    let x = grid.x + gutter + cx;
    let y = grid.y + 1 + (ed.row - d.row_off) as u16;
    let ew = w.max(24).min((grid.x + grid.width).saturating_sub(x));
    Some(Rect::new(x, y, ew, 1))
}

/// The editor's rect split into the text and the `[⤢]` marker that opens the value dialog.
/// A rect too narrow for both is all text.
pub fn editor_split(r: Rect) -> (Rect, Option<Rect>) {
    if r.width < 12 {
        return (r, None);
    }
    (Rect::new(r.x, r.y, r.width - 3, 1), Some(Rect::new(r.x + r.width - 3, r.y, 3, 1)))
}

pub struct CellEditor {
    pub row: usize,
    pub col: usize,
    pub le: LineEdit,
    pub null: bool,
}

/// An Enter, `e`, `v` or double-click that came while the tab was busy. The user is probably
/// already typing into the cell that has not opened, so what they type waits in `text`.
pub struct EditRequest {
    /// The workspace generation it was made in.
    pub gen: u64,
    /// The load (or commit) whose answer opens it.
    pub seq: u64,
    /// Open the value dialog (`v`) rather than the inline editor.
    pub dialog: bool,
    /// Typed or pasted since, to go in at the end of the cell.
    pub text: String,
}

pub struct DataTab {
    pub id: u64,
    pub gen: u64,
    pub entry: TableEntry,
    pub columns: Vec<Col>,
    pub widths: Vec<u16>,
    pub rows: Vec<Vec<Option<String>>>,
    pub total: u64,
    pub page: u64,
    pub page_size: u64,
    pub sort: Option<(String, bool)>,
    pub filters: Vec<FilterSpec>,
    pub filter_text: String,
    pub filter_edit: Option<LineEdit>,
    pub sql: String,
    pub loading: bool,
    pub error: Option<String>,
    pub seq: u64,
    /// A commit is in flight; edits and reloads wait for its answer.
    pub committing: bool,
    pub commit_seq: u64,
    /// The changes of the commit in flight, as sent.
    pub sent: Vec<ChangeSpec>,
    /// An edit asked for while the page loads or a commit runs: it opens when that answer comes.
    pub pending_edit: Option<EditRequest>,
    pub cur: (usize, usize),
    pub row_off: usize,
    pub col_off: usize,
    pub edits: BTreeMap<(usize, usize), Option<String>>,
    pub added: Vec<BTreeMap<usize, Option<String>>>,
    pub deleted: BTreeSet<usize>,
    pub editor: Option<CellEditor>,
    /// A file job (export, import, backup, restore) runs: the tab does not touch the database.
    pub locked: bool,
    /// What the tab shows: the rows, or the columns of the table.
    pub view: TabView,
    pub st: StructState,
}

/// Which of its two views a data tab shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TabView {
    Data,
    Structure,
}

/// The columns of the table as the structure view lists them, and the row picked.
#[derive(Clone, Debug, Default)]
pub struct StructState {
    pub cols: Vec<StructCol>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub seq: u64,
    pub sel: usize,
    pub off: usize,
}

impl StructState {
    /// The rows of the grid: name, type, null, default, key.
    pub fn rows(&self) -> Vec<Vec<Option<String>>> {
        self.cols
            .iter()
            .map(|c| vec![Some(c.name.clone()), Some(c.data_type.clone()), Some(if c.nullable { "YES" } else { "NO" }.to_string()), c.default.clone(), Some(if c.primary_key { "PK" } else { "" }.to_string())])
            .collect()
    }

    pub const HEADERS: [&'static str; 5] = ["column", "type", "null", "default", "key"];

    pub fn widths(&self) -> Vec<u16> {
        column_widths(&Self::HEADERS.iter().map(|h| (*h).to_string()).collect::<Vec<_>>(), &self.rows())
    }
}

impl DataTab {
    fn new(id: u64, gen: u64, entry: TableEntry) -> Self {
        DataTab {
            id,
            gen,
            entry,
            columns: Vec::new(),
            widths: Vec::new(),
            rows: Vec::new(),
            total: 0,
            page: 0,
            page_size: 0,
            sort: None,
            filters: Vec::new(),
            filter_text: String::new(),
            filter_edit: None,
            sql: String::new(),
            loading: true,
            error: None,
            seq: 0,
            committing: false,
            commit_seq: 0,
            sent: Vec::new(),
            pending_edit: None,
            cur: (0, 0),
            row_off: 0,
            col_off: 0,
            edits: BTreeMap::new(),
            added: Vec::new(),
            deleted: BTreeSet::new(),
            editor: None,
            locked: false,
            view: TabView::Data,
            st: StructState::default(),
        }
    }

    /// Ask for the columns of the table; the answer carries the new `seq`.
    pub(super) fn request_structure(&mut self, conn: &str, fx: &mut Fx) {
        self.st.seq += 1;
        self.st.loading = true;
        fx.actions.push(Action::Columns { gen: self.gen, conn: conn.to_string(), tab: self.id, seq: self.st.seq, entry: self.entry.clone() });
    }

    /// `t`: swap between the rows and the columns of the table. The columns are read again each
    /// time they are shown, so they are never older than the visit.
    pub(super) fn toggle_view(&mut self, conn: &str, fx: &mut Fx) {
        // A change in flight may reload this tab and drop what is typed into it.
        if self.locked {
            return fx.warn(BUSY);
        }
        match self.view {
            TabView::Data => {
                self.editor = None;
                self.filter_edit = None;
                self.view = TabView::Structure;
                self.request_structure(conn, fx);
            }
            TabView::Structure => self.view = TabView::Data,
        }
    }

    pub(super) fn move_sel(&mut self, d: isize, rows_vis: usize) {
        let n = self.st.cols.len();
        if n > 0 {
            self.st.sel = (self.st.sel as isize + d).clamp(0, n as isize - 1) as usize;
        }
        if rows_vis > 0 {
            if self.st.sel < self.st.off {
                self.st.off = self.st.sel;
            } else if self.st.sel >= self.st.off + rows_vis {
                self.st.off = self.st.sel + 1 - rows_vis;
            }
        }
    }

    pub fn pending(&self) -> usize {
        self.edits.len() + self.added.len() + self.deleted.len()
    }

    pub fn vrows(&self) -> usize {
        self.rows.len() + self.added.len()
    }

    pub fn pages(&self) -> u64 {
        if self.page_size == 0 {
            1
        } else {
            self.total.div_ceil(self.page_size).max(1)
        }
    }

    /// The value a cell shows now: the pending edit if there is one.
    pub fn cell(&self, r: usize, c: usize) -> Option<String> {
        if r < self.rows.len() {
            match self.edits.get(&(r, c)) {
                Some(v) => v.clone(),
                None => self.rows[r].get(c).cloned().flatten(),
            }
        } else {
            self.added.get(r - self.rows.len()).and_then(|m| m.get(&c).cloned().flatten())
        }
    }

    pub fn is_edited(&self, r: usize, c: usize) -> bool {
        if r < self.rows.len() {
            self.edits.contains_key(&(r, c))
        } else {
            self.added.get(r - self.rows.len()).is_some_and(|m| m.contains_key(&c))
        }
    }

    /// Load the page again when nothing else is going on (after an import or a restore).
    pub(super) fn reload_quietly(&mut self, conn: &str, fx: &mut Fx) {
        if !self.loading && !self.committing {
            self.request(conn, self.page, fx);
        }
    }

    pub(super) fn request(&mut self, conn: &str, page: u64, fx: &mut Fx) {
        self.seq += 1;
        self.loading = true;
        fx.actions.push(Action::LoadPage {
            gen: self.gen,
            conn: conn.to_string(),
            tab: self.id,
            seq: self.seq,
            entry: self.entry.clone(),
            page,
            sort: self.sort.clone(),
            filters: self.filters.clone(),
        });
    }

    fn apply_page(&mut self, p: Page) {
        self.loading = false;
        self.error = None;
        self.widths = column_widths(&p.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>(), &p.rows);
        // Room for the key marker and the sort arrow the header may carry.
        for (w, c) in self.widths.iter_mut().zip(&p.columns) {
            *w = (*w).max((width(&c.name) + 2 + if c.primary_key { 2 } else { 0 }) as u16).min(28);
        }
        self.columns = p.columns;
        self.rows = p.rows;
        self.total = p.total;
        self.page = p.page;
        self.page_size = p.page_size;
        self.sql = p.sql;
        self.clear_pending();
        self.cur.0 = self.cur.0.min(self.vrows().saturating_sub(1));
        self.cur.1 = self.cur.1.min(self.columns.len().saturating_sub(1));
        self.row_off = self.row_off.min(self.cur.0);
        self.col_off = self.col_off.min(self.cur.1);
    }

    pub fn clear_pending(&mut self) {
        self.edits.clear();
        self.added.clear();
        self.deleted.clear();
        self.editor = None;
    }

    /// True (with a status message) while a load or a commit is in flight.
    pub fn busy(&self, fx: &mut Fx) -> bool {
        if self.loading || self.committing || self.locked {
            fx.warn(BUSY);
            true
        } else {
            false
        }
    }

    fn blocked(&self, fx: &mut Fx) -> bool {
        if self.busy(fx) {
            return true;
        }
        if self.pending() > 0 {
            fx.warn("Commit or discard the pending changes first");
            true
        } else {
            false
        }
    }

    fn goto_page(&mut self, conn: &str, page: u64, fx: &mut Fx) {
        if self.blocked(fx) || page >= self.pages() {
            return;
        }
        self.cur.0 = 0;
        self.row_off = 0;
        self.request(conn, page, fx);
    }

    fn reload(&mut self, conn: &str, fx: &mut Fx) {
        if !self.blocked(fx) {
            self.request(conn, self.page, fx);
        }
    }

    fn toggle_sort(&mut self, col: usize, conn: &str, fx: &mut Fx) {
        let Some(c) = self.columns.get(col) else { return };
        if self.blocked(fx) {
            return;
        }
        self.sort = match &self.sort {
            Some((n, false)) if *n == c.name => Some((c.name.clone(), true)),
            _ => Some((c.name.clone(), false)),
        };
        self.cur.0 = 0;
        self.row_off = 0;
        self.request(conn, 0, fx);
    }

    fn apply_filter(&mut self, text: &str, conn: &str, fx: &mut Fx) -> bool {
        match parse_filters(text, &self.columns) {
            Ok(f) => {
                self.filters = f;
                self.filter_text = text.trim().to_string();
                self.cur.0 = 0;
                self.row_off = 0;
                self.request(conn, 0, fx);
                true
            }
            Err(e) => {
                fx.warn(e);
                false
            }
        }
    }

    fn open_filter(&mut self, fx: &mut Fx) {
        if !self.busy(fx) {
            self.filter_edit = Some(LineEdit::new(&self.filter_text));
        }
    }

    fn key_pairs(&self, r: usize) -> Vec<(String, Option<String>)> {
        self.columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.primary_key)
            .map(|(i, c)| (c.name.clone(), self.rows[r].get(i).cloned().flatten()))
            .collect()
    }

    /// The pending changes as `Core::commit` takes them: updates, inserts, then deletes.
    pub fn changes(&self) -> Vec<ChangeSpec> {
        let mut out = Vec::new();
        let mut by_row: BTreeMap<usize, Vec<(String, Option<String>)>> = BTreeMap::new();
        for ((r, c), v) in &self.edits {
            if !self.deleted.contains(r) {
                by_row.entry(*r).or_default().push((self.columns[*c].name.clone(), v.clone()));
            }
        }
        for (r, set) in by_row {
            out.push(ChangeSpec::Update { key: self.key_pairs(r), set });
        }
        for m in &self.added {
            out.push(ChangeSpec::Insert { values: m.iter().map(|(c, v)| (self.columns[*c].name.clone(), v.clone())).collect() });
        }
        for r in &self.deleted {
            out.push(ChangeSpec::Delete { key: self.key_pairs(*r) });
        }
        out
    }

    /// Send the pending changes for review (or to run, when Safe Mode is off).
    fn commit(&mut self, conn: &str, fx: &mut Fx) {
        if self.busy(fx) {
            return;
        }
        if self.pending() == 0 {
            fx.note("Nothing to commit");
            return;
        }
        let changes = self.changes();
        self.send_commit(conn, changes, false, fx);
    }

    /// Send exactly `changes`; a confirmed send is the list the user was shown.
    fn send_commit(&mut self, conn: &str, changes: Vec<ChangeSpec>, confirmed: bool, fx: &mut Fx) {
        self.commit_seq += 1;
        self.committing = true;
        self.sent = changes.clone();
        fx.actions.push(Action::Commit {
            gen: self.gen,
            conn: conn.to_string(),
            tab: self.id,
            seq: self.commit_seq,
            schema: self.entry.schema.clone(),
            table: self.entry.name.clone(),
            changes,
            confirmed,
        });
    }

    fn discard(&mut self, fx: &mut Fx) {
        if self.busy(fx) {
            return;
        }
        let n = self.pending();
        if n == 0 {
            fx.note("Nothing to discard");
        } else {
            fx.dialog = Some(Dialog::Confirm {
                title: "Discard changes".into(),
                lines: vec![format!("Throw away {n} pending change{}?", if n == 1 { "" } else { "s" })],
                yes: "Discard".into(),
                then: Then::Discard(self.id),
            });
        }
    }

    fn add_row(&mut self, fx: &mut Fx) {
        if self.busy(fx) {
            return;
        }
        self.added.push(BTreeMap::new());
        self.cur.0 = self.vrows() - 1;
    }

    fn delete_row(&mut self, fx: &mut Fx) {
        if self.busy(fx) {
            return;
        }
        let r = self.cur.0;
        if r >= self.vrows() {
            return;
        }
        if r >= self.rows.len() {
            self.added.remove(r - self.rows.len());
            self.cur.0 = self.cur.0.min(self.vrows().saturating_sub(1));
        } else if !self.deleted.remove(&r) {
            self.deleted.insert(r);
        }
    }

    fn undo(&mut self, fx: &mut Fx) {
        if self.busy(fx) {
            return;
        }
        let (r, c) = self.cur;
        if r < self.rows.len() {
            if self.edits.remove(&(r, c)).is_none() {
                self.deleted.remove(&r);
            }
        } else if let Some(m) = self.added.get_mut(r - self.rows.len()) {
            m.remove(&c);
        }
    }

    /// The cursor cell when it may be edited now; otherwise says why not. While a load or a
    /// commit is in flight the edit is queued instead, and opens when that answer arrives.
    fn editable_cell(&mut self, dialog: bool, fx: &mut Fx) -> Option<(usize, usize)> {
        // A job locks the tab: nothing is edited (and nothing queued) until it is over.
        if self.locked {
            fx.warn(BUSY);
            return None;
        }
        if self.loading || self.committing {
            self.queue_edit(dialog, fx);
            return None;
        }
        let (r, c) = self.cur;
        if r >= self.vrows() || c >= self.columns.len() {
            return None;
        }
        if self.deleted.contains(&r) {
            fx.warn("This row is marked for deletion; press u to undo that first");
            return None;
        }
        Some((r, c))
    }

    fn queue_edit(&mut self, dialog: bool, fx: &mut Fx) {
        let seq = if self.committing { self.commit_seq } else { self.seq };
        let text = self.pending_edit.take().map(|p| p.text).unwrap_or_default();
        self.pending_edit = Some(EditRequest { gen: self.gen, seq, dialog, text });
        self.say_waiting(fx);
    }

    fn say_waiting(&self, fx: &mut Fx) {
        let n = self.pending_edit.as_ref().map_or(0, |p| p.text.chars().count());
        if n == 0 {
            fx.warn(OPENING);
        } else {
            fx.warn(format!("Opening the editor when the page is ready… ({n} character(s) typed; Esc cancels)"));
        }
    }

    /// Keep text typed or pasted while an edit waits to open.
    pub fn buffer_edit(&mut self, text: &str, fx: &mut Fx) {
        if let Some(p) = self.pending_edit.as_mut() {
            p.text.push_str(text);
        }
        self.say_waiting(fx);
    }

    /// Forget the waiting edit and say what was lost with it.
    fn drop_edit(&mut self, why: &str, fx: &mut Fx) {
        if let Some(p) = self.pending_edit.take() {
            let n = p.text.chars().count();
            fx.warn(format!("Edit not opened: {why}; {n} typed character(s) dropped"));
        }
    }

    /// The answer a waiting edit was waiting for has come: open it as Enter would, with what was
    /// typed meanwhile at the end. `here` is false when the user is no longer on this tab.
    fn open_queued_edit(&mut self, gen: u64, seq: u64, here: bool, fx: &mut Fx) {
        let Some(p) = &self.pending_edit else { return };
        let (dialog, typed) = (p.dialog, p.text.clone());
        let why = if p.gen != gen || p.seq != seq {
            "the table was reloaded meanwhile"
        } else if !here {
            "you left the tab"
        } else if self.loading || self.committing {
            "it is busy again"
        } else if self.error.is_some() {
            "the page did not load"
        } else if self.cur.0 >= self.vrows() || self.cur.1 >= self.columns.len() {
            "there is no cell under the cursor"
        } else if self.deleted.contains(&self.cur.0) {
            "the row is marked for deletion"
        } else {
            self.pending_edit = None;
            fx.note("");
            let (r, c) = self.cur;
            return self.open_cell(r, c, dialog, &typed, fx);
        };
        self.drop_edit(why, fx);
    }

    /// Edit the cursor cell: inline, or in the value dialog when asked to or when the value
    /// (with `typed` at its end) does not fit its column.
    fn open_cell(&mut self, r: usize, c: usize, dialog: bool, typed: &str, fx: &mut Fx) {
        let v = self.cell(r, c);
        let cur = v.as_deref().unwrap_or("");
        if dialog || self.needs_dialog(&format!("{cur}{typed}"), c) {
            let mut dlg = self.new_value(r, c, cur, v.is_none());
            if !typed.is_empty() {
                dlg.ta.move_cursor(CursorMove::Bottom);
                dlg.ta.move_cursor(CursorMove::End);
                dlg.paste(typed);
            }
            fx.dialog = Some(Dialog::Value(Box::new(dlg)));
            return;
        }
        let mut le = LineEdit::new(cur);
        let mut null = v.is_none();
        if !typed.is_empty() {
            le.paste(typed);
            null = false;
        }
        self.editor = Some(CellEditor { row: r, col: c, null, le });
    }

    /// `y`: copy the value of the cursor cell as it shows now (NULL copies as nothing).
    fn copy_cell(&self, fx: &mut Fx) {
        let (r, c) = self.cur;
        if r >= self.vrows() || c >= self.columns.len() {
            return fx.note("Nothing to copy");
        }
        clip::request(self.cell(r, c).unwrap_or_default(), fx);
    }

    /// `Y`: copy the row of the cursor as tab-separated values.
    fn copy_row(&self, fx: &mut Fx) {
        let r = self.cur.0;
        if r >= self.vrows() || self.columns.is_empty() {
            return fx.note("Nothing to copy");
        }
        let cells: Vec<Option<String>> = (0..self.columns.len()).map(|c| self.cell(r, c)).collect();
        clip::request(clip::tsv_row(cells.iter().map(|v| v.as_deref())), fx);
    }

    /// Edit the cursor cell: inline, or in the value dialog when the value does not fit its column.
    fn start_edit(&mut self, fx: &mut Fx) {
        if let Some((r, c)) = self.editable_cell(false, fx) {
            self.open_cell(r, c, false, "", fx);
        }
    }

    /// Open the value dialog on the cursor cell (key `v`).
    fn open_value(&mut self, fx: &mut Fx) {
        if let Some((r, c)) = self.editable_cell(true, fx) {
            self.open_cell(r, c, true, "", fx);
        }
    }

    /// True when `text` would not show whole in column `c`, or has line breaks.
    fn needs_dialog(&self, text: &str, c: usize) -> bool {
        text.contains(['\n', '\r']) || width(text) > self.widths.get(c).copied().unwrap_or(28) as usize
    }

    /// A value dialog for cell (r, c) starting with `text` (or NULL); changes are measured
    /// against the value the cell holds now.
    fn new_value(&self, r: usize, c: usize, text: &str, null: bool) -> ValueDlg {
        let col = &self.columns[c];
        let ty = col.data_type.to_lowercase();
        let binary = ["bytea", "blob", "binary"].iter().any(|t| ty.contains(t));
        let title = format!("{}.{} · row {}", self.entry.label(), col.name, r + 1);
        ValueDlg::new(title, Some(ValueTarget { tab: self.id, row: r, col: c }), text, null, self.cell(r, c), binary)
    }

    /// Move what the inline editor holds (plus `paste`, typed in at the cursor) into the dialog.
    fn editor_to_value(&mut self, paste: Option<&str>, fx: &mut Fx) {
        let Some(ed) = self.editor.take() else { return };
        if ed.col >= self.columns.len() {
            return;
        }
        let (line, col) = (ed.le.ta.cursor().0 as u16, ed.le.ta.cursor().1 as u16);
        let mut v = self.new_value(ed.row, ed.col, &ed.le.text(), ed.null);
        v.ta.move_cursor(CursorMove::Jump(line, col));
        if let Some(p) = paste {
            v.paste(p);
        }
        fx.dialog = Some(Dialog::Value(Box::new(v)));
    }

    /// True when `text`, pasted into the inline editor, would not fit its text area.
    fn paste_overflows(&self, text: &str, grid: Rect) -> bool {
        let Some(ed) = &self.editor else { return false };
        let room = editor_rect(self, grid, ed).map_or(21, |r| editor_split(r).0.width) as usize;
        let text = text.trim_end_matches(['\n', '\r']);
        let flat = text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t')).count();
        text.contains(['\n', '\r']) || width(&ed.le.text()) + flat >= room
    }

    fn finish_edit(&mut self, accept: bool) {
        let Some(ed) = self.editor.take() else { return };
        if !accept {
            return;
        }
        let new = if ed.null { None } else { Some(ed.le.text()) };
        self.store_value(ed.row, ed.col, new);
    }

    /// Record `new` as the value of a cell: a pending edit unless it equals the stored value.
    fn store_value(&mut self, row: usize, col: usize, new: Option<String>) {
        if row < self.rows.len() {
            let orig = self.rows[row].get(col).cloned().flatten();
            if orig == new {
                self.edits.remove(&(row, col));
            } else {
                self.edits.insert((row, col), new);
            }
        } else if let Some(m) = self.added.get_mut(row - self.rows.len()) {
            m.insert(col, new);
        }
    }

    /// Apply the value dialog: as an inline edit would, refused while loading or committing.
    fn apply_value(&mut self, row: usize, col: usize, new: Option<String>, fx: &mut Fx) -> bool {
        if self.busy(fx) {
            return false;
        }
        if row >= self.vrows() || col >= self.columns.len() || self.deleted.contains(&row) {
            fx.warn("That cell is no longer there to edit");
            return false;
        }
        self.store_value(row, col, new);
        if self.is_edited(row, col) {
            fx.note("Applied — press Ctrl+S again to commit");
        } else {
            fx.note("Value left as it was");
        }
        true
    }

    /// Keep the cursor cell inside the grid viewport.
    pub fn ensure_visible(&mut self, grid: Rect) {
        let rows_vis = grid.height.saturating_sub(1) as usize;
        if rows_vis > 0 {
            if self.cur.0 < self.row_off {
                self.row_off = self.cur.0;
            } else if self.cur.0 >= self.row_off + rows_vis {
                self.row_off = self.cur.0 + 1 - rows_vis;
            }
        }
        let avail = grid.width.saturating_sub(self.gutter());
        self.col_off = self.col_off.min(self.cur.1);
        while self.col_off < self.cur.1 {
            let vis = visible_cols(&self.widths, self.col_off, avail);
            if vis.iter().any(|(i, _, w)| *i == self.cur.1 && *w == self.widths[*i]) {
                break;
            }
            self.col_off += 1;
        }
    }

    pub fn gutter(&self) -> u16 {
        digits(self.vrows()) + 1
    }

    /// The row and column under a click inside the grid, if any.
    fn cell_at(&self, grid: Rect, x: u16, y: u16) -> Option<(usize, usize)> {
        if y <= grid.y || y >= grid.y + grid.height || x < grid.x + self.gutter() {
            return None;
        }
        let r = self.row_off + (y - grid.y - 1) as usize;
        let col = visible_cols(&self.widths, self.col_off, grid.width.saturating_sub(self.gutter()))
            .into_iter()
            .find(|(_, cx, w)| x >= grid.x + self.gutter() + cx && x < grid.x + self.gutter() + cx + w)?
            .0;
        (r < self.vrows()).then_some((r, col))
    }

    fn move_cur(&mut self, dr: isize, dc: isize, grid: Rect) {
        let rows = self.vrows();
        if rows > 0 {
            self.cur.0 = (self.cur.0 as isize + dr).clamp(0, rows as isize - 1) as usize;
        }
        let cols = self.columns.len();
        if cols > 0 {
            self.cur.1 = (self.cur.1 as isize + dc).clamp(0, cols as isize - 1) as usize;
        }
        self.ensure_visible(grid);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SqlFocus {
    Editor,
    Results,
}

pub struct SqlTab {
    pub id: u64,
    pub gen: u64,
    pub n: u64,
    pub ta: TextArea<'static>,
    pub focus: SqlFocus,
    pub running: bool,
    pub seq: u64,
    pub error: Option<String>,
    pub results: Vec<StmtResult>,
    pub widths: Vec<Vec<u16>>,
    pub active: usize,
    pub ran: bool,
    pub ms: u64,
    pub row_off: usize,
    pub col_off: usize,
    /// The selected result cell (row, column).
    pub cur: (usize, usize),
    /// What was last sent, kept so a Safe Mode confirmation can send the same text again.
    pub last_sql: String,
    /// A file job runs: the tab does not touch the database.
    pub locked: bool,
}

impl SqlTab {
    fn new(id: u64, gen: u64, n: u64) -> Self {
        let mut ta = TextArea::default();
        ta.set_cursor_line_style(ratatui::style::Style::default());
        ta.set_placeholder_text("SELECT * FROM ...");
        SqlTab {
            id,
            gen,
            n,
            ta,
            focus: SqlFocus::Editor,
            running: false,
            seq: 0,
            error: None,
            results: Vec::new(),
            widths: Vec::new(),
            active: 0,
            ran: false,
            ms: 0,
            row_off: 0,
            col_off: 0,
            cur: (0, 0),
            last_sql: String::new(),
            locked: false,
        }
    }

    pub fn text(&self) -> String {
        self.ta.lines().join("\n")
    }

    /// Replace the editor's text, the cursor at its end.
    fn set_text(&mut self, text: &str) {
        let mut ta = TextArea::new(text.replace("\r\n", "\n").split('\n').map(str::to_string).collect());
        ta.set_cursor_line_style(ratatui::style::Style::default());
        ta.set_placeholder_text("SELECT * FROM ...");
        ta.move_cursor(CursorMove::Bottom);
        ta.move_cursor(CursorMove::End);
        self.ta = ta;
    }

    /// `y`: copy the selected result cell (NULL copies as nothing).
    fn copy_cell(&self, fx: &mut Fx) {
        match self.results.get(self.active).and_then(|r| r.rows.get(self.cur.0)).and_then(|row| row.get(self.cur.1)) {
            Some(v) => clip::request(v.clone().unwrap_or_default(), fx),
            None => fx.note("Nothing to copy"),
        }
    }

    /// `Y`: copy the row of the selected result cell as tab-separated values.
    fn copy_row(&self, fx: &mut Fx) {
        match self.results.get(self.active).and_then(|r| r.rows.get(self.cur.0)) {
            Some(row) => clip::request(clip::tsv_row(row.iter().map(|v| v.as_deref())), fx),
            None => fx.note("Nothing to copy"),
        }
    }

    /// The SQL to run: the selection if there is one, else the statement under the cursor.
    pub fn current_sql(&self) -> String {
        let lines = self.ta.lines();
        if let Some(((r0, c0), (r1, c1))) = self.ta.selection_range() {
            let mut out = String::new();
            for (r, line) in lines.iter().enumerate().take(r1 + 1).skip(r0) {
                let from = if r == r0 { c0 } else { 0 };
                let to = if r == r1 { c1 } else { usize::MAX };
                out.extend(line.chars().skip(from).take(to.saturating_sub(from)));
                if r != r1 {
                    out.push('\n');
                }
            }
            if !out.trim().is_empty() {
                return out;
            }
        }
        let (row, col) = (self.ta.cursor().0, self.ta.cursor().1);
        let pos: usize = lines.iter().take(row).map(|l| l.chars().count() + 1).sum::<usize>() + col;
        statement_at(&self.text(), pos)
    }

    fn run(&mut self, conn: &str, all: bool, confirmed: bool, sql: Option<String>, fx: &mut Fx) {
        let sql = sql.unwrap_or_else(|| if all { self.text() } else { self.current_sql() });
        if sql.trim().is_empty() {
            fx.note("Nothing to run");
            return;
        }
        if self.running || self.locked {
            fx.warn(BUSY);
            return;
        }
        self.seq += 1;
        self.running = true;
        self.last_sql = sql.clone();
        fx.actions.push(Action::RunSql { gen: self.gen, conn: conn.to_string(), tab: self.id, seq: self.seq, sql, confirmed });
    }

    fn apply(&mut self, out: QueryOutcome) {
        self.running = false;
        self.error = None;
        self.ran = true;
        self.ms = out.ms;
        self.widths = out
            .results
            .iter()
            .map(|r| column_widths(&r.columns, &r.rows))
            .collect();
        self.results = out.results;
        self.active = 0;
        self.row_off = 0;
        self.col_off = 0;
        self.cur = (0, 0);
    }

    /// Move the selected result cell and scroll so it shows.
    fn move_cur(&mut self, dr: isize, dc: isize, content: Rect) {
        let Some(r) = self.results.get(self.active) else { return };
        let (nrows, ncols) = (r.rows.len(), r.columns.len());
        if nrows > 0 {
            self.cur.0 = (self.cur.0 as isize + dr).clamp(0, nrows as isize - 1) as usize;
        }
        if ncols > 0 {
            self.cur.1 = (self.cur.1 as isize + dc).clamp(0, ncols as isize - 1) as usize;
        }
        let g = sql_geo(content).res_grid;
        let rows_vis = g.height.saturating_sub(1) as usize;
        if rows_vis > 0 {
            if self.cur.0 < self.row_off {
                self.row_off = self.cur.0;
            } else if self.cur.0 >= self.row_off + rows_vis {
                self.row_off = self.cur.0 + 1 - rows_vis;
            }
        }
        let avail = g.width.saturating_sub(digits(nrows) + 1);
        let widths = &self.widths[self.active];
        self.col_off = self.col_off.min(self.cur.1);
        while self.col_off < self.cur.1 {
            let vis = visible_cols(widths, self.col_off, avail);
            if vis.iter().any(|(i, _, w)| *i == self.cur.1 && *w == widths[*i]) {
                break;
            }
            self.col_off += 1;
        }
    }

    /// The result cell under a click inside the result grid, if any.
    fn cell_at(&self, grid: Rect, x: u16, y: u16) -> Option<(usize, usize)> {
        let r = self.results.get(self.active)?;
        let gutter = digits(r.rows.len()) + 1;
        if y <= grid.y || y >= grid.y + grid.height || x < grid.x + gutter {
            return None;
        }
        let row = self.row_off + (y - grid.y - 1) as usize;
        let col = visible_cols(&self.widths[self.active], self.col_off, grid.width.saturating_sub(gutter))
            .into_iter()
            .find(|(_, cx, w)| x >= grid.x + gutter + cx && x < grid.x + gutter + cx + w)?
            .0;
        (row < r.rows.len()).then_some((row, col))
    }

    /// Show the selected result cell whole in a read-only value dialog.
    fn open_value(&self, fx: &mut Fx) {
        let Some(r) = self.results.get(self.active) else { return };
        let Some(row) = r.rows.get(self.cur.0) else { return };
        let Some(name) = r.columns.get(self.cur.1) else { return };
        let v = row.get(self.cur.1).cloned().flatten();
        let title = format!("Result · {name} · row {}", self.cur.0 + 1);
        fx.dialog = Some(Dialog::Value(Box::new(ValueDlg::new(title, None, v.as_deref().unwrap_or(""), v.is_none(), None, false))));
    }

    /// Scroll the result rows by `d`; the selected cell moves with them and stays in the `rows_vis` shown.
    fn scroll_rows(&mut self, d: isize, rows_vis: usize) {
        let n = self.results.get(self.active).map_or(0, |r| r.rows.len());
        let before = self.row_off as isize;
        self.row_off = (before + d).clamp(0, n.saturating_sub(1) as isize) as usize;
        let moved = self.row_off as isize - before;
        let last = (self.row_off + rows_vis.max(1) - 1).min(n.saturating_sub(1));
        self.cur.0 = ((self.cur.0 as isize + moved).max(0) as usize).clamp(self.row_off, last.max(self.row_off));
    }

    fn scroll_cols(&mut self, d: isize) {
        let n = self.widths.get(self.active).map_or(0, Vec::len);
        self.col_off = (self.col_off as isize + d).clamp(0, n.saturating_sub(1) as isize) as usize;
    }

    fn switch_result(&mut self, d: isize) {
        let n = self.results.len() as isize;
        if n > 1 {
            self.active = (self.active as isize + d).rem_euclid(n) as usize;
            self.row_off = 0;
            self.col_off = 0;
            self.cur = (0, 0);
        }
    }
}

/// The name of a table to paste into SQL: qualified with its schema on Postgres unless that is `public`.
pub fn table_name(t: &TableEntry, driver: &str) -> String {
    if driver == "postgres" && !t.schema.is_empty() && t.schema != "public" {
        format!("{}.{}", t.schema, t.name)
    } else {
        t.name.clone()
    }
}

/// The statement around char offset `pos`: quotes and comments are respected, `;` ends one.
/// On the blank space after the last `;` it is the statement before.
pub fn statement_at(sql: &str, pos: usize) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let (mut start, mut i) = (0usize, 0usize);
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else if ch == '\'' || ch == '"' || ch == '`' {
            quote = Some(ch);
        } else if ch == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        } else if ch == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
            continue;
        } else if ch == ';' {
            spans.push((start, i));
            start = i + 1;
        }
        i += 1;
    }
    spans.push((start, chars.len()));
    let text = |s: usize, e: usize| chars[s..e.min(chars.len())].iter().collect::<String>();
    for (s, e) in &spans {
        if pos <= *e && !text(*s, *e).trim().is_empty() {
            return text(*s, *e);
        }
    }
    spans
        .iter()
        .rev()
        .find(|(s, e)| *e <= pos && !text(*s, *e).trim().is_empty())
        .map(|(s, e)| text(*s, *e))
        .unwrap_or_default()
}

// ---------------------------------------------------------------- the workspace

pub struct Workspace {
    pub gen: u64,
    /// Bumped by every Safe Mode change; a re-read of the connection older than that is stale.
    pub safe_epoch: u64,
    pub conn: ConnItem,
    pub tables: Vec<TableEntry>,
    pub tsel: usize,
    pub tscroll: usize,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub focus: Focus,
    pub left_user: Option<u16>,
    pub drag: bool,
    sql_count: u64,
    /// What the running file job is called, while one runs.
    pub job: Option<String>,
    pub env: FileEnv,
}

fn ctrl(k: &KeyEvent) -> bool {
    k.modifiers.contains(KeyModifiers::CONTROL)
}

impl Workspace {
    pub fn new(o: Opened) -> Self {
        Workspace {
            gen: next_id(),
            safe_epoch: 0,
            conn: o.connection,
            tables: o.tables,
            tsel: 0,
            tscroll: 0,
            tabs: Vec::new(),
            active: 0,
            focus: Focus::Tables,
            left_user: None,
            drag: false,
            sql_count: 0,
            job: None,
            env: FileEnv::system(),
        }
    }

    pub fn id(&self) -> &str {
        &self.conn.conn.id
    }

    pub fn safe_label(&self) -> &'static str {
        match self.conn.conn.safe_mode {
            0 => "Safe: off",
            1 => "Safe: ask",
            _ => "Safe: read-only",
        }
    }

    pub fn has_pending(&self) -> bool {
        self.tabs.iter().any(|t| t.pending() > 0)
    }

    /// The buttons of the top bar. `[History H]` goes first when it would squeeze the connection's
    /// name or tag: those stay whole, and `H` works anyway.
    pub fn top_bar(&self, top: Rect) -> Vec<Placed<TopBtn>> {
        let c = &self.conn.conn;
        let with = top_buttons_with(top, self.safe_label(), true);
        let room = with.first().map_or(top.width, |b| b.rect.x).saturating_sub(1) as usize;
        if width(&c.name) + width(&format!("[{}]", c.tag)) + 3 <= room {
            with
        } else {
            top_buttons_with(top, self.safe_label(), false)
        }
    }

    pub fn tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub(super) fn find(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id() == id)
    }

    /// Titles of the tab bar, scrolled so the active tab shows, then the `[+ SQL]` button.
    pub fn tab_hits(&self, bar: Rect) -> (Vec<TabHit>, Rect) {
        let sizes: Vec<u16> = self.tabs.iter().map(|t| width(&truncate(&t.title(), 16)) as u16 + 4).collect();
        let room = bar.width.saturating_sub(7);
        let mut first = 0;
        while first < self.active && sizes[first..=self.active].iter().sum::<u16>() > room {
            first += 1;
        }
        let mut x = bar.x;
        let mut hits = Vec::new();
        for (i, w) in sizes.iter().enumerate().skip(first) {
            if x + w > bar.x + room {
                break;
            }
            hits.push(TabHit { index: i, title: Rect::new(x, bar.y, *w - 2, 1), close: Rect::new(x + *w - 2, bar.y, 2, 1) });
            x += w;
        }
        (hits, Rect::new(x, bar.y, 7.min((bar.x + bar.width).saturating_sub(x)), 1))
    }

    pub(super) fn open_table(&mut self, idx: usize, fx: &mut Fx) {
        let Some(entry) = self.tables.get(idx).cloned() else { return };
        self.tsel = idx;
        self.focus = Focus::Content;
        if let Some(i) = self.tabs.iter().position(|t| matches!(t, Tab::Data(d) if d.entry.name == entry.name && d.entry.schema == entry.schema)) {
            self.active = i;
            return;
        }
        let mut t = DataTab::new(next_id(), self.gen, entry);
        t.locked = self.job.is_some();
        t.request(&self.conn.conn.id.clone(), 0, fx);
        self.tabs.push(Tab::Data(Box::new(t)));
        self.active = self.tabs.len() - 1;
    }

    pub fn new_sql(&mut self) {
        self.sql_count += 1;
        let mut t = SqlTab::new(next_id(), self.gen, self.sql_count);
        t.locked = self.job.is_some();
        self.tabs.push(Tab::Sql(Box::new(t)));
        self.active = self.tabs.len() - 1;
        self.focus = Focus::Content;
    }

    /// A new SQL tab that already holds `sql` (from the history); it is not run.
    pub fn new_sql_with(&mut self, sql: &str) {
        self.new_sql();
        if let Some(Tab::Sql(s)) = self.tabs.last_mut() {
            s.set_text(sql);
        }
    }

    fn close_tab(&mut self, i: usize, fx: &mut Fx) {
        let Some(t) = self.tabs.get(i) else { return };
        if let Tab::Sql(s) = t {
            if !s.text().trim().is_empty() {
                fx.dialog = Some(Dialog::Confirm {
                    title: "Close tab".into(),
                    lines: vec![format!("Close SQL {} and drop its text?", s.n)],
                    yes: "Close".into(),
                    then: Then::CloseTab(s.id),
                });
                return;
            }
        }
        if t.pending() > 0 {
            fx.dialog = Some(Dialog::Confirm {
                title: "Close tab".into(),
                lines: vec![format!("\"{}\" has {} pending change(s). Close and discard them?", t.title(), t.pending())],
                yes: "Close".into(),
                then: Then::CloseTab(t.id()),
            });
            return;
        }
        self.tabs.remove(i);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        if self.tabs.is_empty() {
            self.focus = Focus::Tables;
        }
    }

    pub fn close_tab_id(&mut self, id: u64) {
        if let Some(i) = self.tabs.iter().position(|t| t.id() == id) {
            if let Some(Tab::Data(d)) = self.tabs.get_mut(i) {
                d.clear_pending();
            }
            self.tabs.remove(i);
            if self.active >= self.tabs.len() {
                self.active = self.tabs.len().saturating_sub(1);
            }
        }
    }

    pub fn discard(&mut self, id: u64) {
        if let Some(Tab::Data(d)) = self.find(id) {
            d.clear_pending();
        }
    }

    /// Send the changes the dialog showed, not whatever the tab holds now.
    pub fn commit_confirmed(&mut self, id: u64, changes: Vec<ChangeSpec>, fx: &mut Fx) {
        let conn = self.conn.conn.id.clone();
        if let Some(Tab::Data(d)) = self.find(id) {
            if d.busy(fx) {
                return;
            }
            d.send_commit(&conn, changes, true, fx);
        }
    }

    pub fn run_confirmed(&mut self, id: u64, sql: String, fx: &mut Fx) {
        let conn = self.conn.conn.id.clone();
        if let Some(Tab::Sql(s)) = self.find(id) {
            s.run(&conn, false, true, Some(sql), fx);
        }
    }

    fn switch_tab(&mut self, d: isize) {
        let n = self.tabs.len() as isize;
        if n > 0 {
            self.active = (self.active as isize + d).rem_euclid(n) as usize;
        }
    }

    fn cycle_focus(&mut self) {
        match (self.focus, self.tabs.get_mut(self.active)) {
            (Focus::Tables, Some(_)) => {
                self.focus = Focus::Content;
                if let Some(Tab::Sql(s)) = self.tabs.get_mut(self.active) {
                    s.focus = SqlFocus::Editor;
                }
            }
            (Focus::Content, Some(Tab::Sql(s))) if s.focus == SqlFocus::Editor => s.focus = SqlFocus::Results,
            _ => self.focus = Focus::Tables,
        }
    }

    /// True when keys should go to a text field, not be read as commands.
    pub fn typing(&self) -> bool {
        if self.focus != Focus::Content {
            return false;
        }
        match self.tab() {
            Some(Tab::Data(d)) => d.editor.is_some() || d.filter_edit.is_some(),
            Some(Tab::Sql(s)) => s.focus == SqlFocus::Editor,
            None => false,
        }
    }

    // ------------------------------------------------------------ results of core calls

    pub fn on_page(&mut self, tab: u64, seq: u64, res: Result<Page, CoreError>, fx: &mut Fx) {
        let gen = self.gen;
        let here = self.focus == Focus::Content && self.tab().is_some_and(|t| t.id() == tab);
        if let Some(Tab::Data(d)) = self.find(tab) {
            if d.seq != seq {
                return;
            }
            match res {
                Ok(p) => d.apply_page(p),
                Err(e) => {
                    d.loading = false;
                    d.error = Some(e.message);
                }
            }
            d.open_queued_edit(gen, seq, here, fx);
        }
    }

    pub fn on_query(&mut self, tab: u64, seq: u64, res: Result<QueryOutcome, CoreError>, fx: &mut Fx) {
        let id = self.conn.conn.id.clone();
        let gen = self.gen;
        fx.actions.push(Action::RefreshConn { gen, epoch: self.safe_epoch, id });
        let name = self.conn.conn.name.clone();
        let Some(Tab::Sql(s)) = self.find(tab) else { return };
        if s.seq != seq {
            return;
        }
        match res {
            Ok(o) => s.apply(o),
            Err(e) => {
                s.running = false;
                if let Some(sql) = e.needs_confirm {
                    fx.dialog = Some(Dialog::Review {
                        conn: name,
                        statements: sql,
                        yes: "Run".into(),
                        then: Then::RunSql(tab, s.last_sql.clone()),
                        scroll: 0,
                        head: None,
                    });
                } else {
                    s.error = Some(e.message);
                    s.ran = true;
                    s.results.clear();
                }
            }
        }
    }

    pub fn on_committed(&mut self, tab: u64, seq: u64, res: Result<Committed, CoreError>, fx: &mut Fx) {
        let conn = self.conn.conn.id.clone();
        let gen = self.gen;
        fx.actions.push(Action::RefreshConn { gen, epoch: self.safe_epoch, id: conn.clone() });
        let name = self.conn.conn.name.clone();
        let Some(Tab::Data(d)) = self.find(tab) else { return };
        if d.commit_seq != seq || !d.committing {
            return;
        }
        d.committing = false;
        match res {
            Ok(c) => {
                fx.note(format!("Committed {} statement(s), {} row(s) affected", c.sql.len(), c.affected));
                d.clear_pending();
                d.request(&conn, d.page, fx);
                // The edit that waited for the commit now waits for the reload that follows it.
                if let Some(p) = d.pending_edit.as_mut() {
                    p.seq = d.seq;
                }
            }
            Err(e) => {
                d.drop_edit("the commit did not go through", fx);
                match e.needs_confirm {
                    Some(sql) => {
                        // What is shown is what a yes sends: the changes of this very request.
                        let changes = std::mem::take(&mut d.sent);
                        fx.dialog = Some(Dialog::Review {
                            conn: name,
                            statements: sql,
                            yes: "Run".into(),
                            then: Then::Commit { tab, changes },
                            scroll: 0,
                            head: None,
                        })
                    }
                    None => {
                        fx.dialog = Some(Dialog::Message { title: "Commit failed".into(), lines: vec![e.message] });
                    }
                }
            }
        }
    }

    /// Show the Safe Mode choice and re-read the level, which another process may have changed.
    pub fn open_safe(&self, fx: &mut Fx) {
        fx.dialog = Some(Dialog::Safe { sel: self.conn.conn.safe_mode });
        fx.actions.push(Action::RefreshConn { gen: self.gen, epoch: self.safe_epoch, id: self.conn.conn.id.clone() });
    }

    /// Store what the value dialog holds into its cell.
    pub fn apply_value(&mut self, t: &ValueTarget, new: Option<String>, fx: &mut Fx) -> bool {
        match self.find(t.tab) {
            Some(Tab::Data(d)) => d.apply_value(t.row, t.col, new, fx),
            _ => {
                fx.warn("That table is no longer open");
                false
            }
        }
    }

    /// Text pasted into the focused field: one line in the cell and filter editors (a paste that
    /// does not fit the cell editor moves to the value dialog), as typed (newlines kept) in the
    /// SQL editor, ignored anywhere else.
    pub fn on_paste(&mut self, text: &str, size: Rect, fx: &mut Fx) {
        if self.focus != Focus::Content {
            return;
        }
        let grid = data_geo(geo(size, self.left_user).content).grid;
        match self.tabs.get_mut(self.active) {
            Some(Tab::Data(d)) => {
                if d.editor.is_some() {
                    if d.paste_overflows(text, grid) {
                        d.editor_to_value(Some(text.trim_end_matches(['\n', '\r'])), fx);
                    } else if let Some(e) = d.editor.as_mut() {
                        e.le.paste(text);
                        e.null = false;
                    }
                } else if d.pending_edit.is_some() && d.filter_edit.is_none() {
                    d.buffer_edit(&text.trim_end_matches(['\n', '\r']).replace("\r\n", "\n").replace('\r', "\n"), fx);
                } else if let Some(f) = d.filter_edit.as_mut() {
                    f.paste(text);
                }
            }
            Some(Tab::Sql(s)) if s.focus == SqlFocus::Editor => {
                s.ta.insert_str(text.replace("\r\n", "\n").replace('\r', "\n"));
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ keys

    pub fn on_key(&mut self, k: KeyEvent, size: Rect, fx: &mut Fx) {
        let g = geo(size, self.left_user);
        let conn = self.conn.conn.id.clone();
        let c = ctrl(&k);
        // An edit waits for the page: what is typed is for its cell, and Esc gives it up.
        if self.focus == Focus::Content {
            if let Some(Tab::Data(d)) = self.tabs.get_mut(self.active).filter(|t| matches!(t, Tab::Data(d) if d.pending_edit.is_some() && d.filter_edit.is_none())) {
                match k.code {
                    KeyCode::Char(ch) if !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => return d.buffer_edit(ch.encode_utf8(&mut [0; 4]), fx),
                    KeyCode::Esc => {
                        let n = d.pending_edit.take().map_or(0, |p| p.text.chars().count());
                        return fx.note(format!("Edit cancelled; {n} typed character(s) dropped"));
                    }
                    _ => {}
                }
            }
        }
        // Keys that work wherever the focus is.
        match k.code {
            KeyCode::F(1) => return fx.help = true,
            KeyCode::F(3) => return fx.disconnect = true,
            KeyCode::F(4) => return self.open_safe(fx),
            KeyCode::F(5) | KeyCode::F(6) => return self.run_key(&conn, k.code == KeyCode::F(6), fx),
            KeyCode::F(7) => return self.switch_tab(-1),
            KeyCode::F(8) => return self.switch_tab(1),
            // Mac F-keys are media keys by default: the same commands on Ctrl.
            KeyCode::PageUp if c => return self.switch_tab(-1),
            KeyCode::PageDown if c => return self.switch_tab(1),
            // Ctrl+A/E/W/K/U are editing keys: while a text field has the focus they belong to
            // it, so run-all is Ctrl+G and Ctrl+W closes a tab only outside text fields.
            KeyCode::Char('r') if c && !self.cell_or_filter_open() => return self.run_key(&conn, false, fx),
            KeyCode::Char('g') if c => return self.run_key(&conn, true, fx),
            KeyCode::Char('t') if c && !self.cell_or_filter_open() => return self.open_safe(fx),
            KeyCode::Char('w') if c && !self.typing() => return self.close_tab(self.active, fx),
            KeyCode::Tab | KeyCode::BackTab if !self.cell_or_filter_open() => return self.cycle_focus(),
            // File features. In the SQL editor Ctrl+X still cuts a selection and Ctrl+B is the
            // cursor; Ctrl+I is Tab in a terminal, so import is Ctrl+O.
            KeyCode::Char('x') if c && (!self.typing() || self.sql_has_no_selection()) => return self.export_key(fx),
            KeyCode::Char('o' | 'i') if c && !self.cell_or_filter_open() => return self.import_key(fx),
            KeyCode::Char('b') if c && !self.typing() => return self.backup_key(fx),
            KeyCode::Char('l') if c && !self.typing() => return self.restore_key(fx),
            KeyCode::Char('y') if c && !self.typing() => return fx.sync = true,
            // Letters are text in a field: these three only act where no text field has the focus.
            KeyCode::Char('H') if !c && !self.typing() => return fx.history = true,
            KeyCode::Char('y') if !c && !self.typing() => return self.copy_key(false, fx),
            KeyCode::Char('Y') if !c && !self.typing() => return self.copy_key(true, fx),
            KeyCode::Char('s') if c => return self.commit_key(&conn, fx),
            KeyCode::Char('z') if c => {
                if let Some(Tab::Data(d)) = self.tabs.get_mut(self.active) {
                    d.finish_edit(false);
                    d.discard(fx);
                }
                return;
            }
            KeyCode::Enter if c => return self.run_key(&conn, false, fx),
            _ => {}
        }
        if !self.typing() {
            match k.code {
                KeyCode::Char('?') => return fx.help = true,
                KeyCode::Char('s') => return self.open_safe(fx),
                KeyCode::Char('d') => return fx.disconnect = true,
                KeyCode::Char('n') => return self.new_sql(),
                KeyCode::Char('x') if self.focus == Focus::Content => return self.close_tab(self.active, fx),
                KeyCode::Char('m') if self.focus == Focus::Content && matches!(self.tab(), Some(Tab::Data(_))) => return self.menu_key(fx),
                KeyCode::Char('c') if self.focus == Focus::Tables => return self.new_table_key(fx),
                _ => {}
            }
        }
        match self.focus {
            Focus::Tables => self.tables_key(k, g, fx),
            Focus::Content => {
                let content = g.content;
                if matches!(self.tab(), Some(Tab::Data(d)) if d.view == TabView::Structure) {
                    return self.structure_key(k, content, fx);
                }
                match self.tabs.get_mut(self.active) {
                    Some(Tab::Data(d)) => data_key(d, k, content, &conn, fx),
                    Some(Tab::Sql(s)) => {
                        if sql_key(s, k, content, fx) {
                            self.focus = Focus::Tables;
                        }
                    }
                    None => {
                        self.focus = Focus::Tables;
                    }
                }
            }
        }
    }

    /// `y` (the cell, or the table name in the tables pane) and `Y` (the whole row).
    fn copy_key(&mut self, row: bool, fx: &mut Fx) {
        match (self.focus, self.tabs.get(self.active)) {
            (Focus::Tables, _) if row => fx.note("Y copies a grid row: move to a data grid first"),
            (Focus::Tables, _) => match self.tables.get(self.tsel) {
                Some(t) => clip::request(table_name(t, &self.conn.conn.driver), fx),
                None => fx.note("No table to copy"),
            },
            (Focus::Content, Some(Tab::Data(d))) if d.view == TabView::Data => {
                if row {
                    d.copy_row(fx)
                } else {
                    d.copy_cell(fx)
                }
            }
            (Focus::Content, Some(Tab::Sql(s))) if s.focus == SqlFocus::Results => {
                if row {
                    s.copy_row(fx)
                } else {
                    s.copy_cell(fx)
                }
            }
            _ => {}
        }
    }

    /// True in a SQL editor with nothing selected, where Ctrl+X has nothing to cut.
    fn sql_has_no_selection(&self) -> bool {
        matches!(self.tab(), Some(Tab::Sql(s)) if s.focus == SqlFocus::Editor && s.ta.selection_range().is_none())
    }

    fn cell_or_filter_open(&self) -> bool {
        matches!(self.tab(), Some(Tab::Data(d)) if d.editor.is_some() || d.filter_edit.is_some())
    }

    fn commit_key(&mut self, conn: &str, fx: &mut Fx) {
        if let Some(Tab::Data(d)) = self.tabs.get_mut(self.active) {
            d.finish_edit(true);
            d.commit(conn, fx);
        }
    }

    fn run_key(&mut self, conn: &str, all: bool, fx: &mut Fx) {
        match self.tabs.get_mut(self.active) {
            Some(Tab::Sql(s)) => s.run(conn, all, false, None, fx),
            _ => fx.note("Open a SQL tab (n) to run a query"),
        }
    }

    fn tables_key(&mut self, k: KeyEvent, g: WsGeo, fx: &mut Fx) {
        let rows = g.left.height.saturating_sub(1) as usize;
        let n = self.tables.len();
        let step = |sel: usize, d: isize| (sel as isize + d).clamp(0, n.saturating_sub(1) as isize) as usize;
        match k.code {
            KeyCode::Up => self.tsel = step(self.tsel, -1),
            KeyCode::Down => self.tsel = step(self.tsel, 1),
            KeyCode::PageUp => self.tsel = step(self.tsel, -(rows as isize)),
            KeyCode::PageDown => self.tsel = step(self.tsel, rows as isize),
            KeyCode::Home => self.tsel = 0,
            KeyCode::End => self.tsel = n.saturating_sub(1),
            KeyCode::Left => self.switch_tab(-1),
            KeyCode::Right => self.switch_tab(1),
            KeyCode::Enter => self.open_table(self.tsel, fx),
            KeyCode::Char('+') => self.new_table_key(fx),
            _ => {}
        }
        if rows > 0 {
            if self.tsel < self.tscroll {
                self.tscroll = self.tsel;
            } else if self.tsel >= self.tscroll + rows {
                self.tscroll = self.tsel + 1 - rows;
            }
        }
    }

    // ------------------------------------------------------------ mouse

    pub fn on_mouse(&mut self, m: MouseEvent, size: Rect, double: bool, fx: &mut Fx) {
        let g = geo(size, self.left_user);
        let conn = self.conn.conn.id.clone();
        let (x, y) = (m.column, m.row);
        match m.kind {
            MouseEventKind::Up(MouseButton::Left) => self.drag = false,
            MouseEventKind::Drag(MouseButton::Left) if self.drag => {
                self.left_user = Some(x.clamp(8, size.width.saturating_sub(24).max(8)));
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if contains(g.top, x, y) {
                    let placed = self.top_bar(g.top);
                    match hit(&placed, x, y) {
                        Some(TopBtn::Safe) => self.open_safe(fx),
                        Some(TopBtn::Backup) => self.backup_key(fx),
                        Some(TopBtn::Restore) => self.restore_key(fx),
                        Some(TopBtn::Sync) => fx.sync = true,
                        Some(TopBtn::History) => fx.history = true,
                        Some(TopBtn::Disconnect) => fx.disconnect = true,
                        Some(TopBtn::Help) => fx.help = true,
                        None => {}
                    }
                } else if contains(g.divider, x, y) {
                    self.drag = true;
                } else if contains(g.left, x, y) {
                    self.focus = Focus::Tables;
                    if y == g.left.y && import_button(g.left).is_some_and(|b| contains(b.rect, x, y)) {
                        self.import_key(fx);
                    } else if y == g.left.y && new_table_button(g.left).is_some_and(|b| contains(b.rect, x, y)) {
                        self.new_table_key(fx);
                    }
                    if y > g.left.y {
                        let i = self.tscroll + (y - g.left.y - 1) as usize;
                        if i < self.tables.len() {
                            self.open_table(i, fx);
                        }
                    }
                } else if contains(g.tabbar, x, y) {
                    let (hits, plus) = self.tab_hits(g.tabbar);
                    if contains(plus, x, y) {
                        self.new_sql();
                    } else if let Some(h) = hits.iter().find(|h| contains(h.close, x, y)) {
                        self.close_tab(h.index, fx);
                    } else if let Some(h) = hits.iter().find(|h| contains(h.title, x, y)) {
                        self.active = h.index;
                        self.focus = Focus::Content;
                    }
                } else if contains(g.content, x, y) {
                    self.focus = Focus::Content;
                    match self.tabs.get_mut(self.active) {
                        Some(Tab::Data(d)) if d.view == TabView::Structure => {
                            if let Some(a) = structure_click(d, x, y, g.content, double, &conn, fx) {
                                self.structure_act(a, fx);
                            }
                        }
                        Some(Tab::Data(d)) => match data_click(d, x, y, g.content, double, &conn, fx) {
                            Some(DBtn::Export) => self.export_key(fx),
                            Some(DBtn::Import) => self.import_key(fx),
                            _ => {}
                        },
                        Some(Tab::Sql(s)) => {
                            if sql_click(s, x, y, g.content, &conn, fx) == Some(SBtn::Export) {
                                self.export_key(fx);
                            }
                        }
                        None => {}
                    }
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown | MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => {
                let d: isize = match m.kind {
                    MouseEventKind::ScrollUp | MouseEventKind::ScrollLeft => -3,
                    _ => 3,
                };
                let horizontal = matches!(m.kind, MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight) || m.modifiers.contains(KeyModifiers::SHIFT);
                if contains(g.left, x, y) {
                    let max = self.tables.len().saturating_sub(g.left.height.saturating_sub(1) as usize);
                    self.tscroll = (self.tscroll as isize + d).clamp(0, max as isize) as usize;
                } else if contains(g.content, x, y) {
                    match self.tabs.get_mut(self.active) {
                        Some(Tab::Data(t)) => {
                            if horizontal {
                                t.col_off = (t.col_off as isize + d.signum()).clamp(0, t.columns.len().saturating_sub(1) as isize) as usize;
                            } else {
                                t.row_off = (t.row_off as isize + d).clamp(0, t.vrows().saturating_sub(1) as isize) as usize;
                            }
                        }
                        Some(Tab::Sql(s)) => {
                            let sg = sql_geo(g.content);
                            if contains(sg.editor, x, y) {
                                s.ta.scroll((d as i16, 0));
                            } else if horizontal {
                                s.scroll_cols(d.signum());
                            } else {
                                s.scroll_rows(d, sg.res_grid.height.saturating_sub(1) as usize);
                            }
                        }
                        None => {}
                    }
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- per-tab keys and clicks

fn data_key(d: &mut DataTab, k: KeyEvent, content: Rect, conn: &str, fx: &mut Fx) {
    let g = data_geo(content);
    if d.editor.is_some() {
        match k.code {
            // The box is the multi-line editor: the line break goes in at the cursor, there.
            KeyCode::Enter if k.modifiers.contains(KeyModifiers::ALT) => d.editor_to_value(Some("\n"), fx),
            KeyCode::Enter => d.finish_edit(true),
            KeyCode::Esc => d.finish_edit(false),
            KeyCode::Char('n') if ctrl(&k) => {
                if let Some(e) = d.editor.as_mut() {
                    e.null = !e.null;
                }
            }
            KeyCode::Char('o') if ctrl(&k) => d.editor_to_value(None, fx),
            _ => {
                if let Some(e) = d.editor.as_mut() {
                    if e.le.key(k) {
                        e.null = false;
                    }
                }
            }
        }
        return;
    }
    if d.filter_edit.is_some() {
        match k.code {
            KeyCode::Enter => {
                let text = d.filter_edit.as_ref().map(LineEdit::text).unwrap_or_default();
                if d.blocked(fx) {
                } else if d.apply_filter(&text, conn, fx) {
                    d.filter_edit = None;
                }
            }
            KeyCode::Esc => d.filter_edit = None,
            _ => {
                if let Some(e) = d.filter_edit.as_mut() {
                    e.key(k);
                }
            }
        }
        return;
    }
    match k.code {
        KeyCode::Up => d.move_cur(-1, 0, g.grid),
        KeyCode::Down => d.move_cur(1, 0, g.grid),
        KeyCode::Left => d.move_cur(0, -1, g.grid),
        KeyCode::Right => d.move_cur(0, 1, g.grid),
        KeyCode::PageUp => d.move_cur(-(g.grid.height.saturating_sub(2) as isize), 0, g.grid),
        KeyCode::PageDown => d.move_cur(g.grid.height.saturating_sub(2) as isize, 0, g.grid),
        KeyCode::Home => {
            d.cur.1 = 0;
            d.ensure_visible(g.grid);
        }
        KeyCode::End => {
            d.cur.1 = d.columns.len().saturating_sub(1);
            d.ensure_visible(g.grid);
        }
        KeyCode::Enter | KeyCode::Char('e') => d.start_edit(fx),
        KeyCode::Char('v') => d.open_value(fx),
        KeyCode::Char('t') => d.toggle_view(conn, fx),
        KeyCode::Char('+') | KeyCode::Insert => {
            d.add_row(fx);
            d.ensure_visible(g.grid);
        }
        KeyCode::Char('-') | KeyCode::Delete => d.delete_row(fx),
        KeyCode::Char('u') => d.undo(fx),
        KeyCode::Char('[') => {
            if d.page > 0 {
                d.goto_page(conn, d.page - 1, fx)
            }
        }
        KeyCode::Char(']') => d.goto_page(conn, d.page + 1, fx),
        KeyCode::Char('o') => d.toggle_sort(d.cur.1, conn, fx),
        KeyCode::Char('f') => d.open_filter(fx),
        KeyCode::Char('r') => d.reload(conn, fx),
        _ => {}
    }
}

/// Handles a click in the data tab; the Export and Import buttons are the workspace's, so they are returned.
fn data_click(d: &mut DataTab, x: u16, y: u16, content: Rect, double: bool, conn: &str, fx: &mut Fx) -> Option<DBtn> {
    let g = data_geo(content);
    let (one, two) = data_buttons(&g, d.pending());
    if contains(g.tb1, x, y) || contains(g.tb2, x, y) {
        d.finish_edit(true);
        let b = hit(&one, x, y).or_else(|| hit(&two, x, y));
        match b {
            Some(DBtn::Prev) => {
                if d.page > 0 {
                    d.goto_page(conn, d.page - 1, fx)
                }
            }
            Some(DBtn::Next) => d.goto_page(conn, d.page + 1, fx),
            Some(DBtn::Reload) => d.reload(conn, fx),
            Some(DBtn::Filter) => d.open_filter(fx),
            Some(DBtn::Structure) => d.toggle_view(conn, fx),
            Some(DBtn::Add) => {
                d.add_row(fx);
                d.ensure_visible(g.grid);
            }
            Some(DBtn::Del) => d.delete_row(fx),
            Some(DBtn::Commit) => d.commit(conn, fx),
            Some(DBtn::Discard) => d.discard(fx),
            Some(b @ (DBtn::Export | DBtn::Import)) => return Some(b),
            None => {}
        }
        return None;
    }
    if y == g.grid.y && contains(g.grid, x, y) {
        // Header: sort by the column under the click.
        let gutter = d.gutter();
        let hit_col = visible_cols(&d.widths, d.col_off, g.grid.width.saturating_sub(gutter))
            .into_iter()
            .find(|(_, cx, w)| x >= g.grid.x + gutter + cx && x < g.grid.x + gutter + cx + w)
            .map(|c| c.0);
        if let Some(c) = hit_col {
            d.finish_edit(true);
            d.cur.1 = c;
            d.toggle_sort(c, conn, fx);
        }
        return None;
    }
    if let Some(r) = d.editor.as_ref().and_then(|ed| editor_rect(d, g.grid, ed)).and_then(|r| editor_split(r).1) {
        if contains(r, x, y) {
            d.editor_to_value(None, fx);
            return None;
        }
    }
    if let Some((r, c)) = d.cell_at(g.grid, x, y) {
        let same = d.cur == (r, c);
        if d.editor.is_some() && !(same && d.editor.as_ref().is_some_and(|e| e.row == r && e.col == c)) {
            d.finish_edit(true);
        }
        d.cur = (r, c);
        if double && same {
            d.start_edit(fx);
        }
    }
    None
}

/// Handles a click in the structure view; the buttons that open a form are the workspace's, so they are returned.
fn structure_click(d: &mut DataTab, x: u16, y: u16, content: Rect, double: bool, conn: &str, fx: &mut Fx) -> Option<StAct> {
    let g = data_geo(content);
    let (one, two) = structure_buttons(&g);
    if contains(g.tb1, x, y) {
        match hit(&one, x, y) {
            Some(StBtn::Data) => d.toggle_view(conn, fx),
            Some(StBtn::Reload) => d.request_structure(conn, fx),
            _ => {}
        }
    } else if contains(g.tb2, x, y) {
        return match hit(&two, x, y) {
            Some(StBtn::Add) => Some(StAct::Add),
            Some(StBtn::Rename) => Some(StAct::Rename),
            Some(StBtn::Change) => Some(StAct::Alter),
            Some(StBtn::Drop) => Some(StAct::Drop),
            Some(StBtn::Table) => Some(StAct::Menu),
            _ => None,
        };
    } else if contains(g.grid, x, y) && y > g.grid.y {
        let row = d.st.off + (y - g.grid.y - 1) as usize;
        if row < d.st.cols.len() {
            let same = d.st.sel == row;
            d.st.sel = row;
            if double && same {
                return Some(StAct::Alter);
            }
        }
    }
    None
}

/// Returns true when the key asks to leave the tab for the tables pane.
fn sql_key(s: &mut SqlTab, k: KeyEvent, content: Rect, fx: &mut Fx) -> bool {
    match s.focus {
        SqlFocus::Editor => {
            if k.code == KeyCode::Esc {
                return true;
            }
            let input = Input::from(k);
            if input.key != Key::Null {
                s.ta.input(input);
            }
        }
        SqlFocus::Results => match k.code {
            KeyCode::Up => s.move_cur(-1, 0, content),
            KeyCode::Down => s.move_cur(1, 0, content),
            KeyCode::PageUp => s.move_cur(-10, 0, content),
            KeyCode::PageDown => s.move_cur(10, 0, content),
            KeyCode::Left => s.move_cur(0, -1, content),
            KeyCode::Right => s.move_cur(0, 1, content),
            KeyCode::Char('v') => s.open_value(fx),
            KeyCode::Char('[') => s.switch_result(-1),
            KeyCode::Char(']') => s.switch_result(1),
            KeyCode::Esc => s.focus = SqlFocus::Editor,
            _ => {}
        },
    }
    false
}

/// Handles a click in the SQL tab; the Export button is the workspace's, so it is returned.
fn sql_click(s: &mut SqlTab, x: u16, y: u16, content: Rect, conn: &str, fx: &mut Fx) -> Option<SBtn> {
    let g = sql_geo(content);
    let (run, nav) = sql_buttons(&g, s.results.len());
    if contains(g.toolbar, x, y) {
        match hit(&run, x, y) {
            Some(SBtn::Run) => s.run(conn, false, false, None, fx),
            Some(SBtn::RunAll) => s.run(conn, true, false, None, fx),
            Some(SBtn::Export) => return Some(SBtn::Export),
            _ => {}
        }
    } else if contains(g.res_head, x, y) {
        match hit(&nav, x, y) {
            Some(SBtn::PrevResult) => s.switch_result(-1),
            Some(SBtn::NextResult) => s.switch_result(1),
            _ => {}
        }
    } else if contains(g.editor, x, y) {
        s.focus = SqlFocus::Editor;
        let (so_r, so_c) = s.ta.scroll_offset();
        let row = (so_r as usize + (y - g.editor.y) as usize).min(s.ta.lines().len().saturating_sub(1));
        let col = so_c as usize + (x - g.editor.x) as usize;
        s.ta.move_cursor(CursorMove::Jump(row as u16, col as u16));
    } else if contains(g.res_grid, x, y) || contains(g.res_head, x, y) {
        s.focus = SqlFocus::Results;
        if let Some(cell) = s.cell_at(g.res_grid, x, y) {
            s.cur = cell;
        }
    }
    None
}
