//! The state machine behind the terminal UI. `App::handle` turns a terminal event into the
//! `Action`s the runner should perform; `App::on_msg` folds a finished action back in.
//! Neither touches the terminal or the database, so both are tested with plain values.

use super::clip::{self, Copied};
use super::filedlg::{ExportSource, FileDlg, Format, BackupOpts, Out, ReadFor};
use super::files::ImportReq;
use super::groups::GroupMenu;
use super::history::HistoryView;
use super::model::*;
use super::widgets::*;
use super::workspace::Workspace;
use super::wsfiles::{FileEnv, Loaded};
use crate::core::CoreError;
use crate::store::{Connection, HistoryEntry};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui_textarea::{Input, Key, TextArea, WrapMode};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const TAGS: [&str; 5] = ["local", "testing", "development", "staging", "production"];
const DRIVERS: [&str; 3] = ["sqlite", "postgres", "mysql"];
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// What a group action does to the group `name`.
#[derive(Debug, Clone, PartialEq)]
pub enum GroupOp {
    New,
    Rename(String),
    Delete,
}

/// Something the runner must do with `Core`.
#[derive(Debug)]
pub enum Action {
    Quit,
    LoadConnections,
    Connect(String),
    Disconnect(String),
    SaveConnection { id: Option<String>, conn: Connection, clear_password: bool },
    TestConnection(Connection),
    DeleteConnection(String),
    SetSafeMode { gen: u64, id: String, level: u8 },
    /// Re-read one saved connection (its Safe Mode, name and tag may have changed elsewhere).
    RefreshConn { gen: u64, epoch: u64, id: String },
    LoadPage { gen: u64, conn: String, tab: u64, seq: u64, entry: TableEntry, page: u64, sort: Option<(String, bool)>, filters: Vec<FilterSpec> },
    Commit { gen: u64, conn: String, tab: u64, seq: u64, schema: String, table: String, changes: Vec<ChangeSpec>, confirmed: bool },
    RunSql { gen: u64, conn: String, tab: u64, seq: u64, sql: String, confirmed: bool },
    /// Write a table (with its filter and sort) or a result to a CSV or JSON file.
    Export { gen: u64, conn: String, source: ExportSource, fmt: Format, path: PathBuf },
    Backup { gen: u64, conn: String, opts: BackupOpts, path: PathBuf },
    /// The tables as they are now (a backup lists them; the list on screen may be old).
    Tables { gen: u64, conn: String },
    /// Read and parse a file for an import or a restore. An import also reads the tables.
    ReadFile { gen: u64, conn: String, path: PathBuf, purpose: ReadFor, driver: String },
    Import { gen: u64, conn: String, req: Arc<ImportReq>, confirmed: bool },
    Restore { gen: u64, conn: String, sql: Arc<String>, confirmed: bool },
    /// The columns of a table, for the import preview; the answer carries `seq`.
    Structure { gen: u64, conn: String, entry: TableEntry, seq: u64 },
    /// The tables of the source of a sync. A sync has no workspace generation: it also starts
    /// from the connections screen, so its answers carry a `token` instead.
    SyncTables { token: u64, conn: String },
    Sync { token: u64, req: Arc<SyncReq>, step: SyncStep },
    /// The columns of a table, for its structure view.
    Columns { gen: u64, conn: String, tab: u64, seq: u64, entry: TableEntry },
    /// A structure change, or only its SQL (`preview`). `form` names the dialog waiting for it.
    Ddl { gen: u64, conn: String, req: Arc<DdlReq>, preview: bool, confirmed: bool, form: Option<u64> },
    /// The saved statements; the answer carries `seq` so a closed overlay ignores it.
    LoadHistory { seq: u64 },
    ClearHistory,
    /// Put the text on the clipboard.
    Copy { text: String },
    Group { name: String, op: GroupOp },
    /// Save `conn` (a copy of another, with no id and no password) as a new connection.
    Duplicate { conn: Connection },
}

impl Action {
    /// The workspace generation the action was started for, when it belongs to one.
    pub fn gen(&self) -> Option<u64> {
        match self {
            Action::SetSafeMode { gen, .. } | Action::RefreshConn { gen, .. } | Action::LoadPage { gen, .. } | Action::Commit { gen, .. }
            | Action::RunSql { gen, .. }
            | Action::Export { gen, .. }
            | Action::Backup { gen, .. }
            | Action::Tables { gen, .. }
            | Action::ReadFile { gen, .. }
            | Action::Import { gen, .. }
            | Action::Restore { gen, .. }
            | Action::Structure { gen, .. }
            | Action::Columns { gen, .. }
            | Action::Ddl { gen, .. } => Some(*gen),
            _ => None,
        }
    }
}

/// What a finished `Action` brings back.
#[derive(Debug)]
pub enum Msg {
    Connections(Result<ConnList, CoreError>),
    Opened(Result<Opened, CoreError>),
    Saved(Result<(), CoreError>),
    Tested(Result<Tested, CoreError>),
    Deleted(Result<(), CoreError>),
    Closed,
    /// A task panicked. `gen` is that of the workspace its action belonged to, if any.
    Failed { gen: Option<u64>, message: String },
    Safe { gen: u64, res: Result<SafeSet, CoreError> },
    ConnInfo { gen: u64, epoch: u64, res: Result<Option<ConnItem>, CoreError> },
    Page { gen: u64, tab: u64, seq: u64, res: Result<Page, CoreError> },
    Committed { gen: u64, tab: u64, seq: u64, res: Result<Committed, CoreError> },
    Query { gen: u64, tab: u64, seq: u64, res: Result<QueryOutcome, CoreError> },
    Exported { gen: u64, res: Result<Written, CoreError> },
    BackedUp { gen: u64, res: Result<Written, CoreError> },
    Tables { gen: u64, res: Result<Vec<TableEntry>, CoreError> },
    FileRead { gen: u64, file: String, res: Result<Loaded, String> },
    /// The request comes back with its answer, so a Safe Mode confirmation can send it again.
    Imported { gen: u64, req: Arc<ImportReq>, res: Result<Ran, CoreError> },
    Restored { gen: u64, sql: Arc<String>, res: Result<Ran, CoreError> },
    Structure { gen: u64, seq: u64, table: String, res: Result<Vec<String>, CoreError> },
    SyncTables { token: u64, res: Result<Vec<TableEntry>, CoreError> },
    /// The request comes back so that a Safe Mode question can send it again.
    Synced { token: u64, req: Arc<SyncReq>, step: SyncStep, res: Result<SyncOut, CoreError> },
    Columns { gen: u64, tab: u64, seq: u64, res: Result<Vec<StructCol>, CoreError> },
    Ddl { gen: u64, form: Option<u64>, req: Arc<DdlReq>, preview: bool, res: Result<DdlDone, CoreError> },
    /// `offset` is local time minus UTC in seconds, read once with the list.
    History { seq: u64, offset: i64, res: Result<Vec<HistoryEntry>, CoreError> },
    HistoryCleared(Result<(), CoreError>),
    Copied { res: Result<Copied, CoreError> },
    Grouped { name: String, op: GroupOp, res: Result<(), CoreError> },
    Duplicated(Result<ConnItem, CoreError>),
}

/// What a confirmation dialog does on "yes".
#[derive(Debug, Clone, PartialEq)]
pub enum Then {
    /// The changes are those the review dialog listed.
    Commit { tab: u64, changes: Vec<ChangeSpec> },
    RunSql(u64, String),
    /// Safe Mode level 1 asked about an import or a restore: send the same one again, confirmed.
    Import(Arc<ImportReq>),
    Restore(Arc<String>),
    Discard(u64),
    CloseTab(u64),
    DeleteConn(String),
    Disconnect,
    Quit,
    /// A file job is running: quitting or disconnecting may cut it off part-way. Only `y` or a click says yes.
    QuitJob,
    DisconnectJob,
    /// Run a structure change. `confirmed` when the statements shown were Safe Mode's question.
    Ddl { req: Arc<DdlReq>, confirmed: bool },
    /// A drop or an emptying was asked about: now show its SQL.
    DdlAsk(Arc<DdlReq>),
    /// Safe Mode level 1 asked about a sync: send it again, confirmed.
    Sync(Arc<SyncReq>),
    /// Only `y` (or a click) clears the history: Enter is a key the user may be pressing for the list.
    ClearHistory,
    DeleteGroup(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Dialog {
    Message { title: String, lines: Vec<String> },
    Confirm { title: String, lines: Vec<String>, yes: String, then: Then },
    /// Safe Mode's list of statements before they run. It arrives asynchronously, so Enter
    /// (which the user may have been pressing for something else) does not confirm it.
    /// `head` replaces the usual first line when what runs is more than the list shows.
    Review { conn: String, statements: Vec<String>, yes: String, then: Then, scroll: usize, head: Option<String> },
    Safe { sel: u8 },
    /// A whole cell value, wrapped and scrollable; editable unless it came from a SQL result.
    Value(Box<ValueDlg>),
    /// Export, backup, import or restore: a small form that ends in a file job.
    File(Box<FileDlg>),
}

/// The cell a value dialog writes back to.
#[derive(Clone, Debug, PartialEq)]
pub struct ValueTarget {
    pub tab: u64,
    pub row: usize,
    pub col: usize,
}

#[derive(Clone, Debug)]
pub struct ValueDlg {
    pub title: String,
    /// None for a SQL result cell: the dialog only shows it.
    pub target: Option<ValueTarget>,
    pub ta: TextArea<'static>,
    /// The value of the cell when the dialog was opened, to tell whether anything changed.
    pub orig: Option<String>,
    /// The value is NULL until something is typed.
    pub null: bool,
    pub binary: bool,
    /// A question shown inside the box: the text stays until it is answered.
    pub asking: Option<ValueAsk>,
    /// The form this box was opened from; closing the box gives it back.
    pub back: Option<Box<FileDlg>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ValueAsk {
    /// Ctrl+C was pressed while a job runs; the number counts the pending changes quitting would lose.
    QuitJob(usize),
    /// Esc was pressed with changes.
    Discard,
    /// Ctrl+C was pressed; the number counts every change that quitting would lose.
    Quit(usize),
}

impl PartialEq for ValueDlg {
    fn eq(&self, o: &Self) -> bool {
        self.title == o.title && self.target == o.target && self.ta.lines() == o.ta.lines() && self.orig == o.orig && self.null == o.null && self.asking == o.asking
    }
}

impl ValueDlg {
    pub fn new(title: String, target: Option<ValueTarget>, text: &str, null: bool, orig: Option<String>, binary: bool) -> Self {
        let read_only = target.is_none();
        let lines = if null { vec![String::new()] } else { text.split('\n').map(str::to_string).collect() };
        let mut ta = TextArea::new(lines);
        ta.set_wrap_mode(WrapMode::WordOrGlyph);
        ta.set_hard_tab_indent(true);
        ta.set_cursor_line_style(Style::default());
        if null {
            ta.set_placeholder_text(if read_only { "NULL" } else { "NULL (type to replace)" });
        }
        if read_only {
            ta.set_cursor_style(Style::default());
        }
        ValueDlg { title, target, ta, orig, null, binary, asking: None, back: None }
    }

    pub fn read_only(&self) -> bool {
        self.target.is_none()
    }

    pub fn text(&self) -> String {
        self.ta.lines().join("\n")
    }

    /// What Apply stores: NULL, or the text as it stands.
    pub fn value(&self) -> Option<String> {
        if self.null {
            None
        } else {
            Some(self.text())
        }
    }

    pub fn changed(&self) -> bool {
        !self.read_only() && self.value() != self.orig
    }

    /// (characters, lines) of the text, a line break counting as one character.
    pub fn counts(&self) -> (usize, usize) {
        let lines = self.ta.lines();
        (lines.iter().map(|l| l.chars().count()).sum::<usize>() + lines.len().saturating_sub(1), lines.len())
    }

    /// Feed a key to the text. A read-only box takes only the keys that move.
    pub fn key(&mut self, k: KeyEvent) -> bool {
        let input = Input::from(k);
        if matches!(input.key, Key::Null | Key::Esc) {
            return false;
        }
        if self.read_only() && matches!(input.key, Key::Up | Key::Down) {
            // No cursor to move: the arrows scroll the view by one screen line.
            self.ta.scroll((if input.key == Key::Up { -1 } else { 1 }, 0));
            return false;
        }
        if self.read_only() && !matches!(input.key, Key::Up | Key::Down | Key::Left | Key::Right | Key::PageUp | Key::PageDown | Key::Home | Key::End) {
            return false;
        }
        let modified = self.ta.input(input);
        if modified {
            self.null = false;
        }
        modified
    }

    /// Pasted text goes in as it is, line breaks included.
    pub fn paste(&mut self, text: &str) {
        if self.read_only() || self.asking.is_some() {
            return;
        }
        self.ta.insert_str(text.replace("\r\n", "\n").replace('\r', "\n"));
        self.null = false;
    }

    pub fn scroll(&mut self, rows: i16) {
        self.ta.scroll((rows, 0));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DlgBtn {
    Yes,
    No,
    Ok,
    Null,
    /// Read the SQL without running it.
    Preview,
    /// Copy the text of the value box.
    Copy,
}

/// Side effects a screen asks for while handling one input.
#[derive(Default)]
pub struct Fx {
    /// The dialog answers what the user is waiting for (e.g. their Connect), so it may open
    /// even on the connections screen.
    pub awaited: bool,
    pub actions: Vec<Action>,
    pub status: Option<(String, bool)>,
    pub dialog: Option<Dialog>,
    pub help: bool,
    pub disconnect: bool,
    /// Ctrl+Y or [Sync] on the workspace: sync from its connection.
    pub sync: bool,
    /// `H` or [History] on the workspace: open the history overlay.
    pub history: bool,
}

impl Fx {
    pub fn note(&mut self, s: impl Into<String>) {
        self.status = Some((s.into(), false));
    }
    pub fn warn(&mut self, s: impl Into<String>) {
        self.status = Some((s.into(), true));
    }
}

// ---------------------------------------------------------------- connections screen

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CBtn {
    Connect,
    New,
    Edit,
    Delete,
    Sync,
    Groups,
    History,
    Quit,
}

pub struct ConnGeo {
    pub search: Rect,
    pub list: Rect,
    pub bar: Rect,
}

pub fn conn_geo(size: Rect) -> ConnGeo {
    let h = size.height;
    ConnGeo {
        search: Rect::new(0, 1.min(h), size.width, 1.min(h.saturating_sub(1))),
        list: Rect::new(0, 2.min(h), size.width, h.saturating_sub(3)),
        bar: Rect::new(0, h.saturating_sub(1), size.width, 1.min(h)),
    }
}

pub fn conn_buttons(bar: Rect) -> Vec<Placed<CBtn>> {
    // Groups and History come last: a bar that is too narrow for them (60 columns) keeps the six
    // that were always there whole, and `g` and `H` work all the same.
    buttons(
        bar.x + 1,
        bar.y,
        bar.x + bar.width,
        &[
            ("Connect", CBtn::Connect),
            ("New n", CBtn::New),
            ("Edit e", CBtn::Edit),
            ("Delete d", CBtn::Delete),
            ("Sync y", CBtn::Sync),
            ("Quit q", CBtn::Quit),
            ("Groups g", CBtn::Groups),
            ("History H", CBtn::History),
        ],
    )
}

#[derive(Clone, Debug, PartialEq)]
pub enum ListRow {
    Header(String),
    /// Position in `ConnScreen::order`.
    Conn(usize),
}

pub struct ConnScreen {
    pub items: Vec<ConnItem>,
    pub groups: Vec<String>,
    pub sel: usize,
    pub scroll: usize,
    pub search: LineEdit,
    pub searching: bool,
    pub loaded: bool,
    /// Groups folded shut, for this session only.
    pub collapsed: BTreeSet<String>,
    /// The cursor is on the header of this group, not on a connection.
    pub hdr: Option<String>,
}

impl ConnScreen {
    fn new() -> Self {
        let mut search = LineEdit::new("");
        search.ta.set_placeholder_text("press / to search by name, host, tag or group");
        ConnScreen { items: Vec::new(), groups: Vec::new(), sel: 0, scroll: 0, search, searching: false, loaded: false, collapsed: BTreeSet::new(), hdr: None }
    }

    fn matches(c: &ConnItem, q: &str) -> bool {
        let c = &c.conn;
        [&c.name, &c.host, &c.file, &c.database, &c.tag, &c.group, &c.driver].iter().any(|f| f.to_lowercase().contains(q))
    }

    /// Indexes into `items` of the connections shown, in the order they are listed: ungrouped
    /// first, then by group, a folded group's connections left out.
    pub fn order(&self) -> Vec<usize> {
        self.layout().1
    }

    pub fn group_names(&self) -> Vec<String> {
        let mut names = self.groups.clone();
        for c in &self.items {
            if !c.conn.group.is_empty() && !names.contains(&c.conn.group) {
                names.push(c.conn.group.clone());
            }
        }
        names
    }

    /// The listed rows (group headers and connections, as positions in `order()`) with that order.
    /// A group with no connection still has its header, so a new group shows; a search lists only
    /// the groups with a match and ignores folding.
    fn layout(&self) -> (Vec<ListRow>, Vec<usize>) {
        let q = self.search.text().trim().to_lowercase();
        let ok = |i: usize| q.is_empty() || Self::matches(&self.items[i], &q);
        let (mut rows, mut order) = (Vec::new(), Vec::new());
        for i in (0..self.items.len()).filter(|i| ok(*i) && self.items[*i].conn.group.is_empty()) {
            rows.push(ListRow::Conn(order.len()));
            order.push(i);
        }
        for g in self.group_names() {
            let members: Vec<usize> = (0..self.items.len()).filter(|i| ok(*i) && self.items[*i].conn.group == g).collect();
            if members.is_empty() && !q.is_empty() {
                continue;
            }
            let folded = q.is_empty() && self.collapsed.contains(&g);
            rows.push(ListRow::Header(g));
            if !folded {
                for i in members {
                    rows.push(ListRow::Conn(order.len()));
                    order.push(i);
                }
            }
        }
        (rows, order)
    }

    /// The listed rows: group headers and connections (positions in `order()`).
    pub fn rows(&self) -> Vec<ListRow> {
        self.layout().0
    }

    /// The selected connection; None while the cursor is on a group header.
    pub fn selected(&self) -> Option<&ConnItem> {
        if self.hdr.is_some() {
            return None;
        }
        self.order().get(self.sel).map(|i| &self.items[*i])
    }

    /// Row index (in `rows()`) of the cursor: the header it is on, or the selected connection.
    fn sel_row(&self) -> usize {
        let rows = self.rows();
        let at = match &self.hdr {
            Some(g) => rows.iter().position(|r| matches!(r, ListRow::Header(h) if h == g)),
            None => rows.iter().position(|r| *r == ListRow::Conn(self.sel)),
        };
        at.unwrap_or(0)
    }

    /// Put the cursor on row `row` of `rows()`: a header, or a connection.
    pub fn go_row(&mut self, row: usize) {
        match self.rows().get(row).cloned() {
            Some(ListRow::Conn(p)) => {
                self.hdr = None;
                self.sel = p;
            }
            Some(ListRow::Header(g)) => self.hdr = Some(g),
            None => {}
        }
    }

    /// Move the cursor `d` rows (headers count), stopping at the first and last.
    pub fn move_rows(&mut self, d: isize) {
        let n = self.rows().len();
        if n > 0 {
            self.go_row((self.sel_row() as isize + d).clamp(0, n as isize - 1) as usize);
        }
    }

    /// Run `change`, which may add or remove rows, and keep the same connection selected.
    fn keep_selected(&mut self, change: impl FnOnce(&mut Self)) {
        let id = self.selected().map(|c| c.conn.id.clone());
        change(self);
        if let Some(pos) = id.and_then(|id| self.order().iter().position(|i| self.items[*i].conn.id == id)) {
            self.sel = pos;
        }
    }

    /// Fold a group shut, or open it again. A cursor inside a group that folds moves to its header.
    pub fn toggle_group(&mut self, group: &str) {
        if self.collapsed.contains(group) {
            self.keep_selected(|s| {
                s.collapsed.remove(group);
            });
            return;
        }
        let inside = self.hdr.as_deref() == Some(group) || self.selected().is_some_and(|c| c.conn.group == group);
        self.keep_selected(|s| {
            s.collapsed.insert(group.to_string());
        });
        if inside {
            self.hdr = Some(group.to_string());
        }
    }

    fn ensure_visible(&mut self, height: usize) {
        let n = self.order().len();
        self.sel = self.sel.min(n.saturating_sub(1));
        if height == 0 {
            return;
        }
        let row = self.sel_row();
        if row < self.scroll {
            // Show the group header above the first connection of a group too.
            if row > 0 && matches!(self.rows().get(row - 1), Some(ListRow::Header(_))) {
                self.scroll = row - 1;
            } else {
                self.scroll = row;
            }
        } else if row >= self.scroll + height {
            self.scroll = row + 1 - height;
        }
    }
}

// ---------------------------------------------------------------- connection form

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    Driver,
    Name,
    Host,
    Port,
    User,
    Password,
    Database,
    File,
    Ssl,
    ClearPassword,
    Tag,
    Group,
    Safe,
}

impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Field::Driver => "Driver",
            Field::Name => "Name",
            Field::Host => "Host",
            Field::Port => "Port",
            Field::User => "User",
            Field::Password => "Password",
            Field::Database => "Database",
            Field::File => "File",
            Field::Ssl => "TLS",
            Field::ClearPassword => "Saved password",
            Field::Tag => "Tag",
            Field::Group => "Group",
            Field::Safe => "Safe Mode",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FBtn {
    Save,
    Test,
    Cancel,
}

pub struct ConnForm {
    pub id: Option<String>,
    pub driver: usize,
    pub tag: usize,
    pub safe: u8,
    pub ssl: bool,
    pub clear_pw: bool,
    pub has_pw: bool,
    pub name: LineEdit,
    pub host: LineEdit,
    pub port: LineEdit,
    pub user: LineEdit,
    pub password: LineEdit,
    pub database: LineEdit,
    pub file: LineEdit,
    pub group: LineEdit,
    pub focus: usize,
    pub message: Option<(String, bool)>,
    pub busy: bool,
}

impl ConnForm {
    fn blank() -> Self {
        ConnForm {
            id: None,
            driver: 0,
            tag: 0,
            safe: 0,
            ssl: false,
            clear_pw: false,
            has_pw: false,
            name: LineEdit::new(""),
            host: LineEdit::new(""),
            port: LineEdit::new(""),
            user: LineEdit::new(""),
            password: LineEdit::new("").masked(),
            database: LineEdit::new(""),
            file: LineEdit::new(""),
            group: LineEdit::new(""),
            // A new connection starts on the driver: it decides which fields follow.
            focus: 0,
            message: None,
            busy: false,
        }
    }

    pub(super) fn from_item(it: &ConnItem) -> Self {
        let c = &it.conn;
        let mut f = ConnForm::blank();
        f.id = Some(c.id.clone());
        f.driver = DRIVERS.iter().position(|d| *d == c.driver).unwrap_or(0);
        f.tag = TAGS.iter().position(|t| *t == c.tag).unwrap_or(0);
        f.safe = c.safe_mode.min(2);
        f.ssl = c.ssl;
        f.has_pw = it.has_password;
        f.name = LineEdit::new(&c.name);
        f.host = LineEdit::new(&c.host);
        f.port = LineEdit::new(&c.port.map(|p| p.to_string()).unwrap_or_default());
        f.user = LineEdit::new(&c.user);
        f.database = LineEdit::new(&c.database);
        f.file = LineEdit::new(&c.file);
        f.group = LineEdit::new(&c.group);
        // Editing keeps the driver; start on the name.
        f.focus = 1;
        f
    }

    pub fn fields(&self) -> Vec<Field> {
        let mut v = vec![Field::Driver, Field::Name];
        if self.driver == 0 {
            v.push(Field::File);
        } else {
            v.extend([Field::Host, Field::Port, Field::User, Field::Password, Field::Database, Field::Ssl]);
            if self.has_pw {
                v.push(Field::ClearPassword);
            }
        }
        v.extend([Field::Tag, Field::Group, Field::Safe]);
        v
    }

    pub fn current(&self) -> Field {
        let f = self.fields();
        f[self.focus.min(f.len() - 1)]
    }

    pub fn edit(&mut self, f: Field) -> Option<&mut LineEdit> {
        Some(match f {
            Field::Name => &mut self.name,
            Field::Host => &mut self.host,
            Field::Port => &mut self.port,
            Field::User => &mut self.user,
            Field::Password => &mut self.password,
            Field::Database => &mut self.database,
            Field::File => &mut self.file,
            Field::Group => &mut self.group,
            _ => return None,
        })
    }

    pub fn edit_ref(&self, f: Field) -> Option<&LineEdit> {
        Some(match f {
            Field::Name => &self.name,
            Field::Host => &self.host,
            Field::Port => &self.port,
            Field::User => &self.user,
            Field::Password => &self.password,
            Field::Database => &self.database,
            Field::File => &self.file,
            Field::Group => &self.group,
            _ => return None,
        })
    }

    fn sync(&mut self) {
        let cur = self.current();
        for f in [Field::Name, Field::Host, Field::Port, Field::User, Field::Password, Field::Database, Field::File, Field::Group] {
            if let Some(e) = self.edit(f) {
                e.set_focus(f == cur);
            }
        }
    }

    /// Step a selector field (driver, tag, safe, toggles) by `d`.
    fn cycle(&mut self, d: isize) {
        match self.current() {
            Field::Driver => {
                self.driver = (self.driver as isize + d).rem_euclid(3) as usize;
                self.focus = self.focus.min(self.fields().len() - 1);
            }
            Field::Tag => self.tag = (self.tag as isize + d).rem_euclid(TAGS.len() as isize) as usize,
            Field::Safe => self.safe = (self.safe as isize + d).rem_euclid(3) as u8,
            Field::Ssl => self.ssl = !self.ssl,
            Field::ClearPassword => self.clear_pw = !self.clear_pw,
            _ => {}
        }
    }

    fn move_focus(&mut self, d: isize) {
        let n = self.fields().len() as isize;
        self.focus = (self.focus as isize + d).rem_euclid(n) as usize;
    }

    pub fn to_connection(&self) -> Result<Connection, String> {
        let mut c = Connection {
            id: self.id.clone().unwrap_or_default(),
            name: self.name.text(),
            driver: DRIVERS[self.driver].to_string(),
            tag: TAGS[self.tag].to_string(),
            group: self.group.text().trim().to_string(),
            safe_mode: self.safe,
            ..Default::default()
        };
        if self.driver == 0 {
            c.file = self.file.text().trim().to_string();
            if c.file.is_empty() {
                return Err("Enter the path of the SQLite file".into());
            }
        } else {
            c.host = self.host.text().trim().to_string();
            // The form shows 127.0.0.1 as the default; a new connection saves what it shows. An
            // edited one keeps its stored value, so its saved password still matches its target.
            if c.host.is_empty() && self.id.is_none() {
                c.host = "127.0.0.1".into();
            }
            c.user = self.user.text();
            c.password = self.password.text();
            c.database = self.database.text();
            c.ssl = self.ssl;
            let port = self.port.text();
            c.port = match port.trim() {
                "" => None,
                p => Some(p.parse::<u16>().ok().filter(|p| *p > 0).ok_or("The port must be a number from 1 to 65535")?),
            };
        }
        Ok(c)
    }
}

pub struct FormGeo {
    pub outer: Rect,
    /// One rect per field row, covering the whole row.
    pub rows: Vec<Rect>,
    pub value_x: u16,
    pub message: Rect,
    pub buttons: Vec<Placed<FBtn>>,
}

pub fn form_geo(size: Rect, form: &ConnForm) -> FormGeo {
    let n = form.fields().len() as u16;
    let outer = centered(size, 64, n + 4);
    let inner_x = outer.x + 1;
    let inner_w = outer.width.saturating_sub(2);
    let rows = (0..n).map(|i| Rect::new(inner_x, outer.y + 1 + i, inner_w, 1)).collect();
    FormGeo {
        outer,
        rows,
        value_x: inner_x + 16,
        message: Rect::new(inner_x, outer.y + 1 + n, inner_w, 1),
        buttons: buttons(inner_x + 1, outer.y + 2 + n, outer.x + outer.width, &[("Save", FBtn::Save), ("Test", FBtn::Test), ("Cancel", FBtn::Cancel)]),
    }
}

// ---------------------------------------------------------------- dialogs

/// Break `lines` to rows of at most `w` columns, at a space when there is one. A wrapped
/// row keeps the indentation of its line.
pub fn wrap(lines: &[String], w: usize) -> Vec<String> {
    let w = w.max(8);
    let mut out = Vec::new();
    for l in lines {
        let l = one_line(l);
        let indent: String = l.chars().take_while(|c| *c == ' ').collect();
        let mut cur = String::new();
        let mut used = 0;
        for c in l.chars() {
            let n = cw(c);
            if used + n > w {
                // Cut at the last space after the indent, else mid-word.
                let cut = cur.rfind(' ').filter(|i| *i > indent.len());
                let rest = match cut {
                    Some(i) => {
                        let rest = cur[i + 1..].to_string();
                        cur.truncate(i);
                        rest
                    }
                    None => String::new(),
                };
                out.push(std::mem::take(&mut cur));
                cur = format!("{indent}{rest}");
                used = width(&cur);
            }
            cur.push(c);
            used += n;
        }
        out.push(cur);
    }
    out
}

pub struct DlgGeo {
    pub outer: Rect,
    pub text: Vec<String>,
    pub buttons: Vec<Placed<DlgBtn>>,
}

pub fn dialog_geo(size: Rect, d: &Dialog) -> DlgGeo {
    match d {
        Dialog::Safe { .. } => {
            let outer = centered(size, 44.min(size.width), 9.min(size.height));
            let b = buttons(outer.x + 2, outer.y + outer.height.saturating_sub(2), outer.x + outer.width, &[("Close", DlgBtn::Ok)]);
            DlgGeo { outer, text: Vec::new(), buttons: b }
        }
        Dialog::Review { conn, statements, yes, scroll, head, .. } => {
            let v = review_view(size, conn, statements, yes, *scroll, head.as_deref());
            DlgGeo { outer: v.outer, text: Vec::new(), buttons: v.buttons }
        }
        Dialog::Value(v) => {
            let g = value_view(size, v);
            DlgGeo { outer: g.outer, text: Vec::new(), buttons: g.buttons }
        }
        Dialog::File(d) => {
            let v = d.view(size);
            DlgGeo { outer: v.outer, text: Vec::new(), buttons: v.buttons }
        }
        Dialog::Message { lines, .. } | Dialog::Confirm { lines, .. } => {
            let w = size.width.saturating_sub(4).clamp(20, 76);
            let text = wrap(lines, w.saturating_sub(4) as usize);
            let max_text = size.height.saturating_sub(6).max(1) as usize;
            let shown = text.len().min(max_text);
            let outer = centered(size, w, shown as u16 + 4);
            let btn_y = outer.y + outer.height.saturating_sub(2);
            let b = match d {
                Dialog::Confirm { yes, .. } => buttons(outer.x + 2, btn_y, outer.x + outer.width, &[(yes.as_str(), DlgBtn::Yes), ("Cancel", DlgBtn::No)]),
                _ => buttons(outer.x + 2, btn_y, outer.x + outer.width, &[("OK", DlgBtn::Ok)]),
            };
            DlgGeo { outer, text: text.into_iter().take(max_text).collect(), buttons: b }
        }
    }
}

pub struct ReviewView {
    pub outer: Rect,
    pub head: Vec<String>,
    pub rows: Vec<String>,
    /// Statements that start below the visible rows.
    pub more: Option<usize>,
    pub body_y: u16,
    pub hint_y: u16,
    pub buttons: Vec<Placed<DlgBtn>>,
    pub max_scroll: usize,
    pub scroll: usize,
}

/// The review dialog laid out: numbered statements (continuation lines indented), scrolled by
/// `scroll` lines, with a "… and N more" row whenever some are out of sight.
pub fn review_view(size: Rect, conn: &str, statements: &[String], yes: &str, scroll: usize, head: Option<&str>) -> ReviewView {
    let w = size.width.saturating_sub(4).clamp(20, 80);
    let inner = w.saturating_sub(4) as usize;
    let mut lines: Vec<String> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    for (i, st) in statements.iter().enumerate() {
        // A line that starts with `…` says what is not listed; it is not a statement.
        let num = if st.starts_with('…') { String::new() } else { format!("{}. ", i + 1) };
        let pad = " ".repeat(num.len());
        starts.push(lines.len());
        for (j, l) in wrap(std::slice::from_ref(st), inner.saturating_sub(num.len())).into_iter().enumerate() {
            lines.push(format!("{}{l}", if j == 0 { &num } else { &pad }));
        }
    }
    let n = statements.len();
    let head_text = head.map(str::to_string).unwrap_or_else(|| format!("Safe Mode asks before changes. {n} statement{} will run on {conn}:", if n == 1 { "" } else { "s" }));
    let head: Vec<String> = wrap(&[head_text], inner).into_iter().take(5).collect();
    // border, head, body, hint, buttons, border
    let fixed = 4 + head.len();
    let body_h = (lines.len().max(1)).min(size.height.saturating_sub(fixed as u16).max(1) as usize);
    let outer = centered(size, w, (body_h + fixed) as u16);
    let body_h = (outer.height as usize).saturating_sub(fixed).max(1);
    let max_scroll = lines.len().saturating_sub(body_h);
    let scroll = scroll.min(max_scroll);
    let (rows, more) = if lines.len() - scroll <= body_h {
        (lines[scroll..].to_vec(), None)
    } else {
        let shown = body_h.saturating_sub(1);
        let hidden = starts.iter().filter(|s| **s >= scroll + shown).count();
        (lines[scroll..scroll + shown].to_vec(), Some(hidden))
    };
    let btn_y = outer.y + outer.height.saturating_sub(2);
    let body_y = outer.y + 1 + head.len() as u16;
    ReviewView {
        outer,
        head,
        rows,
        more,
        body_y,
        hint_y: btn_y.saturating_sub(1),
        buttons: buttons(outer.x + 2, btn_y, outer.x + outer.width, &[(yes, DlgBtn::Yes), ("Cancel", DlgBtn::No)]),
        max_scroll,
        scroll,
    }
}

pub struct ValueView {
    pub outer: Rect,
    /// Where the text is drawn.
    pub text: Rect,
    pub footer: Rect,
    pub buttons: Vec<Placed<DlgBtn>>,
}

/// The value dialog laid out: about 80% x 70% of the screen (at least 30x8 where it fits), the
/// text on top, a line of counts, then the buttons.
pub fn value_view(size: Rect, v: &ValueDlg) -> ValueView {
    let w = (size.width * 4 / 5).max(30).min(size.width);
    let h = (size.height * 7 / 10).max(8).min(size.height);
    let outer = centered(size, w, h);
    let text = Rect::new(outer.x + 2, outer.y + 1, outer.width.saturating_sub(4), outer.height.saturating_sub(4));
    let footer = Rect::new(text.x, outer.y + outer.height.saturating_sub(3), text.width, 1);
    let btn_y = outer.y + outer.height.saturating_sub(2);
    let wide = outer.width >= 38;
    let items: Vec<(&str, DlgBtn)> = if let Some(ask) = v.asking {
        vec![(if matches!(ask, ValueAsk::Quit(_) | ValueAsk::QuitJob(_)) { "Quit" } else { "Discard" }, DlgBtn::Yes), ("Keep editing", DlgBtn::No)]
    } else if v.read_only() {
        vec![(if wide { "Close Esc" } else { "Close" }, DlgBtn::Ok), ("Copy", DlgBtn::Copy)]
    } else if wide {
        vec![("Apply ^S", DlgBtn::Yes), ("NULL ^N", DlgBtn::Null), ("Cancel Esc", DlgBtn::No), ("Copy", DlgBtn::Copy)]
    } else {
        vec![("Apply", DlgBtn::Yes), ("NULL", DlgBtn::Null), ("Cancel", DlgBtn::No), ("Copy", DlgBtn::Copy)]
    };
    ValueView { outer, text, footer, buttons: buttons(outer.x + 2, btn_y, outer.x + outer.width, &items) }
}

/// Row of a Safe Mode option inside the dialog.
pub fn safe_option_rect(outer: Rect, level: u8) -> Rect {
    Rect::new(outer.x + 1, outer.y + 2 + level as u16, outer.width.saturating_sub(2), 1)
}

// ---------------------------------------------------------------- app

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Screen {
    Connections,
    Workspace,
}

/// What a key or click asks of the value dialog.
enum ValueAct {
    Apply,
    Null,
    Cancel,
    Discard,
    Resume,
    Copy,
}

pub struct App {
    pub size: Rect,
    pub screen: Screen,
    pub list: ConnScreen,
    pub form: Option<ConnForm>,
    pub ws: Option<Workspace>,
    pub dialog: Option<Dialog>,
    pub help: bool,
    pub help_scroll: usize,
    pub status: Option<(String, bool)>,
    pub busy: Option<String>,
    /// Home and default folders of the file features.
    pub env: FileEnv,
    /// The sync that is reading or running, if one is. It lives here, not on the workspace,
    /// because a sync also starts from the connections screen.
    pub sync_job: Option<SyncJob>,
    /// The query history overlay, when it is open.
    pub history: Option<HistoryView>,
    /// The group menu of the connections screen, when it is open.
    pub groups: Option<GroupMenu>,
    /// SQL from the history waiting for its connection to open: it goes into a new SQL tab.
    pub pending_sql: Option<String>,
    last_click: Option<(Instant, u16, u16)>,
}

/// A step of a sync in flight: the answers that carry its `token` are the only ones taken.
#[derive(Clone, Debug)]
pub struct SyncJob {
    pub token: u64,
    pub label: String,
    /// The workspace whose tabs the job locked, if there was one.
    pub ws_gen: Option<u64>,
    /// The connection being synced from, until its tables are read.
    pub source: Option<ConnItem>,
}

fn ctrl(k: &KeyEvent) -> bool {
    k.modifiers.contains(KeyModifiers::CONTROL)
}

impl App {
    pub fn new(size: Rect) -> Self {
        App { size, screen: Screen::Connections, list: ConnScreen::new(), form: None, ws: None, dialog: None, help: false, help_scroll: 0, status: None, busy: None, env: FileEnv::system(), sync_job: None, history: None, groups: None, pending_sql: None, last_click: None }
    }

    /// Kura's data folder, where nothing is exported or backed up.
    pub fn set_data_dir(&mut self, dir: PathBuf) {
        self.env.data_dir = Some(dir);
    }

    /// Use these folders and time stamp for the file features (the tests do not touch the real home).
    #[cfg(test)]
    pub fn set_env(&mut self, env: FileEnv) {
        if let Some(ws) = self.ws.as_mut() {
            ws.env = env.clone();
        }
        self.env = env;
    }

    pub fn set_size(&mut self, size: Rect) {
        self.size = size;
        let h = conn_geo(size).list.height as usize;
        self.list.ensure_visible(h);
    }

    /// First thing the runner does.
    pub fn start(&self) -> Vec<Action> {
        vec![Action::LoadConnections]
    }

    pub fn handle(&mut self, ev: Event) -> Vec<Action> {
        self.handle_at(ev, Instant::now())
    }

    pub fn handle_at(&mut self, ev: Event, now: Instant) -> Vec<Action> {
        let mut fx = Fx::default();
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                self.status = None;
                self.on_key(k, &mut fx);
            }
            Event::Mouse(m) => self.on_mouse(m, now, &mut fx),
            Event::Paste(text) => self.on_paste(&text, &mut fx),
            Event::Resize(w, h) => self.set_size(Rect::new(0, 0, w, h)),
            _ => {}
        }
        self.finish(fx, false)
    }

    /// Pasted text goes to the text field that has the focus and nowhere else, as text: it is
    /// never read as keys, so a paste cannot trigger commands.
    fn on_paste(&mut self, text: &str, fx: &mut Fx) {
        if let Some(Dialog::Value(v)) = self.dialog.as_mut() {
            v.paste(text);
            return;
        }
        if let Some(Dialog::File(d)) = self.dialog.as_mut() {
            d.paste(text);
            return;
        }
        if self.dialog.is_some() || self.help {
            return;
        }
        if let Some(f) = self.form.as_mut() {
            let cur = f.current();
            if let Some(e) = f.edit(cur) {
                e.paste(text);
            }
            return;
        }
        if self.groups.is_some() {
            return self.group_paste(text);
        }
        if let Some(h) = self.history.as_mut() {
            if h.filtering {
                h.filter.paste(text);
                h.sel = 0;
                h.scroll = 0;
            }
            return;
        }
        match self.screen {
            Screen::Connections if self.list.searching => {
                self.list.search.paste(text);
                self.list.sel = 0;
                self.list.scroll = 0;
            }
            Screen::Workspace => {
                let size = self.size;
                if let Some(ws) = self.ws.as_mut() {
                    ws.on_paste(text, size, fx);
                }
            }
            _ => {}
        }
    }

    /// Quit now, or after asking when some tab has edits that would be lost.
    fn quit(&mut self, fx: &mut Fx) {
        if let Some(q) = self.job_question("Quit", Then::QuitJob) {
            fx.dialog = Some(q);
            return;
        }
        let pending: usize = self.ws.as_ref().map_or(0, |w| w.tabs.iter().map(|t| t.pending()).sum());
        if pending == 0 {
            fx.actions.push(Action::Quit);
        } else {
            fx.dialog = Some(Dialog::Confirm {
                title: "Quit".into(),
                lines: vec![format!("Quit and drop {pending} pending change(s)?")],
                yes: "Quit".into(),
                then: Then::Quit,
            });
        }
    }

    /// Fold the effects of one input (`asynchronous` false) or of one answer from a task (true).
    /// An answer never replaces a dialog the user is looking at: its question is dropped, and
    /// the edits and the text stay where they were so the action can simply be repeated.
    fn finish(&mut self, mut fx: Fx, asynchronous: bool) -> Vec<Action> {
        if let Some(s) = fx.status.take() {
            self.status = Some(s);
        }
        // On the connections screen a dialog that nobody asked for would take the next key (a
        // `q` meant to quit closes it instead), so an answer goes to the status line there.
        if asynchronous && self.screen == Screen::Connections && !fx.awaited {
            if let Some(Dialog::Message { title, lines }) = fx.dialog.take() {
                self.status = Some((format!("{title}: {}", lines.join(" ")), true));
            }
        }
        match fx.dialog {
            Some(d) if self.dialog.is_some() && (asynchronous || matches!(self.dialog, Some(Dialog::Value(_)))) => {
                let text = match d {
                    Dialog::Review { .. } => "Changes not sent — answer the open question, then press Ctrl+S (or run) again".to_string(),
                    Dialog::Message { lines, .. } | Dialog::Confirm { lines, .. } => lines.join(" "),
                    Dialog::Value(_) => "Editor not opened — another question is open; the text typed for it was dropped".to_string(),
                    Dialog::File(_) => "Not opened — another question is open; try again once it is answered".to_string(),
                    Dialog::Safe { .. } => String::new(),
                };
                self.status = Some((text, true));
            }
            Some(d) => self.dialog = Some(d),
            None => {}
        }
        if fx.help {
            self.help = true;
            self.help_scroll = 0;
        }
        let mut actions = std::mem::take(&mut fx.actions);
        if fx.sync {
            let source = self.ws.as_ref().map(|w| w.conn.clone());
            let mut sfx = Fx::default();
            if let Some(source) = source {
                self.start_sync(source, &mut sfx);
            }
            if let Some(s) = sfx.status.take() {
                self.status = Some(s);
            }
            actions.extend(sfx.actions);
        }
        if fx.history {
            actions.push(self.open_history());
        }
        if fx.disconnect {
            self.disconnect(&mut actions);
        }
        self.list.search.set_focus(self.list.searching);
        if let Some(h) = self.history.as_mut() {
            h.filter.set_focus(h.filtering);
        }
        if let Some(super::groups::GroupMenu::Name { edit, .. }) = self.groups.as_mut() {
            edit.set_focus(true);
        }
        if let Some(f) = self.form.as_mut() {
            f.sync();
        }
        actions
    }

    /// The question asked before leaving while a file job runs, or None when none does.
    fn job_question(&self, what: &str, then: Then) -> Option<Dialog> {
        let name = self.sync_job.as_ref().map(|_| "sync").or_else(|| self.ws.as_ref().and_then(|w| w.job_name()))?;
        let a = if name.starts_with(['a', 'e', 'i', 'o', 'u']) { "An" } else { "A" };
        let mut line = format!("{a} {name} is still running. {what} anyway? It may be cut off part-way.");
        let pending: usize = self.ws.as_ref().map_or(0, |ws| ws.tabs.iter().map(|t| t.pending()).sum());
        if pending > 0 {
            line.push_str(&format!(" {pending} pending change(s) are dropped too."));
        }
        Some(Dialog::Confirm { title: what.into(), lines: vec![line], yes: what.into(), then })
    }

    fn disconnect(&mut self, actions: &mut Vec<Action>) {
        if let Some(q) = self.job_question("Disconnect", Then::DisconnectJob) {
            self.dialog = Some(q);
            return;
        }
        let Some(ws) = &self.ws else { return };
        if ws.has_pending() {
            self.dialog = Some(Dialog::Confirm {
                title: "Disconnect".into(),
                lines: vec!["There are pending changes. Disconnect and discard them?".into()],
                yes: "Disconnect".into(),
                then: Then::Disconnect,
            });
            return;
        }
        self.force_disconnect(actions);
    }

    fn force_disconnect(&mut self, actions: &mut Vec<Action>) {
        if let Some(ws) = self.ws.take() {
            actions.push(Action::Disconnect(ws.id().to_string()));
        }
        self.screen = Screen::Connections;
    }

    // ------------------------------------------------------------ keys

    fn on_key(&mut self, k: KeyEvent, fx: &mut Fx) {
        if ctrl(&k) && k.code == KeyCode::Char('c') {
            // A second Ctrl+C at the "drop pending changes?" question means yes.
            if matches!(&self.dialog, Some(Dialog::Confirm { then: Then::Quit, .. })) {
                return fx.actions.push(Action::Quit);
            }
            let running = self.job_question("Quit", Then::QuitJob).is_some();
            let pending = self.ws.as_ref().map_or(0, |w| w.tabs.iter().map(|t| t.pending()).sum::<usize>());
            if let Some(Dialog::Value(v)) = self.dialog.as_mut() {
                // The box's text is lost on quit too: ask inside it, so cancelling gets it back.
                if matches!(v.asking, Some(ValueAsk::Quit(_))) {
                    return fx.actions.push(Action::Quit);
                }
                let n = pending + usize::from(v.changed());
                // A running job may be cut off by quitting: that is asked even with nothing to lose.
                if running {
                    v.asking = Some(ValueAsk::QuitJob(n));
                    return;
                }
                if n == 0 {
                    return fx.actions.push(Action::Quit);
                }
                v.asking = Some(ValueAsk::Quit(n));
                return;
            }
            return self.quit(fx);
        }
        if self.dialog.is_some() {
            return self.dialog_key(k, fx);
        }
        if self.help {
            match k.code {
                KeyCode::Up | KeyCode::Char('k') => self.help_scroll = self.help_scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => self.help_scroll += 1,
                KeyCode::PageUp => self.help_scroll = self.help_scroll.saturating_sub(8),
                KeyCode::PageDown => self.help_scroll += 8,
                _ => self.help = false,
            }
            return;
        }
        if self.form.is_some() {
            return self.form_key(k, fx);
        }
        if self.groups.is_some() {
            return self.group_key(k, fx);
        }
        if self.history.is_some() {
            return self.history_key(k, fx);
        }
        match self.screen {
            Screen::Connections => self.conn_key(k, fx),
            Screen::Workspace => {
                let size = self.size;
                if let Some(ws) = self.ws.as_mut() {
                    ws.on_key(k, size, fx);
                }
            }
        }
    }

    fn dialog_key(&mut self, k: KeyEvent, fx: &mut Fx) {
        if matches!(self.dialog, Some(Dialog::Value(_))) {
            return self.value_key(k, fx);
        }
        if matches!(self.dialog, Some(Dialog::File(_))) {
            let size = self.size;
            if let Some(Dialog::File(d)) = self.dialog.as_mut() {
                let out = d.key(k, size);
                self.file_out(out, fx);
            }
            return;
        }
        let Some(d) = self.dialog.clone() else { return };
        match d {
            Dialog::Message { .. } => {
                if matches!(k.code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char(' ') | KeyCode::Char('q')) {
                    self.dialog = None;
                }
            }
            Dialog::Confirm { then, .. } => match k.code {
                // Leaving in the middle of a job: only `y` (or a click) agrees.
                KeyCode::Enter if matches!(then, Then::QuitJob | Then::DisconnectJob | Then::ClearHistory) => {}
                KeyCode::Enter | KeyCode::Char('y') => {
                    self.dialog = None;
                    self.confirm(then, fx);
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => self.dialog = None,
                _ => {}
            },
            Dialog::Review { then, scroll, conn, statements, yes, head } => {
                let v = review_view(self.size, &conn, &statements, &yes, scroll, head.as_deref());
                let page = (v.rows.len().max(2) - 1) as isize;
                let to = |d: isize| (v.scroll as isize + d).clamp(0, v.max_scroll as isize) as usize;
                let new_scroll = match k.code {
                    // Only `y` confirms: this dialog opens on its own, and an Enter meant for
                    // something else must not run the statements.
                    KeyCode::Char('y') => {
                        self.dialog = None;
                        return self.confirm(then, fx);
                    }
                    KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                        self.dialog = None;
                        return;
                    }
                    KeyCode::Up | KeyCode::Char('k') => to(-1),
                    KeyCode::Down | KeyCode::Char('j') => to(1),
                    KeyCode::PageUp => to(-page),
                    KeyCode::PageDown => to(page),
                    KeyCode::Home => 0,
                    KeyCode::End => v.max_scroll,
                    _ => return,
                };
                if let Some(Dialog::Review { scroll, .. }) = self.dialog.as_mut() {
                    *scroll = new_scroll;
                }
            }
            Dialog::Safe { sel } => match k.code {
                KeyCode::Up | KeyCode::Char('k') => self.dialog = Some(Dialog::Safe { sel: sel.saturating_sub(1) }),
                KeyCode::Down | KeyCode::Char('j') => self.dialog = Some(Dialog::Safe { sel: (sel + 1).min(2) }),
                KeyCode::Char(c @ '0'..='2') => self.set_safe(c as u8 - b'0', fx),
                KeyCode::Enter => self.set_safe(sel, fx),
                KeyCode::Esc | KeyCode::Char('q') => self.dialog = None,
                _ => {}
            },
            // Handled above, before the dialog is cloned.
            Dialog::Value(_) | Dialog::File(_) => {}
        }
    }

    /// Carry out what a file dialog asked: stay open, close, or start its job (which closes it).
    /// Asking for a table's columns leaves the import preview open for the answer.
    fn file_out(&mut self, out: Out, fx: &mut Fx) {
        match out {
            Out::Stay => {}
            Out::Close => self.dialog = None,
            Out::Structure { .. } => {
                if let Some(ws) = self.ws.as_mut() {
                    ws.run_out(out, fx);
                }
            }
            Out::Sync { req, show } => self.sync_go(req, show, fx),
            // The form stays open until the SQL comes back: an error belongs in it.
            Out::Ddl(req) => {
                let id = super::workspace::next_id();
                let started = self.ws.as_mut().is_some_and(|ws| ws.ddl_preview(req, Some(id), fx));
                if started {
                    if let Some(Dialog::File(d)) = self.dialog.as_mut() {
                        d.set_awaiting(Some(id));
                    }
                }
            }
            Out::Table(act, entry) => {
                self.dialog = None;
                if let Some(ws) = self.ws.as_mut() {
                    ws.table_act(act, entry, fx);
                }
            }
            out => {
                self.dialog = None;
                if let Some(ws) = self.ws.as_mut() {
                    ws.run_out(out, fx);
                }
            }
        }
    }

    fn take_value(&mut self) -> Option<Box<ValueDlg>> {
        match self.dialog.take() {
            Some(Dialog::Value(v)) => Some(v),
            other => {
                self.dialog = other;
                None
            }
        }
    }

    fn value_key(&mut self, k: KeyEvent, fx: &mut Fx) {
        let Some(mut v) = self.take_value() else { return };
        let act = if v.asking.is_some() {
            // Only `y` gives the text up: Enter and Esc are keys the user may still be using to edit.
            match k.code {
                KeyCode::Char('y') => Some(ValueAct::Discard),
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('n') => Some(ValueAct::Resume),
                _ => None,
            }
        } else {
            match k.code {
                KeyCode::Esc => Some(ValueAct::Cancel),
                KeyCode::Char('s') if ctrl(&k) => Some(ValueAct::Apply),
                KeyCode::Char('n') if ctrl(&k) => Some(ValueAct::Null),
                _ => {
                    v.key(k);
                    None
                }
            }
        };
        self.value_act(v, act, fx);
    }

    fn value_mouse(&mut self, m: MouseEvent, fx: &mut Fx) {
        let Some(mut v) = self.take_value() else { return };
        let mut act = None;
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                act = hit(&value_view(self.size, &v).buttons, m.column, m.row).map(|b| match (b, v.asking.is_some()) {
                    (DlgBtn::Yes, true) => ValueAct::Discard,
                    (DlgBtn::No, true) => ValueAct::Resume,
                    (DlgBtn::Yes, false) => ValueAct::Apply,
                    (DlgBtn::Null, false) => ValueAct::Null,
                    (DlgBtn::Null, true) => ValueAct::Resume,
                    (DlgBtn::No, false) => ValueAct::Cancel,
                    (DlgBtn::Copy, _) => ValueAct::Copy,
                    (DlgBtn::Ok | DlgBtn::Preview, _) => ValueAct::Discard,
                });
            }
            MouseEventKind::ScrollUp => v.scroll(-3),
            MouseEventKind::ScrollDown => v.scroll(3),
            _ => {}
        }
        self.value_act(v, act, fx);
    }

    /// Carry out what the user asked of the value dialog, and put it back unless it is done.
    fn value_act(&mut self, mut v: Box<ValueDlg>, act: Option<ValueAct>, fx: &mut Fx) {
        let close = match act {
            Some(ValueAct::Apply) if !v.read_only() => self.apply_value(&v, v.value(), fx),
            Some(ValueAct::Null) if !v.read_only() => self.apply_value(&v, None, fx),
            Some(ValueAct::Cancel) => {
                if v.changed() {
                    v.asking = Some(ValueAsk::Discard);
                    false
                } else {
                    true
                }
            }
            Some(ValueAct::Discard) => {
                if matches!(v.asking, Some(ValueAsk::Quit(_) | ValueAsk::QuitJob(_))) {
                    fx.actions.push(Action::Quit);
                }
                true
            }
            Some(ValueAct::Resume) => {
                v.asking = None;
                false
            }
            Some(ValueAct::Copy) => {
                clip::request(v.text(), fx);
                false
            }
            _ => false,
        };
        if !close {
            self.dialog = Some(Dialog::Value(v));
        } else if let Some(back) = v.back.take() {
            self.dialog = Some(Dialog::File(back));
        }
    }

    /// Hand the value to the cell it came from, by the path of an inline edit.
    fn apply_value(&mut self, v: &ValueDlg, new: Option<String>, fx: &mut Fx) -> bool {
        match (&v.target, self.ws.as_mut()) {
            (Some(t), Some(ws)) => ws.apply_value(t, new, fx),
            _ => false,
        }
    }

    fn set_safe(&mut self, level: u8, fx: &mut Fx) {
        self.dialog = None;
        if let Some(ws) = self.ws.as_mut() {
            ws.safe_epoch += 1;
            fx.actions.push(Action::SetSafeMode { gen: ws.gen, id: ws.id().to_string(), level });
        }
    }

    fn confirm(&mut self, then: Then, fx: &mut Fx) {
        match then {
            Then::Commit { tab, changes } => {
                if let Some(ws) = self.ws.as_mut() {
                    ws.commit_confirmed(tab, changes, fx);
                }
            }
            Then::Quit | Then::QuitJob => fx.actions.push(Action::Quit),
            Then::DisconnectJob => {
                let mut a = Vec::new();
                self.force_disconnect(&mut a);
                fx.actions.extend(a);
            }
            Then::RunSql(tab, sql) => {
                if let Some(ws) = self.ws.as_mut() {
                    ws.run_confirmed(tab, sql, fx);
                }
            }
            Then::Import(req) => {
                if let Some(ws) = self.ws.as_mut() {
                    ws.start_import(req, true, fx);
                }
            }
            Then::Restore(sql) => {
                if let Some(ws) = self.ws.as_mut() {
                    ws.start_restore(sql, true, fx);
                }
            }
            Then::Ddl { req, confirmed } => {
                if let Some(ws) = self.ws.as_mut() {
                    ws.start_ddl(req, confirmed, fx);
                }
            }
            Then::DdlAsk(req) => {
                if let Some(ws) = self.ws.as_mut() {
                    ws.ddl_preview(req, None, fx);
                }
            }
            Then::Sync(req) => self.run_sync(req, true, fx),
            Then::Discard(tab) => {
                if let Some(ws) = self.ws.as_mut() {
                    ws.discard(tab);
                }
            }
            Then::CloseTab(tab) => {
                if let Some(ws) = self.ws.as_mut() {
                    ws.close_tab_id(tab);
                }
            }
            Then::DeleteConn(id) => fx.actions.push(Action::DeleteConnection(id)),
            Then::ClearHistory => fx.actions.push(Action::ClearHistory),
            Then::DeleteGroup(name) => fx.actions.push(Action::Group { name, op: GroupOp::Delete }),
            Then::Disconnect => {
                let mut a = Vec::new();
                self.force_disconnect(&mut a);
                fx.actions.extend(a);
            }
        }
    }

    fn conn_key(&mut self, k: KeyEvent, fx: &mut Fx) {
        self.conn_key_inner(k, fx);
        let h = conn_geo(self.size).list.height as usize;
        self.list.ensure_visible(h);
    }

    fn conn_key_inner(&mut self, k: KeyEvent, fx: &mut Fx) {
        let list_h = conn_geo(self.size).list.height as usize;
        if self.list.searching {
            match k.code {
                KeyCode::Esc => {
                    self.list.searching = false;
                    self.list.search = {
                        let mut s = LineEdit::new("");
                        s.ta.set_placeholder_text("press / to search by name, host, tag or group");
                        s
                    };
                }
                KeyCode::Enter | KeyCode::Down | KeyCode::Tab => self.list.searching = false,
                _ => {
                    self.list.search.key(k);
                    self.list.sel = 0;
                    self.list.scroll = 0;
                }
            }
            return;
        }
        let rows = self.list.rows().len();
        // Group headers and connections are stops in the order they are drawn.
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.list.move_rows(-1),
            KeyCode::Down | KeyCode::Char('j') => self.list.move_rows(1),
            KeyCode::PageUp => self.list.move_rows(-(list_h.max(1) as isize)),
            KeyCode::PageDown => self.list.move_rows(list_h.max(1) as isize),
            KeyCode::Home => self.list.go_row(0),
            KeyCode::End => self.list.go_row(rows.saturating_sub(1)),
            KeyCode::Char('/') => {
                self.list.searching = true;
                self.list.hdr = None;
            }
            // On a header Enter folds or opens the group; nothing else acts there.
            KeyCode::Enter => match self.list.hdr.clone() {
                Some(g) => self.list.toggle_group(&g),
                None => self.connect_selected(fx),
            },
            KeyCode::Left => match self.list.hdr.clone() {
                Some(g) if !self.list.collapsed.contains(&g) => self.list.toggle_group(&g),
                Some(_) => {}
                // Up to the header of the group the connection is in.
                None => {
                    if let Some(g) = self.list.selected().map(|c| c.conn.group.clone()).filter(|g| !g.is_empty()) {
                        self.list.hdr = Some(g);
                    }
                }
            },
            KeyCode::Right => {
                if let Some(g) = self.list.hdr.clone().filter(|g| self.list.collapsed.contains(g)) {
                    self.list.toggle_group(&g);
                }
            }
            KeyCode::Char('n') => self.form = Some(ConnForm::blank()),
            KeyCode::Char('e') => self.edit_selected(fx),
            KeyCode::Char('d') | KeyCode::Delete => self.delete_selected(fx),
            KeyCode::Char('D') => self.duplicate_selected(fx),
            KeyCode::Char('r') => fx.actions.push(Action::LoadConnections),
            KeyCode::Char('y') => self.sync_selected(fx),
            KeyCode::Char('g') => self.open_group_menu(),
            KeyCode::Char('H') => self.history_from_list(fx),
            KeyCode::Char('?') | KeyCode::F(1) => fx.help = true,
            KeyCode::Char('q') => self.quit(fx),
            _ => {}
        }
    }

    /// `y` on the connections screen: sync from the selected connection.
    fn sync_selected(&mut self, fx: &mut Fx) {
        match self.list.selected().cloned() {
            Some(c) => self.start_sync(c, fx),
            None => fx.note("No connection selected"),
        }
    }

    fn connect_selected(&mut self, fx: &mut Fx) {
        if self.busy.is_some() {
            return;
        }
        match self.list.selected().map(|c| (c.conn.id.clone(), c.conn.name.clone())) {
            Some((id, name)) => self.begin_connect(&id, &name, fx),
            None => fx.note("No connection selected. Press n to add one."),
        }
    }

    /// `H` on the connections screen: not while a connect is under way, because the connect's
    /// answer would change screens under the overlay.
    fn history_from_list(&mut self, fx: &mut Fx) {
        if self.busy.is_some() {
            return fx.warn("Connecting… open History when connected");
        }
        fx.actions.push(self.open_history());
    }

    /// Start opening a connection, with the status that says so.
    pub(super) fn begin_connect(&mut self, id: &str, name: &str, fx: &mut Fx) {
        self.busy = Some(format!("Connecting to {name}…"));
        fx.actions.push(Action::Connect(id.to_string()));
    }

    fn edit_selected(&mut self, fx: &mut Fx) {
        match self.list.selected() {
            Some(c) => self.form = Some(ConnForm::from_item(c)),
            None => fx.note("No connection selected"),
        }
    }

    fn delete_selected(&mut self, fx: &mut Fx) {
        if let Some(c) = self.list.selected() {
            fx.dialog = Some(Dialog::Confirm {
                title: "Delete connection".into(),
                lines: vec![format!("Delete \"{}\"? Only the saved connection is removed, not the database.", c.conn.name)],
                yes: "Delete".into(),
                then: Then::DeleteConn(c.conn.id.clone()),
            });
        } else if self.list.hdr.is_some() {
            fx.note("A group header is selected. Press g to delete the group");
        }
    }

    fn form_key(&mut self, k: KeyEvent, fx: &mut Fx) {
        let Some(f) = self.form.as_mut() else { return };
        f.message = None;
        let cur = f.current();
        match k.code {
            KeyCode::Esc => self.form = None,
            KeyCode::Char('s') if ctrl(&k) => self.save_form(fx),
            KeyCode::Char('t') if ctrl(&k) => self.test_form(fx),
            KeyCode::Down | KeyCode::Tab => f.move_focus(1),
            KeyCode::Up | KeyCode::BackTab => f.move_focus(-1),
            KeyCode::Enter => self.save_form(fx),
            KeyCode::Left if f.edit_ref(cur).is_none() => f.cycle(-1),
            KeyCode::Right | KeyCode::Char(' ') if f.edit_ref(cur).is_none() => f.cycle(1),
            _ => {
                if let Some(e) = f.edit(cur) {
                    e.key(k);
                }
            }
        }
    }

    fn save_form(&mut self, fx: &mut Fx) {
        let Some(f) = self.form.as_mut() else { return };
        match f.to_connection() {
            Ok(conn) => {
                f.busy = true;
                fx.actions.push(Action::SaveConnection { id: f.id.clone(), conn, clear_password: f.clear_pw });
            }
            Err(e) => f.message = Some((e, true)),
        }
    }

    fn test_form(&mut self, fx: &mut Fx) {
        let Some(f) = self.form.as_mut() else { return };
        match f.to_connection() {
            Ok(conn) => {
                f.message = Some(("Testing…".into(), false));
                fx.actions.push(Action::TestConnection(conn));
            }
            Err(e) => f.message = Some((e, true)),
        }
    }

    // ------------------------------------------------------------ mouse

    fn on_mouse(&mut self, m: MouseEvent, now: Instant, fx: &mut Fx) {
        let (x, y) = (m.column, m.row);
        let is_down = matches!(m.kind, MouseEventKind::Down(MouseButton::Left));
        let double = is_down && self.last_click.is_some_and(|(t, cx, cy)| now.duration_since(t) <= DOUBLE_CLICK && cx == x && cy == y);
        if is_down {
            self.last_click = if double { None } else { Some((now, x, y)) };
        }
        if matches!(self.dialog, Some(Dialog::Value(_))) {
            self.value_mouse(m, fx);
            return;
        }
        if matches!(self.dialog, Some(Dialog::File(_))) {
            if is_down {
                let size = self.size;
                if let Some(Dialog::File(d)) = self.dialog.as_mut() {
                    let out = d.click(x, y, size);
                    self.file_out(out, fx);
                }
            }
            return;
        }
        if self.dialog.is_some() {
            if is_down {
                self.dialog_click(x, y, fx);
            } else if let (Some(Dialog::Review { conn, statements, yes, scroll, head, .. }), MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) = (&self.dialog, m.kind) {
                let v = review_view(self.size, conn, statements, yes, *scroll, head.as_deref());
                let d: isize = if m.kind == MouseEventKind::ScrollUp { -3 } else { 3 };
                let to = (v.scroll as isize + d).clamp(0, v.max_scroll as isize) as usize;
                if let Some(Dialog::Review { scroll, .. }) = self.dialog.as_mut() {
                    *scroll = to;
                }
            }
            return;
        }
        if self.help {
            match m.kind {
                MouseEventKind::Down(_) => self.help = false,
                MouseEventKind::ScrollUp => self.help_scroll = self.help_scroll.saturating_sub(3),
                MouseEventKind::ScrollDown => self.help_scroll += 3,
                _ => {}
            }
            return;
        }
        if self.form.is_some() {
            if is_down {
                self.form_click(x, y, fx);
            }
            return;
        }
        if self.groups.is_some() {
            return self.group_mouse(m, fx);
        }
        if self.history.is_some() {
            return self.history_mouse(m, double, fx);
        }
        match self.screen {
            Screen::Connections => self.conn_mouse(m, double, fx),
            Screen::Workspace => {
                let size = self.size;
                if let Some(ws) = self.ws.as_mut() {
                    ws.on_mouse(m, size, double, fx);
                }
            }
        }
    }

    fn dialog_click(&mut self, x: u16, y: u16, fx: &mut Fx) {
        let Some(d) = self.dialog.clone() else { return };
        let g = dialog_geo(self.size, &d);
        if let Dialog::Safe { .. } = d {
            for level in 0..3u8 {
                if contains(safe_option_rect(g.outer, level), x, y) {
                    return self.set_safe(level, fx);
                }
            }
        }
        match hit(&g.buttons, x, y) {
            Some(DlgBtn::Yes) => {
                if let Dialog::Confirm { then, .. } | Dialog::Review { then, .. } = d {
                    self.dialog = None;
                    self.confirm(then, fx);
                }
            }
            Some(DlgBtn::No) | Some(DlgBtn::Ok) => self.dialog = None,
            _ => {}
        }
    }

    fn form_click(&mut self, x: u16, y: u16, fx: &mut Fx) {
        let Some(f) = self.form.as_ref() else { return };
        let g = form_geo(self.size, f);
        match hit(&g.buttons, x, y) {
            Some(FBtn::Save) => return self.save_form(fx),
            Some(FBtn::Test) => return self.test_form(fx),
            Some(FBtn::Cancel) => {
                self.form = None;
                return;
            }
            None => {}
        }
        if let Some(i) = g.rows.iter().position(|r| contains(*r, x, y)) {
            if let Some(f) = self.form.as_mut() {
                f.focus = i;
                if f.edit_ref(f.current()).is_none() {
                    f.cycle(1);
                }
            }
        }
    }

    fn conn_mouse(&mut self, m: MouseEvent, double: bool, fx: &mut Fx) {
        let g = conn_geo(self.size);
        let (x, y) = (m.column, m.row);
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if contains(g.bar, x, y) {
                    match hit(&conn_buttons(g.bar), x, y) {
                        Some(CBtn::Connect) => self.connect_selected(fx),
                        Some(CBtn::New) => self.form = Some(ConnForm::blank()),
                        Some(CBtn::Edit) => self.edit_selected(fx),
                        Some(CBtn::Delete) => self.delete_selected(fx),
                        Some(CBtn::Sync) => self.sync_selected(fx),
                        Some(CBtn::Groups) => self.open_group_menu(),
                        Some(CBtn::History) => self.history_from_list(fx),
                        Some(CBtn::Quit) => self.quit(fx),
                        None => {}
                    }
                } else if contains(g.search, x, y) {
                    self.list.searching = true;
                } else if contains(g.list, x, y) {
                    self.list.searching = false;
                    let row = self.list.scroll + (y - g.list.y) as usize;
                    match self.list.rows().get(row).cloned() {
                        Some(ListRow::Conn(p)) => {
                            self.list.hdr = None;
                            self.list.sel = p;
                            if double {
                                self.connect_selected(fx);
                            }
                        }
                        // A click on a header folds or opens its group; the second click of a
                        // double-click would undo the first.
                        Some(ListRow::Header(name)) if !double => self.list.toggle_group(&name),
                        _ => {}
                    }
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if contains(g.list, x, y) => {
                let d: isize = if m.kind == MouseEventKind::ScrollUp { -3 } else { 3 };
                let max = self.list.rows().len().saturating_sub(g.list.height as usize);
                self.list.scroll = (self.list.scroll as isize + d).clamp(0, max as isize) as usize;
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ results

    /// The open workspace, if it is the one generation `gen` belongs to: answers to a
    /// workspace that was closed (or replaced) are dropped.
    fn live(&mut self, gen: u64) -> Option<&mut Workspace> {
        self.ws.as_mut().filter(|w| w.gen == gen)
    }

    pub fn on_msg(&mut self, msg: Msg) -> Vec<Action> {
        let mut fx = Fx::default();
        match msg {
            Msg::Connections(Ok(l)) => {
                let keep = self.list.selected().map(|c| c.conn.id.clone());
                self.list.items = l.connections;
                self.list.groups = l.groups;
                self.list.loaded = true;
                if self.list.hdr.as_ref().is_some_and(|g| !self.list.group_names().contains(g)) {
                    self.list.hdr = None;
                }
                if let Some(pos) = keep.and_then(|id| self.list.order().iter().position(|i| self.list.items[*i].conn.id == id)) {
                    self.list.sel = pos;
                }
            }
            Msg::Connections(Err(e)) => {
                self.list.loaded = true;
                fx.dialog = Some(Dialog::Message { title: "Could not read saved connections".into(), lines: vec![e.message] });
            }
            Msg::Opened(res) => {
                self.busy = None;
                match res {
                    Ok(o) => {
                        // An overlay opened before this answer came would sit on the new workspace.
                        self.history = None;
                        let mut ws = Workspace::new(o);
                        ws.env = self.env.clone();
                        // A sync that started on the connections screen is still running: this
                        // workspace does not touch the databases until it is over.
                        if let Some(j) = self.sync_job.as_mut() {
                            ws.set_job(Some(&j.label));
                            j.ws_gen = Some(ws.gen);
                        }
                        if let Some(sql) = self.pending_sql.take() {
                            ws.new_sql_with(&sql);
                            fx.note("Opened in a new SQL tab. Press F5 to run it");
                        }
                        self.ws = Some(ws);
                        self.screen = Screen::Workspace;
                    }
                    Err(e) => {
                        self.pending_sql = None;
                        fx.awaited = true;
                        fx.dialog = Some(Dialog::Message { title: "Could not connect".into(), lines: vec![e.message] });
                    }
                }
            }
            Msg::Saved(res) => match res {
                Ok(()) => {
                    self.form = None;
                    fx.note("Saved");
                    fx.actions.push(Action::LoadConnections);
                }
                Err(e) => {
                    if let Some(f) = self.form.as_mut() {
                        f.busy = false;
                        f.message = Some((e.message, true));
                    }
                }
            },
            Msg::Tested(res) => {
                if let Some(f) = self.form.as_mut() {
                    f.message = Some(match res {
                        Ok(t) => (format!("Connected in {} ms", t.ms), false),
                        Err(e) => (e.message, true),
                    });
                }
            }
            Msg::History { seq, offset, res } => self.on_history(seq, offset, res),
            Msg::HistoryCleared(res) => self.on_history_cleared(res, &mut fx),
            Msg::Copied { res } => match res {
                Ok(c) if c.via_osc52 => fx.note("Sent to the terminal (OSC 52) — paste to check, some terminals ignore it"),
                Ok(c) => fx.note(format!("Copied {} character{}", c.chars, if c.chars == 1 { "" } else { "s" })),
                // The size message is a whole sentence already, and a narrow status line has no room for more.
                Err(e) if e.message == clip::OSC52_TOO_BIG => fx.warn(e.message),
                Err(e) => fx.warn(format!("Not copied: {}", e.message)),
            },
            Msg::Grouped { name, op, res } => match res {
                Ok(()) => {
                    self.on_grouped(&name, &op);
                    fx.note(match &op {
                        GroupOp::New => format!("Group \"{name}\" created"),
                        GroupOp::Rename(to) => format!("Group \"{name}\" renamed to \"{to}\""),
                        GroupOp::Delete => format!("Group \"{name}\" deleted; its connections have no group now"),
                    });
                    fx.actions.push(Action::LoadConnections);
                }
                Err(e) => fx.warn(e.message),
            },
            Msg::Duplicated(res) => match res {
                Ok(item) => self.on_duplicated(&item, &mut fx),
                Err(e) => fx.warn(format!("Could not copy the connection: {}", e.message)),
            },
            Msg::Deleted(res) => match res {
                Ok(()) => {
                    fx.note("Deleted");
                    fx.actions.push(Action::LoadConnections);
                }
                Err(e) => fx.warn(e.message),
            },
            Msg::Closed => fx.actions.push(Action::LoadConnections),
            // The answer of a workspace that is gone says nothing the user can act on.
            Msg::Failed { gen, message } => {
                self.busy = None;
                self.pending_sql = None;
                if let Some(ws) = self.ws.as_mut().filter(|w| Some(w.gen) == gen) {
                    ws.end_job();
                }
                if gen.is_none_or(|g| self.ws.as_ref().is_some_and(|w| w.gen == g)) {
                    fx.dialog = Some(Dialog::Message { title: "Error".into(), lines: vec![message] });
                }
            }
            Msg::Safe { gen, res } => match res {
                Ok(s) => {
                    if let Some(ws) = self.ws.as_mut().filter(|w| w.gen == gen) {
                        ws.conn.conn.safe_mode = s.safe_mode;
                        fx.note(format!("Safe Mode: {}", ws.safe_label().trim_start_matches("Safe: ")));
                    }
                }
                Err(e) => {
                    if self.ws.as_ref().is_some_and(|w| w.gen == gen) {
                        fx.warn(e.message);
                    }
                }
            },
            Msg::ConnInfo { gen, epoch, res } => {
                // A failure or a vanished connection changes nothing: the next call says so.
                // A read that started before the last Safe Mode change would undo it.
                if let (Some(ws), Ok(Some(item))) = (self.ws.as_mut().filter(|w| w.gen == gen && w.safe_epoch <= epoch), res) {
                    ws.conn = item;
                }
            }
            Msg::Page { gen, tab, seq, res } => {
                if let Some(ws) = self.live(gen) {
                    ws.on_page(tab, seq, res, &mut fx);
                }
            }
            Msg::Committed { gen, tab, seq, res } => {
                if let Some(ws) = self.live(gen) {
                    ws.on_committed(tab, seq, res, &mut fx);
                }
            }
            Msg::Query { gen, tab, seq, res } => {
                if let Some(ws) = self.live(gen) {
                    ws.on_query(tab, seq, res, &mut fx);
                }
            }
            Msg::Exported { gen, res } => {
                if let Some(ws) = self.live(gen) {
                    ws.on_exported(res, &mut fx);
                }
            }
            Msg::BackedUp { gen, res } => {
                if let Some(ws) = self.live(gen) {
                    ws.on_backed_up(res, &mut fx);
                }
            }
            Msg::Tables { gen, res } => {
                if let Some(ws) = self.live(gen) {
                    ws.on_tables(res, &mut fx);
                }
            }
            Msg::FileRead { gen, file, res } => {
                if let Some(ws) = self.live(gen) {
                    ws.on_file_read(file, res, &mut fx);
                }
            }
            Msg::Imported { gen, req, res } => {
                if let Some(ws) = self.live(gen) {
                    ws.on_imported(req, res, &mut fx);
                }
            }
            Msg::Restored { gen, sql, res } => {
                if let Some(ws) = self.live(gen) {
                    ws.on_restored(sql, res, &mut fx);
                }
            }
            Msg::Columns { gen, tab, seq, res } => {
                if let Some(ws) = self.live(gen) {
                    ws.on_columns(tab, seq, res);
                }
            }
            Msg::Ddl { gen, form, req, preview, res } => self.on_ddl_msg(gen, form, req, preview, res, &mut fx),
            Msg::SyncTables { token, res } => self.on_sync_tables(token, res, &mut fx),
            Msg::Synced { token, req, step, res } => self.on_synced(token, req, step, res, &mut fx),
            // The columns an open import preview waits for. They go into that dialog in place;
            // an answer for a preview that is gone (or another dialog) changes nothing.
            Msg::Structure { gen, seq, table, res } => {
                if self.ws.as_ref().is_some_and(|w| w.gen == gen) {
                    if let Some(Dialog::File(f)) = self.dialog.as_mut() {
                        if let FileDlg::Import(d) = f.as_mut() {
                            d.on_columns(seq, &table, res.map_err(|e| e.message));
                        }
                    }
                }
            }
        }
        self.finish(fx, true)
    }
}
