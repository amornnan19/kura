//! Typed shapes of what `Core` returns (it speaks `serde_json::Value`), so the UI code
//! reads fields instead of indexing JSON by string.

use crate::store::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

/// A saved connection as listed: the stored fields minus the password, plus two flags.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct ConnItem {
    #[serde(flatten)]
    pub conn: Connection,
    #[serde(default)]
    pub has_password: bool,
    #[serde(default)]
    pub connected: bool,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct ConnList {
    pub connections: Vec<ConnItem>,
    #[serde(default)]
    pub groups: Vec<String>,
}

/// The saved statements, newest first, from `Core::history`.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct HistoryList {
    pub history: Vec<crate::store::HistoryEntry>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct TableEntry {
    #[serde(default)]
    pub schema: String,
    pub name: String,
    /// "table" or "view"
    #[serde(default)]
    pub kind: String,
}

impl TableEntry {
    pub fn label(&self) -> String {
        if self.schema.is_empty() || self.schema == "public" || self.schema == "main" {
            self.name.clone()
        } else {
            format!("{}.{}", self.schema, self.name)
        }
    }
}

/// What opening a session returns.
#[derive(Deserialize, Clone, Debug)]
pub struct Opened {
    pub connection: ConnItem,
    pub tables: Vec<TableEntry>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Col {
    pub name: String,
    #[serde(default)]
    pub data_type: String,
    #[serde(default)]
    pub primary_key: bool,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Page {
    pub columns: Vec<Col>,
    pub rows: Vec<Vec<Option<String>>>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub page: u64,
    #[serde(default)]
    pub page_size: u64,
    #[serde(default)]
    pub sql: String,
}

/// One statement's result, from the SQL tab.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct StmtResult {
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub rows: Vec<Vec<Option<String>>>,
    #[serde(default)]
    pub affected: u64,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct QueryOutcome {
    #[serde(default)]
    pub results: Vec<StmtResult>,
    #[serde(default)]
    pub ms: u64,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Committed {
    #[serde(default)]
    pub affected: u64,
    #[serde(default)]
    pub sql: Vec<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Tested {
    pub ms: u64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct SafeSet {
    pub safe_mode: u8,
}

/// A table read for export: every row that matched, up to `cap`.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct TableData {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub cap: u64,
}

/// The tables of a connection, from `Core::tables`.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct TableList {
    pub tables: Vec<TableEntry>,
}

/// The columns of a table, from `Core::table_structure`.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct Structure {
    pub columns: Vec<Col>,
}

/// A column as `Core::table_structure` lists it.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
pub struct StructCol {
    pub name: String,
    #[serde(default)]
    pub data_type: String,
    #[serde(default)]
    pub nullable: bool,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub primary_key: bool,
    /// MySQL `EXTRA` (`auto_increment`, `on update …`); empty on the other databases.
    #[serde(default)]
    pub extra: String,
}

/// The full columns of a table, for the structure view.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct StructureFull {
    pub columns: Vec<StructCol>,
}

/// A column as the structure forms edit it; turned into `ops::ColumnDef` for `Core::ddl`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ColSpec {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default: String,
    pub primary_key: bool,
}

impl ColSpec {
    fn to_def(&self) -> crate::ops::ColumnDef {
        crate::ops::ColumnDef {
            name: self.name.clone(),
            data_type: self.data_type.clone(),
            nullable: self.nullable,
            default: self.default.clone(),
            primary_key: self.primary_key,
        }
    }
}

/// One structure change, as `Core::ddl` takes it.
#[derive(Clone, Debug, PartialEq)]
pub enum DdlSpec {
    AddColumn(ColSpec),
    RenameColumn { from: String, to: String },
    DropColumn(String),
    AlterColumn { name: String, col: ColSpec },
    RenameTable(String),
    CreateTable { name: String, columns: Vec<ColSpec> },
    DropTable,
    TruncateTable,
}

impl DdlSpec {
    pub fn to_op(&self) -> crate::ops::Ddl {
        use crate::ops::Ddl;
        match self {
            DdlSpec::AddColumn(c) => Ddl::AddColumn { column: c.to_def() },
            DdlSpec::RenameColumn { from, to } => Ddl::RenameColumn { from: from.clone(), to: to.clone() },
            DdlSpec::DropColumn(n) => Ddl::DropColumn { name: n.clone() },
            DdlSpec::AlterColumn { name, col } => Ddl::AlterColumn { name: name.clone(), column: col.to_def() },
            DdlSpec::RenameTable(to) => Ddl::RenameTable { to: to.clone() },
            DdlSpec::CreateTable { name, columns } => Ddl::CreateTable { name: name.clone(), columns: columns.iter().map(ColSpec::to_def).collect() },
            DdlSpec::DropTable => Ddl::DropTable,
            DdlSpec::TruncateTable => Ddl::TruncateTable,
        }
    }
}

/// A structure change on one table (or a new table): what is sent, previewed and confirmed.
#[derive(Clone, Debug, PartialEq)]
pub struct DdlReq {
    /// The table changed; None for a new table.
    pub entry: Option<TableEntry>,
    pub schema: String,
    pub ops: Vec<DdlSpec>,
    /// What the status line says once it is done ("Added column x").
    pub what: String,
}

/// What `Core::ddl` returns: the statements, and (once they ran) the tables as they are now.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct DdlDone {
    #[serde(default)]
    pub sql: Vec<String>,
    #[serde(default)]
    pub tables: Option<Vec<TableEntry>>,
}

/// A sync from the connection `source` into `target`.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncReq {
    pub source: String,
    pub target: String,
    pub target_name: String,
    pub target_driver: String,
    /// Empty = every table of the source.
    pub tables: Vec<String>,
    pub structure: bool,
    pub data: bool,
    pub drop: bool,
}

/// What `Core::sync` returns: the statements of a preview, or the counts of a run.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct SyncOut {
    #[serde(default)]
    pub sql: Vec<String>,
    #[serde(default)]
    pub tables: u64,
    #[serde(default)]
    pub statements: u64,
    #[serde(default)]
    pub ms: u64,
}

/// Which call of `Core::sync` a request is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SyncStep {
    /// The statements, for the user to read.
    Show,
    /// The statements, to count them for the Safe Mode question.
    Count,
    /// The sync itself.
    Run { confirmed: bool },
}

/// What an import or a restore returns: how much ran, and the tables as they are now.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct Ran {
    #[serde(default)]
    pub rows: u64,
    #[serde(default)]
    pub statements: u64,
    #[serde(default)]
    pub ms: u64,
    #[serde(default)]
    pub tables: Vec<TableEntry>,
}

/// A file the app wrote: where, how big, how many rows, and the row cap when the data was cut by it.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub path: String,
    pub bytes: usize,
    pub rows: usize,
    pub cap: Option<u64>,
}

/// One edit queued on a data tab. Turned into the JSON `Core::commit` takes.
#[derive(Clone, Debug, PartialEq)]
pub enum ChangeSpec {
    Update { key: Vec<(String, Option<String>)>, set: Vec<(String, Option<String>)> },
    Insert { values: Vec<(String, Option<String>)> },
    Delete { key: Vec<(String, Option<String>)> },
}

fn map(pairs: &[(String, Option<String>)]) -> Value {
    Value::Object(pairs.iter().map(|(k, v)| (k.clone(), v.as_ref().map_or(Value::Null, |s| json!(s)))).collect())
}

impl ChangeSpec {
    pub fn to_json(&self) -> Value {
        match self {
            ChangeSpec::Update { key, set } => json!({ "kind": "update", "key": map(key), "set": map(set) }),
            ChangeSpec::Insert { values } => json!({ "kind": "insert", "values": map(values) }),
            ChangeSpec::Delete { key } => json!({ "kind": "delete", "key": map(key) }),
        }
    }
}

/// A filter as the web sends it: `{column, op, value}`.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterSpec {
    pub column: String,
    pub op: String,
    pub value: String,
}

/// The filter operators `db::filter_sql` understands.
pub const FILTER_OPS: [&str; 12] = [
    "not contains", "starts with", "is not null", "is null", "contains", ">=", "<=", "<>", "=", ">", "<", "in",
];

pub fn filters_json(f: &[FilterSpec]) -> String {
    if f.is_empty() {
        return String::new();
    }
    Value::Array(f.iter().map(|f| json!({ "column": f.column, "op": f.op, "value": f.value })).collect()).to_string()
}

fn skip_chars(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or("", |(i, _)| &s[i..])
}

/// Parse the filter line: `column op value`, several clauses joined by ` && `.
/// The column is the longest column name the line starts with.
pub fn parse_filters(line: &str, columns: &[Col]) -> Result<Vec<FilterSpec>, String> {
    let mut out = Vec::new();
    for clause in line.split(" && ").map(str::trim).filter(|c| !c.is_empty()) {
        let lower = clause.to_lowercase();
        let col = columns
            .iter()
            .filter(|c| {
                let n = c.name.to_lowercase();
                lower.starts_with(&n) && lower[n.len()..].starts_with(' ')
            })
            .max_by_key(|c| c.name.len())
            .ok_or_else(|| format!("Unknown column in \"{clause}\". Use: column op value"))?;
        let rest = skip_chars(clause, col.name.chars().count()).trim();
        let rest_lower = rest.to_lowercase();
        let op = FILTER_OPS
            .iter()
            .find(|op| {
                rest_lower.starts_with(**op)
                    && (rest_lower.len() == op.len() || !op.chars().all(|c| c.is_alphabetic() || c == ' ') || rest_lower[op.len()..].starts_with(' '))
            })
            .ok_or_else(|| format!("Unknown operator in \"{clause}\". Operators: {}", FILTER_OPS.join(", ")))?;
        let value = skip_chars(rest, op.len()).trim().to_string();
        out.push(FilterSpec { column: col.name.clone(), op: (*op).to_string(), value });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(names: &[&str]) -> Vec<Col> {
        names.iter().map(|n| Col { name: (*n).into(), ..Default::default() }).collect()
    }

    #[test]
    fn filter_line_parses_ops_and_values() {
        let c = cols(&["id", "name", "created at"]);
        let f = parse_filters("name contains an && id >= 3 && created at is null", &c).unwrap();
        assert_eq!(f.len(), 3);
        assert_eq!((f[0].column.as_str(), f[0].op.as_str(), f[0].value.as_str()), ("name", "contains", "an"));
        assert_eq!((f[1].column.as_str(), f[1].op.as_str(), f[1].value.as_str()), ("id", ">=", "3"));
        assert_eq!((f[2].column.as_str(), f[2].op.as_str(), f[2].value.as_str()), ("created at", "is null", ""));
        let f = parse_filters("name not contains x", &c).unwrap();
        assert_eq!(f[0].op, "not contains");
        assert!(parse_filters("", &c).unwrap().is_empty());
        assert!(parse_filters("nope = 1", &c).is_err());
        assert!(parse_filters("name ~~ 1", &c).is_err());
        assert!(parse_filters("name", &c).is_err());
    }

    #[test]
    fn change_spec_matches_the_commit_json() {
        let c = ChangeSpec::Update { key: vec![("id".into(), Some("1".into()))], set: vec![("name".into(), None)] };
        assert_eq!(c.to_json(), json!({ "kind": "update", "key": { "id": "1" }, "set": { "name": null } }));
        let parsed: Vec<crate::db::Change> = serde_json::from_value(json!([c.to_json()])).unwrap();
        assert_eq!(parsed.len(), 1);
    }
}
