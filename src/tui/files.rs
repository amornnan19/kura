//! The pure parts of the file features: the CSV and JSON writers and the CSV reader (ported
//! from the web UI, byte for byte where it matters), path handling for the path prompt, and
//! the column matching of an import. Nothing here touches the terminal or the database.

use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- CSV and JSON out

/// True for `[-+]?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?`, the plain numbers a spreadsheet keeps as numbers.
fn is_plain_number(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'-' | b'+')) {
        i += 1;
    }
    let digits = |from: usize| b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let int = digits(i);
    i += int;
    if int > 0 {
        if b.get(i) == Some(&b'.') {
            i += 1;
            i += digits(i);
        }
    } else {
        if b.get(i) != Some(&b'.') {
            return false;
        }
        i += 1;
        let frac = digits(i);
        if frac == 0 {
            return false;
        }
        i += frac;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'-' | b'+')) {
            i += 1;
        }
        let exp = digits(i);
        if exp == 0 {
            return false;
        }
        i += exp;
    }
    i == b.len()
}

/// One CSV cell as the web writes it: NULL is empty, a cell a spreadsheet would run as a formula
/// gets a leading `'` (plain numbers stay numbers), and a cell with a quote, comma or line break is quoted.
pub fn csv_cell(v: Option<&str>) -> String {
    let Some(v) = v else { return String::new() };
    let mut s = v.to_string();
    if s.starts_with(['=', '+', '-', '@', '\t', '\r']) && !is_plain_number(&s) {
        s.insert(0, '\'');
    }
    if s.contains(['"', ',', '\r', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// The whole file: a byte order mark (so Excel reads UTF-8), then CRLF-separated lines with no
/// line break at the end.
pub fn csv_write(columns: &[String], rows: &[Vec<Option<String>>]) -> String {
    let mut out = String::from('\u{feff}');
    out.push_str(&columns.iter().map(|c| csv_cell(Some(c))).collect::<Vec<_>>().join(","));
    for r in rows {
        out.push_str("\r\n");
        out.push_str(&r.iter().map(|v| csv_cell(v.as_deref())).collect::<Vec<_>>().join(","));
    }
    out
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// An array of objects keyed by column, NULL as `null`, laid out like `JSON.stringify(x, null, 2)`.
/// A column name that repeats keeps its first place and its last value, as an object would.
pub fn json_write(columns: &[String], rows: &[Vec<Option<String>>]) -> String {
    if rows.is_empty() {
        return "[]".into();
    }
    let mut keys: Vec<&str> = Vec::new();
    let mut last: Vec<usize> = Vec::new();
    for (i, c) in columns.iter().enumerate() {
        match keys.iter().position(|k| *k == c) {
            Some(p) => last[p] = i,
            None => {
                keys.push(c);
                last.push(i);
            }
        }
    }
    let objs: Vec<String> = rows
        .iter()
        .map(|r| {
            if keys.is_empty() {
                return "  {}".to_string();
            }
            let fields: Vec<String> = keys
                .iter()
                .zip(&last)
                .map(|(k, i)| {
                    let v = r.get(*i).and_then(|v| v.as_deref()).map_or("null".to_string(), json_str);
                    format!("    {}: {v}", json_str(k))
                })
                .collect();
            format!("  {{\n{}\n  }}", fields.join(",\n"))
        })
        .collect();
    format!("[\n{}\n]", objs.join(",\n"))
}

// ---------------------------------------------------------------- CSV in

/// The delimiter the first line suggests among `, ; \t |`: the one that splits it into most
/// pieces, the earliest of those that tie (as the web does).
pub fn sniff_delimiter(text: &str) -> char {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let first = text.split('\n').next().unwrap_or("");
    let mut best = (',', 0);
    for d in [',', ';', '\t', '|'] {
        let n = first.split(d).count();
        if n > best.1 {
            best = (d, n);
        }
    }
    best.0
}

/// Parse CSV text into rows of cells: a leading BOM is dropped, quoted cells may hold the
/// delimiter, line breaks and `""` quotes, `\r\n`, `\n` and `\r` all end a row, and empty lines
/// are skipped. With no `delim` it is sniffed from the first line.
pub fn csv_read(text: &str, delim: Option<char>) -> (char, Vec<Vec<String>>) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let delim = delim.unwrap_or_else(|| sniff_delimiter(text));
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut it = text.chars().peekable();
    while let Some(ch) = it.next() {
        if quoted {
            if ch == '"' {
                if it.peek() == Some(&'"') {
                    cell.push('"');
                    it.next();
                } else {
                    quoted = false;
                }
            } else {
                cell.push(ch);
            }
        } else if ch == '"' && cell.is_empty() {
            quoted = true;
        } else if ch == delim {
            row.push(std::mem::take(&mut cell));
        } else if ch == '\n' || ch == '\r' {
            if ch == '\r' && it.peek() == Some(&'\n') {
                it.next();
            }
            row.push(std::mem::take(&mut cell));
            if !(row.len() == 1 && row[0].is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
        } else {
            cell.push(ch);
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    (delim, rows)
}

/// A parsed CSV file: the first row is the header.
#[derive(Debug, PartialEq)]
pub struct Csv {
    pub delim: char,
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl Csv {
    /// `.tsv` files are tab separated whatever their first line says, as in the web.
    pub fn parse(text: &str, file: &str) -> Result<Csv, String> {
        let forced = file.to_lowercase().ends_with(".tsv").then_some('\t');
        let (delim, mut rows) = csv_read(text, forced);
        if rows.is_empty() {
            return Err("The file is empty".into());
        }
        let header = rows.remove(0).into_iter().map(|c| c.trim().to_string()).collect();
        Ok(Csv { delim, header, rows })
    }
}

/// Which CSV columns an import writes, and under which names.
#[derive(Debug, PartialEq)]
pub struct ImportPlan {
    pub columns: Vec<String>,
    /// Index in the CSV of each of `columns`.
    pub pick: Vec<usize>,
    /// CSV columns that no column of the table matches.
    pub skipped: Vec<String>,
}

/// A new table takes every CSV column (an empty header becomes `columnN`); an existing one takes
/// those whose name matches a table column, ignoring case, and says which it left out.
pub fn plan_import(header: &[String], table_cols: Option<&[String]>) -> Result<ImportPlan, String> {
    match table_cols {
        None => {
            let columns = header.iter().enumerate().map(|(i, h)| if h.is_empty() { format!("column{}", i + 1) } else { h.clone() }).collect();
            Ok(ImportPlan { columns, pick: (0..header.len()).collect(), skipped: Vec::new() })
        }
        Some(cols) => {
            let mut plan = ImportPlan { columns: Vec::new(), pick: Vec::new(), skipped: Vec::new() };
            for (i, h) in header.iter().enumerate() {
                match cols.iter().find(|c| c.to_lowercase() == h.to_lowercase()) {
                    Some(c) => {
                        plan.columns.push(c.clone());
                        plan.pick.push(i);
                    }
                    None => plan.skipped.push(if h.is_empty() { format!("column{}", i + 1) } else { h.clone() }),
                }
            }
            if plan.columns.is_empty() {
                return Err("No CSV column matches a column of the table".into());
            }
            Ok(plan)
        }
    }
}

/// One row as `Core::import` takes it.
pub type ImportRow = Vec<Option<String>>;

/// Everything one import needs, already matched to the table's columns: the cells of the
/// chosen CSV columns (a cell the row is too short for is NULL, and so is an empty one when
/// asked), so nothing is cloned again when it is sent.
#[derive(Debug, PartialEq)]
pub struct ImportReq {
    pub table: String,
    pub schema: String,
    pub create: bool,
    pub columns: Vec<String>,
    pub rows: Vec<ImportRow>,
    /// CSV columns the table has no column for.
    pub skipped: Vec<String>,
}

impl ImportReq {
    /// Take the cells out of `csv`. A header-only file may create an empty new table; importing
    /// no rows into an existing one is refused.
    pub fn build(csv: Csv, table: String, schema: String, create: bool, empty_null: bool, table_cols: Option<&[String]>) -> Result<ImportReq, String> {
        let plan = plan_import(&csv.header, if create { None } else { table_cols })?;
        if csv.rows.is_empty() && !create {
            return Err("The file has no data rows".into());
        }
        let rows = csv
            .rows
            .into_iter()
            .map(|mut r| plan.pick.iter().map(|i| r.get_mut(*i).map(std::mem::take).filter(|v| !(empty_null && v.is_empty()))).collect())
            .collect();
        Ok(ImportReq { table, schema, create, columns: plan.columns, rows, skipped: plan.skipped })
    }
}

// ---------------------------------------------------------------- paths

/// `~` and `~/…` mean the home directory; anything else is taken as typed.
pub fn expand_tilde(input: &str, home: Option<&Path>) -> PathBuf {
    match (input, home) {
        ("~", Some(h)) => h.to_path_buf(),
        (i, Some(h)) if i.starts_with("~/") => h.join(&i[2..]),
        _ => PathBuf::from(input),
    }
}

/// `path` with the home directory written as `~`, for showing.
pub fn tilde_path(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// Where exports and backups go by default: `~/Downloads`, or the current directory when that is missing.
pub fn default_dir(home: Option<&Path>, cwd: &Path) -> PathBuf {
    home.map(|h| h.join("Downloads")).filter(|d| d.is_dir()).unwrap_or_else(|| cwd.to_path_buf())
}

/// A name safe to use in a file name: letters, digits, `-` and `_` stay, the rest becomes `_`.
pub fn file_stem(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    if s.is_empty() {
        "kura".into()
    } else {
        s
    }
}

/// `YYYYMMDD-HHMM` for a time `secs` after the Unix epoch, in UTC.
pub fn stamp_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil date from a day count (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}", rem / 3600, rem % 3600 / 60)
}

/// The stamp of now in local time (from `date`), or in UTC where that cannot run.
pub fn stamp_now() -> String {
    let local = std::process::Command::new("date").arg("+%Y%m%d-%H%M").output().ok().filter(|o| o.status.success()).and_then(|o| String::from_utf8(o.stdout).ok()).map(|s| s.trim().to_string());
    local.filter(|s| s.len() == 13).unwrap_or_else(|| stamp_utc(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())))
}

/// Complete the last path component of `input` against the directory it names. Returns the new
/// text and, when several names fit, all of them (directories end in `/`). With one match the
/// text is that match; with several, their longest common start.
pub fn complete(input: &str, home: Option<&Path>) -> (String, Vec<String>) {
    if input == "~" && home.is_some() {
        return ("~/".into(), Vec::new());
    }
    let (dir_part, prefix) = match input.rfind('/') {
        Some(i) => (&input[..=i], &input[i + 1..]),
        None => ("", input),
    };
    let dir = if dir_part.is_empty() { PathBuf::from(".") } else { expand_tilde(dir_part, home) };
    let Ok(rd) = std::fs::read_dir(&dir) else { return (input.to_string(), Vec::new()) };
    let mut names: Vec<String> = rd
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with(prefix) || (name.starts_with('.') && !prefix.starts_with('.')) {
                return None;
            }
            let is_dir = e.path().is_dir();
            Some(if is_dir { format!("{name}/") } else { name })
        })
        .collect();
    names.sort();
    match names.len() {
        0 => (input.to_string(), Vec::new()),
        1 => (format!("{dir_part}{}", names[0]), Vec::new()),
        _ => {
            let mut common: String = names[0].clone();
            for n in &names[1..] {
                let keep = common.chars().zip(n.chars()).take_while(|(a, b)| a == b).count();
                common = common.chars().take(keep).collect();
            }
            (format!("{dir_part}{common}"), names)
        }
    }
}

/// The driver's dialect, as `Core` names its connections.
pub fn dialect_of(driver: &str) -> crate::db::Dialect {
    match driver {
        "postgres" => crate::db::Dialect::Pg,
        "mysql" => crate::db::Dialect::My,
        _ => crate::db::Dialect::Sqlite,
    }
}

pub fn dialect_label(d: crate::db::Dialect) -> &'static str {
    match d {
        crate::db::Dialect::Sqlite => "SQLite",
        crate::db::Dialect::Pg => "PostgreSQL",
        crate::db::Dialect::My => "MySQL",
    }
}

/// The database a Kura backup was made from, read off its first line (`-- Kura backup of "x" (MySQL)`).
pub fn backup_source(text: &str) -> Option<&'static str> {
    let line = text.trim_start_matches('\u{feff}').lines().next()?;
    let rest = line.strip_prefix("-- Kura backup of \"")?;
    let label = rest.rsplit_once(" (")?.1.strip_suffix(')')?;
    ["SQLite", "PostgreSQL", "MySQL"].into_iter().find(|l| *l == label)
}

/// The extra line a restore shows when the backup came from another kind of database.
pub fn dialect_warning(text: &str, target: crate::db::Dialect) -> Option<String> {
    let from = backup_source(text)?;
    let to = dialect_label(target);
    (from != to).then(|| format!("This backup was made from {from}; restoring into {to} may fail part-way."))
}

/// True when `path` (a file to be written) would land inside `dir`: the parent is resolved
/// through `..` and symlinks first, and so is the file itself when it already exists.
pub fn inside_dir(dir: &Path, path: &Path) -> bool {
    let Ok(dir) = dir.canonicalize() else { return false };
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let by_parent = parent.canonicalize().ok().zip(path.file_name()).map(|(p, n)| p.join(n));
    let by_file = path.canonicalize().ok();
    [by_parent, by_file].into_iter().flatten().any(|p| p.starts_with(&dir))
}

/// `n` with thousands separators.
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A size in bytes as `812 B`, `12.3 KB` or `4.5 MB`.
pub fn human_size(n: usize) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{:.1} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[Option<&str>]) -> Vec<Option<String>> {
        cells.iter().map(|c| c.map(str::to_string)).collect()
    }

    fn cols(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn csv_cell_prefixes_formula_like_text_but_not_numbers() {
        // the cases of the web's csvCell
        assert_eq!(csv_cell(Some("=1+1")), "'=1+1");
        assert_eq!(csv_cell(Some("+cmd|' /C calc'!A0")), "'+cmd|' /C calc'!A0");
        assert_eq!(csv_cell(Some("@SUM(A1)")), "'@SUM(A1)");
        assert_eq!(csv_cell(Some("-x")), "'-x");
        assert_eq!(csv_cell(Some("\tx")), "'\tx");
        assert_eq!(csv_cell(Some("\rx")), "\"'\rx\"");
        for n in ["-5", "+5", "-1.5", "-.5", "+.5e3", "-12e-4", "3.", "-3.E+2", "5"] {
            assert_eq!(csv_cell(Some(n)), n, "{n} is a plain number");
        }
        for t in ["-", "+", "-.", "-e5", "-1e", "-1.5x", "--1", "=", "-1 2", "-1\n"] {
            assert!(csv_cell(Some(t)).starts_with('\'') || csv_cell(Some(t)).starts_with("\"'"), "{t} is not a number");
        }
        // other text is left alone
        assert_eq!(csv_cell(Some("hello")), "hello");
        assert_eq!(csv_cell(Some("a=b")), "a=b");
        assert_eq!(csv_cell(None), "");
        assert_eq!(csv_cell(Some("")), "");
    }

    #[test]
    fn csv_cell_quotes_what_needs_it() {
        assert_eq!(csv_cell(Some("a,b")), "\"a,b\"");
        assert_eq!(csv_cell(Some("say \"hi\"")), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_cell(Some("line1\nline2")), "\"line1\nline2\"");
        assert_eq!(csv_cell(Some("=a,b")), "\"'=a,b\"");
        assert_eq!(csv_cell(Some("สวัสดี")), "สวัสดี");
    }

    #[test]
    fn csv_write_has_bom_crlf_and_no_trailing_break() {
        let out = csv_write(&cols(&["id", "name"]), &[row(&[Some("1"), Some("Aiko")]), row(&[Some("2"), None])]);
        assert_eq!(out, "\u{feff}id,name\r\n1,Aiko\r\n2,");
        assert_eq!(csv_write(&cols(&["a"]), &[]), "\u{feff}a");
        // a header cell is escaped like any other
        assert_eq!(csv_write(&cols(&["-x", "a,b"]), &[]), "\u{feff}'-x,\"a,b\"");
    }

    #[test]
    fn json_write_matches_stringify_with_two_spaces() {
        let out = json_write(&cols(&["id", "name"]), &[row(&[Some("1"), Some("a \"q\"\n")]), row(&[Some("2"), None])]);
        assert_eq!(out, "[\n  {\n    \"id\": \"1\",\n    \"name\": \"a \\\"q\\\"\\n\"\n  },\n  {\n    \"id\": \"2\",\n    \"name\": null\n  }\n]");
        assert_eq!(json_write(&cols(&["id"]), &[]), "[]");
        assert_eq!(json_write(&cols(&["id", "id"]), &[row(&[Some("1"), Some("2")])]), "[\n  {\n    \"id\": \"2\"\n  }\n]");
        assert_eq!(json_write(&cols(&["ชื่อ"]), &[row(&[Some("สวัสดี")])]), "[\n  {\n    \"ชื่อ\": \"สวัสดี\"\n  }\n]");
    }

    #[test]
    fn csv_read_handles_quotes_embedded_breaks_and_the_bom() {
        let (d, rows) = csv_read("\u{feff}a,b\r\n\"x, y\",\"he said \"\"hi\"\"\"\r\n\"two\nlines\",z\r\n", None);
        assert_eq!(d, ',');
        assert_eq!(rows, vec![cols(&["a", "b"]), cols(&["x, y", "he said \"hi\""]), cols(&["two\nlines", "z"])]);
    }

    #[test]
    fn a_quoted_cell_may_hold_line_breaks_of_every_kind() {
        let (_, rows) = csv_read("a,b\n\"1\r\n2\r3\n4\",x\n", None);
        assert_eq!(rows[1], cols(&["1\r\n2\r3\n4", "x"]));
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn csv_read_row_ends_and_blank_lines() {
        let (_, rows) = csv_read("a,b\n\n1,2\r3,4\r\n\r\n5,\n6", None);
        assert_eq!(rows, vec![cols(&["a", "b"]), cols(&["1", "2"]), cols(&["3", "4"]), cols(&["5", ""]), cols(&["6"])]);
        assert!(csv_read("", None).1.is_empty());
        assert!(csv_read("\n\n", None).1.is_empty());
        // a quote in the middle of a cell is plain text
        assert_eq!(csv_read("a\"b,c", None).1, vec![cols(&["a\"b", "c"])]);
    }

    #[test]
    fn the_delimiter_is_sniffed_from_the_first_line_like_the_web() {
        assert_eq!(sniff_delimiter("a;b;c\n1,2,3"), ';');
        assert_eq!(sniff_delimiter("a\tb\tc"), '\t');
        assert_eq!(sniff_delimiter("a|b|c|d,e"), '|');
        // a tie goes to the earlier of , ; tab |
        assert_eq!(sniff_delimiter("a,b;c"), ',');
        assert_eq!(sniff_delimiter("single"), ',');
        assert_eq!(sniff_delimiter("\u{feff}x;y"), ';');
        let (d, rows) = csv_read("id;name\n1;สมชาย\n", None);
        assert_eq!((d, rows[1].clone()), (';', cols(&["1", "สมชาย"])));
        // an explicit delimiter wins
        assert_eq!(csv_read("a,b;c", Some(';')).1, vec![cols(&["a,b", "c"])]);
    }

    #[test]
    fn a_tsv_file_is_tab_separated_whatever_its_first_line_says() {
        let c = Csv::parse("a,b\tc\n1,2\t3\n", "x.TSV").unwrap();
        assert_eq!((c.delim, c.header, c.rows), ('\t', cols(&["a,b", "c"]), vec![cols(&["1,2", "3"])]));
        assert!(Csv::parse("\n", "x.csv").is_err());
        // header names are trimmed
        assert_eq!(Csv::parse(" a , b \n1,2", "x.csv").unwrap().header, cols(&["a", "b"]));
    }

    #[test]
    fn write_then_read_gives_the_cells_back() {
        let columns = cols(&["id", "note"]);
        let rows = vec![row(&[Some("1"), Some("a,\"b\"\nc")]), row(&[Some("2"), Some("สวัสดี")]), row(&[Some("3"), Some("")])];
        let (_, back) = csv_read(&csv_write(&columns, &rows), None);
        assert_eq!(back[0], columns);
        assert_eq!(back[1], cols(&["1", "a,\"b\"\nc"]));
        assert_eq!(back[2], cols(&["2", "สวัสดี"]));
        assert_eq!(back[3], cols(&["3", ""]));
    }

    #[test]
    fn plan_import_matches_by_name_ignoring_case_and_lists_what_it_skips() {
        let table = cols(&["id", "Name", "city"]);
        let p = plan_import(&cols(&["NAME", "extra", "id"]), Some(&table)).unwrap();
        assert_eq!(p, ImportPlan { columns: cols(&["Name", "id"]), pick: vec![0, 2], skipped: cols(&["extra"]) });
        assert!(plan_import(&cols(&["x", "y"]), Some(&table)).is_err());
        let p = plan_import(&cols(&["a", "", "c"]), None).unwrap();
        assert_eq!((p.columns, p.pick), (cols(&["a", "column2", "c"]), vec![0, 1, 2]));
    }

    fn csv_of(header: &[&str], rows: &[&[&str]]) -> Csv {
        Csv { delim: ',', header: cols(header), rows: rows.iter().map(|r| cols(r)).collect() }
    }

    #[test]
    fn import_req_fills_missing_cells_and_turns_empty_into_null_only_when_asked() {
        let build = |empty_null| ImportReq::build(csv_of(&["id", "name"], &[&["1", ""], &["2"]]), "t".into(), String::new(), true, empty_null, None).unwrap();
        let r = build(false);
        assert_eq!(r.columns, cols(&["id", "name"]));
        assert_eq!(r.rows, vec![row(&[Some("1"), Some("")]), row(&[Some("2"), None])]);
        assert_eq!(build(true).rows, vec![row(&[Some("1"), None]), row(&[Some("2"), None])]);
        // an existing table takes the matching columns and says which it left out
        let t = cols(&["ID", "city"]);
        let r = ImportReq::build(csv_of(&["id", "x"], &[&["1", "a"]]), "t".into(), String::new(), false, false, Some(&t)).unwrap();
        assert_eq!((r.columns, r.rows, r.skipped), (cols(&["ID"]), vec![row(&[Some("1")])], cols(&["x"])));
    }

    #[test]
    fn a_header_only_file_may_create_an_empty_table_but_not_fill_an_existing_one() {
        let t = cols(&["id"]);
        let r = ImportReq::build(csv_of(&["id", "name"], &[]), "t".into(), String::new(), true, false, None).unwrap();
        assert_eq!((r.columns.len(), r.rows.len()), (2, 0));
        let e = ImportReq::build(csv_of(&["id"], &[]), "t".into(), String::new(), false, false, Some(&t)).unwrap_err();
        assert_eq!(e, "The file has no data rows");
    }

    #[test]
    fn a_backup_header_names_its_database_and_a_mismatch_warns() {
        use crate::db::Dialect;
        let pg = "-- Kura backup of \"my db\" (PostgreSQL)\n-- Restore it\n\nCREATE TABLE t (a int);";
        assert_eq!(backup_source(pg), Some("PostgreSQL"));
        assert_eq!(backup_source(&format!("\u{feff}{pg}")), Some("PostgreSQL"));
        assert_eq!(backup_source("-- Kura backup of \"x (y)\" (MySQL)\n"), Some("MySQL"));
        assert_eq!(backup_source("-- Kura backup of \"x\" (Oracle)\n"), None);
        assert_eq!(backup_source("CREATE TABLE t (a int);"), None);
        assert_eq!(dialect_warning(pg, Dialect::Pg), None);
        assert_eq!(dialect_warning(pg, Dialect::My).as_deref(), Some("This backup was made from PostgreSQL; restoring into MySQL may fail part-way."));
        assert_eq!(dialect_warning("SELECT 1", Dialect::My), None);
        assert!(dialect_of("postgres") == Dialect::Pg && dialect_of("sqlite") == Dialect::Sqlite && dialect_of("mysql") == Dialect::My);
    }

    #[test]
    fn inside_dir_sees_through_dot_dot_and_symlinks() {
        let base = std::env::temp_dir().join(format!("kura-inside-{}", uuid::Uuid::new_v4()));
        let data = base.join("data");
        let other = base.join("other");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        assert!(inside_dir(&data, &data.join("x.csv")));
        assert!(!inside_dir(&data, &other.join("x.csv")));
        // `..` out of one folder into the data folder
        assert!(inside_dir(&data, &other.join("../data/x.csv")));
        assert!(!inside_dir(&data, &data.join("../other/x.csv")));
        // a symlinked folder that leads in, and a symlinked file that does
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&data, other.join("link")).unwrap();
            assert!(inside_dir(&data, &other.join("link/x.csv")));
            std::fs::write(data.join("real.csv"), "").unwrap();
            std::os::unix::fs::symlink(data.join("real.csv"), other.join("alias.csv")).unwrap();
            assert!(inside_dir(&data, &other.join("alias.csv")));
        }
        // a folder that is only named alike is not inside
        std::fs::create_dir_all(base.join("data2")).unwrap();
        assert!(!inside_dir(&data, &base.join("data2/x.csv")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn tilde_expands_and_shows_back() {
        let home = Path::new("/home/u");
        assert_eq!(expand_tilde("~", Some(home)), PathBuf::from("/home/u"));
        assert_eq!(expand_tilde("~/a/b.csv", Some(home)), PathBuf::from("/home/u/a/b.csv"));
        assert_eq!(expand_tilde("~x/a", Some(home)), PathBuf::from("~x/a"));
        assert_eq!(expand_tilde("/etc/x", Some(home)), PathBuf::from("/etc/x"));
        assert_eq!(expand_tilde("~/a", None), PathBuf::from("~/a"));
        assert_eq!(tilde_path(Path::new("/home/u/Downloads/x.csv"), Some(home)), "~/Downloads/x.csv");
        assert_eq!(tilde_path(Path::new("/tmp/x.csv"), Some(home)), "/tmp/x.csv");
    }

    #[test]
    fn the_default_directory_is_downloads_or_the_current_one() {
        let base = std::env::temp_dir().join(format!("kura-files-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let cwd = Path::new("/somewhere");
        assert_eq!(default_dir(Some(&base), cwd), PathBuf::from("/somewhere"));
        assert_eq!(default_dir(None, cwd), PathBuf::from("/somewhere"));
        std::fs::create_dir(base.join("Downloads")).unwrap();
        assert_eq!(default_dir(Some(&base), cwd), base.join("Downloads"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn completion_finishes_names_and_lists_the_ambiguous() {
        let base = std::env::temp_dir().join(format!("kura-files-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("docs")).unwrap();
        for f in ["orders.csv", "orders.json", "other.sql", ".hidden"] {
            std::fs::write(base.join(f), "").unwrap();
        }
        let dir = format!("{}/", base.display());
        // one match: the whole name, a directory with its slash
        assert_eq!(complete(&format!("{dir}oth"), None), (format!("{dir}other.sql"), vec![]));
        assert_eq!(complete(&format!("{dir}do"), None).0, format!("{dir}docs/"));
        // several: the common start and the candidates
        let (text, cands) = complete(&format!("{dir}o"), None);
        assert_eq!(text, format!("{dir}o"));
        assert_eq!(cands, vec!["orders.csv", "orders.json", "other.sql"]);
        assert_eq!(complete(&format!("{dir}ord"), None).0, format!("{dir}orders."));
        // nothing matches: unchanged; dot files only when asked for
        assert_eq!(complete(&format!("{dir}zzz"), None), (format!("{dir}zzz"), vec![]));
        assert_eq!(complete(&dir, None).1, vec!["docs/", "orders.csv", "orders.json", "other.sql"]);
        assert_eq!(complete(&format!("{dir}."), None).0, format!("{dir}.hidden"));
        // ~ is expanded to find the directory but kept in the text
        let rel = base.file_name().unwrap().to_string_lossy().into_owned();
        let parent = base.parent().unwrap();
        assert_eq!(complete(&format!("~/{rel}/oth"), Some(parent)).0, format!("~/{rel}/other.sql"));
        assert_eq!(complete("~", Some(parent)).0, "~/");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn stamps_names_and_sizes() {
        assert_eq!(stamp_utc(0), "19700101-0000");
        assert_eq!(stamp_utc(1_700_000_000), "20231114-2213");
        assert_eq!(stamp_utc(951_782_400 + 86_399), "20000229-2359");
        assert_eq!(file_stem("my db/prod #1"), "my_db_prod__1");
        assert_eq!(file_stem("สวัสดี"), "สวัสดี");
        assert_eq!(file_stem(""), "kura");
        assert_eq!(thousands(1_000_000), "1,000,000");
        assert_eq!(thousands(12), "12");
        assert_eq!(human_size(900), "900 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(stamp_now().len(), 13);
    }
}
