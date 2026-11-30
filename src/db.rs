//! Database access for the three supported drivers.
//!
//! Every statement goes through the text protocol (`sqlx::raw_sql`), so each value
//! arrives as its text form and is shown as a string (or null), whatever its type.

use crate::store::Connection;
use futures_util::future::BoxFuture;
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::mysql::{MySqlConnectOptions, MySqlPool, MySqlPoolOptions, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgSslMode};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use sqlx::{Column, Either, Row, TypeInfo, ValueRef};
use std::time::{Duration, Instant};

/// Default ports filled into the connection form.
pub const PG_DEFAULT_PORT: u16 = 5432;
pub const MYSQL_DEFAULT_PORT: u16 = 3306;
/// Rows per page in the table data view.
pub const PAGE_SIZE: u64 = 300;
/// Most rows kept from one statement in the SQL editor.
pub const QUERY_ROW_CAP: usize = 10_000;
/// Most rows one table export returns.
pub const EXPORT_ROW_CAP: usize = 1_000_000;
/// Seconds to wait when connecting.
pub const CONNECT_TIMEOUT_SECS: u64 = 10;

#[derive(Clone)]
pub enum Pool {
    Sqlite(SqlitePool),
    Pg(PgPool),
    My(MySqlPool),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Dialect {
    Sqlite,
    Pg,
    My,
}

impl Pool {
    pub fn dialect(&self) -> Dialect {
        match self {
            Pool::Sqlite(_) => Dialect::Sqlite,
            Pool::Pg(_) => Dialect::Pg,
            Pool::My(_) => Dialect::My,
        }
    }
}

pub async fn connect(c: &Connection) -> anyhow::Result<Pool> {
    connect_with(c, false).await
}

/// Like `connect`, for running user SQL that must not change anything. SQLite is opened
/// read-only at file level; Postgres and MySQL get their guarantee from `run_sql_readonly`.
pub async fn connect_ro(c: &Connection) -> anyhow::Result<Pool> {
    connect_with(c, true).await
}

async fn connect_with(c: &Connection, read_only: bool) -> anyhow::Result<Pool> {
    let timeout = Duration::from_secs(CONNECT_TIMEOUT_SECS);
    match c.driver.as_str() {
        "sqlite" => {
            let path = shellexpand(&c.file);
            if path.is_empty() {
                anyhow::bail!("Choose a SQLite database file");
            }
            let mut opts = SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(false);
            if read_only {
                opts = opts.read_only(true).pragma("query_only", "ON");
            }
            let pool = SqlitePoolOptions::new()
                .max_connections(4)
                .acquire_timeout(timeout)
                .connect_with(opts)
                .await?;
            Ok(Pool::Sqlite(pool))
        }
        "postgres" => {
            let mut opts = PgConnectOptions::new()
                .host(if c.host.is_empty() { "127.0.0.1" } else { &c.host })
                .port(c.port.unwrap_or(PG_DEFAULT_PORT))
                .username(if c.user.is_empty() { "postgres" } else { &c.user })
                .ssl_mode(if c.ssl { PgSslMode::Require } else { PgSslMode::Prefer });
            if !c.password.is_empty() {
                opts = opts.password(&c.password);
            }
            if !c.database.is_empty() {
                opts = opts.database(&c.database);
            }
            let pool = PgPoolOptions::new()
                .max_connections(4)
                .acquire_timeout(timeout)
                .connect_with(opts)
                .await?;
            Ok(Pool::Pg(pool))
        }
        "mysql" => {
            let mut opts = MySqlConnectOptions::new()
                .host(if c.host.is_empty() { "127.0.0.1" } else { &c.host })
                .port(c.port.unwrap_or(MYSQL_DEFAULT_PORT))
                .username(if c.user.is_empty() { "root" } else { &c.user })
                .ssl_mode(if c.ssl { MySqlSslMode::Required } else { MySqlSslMode::Preferred });
            if !c.password.is_empty() {
                opts = opts.password(&c.password);
            }
            if !c.database.is_empty() {
                opts = opts.database(&c.database);
            }
            let pool = MySqlPoolOptions::new()
                .max_connections(4)
                .acquire_timeout(timeout)
                .connect_with(opts)
                .await?;
            Ok(Pool::My(pool))
        }
        other => anyhow::bail!("Unsupported driver: {other}"),
    }
}

fn shellexpand(p: &str) -> String {
    let p = p.trim();
    if let Some(rest) = p.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest).to_string_lossy().into_owned();
        }
    }
    p.to_string()
}

/// One statement's outcome in the SQL editor.
#[derive(Serialize, Default, Clone)]
pub struct StatementResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub affected: u64,
    pub truncated: bool,
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(2 + bytes.len() * 2);
    s.push_str("0x");
    for b in bytes.iter().take(4096) {
        s.push_str(&format!("{b:02X}"));
    }
    if bytes.len() > 4096 {
        s.push('…');
    }
    s
}

macro_rules! row_to_strings {
    ($row:expr) => {{
        let row = $row;
        let n = row.columns().len();
        let mut out: Vec<Option<String>> = Vec::with_capacity(n);
        for i in 0..n {
            let (is_null, is_blob) = match row.try_get_raw(i) {
                Ok(raw) => {
                    let name = raw.type_info().name().to_ascii_uppercase();
                    (raw.is_null(), name.contains("BLOB") || name == "BYTEA" || name.contains("BINARY"))
                }
                Err(_) => (true, false),
            };
            if is_null {
                out.push(None);
                continue;
            }
            if is_blob {
                if let Ok(b) = row.try_get_unchecked::<Vec<u8>, _>(i) {
                    out.push(Some(match String::from_utf8(b.clone()) {
                        Ok(s) if !s.contains('\0') => s,
                        _ => hex(&b),
                    }));
                    continue;
                }
            }
            match row.try_get_unchecked::<String, _>(i) {
                Ok(s) => out.push(Some(s)),
                Err(_) => match row.try_get_unchecked::<Vec<u8>, _>(i) {
                    Ok(b) => out.push(Some(hex(&b))),
                    Err(_) => out.push(Some("(unreadable)".into())),
                },
            }
        }
        out
    }};
}

macro_rules! run_many {
    ($pool:expr, $sql:expr, $cap:expr) => {{
        let mut results: Vec<StatementResult> = Vec::new();
        let mut cur = StatementResult::default();
        let mut stream = sqlx::raw_sql($sql).fetch_many($pool);
        while let Some(item) = stream.try_next().await? {
            match item {
                Either::Left(done) => {
                    cur.affected = done.rows_affected();
                    results.push(std::mem::take(&mut cur));
                }
                Either::Right(row) => {
                    if cur.columns.is_empty() {
                        cur.columns = row.columns().iter().map(|c| c.name().to_string()).collect();
                    }
                    if cur.rows.len() < $cap {
                        cur.rows.push(row_to_strings!(&row));
                    } else {
                        cur.truncated = true;
                    }
                }
            }
        }
        if !cur.columns.is_empty() || !cur.rows.is_empty() {
            results.push(cur);
        }
        results
    }};
}

/// Run one or more statements and return each one's result.
pub async fn run_sql(pool: &Pool, sql: &str) -> anyhow::Result<Vec<StatementResult>> {
    run_sql_cap(pool, sql, QUERY_ROW_CAP).await
}

/// Like `run_sql`, keeping at most `cap` rows per statement.
pub async fn run_sql_cap(pool: &Pool, sql: &str, cap: usize) -> anyhow::Result<Vec<StatementResult>> {
    let sql = sql.to_string();
    let results = match pool {
        Pool::Sqlite(p) => run_many!(p, &sql, cap),
        Pool::Pg(p) => run_many!(p, &sql, cap),
        Pool::My(p) if script_has_use(&sql) => run_my_detached(p, &sql, cap).await?,
        Pool::My(p) => run_many!(p, &sql, cap),
    };
    Ok(results)
}

/// Whether a statement starts with the word `USE`.
fn starts_with_use(stmt: &str) -> bool {
    let s = stmt.trim_start();
    s.get(..3).is_some_and(|w| w.eq_ignore_ascii_case("use")) && s[3..].starts_with(|c: char| c.is_whitespace() || c == '`')
}

/// Whether a MySQL script may contain a `USE`. Fails closed: the word `use` anywhere outside
/// quoted strings and identifiers counts, comments included (MySQL runs `/*!USE x*/` and a
/// `#` line is not split like `--`), because a false alarm only costs one reconnect.
fn script_has_use(sql: &str) -> bool {
    #[derive(PartialEq)]
    enum In {
        Code,
        Line,
        Block,
    }
    let chars: Vec<char> = sql.chars().collect();
    let mut state = In::Code;
    let mut word = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_alphanumeric() || c == '_' || c == '$' {
            word.push(c);
            i += 1;
            continue;
        }
        if word.eq_ignore_ascii_case("use") {
            return true;
        }
        word.clear();
        let next = chars.get(i + 1).copied();
        match state {
            In::Line if c == '\n' => state = In::Code,
            In::Block if c == '*' && next == Some('/') => {
                state = In::Code;
                i += 1;
            }
            In::Line | In::Block => {}
            In::Code if c == '#' || (c == '-' && next == Some('-')) => state = In::Line,
            In::Code if c == '/' && next == Some('*') => {
                state = In::Block;
                i += 1;
            }
            In::Code if matches!(c, '\'' | '"' | '`') => {
                i += 1;
                while i < chars.len() && chars[i] != c {
                    // A backslash escapes the next character inside a string.
                    i += if chars[i] == '\\' && c != '`' { 2 } else { 1 };
                }
            }
            In::Code => {}
        }
        i += 1;
    }
    word.eq_ignore_ascii_case("use")
}

/// Run a MySQL script that contains `USE` on one connection, then close that connection
/// instead of returning it to the pool: it may now sit on another database, and a later
/// request would silently run there.
async fn run_my_detached(p: &MySqlPool, sql: &str, cap: usize) -> anyhow::Result<Vec<StatementResult>> {
    let mut conn = p.acquire().await?;
    let res: anyhow::Result<Vec<StatementResult>> = async { Ok(run_many!(&mut *conn, sql, cap)) }.await;
    let _ = sqlx::Connection::close(conn.detach()).await;
    res
}

/// Statements MySQL refuses over the prepared-statement protocol (error 1295): `USE`,
/// `CREATE TRIGGER`, `DROP TRIGGER`. They run over the text protocol instead.
fn my_text_only(stmt: &str) -> bool {
    if starts_with_use(stmt) {
        return true;
    }
    let mut words = stmt.split_whitespace().map(|w| w.to_ascii_uppercase());
    match words.next().as_deref() {
        Some("DROP") => words.next().as_deref() == Some("TRIGGER"),
        Some("CREATE") => words.take(8).any(|w| w == "TRIGGER"),
        _ => false,
    }
}

/// `run_in_transaction` for MySQL. With `detach` (the script has a `USE`) the connection is
/// closed afterwards instead of going back to the pool.
async fn run_my_tx(p: &MySqlPool, statements: &[String], detach: bool) -> anyhow::Result<u64> {
    let mut conn = p.acquire().await?;
    let res: anyhow::Result<u64> = async {
        let mut affected = 0u64;
        let mut tx = sqlx::Connection::begin(&mut *conn).await?;
        for s in statements {
            if my_text_only(s) {
                let mut stream = sqlx::raw_sql(s).fetch_many(&mut *tx);
                while let Some(item) = stream.try_next().await? {
                    if let Either::Left(done) = item {
                        affected += done.rows_affected();
                    }
                }
            } else {
                affected += sqlx::query(s).persistent(false).execute(&mut *tx).await?.rows_affected();
            }
        }
        tx.commit().await?;
        Ok(affected)
    }
    .await;
    if detach {
        let _ = sqlx::Connection::close(conn.detach()).await;
    }
    res
}

/// Run one control statement (`BEGIN`, `ROLLBACK`...) over the text protocol and drain it.
/// Not `raw_sql(..).execute(&mut *conn)`: that makes the handler future fail the `Send` check.
macro_rules! ctl {
    ($conn:expr, $sql:expr) => {{
        async {
            let mut stream = sqlx::raw_sql($sql).fetch_many(&mut *$conn);
            while stream.try_next().await?.is_some() {}
            Ok::<(), sqlx::Error>(())
        }
        .await
    }};
}

/// Run user SQL so the database itself refuses any change. `pool` must come from `connect_ro`
/// and `split` is the script split into single statements (`ops::split_sql`).
///
/// SQLite: the pool is read-only at file level, so the whole script runs as is.
/// Postgres and MySQL: each statement runs alone in a READ ONLY transaction that is always
/// rolled back. A piece that is really two statements is refused by the server when it is
/// prepared, so a wrong split can never smuggle a second statement in. The prepare is only
/// a check; the statement then runs over the text protocol like `run_sql`, so values keep
/// their text form.
pub async fn run_sql_readonly(pool: &Pool, sql: &str, split: &[String]) -> anyhow::Result<Vec<StatementResult>> {
    match pool {
        Pool::Sqlite(_) => run_sql_cap(pool, sql, QUERY_ROW_CAP).await,
        Pool::Pg(p) => {
            let mut conn = p.acquire().await?;
            let mut out = Vec::new();
            for stmt in split {
                let r = pg_one_readonly(&mut conn, stmt).await;
                let _ = ctl!(conn, "ROLLBACK");
                out.extend(r?);
            }
            Ok(out)
        }
        Pool::My(p) => {
            let mut conn = p.acquire().await?;
            let mut out = Vec::new();
            let mut res = Ok(());
            for stmt in split {
                let r = my_one_readonly(&mut conn, stmt).await;
                let _ = ctl!(conn, "ROLLBACK");
                match r {
                    Ok(rows) => out.extend(rows),
                    Err(e) => {
                        res = Err(e);
                        break;
                    }
                }
            }
            // A `USE` leaves this connection on another database; don't hand it back to
            // the pool, or a later request would silently run there.
            if split.iter().any(|s| is_plain_use(s)) {
                let _ = sqlx::Connection::close(conn.detach()).await;
            }
            res.map(|()| out)
        }
    }
}

/// `USE name` and nothing else: one identifier, optionally quoted, optional `;`.
fn is_plain_use(stmt: &str) -> bool {
    let s = stmt.trim().trim_end_matches(';').trim_end();
    let Some(rest) = s.get(..3).filter(|w| w.eq_ignore_ascii_case("use")).map(|_| &s[3..]) else {
        return false;
    };
    if !rest.starts_with(char::is_whitespace) {
        return false;
    }
    let name = rest.trim();
    let name = name.strip_prefix('`').and_then(|n| n.strip_suffix('`')).unwrap_or(name);
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn pg_one_readonly<'a>(conn: &'a mut sqlx::PgConnection, stmt: &'a str) -> BoxFuture<'a, anyhow::Result<Vec<StatementResult>>> {
    Box::pin(async move {
    ctl!(conn, "BEGIN READ ONLY")?;
    sqlx::Executor::prepare(&mut *conn, stmt).await?;
    Ok(run_many!(&mut *conn, stmt, QUERY_ROW_CAP))
    })
}

fn my_one_readonly<'a>(conn: &'a mut sqlx::MySqlConnection, stmt: &'a str) -> BoxFuture<'a, anyhow::Result<Vec<StatementResult>>> {
    Box::pin(async move {
    // Re-applied before every statement: a statement could have flipped it back.
    ctl!(conn, "SET SESSION TRANSACTION READ ONLY")?;
    ctl!(conn, "START TRANSACTION READ ONLY")?;
    // `USE` is not allowed in the prepared-statement protocol. A plain `USE name` is a
    // single command that changes no data, so it skips the one-statement check.
    if !is_plain_use(stmt) {
        sqlx::Executor::prepare(&mut *conn, stmt).await?;
    }
    Ok(run_many!(&mut *conn, stmt, QUERY_ROW_CAP))
    })
}

/// Every row of a statement's first result set, with no cap (backups, sync).
pub async fn query_all(pool: &Pool, sql: &str) -> anyhow::Result<StatementResult> {
    let all = run_sql_cap(pool, sql, usize::MAX).await?;
    Ok(all.into_iter().find(|r| !r.columns.is_empty()).unwrap_or_default())
}

/// First result set of a statement (empty when it returns none).
pub async fn query_rows(pool: &Pool, sql: &str) -> anyhow::Result<StatementResult> {
    let all = run_sql(pool, sql).await?;
    Ok(all.into_iter().find(|r| !r.columns.is_empty()).unwrap_or_default())
}

/// Run statements in one transaction; everything is rolled back on the first error.
pub async fn run_in_transaction(pool: &Pool, statements: &[String]) -> anyhow::Result<u64> {
    let mut affected = 0u64;
    macro_rules! tx {
        ($p:expr) => {{
            let mut tx = $p.begin().await?;
            for s in statements {
                let r = sqlx::query(s).persistent(false).execute(&mut *tx).await?;
                affected += r.rows_affected();
            }
            tx.commit().await?;
        }};
    }
    match pool {
        Pool::Sqlite(p) => tx!(p),
        Pool::Pg(p) => tx!(p),
        Pool::My(p) => return run_my_tx(p, statements, statements.iter().any(|s| starts_with_use(s))).await,
    }
    Ok(affected)
}

/// Like `run_in_transaction`, but every statement flagged in `expect_one` must affect exactly
/// one row; otherwise the transaction is dropped (rolled back) and nothing is kept.
/// (sqlx connects to MySQL with CLIENT_FOUND_ROWS, so an UPDATE that sets identical values
/// still counts the matched row.)
pub async fn run_in_transaction_checked(pool: &Pool, statements: &[String], expect_one: &[bool]) -> anyhow::Result<u64> {
    let mut affected = 0u64;
    macro_rules! tx {
        ($p:expr) => {{
            let mut tx = $p.begin().await?;
            for (i, s) in statements.iter().enumerate() {
                let r = sqlx::query(s).persistent(false).execute(&mut *tx).await?;
                if expect_one.get(i).copied().unwrap_or(false) && r.rows_affected() != 1 {
                    anyhow::bail!(ROW_CHANGED);
                }
                affected += r.rows_affected();
            }
            tx.commit().await?;
        }};
    }
    match pool {
        Pool::Sqlite(p) => tx!(p),
        Pool::Pg(p) => tx!(p),
        Pool::My(p) => tx!(p),
    }
    Ok(affected)
}

// ---------------------------------------------------------------- SQL text helpers

pub fn quote_ident(d: Dialect, name: &str) -> String {
    match d {
        Dialect::My => format!("`{}`", name.replace('`', "``")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

pub fn quote_literal(d: Dialect, v: &str) -> String {
    match d {
        Dialect::My => format!("'{}'", v.replace('\\', "\\\\").replace('\'', "''")),
        _ => format!("'{}'", v.replace('\'', "''")),
    }
}

/// A JSON cell value as SQL text: null → NULL, booleans by dialect, everything else quoted.
pub fn value_literal(d: Dialect, v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => match d {
            Dialect::Pg => if *b { "TRUE".into() } else { "FALSE".into() },
            _ => if *b { "1".into() } else { "0".into() },
        },
        Value::String(s) => quote_literal(d, s),
        other => quote_literal(d, &other.to_string()),
    }
}

/// Whether a declared column type holds raw bytes (copied as hex, never as display text).
pub fn is_binary_type(data_type: &str) -> bool {
    let t = data_type.to_ascii_lowercase();
    let mut base = t.split('(').next().unwrap_or("").trim();
    for suffix in ["unsigned", "zerofill"] {
        base = base.strip_suffix(suffix).map(str::trim_end).unwrap_or(base);
    }
    matches!(base, "blob" | "tinyblob" | "mediumblob" | "longblob" | "bytea" | "binary" | "varbinary")
}

/// SELECT expression that makes the database itself hex-encode a binary column, aliased
/// back to the column name. NULL stays NULL (SQLite's `hex(NULL)` would give '').
pub fn hex_select_expr(d: Dialect, col: &str) -> String {
    let q = quote_ident(d, col);
    match d {
        Dialect::Sqlite => format!("CASE WHEN {q} IS NULL THEN NULL ELSE hex({q}) END AS {q}"),
        Dialect::My => format!("HEX({q}) AS {q}"),
        Dialect::Pg => format!("encode({q}, 'hex') AS {q}"),
    }
}

/// SQLite only: one tagged text per value of a blob-affinity column, so the storage class
/// survives the copy (`b` blob as hex, `i` integer, `r` real, `t` text as hex of its bytes;
/// NULL stays NULL). Text goes as hex so NUL bytes and invalid UTF-8 survive, and `%!.17g`
/// (not `%.17g`, which SQLite caps at 16 digits) keeps every real exact.
pub fn tagged_select_expr(col: &str) -> String {
    let q = quote_ident(Dialect::Sqlite, col);
    format!(
        "CASE typeof({q}) WHEN 'null' THEN NULL WHEN 'blob' THEN 'b' || hex({q}) WHEN 'integer' THEN 'i' || CAST({q} AS TEXT) \
         WHEN 'real' THEN 'r' || printf('%!.17g', {q}) ELSE 't' || hex({q}) END AS {q}"
    )
}

/// A binary literal for hex text produced by the database. Anything that is not an
/// even-length run of hex digits is refused rather than interpolated.
pub fn blob_literal(d: Dialect, hex: &str) -> anyhow::Result<String> {
    if !hex.len().is_multiple_of(2) ||!hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        anyhow::bail!("A binary value was not valid hex, so the copy was stopped");
    }
    Ok(match d {
        Dialect::Pg => format!("decode('{hex}','hex')"),
        _ => format!("X'{hex}'"),
    })
}

pub fn table_ref(d: Dialect, schema: &str, table: &str) -> String {
    if schema.is_empty() || d == Dialect::Sqlite {
        quote_ident(d, table)
    } else {
        format!("{}.{}", quote_ident(d, schema), quote_ident(d, table))
    }
}

// ---------------------------------------------------------------- catalogue

#[derive(Serialize, Clone)]
pub struct TableInfo {
    pub schema: String,
    pub name: String,
    pub kind: String,
}

pub async fn list_tables(pool: &Pool) -> anyhow::Result<Vec<TableInfo>> {
    let sql = match pool.dialect() {
        Dialect::Sqlite => "SELECT '' AS s, name, type FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
        Dialect::Pg => "SELECT table_schema, table_name, CASE WHEN table_type = 'VIEW' THEN 'view' ELSE 'table' END FROM information_schema.tables WHERE table_schema NOT IN ('pg_catalog','information_schema') ORDER BY (table_schema <> 'public'), table_schema, table_name",
        Dialect::My => "SELECT table_schema, table_name, CASE WHEN table_type = 'VIEW' THEN 'view' ELSE 'table' END FROM information_schema.tables WHERE table_schema = DATABASE() ORDER BY table_name",
    };
    let r = query_rows(pool, sql).await?;
    Ok(r.rows
        .into_iter()
        .map(|row| TableInfo {
            schema: row.first().cloned().flatten().unwrap_or_default(),
            name: row.get(1).cloned().flatten().unwrap_or_default(),
            kind: row.get(2).cloned().flatten().unwrap_or_default().to_lowercase(),
        })
        .collect())
}

#[derive(Serialize, Clone)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub primary_key: bool,
    /// Postgres identity column: `'a'` = ALWAYS, `'d'` = BY DEFAULT.
    #[serde(skip)]
    pub identity: Option<char>,
    /// MySQL `EXTRA` (`auto_increment`, `on update CURRENT_TIMESTAMP`, `DEFAULT_GENERATED`, …); empty elsewhere.
    #[serde(default)]
    pub extra: String,
}

/// A MySQL column's default as SQL. `information_schema` gives a literal default without its
/// quotes and an expression default (`DEFAULT_GENERATED` in `extra`) as the bare expression.
pub fn mysql_default(default: Option<String>, extra: &str) -> Option<String> {
    let d = default?;
    if extra.to_ascii_uppercase().contains("DEFAULT_GENERATED") || d.trim().parse::<f64>().is_ok() {
        return Some(d);
    }
    Some(quote_literal(Dialect::My, &d))
}

pub async fn table_columns(pool: &Pool, schema: &str, table: &str) -> anyhow::Result<Vec<ColumnInfo>> {
    let d = pool.dialect();
    let truthy = |s: &Option<String>| {
        matches!(
            s.as_deref().map(|x| x.to_ascii_lowercase()),
            Some(ref x) if x == "t" || x == "true" || x == "1" || x == "yes" || x == "pri"
        )
    };
    match d {
        Dialect::Sqlite => {
            let r = query_rows(pool, &format!("PRAGMA table_info({})", quote_literal(d, table))).await?;
            // cid, name, type, notnull, dflt_value, pk
            Ok(r.rows
                .into_iter()
                .map(|row| ColumnInfo {
                    name: row.get(1).cloned().flatten().unwrap_or_default(),
                    data_type: row.get(2).cloned().flatten().unwrap_or_default(),
                    nullable: row.get(3).cloned().flatten().as_deref() != Some("1"),
                    default: row.get(4).cloned().flatten(),
                    primary_key: row.get(5).cloned().flatten().map(|p| p != "0").unwrap_or(false),
                    identity: None,
                    extra: String::new(),
                })
                .collect())
        }
        Dialect::Pg => {
            let rel = quote_literal(d, &table_ref(d, if schema.is_empty() { "public" } else { schema }, table));
            let sql = |identity: &str| {
                format!(
                    "SELECT a.attname, format_type(a.atttypid, a.atttypmod), NOT a.attnotnull, \
                     pg_get_expr(ad.adbin, ad.adrelid), \
                     EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = a.attrelid AND i.indisprimary AND a.attnum = ANY(i.indkey)), \
                     {identity} \
                     FROM pg_attribute a LEFT JOIN pg_attrdef ad ON ad.adrelid = a.attrelid AND ad.adnum = a.attnum \
                     WHERE a.attrelid = {rel}::regclass AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum"
                )
            };
            // `attidentity` exists from Postgres 10; older servers (and some forks) lack it,
            // and they have no identity columns, so retry without it instead of failing.
            let r = match query_rows(pool, &sql("a.attidentity::text")).await {
                Ok(r) => r,
                Err(e) if e.to_string().contains("attidentity") => query_rows(pool, &sql("''")).await?,
                Err(e) => return Err(e),
            };
            Ok(r.rows
                .into_iter()
                .map(|row| ColumnInfo {
                    name: row.first().cloned().flatten().unwrap_or_default(),
                    data_type: row.get(1).cloned().flatten().unwrap_or_default(),
                    nullable: truthy(&row.get(2).cloned().flatten()),
                    default: row.get(3).cloned().flatten(),
                    primary_key: truthy(&row.get(4).cloned().flatten()),
                    identity: row.get(5).cloned().flatten().and_then(|v| v.chars().next()).filter(|c| matches!(c, 'a' | 'd')),
                    extra: String::new(),
                })
                .collect())
        }
        Dialect::My => {
            let schema_expr = if schema.is_empty() { "DATABASE()".to_string() } else { quote_literal(d, schema) };
            let sql = format!(
                "SELECT column_name, column_type, is_nullable, column_default, column_key, extra \
                 FROM information_schema.columns WHERE table_schema = {schema_expr} AND table_name = {} ORDER BY ordinal_position",
                quote_literal(d, table)
            );
            let r = query_rows(pool, &sql).await?;
            Ok(r.rows
                .into_iter()
                .map(|row| {
                    let extra = row.get(5).cloned().flatten().unwrap_or_default();
                    ColumnInfo {
                        name: row.first().cloned().flatten().unwrap_or_default(),
                        data_type: row.get(1).cloned().flatten().unwrap_or_default(),
                        nullable: truthy(&row.get(2).cloned().flatten()),
                        default: mysql_default(row.get(3).cloned().flatten(), &extra),
                        primary_key: truthy(&row.get(4).cloned().flatten()),
                        identity: None,
                        extra,
                    }
                })
                .collect())
        }
    }
}

// ---------------------------------------------------------------- table data

#[derive(Deserialize, Clone)]
pub struct Filter {
    pub column: String,
    /// "=", "<>", ">", "<", ">=", "<=", "contains", "not contains", "starts with", "is null", "is not null", "in"
    pub op: String,
    #[serde(default)]
    pub value: String,
}

fn like_escape(v: &str) -> String {
    v.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

pub fn filter_sql(d: Dialect, f: &[Filter]) -> String {
    let mut parts = Vec::new();
    for f in f {
        if f.column.is_empty() {
            continue;
        }
        let col = quote_ident(d, &f.column);
        let text_col = match d {
            Dialect::Pg => format!("{col}::text"),
            _ => col.clone(),
        };
        let esc = match d {
            Dialect::My => "",
            _ => " ESCAPE '\\'",
        };
        let part = match f.op.as_str() {
            "is null" => format!("{col} IS NULL"),
            "is not null" => format!("{col} IS NOT NULL"),
            "contains" => format!("{text_col} LIKE {}{esc}", quote_literal(d, &format!("%{}%", like_escape(&f.value)))),
            "not contains" => format!("{text_col} NOT LIKE {}{esc}", quote_literal(d, &format!("%{}%", like_escape(&f.value)))),
            "starts with" => format!("{text_col} LIKE {}{esc}", quote_literal(d, &format!("{}%", like_escape(&f.value)))),
            "in" => {
                let items: Vec<String> = f
                    .value
                    .split(',')
                    .map(|s| quote_literal(d, s.trim()))
                    .collect();
                format!("{col} IN ({})", items.join(", "))
            }
            op @ ("=" | "<>" | ">" | "<" | ">=" | "<=") => format!("{col} {op} {}", quote_literal(d, &f.value)),
            _ => continue,
        };
        parts.push(part);
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", parts.join(" AND "))
    }
}

#[derive(Serialize)]
pub struct TablePage {
    pub columns: Vec<ColumnInfo>,
    pub rows: Vec<Vec<Option<String>>>,
    pub total: u64,
    pub page: u64,
    pub page_size: u64,
    pub sql: String,
}

pub async fn table_page(
    pool: &Pool,
    schema: &str,
    table: &str,
    page: u64,
    sort: Option<(&str, bool)>,
    filters: &[Filter],
) -> anyhow::Result<TablePage> {
    let d = pool.dialect();
    let columns = table_columns(pool, schema, table).await?;
    let from = table_ref(d, schema, table);
    let wher = filter_sql(d, filters);
    let order = match sort {
        Some((c, asc)) if !c.is_empty() => format!(" ORDER BY {} {}", quote_ident(d, c), if asc { "ASC" } else { "DESC" }),
        _ => String::new(),
    };
    let offset = page
        .checked_mul(PAGE_SIZE)
        .filter(|o| *o <= i64::MAX as u64)
        .ok_or_else(|| anyhow::anyhow!("That page is out of range"))?;
    let sql = format!("SELECT * FROM {from}{wher}{order} LIMIT {PAGE_SIZE} OFFSET {offset}");
    let rows = query_rows(pool, &sql).await?;
    let count = query_rows(pool, &format!("SELECT COUNT(*) FROM {from}{wher}")).await?;
    let total = count
        .rows
        .first()
        .and_then(|r| r.first().cloned().flatten())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    Ok(TablePage {
        columns,
        rows: rows.rows,
        total,
        page,
        page_size: PAGE_SIZE,
        sql,
    })
}

// ---------------------------------------------------------------- editing

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Change {
    Update {
        key: serde_json::Map<String, Value>,
        set: serde_json::Map<String, Value>,
    },
    Insert {
        values: serde_json::Map<String, Value>,
    },
    Delete {
        key: serde_json::Map<String, Value>,
    },
}

fn where_key(d: Dialect, key: &serde_json::Map<String, Value>) -> anyhow::Result<String> {
    if key.is_empty() {
        anyhow::bail!("This table has no primary key, so a row can't be picked out safely. Change it with a SQL query instead.");
    }
    Ok(key
        .iter()
        .map(|(k, v)| match v {
            Value::Null => format!("{} IS NULL", quote_ident(d, k)),
            _ => format!("{} = {}", quote_ident(d, k), value_literal(d, v)),
        })
        .collect::<Vec<_>>()
        .join(" AND "))
}

/// The message for a change that did not hit exactly one row.
const ROW_CHANGED: &str = "The row changed or was deleted by someone else — reload the table";

/// Every update/delete must be keyed by exactly the table's primary-key columns.
pub fn check_keys(pk: &[String], changes: &[Change]) -> anyhow::Result<()> {
    for c in changes {
        let key = match c {
            Change::Update { key, .. } | Change::Delete { key } => key,
            Change::Insert { .. } => continue,
        };
        if pk.is_empty() {
            anyhow::bail!("This table has no primary key, so a row can't be picked out safely. Change it with a SQL query instead.");
        }
        if key.len() != pk.len() || !pk.iter().all(|k| key.contains_key(k)) {
            anyhow::bail!("The change must identify the row by the table's primary key ({})", pk.join(", "));
        }
    }
    Ok(())
}

/// SQL for the changes, plus one flag per statement: true when it must affect exactly one row.
pub fn changes_to_sql_checked(d: Dialect, schema: &str, table: &str, changes: &[Change]) -> anyhow::Result<(Vec<String>, Vec<bool>)> {
    let t = table_ref(d, schema, table);
    let mut out = Vec::new();
    let mut expect_one = Vec::new();
    for c in changes {
        let before = out.len();
        match c {
            Change::Update { key, set } => {
                if set.is_empty() {
                    continue;
                }
                let sets = set
                    .iter()
                    .map(|(k, v)| format!("{} = {}", quote_ident(d, k), value_literal(d, v)))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push(format!("UPDATE {t} SET {sets} WHERE {}", where_key(d, key)?));
            }
            Change::Insert { values } => {
                if values.is_empty() {
                    out.push(match d {
                        Dialect::My => format!("INSERT INTO {t} () VALUES ()"),
                        _ => format!("INSERT INTO {t} DEFAULT VALUES"),
                    });
                } else {
                    let cols = values.keys().map(|k| quote_ident(d, k)).collect::<Vec<_>>().join(", ");
                    let vals = values.values().map(|v| value_literal(d, v)).collect::<Vec<_>>().join(", ");
                    out.push(format!("INSERT INTO {t} ({cols}) VALUES ({vals})"));
                }
            }
            Change::Delete { key } => {
                out.push(format!("DELETE FROM {t} WHERE {}", where_key(d, key)?));
            }
        }
        let one = matches!(c, Change::Update { .. } | Change::Delete { .. });
        expect_one.extend(std::iter::repeat_n(one, out.len() - before));
    }
    Ok((out, expect_one))
}

pub fn elapsed_ms(start: Instant) -> u64 {
    start.elapsed().as_millis() as u64
}


/// Every row matching the filters and sort (up to EXPORT_ROW_CAP), for export.
pub async fn table_export(
    pool: &Pool,
    schema: &str,
    table: &str,
    sort: Option<(&str, bool)>,
    filters: &[Filter],
) -> anyhow::Result<StatementResult> {
    let d = pool.dialect();
    let order = match sort {
        Some((c, asc)) if !c.is_empty() => format!(" ORDER BY {} {}", quote_ident(d, c), if asc { "ASC" } else { "DESC" }),
        _ => String::new(),
    };
    let sql = format!("SELECT * FROM {}{}{order}", table_ref(d, schema, table), filter_sql(d, filters));
    let all = run_sql_cap(pool, &sql, EXPORT_ROW_CAP).await?;
    let mut r = all.into_iter().find(|r| !r.columns.is_empty()).unwrap_or_default();
    if r.columns.is_empty() {
        r.columns = table_columns(pool, schema, table).await?.into_iter().map(|c| c.name).collect();
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops;
    use serde_json::json;

    #[test]
    fn a_mysql_default_comes_back_as_sql() {
        // a literal default arrives without quotes: it is quoted again (with the quote doubled)
        assert_eq!(mysql_default(Some("abc".into()), ""), Some("'abc'".into()));
        assert_eq!(mysql_default(Some("it's".into()), ""), Some("'it''s'".into()));
        assert_eq!(mysql_default(Some("a\\b".into()), ""), Some("'a\\\\b'".into()));
        // numbers stay numbers; an expression default stays the expression
        assert_eq!(mysql_default(Some("3".into()), ""), Some("3".into()));
        assert_eq!(mysql_default(Some("-1.5".into()), ""), Some("-1.5".into()));
        assert_eq!(mysql_default(Some("CURRENT_TIMESTAMP".into()), "DEFAULT_GENERATED on update CURRENT_TIMESTAMP"), Some("CURRENT_TIMESTAMP".into()));
        assert_eq!(mysql_default(Some("abc".into()), "DEFAULT_GENERATED"), Some("abc".into()));
        // no default stays none
        assert_eq!(mysql_default(None, "auto_increment"), None);
    }

    fn temp_db() -> (std::path::PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!("kura-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.db");
        let c = Connection { driver: "sqlite".into(), file: file.to_string_lossy().into_owned(), ..Default::default() };
        (dir, c)
    }

    async fn seed(c: &Connection) -> Pool {
        let opts = SqliteConnectOptions::new().filename(&c.file).create_if_missing(true);
        let p = SqlitePoolOptions::new().max_connections(1).connect_with(opts).await.unwrap();
        sqlx::raw_sql("CREATE TABLE t (a INTEGER); INSERT INTO t VALUES (1);").execute(&p).await.unwrap();
        Pool::Sqlite(p)
    }

    #[tokio::test]
    async fn table_page_rejects_an_overflowing_page() {
        let (dir, c) = temp_db();
        let p = seed(&c).await;
        for page in [u64::MAX, u64::MAX / PAGE_SIZE + 1, i64::MAX as u64 / PAGE_SIZE + 1] {
            let e = table_page(&p, "", "t", page, None, &[]).await.err().expect("page should be rejected");
            assert!(e.to_string().contains("out of range"), "{page}: {e}");
        }
        let ok = table_page(&p, "", "t", 0, None, &[]).await.unwrap();
        assert_eq!(ok.rows.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_types_are_detected() {
        for t in ["BLOB", "blob", "TINYBLOB", "longblob", "bytea", "BYTEA", "binary(16)", "VARBINARY(32)"] {
            assert!(is_binary_type(t), "{t}");
        }
        for t in ["TEXT", "integer", "varchar(10)", "", "bit", "binary_mode", "enum('binary','text')", "set('blob')", "json"] {
            assert!(!is_binary_type(t), "{t}");
        }
    }

    #[test]
    fn plain_use_is_only_one_identifier() {
        for ok in ["USE kt", "use kt;", "  Use `my db_2`  ", "USE a$b", "USE\tkt"] {
            let ok = ok.replace("my db_2", "my_db_2");
            assert!(is_plain_use(&ok), "{ok:?}");
        }
        for bad in ["USE", "USE ;", "usekt", "USE kt; INSERT INTO t VALUES (1)", "USE kt INSERT", "USE `a`b`", "USE 'kt'", "used kt", "USE k-t"] {
            assert!(!is_plain_use(bad), "{bad:?}");
        }
    }

    #[test]
    fn use_detector_finds_use_statements_in_scripts() {
        for sql in ["USE other", "SELECT 1; use `other`", "-- c\nUSE\tother;", "/* x */ Use other; SELECT DATABASE()", "SELECT ';'; USE a",
            "# note\nUSE other", "/*!USE other*/", "/*!50000 USE other */; SELECT DATABASE()", "# it's a note\nUSE other", "-- don't\nUSE other", "SELECT 'a\\'b'; USE x", "SELECT 1 /* it's */; USE x"] {
            assert!(script_has_use(sql), "{sql:?}");
        }
        for sql in ["SELECT 'use x'", "SELECT * FROM used", "SELECT 1; INSERT INTO use_t VALUES (1)", "usekt", "SELECT \"use\", `use` FROM t", "SELECT 'a\\' use'"] {
            assert!(!script_has_use(sql), "{sql:?}");
        }
    }

    #[test]
    fn mysql_text_protocol_statements_are_the_unpreparable_ones() {
        for sql in ["USE x", "CREATE TRIGGER t BEFORE INSERT ON a FOR EACH ROW SET new.v = 1", "create trigger t X", "DROP TRIGGER IF EXISTS `t`", "CREATE TEMPORARY TRIGGER t X"] {
            assert!(my_text_only(sql), "{sql:?}");
        }
        for sql in ["CREATE TABLE trigger_log (a INT)", "CREATE TABLE t (a INT)", "DROP TABLE IF EXISTS t", "INSERT INTO t VALUES ('CREATE TRIGGER')", "SET FOREIGN_KEY_CHECKS = 0", "CREATE VIEW v AS SELECT 1"] {
            assert!(!my_text_only(sql), "{sql:?}");
        }
    }

    #[test]
    fn tagged_select_expr_quotes_column() {
        let e = tagged_select_expr("d x");
        assert!(e.starts_with("CASE typeof(\"d x\") WHEN 'null' THEN NULL"), "{e}");
        assert!(e.contains("'b' || hex(\"d x\")") && e.ends_with("END AS \"d x\""), "{e}");
    }

    #[test]
    fn blob_literal_checks_hex() {
        assert_eq!(blob_literal(Dialect::Sqlite, "00ff10").unwrap(), "X'00ff10'");
        assert_eq!(blob_literal(Dialect::My, "").unwrap(), "X''");
        assert_eq!(blob_literal(Dialect::Pg, "00FF").unwrap(), "decode('00FF','hex')");
        assert_eq!(blob_literal(Dialect::Pg, "").unwrap(), "decode('','hex')");
        for bad in ["abc", "0g", "00'; DROP TABLE t; --", "0x00", " 00"] {
            for d in [Dialect::Sqlite, Dialect::My, Dialect::Pg] {
                assert!(blob_literal(d, bad).is_err(), "{bad:?}");
            }
        }
    }

    fn upd(key: serde_json::Value, set: serde_json::Value) -> Change {
        Change::Update { key: key.as_object().unwrap().clone(), set: set.as_object().unwrap().clone() }
    }

    fn del(key: serde_json::Value) -> Change {
        Change::Delete { key: key.as_object().unwrap().clone() }
    }

    #[test]
    fn check_keys_demands_the_exact_primary_key() {
        let pk = vec!["id".to_string()];
        let pk2 = vec!["a".to_string(), "b".to_string()];
        assert!(check_keys(&pk, &[upd(json!({"id": 1}), json!({"city": "x"}))]).is_ok());
        assert!(check_keys(&pk, &[del(json!({"id": 1}))]).is_ok());
        assert!(check_keys(&pk2, &[del(json!({"b": 1, "a": 2}))]).is_ok());
        assert!(check_keys(&pk, &[Change::Insert { values: serde_json::Map::new() }]).is_ok());
        // subset, superset, a non-key column, an empty key, and no primary key at all
        assert!(check_keys(&pk2, &[del(json!({"a": 1}))]).is_err());
        assert!(check_keys(&pk, &[del(json!({"id": 1, "city": "x"}))]).is_err());
        assert!(check_keys(&pk, &[upd(json!({"city": "Osaka"}), json!({"x": 1}))]).is_err());
        assert!(check_keys(&pk, &[del(json!({}))]).is_err());
        assert!(check_keys(&[], &[del(json!({"id": 1}))]).is_err());
        assert!(check_keys(&pk, &[del(json!({"id": 1})), del(json!({"city": "x"}))]).is_err());
    }

    #[test]
    fn checked_sql_flags_line_up_with_statements() {
        let changes = vec![
            upd(json!({"id": 1}), json!({})),
            upd(json!({"id": 2}), json!({"c": 1})),
            Change::Insert { values: serde_json::Map::new() },
            del(json!({"id": 3})),
        ];
        let (sql, one) = changes_to_sql_checked(Dialect::Sqlite, "", "t", &changes).unwrap();
        assert_eq!(sql.len(), 3);
        assert_eq!(one, vec![true, false, true]);
    }

    #[tokio::test]
    async fn checked_transaction_needs_exactly_one_row() {
        let (dir, c) = temp_db();
        let opts = SqliteConnectOptions::new().filename(&c.file).create_if_missing(true);
        let p = SqlitePoolOptions::new().max_connections(1).connect_with(opts).await.unwrap();
        sqlx::raw_sql("CREATE TABLE t (id INTEGER PRIMARY KEY, city TEXT); INSERT INTO t VALUES (1,'Osaka'),(2,'Osaka'),(3,'Osaka'),(4,'Kyoto');")
            .execute(&p)
            .await
            .unwrap();
        let pool = Pool::Sqlite(p);
        let snapshot = || async { query_rows(&pool, "SELECT id, city FROM t ORDER BY id").await.unwrap().rows };
        let before = snapshot().await;
        let run = |sql: &str, one: bool| {
            let stmts = vec!["UPDATE t SET city = 'Z' WHERE id = 4".to_string(), sql.to_string()];
            let pool = &pool;
            async move { run_in_transaction_checked(pool, &stmts, &[false, one]).await }
        };
        // matches 0 rows, matches 3 rows: refused, and the earlier statement is rolled back too
        assert!(run("UPDATE t SET city = 'X' WHERE id = 99", true).await.is_err());
        assert_eq!(snapshot().await, before);
        assert!(run("UPDATE t SET city = 'X' WHERE city = 'Osaka'", true).await.is_err());
        assert_eq!(snapshot().await, before);
        assert!(run("DELETE FROM t WHERE city = 'Osaka'", true).await.is_err());
        assert_eq!(snapshot().await, before);
        // the same statement is fine when not flagged, and a one-row delete works
        assert_eq!(run("DELETE FROM t WHERE city = 'Osaka'", false).await.unwrap(), 4);
        assert_eq!(count(&pool).await, "1");
        let n = run_in_transaction_checked(&pool, &["DELETE FROM t WHERE id = 4".to_string()], &[true]).await.unwrap();
        assert_eq!(n, 1);
        assert_eq!(count(&pool).await, "0");
        std::fs::remove_dir_all(dir).ok();
    }

    async fn count(pool: &Pool) -> String {
        let r = query_rows(pool, "SELECT count(*) FROM t").await.unwrap();
        r.rows[0][0].clone().unwrap()
    }

    #[tokio::test]
    async fn readonly_refuses_every_write_and_keeps_data() {
        let (dir, c) = temp_db();
        let rw = seed(&c).await;
        let ro = connect_ro(&c).await.unwrap();
        for sql in [
            "INSERT INTO t VALUES (2)",
            "SELECT '\\'; INSERT INTO t VALUES (2); --'",
            "SELECT 1 AS a$b$; INSERT INTO t VALUES (3)",
            "WITH x AS (SELECT 1) DELETE\nFROM t",
            "PRAGMA user_version(5)",
            "DROP TABLE t",
        ] {
            let r = run_sql_readonly(&ro, sql, &ops::split_sql(sql)).await;
            assert!(r.is_err(), "should be refused: {sql:?}");
            assert_eq!(count(&rw).await, "1", "row count changed after {sql:?}");
        }
        let v = query_rows(&rw, "PRAGMA user_version").await.unwrap();
        assert_eq!(v.rows[0][0].as_deref(), Some("0"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn readonly_still_reads() {
        let (dir, c) = temp_db();
        seed(&c).await;
        let ro = connect_ro(&c).await.unwrap();
        let sql = "SELECT a FROM t";
        let r = run_sql_readonly(&ro, sql, &ops::split_sql(sql)).await.unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].rows, vec![vec![Some("1".to_string())]]);
        std::fs::remove_dir_all(dir).ok();
    }
}
