//! The dialogs of sync and structure editing: the sync form, the small forms that add, alter
//! or rename a column or a table, the new-table form and the table menu. Like the file
//! dialogs they turn keys and clicks into an `Out` and never touch the database; the preview
//! of the SQL and its confirmation are the app's.

use super::app::DlgBtn;
use super::filedlg::{fit_groups, inner_w, layout, plain, room, step, texts, toggled, FileView, Item, Items, Out, Tone};
use super::model::*;
use super::widgets::*;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use std::sync::Arc;

/// Said wherever structure may be saved at once on MySQL (a CREATE or DROP cannot be rolled back).
pub const MYSQL_DDL_NOTE: &str = "MySQL saves structure changes (CREATE, DROP) at once, so if this fails part-way, tables it created or dropped stay that way. Row changes are rolled back.";

/// What the table menu can do with the table of the open tab.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TableAct {
    Rename,
    Truncate,
    Drop,
}

/// The type a new column starts with, as the web does.
pub fn default_type(driver: &str) -> &'static str {
    match driver {
        "postgres" => "text",
        "mysql" => "VARCHAR(255)",
        _ => "TEXT",
    }
}

fn type_hint(driver: &str) -> &'static str {
    match driver {
        "postgres" => "Types: integer, bigint, serial, numeric(10,2), boolean, text, varchar(255), date, timestamp, uuid, jsonb",
        "mysql" => "Types: INT, BIGINT, DECIMAL(10,2), VARCHAR(255), TEXT, DATE, DATETIME, TIMESTAMP, JSON, BLOB",
        _ => "Types: INTEGER, REAL, NUMERIC, TEXT, BLOB",
    }
}

/// The first row of the list that shows when `cur` must be visible in `h` rows.
fn list_start(scroll: usize, cur: usize, h: usize, n: usize) -> usize {
    let mut start = scroll.min(n.saturating_sub(h));
    if cur < start {
        start = cur;
    } else if cur >= start + h {
        start = cur + 1 - h;
    }
    start
}

// ---------------------------------------------------------------- sync

#[derive(Clone)]
pub struct SyncDlg {
    pub source_id: String,
    pub source_name: String,
    /// Every saved connection but the source.
    pub targets: Vec<ConnItem>,
    pub tsel: usize,
    pub tables: Vec<TableEntry>,
    pub checked: Vec<bool>,
    /// The list cursor: 0 is the "all" row, then the tables.
    pub cur: usize,
    pub scroll: usize,
    pub structure: bool,
    pub data: bool,
    pub drop: bool,
    /// 0 the target, 1 the list, 2-4 the check boxes.
    pub focus: usize,
    pub msg: Option<String>,
    /// The id of the preview in flight (the dialog waits for it).
    pub awaiting: Option<u64>,
}

/// Item rows besides the table list: source, target, its Safe Mode, three check boxes, the
/// MySQL note, the message and the hint.
const SYNC_FIXED: usize = 10;

impl SyncDlg {
    pub fn new(source: &ConnItem, targets: Vec<ConnItem>, tables: Vec<TableEntry>) -> Self {
        SyncDlg {
            source_id: source.conn.id.clone(),
            source_name: source.conn.name.clone(),
            targets,
            tsel: 0,
            checked: vec![true; tables.len()],
            tables,
            cur: 0,
            scroll: 0,
            structure: true,
            data: true,
            // As the web: tables that exist are replaced, or the CREATE would fail.
            drop: true,
            focus: 0,
            msg: None,
            awaiting: None,
        }
    }

    pub fn target(&self) -> Option<&ConnItem> {
        self.targets.get(self.tsel)
    }

    fn all(&self) -> bool {
        self.checked.iter().all(|c| *c)
    }

    fn list_h(&self, size: Rect) -> usize {
        let warn = if self.shared_names().is_empty() { 0 } else { 3 };
        room(size).saturating_sub(SYNC_FIXED + warn).clamp(1, self.tables.len() + 1)
    }

    /// How a table is listed: `schema.name`, except where the schema says nothing (SQLite).
    fn shown(t: &TableEntry) -> String {
        if t.schema.is_empty() || t.schema == "main" {
            t.name.clone()
        } else {
            format!("{}.{}", t.schema, t.name)
        }
    }

    /// Ticked names that also exist, unticked, in another schema: `Core` picks tables by name,
    /// so the unticked ones are synced along with them.
    pub fn shared_names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (t, on) in self.tables.iter().zip(&self.checked) {
            let other = self.tables.iter().zip(&self.checked).any(|(u, uon)| !uon && u.name == t.name && u.schema != t.schema);
            if *on && other && !out.contains(&t.name) {
                out.push(t.name.clone());
            }
        }
        out
    }

    fn toggle_cur(&mut self) {
        if self.cur == 0 {
            let to = !self.all();
            self.checked.iter_mut().for_each(|c| *c = to);
        } else if let Some(c) = self.checked.get_mut(self.cur - 1) {
            *c = !*c;
        }
    }

    /// The request the form describes, or what is missing.
    pub fn request(&self) -> Result<SyncReq, String> {
        let target = self.target().ok_or("Choose a target connection")?;
        if !self.checked.iter().any(|c| *c) {
            return Err("Tick at least one table".into());
        }
        if !self.structure && !self.data {
            return Err("Tick structure, data or both".into());
        }
        // The names, even when every table is ticked: what is sent is what the list shows.
        let tables = self.tables.iter().zip(&self.checked).filter(|(_, c)| **c).map(|(t, _)| t.name.clone()).collect();
        Ok(SyncReq {
            source: self.source_id.clone(),
            target: target.conn.id.clone(),
            target_name: target.conn.name.clone(),
            target_driver: target.conn.driver.clone(),
            tables,
            structure: self.structure,
            data: self.data,
            drop: self.drop,
        })
    }

    fn go(&mut self, show: bool) -> Out {
        match self.request() {
            Ok(req) => Out::Sync { req: Arc::new(req), show },
            Err(e) => {
                self.msg = Some(e);
                Out::Stay
            }
        }
    }

    pub fn key(&mut self, k: KeyEvent, size: Rect) -> Out {
        if self.awaiting.is_some() {
            return if k.code == KeyCode::Esc { Out::Close } else { Out::Stay };
        }
        self.msg = None;
        let h = self.list_h(size);
        let last = self.tables.len();
        let nt = self.targets.len() as isize;
        match k.code {
            KeyCode::Esc => return Out::Close,
            // Enter only previews: nothing is written until Ctrl+S or [Sync].
            KeyCode::Enter => return self.go(true),
            KeyCode::Char('s') if !plain(&k) => return self.go(false),
            KeyCode::BackTab => self.focus = step(self.focus, 5, -1),
            KeyCode::Tab => self.focus = step(self.focus, 5, 1),
            KeyCode::Up if self.focus == 1 => self.cur = self.cur.saturating_sub(1),
            KeyCode::Down if self.focus == 1 => self.cur = (self.cur + 1).min(last),
            KeyCode::PageUp if self.focus == 1 => self.cur = self.cur.saturating_sub(h.max(2) - 1),
            KeyCode::PageDown if self.focus == 1 => self.cur = (self.cur + h.max(2) - 1).min(last),
            KeyCode::Home if self.focus == 1 => self.cur = 0,
            KeyCode::End if self.focus == 1 => self.cur = last,
            KeyCode::Char(' ') if self.focus == 1 => self.toggle_cur(),
            KeyCode::Up => self.focus = step(self.focus, 5, -1),
            KeyCode::Down => self.focus = step(self.focus, 5, 1),
            _ if toggled(&k) && plain(&k) => match self.focus {
                0 if nt > 0 => self.tsel = (self.tsel as isize + if k.code == KeyCode::Left { -1 } else { 1 }).rem_euclid(nt) as usize,
                2 => self.structure = !self.structure,
                3 => self.data = !self.data,
                4 => self.drop = !self.drop,
                _ => {}
            },
            _ => {}
        }
        self.scroll = list_start(self.scroll, self.cur, h, last + 1);
        Out::Stay
    }

    pub fn view(&self, size: Rect) -> FileView {
        let w = inner_w(size);
        let h = self.list_h(size);
        let start = list_start(self.scroll, self.cur, h, self.tables.len() + 1);
        let list: Items = (start..(start + h).min(self.tables.len() + 1))
            .map(|i| {
                let (text, on) = if i == 0 { ("All tables and views".to_string(), self.all()) } else { (Self::shown(&self.tables[i - 1]), self.checked[i - 1]) };
                (Item::List { text, on, cur: self.focus == 1 && i == self.cur }, Some(1))
            })
            .collect();
        let target = match self.target() {
            Some(t) => format!("‹ {} · {} ›", t.conn.name, t.conn.driver),
            None => "(no other connection)".into(),
        };
        let safe = match self.target().map_or(0, |t| t.conn.safe_mode) {
            0 => "Safe Mode on the target: off",
            1 => "Safe Mode on the target: asks before changes",
            _ => "Safe Mode on the target: read-only — a sync will be refused",
        };
        let check = |text: &str, on: bool, f: usize| (Item::Check { text: text.into(), on }, Some(f));
        let shared = self.shared_names();
        let mysql = self.target().is_some_and(|t| t.conn.driver == "mysql");
        let note = match &self.msg {
            Some(m) => (Item::Text(truncate(&one_line(m), w), Tone::Err), None),
            None if self.awaiting.is_some() => (Item::Text("Reading the SQL…".into(), Tone::Dim), None),
            None => (Item::Text(String::new(), Tone::Dim), None),
        };
        let groups = vec![
            (255, vec![(Item::Text(truncate(&format!("From {}", self.source_name), w), Tone::Head), None)]),
            (255, vec![(Item::Selector { label: "To", text: target }, Some(0))]),
            (2, vec![(Item::Text(truncate(safe, w), if self.target().is_some_and(|t| t.conn.safe_mode == 2) { Tone::Warn } else { Tone::Dim }), None)]),
            (255, list),
            (255, vec![check("Structure (CREATE TABLE …)", self.structure, 2), check("Data (INSERT …)", self.data, 3), check("Replace tables that exist (DROP first)", self.drop, 4)]),
            (3, if mysql { texts(vec![MYSQL_DDL_NOTE.into()], Tone::Warn, w) } else { Vec::new() }),
            (254, texts(shared.iter().map(|n| format!("Tables named {n} in several schemas are synced together")).take(1).collect(), Tone::Warn, w)),
            (254, vec![note]),
            (1, texts(vec!["↑↓ move · Space ticks · Tab next · Enter previews · Ctrl+S syncs · Esc cancels".into()], Tone::Dim, w)),
        ];
        let busy = self.awaiting.is_some();
        layout(size, "Sync to another connection".into(), fit_groups(groups, room(size)), &[("Preview SQL", DlgBtn::Preview), (if busy { "Sync" } else { "Sync ^S" }, DlgBtn::Yes), ("Cancel", DlgBtn::No)])
    }

    pub fn click_field(&mut self, field: usize, row: usize, size: Rect) -> Out {
        if self.awaiting.is_some() {
            return Out::Stay;
        }
        self.focus = field;
        match field {
            0 => {
                if !self.targets.is_empty() {
                    self.tsel = (self.tsel + 1) % self.targets.len();
                }
            }
            1 => {
                let h = self.list_h(size);
                let start = list_start(self.scroll, self.cur, h, self.tables.len() + 1);
                self.cur = (start + row).min(self.tables.len());
                self.toggle_cur();
                self.scroll = list_start(self.scroll, self.cur, h, self.tables.len() + 1);
            }
            2 => self.structure = !self.structure,
            3 => self.data = !self.data,
            4 => self.drop = !self.drop,
            _ => {}
        }
        Out::Stay
    }

    pub fn click_button(&mut self, b: DlgBtn) -> Out {
        if self.awaiting.is_some() {
            return if b == DlgBtn::No { Out::Close } else { Out::Stay };
        }
        match b {
            DlgBtn::Preview => self.go(true),
            DlgBtn::Yes => self.go(false),
            _ => Out::Close,
        }
    }
}

// ---------------------------------------------------------------- small forms

#[derive(Clone)]
pub enum Fld {
    Text { label: &'static str, le: Box<LineEdit> },
    Check { label: &'static str, on: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub enum FormKind {
    AddColumn,
    /// The column being changed.
    AlterColumn(String),
    RenameColumn(String),
    RenameTable,
}

/// A form of a few fields that ends in one structure change.
#[derive(Clone)]
pub struct FormDlg {
    pub kind: FormKind,
    pub entry: TableEntry,
    title: String,
    lead: String,
    hint: String,
    fields: Vec<Fld>,
    pub focus: usize,
    pub msg: Option<String>,
    pub awaiting: Option<u64>,
}

impl FormDlg {
    fn text(label: &'static str, v: &str) -> Fld {
        Fld::Text { label, le: Box::new(LineEdit::new(v)) }
    }

    fn make(kind: FormKind, entry: &TableEntry, title: &str, lead: String, hint: &str, fields: Vec<Fld>) -> Self {
        let mut d = FormDlg { kind, entry: entry.clone(), title: title.into(), lead, hint: hint.into(), fields, focus: 0, msg: None, awaiting: None };
        d.sync();
        d
    }

    pub fn add_column(entry: &TableEntry, driver: &str) -> Self {
        let fields = vec![Self::text("Name", ""), Self::text("Type", default_type(driver)), Fld::Check { label: "Allows NULL", on: true }, Self::text("Default", "")];
        Self::make(FormKind::AddColumn, entry, "Add column", format!("Table {}", entry.label()), type_hint(driver), fields)
    }

    pub fn alter_column(entry: &TableEntry, col: &StructCol, driver: &str) -> Self {
        let fields = vec![Self::text("Type", &col.data_type), Fld::Check { label: "Allows NULL", on: col.nullable }, Self::text("Default", col.default.as_deref().unwrap_or(""))];
        Self::make(FormKind::AlterColumn(col.name.clone()), entry, "Change column", format!("Column {} of {}", col.name, entry.label()), type_hint(driver), fields)
    }

    pub fn rename_column(entry: &TableEntry, from: &str) -> Self {
        Self::make(FormKind::RenameColumn(from.into()), entry, "Rename column", format!("Column {from} of {}", entry.label()), "", vec![Self::text("New name", from)])
    }

    pub fn rename_table(entry: &TableEntry) -> Self {
        Self::make(FormKind::RenameTable, entry, "Rename table", format!("Table {}", entry.label()), "", vec![Self::text("New name", &entry.name)])
    }

    fn sync(&mut self) {
        let at = self.focus;
        for (i, f) in self.fields.iter_mut().enumerate() {
            if let Fld::Text { le, .. } = f {
                le.set_focus(i == at);
            }
        }
    }

    fn txt(&self, i: usize) -> String {
        match self.fields.get(i) {
            Some(Fld::Text { le, .. }) => le.text().trim().to_string(),
            _ => String::new(),
        }
    }

    fn on(&self, i: usize) -> bool {
        matches!(self.fields.get(i), Some(Fld::Check { on: true, .. }))
    }

    fn submit(&mut self) -> Out {
        let entry = self.entry.clone();
        let (ops, what) = match &self.kind {
            FormKind::AddColumn => {
                let name = self.txt(0);
                if name.is_empty() {
                    self.msg = Some("Type a column name".into());
                    return Out::Stay;
                }
                let col = ColSpec { name: name.clone(), data_type: self.txt(1), nullable: self.on(2), default: self.txt(3), primary_key: false };
                (vec![DdlSpec::AddColumn(col)], format!("Added column {name}"))
            }
            FormKind::AlterColumn(name) => {
                let col = ColSpec { name: name.clone(), data_type: self.txt(0), nullable: self.on(1), default: self.txt(2), primary_key: false };
                (vec![DdlSpec::AlterColumn { name: name.clone(), col }], format!("Changed column {name}"))
            }
            FormKind::RenameColumn(from) => {
                let to = self.txt(0);
                if to.is_empty() || to == *from {
                    self.msg = Some("Type a different name".into());
                    return Out::Stay;
                }
                (vec![DdlSpec::RenameColumn { from: from.clone(), to: to.clone() }], format!("Renamed column {from} to {to}"))
            }
            FormKind::RenameTable => {
                let to = self.txt(0);
                if to.is_empty() || to == entry.name {
                    self.msg = Some("Type a different name".into());
                    return Out::Stay;
                }
                (vec![DdlSpec::RenameTable(to.clone())], format!("Renamed table {} to {to}", entry.name))
            }
        };
        Out::Ddl(Arc::new(DdlReq { schema: entry.schema.clone(), entry: Some(entry), ops, what }))
    }

    pub fn key(&mut self, k: KeyEvent) -> Out {
        if self.awaiting.is_some() {
            return if k.code == KeyCode::Esc { Out::Close } else { Out::Stay };
        }
        self.msg = None;
        let n = self.fields.len();
        match k.code {
            KeyCode::Esc => return Out::Close,
            KeyCode::Enter => return self.submit(),
            KeyCode::Up | KeyCode::BackTab => self.focus = step(self.focus, n, -1),
            KeyCode::Down | KeyCode::Tab => self.focus = step(self.focus, n, 1),
            _ => match &mut self.fields[self.focus] {
                Fld::Text { le, .. } => {
                    le.key(k);
                }
                Fld::Check { on, .. } => {
                    if toggled(&k) && plain(&k) {
                        *on = !*on;
                    }
                }
            },
        }
        self.sync();
        Out::Stay
    }

    pub fn editor(&self, field: Option<usize>) -> Option<&LineEdit> {
        match self.fields.get(field?) {
            Some(Fld::Text { le, .. }) => Some(le),
            _ => None,
        }
    }

    pub fn paste(&mut self, text: &str) {
        if self.awaiting.is_some() {
            return;
        }
        if let Some(Fld::Text { le, .. }) = self.fields.get_mut(self.focus) {
            le.paste(text);
        }
        self.msg = None;
    }

    pub fn view(&self, size: Rect) -> FileView {
        let w = inner_w(size);
        let fields: Items = self
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| match f {
                Fld::Text { label, .. } => (Item::Edit { label }, Some(i)),
                Fld::Check { label, on } => (Item::Check { text: (*label).into(), on: *on }, Some(i)),
            })
            .collect();
        let note = match &self.msg {
            Some(m) => (Item::Text(truncate(&one_line(m), w), Tone::Err), None),
            None if self.awaiting.is_some() => (Item::Text("Reading the SQL…".into(), Tone::Dim), None),
            None => (Item::Text(String::new(), Tone::Dim), None),
        };
        let groups = vec![
            (255, vec![(Item::Text(truncate(&self.lead, w), Tone::Head), None)]),
            (255, fields),
            (254, vec![note]),
            (2, texts(vec![self.hint.clone()], Tone::Dim, w)),
            (1, texts(vec!["↑↓ move · Enter previews the SQL · Esc cancels".into()], Tone::Dim, w)),
        ];
        layout(size, self.title.clone(), fit_groups(groups, room(size)), &[("Preview SQL", DlgBtn::Yes), ("Cancel", DlgBtn::No)])
    }

    pub fn click_field(&mut self, field: usize) -> Out {
        if self.awaiting.is_some() {
            return Out::Stay;
        }
        self.focus = field.min(self.fields.len().saturating_sub(1));
        if let Some(Fld::Check { on, .. }) = self.fields.get_mut(self.focus) {
            *on = !*on;
        }
        self.sync();
        Out::Stay
    }

    pub fn click_button(&mut self, b: DlgBtn) -> Out {
        if self.awaiting.is_some() {
            return if b == DlgBtn::No { Out::Close } else { Out::Stay };
        }
        match b {
            DlgBtn::Yes => self.submit(),
            _ => Out::Close,
        }
    }
}

// ---------------------------------------------------------------- new table

#[derive(Clone)]
pub struct ColRow {
    name: LineEdit,
    ty: LineEdit,
    nullable: bool,
    default: LineEdit,
    pk: bool,
}

impl ColRow {
    fn new(name: &str, ty: &str, nullable: bool, pk: bool) -> Self {
        ColRow { name: LineEdit::new(name), ty: LineEdit::new(ty), nullable, default: LineEdit::new(""), pk }
    }

    fn spec(&self) -> ColSpec {
        ColSpec { name: self.name.text().trim().to_string(), data_type: self.ty.text().trim().to_string(), nullable: self.nullable, default: self.default.text().trim().to_string(), primary_key: self.pk }
    }

    fn summary(&self) -> String {
        let s = self.spec();
        let name = if s.name.is_empty() { "(unnamed)".to_string() } else { s.name };
        let ty = if s.data_type.is_empty() { "TEXT".to_string() } else { s.data_type };
        format!("{name}  {ty}{}{}", if s.nullable { "" } else { "  NOT NULL" }, if s.primary_key { "  PK" } else { "" })
    }
}

/// The new-table form: the name, the columns as a list, and the fields of the column picked.
#[derive(Clone)]
pub struct NewTableDlg {
    name: LineEdit,
    pub rows: Vec<ColRow>,
    pub cur: usize,
    scroll: usize,
    /// 0 the table name, 1 the column list, 2-6 the fields of the current column.
    pub focus: usize,
    schema: String,
    driver: String,
    pub msg: Option<String>,
    pub awaiting: Option<u64>,
}

impl NewTableDlg {
    pub fn new(schema: &str, driver: &str) -> Self {
        // As the web: an id key and a name.
        let id_type = match driver {
            "postgres" => "serial",
            "mysql" => "INT AUTO_INCREMENT",
            _ => "INTEGER",
        };
        let mut d = NewTableDlg {
            name: LineEdit::new(""),
            rows: vec![ColRow::new("id", id_type, false, true), ColRow::new("name", default_type(driver), true, false)],
            cur: 0,
            scroll: 0,
            focus: 0,
            schema: schema.into(),
            driver: driver.into(),
            msg: None,
            awaiting: None,
        };
        d.sync();
        d
    }

    fn sync(&mut self) {
        self.name.set_focus(self.focus == 0);
        let at = self.focus;
        if let Some(r) = self.rows.get_mut(self.cur) {
            r.name.set_focus(at == 2);
            r.ty.set_focus(at == 3);
            r.default.set_focus(at == 5);
        }
        for (i, r) in self.rows.iter_mut().enumerate() {
            if i != self.cur {
                r.name.set_focus(false);
                r.ty.set_focus(false);
                r.default.set_focus(false);
            }
        }
    }

    fn add(&mut self) {
        let at = (self.cur + 1).min(self.rows.len());
        self.rows.insert(at, ColRow::new("", default_type(&self.driver), true, false));
        self.cur = at;
    }

    fn remove(&mut self) {
        if !self.rows.is_empty() {
            self.rows.remove(self.cur);
            self.cur = self.cur.min(self.rows.len().saturating_sub(1));
        }
    }

    fn submit(&mut self) -> Out {
        let name = self.name.text().trim().to_string();
        if name.is_empty() {
            self.msg = Some("Type a table name".into());
            self.focus = 0;
            self.sync();
            return Out::Stay;
        }
        let columns: Vec<ColSpec> = self.rows.iter().map(ColRow::spec).collect();
        let what = format!("Created table {name}");
        Out::Ddl(Arc::new(DdlReq { entry: None, schema: self.schema.clone(), ops: vec![DdlSpec::CreateTable { name, columns }], what }))
    }

    pub fn key(&mut self, k: KeyEvent, size: Rect) -> Out {
        if self.awaiting.is_some() {
            return if k.code == KeyCode::Esc { Out::Close } else { Out::Stay };
        }
        self.msg = None;
        let list = self.focus == 1;
        let ctl = !plain(&k);
        match k.code {
            KeyCode::Esc => return Out::Close,
            KeyCode::Enter => return self.submit(),
            KeyCode::Char('n') if ctl => {
                self.add();
                self.focus = 2;
            }
            KeyCode::BackTab => self.focus = step(self.focus, 7, -1),
            KeyCode::Tab => self.focus = step(self.focus, 7, 1),
            KeyCode::Up if list => self.cur = self.cur.saturating_sub(1),
            KeyCode::Down if list => self.cur = (self.cur + 1).min(self.rows.len().saturating_sub(1)),
            KeyCode::Char('+') | KeyCode::Insert if list => {
                self.add();
            }
            KeyCode::Char('-') | KeyCode::Delete if list => self.remove(),
            KeyCode::Up => self.focus = step(self.focus, 7, -1),
            KeyCode::Down => self.focus = step(self.focus, 7, 1),
            _ => match self.focus {
                0 => {
                    self.name.key(k);
                }
                2 | 3 | 5 => {
                    if let Some(r) = self.rows.get_mut(self.cur) {
                        match self.focus {
                            2 => r.name.key(k),
                            3 => r.ty.key(k),
                            _ => r.default.key(k),
                        };
                    }
                }
                4 | 6 if toggled(&k) && plain(&k) => {
                    if let Some(r) = self.rows.get_mut(self.cur) {
                        if self.focus == 4 {
                            r.nullable = !r.nullable;
                        } else {
                            r.pk = !r.pk;
                        }
                    }
                }
                _ => {}
            },
        }
        self.scroll = list_start(self.scroll, self.cur, self.list_h(size), self.rows.len());
        self.sync();
        Out::Stay
    }

    /// Rows of the column list: what is left after the fixed ones.
    fn list_h(&self, size: Rect) -> usize {
        room(size).saturating_sub(9).clamp(1, self.rows.len().max(1))
    }

    pub fn editor(&self, field: Option<usize>) -> Option<&LineEdit> {
        match field? {
            0 => Some(&self.name),
            2 => self.rows.get(self.cur).map(|r| &r.name),
            3 => self.rows.get(self.cur).map(|r| &r.ty),
            5 => self.rows.get(self.cur).map(|r| &r.default),
            _ => None,
        }
    }

    pub fn paste(&mut self, text: &str) {
        if self.awaiting.is_some() {
            return;
        }
        match self.focus {
            0 => self.name.paste(text),
            2 | 3 | 5 => {
                if let Some(r) = self.rows.get_mut(self.cur) {
                    match self.focus {
                        2 => r.name.paste(text),
                        3 => r.ty.paste(text),
                        _ => r.default.paste(text),
                    }
                }
            }
            _ => {}
        }
        self.msg = None;
    }

    pub fn view(&self, size: Rect) -> FileView {
        let w = inner_w(size);
        let h = self.list_h(size);
        let start = list_start(self.scroll, self.cur, h, self.rows.len());
        let list: Items = if self.rows.is_empty() {
            vec![(Item::Text("No columns — press + in this list to add one".into(), Tone::Warn), Some(1))]
        } else {
            (start..(start + h).min(self.rows.len()))
                .map(|i| (Item::Row { text: truncate(&self.rows[i].summary(), w), cur: i == self.cur && self.focus == 1 }, Some(1)))
                .collect()
        };
        let panel: Items = if self.rows.is_empty() {
            Vec::new()
        } else {
            let r = &self.rows[self.cur];
            vec![
                (Item::Edit { label: "Column" }, Some(2)),
                (Item::Edit { label: "Type" }, Some(3)),
                (Item::Check { text: "Allows NULL".into(), on: r.nullable }, Some(4)),
                (Item::Edit { label: "Default" }, Some(5)),
                (Item::Check { text: "Primary key".into(), on: r.pk }, Some(6)),
            ]
        };
        let note = match &self.msg {
            Some(m) => (Item::Text(truncate(&one_line(m), w), Tone::Err), None),
            None if self.awaiting.is_some() => (Item::Text("Reading the SQL…".into(), Tone::Dim), None),
            None => (Item::Text(String::new(), Tone::Dim), None),
        };
        let groups = vec![
            (255, vec![(Item::Edit { label: "Table" }, Some(0))]),
            (255, list),
            (255, panel),
            (254, vec![note]),
            (1, texts(vec!["Tab next · in the list ↑↓ pick, + add, - remove · Enter previews the SQL · Esc cancels".into()], Tone::Dim, w)),
        ];
        layout(size, "New table".into(), fit_groups(groups, room(size)), &[("Preview SQL", DlgBtn::Yes), ("Cancel", DlgBtn::No)])
    }

    pub fn click_field(&mut self, field: usize, row: usize, size: Rect) -> Out {
        if self.awaiting.is_some() {
            return Out::Stay;
        }
        self.focus = field;
        match field {
            1 => {
                let h = self.list_h(size);
                let start = list_start(self.scroll, self.cur, h, self.rows.len());
                self.cur = (start + row).min(self.rows.len().saturating_sub(1));
            }
            4 | 6 => {
                if let Some(r) = self.rows.get_mut(self.cur) {
                    if field == 4 {
                        r.nullable = !r.nullable;
                    } else {
                        r.pk = !r.pk;
                    }
                }
            }
            _ => {}
        }
        self.sync();
        Out::Stay
    }

    pub fn click_button(&mut self, b: DlgBtn) -> Out {
        if self.awaiting.is_some() {
            return if b == DlgBtn::No { Out::Close } else { Out::Stay };
        }
        match b {
            DlgBtn::Yes => self.submit(),
            _ => Out::Close,
        }
    }
}

// ---------------------------------------------------------------- table menu

const MENU: [(&str, char, TableAct); 3] = [
    ("Rename table…", 'r', TableAct::Rename),
    ("Empty table (delete every row)…", 'e', TableAct::Truncate),
    ("Drop table…", 'd', TableAct::Drop),
];

#[derive(Clone)]
pub struct MenuDlg {
    pub entry: TableEntry,
    pub sel: usize,
}

impl MenuDlg {
    pub fn new(entry: TableEntry) -> Self {
        MenuDlg { entry, sel: 0 }
    }

    fn pick(&self, i: usize) -> Out {
        Out::Table(MENU[i].2, self.entry.clone())
    }

    pub fn key(&mut self, k: KeyEvent) -> Out {
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('m') => Out::Close,
            KeyCode::Up => {
                self.sel = self.sel.saturating_sub(1);
                Out::Stay
            }
            KeyCode::Down => {
                self.sel = (self.sel + 1).min(MENU.len() - 1);
                Out::Stay
            }
            KeyCode::Enter => self.pick(self.sel),
            KeyCode::Char(c) => match MENU.iter().position(|m| m.1 == c) {
                Some(i) => self.pick(i),
                None => Out::Stay,
            },
            _ => Out::Stay,
        }
    }

    pub fn view(&self, size: Rect) -> FileView {
        let items: Items = MENU.iter().enumerate().map(|(i, m)| (Item::Row { text: format!("{}   ({})", m.0, m.1), cur: i == self.sel }, Some(0))).collect();
        let w = inner_w(size);
        let groups = vec![(255, items), (1, texts(vec!["↑↓ move · Enter or the letter picks · Esc closes".into()], Tone::Dim, w))];
        layout(size, format!("Table {}", self.entry.label()), fit_groups(groups, room(size)), &[("Close", DlgBtn::No)])
    }

    pub fn click_field(&mut self, row: usize) -> Out {
        self.sel = row.min(MENU.len() - 1);
        self.pick(self.sel)
    }

    pub fn click_button(&mut self, _b: DlgBtn) -> Out {
        Out::Close
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_types_follow_the_driver() {
        assert_eq!(default_type("postgres"), "text");
        assert_eq!(default_type("mysql"), "VARCHAR(255)");
        assert_eq!(default_type("sqlite"), "TEXT");
    }

    #[test]
    fn the_list_start_keeps_the_cursor_in_view() {
        assert_eq!(list_start(0, 0, 3, 10), 0);
        assert_eq!(list_start(0, 5, 3, 10), 3);
        assert_eq!(list_start(6, 2, 3, 10), 2);
        assert_eq!(list_start(9, 9, 3, 10), 7);
    }
}
