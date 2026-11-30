//! The dialogs of the file features: export, backup, the path prompt that import and restore
//! start with, and the import preview. Each is a small form (selectors, check boxes, a list, a
//! path field) that turns keys and clicks into an `Out` for the app to carry out; none of them
//! touches the database, and writing or reading the file is left to the task the app starts.

use super::app::{wrap, DlgBtn};
use super::ddldlg::*;
use super::files::*;
use super::model::*;
use super::widgets::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a file is read for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ReadFor {
    Import,
    Restore,
}

/// What an export writes: a table with the filter and sort of its tab, or a result already on screen.
#[derive(Clone, Debug)]
pub enum ExportSource {
    Table { entry: TableEntry, sort: Option<(String, bool)>, filters: Vec<FilterSpec> },
    Rows { columns: Arc<Vec<String>>, rows: Arc<Vec<Vec<Option<String>>>>, truncated: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Csv,
    Json,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Json => "json",
        }
    }
}

/// The options of one backup, as `Core::backup` takes them.
#[derive(Clone, Debug, PartialEq)]
pub struct BackupOpts {
    pub names: Vec<String>,
    pub structure: bool,
    pub data: bool,
    pub drop: bool,
}

/// What a dialog asks the app to do after a key or a click.
pub enum Out {
    Stay,
    Close,
    Export { source: ExportSource, fmt: Format, path: PathBuf },
    Backup { opts: BackupOpts, path: PathBuf },
    Read { purpose: ReadFor, path: PathBuf },
    Import(Arc<ImportReq>),
    Restore(Arc<String>),
    /// Read the columns of this table; the answer carries `seq`.
    Structure { entry: TableEntry, seq: u64 },
    /// Read the SQL of a sync (`show`) or run it.
    Sync { req: Arc<SyncReq>, show: bool },
    /// Preview this structure change, then ask.
    Ddl(Arc<DdlReq>),
    /// A choice in the table menu.
    Table(TableAct, TableEntry),
}

// ---------------------------------------------------------------- the path prompt

/// Why a path inside Kura's data folder is refused.
pub const DATA_FOLDER: &str = "That folder is Kura's data folder; pick another place";

/// A one-line path field: `~` is the home directory, Tab completes, and a file that exists is
/// not replaced until the question it raises is answered with `y`.
#[derive(Clone)]
pub struct PathPrompt {
    pub le: LineEdit,
    /// True for a file about to be written, false for one about to be read.
    pub write: bool,
    /// Names the last Tab found when several fit.
    pub cands: Vec<String>,
    /// The file exists and its replacing is being asked.
    pub ask: Option<PathBuf>,
    pub error: Option<String>,
    /// A folder nothing may be written into (Kura's own data folder).
    pub forbid: Option<PathBuf>,
    focused: bool,
}

impl PathPrompt {
    pub fn new(text: &str, write: bool) -> Self {
        PathPrompt { le: LineEdit::new(text), write, cands: Vec::new(), ask: None, error: None, forbid: None, focused: false }
    }

    pub fn set_focus(&mut self, on: bool) {
        self.focused = on;
        self.le.set_focus(on);
    }

    pub fn text(&self) -> String {
        self.le.text()
    }

    pub fn set_text(&mut self, text: &str) {
        self.le = LineEdit::new(text);
        self.le.set_focus(self.focused);
    }

    fn reset(&mut self) {
        self.cands.clear();
        self.ask = None;
        self.error = None;
    }

    /// A key for the field. Tab completes; Enter, Esc and vertical moves are the dialog's.
    pub fn key(&mut self, k: KeyEvent, home: Option<&Path>) {
        if k.code == KeyCode::Tab {
            let (text, cands) = complete(&self.text(), home);
            let changed = text != self.text();
            self.reset();
            if changed {
                self.set_text(&text);
            }
            self.cands = cands;
            return;
        }
        if self.le.key(k) {
            self.reset();
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.reset();
        self.le.paste(text);
    }

    /// Enter: the path to use now, or None after raising a question or an error to show.
    pub fn accept(&mut self, home: Option<&Path>) -> Option<PathBuf> {
        self.reset();
        let text = self.text();
        let text = text.trim();
        if text.is_empty() {
            self.error = Some("Type the path of a file".into());
            return None;
        }
        let path = expand_tilde(text, home);
        if path.is_dir() {
            self.error = Some("That is a folder; add a file name".to_string());
            return None;
        }
        if self.write {
            let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            if !parent.is_dir() {
                self.error = Some(format!("The folder does not exist: {}", parent.display()));
                return None;
            }
            if self.forbid.as_deref().is_some_and(|d| inside_dir(d, &path)) {
                self.error = Some(DATA_FOLDER.into());
                return None;
            }
            if path.exists() {
                self.ask = Some(path);
                return None;
            }
        } else if !path.exists() {
            self.error = Some(format!("No such file: {}", path.display()));
            return None;
        }
        Some(path)
    }

    /// The answer to the replace question: the path on yes.
    pub fn answer(&mut self, yes: bool) -> Option<PathBuf> {
        let path = self.ask.take();
        if yes {
            path
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------- layout

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Plain,
    Dim,
    Head,
    Err,
    Warn,
}

#[derive(Clone, Debug)]
pub enum Item {
    Text(String, Tone),
    Selector { label: &'static str, text: String },
    Check { text: String, on: bool },
    /// A line of text the dialog edits; `which` says whose (the path, or the new table's name).
    Edit { label: &'static str },
    List { text: String, on: bool, cur: bool },
    /// A line of a list to pick from, without a check box.
    Row { text: String, cur: bool },
}

pub struct FRow {
    pub rect: Rect,
    pub item: Item,
    /// The form field a click on the row focuses.
    pub field: Option<usize>,
}

pub struct FileView {
    pub outer: Rect,
    pub title: String,
    pub rows: Vec<FRow>,
    pub buttons: Vec<Placed<DlgBtn>>,
    /// Width of the labels in front of the fields.
    pub label_w: u16,
}

pub(super) type Items = Vec<(Item, Option<usize>)>;

/// Place the items in a centered box with the buttons under them. `room` was what the builder
/// was allowed, so the items fit; the box is only as tall as they are.
pub(super) fn layout(size: Rect, title: String, items: Items, buttons_spec: &[(&str, DlgBtn)]) -> FileView {
    let w = size.width.saturating_sub(2).clamp(20, 76);
    let outer = centered(size, w, items.len() as u16 + 3);
    let x = outer.x + 2;
    let iw = outer.width.saturating_sub(4);
    let rows = items.into_iter().enumerate().map(|(i, (item, field))| FRow { rect: Rect::new(x, outer.y + 1 + i as u16, iw, 1), item, field }).collect();
    let buttons = buttons(x, outer.y + outer.height.saturating_sub(2), outer.x + outer.width, buttons_spec);
    FileView { outer, title, rows, buttons, label_w: 10 }
}

/// Most item rows a box can hold on a screen this tall.
pub(super) fn room(size: Rect) -> usize {
    size.height.saturating_sub(3) as usize
}

pub(super) fn inner_w(size: Rect) -> usize {
    size.width.saturating_sub(2).clamp(20, 76).saturating_sub(4) as usize
}

pub(super) fn texts(lines: Vec<String>, tone: Tone, w: usize) -> Items {
    wrap(&lines, w).into_iter().map(|l| (Item::Text(l, tone), None)).collect()
}

/// Groups of items in the order they are drawn, each with a priority; the lowest-priority groups
/// are dropped until the rest fit in `room` rows.
pub(super) fn fit_groups(mut groups: Vec<(u8, Items)>, room: usize) -> Items {
    while groups.iter().map(|g| g.1.len()).sum::<usize>() > room {
        match groups.iter().enumerate().filter(|(_, g)| g.0 < 255).min_by_key(|(_, g)| g.0).map(|(i, _)| i) {
            Some(i) => {
                groups.remove(i);
            }
            None => break,
        }
    }
    groups.into_iter().flat_map(|g| g.1).collect()
}

/// What the path field shows under it: the replace question, an error, or the names Tab found.
fn prompt_note(p: &PathPrompt, w: usize) -> (Item, Option<usize>) {
    if let Some(path) = &p.ask {
        let shown = path.display().to_string();
        let full = format!("{shown} exists. Replace it?  y = replace · n = back");
        // When the whole question does not fit, the end of the file name still comes first.
        let text = if width(&full) <= w {
            full
        } else {
            let tail = "  y = replace · n = back";
            format!("{}{tail}", truncate_left(&shown, w.saturating_sub(width(tail))))
        };
        return (Item::Text(truncate(&text, w), Tone::Warn), None);
    }
    if let Some(e) = &p.error {
        return (Item::Text(truncate(&one_line(e), w), Tone::Err), None);
    }
    if !p.cands.is_empty() {
        return (Item::Text(truncate(&p.cands.join("  "), w), Tone::Dim), None);
    }
    (Item::Text(String::new(), Tone::Dim), None)
}

pub(super) fn step(focus: usize, n: usize, d: isize) -> usize {
    (focus as isize + d).rem_euclid(n.max(1) as isize) as usize
}

pub(super) fn toggled(k: &KeyEvent) -> bool {
    matches!(k.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right)
}

pub(super) fn plain(k: &KeyEvent) -> bool {
    !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

// ---------------------------------------------------------------- export

#[derive(Clone)]
pub struct ExportDlg {
    pub source: ExportSource,
    pub fmt: Format,
    pub prompt: PathPrompt,
    pub focus: usize,
    /// Lines saying what is exported.
    pub scope: Vec<String>,
    dir: PathBuf,
    stem: String,
    home: Option<PathBuf>,
}

impl ExportDlg {
    pub fn new(source: ExportSource, stem: &str, scope: Vec<String>, dir: PathBuf, home: Option<PathBuf>) -> Self {
        let stem = file_stem(stem);
        let text = tilde_path(&dir.join(format!("{stem}.csv")), home.as_deref());
        let mut d = ExportDlg { source, fmt: Format::Csv, prompt: PathPrompt::new(&text, true), focus: 1, scope, dir, stem, home };
        d.sync();
        d
    }

    fn default_text(&self, fmt: Format) -> String {
        tilde_path(&self.dir.join(format!("{}.{}", self.stem, fmt.ext())), self.home.as_deref())
    }

    fn sync(&mut self) {
        self.prompt.set_focus(self.focus == 1);
    }

    fn set_format(&mut self, fmt: Format) {
        // A path the user has not touched follows the format.
        if self.prompt.text() == self.default_text(self.fmt) {
            let t = self.default_text(fmt);
            self.prompt.set_text(&t);
        }
        self.fmt = fmt;
        self.prompt.reset();
    }

    fn submit(&mut self) -> Out {
        match self.prompt.accept(self.home.as_deref()) {
            Some(path) => Out::Export { source: self.source.clone(), fmt: self.fmt, path },
            None => Out::Stay,
        }
    }

    fn key(&mut self, k: KeyEvent) -> Out {
        if self.prompt.ask.is_some() {
            return match k.code {
                KeyCode::Char('y') => self.prompt.answer(true).map_or(Out::Stay, |path| Out::Export { source: self.source.clone(), fmt: self.fmt, path }),
                KeyCode::Char('n') | KeyCode::Esc | KeyCode::Enter => {
                    self.prompt.answer(false);
                    Out::Stay
                }
                _ => Out::Stay,
            };
        }
        match k.code {
            KeyCode::Esc => return Out::Close,
            KeyCode::Enter => return self.submit(),
            KeyCode::Up | KeyCode::BackTab => self.focus = step(self.focus, 2, -1),
            KeyCode::Down => self.focus = step(self.focus, 2, 1),
            KeyCode::Tab if self.focus == 0 => self.focus = 1,
            _ if self.focus == 0 => {
                if toggled(&k) {
                    self.set_format(if self.fmt == Format::Csv { Format::Json } else { Format::Csv });
                }
            }
            _ => self.prompt.key(k, self.home.as_deref()),
        }
        self.sync();
        Out::Stay
    }

    fn view(&self, size: Rect) -> FileView {
        let w = inner_w(size);
        let choose = Item::Selector { label: "Format", text: format!("‹ {} ›", if self.fmt == Format::Csv { "CSV" } else { "JSON" }) };
        let groups = vec![
            (3, texts(self.scope.clone(), Tone::Dim, w)),
            (255, vec![(choose, Some(0))]),
            (255, vec![(Item::Edit { label: "Save to" }, Some(1))]),
            (254, vec![prompt_note(&self.prompt, w)]),
            (1, texts(vec!["Tab completes the path · ↑↓ move · Enter saves · Esc cancels".into()], Tone::Dim, w)),
        ];
        let ask = self.prompt.ask.is_some();
        let title = match self.source {
            ExportSource::Table { .. } => "Export table",
            ExportSource::Rows { .. } => "Export result",
        };
        layout(size, title.into(), fit_groups(groups, room(size)), &[(if ask { "Replace" } else { "Export" }, DlgBtn::Yes), (if ask { "Back" } else { "Cancel" }, DlgBtn::No)])
    }

    fn click_field(&mut self, field: usize) -> Out {
        self.focus = field;
        if field == 0 {
            self.set_format(if self.fmt == Format::Csv { Format::Json } else { Format::Csv });
        }
        self.sync();
        Out::Stay
    }

    fn click_button(&mut self, b: DlgBtn) -> Out {
        match (b, self.prompt.ask.is_some()) {
            (DlgBtn::Yes, true) => self.prompt.answer(true).map_or(Out::Stay, |path| Out::Export { source: self.source.clone(), fmt: self.fmt, path }),
            (DlgBtn::Yes, false) => self.submit(),
            (_, true) => {
                self.prompt.answer(false);
                Out::Stay
            }
            _ => Out::Close,
        }
    }
}

// ---------------------------------------------------------------- backup

#[derive(Clone)]
pub struct BackupDlg {
    pub tables: Vec<TableEntry>,
    pub checked: Vec<bool>,
    /// The list cursor: 0 is the "all" row, then the tables.
    pub cur: usize,
    pub scroll: usize,
    pub structure: bool,
    pub data: bool,
    pub drop: bool,
    pub prompt: PathPrompt,
    /// 0 the list, 1-3 the check boxes, 4 the path.
    pub focus: usize,
    pub msg: Option<String>,
    home: Option<PathBuf>,
}

/// Item rows besides the table list: three check boxes, the path, its note and the hint.
const BACKUP_FIXED: usize = 6;

impl BackupDlg {
    pub fn new(tables: Vec<TableEntry>, stem: &str, stamp: &str, dir: &Path, home: Option<PathBuf>) -> Self {
        let text = tilde_path(&dir.join(format!("{}-{stamp}.sql", file_stem(stem))), home.as_deref());
        let mut d = BackupDlg {
            checked: vec![true; tables.len()],
            tables,
            cur: 0,
            scroll: 0,
            structure: true,
            data: true,
            drop: false,
            prompt: PathPrompt::new(&text, true),
            focus: 4,
            msg: None,
            home,
        };
        d.sync();
        d
    }

    fn sync(&mut self) {
        self.prompt.set_focus(self.focus == 4);
    }

    fn all(&self) -> bool {
        self.checked.iter().all(|c| *c)
    }

    fn list_h(&self, size: Rect) -> usize {
        room(size).saturating_sub(BACKUP_FIXED).clamp(1, self.tables.len() + 1)
    }

    fn fit_scroll(&mut self, h: usize) {
        if self.cur < self.scroll {
            self.scroll = self.cur;
        } else if self.cur >= self.scroll + h {
            self.scroll = self.cur + 1 - h;
        }
    }

    fn toggle_cur(&mut self) {
        if self.cur == 0 {
            let to = !self.all();
            self.checked.iter_mut().for_each(|c| *c = to);
        } else if let Some(c) = self.checked.get_mut(self.cur - 1) {
            *c = !*c;
        }
    }

    pub fn opts(&self) -> BackupOpts {
        // Every table ticked is the same as none named: the whole database.
        let names = if self.all() { Vec::new() } else { self.tables.iter().zip(&self.checked).filter(|(_, c)| **c).map(|(t, _)| t.name.clone()).collect() };
        BackupOpts { names, structure: self.structure, data: self.data, drop: self.drop }
    }

    fn submit(&mut self) -> Out {
        if !self.checked.iter().any(|c| *c) {
            self.msg = Some("Tick at least one table".into());
            return Out::Stay;
        }
        if !self.structure && !self.data {
            self.msg = Some("Tick structure, data or both".into());
            return Out::Stay;
        }
        self.msg = None;
        match self.prompt.accept(self.home.as_deref()) {
            Some(path) => Out::Backup { opts: self.opts(), path },
            None => Out::Stay,
        }
    }

    fn key(&mut self, k: KeyEvent, size: Rect) -> Out {
        if self.prompt.ask.is_some() {
            return match k.code {
                KeyCode::Char('y') => self.prompt.answer(true).map_or(Out::Stay, |path| Out::Backup { opts: self.opts(), path }),
                KeyCode::Char('n') | KeyCode::Esc | KeyCode::Enter => {
                    self.prompt.answer(false);
                    Out::Stay
                }
                _ => Out::Stay,
            };
        }
        self.msg = None;
        let h = self.list_h(size);
        let last = self.tables.len();
        match k.code {
            KeyCode::Esc => return Out::Close,
            KeyCode::Enter => return self.submit(),
            KeyCode::BackTab => self.focus = step(self.focus, 5, -1),
            KeyCode::Tab if self.focus != 4 => self.focus = step(self.focus, 5, 1),
            KeyCode::Up if self.focus == 0 => self.cur = self.cur.saturating_sub(1),
            KeyCode::Down if self.focus == 0 => self.cur = (self.cur + 1).min(last),
            KeyCode::PageUp if self.focus == 0 => self.cur = self.cur.saturating_sub(h.max(2) - 1),
            KeyCode::PageDown if self.focus == 0 => self.cur = (self.cur + h.max(2) - 1).min(last),
            KeyCode::Home if self.focus == 0 => self.cur = 0,
            KeyCode::End if self.focus == 0 => self.cur = last,
            KeyCode::Char(' ') if self.focus == 0 => self.toggle_cur(),
            KeyCode::Up => self.focus = step(self.focus, 5, -1),
            KeyCode::Down => self.focus = step(self.focus, 5, 1),
            _ if self.focus == 4 => self.prompt.key(k, self.home.as_deref()),
            _ if toggled(&k) => match self.focus {
                1 => self.structure = !self.structure,
                2 => self.data = !self.data,
                3 => self.drop = !self.drop,
                _ => {}
            },
            _ => {}
        }
        self.fit_scroll(h);
        self.sync();
        Out::Stay
    }

    fn view(&self, size: Rect) -> FileView {
        let w = inner_w(size);
        let h = self.list_h(size);
        let mut start = self.scroll.min((self.tables.len() + 1).saturating_sub(h));
        if self.cur < start {
            start = self.cur;
        } else if self.cur >= start + h {
            start = self.cur + 1 - h;
        }
        let list: Items = (start..(start + h).min(self.tables.len() + 1))
            .map(|i| {
                let (text, on) = if i == 0 { ("All tables and views".to_string(), self.all()) } else { (self.tables[i - 1].label(), self.checked[i - 1]) };
                (Item::List { text, on, cur: self.focus == 0 && i == self.cur }, Some(0))
            })
            .collect();
        let check = |text: &str, on: bool, f: usize| (Item::Check { text: text.into(), on }, Some(f));
        let note = match &self.msg {
            Some(m) => (Item::Text(m.clone(), Tone::Err), None),
            None => prompt_note(&self.prompt, w),
        };
        let groups = vec![
            (255, list),
            (255, vec![check("Structure (CREATE TABLE …)", self.structure, 1), check("Data (INSERT …)", self.data, 2), check("Add DROP before each CREATE", self.drop, 3)]),
            (255, vec![(Item::Edit { label: "Save to" }, Some(4))]),
            (254, vec![note]),
            (1, texts(vec!["↑↓ move · Space ticks · Tab next · Enter saves · Esc cancels".into()], Tone::Dim, w)),
        ];
        let ask = self.prompt.ask.is_some();
        layout(size, "Backup to a .sql file".into(), fit_groups(groups, room(size)), &[(if ask { "Replace" } else { "Backup" }, DlgBtn::Yes), (if ask { "Back" } else { "Cancel" }, DlgBtn::No)])
    }

    fn click_field(&mut self, field: usize, row: usize, size: Rect) -> Out {
        self.focus = field;
        match field {
            0 => {
                let h = self.list_h(size);
                let mut start = self.scroll.min((self.tables.len() + 1).saturating_sub(h));
                if self.cur < start {
                    start = self.cur;
                } else if self.cur >= start + h {
                    start = self.cur + 1 - h;
                }
                self.cur = (start + row).min(self.tables.len());
                self.toggle_cur();
                self.fit_scroll(h);
            }
            1 => self.structure = !self.structure,
            2 => self.data = !self.data,
            3 => self.drop = !self.drop,
            _ => {}
        }
        self.sync();
        Out::Stay
    }

    fn click_button(&mut self, b: DlgBtn) -> Out {
        match (b, self.prompt.ask.is_some()) {
            (DlgBtn::Yes, true) => self.prompt.answer(true).map_or(Out::Stay, |path| Out::Backup { opts: self.opts(), path }),
            (DlgBtn::Yes, false) => self.submit(),
            (_, true) => {
                self.prompt.answer(false);
                Out::Stay
            }
            _ => Out::Close,
        }
    }
}

// ---------------------------------------------------------------- import / restore: choose the file

#[derive(Clone)]
pub struct OpenDlg {
    pub purpose: ReadFor,
    pub prompt: PathPrompt,
    pub note: String,
    home: Option<PathBuf>,
}

impl OpenDlg {
    pub fn new(purpose: ReadFor, dir: &Path, note: &str, home: Option<PathBuf>) -> Self {
        // Start in the downloads folder: the path only needs its file name typed.
        let text = format!("{}/", tilde_path(dir, home.as_deref()).trim_end_matches('/'));
        let mut d = OpenDlg { purpose, prompt: PathPrompt::new(&text, false), note: note.into(), home };
        d.prompt.set_focus(true);
        d
    }

    fn key(&mut self, k: KeyEvent) -> Out {
        match k.code {
            KeyCode::Esc => Out::Close,
            KeyCode::Enter => match self.prompt.accept(self.home.as_deref()) {
                Some(path) => Out::Read { purpose: self.purpose, path },
                None => Out::Stay,
            },
            _ => {
                self.prompt.key(k, self.home.as_deref());
                Out::Stay
            }
        }
    }

    fn view(&self, size: Rect) -> FileView {
        let w = inner_w(size);
        let groups = vec![
            (2, texts(vec![self.note.clone()], Tone::Dim, w)),
            (255, vec![(Item::Edit { label: "File" }, Some(0))]),
            (254, vec![prompt_note(&self.prompt, w)]),
            (1, texts(vec!["Tab completes the path · Enter opens it · Esc cancels".into()], Tone::Dim, w)),
        ];
        let title = if self.purpose == ReadFor::Import { "Import a CSV file" } else { "Restore from a .sql file" };
        layout(size, title.into(), fit_groups(groups, room(size)), &[("Open", DlgBtn::Yes), ("Cancel", DlgBtn::No)])
    }

    fn click_button(&mut self, b: DlgBtn) -> Out {
        match b {
            DlgBtn::Yes => self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            _ => Out::Close,
        }
    }
}

// ---------------------------------------------------------------- import: the preview

#[derive(Clone)]
pub struct ImportDlg {
    pub file: String,
    pub csv: Arc<Csv>,
    /// The tables a CSV can go into (no views).
    pub targets: Vec<TableEntry>,
    /// 0 is a new table, then `targets`.
    pub sel: usize,
    pub name: LineEdit,
    pub empty_null: bool,
    pub focus: IField,
    /// Columns read so far, by table.
    pub cols: BTreeMap<String, Vec<String>>,
    /// The request for the columns of the chosen table that has not been answered.
    pub loading: Option<u64>,
    seq: u64,
    pub msg: Option<String>,
    /// MySQL commits CREATE TABLE at once; the dialog says so.
    pub mysql: bool,
    /// The schema a new table is created in.
    pub schema: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IField {
    Target,
    Name,
    Null,
}

fn delimiter_name(d: char) -> &'static str {
    match d {
        ',' => "comma",
        ';' => "semicolon",
        '\t' => "tab",
        '|' => "pipe",
        _ => "custom",
    }
}

impl ImportDlg {
    pub fn new(file: &str, csv: Arc<Csv>, tables: &[TableEntry], current: Option<&TableEntry>, mysql: bool) -> Self {
        let targets: Vec<TableEntry> = tables.iter().filter(|t| t.kind != "view").cloned().collect();
        let sel = current.and_then(|c| targets.iter().position(|t| t == c)).map_or(0, |i| i + 1);
        let stem = Path::new(file).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        let name: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect();
        // A new table goes where the others are: the schema of the first table that has one.
        let schema = tables.iter().find(|t| !t.schema.is_empty()).map(|t| t.schema.clone()).unwrap_or_default();
        let mut d = ImportDlg {
            file: file.into(),
            csv,
            targets,
            sel,
            name: LineEdit::new(&name),
            empty_null: false,
            focus: IField::Target,
            cols: BTreeMap::new(),
            loading: None,
            seq: 0,
            msg: None,
            mysql,
            schema,
        };
        d.sync();
        d
    }

    pub fn target(&self) -> Option<&TableEntry> {
        self.sel.checked_sub(1).and_then(|i| self.targets.get(i))
    }

    fn fields(&self) -> Vec<IField> {
        if self.sel == 0 {
            vec![IField::Target, IField::Name, IField::Null]
        } else {
            vec![IField::Target, IField::Null]
        }
    }

    fn sync(&mut self) {
        self.name.set_focus(self.focus == IField::Name);
    }

    /// The columns of the chosen table, asked for unless they are already here or on their way.
    pub fn need_columns(&mut self) -> Option<Out> {
        let t = self.target()?.clone();
        if self.cols.contains_key(&t.label()) {
            self.loading = None;
            return None;
        }
        self.seq += 1;
        self.loading = Some(self.seq);
        Some(Out::Structure { entry: t, seq: self.seq })
    }

    /// The answer to a request for columns. Answers to an earlier choice are dropped.
    pub fn on_columns(&mut self, seq: u64, table: &str, res: Result<Vec<String>, String>) {
        match res {
            Ok(c) => {
                self.cols.insert(table.to_string(), c);
                if self.loading == Some(seq) {
                    self.loading = None;
                }
            }
            Err(e) => {
                if self.loading == Some(seq) {
                    self.loading = None;
                    self.msg = Some(e);
                }
            }
        }
    }

    fn pick(&mut self, d: isize) -> Out {
        let n = self.targets.len() as isize + 1;
        self.sel = (self.sel as isize + d).clamp(0, n - 1) as usize;
        self.msg = None;
        if !self.fields().contains(&self.focus) {
            self.focus = IField::Target;
        }
        self.sync();
        self.need_columns().unwrap_or(Out::Stay)
    }

    fn plan(&self) -> Result<ImportPlan, String> {
        match self.target() {
            None => plan_import(&self.csv.header, None),
            Some(t) => match self.cols.get(&t.label()) {
                Some(c) => plan_import(&self.csv.header, Some(c)),
                None => Err("Still reading the columns of the table".into()),
            },
        }
    }

    fn submit(&mut self) -> Out {
        let (table, schema, create) = match self.target() {
            Some(t) => (t.name.clone(), t.schema.clone(), false),
            None => (self.name.text().trim().to_string(), self.schema.clone(), true),
        };
        if table.is_empty() {
            self.msg = Some("Type a name for the new table".into());
            return Out::Stay;
        }
        if self.csv.rows.is_empty() && !create {
            self.msg = Some("The file has no data rows".into());
            return Out::Stay;
        }
        if let Err(e) = self.plan() {
            self.msg = Some(e);
            return Out::Stay;
        }
        let table_cols = self.target().and_then(|t| self.cols.get(&t.label()).cloned());
        // The dialog closes with this answer, so the cells are taken out of the file rather than copied.
        let empty = Arc::new(Csv { delim: self.csv.delim, header: Vec::new(), rows: Vec::new() });
        let csv = Arc::try_unwrap(std::mem::replace(&mut self.csv, empty)).unwrap_or_else(|a| Csv { delim: a.delim, header: a.header.clone(), rows: a.rows.clone() });
        match ImportReq::build(csv, table, schema, create, self.empty_null, table_cols.as_deref()) {
            Ok(req) => Out::Import(Arc::new(req)),
            Err(e) => {
                self.msg = Some(e);
                Out::Stay
            }
        }
    }

    fn key(&mut self, k: KeyEvent) -> Out {
        let fields = self.fields();
        let at = fields.iter().position(|f| *f == self.focus).unwrap_or(0);
        let mv = |d: isize| fields[step(at, fields.len(), d)];
        match k.code {
            KeyCode::Esc => return Out::Close,
            // The preview opens on its own, so Enter only moves on: a second Enter pressed for
            // the path prompt must not import. Ctrl+S or the button does.
            KeyCode::Char('s') if !plain(&k) => return self.submit(),
            KeyCode::Up | KeyCode::BackTab => self.focus = mv(-1),
            KeyCode::Down | KeyCode::Tab | KeyCode::Enter => self.focus = mv(1),
            _ => match self.focus {
                IField::Target => {
                    let d = match k.code {
                        KeyCode::Left => -1,
                        KeyCode::Right | KeyCode::Char(' ') => 1,
                        KeyCode::PageUp => -10,
                        KeyCode::PageDown => 10,
                        KeyCode::Home => -(self.targets.len() as isize + 1),
                        KeyCode::End => self.targets.len() as isize + 1,
                        _ => 0,
                    };
                    if d != 0 {
                        return self.pick(d);
                    }
                }
                IField::Name => {
                    if self.name.key(k) {
                        self.msg = None;
                    }
                }
                IField::Null => {
                    if toggled(&k) && plain(&k) {
                        self.empty_null = !self.empty_null;
                    }
                }
            },
        }
        self.sync();
        Out::Stay
    }

    fn view(&self, size: Rect) -> FileView {
        let w = inner_w(size);
        let csv = &self.csv;
        let cell = |r: &[String]| truncate(&one_line(&r.join(" | ")), w);
        let sample = if size.height >= 24 { 3 } else { 1 };
        let mut preview: Items = vec![(Item::Text(cell(&csv.header), Tone::Head), None)];
        preview.extend(csv.rows.iter().take(sample).map(|r| (Item::Text(cell(r), Tone::Plain), None)));
        let info = format!("{} delimiter · {} column{} · {} row{}", delimiter_name(csv.delim), csv.header.len(), if csv.header.len() == 1 { "" } else { "s" }, csv.rows.len(), if csv.rows.len() == 1 { "" } else { "s" });
        let into = match self.target() {
            None => "new table".to_string(),
            Some(t) => t.label(),
        };
        let mut chosen: Items = vec![(Item::Selector { label: "Into", text: format!("‹ {into} ›") }, Some(0))];
        if self.sel == 0 {
            chosen.push((Item::Edit { label: "Name" }, Some(1)));
        }
        chosen.push((Item::Check { text: "Empty cells are NULL (otherwise empty text)".into(), on: self.empty_null }, Some(2)));
        let result = match (&self.msg, self.target()) {
            (Some(m), _) => (Item::Text(truncate(&one_line(m), w), Tone::Err), None),
            (None, None) => (Item::Text(truncate(&format!("Creates a table with {} TEXT column(s) named by the first row", csv.header.len()), w), Tone::Dim), None),
            (None, Some(_)) if self.loading.is_some() => (Item::Text("Reading the columns of the table…".into(), Tone::Dim), None),
            (None, Some(_)) => match self.plan() {
                Ok(p) if p.skipped.is_empty() => (Item::Text(truncate(&format!("Matches {} column(s): {}", p.columns.len(), p.columns.join(", ")), w), Tone::Dim), None),
                Ok(p) => (Item::Text(truncate(&format!("Matches {} · skips {}", p.columns.join(", "), p.skipped.join(", ")), w), Tone::Warn), None),
                Err(e) => (Item::Text(truncate(&e, w), Tone::Err), None),
            },
        };
        let note = if self.mysql { "MySQL saves CREATE at once; rows are one transaction. ↑↓ move · ←→ change · Ctrl+S imports" } else { "Columns match by name; rows are one transaction. ↑↓ move · ←→ change · Ctrl+S imports" };
        let groups = vec![
            (1, vec![(Item::Text(truncate_left(&self.file, w), Tone::Head), None)]),
            (4, vec![(Item::Text(info, Tone::Dim), None)]),
            (3, preview),
            (255, chosen),
            (254, vec![result]),
            (2, texts(vec![note.into()], Tone::Dim, w)),
        ];
        layout(size, "Import CSV".into(), fit_groups(groups, room(size)), &[("Import ^S", DlgBtn::Yes), ("Cancel", DlgBtn::No)])
    }

    fn click_field(&mut self, field: usize) -> Out {
        let f = match field {
            0 => IField::Target,
            1 => IField::Name,
            _ => IField::Null,
        };
        self.focus = f;
        self.sync();
        match f {
            IField::Target => self.pick(1),
            IField::Null => {
                self.empty_null = !self.empty_null;
                Out::Stay
            }
            IField::Name => Out::Stay,
        }
    }
}

// ---------------------------------------------------------------- restore: the question

/// What a restore is about to run. It opens on its own once the file is read, so only `y` or a
/// click runs it: an Enter meant for the path prompt must not.
#[derive(Clone)]
pub struct RestoreDlg {
    pub file: String,
    pub conn: String,
    pub sql: Arc<String>,
    pub count: usize,
    pub head: Vec<String>,
    pub mysql: bool,
    /// Set when the backup was made from another kind of database.
    pub warn: Option<String>,
}

impl RestoreDlg {
    fn key(&self, k: KeyEvent) -> Out {
        match k.code {
            KeyCode::Char('y') => Out::Restore(self.sql.clone()),
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => Out::Close,
            _ => Out::Stay,
        }
    }

    fn view(&self, size: Rect) -> FileView {
        let w = inner_w(size);
        let note = if self.mysql {
            MYSQL_DDL_NOTE
        } else {
            "Every statement runs in one transaction: all or nothing."
        };
        let first: Vec<String> = self.head.iter().map(|s| format!("  {}", truncate(&one_line(s), w.saturating_sub(2)))).collect();
        let groups = vec![
            (255, texts(vec![format!("Run {} statement{} from {} on {}?", self.count, if self.count == 1 { "" } else { "s" }, self.file, self.conn)], Tone::Head, w)),
            (2, first.into_iter().map(|l| (Item::Text(l, Tone::Plain), None)).collect()),
            (254, texts(self.warn.iter().cloned().collect(), Tone::Warn, w)),
            (3, texts(vec![note.into()], Tone::Dim, w)),
            (1, texts(vec!["y or click Restore runs it · Esc cancels".into()], Tone::Dim, w)),
        ];
        layout(size, "Restore".into(), fit_groups(groups, room(size)), &[("Restore", DlgBtn::Yes), ("Cancel", DlgBtn::No)])
    }
}

// ---------------------------------------------------------------- the dialog

#[derive(Clone)]
pub enum FileDlg {
    Export(Box<ExportDlg>),
    Backup(Box<BackupDlg>),
    Open(Box<OpenDlg>),
    Import(Box<ImportDlg>),
    Restore(Box<RestoreDlg>),
    Sync(Box<SyncDlg>),
    Form(Box<FormDlg>),
    NewTable(Box<NewTableDlg>),
    Menu(Box<MenuDlg>),
}

impl PartialEq for FileDlg {
    fn eq(&self, o: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(o) && self.edit_text() == o.edit_text()
    }
}

impl std::fmt::Debug for FileDlg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FileDlg({:?})", self.edit_text())
    }
}

impl FileDlg {
    /// The text of the field the dialog edits, which is what tells two of them apart.
    pub fn edit_text(&self) -> String {
        match self {
            FileDlg::Export(d) => d.prompt.text(),
            FileDlg::Backup(d) => d.prompt.text(),
            FileDlg::Open(d) => d.prompt.text(),
            FileDlg::Import(d) => d.name.text(),
            FileDlg::Restore(d) => d.file.clone(),
            FileDlg::Sync(d) => format!("{}>{}", d.source_name, d.target().map(|t| t.conn.name.as_str()).unwrap_or("")),
            FileDlg::Form(d) => d.editor(Some(0)).map(|e| e.text()).unwrap_or_default(),
            FileDlg::NewTable(d) => d.editor(Some(0)).map(|e| e.text()).unwrap_or_default(),
            FileDlg::Menu(d) => d.entry.label(),
        }
    }

    pub fn view(&self, size: Rect) -> FileView {
        match self {
            FileDlg::Export(d) => d.view(size),
            FileDlg::Backup(d) => d.view(size),
            FileDlg::Open(d) => d.view(size),
            FileDlg::Import(d) => d.view(size),
            FileDlg::Restore(d) => d.view(size),
            FileDlg::Sync(d) => d.view(size),
            FileDlg::Form(d) => d.view(size),
            FileDlg::NewTable(d) => d.view(size),
            FileDlg::Menu(d) => d.view(size),
        }
    }

    /// Which form field has the focus (the index the view's rows carry).
    pub fn focus(&self) -> usize {
        match self {
            FileDlg::Export(d) => d.focus,
            FileDlg::Backup(d) => d.focus,
            FileDlg::Open(_) | FileDlg::Restore(_) => 0,
            FileDlg::Import(d) => match d.focus {
                IField::Target => 0,
                IField::Name => 1,
                IField::Null => 2,
            },
            FileDlg::Sync(d) => d.focus,
            FileDlg::Form(d) => d.focus,
            FileDlg::NewTable(d) => d.focus,
            FileDlg::Menu(_) => 0,
        }
    }

    /// The path field when the view's `Edit` row belongs to the path.
    pub fn prompt(&self) -> Option<&PathPrompt> {
        match self {
            FileDlg::Export(d) => Some(&d.prompt),
            FileDlg::Backup(d) => Some(&d.prompt),
            FileDlg::Open(d) => Some(&d.prompt),
            FileDlg::Import(_) | FileDlg::Restore(_) | FileDlg::Sync(_) | FileDlg::Form(_) | FileDlg::NewTable(_) | FileDlg::Menu(_) => None,
        }
    }

    /// The line the `Edit` row of form field `field` shows.
    pub fn editor(&self, field: Option<usize>) -> Option<&LineEdit> {
        match self {
            FileDlg::Export(d) => Some(&d.prompt.le),
            FileDlg::Backup(d) => Some(&d.prompt.le),
            FileDlg::Open(d) => Some(&d.prompt.le),
            FileDlg::Import(d) => Some(&d.name),
            FileDlg::Restore(_) | FileDlg::Sync(_) | FileDlg::Menu(_) => None,
            FileDlg::Form(d) => d.editor(field),
            FileDlg::NewTable(d) => d.editor(field),
        }
    }

    /// The id of the request this dialog waits for (a SQL preview), if it waits for one.
    pub fn awaiting(&self) -> Option<u64> {
        match self {
            FileDlg::Sync(d) => d.awaiting,
            FileDlg::Form(d) => d.awaiting,
            FileDlg::NewTable(d) => d.awaiting,
            _ => None,
        }
    }

    /// Mark the dialog as waiting for request `id`, or as no longer waiting.
    pub fn set_awaiting(&mut self, id: Option<u64>) {
        match self {
            FileDlg::Sync(d) => d.awaiting = id,
            FileDlg::Form(d) => d.awaiting = id,
            FileDlg::NewTable(d) => d.awaiting = id,
            _ => {}
        }
    }

    /// Show why the request failed, in the dialog that sent it.
    pub fn set_error(&mut self, msg: String) {
        match self {
            FileDlg::Sync(d) => d.msg = Some(msg),
            FileDlg::Form(d) => d.msg = Some(msg),
            FileDlg::NewTable(d) => d.msg = Some(msg),
            _ => {}
        }
    }

    pub fn key(&mut self, k: KeyEvent, size: Rect) -> Out {
        match self {
            FileDlg::Export(d) => d.key(k),
            FileDlg::Backup(d) => d.key(k, size),
            FileDlg::Open(d) => d.key(k),
            FileDlg::Import(d) => d.key(k),
            FileDlg::Restore(d) => d.key(k),
            FileDlg::Sync(d) => d.key(k, size),
            FileDlg::Form(d) => d.key(k),
            FileDlg::NewTable(d) => d.key(k, size),
            FileDlg::Menu(d) => d.key(k),
        }
    }

    pub fn paste(&mut self, text: &str) {
        match self {
            FileDlg::Export(d) if d.focus == 1 => d.prompt.paste(text),
            FileDlg::Backup(d) if d.focus == 4 => d.prompt.paste(text),
            FileDlg::Open(d) => d.prompt.paste(text),
            FileDlg::Import(d) if d.focus == IField::Name => d.name.paste(text),
            FileDlg::Form(d) => d.paste(text),
            FileDlg::NewTable(d) => d.paste(text),
            _ => {}
        }
    }

    pub fn click(&mut self, x: u16, y: u16, size: Rect) -> Out {
        let v = self.view(size);
        if let Some(b) = hit(&v.buttons, x, y) {
            return match self {
                FileDlg::Export(d) => d.click_button(b),
                FileDlg::Backup(d) => d.click_button(b),
                FileDlg::Open(d) => d.click_button(b),
                FileDlg::Import(d) if b == DlgBtn::Yes => d.submit(),
                FileDlg::Restore(d) if b == DlgBtn::Yes => Out::Restore(d.sql.clone()),
                FileDlg::Import(_) | FileDlg::Restore(_) => Out::Close,
                FileDlg::Sync(d) => d.click_button(b),
                FileDlg::Form(d) => d.click_button(b),
                FileDlg::NewTable(d) => d.click_button(b),
                FileDlg::Menu(d) => d.click_button(b),
            };
        }
        if self.asking() {
            return Out::Stay;
        }
        let Some((i, row)) = v.rows.iter().enumerate().find(|(_, r)| contains(r.rect, x, y)) else { return Out::Stay };
        let Some(field) = row.field else { return Out::Stay };
        // The row of a list that was clicked, counted from its first visible row.
        let in_list = v.rows[..i].iter().rev().take_while(|r| r.field == Some(field)).count();
        match self {
            FileDlg::Export(d) => d.click_field(field),
            FileDlg::Backup(d) => d.click_field(field, in_list, size),
            FileDlg::Open(_) | FileDlg::Restore(_) => Out::Stay,
            FileDlg::Import(d) => d.click_field(field),
            FileDlg::Sync(d) => d.click_field(field, in_list, size),
            FileDlg::Form(d) => d.click_field(field),
            FileDlg::NewTable(d) => d.click_field(field, in_list, size),
            FileDlg::Menu(d) => d.click_field(in_list),
        }
    }

    /// True while the dialog asks whether to replace a file.
    pub fn asking(&self) -> bool {
        self.prompt().is_some_and(|p| p.ask.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(path: &str, w: usize) -> String {
        let mut p = PathPrompt::new("", true);
        p.ask = Some(PathBuf::from(path));
        match prompt_note(&p, w).0 {
            Item::Text(t, _) => t,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_replace_question_reads_whole_when_it_fits_and_keeps_the_file_name_end_when_not() {
        assert_eq!(note("/tmp/a.csv", 70), "/tmp/a.csv exists. Replace it?  y = replace · n = back");
        let narrow = note("/home/someone/Downloads/customers.csv", 36);
        assert!(width(&narrow) <= 36 && narrow.ends_with("  y = replace · n = back"), "{narrow}");
        assert!(narrow.starts_with('…') && narrow.contains("ers.csv"), "{narrow}");
    }
}
