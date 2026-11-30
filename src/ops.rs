//! Structure changes, import, backup (dump), restore and sync, plus the Safe Mode write check.

use crate::db::{self, quote_ident, quote_literal, table_ref, ColumnInfo, Dialect, Pool, TableInfo};
use serde::Deserialize;

// ---------------------------------------------------------------- splitting & safe mode

/// Split a SQL script into statements, respecting quotes, comments and Postgres $tag$ strings.
/// Split a script the way `d` itself lexes it: only MySQL treats `\'` as an escape and
/// only Postgres has `$tag$` quotes. Used for scripts that are executed piece by piece.
pub fn split_sql_for(d: Dialect, sql: &str) -> Vec<String> {
    split_sql_with(sql, d == Dialect::My, d == Dialect::Pg)
}

pub fn split_sql(sql: &str) -> Vec<String> {
    split_sql_with(sql, true, true)
}

/// One token of a statement as `TriggerBody` sees it; quotes and comments arrive as `Sym('\'')`
/// or not at all, never as words.
enum Tok<'a> {
    Word(&'a str),
    Sym(char),
}

/// Follows the tokens of one statement to tell whether a `;` sits inside the body of a
/// `CREATE TRIGGER` (a `BEGIN … END` block, or a bare `IF … END IF`). Words in quotes and
/// comments never reach it.
#[derive(Default)]
struct TriggerBody {
    words: Vec<String>,
    is_trigger: bool,
    depth: i32,
    /// The previous token: an upper-cased word or one symbol character.
    prev: String,
    /// The previous token was `.`: the word after it is a column name, never a keyword.
    after_dot: bool,
    /// An `END` was just seen; `IF`, `CASE`... right after it belong to it.
    after_end: bool,
    /// `REPEAT` seen; `REPEAT(` is the string function, anything else opens a block.
    repeat: bool,
}

/// Tokens after which a statement can start: an `IF` there is the statement, anywhere else
/// it is the `IF()` function.
const STATEMENT_START: [&str; 9] = [";", "BEGIN", "THEN", "ELSE", "DO", "REPEAT", "LOOP", ":", "ROW"];

impl TriggerBody {
    fn tok(&mut self, t: Tok) {
        let key = match &t {
            Tok::Word(w) => w.to_ascii_uppercase(),
            Tok::Sym(c) => c.to_string(),
        };
        self.step(&t, &key);
        self.prev = key;
    }

    fn step(&mut self, t: &Tok, key: &str) {
        let dot = std::mem::take(&mut self.after_dot);
        if matches!(t, Tok::Sym('.')) {
            self.after_dot = true;
            return;
        }
        let Tok::Word(_) = t else {
            if std::mem::take(&mut self.repeat) && !matches!(t, Tok::Sym('(')) {
                self.depth += 1;
            }
            self.after_end = false;
            return;
        };
        if dot {
            return;
        }
        let w = key;
        if std::mem::take(&mut self.after_end) && matches!(w, "IF" | "CASE" | "LOOP" | "WHILE" | "REPEAT") {
            return;
        }
        if std::mem::take(&mut self.repeat) {
            self.depth += 1;
        }
        if self.words.len() < 10 {
            self.words.push(w.to_string());
            if !self.is_trigger && w == "TRIGGER" && self.words[0] == "CREATE" {
                const OTHER: [&str; 9] = ["TABLE", "VIEW", "INDEX", "FUNCTION", "PROCEDURE", "EVENT", "SEQUENCE", "SCHEMA", "DATABASE"];
                self.is_trigger = !self.words[1..self.words.len() - 1].iter().any(|x| OTHER.contains(&x.as_str()));
            }
        }
        if self.is_trigger {
            match w {
                // A CASE expression is closed by a plain END, so it counts like a block.
                "BEGIN" | "CASE" | "WHILE" | "LOOP" => self.depth += 1,
                // `IF` opens a block only where a statement can start (`FOR EACH ROW IF` included); elsewhere it is the `IF()` function, and `TRIGGER IF NOT EXISTS`
                // is a header clause.
                "IF" if STATEMENT_START.contains(&self.prev.as_str()) => self.depth += 1,
                "REPEAT" => self.repeat = true,
                "END" => {
                    self.depth = (self.depth - 1).max(0);
                    self.after_end = true;
                }
                _ => {}
            }
        }
    }

    /// A `;` was reached: whether it ends the statement.
    fn semicolon_ends(&mut self) -> bool {
        self.repeat = false;
        self.after_end = false;
        self.after_dot = false;
        self.prev = ";".to_string();
        self.depth == 0
    }
}

/// `split_sql` with the dialect-specific lexing switchable: MySQL-style `\'` escapes
/// and Postgres `$tag$` strings.
fn split_sql_with(sql: &str, backslash_escapes: bool, dollar_quotes: bool) -> Vec<String> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut word = String::new();
    let mut trig = TriggerBody::default();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            cur.push(c);
            i += 1;
            continue;
        }
        if !word.is_empty() {
            trig.tok(Tok::Word(&word));
            word.clear();
        }
        let next = chars.get(i + 1).copied();
        if c == '\'' || c == '"' || c == '`' {
            trig.tok(Tok::Sym('\''));
            cur.push(c);
            i += 1;
            while i < chars.len() {
                cur.push(chars[i]);
                if backslash_escapes && chars[i] == '\\' && c != '"' && i + 1 < chars.len() && chars[i + 1] == c {
                    // MySQL-style \' escape inside a string.
                    cur.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if chars[i] == c {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == '-' && next == Some('-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            cur.push('\n');
            continue;
        }
        if c == '/' && next == Some('*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            cur.push(' ');
            continue;
        }
        if dollar_quotes && c == '$' {
            // $tag$ ... $tag$
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j < chars.len() && chars[j] == '$' {
                trig.tok(Tok::Sym('\''));
                let tag: String = chars[i..=j].iter().collect();
                cur.push_str(&tag);
                i = j + 1;
                let tagc: Vec<char> = tag.chars().collect();
                while i < chars.len() {
                    if chars[i..].starts_with(&tagc) {
                        cur.push_str(&tag);
                        i += tagc.len();
                        break;
                    }
                    cur.push(chars[i]);
                    i += 1;
                }
                continue;
            }
        }
        if c == ';' {
            if !trig.semicolon_ends() {
                cur.push(c);
                i += 1;
                continue;
            }
            if !cur.trim().is_empty() {
                out.push(cur.trim().to_string());
            }
            cur.clear();
            trig = TriggerBody::default();
            i += 1;
            continue;
        }
        if !c.is_whitespace() {
            trig.tok(Tok::Sym(c));
        }
        cur.push(c);
        i += 1;
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Whether a script may change anything (anything other than reading).
///
/// Fail closed: the script is split under every combination of the lexing rules the
/// databases disagree on, and counts as a write if any reading says so. This only drives
/// the friendly message and the level-1 confirm; read-only mode itself is enforced by the
/// database (see `db::run_sql_readonly`).
pub fn is_write(sql: &str) -> bool {
    [(true, true), (true, false), (false, true), (false, false)]
        .iter()
        .any(|&(bs, dollar)| split_sql_with(sql, bs, dollar).iter().any(|s| statement_writes(s)))
}

fn statement_writes(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).collect();
    let has = |k: &str| words.contains(&k);
    match words.first().copied().unwrap_or("") {
        "select" => has("into"),
        "explain" => has("analyze") || has("analyse"),
        // `use` only switches the default database (MySQL); it changes no data.
        "show" | "describe" | "desc" | "values" | "table" | "use" => false,
        "with" => ["insert", "update", "delete", "merge"].iter().any(|k| has(k)),
        "pragma" => {
            const READ_PRAGMAS: [&str; 8] = [
                "table_info", "table_xinfo", "table_list", "index_list", "index_info",
                "index_xinfo", "foreign_key_list", "database_list",
            ];
            if lower.contains('=') {
                true
            } else if lower.contains('(') {
                !words.get(1).is_some_and(|w| READ_PRAGMAS.contains(w))
            } else {
                false
            }
        }
        _ => true,
    }
}

/// Safe Mode levels.
pub const SAFE_OFF: u8 = 0;
#[allow(dead_code)]
pub const SAFE_ASK: u8 = 1;
pub const SAFE_READ_ONLY: u8 = 2;

pub enum SafeVerdict {
    Go,
    NeedsConfirm,
    Refused,
}

pub fn safe_check(level: u8, writes: bool, confirmed: bool) -> SafeVerdict {
    if !writes || level == SAFE_OFF {
        return SafeVerdict::Go;
    }
    if level >= SAFE_READ_ONLY {
        return SafeVerdict::Refused;
    }
    if confirmed {
        SafeVerdict::Go
    } else {
        SafeVerdict::NeedsConfirm
    }
}

// ---------------------------------------------------------------- structure changes

#[derive(Deserialize, Clone, Default)]
pub struct ColumnDef {
    pub name: String,
    #[serde(default)]
    pub data_type: String,
    #[serde(default = "yes")]
    pub nullable: bool,
    /// SQL expression, as typed (empty = no default).
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub primary_key: bool,
}
fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Ddl {
    AddColumn { column: ColumnDef },
    RenameColumn { from: String, to: String },
    DropColumn { name: String },
    AlterColumn { name: String, column: ColumnDef },
    RenameTable { to: String },
    CreateTable { name: String, columns: Vec<ColumnDef> },
    DropTable,
    TruncateTable,
}

fn col_sql(d: Dialect, c: &ColumnDef) -> anyhow::Result<String> {
    if c.name.trim().is_empty() {
        anyhow::bail!("Every column needs a name");
    }
    let ty = if c.data_type.trim().is_empty() { "TEXT".to_string() } else { c.data_type.trim().to_string() };
    let mut s = format!("{} {ty}", quote_ident(d, c.name.trim()));
    if !c.nullable {
        s.push_str(" NOT NULL");
    }
    if !c.default.trim().is_empty() {
        s.push_str(&format!(" DEFAULT {}", c.default.trim()));
    }
    Ok(s)
}

pub fn ddl_to_sql(d: Dialect, schema: &str, table: &str, ops: &[Ddl]) -> anyhow::Result<Vec<String>> {
    let t = table_ref(d, schema, table);
    let mut out = Vec::new();
    for op in ops {
        match op {
            Ddl::AddColumn { column } => out.push(format!("ALTER TABLE {t} ADD COLUMN {}", col_sql(d, column)?)),
            Ddl::RenameColumn { from, to } => {
                if from != to {
                    out.push(format!("ALTER TABLE {t} RENAME COLUMN {} TO {}", quote_ident(d, from), quote_ident(d, to.trim())))
                }
            }
            Ddl::DropColumn { name } => out.push(format!("ALTER TABLE {t} DROP COLUMN {}", quote_ident(d, name))),
            Ddl::AlterColumn { name, column } => match d {
                Dialect::Sqlite => anyhow::bail!(
                    "SQLite can't change a column's type, NULL rule or default in place. Add a new column, copy the data with a query, then drop the old one."
                ),
                Dialect::Pg => {
                    let c = quote_ident(d, name);
                    let ty = column.data_type.trim();
                    if !ty.is_empty() {
                        out.push(format!("ALTER TABLE {t} ALTER COLUMN {c} TYPE {ty} USING {c}::{ty}"));
                    }
                    out.push(format!(
                        "ALTER TABLE {t} ALTER COLUMN {c} {} NOT NULL",
                        if column.nullable { "DROP" } else { "SET" }
                    ));
                    if column.default.trim().is_empty() {
                        out.push(format!("ALTER TABLE {t} ALTER COLUMN {c} DROP DEFAULT"));
                    } else {
                        out.push(format!("ALTER TABLE {t} ALTER COLUMN {c} SET DEFAULT {}", column.default.trim()));
                    }
                }
                Dialect::My => {
                    let mut c = column.clone();
                    c.name = name.clone();
                    out.push(format!("ALTER TABLE {t} MODIFY COLUMN {}", col_sql(d, &c)?));
                }
            },
            Ddl::RenameTable { to } => out.push(format!("ALTER TABLE {t} RENAME TO {}", quote_ident(d, to.trim()))),
            Ddl::CreateTable { name, columns } => {
                if name.trim().is_empty() {
                    anyhow::bail!("Enter a table name");
                }
                if columns.is_empty() {
                    anyhow::bail!("Add at least one column");
                }
                let mut parts = columns.iter().map(|c| col_sql(d, c)).collect::<anyhow::Result<Vec<_>>>()?;
                let pks: Vec<String> = columns.iter().filter(|c| c.primary_key).map(|c| quote_ident(d, c.name.trim())).collect();
                if !pks.is_empty() {
                    parts.push(format!("PRIMARY KEY ({})", pks.join(", ")));
                }
                out.push(format!("CREATE TABLE {} ({})", table_ref(d, schema, name.trim()), parts.join(", ")));
            }
            Ddl::DropTable => out.push(format!("DROP TABLE {t}")),
            Ddl::TruncateTable => out.push(match d {
                Dialect::Sqlite => format!("DELETE FROM {t}"),
                _ => format!("TRUNCATE TABLE {t}"),
            }),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- import

#[derive(Deserialize)]
pub struct ImportBody {
    pub table: String,
    #[serde(default)]
    pub schema: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// Create the table first (every column TEXT).
    #[serde(default)]
    pub create: bool,
    #[serde(default)]
    pub confirmed: bool,
}

/// Rows per INSERT statement in imports, backups and syncs.
pub const INSERT_BATCH: usize = 100;

/// How a column's text is written by `insert_statements`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bin {
    /// Plain text.
    No,
    /// Hex text, written as a binary literal.
    Hex,
    /// SQLite tagged value (`b` hex blob, `i` integer, `r` real, `t` text) that keeps its storage class.
    Tagged,
}

/// SQL literal for one tagged value; anything not validated is an error, never interpolated.
fn tagged_literal(d: Dialect, s: &str) -> anyhow::Result<String> {
    let bad = || anyhow::anyhow!("A binary column held a value of an unknown kind, so the copy was stopped");
    let mut chars = s.chars();
    let tag = chars.next().ok_or_else(bad)?;
    let rest = chars.as_str();
    if tag == 'b' {
        return db::blob_literal(d, rest);
    }
    if !matches!(tag, 'i' | 'r' | 't') {
        return Err(bad());
    }
    if tag == 't' {
        // Text arrives as hex of its bytes. SQLite gets it back as text; a bytea/blob
        // column elsewhere stores those bytes.
        let lit = db::blob_literal(d, rest)?;
        return Ok(if d == Dialect::Sqlite { format!("CAST({lit} AS TEXT)") } else { lit });
    }
    if d != Dialect::Sqlite {
        // A bytea/blob column stores the bytes of the number's text.
        let hex: String = rest.bytes().map(|b| format!("{b:02x}")).collect();
        return db::blob_literal(d, &hex);
    }
    match tag {
        'i' => {
            let digits = rest.strip_prefix('-').unwrap_or(rest);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            Ok(rest.to_string())
        }
        'r' => {
            let v = rest.parse::<f64>().map_err(|_| bad())?;
            if v.is_nan() {
                return Err(bad());
            }
            if v.is_infinite() {
                // SQLite reads an out-of-range literal as ±Inf.
                return Ok(if v > 0.0 { "9e999".into() } else { "-9e999".into() });
            }
            // Keep it a real: a bare `5` would come back as an integer.
            Ok(if rest.contains(['.', 'e', 'E']) { rest.to_string() } else { format!("{rest}.0") })
        }
        _ => Err(bad()),
    }
}

/// INSERT statements for `rows`. `binary[i]` says how column `i` is written (a short or empty
/// slice means `Bin::No`). `overriding_system_value` lets Postgres load explicit values into
/// `GENERATED ALWAYS` identity columns.
pub fn insert_statements(
    d: Dialect,
    target: &str,
    columns: &[String],
    rows: &[Vec<Option<String>>],
    binary: &[Bin],
    overriding_system_value: bool,
) -> anyhow::Result<Vec<String>> {
    let cols = columns.iter().map(|c| quote_ident(d, c)).collect::<Vec<_>>().join(", ");
    let overriding = if overriding_system_value && d == Dialect::Pg { " OVERRIDING SYSTEM VALUE" } else { "" };
    rows.chunks(INSERT_BATCH)
        .map(|chunk| {
            let vals = chunk
                .iter()
                .map(|r| {
                    let cells = r
                        .iter()
                        .enumerate()
                        .map(|(i, v)| match (v.as_deref(), binary.get(i).copied().unwrap_or(Bin::No)) {
                            (None, _) => Ok("NULL".to_string()),
                            (Some(s), Bin::Hex) => db::blob_literal(d, s),
                            (Some(s), Bin::Tagged) => tagged_literal(d, s),
                            (Some(s), Bin::No) => Ok(quote_literal(d, s)),
                        })
                        .collect::<anyhow::Result<Vec<_>>>()?;
                    Ok(format!("({})", cells.join(", ")))
                })
                .collect::<anyhow::Result<Vec<_>>>()?
                .join(", ");
            Ok(format!("INSERT INTO {target} ({cols}){overriding} VALUES {vals}"))
        })
        .collect()
}

pub fn import_sql(d: Dialect, b: &ImportBody) -> anyhow::Result<Vec<String>> {
    if b.table.trim().is_empty() {
        anyhow::bail!("Choose a table to import into");
    }
    if b.columns.is_empty() {
        anyhow::bail!("The file has no columns");
    }
    let target = table_ref(d, &b.schema, b.table.trim());
    let mut out = Vec::new();
    if b.create {
        let ty = if d == Dialect::My { "LONGTEXT" } else { "TEXT" };
        let cols = b.columns.iter().map(|c| format!("{} {ty}", quote_ident(d, c))).collect::<Vec<_>>().join(", ");
        out.push(format!("CREATE TABLE {target} ({cols})"));
    }
    let width = b.columns.len();
    let rows: Vec<Vec<Option<String>>> = b
        .rows
        .iter()
        .map(|r| {
            let mut r = r.clone();
            r.resize(width, None);
            r
        })
        .collect();
    out.extend(insert_statements(d, &target, &b.columns, &rows, &[], false)?);
    Ok(out)
}

// ---------------------------------------------------------------- dump (backup / sync)

#[derive(Deserialize, Clone)]
pub struct DumpOptions {
    #[serde(default = "yes")]
    pub structure: bool,
    #[serde(default = "yes")]
    pub data: bool,
    /// Drop each table before creating it.
    #[serde(default)]
    pub drop: bool,
}

/// A column type written for another database.
fn map_type(from: Dialect, to: Dialect, c: &ColumnInfo, serial: bool) -> String {
    let t = c.data_type.to_ascii_lowercase();
    let keep_len = |base: &str| -> String {
        match (t.find('('), t.find(')')) {
            (Some(a), Some(b)) if b > a => format!("{base}{}", &t[a..=b]),
            _ => base.to_string(),
        }
    };
    // A serial column is never copied as its plain integer type, or it loses its counter.
    if from == to && !serial {
        return c.data_type.clone();
    }
    let big = t.contains("bigint") || t.contains("int8") || t == "bigserial";
    let small = t.contains("smallint") || t.contains("int2") || t == "smallserial";
    if serial {
        return match to {
            Dialect::Pg => if big { "BIGSERIAL".into() } else if small { "SMALLSERIAL".into() } else { "SERIAL".into() },
            Dialect::My => if big { "BIGINT AUTO_INCREMENT".into() } else { "INT AUTO_INCREMENT".into() },
            Dialect::Sqlite => "INTEGER".into(),
        };
    }
    if t.starts_with("bool") || t == "tinyint(1)" {
        return match to {
            Dialect::Pg => "BOOLEAN".into(),
            Dialect::My => "TINYINT(1)".into(),
            Dialect::Sqlite => "INTEGER".into(),
        };
    }
    if t.contains("int") {
        return if big { "BIGINT".into() } else { "INTEGER".into() };
    }
    if t.starts_with("numeric") || t.starts_with("decimal") {
        return keep_len(if to == Dialect::My { "DECIMAL" } else { "NUMERIC" });
    }
    if t.contains("double") || t.contains("float") || t.contains("real") {
        return match to {
            Dialect::Pg => "DOUBLE PRECISION".into(),
            Dialect::My => "DOUBLE".into(),
            Dialect::Sqlite => "REAL".into(),
        };
    }
    if t.contains("char") && t.contains('(') {
        return keep_len("VARCHAR");
    }
    if t.starts_with("timestamp") || t.starts_with("datetime") {
        return match to {
            Dialect::Pg => if t.contains("with time zone") { "TIMESTAMPTZ".into() } else { "TIMESTAMP".into() },
            Dialect::My => "DATETIME".into(),
            Dialect::Sqlite => "TEXT".into(),
        };
    }
    if t == "date" {
        return if to == Dialect::Sqlite { "TEXT".into() } else { "DATE".into() };
    }
    if t.starts_with("json") {
        return match to {
            Dialect::Pg => "JSONB".into(),
            Dialect::My => "JSON".into(),
            Dialect::Sqlite => "TEXT".into(),
        };
    }
    if t == "uuid" {
        return if to == Dialect::My { "CHAR(36)".into() } else { "TEXT".into() };
    }
    if t.contains("blob") || t == "bytea" || t.contains("binary") {
        return match to {
            Dialect::Pg => "BYTEA".into(),
            Dialect::My => "LONGBLOB".into(),
            Dialect::Sqlite => "BLOB".into(),
        };
    }
    if to == Dialect::My {
        // TEXT can't be a key without a length.
        return if c.primary_key { "VARCHAR(255)".into() } else { "LONGTEXT".into() };
    }
    "TEXT".into()
}

fn is_serial_default(c: &ColumnInfo) -> bool {
    c.identity.is_some()
        || c.default.as_deref().map(|d| d.to_ascii_lowercase().starts_with("nextval(")).unwrap_or(false)
        || c.data_type.to_ascii_lowercase().contains("auto_increment")
}

fn simple_default(d: &str) -> bool {
    let d = d.trim();
    d.parse::<f64>().is_ok() || (d.starts_with('\'') && d.ends_with('\'') && !d.contains("::")) || d.eq_ignore_ascii_case("null")
}

/// CREATE TABLE built from column facts (Postgres, and any cross-database copy).
fn generic_create(from: Dialect, to: Dialect, name: &str, cols: &[ColumnInfo]) -> String {
    let mut parts = Vec::new();
    // MySQL allows AUTO_INCREMENT on one column, and only on the first column of a key: it is
    // kept when the first primary-key column (the PK below is emitted in table order) is
    // serial; any other serial column becomes a plain integer.
    let auto_col = if to == Dialect::My {
        cols.iter().position(|c| c.primary_key).filter(|&i| is_serial_default(&cols[i]))
    } else {
        None
    };
    for (i, c) in cols.iter().enumerate() {
        if to == Dialect::My && auto_col != Some(i) && is_serial_default(c) {
            let t = c.data_type.to_ascii_lowercase();
            let ty = if t.contains("bigint") || t.contains("int8") || t == "bigserial" { "BIGINT" } else { "INT" };
            let null = if c.nullable { "" } else { " NOT NULL" };
            parts.push(format!("{} {ty}{null}", quote_ident(to, &c.name)));
            continue;
        }
        if let (Dialect::Pg, Dialect::Pg, Some(kind)) = (from, to, c.identity) {
            // Identity keeps its kind and gets no NOT NULL or DEFAULT of its own.
            let when = if kind == 'a' { "ALWAYS" } else { "BY DEFAULT" };
            parts.push(format!("{} {} GENERATED {when} AS IDENTITY", quote_ident(to, &c.name), c.data_type));
            continue;
        }
        let serial = is_serial_default(c);
        let ty = map_type(from, to, c, serial);
        let mut s = format!("{} {ty}", quote_ident(to, &c.name));
        if !c.nullable && !serial {
            s.push_str(" NOT NULL");
        }
        if let Some(def) = &c.default {
            let ok = if from == to { !serial } else { simple_default(def) && !(to == Dialect::My && ty.contains("TEXT")) };
            if ok {
                s.push_str(&format!(" DEFAULT {def}"));
            }
        }
        parts.push(s);
    }
    let pks: Vec<String> = cols.iter().filter(|c| c.primary_key).map(|c| quote_ident(to, &c.name)).collect();
    if !pks.is_empty() {
        parts.push(format!("PRIMARY KEY ({})", pks.join(", ")));
    }
    format!("CREATE TABLE {} (\n  {}\n)", quote_ident(to, name), parts.join(",\n  "))
}

/// Value fix-ups when copying between databases (booleans, MySQL datetimes).
fn convert_value(from: Dialect, to: Dialect, c: &ColumnInfo, v: Option<String>) -> Option<String> {
    let v = v?;
    if from == to {
        return Some(v);
    }
    let t = c.data_type.to_ascii_lowercase();
    if t.starts_with("bool") || t == "tinyint(1)" {
        let truthy = matches!(v.as_str(), "t" | "true" | "1" | "TRUE");
        return Some(match to {
            Dialect::Pg => if truthy { "true".into() } else { "false".into() },
            _ => if truthy { "1".into() } else { "0".into() },
        });
    }
    if to == Dialect::My && (t.starts_with("timestamp") || t.starts_with("datetime")) && v.len() > 19 {
        return Some(v[..19].to_string());
    }
    Some(v)
}

/// Statements that recreate `tables` (and their rows) from `pool` in the `to` dialect.
pub async fn dump(pool: &Pool, tables: &[TableInfo], to: Dialect, opt: &DumpOptions) -> anyhow::Result<Vec<String>> {
    let from = pool.dialect();
    let same = from == to;
    let mut out = Vec::new();
    match to {
        Dialect::Sqlite => out.push("PRAGMA defer_foreign_keys = ON".to_string()),
        Dialect::My => out.push("SET FOREIGN_KEY_CHECKS = 0".to_string()),
        Dialect::Pg => {}
    }
    let mut after: Vec<String> = Vec::new();
    let mut trigger_creates: Vec<String> = Vec::new();
    let mut seen_functions = std::collections::HashSet::new();
    let base_tables: Vec<&TableInfo> = tables.iter().filter(|t| t.kind != "view").collect();
    let views: Vec<&TableInfo> = tables.iter().filter(|t| t.kind == "view").collect();

    if opt.drop && opt.structure {
        for v in &views {
            out.push(format!("DROP VIEW IF EXISTS {}", quote_ident(to, &v.name)));
        }
    }
    for t in &base_tables {
        let cols = db::table_columns(pool, &t.schema, &t.name).await?;
        let target = quote_ident(to, &t.name);
        if opt.structure {
            // Triggers only travel between databases of the same kind; their bodies are
            // dialect-specific. They are created last so the data load does not fire them.
            let trig = if same { triggers(pool, t, &mut seen_functions).await? } else { Triggers::default() };
            if opt.drop {
                out.extend(trig.drops);
                out.push(format!(
                    "DROP TABLE IF EXISTS {target}{}",
                    if to == Dialect::Pg { " CASCADE" } else { "" }
                ));
            }
            let create = match (same, from) {
                (true, Dialect::Sqlite) => {
                    let r = db::query_all(pool, &format!("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = {}", quote_literal(from, &t.name))).await?;
                    r.rows.first().and_then(|r| r.first().cloned().flatten()).unwrap_or_else(|| generic_create(from, to, &t.name, &cols))
                }
                (true, Dialect::My) => {
                    let r = db::query_all(pool, &format!("SHOW CREATE TABLE {}", table_ref(from, &t.schema, &t.name))).await?;
                    r.rows.first().and_then(|r| r.get(1).cloned().flatten()).unwrap_or_else(|| generic_create(from, to, &t.name, &cols))
                }
                _ => generic_create(from, to, &t.name, &cols),
            };
            out.push(create);
            if same {
                after.extend(indexes_and_keys(pool, t).await?);
            }
            trigger_creates.extend(trig.creates);
        }
        if opt.data {
            // Binary columns are hex-encoded by the database so no byte is lost on the way; in
            // SQLite they are tagged so text, numbers and blobs keep their storage class.
            // SQLite gives blob affinity to any declared type containing "blob" and to an
            // empty one, so those columns can hold raw bytes whatever their exact name.
            let sqlite_blob_affinity = |t: &str| {
                let t = t.trim().to_ascii_lowercase();
                t.is_empty() || t.contains("blob")
            };
            let bin_of = |c: &ColumnInfo| match from {
                Dialect::Sqlite if db::is_binary_type(&c.data_type) || sqlite_blob_affinity(&c.data_type) => Bin::Tagged,
                Dialect::Sqlite => Bin::No,
                _ if db::is_binary_type(&c.data_type) => Bin::Hex,
                _ => Bin::No,
            };
            let select_list = if cols.is_empty() {
                "*".to_string()
            } else {
                cols.iter()
                    .map(|c| match bin_of(c) {
                        Bin::No => quote_ident(from, &c.name),
                        Bin::Hex => db::hex_select_expr(from, &c.name),
                        Bin::Tagged => db::tagged_select_expr(&c.name),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let r = db::query_all(pool, &format!("SELECT {select_list} FROM {}", table_ref(from, &t.schema, &t.name))).await?;
            if !r.rows.is_empty() {
                let colnames: Vec<String> = if r.columns.is_empty() { cols.iter().map(|c| c.name.clone()).collect() } else { r.columns.clone() };
                let binary: Vec<Bin> = colnames.iter().map(|n| cols.iter().find(|c| &c.name == n).map_or(Bin::No, bin_of)).collect();
                let rows: Vec<Vec<Option<String>>> = r
                    .rows
                    .into_iter()
                    .map(|row| {
                        row.into_iter()
                            .enumerate()
                            .map(|(i, v)| match cols.iter().find(|c| Some(&c.name) == colnames.get(i)) {
                                Some(_) if binary[i] != Bin::No => v,
                                Some(c) => convert_value(from, to, c, v),
                                None => v,
                            })
                            .collect()
                    })
                    .collect();
                let overriding = same && to == Dialect::Pg && cols.iter().any(|c| c.identity == Some('a'));
                out.extend(insert_statements(to, &target, &colnames, &rows, &binary, overriding)?);
            }
            if to == Dialect::Pg {
                // Move serial counters past the copied rows.
                for c in cols.iter().filter(|c| is_serial_default(c)) {
                    after.push(format!(
                        "SELECT setval(pg_get_serial_sequence({}, {}), COALESCE((SELECT MAX({}) FROM {target}), 0) + 1, false)",
                        quote_literal(to, &target),
                        quote_literal(to, &c.name),
                        quote_ident(to, &c.name)
                    ));
                }
            }
        }
    }
    out.extend(after);
    out.extend(trigger_creates);
    if opt.structure && same {
        for v in &views {
            let sql = match from {
                Dialect::Sqlite => db::query_all(pool, &format!("SELECT sql FROM sqlite_master WHERE type = 'view' AND name = {}", quote_literal(from, &v.name)))
                    .await?
                    .rows
                    .first()
                    .and_then(|r| r.first().cloned().flatten()),
                Dialect::Pg => db::query_all(pool, &format!("SELECT pg_get_viewdef({}::regclass, true)", quote_literal(from, &table_ref(from, &v.schema, &v.name))))
                    .await?
                    .rows
                    .first()
                    .and_then(|r| r.first().cloned().flatten())
                    .map(|def| format!("CREATE VIEW {} AS {}", quote_ident(to, &v.name), def.trim().trim_end_matches(';'))),
                Dialect::My => db::query_all(pool, &format!("SHOW CREATE VIEW {}", table_ref(from, &v.schema, &v.name)))
                    .await?
                    .rows
                    .first()
                    .and_then(|r| r.get(1).cloned().flatten()),
            };
            if let Some(s) = sql {
                out.push(s);
            }
        }
    }
    if to == Dialect::My {
        out.push("SET FOREIGN_KEY_CHECKS = 1".to_string());
    }
    Ok(out)
}

#[derive(Default)]
struct Triggers {
    drops: Vec<String>,
    creates: Vec<String>,
}

/// Remove `DEFINER=user@host` from a MySQL `CREATE ... TRIGGER`: the user usually does
/// not exist on the server the backup is restored to.
fn strip_definer(sql: &str) -> String {
    let Some(start) = sql.to_ascii_uppercase().find("DEFINER=") else {
        return sql.to_string();
    };
    let from = start + "DEFINER=".len();
    let mut end = sql.len();
    let mut quote: Option<char> = None;
    for (off, ch) in sql[from..].char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if matches!(ch, '`' | '\'' | '"') => quote = Some(ch),
            None if ch.is_whitespace() => {
                end = from + off;
                break;
            }
            None => {}
        }
    }
    let (head, tail) = (sql[..start].trim_end(), sql[end..].trim_start());
    format!("{head} {tail}")
}

/// Triggers of one table, as the statements that recreate them (and, where the table drop
/// does not already take them along, drop them first). A Postgres function is emitted once.
async fn triggers(pool: &Pool, t: &TableInfo, seen_functions: &mut std::collections::HashSet<String>) -> anyhow::Result<Triggers> {
    let d = pool.dialect();
    let mut out = Triggers::default();
    match d {
        Dialect::Sqlite => {
            let r = db::query_all(pool, &format!("SELECT name, sql FROM sqlite_master WHERE type = 'trigger' AND sql IS NOT NULL AND tbl_name = {}", quote_literal(d, &t.name))).await?;
            for row in r.rows {
                if let (Some(Some(name)), Some(Some(sql))) = (row.first(), row.get(1)) {
                    out.drops.push(format!("DROP TRIGGER IF EXISTS {}", quote_ident(d, name)));
                    out.creates.push(sql.clone());
                }
            }
        }
        Dialect::Pg => {
            // Tables are restored unqualified, so only the default schema travels.
            if !(t.schema.is_empty() || t.schema == "public") {
                return Ok(out);
            }
            // `DROP TABLE ... CASCADE` already drops a table's triggers.
            let rel = quote_literal(d, &table_ref(d, "public", &t.name));
            let r = db::query_all(
                pool,
                &format!(
                    "SELECT t.tgfoid::text, n.nspname, \
                            EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_proc'::regclass AND d.objid = t.tgfoid AND d.deptype = 'e')::text, \
                            CASE WHEN n.nspname = 'public' THEN pg_get_functiondef(t.tgfoid) END, \
                            pg_get_triggerdef(t.oid), t.tgenabled::text, t.tgname \
                     FROM pg_trigger t JOIN pg_proc p ON p.oid = t.tgfoid JOIN pg_namespace n ON n.oid = p.pronamespace \
                     WHERE t.tgrelid = {rel}::regclass AND NOT t.tgisinternal ORDER BY t.tgname"
                ),
            )
            .await?;
            for row in r.rows {
                let cell = |i: usize| row.get(i).cloned().flatten();
                let (Some(oid), Some(schema), Some(ext), Some(def)) = (cell(0), cell(1), cell(2), cell(4)) else { continue };
                // A function of an extension is not restorable from here (the extension may
                // be missing in the target): the trigger is left out. PostgreSQL's own
                // `pg_catalog` functions exist everywhere, so only the trigger is emitted.
                // Any other function must be in `public`, the only schema that travels.
                if ext == "true" || ext == "t" {
                    continue;
                }
                if schema != "pg_catalog" {
                    let Some(func) = cell(3).filter(|_| schema == "public") else { continue };
                    if seen_functions.insert(oid) {
                        out.creates.push(func);
                    }
                }
                out.creates.push(def);
                let state = match cell(5).as_deref() {
                    Some("D") => "DISABLE",
                    Some("R") => "ENABLE REPLICA",
                    Some("A") => "ENABLE ALWAYS",
                    _ => "",
                };
                if let (false, Some(name)) = (state.is_empty(), cell(6)) {
                    out.creates.push(format!("ALTER TABLE {} {state} TRIGGER {}", quote_ident(d, &t.name), quote_ident(d, &name)));
                }
            }
        }
        Dialect::My => {
            let r = db::query_all(
                pool,
                &format!(
                    "SELECT trigger_name FROM information_schema.triggers WHERE event_object_schema = DATABASE() AND event_object_table = {} \
                     ORDER BY action_timing, event_manipulation, action_order, created, trigger_name",
                    quote_literal(d, &t.name)
                ),
            )
            .await?;
            for row in r.rows {
                let Some(Some(name)) = row.first() else { continue };
                let c = db::query_all(pool, &format!("SHOW CREATE TRIGGER {}", quote_ident(d, name))).await?;
                let at = c.columns.iter().position(|n| n.eq_ignore_ascii_case("SQL Original Statement")).unwrap_or(2);
                if let Some(sql) = c.rows.first().and_then(|r| r.get(at).cloned().flatten()) {
                    out.drops.push(format!("DROP TRIGGER IF EXISTS {}", quote_ident(d, name)));
                    out.creates.push(strip_definer(&sql));
                }
            }
        }
    }
    Ok(out)
}

async fn indexes_and_keys(pool: &Pool, t: &TableInfo) -> anyhow::Result<Vec<String>> {
    let d = pool.dialect();
    let mut out = Vec::new();
    match d {
        Dialect::Sqlite => {
            let r = db::query_all(pool, &format!("SELECT sql FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL AND tbl_name = {}", quote_literal(d, &t.name))).await?;
            out.extend(r.rows.into_iter().filter_map(|r| r.into_iter().next().flatten()));
        }
        Dialect::Pg => {
            let schema = if t.schema.is_empty() { "public" } else { &t.schema };
            let rel = quote_literal(d, &table_ref(d, schema, &t.name));
            let r = db::query_all(
                pool,
                &format!(
                    "SELECT pg_get_indexdef(i.indexrelid) FROM pg_index i WHERE i.indrelid = {rel}::regclass AND NOT i.indisprimary \
                     AND NOT EXISTS (SELECT 1 FROM pg_constraint c WHERE c.conindid = i.indexrelid)"
                ),
            )
            .await?;
            out.extend(r.rows.into_iter().filter_map(|r| r.into_iter().next().flatten()));
            let r = db::query_all(
                pool,
                &format!("SELECT conname, pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid = {rel}::regclass AND contype IN ('f','u','c')"),
            )
            .await?;
            for row in r.rows {
                if let (Some(Some(name)), Some(Some(def))) = (row.first(), row.get(1)) {
                    out.push(format!("ALTER TABLE {} ADD CONSTRAINT {} {def}", quote_ident(d, &t.name), quote_ident(d, name)));
                }
            }
        }
        Dialect::My => {} // SHOW CREATE TABLE already holds keys and indexes.
    }
    Ok(out)
}

pub fn script_text(name: &str, d: Dialect, stmts: &[String]) -> String {
    let dialect = match d {
        Dialect::Sqlite => "SQLite",
        Dialect::Pg => "PostgreSQL",
        Dialect::My => "MySQL",
    };
    let mut s = format!("-- Kura backup of \"{name}\" ({dialect})\n-- Restore it with Kura: Import > Restore from SQL file.\n\n");
    for st in stmts {
        s.push_str(st.trim_end());
        s.push_str(";\n\n");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_bodies_stay_in_one_statement() {
        let sqlite = "CREATE TRIGGER trg AFTER INSERT ON t BEGIN UPDATE t SET v='x;y' WHERE id=new.id; INSERT INTO log VALUES (1); END; SELECT 1";
        let r = split_sql_for(Dialect::Sqlite, sqlite);
        assert_eq!(r.len(), 2, "{r:?}");
        assert!(r[0].ends_with("VALUES (1); END"), "{r:?}");
        assert_eq!(r[1], "SELECT 1");
        let my = "CREATE DEFINER=`root`@`%` TRIGGER trg BEFORE INSERT ON t FOR EACH ROW BEGIN IF new.v IS NULL THEN SET new.v = 'a;b'; END IF; END; SELECT 1";
        let r = split_sql_for(Dialect::My, my);
        assert_eq!(r.len(), 2, "{r:?}");
        assert!(r[0].ends_with("END IF; END"), "{r:?}");
        let pg = "CREATE TRIGGER trg AFTER INSERT ON t FOR EACH ROW EXECUTE FUNCTION f(); SELECT 1";
        assert_eq!(split_sql_for(Dialect::Pg, pg).len(), 2);
        // A single-statement MySQL body has no BEGIN and ends at its first `;`.
        assert_eq!(split_sql_for(Dialect::My, "CREATE TRIGGER trg BEFORE INSERT ON t FOR EACH ROW SET new.v = 1; SELECT 1").len(), 2);
        // CASE expressions and statements inside a body.
        let case = "CREATE TRIGGER trg AFTER INSERT ON t BEGIN UPDATE t SET v = CASE WHEN new.a THEN 1 ELSE 2 END; INSERT INTO log VALUES (1); END; SELECT 1";
        assert_eq!(split_sql_for(Dialect::Sqlite, case).len(), 2);
        let case_stmt = "CREATE TRIGGER trg BEFORE INSERT ON t FOR EACH ROW BEGIN CASE new.a WHEN 1 THEN SET new.b = 1; END CASE; SET new.c = 2; END; SELECT 1";
        assert_eq!(split_sql_for(Dialect::My, case_stmt).len(), 2);
    }

    #[test]
    fn trigger_body_edge_forms() {
        let n = |d, sql: &str| split_sql_for(d, sql).len();
        // A bare IF body has no BEGIN.
        let r = split_sql_for(Dialect::My, "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW IF NEW.a < 0 THEN SET NEW.a = 0; END IF; SELECT 1");
        assert_eq!(r.len(), 2, "{r:?}");
        assert!(r[0].ends_with("END IF"), "{r:?}");
        assert_eq!(n(Dialect::My, "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW IF (NEW.a < 0) THEN SET NEW.a = 0; END IF; SELECT 1"), 2);
        assert_eq!(n(Dialect::My, "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW IF NOT NEW.a THEN SET NEW.a = 0; END IF; SELECT 1"), 2);
        // Columns named like keywords, after a dot.
        assert_eq!(n(Dialect::My, "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET NEW.end = OLD.begin; SET NEW.case = 1; SET NEW.v = 2; END; SELECT 1"), 2);
        assert_eq!(n(Dialect::My, "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW SET NEW.begin = 1; SELECT 1"), 2);
        assert_eq!(n(Dialect::Sqlite, "CREATE TRIGGER t AFTER INSERT ON x BEGIN UPDATE x SET v = new.end, w = new.begin WHERE id = new.id; DELETE FROM y; END; SELECT 1"), 2);
        // END closing a CASE expression, then an IF() call: not `END IF`.
        let call = "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET NEW.a = (CASE WHEN 1 THEN 2 END) + IF(1, 2, 3); SET NEW.b = 1; END; SELECT 1";
        assert_eq!(n(Dialect::My, call), 2);
        // Loops and a REPEAT() call.
        assert_eq!(n(Dialect::My, "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN WHILE NEW.a < 3 DO SET NEW.a = NEW.a + 1; END WHILE; SET NEW.s = REPEAT('a', 2); END; SELECT 1"), 2);
        // IF NOT EXISTS is a header clause.
        let r = split_sql_for(Dialect::Sqlite, "CREATE TRIGGER IF NOT EXISTS t AFTER INSERT ON x BEGIN SELECT 1; SELECT 2; END; SELECT 3");
        assert_eq!(r.len(), 2, "{r:?}");
        assert_eq!(n(Dialect::Sqlite, "CREATE TRIGGER IF NOT EXISTS t AFTER INSERT ON x BEGIN SELECT 1; END; SELECT 3"), 2);
    }

    #[test]
    fn if_is_a_block_only_where_a_statement_starts() {
        let head = "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW ";
        for body in [
            "BEGIN IF (SELECT COUNT(*) FROM t2) > 0 THEN SET NEW.b = 1; END IF; SET NEW.a = 9; END",
            "BEGIN IF (NEW.a > 0) AND (NEW.b IS NULL) THEN SET NEW.b = 1; END IF; END",
            "BEGIN IF(NEW.a, 1, 0) = 1 THEN SET NEW.b = 1; END IF; END",
            "BEGIN SET NEW.c = CASE WHEN IF(NEW.a,1,0) THEN 1 ELSE 2 END; END",
            "BEGIN SET NEW.c = IF(NEW.a > 0, 1, 2); SET NEW.d = 1; END",
            "IF (NEW.a < 0) THEN SET NEW.a = 0; END IF",
            "BEGIN IF NEW.a THEN SET NEW.b = 1; ELSEIF NEW.c THEN SET NEW.b = 2; ELSE IF NEW.d THEN SET NEW.b = 3; END IF; END IF; END",
        ] {
            let sql = format!("{head}{body}; SELECT 1");
            let r = split_sql_for(Dialect::My, &sql);
            assert_eq!(r.len(), 2, "{sql}\n{r:?}");
            assert_eq!(r[1], "SELECT 1");
        }
    }

    #[test]
    fn trigger_words_in_quotes_and_comments_do_not_count() {
        // A quoted BEGIN would otherwise keep the statement open past the first `;`.
        let a = "CREATE TRIGGER trg AFTER INSERT ON t FOR EACH ROW EXECUTE FUNCTION f('BEGIN'); SELECT 1";
        assert_eq!(split_sql_for(Dialect::Pg, a).len(), 2, "{:?}", split_sql_for(Dialect::Pg, a));
        let b = "CREATE TRIGGER trg AFTER INSERT ON t BEGIN SELECT 'END'; -- END\n SELECT 2; END; SELECT 1";
        assert_eq!(split_sql_for(Dialect::Sqlite, b).len(), 2, "{:?}", split_sql_for(Dialect::Sqlite, b));
        let c = "CREATE TRIGGER trg AFTER INSERT ON t BEGIN SELECT 1; /* END */ SELECT 2; END; SELECT 1";
        assert_eq!(split_sql_for(Dialect::Sqlite, c).len(), 2);
        // Not a trigger: a table named like one, and a plain BEGIN/END script.
        assert_eq!(split_sql_for(Dialect::Sqlite, "CREATE TABLE trigger_log (a); BEGIN; SELECT 1; END").len(), 4);
        assert_eq!(split_sql_for(Dialect::Pg, "CREATE TABLE trigger (a); SELECT 1").len(), 2);
    }

    #[test]
    fn definer_is_stripped() {
        assert_eq!(strip_definer("CREATE DEFINER=`root`@`%` TRIGGER t BEFORE INSERT ON x FOR EACH ROW SET new.a = 1"), "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW SET new.a = 1");
        assert_eq!(strip_definer("CREATE DEFINER='a b'@'h' TRIGGER t X"), "CREATE TRIGGER t X");
        assert_eq!(strip_definer("CREATE TRIGGER t X"), "CREATE TRIGGER t X");
    }

    #[tokio::test]
    async fn sqlite_triggers_survive_backup_and_do_not_fire_on_restore() {
        let dir = std::env::temp_dir().join(format!("kura-trig-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, _) = sqlite_file(&dir, "a.db").await;
        let (b, _) = sqlite_file(&dir, "b.db").await;
        let db::Pool::Sqlite(ap) = &a else { unreachable!() };
        sqlx::raw_sql(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT); CREATE TABLE log (n INTEGER); \
             CREATE TRIGGER trg AFTER INSERT ON t BEGIN UPDATE log SET n = n + 1; INSERT INTO log VALUES (100); END; \
             INSERT INTO t VALUES (1, 'a;b'), (2, 'c')",
        )
        .execute(ap)
        .await
        .unwrap();
        let tables = db::list_tables(&a).await.unwrap();
        let src_log = db::query_all(&a, "SELECT count(*) FROM log").await.unwrap().rows;
        for drop in [false, true] {
            let opt = DumpOptions { structure: true, data: true, drop };
            let stmts = dump(&a, &tables, Dialect::Sqlite, &opt).await.unwrap();
            if drop {
                assert!(stmts.iter().any(|s| s == "DROP TRIGGER IF EXISTS \"trg\""), "{stmts:?}");
            }
            let script = script_text("a", Dialect::Sqlite, &stmts);
            db::run_in_transaction(&b, &split_sql_for(Dialect::Sqlite, &script)).await.unwrap();
            let q = |sql: &'static str| db::query_all(&b, sql);
            assert_eq!(q("SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND name = 'trg'").await.unwrap().rows[0][0].as_deref(), Some("1"));
            // The copied rows did not fire it: the log holds what the source holds.
            assert_eq!(q("SELECT count(*) FROM log").await.unwrap().rows, src_log);
            // A new insert does.
            sqlx::raw_sql("INSERT INTO t VALUES (3, 'z')").execute(match &b { db::Pool::Sqlite(p) => p, _ => unreachable!() }).await.unwrap();
            assert_eq!(q("SELECT count(*) FROM log").await.unwrap().rows[0][0], Some((src_log[0][0].as_deref().unwrap().parse::<i64>().unwrap() + 1).to_string()));
            sqlx::raw_sql("DELETE FROM t WHERE id = 3").execute(match &b { db::Pool::Sqlite(p) => p, _ => unreachable!() }).await.unwrap();
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn is_write_catches_known_bypasses() {
        for sql in [
            "SELECT '\\'; INSERT INTO t VALUES (2); --'",
            "SELECT 1 AS a$b$; INSERT INTO t VALUES (3)",
            "WITH x AS (SELECT 1) DELETE\nFROM t WHERE 1=1",
            "SELECT '\\'; UPDATE t SET a = 2; --'",
            "SELECT 1 AS a$b$; UPDATE t SET a = 3",
            "PRAGMA user_version(5)",
            "PRAGMA user_version = 5",
            "EXPLAIN ANALYZE DELETE FROM t",
            "SELECT * INTO u FROM t",
            "INSERT INTO t VALUES (1)",
            "DROP TABLE t",
        ] {
            assert!(is_write(sql), "should be a write: {sql:?}");
        }
    }

    #[test]
    fn is_write_allows_reads() {
        for sql in [
            "SELECT 1",
            "SELECT 'insert '",
            "SELECT 'a; b'",
            "WITH x AS (SELECT 1) SELECT * FROM x",
            "EXPLAIN SELECT 1",
            "PRAGMA table_info",
            "PRAGMA table_info(customers)",
            "PRAGMA table_info('customers')",
            "PRAGMA index_list(orders)",
            "PRAGMA foreign_key_list(orders)",
            "SHOW TABLES",
            "USE kt",
            "VALUES (1)",
        ] {
            assert!(!is_write(sql), "should be a read: {sql:?}");
        }
    }

    async fn sqlite_file(dir: &std::path::Path, name: &str) -> (db::Pool, crate::store::Connection) {
        use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
        let file = dir.join(name).to_string_lossy().into_owned();
        let opts = SqliteConnectOptions::new().filename(&file).create_if_missing(true);
        let p = SqlitePoolOptions::new().max_connections(1).connect_with(opts).await.unwrap();
        let c = crate::store::Connection { driver: "sqlite".into(), file, ..Default::default() };
        (db::Pool::Sqlite(p), c)
    }

    async fn blob_hex(pool: &db::Pool) -> Vec<(String, Option<String>)> {
        let r = db::query_rows(pool, "SELECT id, CASE WHEN d IS NULL THEN NULL ELSE hex(d) END FROM b ORDER BY id").await.unwrap();
        r.rows.into_iter().map(|row| (row[0].clone().unwrap(), row[1].clone())).collect()
    }

    #[tokio::test]
    async fn blob_round_trip_is_byte_exact() {
        let dir = std::env::temp_dir().join(format!("kura-blob-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, _) = sqlite_file(&dir, "a.db").await;
        let (b, _) = sqlite_file(&dir, "b.db").await;
        let big = "AB".repeat(10_000);
        let seed = format!(
            "CREATE TABLE b (id INTEGER PRIMARY KEY, d BLOB, note TEXT); \
             INSERT INTO b VALUES (1, X'00ff10', 'bin'), (2, X'48656c6c6f', 'hello'), (3, X'', 'empty'), \
             (4, NULL, 'null'), (5, X'{big}', 'big'), (6, NULL, 'it''s')"
        );
        let db::Pool::Sqlite(ap) = &a else { unreachable!() };
        sqlx::raw_sql(&seed).execute(ap).await.unwrap();

        let tables = db::list_tables(&a).await.unwrap();
        let opt = DumpOptions { structure: true, data: true, drop: false };
        let stmts = dump(&a, &tables, Dialect::Sqlite, &opt).await.unwrap();
        db::run_in_transaction(&b, &stmts).await.unwrap();

        let (left, right) = (blob_hex(&a).await, blob_hex(&b).await);
        assert_eq!(left.len(), 6);
        assert_eq!(left, right);
        assert_eq!(right[2].1.as_deref(), Some(""));
        assert_eq!(right[3].1, None);
        assert_eq!(right[4].1.as_deref().map(str::len), Some(20_000));
        assert_eq!(right[0].1.as_deref(), Some("00FF10"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn insert_statements_write_binary_columns_as_literals() {
        let cols = vec!["id".to_string(), "d".to_string()];
        let rows = vec![vec![Some("1".to_string()), Some("00ff".to_string())], vec![Some("2".to_string()), None]];
        let sql = insert_statements(Dialect::Pg, "\"b\"", &cols, &rows, &[Bin::No, Bin::Hex], false).unwrap();
        assert_eq!(sql, vec!["INSERT INTO \"b\" (\"id\", \"d\") VALUES ('1', decode('00ff','hex')), ('2', NULL)".to_string()]);
        let bad = vec![vec![Some("1".to_string()), Some("zz".to_string())]];
        assert!(insert_statements(Dialect::Sqlite, "b", &cols, &bad, &[Bin::No, Bin::Hex], false).is_err());
    }

    fn pg_col(name: &str, ty: &str, default: Option<&str>, nullable: bool) -> ColumnInfo {
        ColumnInfo { name: name.into(), data_type: ty.into(), nullable, default: default.map(String::from), primary_key: false, identity: None, extra: String::new() }
    }

    #[test]
    fn pg_to_pg_keeps_serial_columns() {
        let seq = Some("nextval('t_id_seq'::regclass)");
        for (ty, want) in [("integer", "SERIAL"), ("bigint", "BIGSERIAL"), ("smallint", "SMALLSERIAL")] {
            let sql = generic_create(Dialect::Pg, Dialect::Pg, "t", &[pg_col("id", ty, seq, false)]);
            assert!(sql.contains(&format!("\"id\" {want}")), "{sql}");
            assert!(!sql.contains(ty), "{sql}");
            assert!(!sql.contains("NOT NULL"), "{sql}");
            assert!(!sql.contains("DEFAULT"), "{sql}");
        }
    }

    #[test]
    fn a_quoted_mysql_default_survives_a_dump_to_mysql_and_to_postgres() {
        let c = ColumnInfo { default: Some("'abc'".into()), ..pg_col("s", "varchar(20)", None, true) };
        assert!(generic_create(Dialect::My, Dialect::My, "t", std::slice::from_ref(&c)).contains("`s` varchar(20) DEFAULT 'abc'"));
        assert!(generic_create(Dialect::My, Dialect::Pg, "t", &[c]).contains("DEFAULT 'abc'"));
    }

    fn identity_col(kind: char) -> ColumnInfo {
        ColumnInfo { identity: Some(kind), ..pg_col("id", "bigint", None, false) }
    }

    #[test]
    fn pg_to_pg_keeps_identity_columns() {
        let sql = generic_create(Dialect::Pg, Dialect::Pg, "t", &[identity_col('a')]);
        assert!(sql.contains("\"id\" bigint GENERATED ALWAYS AS IDENTITY"), "{sql}");
        assert!(!sql.contains("NOT NULL") && !sql.contains("DEFAULT"), "{sql}");
        let sql = generic_create(Dialect::Pg, Dialect::Pg, "t", &[identity_col('d')]);
        assert!(sql.contains("\"id\" bigint GENERATED BY DEFAULT AS IDENTITY"), "{sql}");
        assert!(!sql.contains("NOT NULL") && !sql.contains("DEFAULT AS IDENTITY,"), "{sql}");
    }

    #[test]
    fn identity_maps_to_auto_increment_elsewhere() {
        let key = ColumnInfo { primary_key: true, ..identity_col('a') };
        let sql = generic_create(Dialect::Pg, Dialect::My, "t", &[key]);
        assert!(sql.contains("AUTO_INCREMENT"), "{sql}");
        assert!(is_serial_default(&identity_col('d')));
    }

    #[test]
    fn mysql_keeps_auto_increment_on_the_first_primary_key_only() {
        let key = ColumnInfo { primary_key: true, ..pg_col("id", "integer", Some("nextval('t_id_seq'::regclass)"), false) };
        let other = ColumnInfo { name: "n".into(), ..identity_col('d') };
        let sql = generic_create(Dialect::Pg, Dialect::My, "t", &[key.clone(), other.clone()]);
        assert_eq!(sql.matches("AUTO_INCREMENT").count(), 1, "{sql}");
        assert!(sql.contains("`id` INT AUTO_INCREMENT"), "{sql}");
        assert!(sql.contains("`n` BIGINT NOT NULL"), "{sql}");
        let sql = generic_create(Dialect::Pg, Dialect::My, "t", &[other]);
        assert!(!sql.contains("AUTO_INCREMENT"), "{sql}");
        assert!(sql.contains("`n` BIGINT NOT NULL"), "{sql}");
        let second = ColumnInfo { name: "id2".into(), ..key };
        let sql = generic_create(Dialect::Pg, Dialect::My, "t", &[ColumnInfo { name: "id1".into(), ..second.clone() }, second.clone()]);
        assert_eq!(sql.matches("AUTO_INCREMENT").count(), 1, "{sql}");
        // A serial column that is not the first column of a composite PK cannot keep it
        // (MySQL error 1075): PRIMARY KEY (order_id, n) with n serial.
        let order_id = ColumnInfo { primary_key: true, ..pg_col("order_id", "integer", None, false) };
        let n = ColumnInfo { name: "n".into(), ..second };
        let sql = generic_create(Dialect::Pg, Dialect::My, "lines", &[order_id, n]);
        assert!(!sql.contains("AUTO_INCREMENT"), "{sql}");
        assert!(sql.contains("`n` INT NOT NULL"), "{sql}");
    }

    #[test]
    fn overriding_system_value_only_when_asked() {
        let cols = vec!["id".to_string()];
        let rows = vec![vec![Some("1".to_string())]];
        let on = insert_statements(Dialect::Pg, "\"t\"", &cols, &rows, &[], true).unwrap();
        assert_eq!(on, vec!["INSERT INTO \"t\" (\"id\") OVERRIDING SYSTEM VALUE VALUES ('1')".to_string()]);
        let off = insert_statements(Dialect::Pg, "\"t\"", &cols, &rows, &[], false).unwrap();
        assert!(!off[0].contains("OVERRIDING SYSTEM VALUE"), "{off:?}");
        let my = insert_statements(Dialect::My, "`t`", &cols, &rows, &[], true).unwrap();
        assert!(!my[0].contains("OVERRIDING"), "{my:?}");
    }

    #[test]
    fn tagged_values_have_strict_writing_rules() {
        let cols = vec!["d".to_string()];
        let one = |d: Dialect, v: &str| insert_statements(d, "b", &cols, &[vec![Some(v.to_string())]], &[Bin::Tagged], false);
        for bad in ["", "x1", "iabc", "i", "i-", "i1 OR 1", "rNaN", "r1; DROP TABLE b", "r", "bzz", "b0", "tzz", "t0", "tit's"] {
            assert!(one(Dialect::Sqlite, bad).is_err(), "{bad:?}");
        }
        assert!(one(Dialect::Sqlite, "b00ff").unwrap()[0].ends_with("(X'00ff')"));
        assert!(one(Dialect::Sqlite, "i-123").unwrap()[0].ends_with("(-123)"));
        assert!(one(Dialect::Sqlite, "r1.5").unwrap()[0].ends_with("(1.5)"));
        assert!(one(Dialect::Sqlite, "r5").unwrap()[0].ends_with("(5.0)"));
        assert!(one(Dialect::Sqlite, "rinf").unwrap()[0].ends_with("(9e999)"));
        assert!(one(Dialect::Sqlite, "r-inf").unwrap()[0].ends_with("(-9e999)"));
        assert!(one(Dialect::Sqlite, "t69742773").unwrap()[0].ends_with("(CAST(X'69742773' AS TEXT))"));
        assert!(one(Dialect::Pg, "t6162").unwrap()[0].ends_with("(decode('6162','hex'))"));
        assert!(one(Dialect::My, "i12").unwrap()[0].ends_with("(X'3132')"));
        assert!(one(Dialect::Pg, "iabc").unwrap()[0].ends_with("(decode('616263','hex'))"));
        assert!(one(Dialect::Pg, "zab").is_err());
    }

    const BL_SEED: &str = "CREATE TABLE bl (id INTEGER PRIMARY KEY, d BLOB, s TEXT); \
        INSERT INTO bl VALUES (1, 'text in blob', 'a'), (2, 123, '123'), (3, 1.5, '1.5'), (4, X'00ff10', 'blob'), \
        (5, X'', 'empty'), (6, NULL, NULL), (7, 5.0, '5.0'), (8, -7, 'it''s'), (9, 'it''s', 'q'), \
        (11, 0.1 + 0.2, 'r16'), (12, 1e308, 'big real'), (13, -1.7976931348623157e308, '-max'), (14, 9e999, 'inf'), \
        (15, CAST(X'610062' AS TEXT), 'nul text'), (16, CAST(X'61ff62' AS TEXT), 'bad utf8')";

    async fn bl_rows(pool: &db::Pool) -> Vec<Vec<Option<String>>> {
        db::query_rows(pool, "SELECT id, typeof(d), CASE typeof(d) WHEN 'real' THEN printf('%!.17g', d) ELSE hex(d) END, typeof(s), quote(s) FROM bl ORDER BY id").await.unwrap().rows
    }

    #[tokio::test]
    async fn sqlite_binary_columns_keep_storage_class() {
        let dir = std::env::temp_dir().join(format!("kura-class-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, _) = sqlite_file(&dir, "a.db").await;
        let (b, _) = sqlite_file(&dir, "b.db").await;
        let big = "AB".repeat(10_000);
        let db::Pool::Sqlite(ap) = &a else { unreachable!() };
        sqlx::raw_sql(BL_SEED).execute(ap).await.unwrap();
        sqlx::raw_sql(&format!("INSERT INTO bl VALUES (10, X'{big}', 'big')")).execute(ap).await.unwrap();

        let tables = db::list_tables(&a).await.unwrap();
        let opt = DumpOptions { structure: true, data: true, drop: false };
        let stmts = dump(&a, &tables, Dialect::Sqlite, &opt).await.unwrap();
        db::run_in_transaction(&b, &stmts).await.unwrap();

        let (left, right) = (bl_rows(&a).await, bl_rows(&b).await);
        assert_eq!(left.len(), 16);
        assert_eq!(left, right);
        let types: Vec<_> = right.iter().map(|r| r[1].clone().unwrap()).collect();
        assert_eq!(types, ["text", "integer", "real", "blob", "blob", "null", "real", "integer", "text", "blob", "real", "real", "real", "real", "text", "text"]);
        assert_eq!(right[3][3].as_deref(), Some("text"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn sqlite_binary_columns_copy_as_bytes_to_pg_and_mysql() {
        let dir = std::env::temp_dir().join(format!("kura-cross-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, _) = sqlite_file(&dir, "a.db").await;
        let db::Pool::Sqlite(ap) = &a else { unreachable!() };
        sqlx::raw_sql(BL_SEED).execute(ap).await.unwrap();
        let tables = db::list_tables(&a).await.unwrap();
        let opt = DumpOptions { structure: false, data: true, drop: false };
        let text_hex = "7465787420696e20626c6f62"; // 'text in blob'
        for (to, wrap) in [(Dialect::Pg, "decode('{}','hex')"), (Dialect::My, "x'{}'")] {
            let stmts = dump(&a, &tables, to, &opt).await.unwrap();
            let all = stmts.join("\n").to_ascii_lowercase();
            assert!(all.contains(&wrap.replace("{}", text_hex)), "{all}");
            assert!(all.contains(&wrap.replace("{}", "313233")), "{all}"); // 123
            assert!(all.contains(&wrap.replace("{}", "00ff10")), "{all}");
            assert!(all.contains(&wrap.replace("{}", "")), "{all}"); // empty blob
            assert!(all.contains(", null, null)"), "{all}");
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn pg_to_pg_keeps_plain_columns() {
        let sql = generic_create(Dialect::Pg, Dialect::Pg, "t", &[pg_col("n", "integer", Some("5"), false), pg_col("s", "character varying(20)", None, true)]);
        assert!(sql.contains("\"n\" integer NOT NULL DEFAULT 5"), "{sql}");
        assert!(sql.contains("\"s\" character varying(20)"), "{sql}");
        assert!(!sql.contains("SERIAL"), "{sql}");
    }

    #[tokio::test]
    async fn sqlite_restore_path_keeps_blob_affinity_columns_and_backslashes() {
        let dir = std::env::temp_dir().join(format!("kura-restore-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, _) = sqlite_file(&dir, "a.db").await;
        let (b, _) = sqlite_file(&dir, "b.db").await;
        let db::Pool::Sqlite(ap) = &a else { unreachable!() };
        let big = "CD".repeat(5_000);
        sqlx::raw_sql(&format!(
            "CREATE TABLE t2 (id INTEGER PRIMARY KEY, d BLOB_DATA, u, s TEXT); \
             INSERT INTO t2 VALUES (1, X'00FF', X'01', 'a\\'), (2, X'{big}', 'x', 'x -- secret' || char(10) || 'more'), \
             (3, NULL, 2, 'b\\'), (4, X'', 'tail', 'tail;x')"
        ))
        .execute(ap)
        .await
        .unwrap();
        let tables = db::list_tables(&a).await.unwrap();
        let opt = DumpOptions { structure: true, data: true, drop: false };
        let stmts = dump(&a, &tables, Dialect::Sqlite, &opt).await.unwrap();
        // The /restore route: write the script, split it as SQLite lexes, run it.
        let script = script_text("t2", Dialect::Sqlite, &stmts);
        db::run_in_transaction(&b, &split_sql_for(Dialect::Sqlite, &script)).await.unwrap();
        let q = "SELECT id, typeof(d), hex(d), typeof(u), hex(u), typeof(s), hex(s) FROM t2 ORDER BY id";
        let (left, right) = (db::query_all(&a, q).await.unwrap().rows, db::query_all(&b, q).await.unwrap().rows);
        assert_eq!(left.len(), 4);
        assert_eq!(left, right);
        assert_eq!(right[1][2].as_deref().map(str::len), Some(10_000));
        std::fs::remove_dir_all(dir).ok();
    }
}
