//! Structure changes, import, backup (dump), restore and sync, plus the Safe Mode write check.

use crate::db::{self, quote_ident, quote_literal, table_ref, ColumnInfo, Dialect, Pool, TableInfo};
use serde::Deserialize;

// ---------------------------------------------------------------- splitting & safe mode

/// Split a SQL script into statements, respecting quotes, comments and Postgres $tag$ strings.
pub fn split_sql(sql: &str) -> Vec<String> {
    split_sql_with(sql, true, true)
}

/// `split_sql` with the dialect-specific lexing switchable: MySQL-style `\'` escapes
/// and Postgres `$tag$` strings.
fn split_sql_with(sql: &str, backslash_escapes: bool, dollar_quotes: bool) -> Vec<String> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '\'' || c == '"' || c == '`' {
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
            if !cur.trim().is_empty() {
                out.push(cur.trim().to_string());
            }
            cur.clear();
            i += 1;
            continue;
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
    let has = |k: &str| words.iter().any(|w| *w == k);
    match words.first().copied().unwrap_or("") {
        "select" => has("into"),
        "explain" => has("analyze") || has("analyse"),
        "show" | "describe" | "desc" | "values" | "table" => false,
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

/// INSERT statements for `rows`. `binary[i]` marks column `i` as holding hex text that is
/// written as a binary literal (a short or empty slice means "not binary").
pub fn insert_statements(d: Dialect, target: &str, columns: &[String], rows: &[Vec<Option<String>>], binary: &[bool]) -> anyhow::Result<Vec<String>> {
    let cols = columns.iter().map(|c| quote_ident(d, c)).collect::<Vec<_>>().join(", ");
    rows.chunks(INSERT_BATCH)
        .map(|chunk| {
            let vals = chunk
                .iter()
                .map(|r| {
                    let cells = r
                        .iter()
                        .enumerate()
                        .map(|(i, v)| match v.as_deref() {
                            None => Ok("NULL".to_string()),
                            Some(s) if binary.get(i).copied().unwrap_or(false) => db::blob_literal(d, s),
                            Some(s) => Ok(quote_literal(d, s)),
                        })
                        .collect::<anyhow::Result<Vec<_>>>()?;
                    Ok(format!("({})", cells.join(", ")))
                })
                .collect::<anyhow::Result<Vec<_>>>()?
                .join(", ");
            Ok(format!("INSERT INTO {target} ({cols}) VALUES {vals}"))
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
    out.extend(insert_statements(d, &target, &b.columns, &rows, &[])?);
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
    c.default.as_deref().map(|d| d.to_ascii_lowercase().starts_with("nextval(")).unwrap_or(false)
        || c.data_type.to_ascii_lowercase().contains("auto_increment")
}

fn simple_default(d: &str) -> bool {
    let d = d.trim();
    d.parse::<f64>().is_ok() || (d.starts_with('\'') && d.ends_with('\'') && !d.contains("::")) || d.eq_ignore_ascii_case("null")
}

/// CREATE TABLE built from column facts (Postgres, and any cross-database copy).
fn generic_create(from: Dialect, to: Dialect, name: &str, cols: &[ColumnInfo]) -> String {
    let mut parts = Vec::new();
    for c in cols {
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
            if opt.drop {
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
        }
        if opt.data {
            // Binary columns are hex-encoded by the database so no byte is lost on the way.
            let select_list = if cols.is_empty() {
                "*".to_string()
            } else {
                cols.iter()
                    .map(|c| if db::is_binary_type(&c.data_type) { db::hex_select_expr(from, &c.name) } else { quote_ident(from, &c.name) })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let r = db::query_all(pool, &format!("SELECT {select_list} FROM {}", table_ref(from, &t.schema, &t.name))).await?;
            if !r.rows.is_empty() {
                let colnames: Vec<String> = if r.columns.is_empty() { cols.iter().map(|c| c.name.clone()).collect() } else { r.columns.clone() };
                let binary: Vec<bool> = colnames
                    .iter()
                    .map(|n| cols.iter().find(|c| &c.name == n).is_some_and(|c| db::is_binary_type(&c.data_type)))
                    .collect();
                let rows: Vec<Vec<Option<String>>> = r
                    .rows
                    .into_iter()
                    .map(|row| {
                        row.into_iter()
                            .enumerate()
                            .map(|(i, v)| match cols.iter().find(|c| Some(&c.name) == colnames.get(i)) {
                                Some(_) if binary[i] => v,
                                Some(c) => convert_value(from, to, c, v),
                                None => v,
                            })
                            .collect()
                    })
                    .collect();
                out.extend(insert_statements(to, &target, &colnames, &rows, &binary)?);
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
        let sql = insert_statements(Dialect::Pg, "\"b\"", &cols, &rows, &[false, true]).unwrap();
        assert_eq!(sql, vec!["INSERT INTO \"b\" (\"id\", \"d\") VALUES ('1', decode('00ff','hex')), ('2', NULL)".to_string()]);
        let bad = vec![vec![Some("1".to_string()), Some("zz".to_string())]];
        assert!(insert_statements(Dialect::Sqlite, "b", &cols, &bad, &[false, true]).is_err());
    }

    fn pg_col(name: &str, ty: &str, default: Option<&str>, nullable: bool) -> ColumnInfo {
        ColumnInfo { name: name.into(), data_type: ty.into(), nullable, default: default.map(String::from), primary_key: false }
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
    fn pg_to_pg_keeps_plain_columns() {
        let sql = generic_create(Dialect::Pg, Dialect::Pg, "t", &[pg_col("n", "integer", Some("5"), false), pg_col("s", "character varying(20)", None, true)]);
        assert!(sql.contains("\"n\" integer NOT NULL DEFAULT 5"), "{sql}");
        assert!(sql.contains("\"s\" character varying(20)"), "{sql}");
        assert!(!sql.contains("SERIAL"), "{sql}");
    }
}
