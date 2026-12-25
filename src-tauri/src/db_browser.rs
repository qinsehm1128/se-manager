//! Read-only paging over SQLite, CSV and JSON Lines files, shared by the
//! desktop command and `GET /fs/data`.
//!
//! SQLite files are queried in place on a read-only connection. CSV and JSON
//! Lines are loaded once into a private temporary SQLite database, which SQLite
//! spills to a temp file it deletes itself, so paging, sorting and filtering
//! are the same query for every format.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{params_from_iter, Connection, ErrorCode, OpenFlags};
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

const SQLITE_HEADER: &[u8] = b"SQLite format 3\0";
const DEFAULT_ROWS: u32 = 200;
const MAX_ROWS: u32 = 500;
const MAX_COLUMNS: usize = 500;
/// Every row is as wide as the widest one, so short rows can add up to far more
/// than the file has.
const MAX_CELLS: usize = if cfg!(test) { 100_000 } else { 20_000_000 };
const MAX_CELL_CHARS: usize = 4096;
const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_FILTER_CHARS: usize = 1000;
/// Only this much of a CSV or JSON Lines file is loaded; the page says so.
const MAX_LOAD_BYTES: u64 = if cfg!(test) {
    64 * 1024
} else {
    64 * 1024 * 1024
};
const SNIFF_BYTES: usize = 64 * 1024;
const MAX_LOADED: usize = 4;
const LOADED_IDLE: Duration = Duration::from_secs(10 * 60);
/// A view can run forever, so every query has a deadline.
const QUERY_LIMIT: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 10_000 });
const COUNT_LIMIT: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 2_000 });
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

#[derive(Debug, Serialize)]
pub struct DataBrowseError {
    pub error: String,
    pub code: &'static str,
}

impl DataBrowseError {
    pub(crate) fn new(code: &'static str, error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            code,
        }
    }
}

impl From<std::io::Error> for DataBrowseError {
    fn from(error: std::io::Error) -> Self {
        Self::new("READ_ERROR", error.to_string())
    }
}

impl From<csv::Error> for DataBrowseError {
    fn from(error: csv::Error) -> Self {
        Self::new("READ_ERROR", error.to_string())
    }
}

impl From<rusqlite::Error> for DataBrowseError {
    fn from(error: rusqlite::Error) -> Self {
        let code = match error.sqlite_error_code() {
            Some(ErrorCode::OperationInterrupted) => "QUERY_TIMEOUT",
            Some(ErrorCode::NotADatabase) => "NOT_A_DATABASE",
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => "DATABASE_BUSY",
            _ => "READ_ERROR",
        };
        Self::new(code, error.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DataFormat {
    Sqlite,
    Csv,
    Jsonl,
}

/// One page request. `sort` is a zero-based index into the returned columns.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DataPageRequest {
    pub path: String,
    pub table: Option<String>,
    pub offset: u64,
    pub limit: Option<u32>,
    pub sort: Option<usize>,
    pub descending: bool,
    pub filter: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DataTable {
    pub name: String,
    pub view: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataColumn {
    pub name: String,
    pub data_type: Option<String>,
}

/// A cell is null, a number, a string, `{ "blob": bytes }`, or
/// `{ "text": start }` for text too long to send whole.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataPage {
    pub format: DataFormat,
    /// Tables and views of a SQLite file; empty for the other formats.
    pub tables: Vec<DataTable>,
    pub table: Option<String>,
    pub columns: Vec<DataColumn>,
    pub rows: Vec<Vec<Value>>,
    /// Matching rows, on the first page only. Null when counting took too long.
    pub total: Option<u64>,
    pub has_more: bool,
    /// Part of the file or of its columns is left out.
    pub partial: bool,
    /// JSON Lines that could not be parsed.
    pub skipped_lines: u64,
}

struct Column {
    name: String,
    data_type: Option<String>,
    /// Quoted SQL identifier.
    expr: String,
    /// Text that holds only numbers, so it sorts as numbers.
    numeric_text: bool,
}

impl Column {
    fn public(&self) -> DataColumn {
        DataColumn {
            name: self.name.clone(),
            data_type: self.data_type.clone(),
        }
    }
}

pub fn data_format(path: &Path) -> Result<DataFormat, DataBrowseError> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "db" | "db3" | "sqlite" | "sqlite3" => Ok(DataFormat::Sqlite),
        "csv" | "tsv" => Ok(DataFormat::Csv),
        "jsonl" | "ndjson" => Ok(DataFormat::Jsonl),
        _ => Err(DataBrowseError::new(
            "UNSUPPORTED_DATA_FORMAT",
            format!("Unsupported data file: {extension}"),
        )),
    }
}

/// Reads one page. HTTP callers must authorize the canonical path against their
/// ingress-specific project boundary before calling this.
pub fn load_data_page(
    path: &Path,
    format: DataFormat,
    request: &DataPageRequest,
) -> Result<DataPage, DataBrowseError> {
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(DataBrowseError::new(
            "PATH_TRAVERSAL",
            "Data path contains '..'",
        ));
    }
    let path = path.canonicalize()?;
    let metadata = fs::metadata(&path)?;
    if !metadata.is_file() {
        return Err(DataBrowseError::new("READ_ERROR", "Not a regular file"));
    }
    match format {
        DataFormat::Sqlite => sqlite_page(&path, request),
        DataFormat::Csv | DataFormat::Jsonl => loaded_page(path, &metadata, format, request),
    }
}

#[tauri::command]
pub async fn read_data_page(request: DataPageRequest) -> Result<DataPage, DataBrowseError> {
    let result = tauri::async_runtime::spawn_blocking(move || {
        let path = Path::new(&request.path);
        load_data_page(path, data_format(path)?, &request)
    })
    .await
    .map_err(|error| DataBrowseError::new("READ_ERROR", format!("Data task failed: {error}")))
    .and_then(|page| page);
    if let Err(error) = &result {
        log::warn!(target: "se_manager::db_browser", "data page failed code={}", error.code);
    }
    result
}

// ---- Queries ----

fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn start_deadline(connection: &Connection, limit: Duration) {
    let deadline = Instant::now() + limit;
    connection.progress_handler(1000, Some(move || Instant::now() >= deadline));
}

fn like_pattern(filter: Option<&str>) -> Result<Option<String>, DataBrowseError> {
    let Some(filter) = filter.filter(|filter| !filter.is_empty()) else {
        return Ok(None);
    };
    if filter.chars().count() > MAX_FILTER_CHARS {
        return Err(DataBrowseError::new(
            "INVALID_REQUEST",
            "Filter is too long",
        ));
    }
    let mut pattern = String::from("%");
    for character in filter.chars() {
        if matches!(character, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('%');
    Ok(Some(pattern))
}

/// The cell and roughly how many bytes it adds to the page.
fn cell(value: ValueRef<'_>) -> (Value, usize) {
    match value {
        ValueRef::Null => (Value::Null, 4),
        // JavaScript rounds larger integers, so they travel as text.
        ValueRef::Integer(n) if n.unsigned_abs() > MAX_SAFE_INTEGER => (json!(n.to_string()), 20),
        ValueRef::Integer(n) => (json!(n), 8),
        ValueRef::Real(n) if n.is_finite() => (json!(n), 8),
        ValueRef::Real(n) => (json!(n.to_string()), 8),
        ValueRef::Blob(bytes) => (json!({ "blob": bytes.len() }), 16),
        ValueRef::Text(bytes) => {
            let text = String::from_utf8_lossy(bytes);
            match text.char_indices().nth(MAX_CELL_CHARS) {
                Some((end, _)) => (json!({ "text": &text[..end] }), end),
                None => (json!(text), text.len()),
            }
        }
    }
}

struct Rows {
    rows: Vec<Vec<Value>>,
    total: Option<u64>,
    has_more: bool,
}

/// `table` is already quoted.
fn read_rows(
    connection: &Connection,
    table: &str,
    columns: &[Column],
    request: &DataPageRequest,
) -> Result<Rows, DataBrowseError> {
    if columns.is_empty() {
        return Ok(Rows {
            rows: Vec::new(),
            total: Some(0),
            has_more: false,
        });
    }
    let limit = request.limit.unwrap_or(DEFAULT_ROWS).clamp(1, MAX_ROWS) as usize;
    let offset = i64::try_from(request.offset)
        .map_err(|_| DataBrowseError::new("INVALID_REQUEST", "Offset is out of range"))?;
    let pattern = like_pattern(request.filter.as_deref())?;
    let condition = if pattern.is_some() {
        let terms: Vec<String> = columns
            .iter()
            .map(|column| format!("{} LIKE ?1 ESCAPE '\\'", column.expr))
            .collect();
        format!(" WHERE {}", terms.join(" OR "))
    } else {
        String::new()
    };
    let order = match request.sort {
        None => String::new(),
        Some(index) => {
            let column = columns
                .get(index)
                .ok_or_else(|| DataBrowseError::new("INVALID_REQUEST", "No such sort column"))?;
            let key = if column.numeric_text {
                format!("CAST(NULLIF({}, '') AS REAL)", column.expr)
            } else {
                column.expr.clone()
            };
            let direction = if request.descending { "DESC" } else { "ASC" };
            format!(" ORDER BY {key} {direction}")
        }
    };
    let list: Vec<&str> = columns.iter().map(|column| column.expr.as_str()).collect();
    let list = list.join(", ");
    let sql = |tie: &str| {
        format!(
            "SELECT {list} FROM {table}{condition}{order}{tie} LIMIT {} OFFSET {offset}",
            limit + 1
        )
    };

    start_deadline(connection, QUERY_LIMIT);
    let mut statement = if order.is_empty() {
        connection.prepare(&sql(""))?
    } else {
        // Equal keys must keep one order across pages. Views and WITHOUT ROWID
        // tables have no rowid to break the tie with.
        connection
            .prepare(&sql(", rowid"))
            .or_else(|_| connection.prepare(&sql("")))?
    };
    let mut found = statement.query(params_from_iter(pattern.iter()))?;
    let mut rows = Vec::new();
    let mut bytes = 0;
    let mut has_more = false;
    while let Some(row) = found.next()? {
        if rows.len() == limit || bytes > MAX_PAGE_BYTES {
            has_more = true;
            break;
        }
        let mut cells = Vec::with_capacity(columns.len());
        for index in 0..columns.len() {
            let (value, size) = cell(row.get_ref(index)?);
            bytes += size;
            cells.push(value);
        }
        rows.push(cells);
    }

    let total = if offset > 0 {
        None
    } else if has_more {
        start_deadline(connection, COUNT_LIMIT);
        let count = connection.query_row(
            &format!("SELECT COUNT(*) FROM {table}{condition}"),
            params_from_iter(pattern.iter()),
            |row| row.get::<_, i64>(0),
        );
        match count {
            Ok(count) => u64::try_from(count).ok(),
            Err(error) if error.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) => {
                None
            }
            Err(error) => return Err(error.into()),
        }
    } else {
        Some(rows.len() as u64)
    };
    Ok(Rows {
        rows,
        total,
        has_more,
    })
}

// ---- SQLite files ----

fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = if cfg!(windows) {
        text.strip_prefix(r"\\?\")
            .unwrap_or(&text)
            .replace('\\', "/")
    } else {
        text.into_owned()
    };
    let mut uri = String::from(if text.starts_with('/') {
        "file://"
    } else {
        "file:///"
    });
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~:".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

fn open_sqlite(path: &Path) -> Result<Connection, DataBrowseError> {
    let mut header = Vec::with_capacity(20);
    File::open(path)?.take(20).read_to_end(&mut header)?;
    if !header.is_empty() && !header.starts_with(SQLITE_HEADER) {
        return Err(DataBrowseError::new(
            "NOT_A_DATABASE",
            "Not a SQLite database, or it is encrypted",
        ));
    }
    let mut sidecar = path.as_os_str().to_owned();
    sidecar.push("-wal");
    // Bytes 18 and 19 are 2 in WAL mode. Opening such a file creates -wal and
    // -shm files next to it, so a database nobody has open is read as immutable.
    let idle_wal =
        header.get(18..20).is_some_and(|mode| mode.contains(&2)) && !Path::new(&sidecar).exists();
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = if idle_wal {
        Connection::open_with_flags(
            format!("{}?immutable=1", file_uri(path)),
            flags | OpenFlags::SQLITE_OPEN_URI,
        )?
    } else {
        Connection::open_with_flags(path, flags)?
    };
    connection.busy_timeout(Duration::from_secs(2))?;
    // The schema comes from the file: its views must not reach unsafe functions.
    connection.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
    Ok(connection)
}

fn list_tables(connection: &Connection) -> Result<Vec<DataTable>, DataBrowseError> {
    let mut statement = connection.prepare(
        "SELECT name, type = 'view' FROM sqlite_master
         WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'
         ORDER BY type, name COLLATE NOCASE",
    )?;
    let tables = statement
        .query_map([], |row| {
            Ok(DataTable {
                name: row.get(0)?,
                view: row.get(1)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(tables)
}

fn list_columns(connection: &Connection, table: &str) -> Result<Vec<Column>, DataBrowseError> {
    let mut statement = connection
        .prepare("SELECT name, type FROM pragma_table_xinfo(?1) WHERE hidden <> 1 ORDER BY cid")?;
    let columns = statement
        .query_map([table], |row| {
            let name: String = row.get(0)?;
            let data_type: Option<String> = row.get(1)?;
            Ok(Column {
                expr: quote(&name),
                name,
                data_type: data_type.filter(|kind| !kind.is_empty()),
                numeric_text: false,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(columns)
}

fn sqlite_page(path: &Path, request: &DataPageRequest) -> Result<DataPage, DataBrowseError> {
    let connection = open_sqlite(path)?;
    start_deadline(&connection, QUERY_LIMIT);
    let tables = list_tables(&connection)?;
    let table = match &request.table {
        Some(name) => {
            if !tables.iter().any(|table| &table.name == name) {
                return Err(DataBrowseError::new(
                    "TABLE_NOT_FOUND",
                    format!("No such table: {name}"),
                ));
            }
            Some(name.clone())
        }
        None => tables.first().map(|table| table.name.clone()),
    };
    let mut columns = match &table {
        Some(name) => list_columns(&connection, name)?,
        None => Vec::new(),
    };
    let partial = columns.len() > MAX_COLUMNS;
    columns.truncate(MAX_COLUMNS);
    let rows = read_rows(
        &connection,
        &quote(table.as_deref().unwrap_or_default()),
        &columns,
        request,
    )?;
    Ok(DataPage {
        format: DataFormat::Sqlite,
        tables,
        table,
        columns: columns.iter().map(Column::public).collect(),
        rows: rows.rows,
        total: rows.total,
        has_more: rows.has_more,
        partial,
        skipped_lines: 0,
    })
}

// ---- CSV and JSON Lines, loaded into a temporary database ----

#[derive(PartialEq)]
struct LoadKey {
    path: PathBuf,
    format: DataFormat,
    modified: Option<SystemTime>,
    len: u64,
}

struct Loaded {
    key: LoadKey,
    connection: Connection,
    columns: Vec<Column>,
    partial: bool,
    skipped_lines: u64,
    used: Instant,
}

/// Recently read files, newest last. Holding the lock while loading keeps
/// concurrent requests for one file from loading it twice.
static LOADED: Mutex<Vec<Loaded>> = Mutex::new(Vec::new());

fn loaded_page(
    path: PathBuf,
    metadata: &fs::Metadata,
    format: DataFormat,
    request: &DataPageRequest,
) -> Result<DataPage, DataBrowseError> {
    let key = LoadKey {
        path,
        format,
        modified: metadata.modified().ok(),
        len: metadata.len(),
    };
    let mut cache = LOADED.lock();
    cache.retain(|entry| entry.used.elapsed() < LOADED_IDLE);
    let mut entry = match cache.iter().position(|entry| entry.key == key) {
        Some(index) => cache.remove(index),
        None => {
            // An older version of the same file will not be asked for again.
            cache.retain(|entry| entry.key.path != key.path);
            load(key)?
        }
    };
    let rows = read_rows(&entry.connection, "data", &entry.columns, request);
    let page = rows.map(|rows| DataPage {
        format,
        tables: Vec::new(),
        table: None,
        columns: entry.columns.iter().map(Column::public).collect(),
        rows: rows.rows,
        total: rows.total,
        has_more: rows.has_more,
        partial: entry.partial,
        skipped_lines: entry.skipped_lines,
    });
    entry.used = Instant::now();
    if cache.len() >= MAX_LOADED {
        cache.remove(0);
    }
    cache.push(entry);
    page
}

fn load(key: LoadKey) -> Result<Loaded, DataBrowseError> {
    let (text, cut) = read_text(&key.path)?;
    // An empty name is SQLite's private on-disk temporary database.
    let mut connection = Connection::open("")?;
    connection.execute_batch("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;")?;
    let table = if key.format == DataFormat::Jsonl {
        load_jsonl(&mut connection, &text)?
    } else {
        let tabs = key
            .path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("tsv"));
        load_csv(&mut connection, &text, tabs)?
    };
    Ok(Loaded {
        key,
        connection,
        columns: table.columns,
        partial: cut || table.partial,
        skipped_lines: table.skipped_lines,
        used: Instant::now(),
    })
}

/// The file as text, and whether its end was left out.
fn read_text(path: &Path) -> Result<(String, bool), DataBrowseError> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_LOAD_BYTES + 1)
        .read_to_end(&mut bytes)?;
    let cut = bytes.len() as u64 > MAX_LOAD_BYTES;
    if cut {
        let wide = encoding_rs::Encoding::for_bom(&bytes)
            .is_some_and(|(encoding, _)| encoding != encoding_rs::UTF_8);
        let end = if wide {
            bytes.len() & !1
        } else {
            bytes
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |at| at + 1)
        };
        bytes.truncate(end);
    }
    Ok((decode(bytes), cut))
}

/// Spreadsheets on Chinese systems still export GBK, so that is tried before
/// giving up on bytes that are not UTF-8.
fn decode(bytes: Vec<u8>) -> String {
    if let Some((encoding, mark)) = encoding_rs::Encoding::for_bom(&bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[mark..])
            .0
            .into_owned();
    }
    String::from_utf8(bytes).unwrap_or_else(|error| {
        let bytes = error.as_bytes();
        let (text, failed) = encoding_rs::GB18030.decode_without_bom_handling(bytes);
        if failed {
            String::from_utf8_lossy(bytes).into_owned()
        } else {
            text.into_owned()
        }
    })
}

struct LoadedTable {
    columns: Vec<Column>,
    partial: bool,
    skipped_lines: u64,
}

/// Creates `data(c0, c1, ...)` and returns the matching INSERT. Columns have no
/// declared type, so values stay exactly as they were read.
fn create_data_table(connection: &Connection, width: usize) -> Result<String, DataBrowseError> {
    let names: Vec<String> = (0..width).map(|index| format!("c{index}")).collect();
    connection.execute_batch(&format!("CREATE TABLE data({})", names.join(", ")))?;
    Ok(format!(
        "INSERT INTO data VALUES({})",
        vec!["?"; width].join(", ")
    ))
}

fn data_column(index: usize, name: String, numeric_text: bool) -> Column {
    Column {
        name,
        data_type: None,
        expr: format!("c{index}"),
        numeric_text,
    }
}

fn csv_reader(text: &str, delimiter: u8) -> csv::Reader<&[u8]> {
    csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes())
}

/// The separator that splits the first records most evenly, comma when none does.
fn sniff_delimiter(text: &str) -> u8 {
    let mut sample = text;
    if text.len() > SNIFF_BYTES {
        let mut end = SNIFF_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        sample = &text[..end];
        sample = &sample[..sample.rfind('\n').map_or(end, |at| at + 1)];
    }
    let mut best = (b',', (false, 1));
    for delimiter in [b',', b';', b'\t', b'|'] {
        let widths: Vec<usize> = csv_reader(sample, delimiter)
            .records()
            .take(20)
            .filter_map(|record| record.ok().map(|record| record.len()))
            .collect();
        let narrowest = widths.iter().copied().min().unwrap_or(0);
        let even = widths.iter().all(|width| *width == narrowest);
        if narrowest > 1 && (even, narrowest) > best.1 {
            best = (delimiter, (even, narrowest));
        }
    }
    best.0
}

fn is_number(text: &str) -> bool {
    text.trim().parse::<f64>().is_ok_and(f64::is_finite)
}

/// A header names its columns: distinct words, none of them a number.
fn is_header(record: &csv::StringRecord) -> bool {
    let mut seen = HashSet::new();
    let mut named = record.iter().filter(|name| !name.trim().is_empty());
    named.all(|name| !is_number(name) && seen.insert(name)) && !seen.is_empty()
}

fn load_csv(
    connection: &mut Connection,
    text: &str,
    tabs: bool,
) -> Result<LoadedTable, DataBrowseError> {
    let delimiter = if tabs { b'\t' } else { sniff_delimiter(text) };
    let mut record = csv::StringRecord::new();
    let mut first = None;
    let mut width = 0;
    // Per column below the first record: whether every value is a number.
    let mut numbers: Vec<Option<bool>> = Vec::new();
    let mut reader = csv_reader(text, delimiter);
    while reader.read_record(&mut record)? {
        width = width.max(record.len());
        if first.is_none() {
            first = Some(record.clone());
            continue;
        }
        numbers.resize(width.max(numbers.len()), None);
        for (index, value) in record.iter().enumerate() {
            if !value.is_empty() && numbers[index] != Some(false) {
                numbers[index] = Some(is_number(value));
            }
        }
    }
    let mut partial = width > MAX_COLUMNS;
    let width = width.min(MAX_COLUMNS);
    let Some(first) = first.filter(|_| width > 0) else {
        return Ok(LoadedTable {
            columns: Vec::new(),
            partial: false,
            skipped_lines: 0,
        });
    };
    let header = is_header(&first);
    let columns = (0..width)
        .map(|index| {
            let value = first.get(index).unwrap_or("");
            let below = numbers.get(index).copied().flatten();
            let name = Some(value.trim()).filter(|name| header && !name.is_empty());
            let numeric = if header || value.is_empty() {
                below == Some(true)
            } else {
                below != Some(false) && is_number(value)
            };
            let name = name.map_or_else(|| (index + 1).to_string(), str::to_owned);
            data_column(index, name, numeric)
        })
        .collect();

    let insert = create_data_table(connection, width)?;
    let transaction = connection.transaction()?;
    {
        let mut statement = transaction.prepare(&insert)?;
        let mut reader = csv_reader(text, delimiter);
        let mut skip = header;
        let mut rows_left = MAX_CELLS / width;
        while reader.read_record(&mut record)? {
            if std::mem::take(&mut skip) {
                continue;
            }
            if rows_left == 0 {
                partial = true;
                break;
            }
            rows_left -= 1;
            statement.execute(params_from_iter((0..width).map(|index| record.get(index))))?;
        }
    }
    transaction.commit()?;
    Ok(LoadedTable {
        columns,
        partial,
        skipped_lines: 0,
    })
}

/// A JSON object's fields in the order the file has them.
struct Fields {
    list: Vec<(String, Value)>,
    /// It has more than [`MAX_COLUMNS`].
    cut: bool,
}

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldsVisitor;
        impl<'de> Visitor<'de> for FieldsVisitor {
            type Value = Fields;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
                let mut list = Vec::new();
                while list.len() < MAX_COLUMNS {
                    match map.next_entry()? {
                        Some(field) => list.push(field),
                        None => return Ok(Fields { list, cut: false }),
                    }
                }
                let mut cut = false;
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {
                    cut = true;
                }
                Ok(Fields { list, cut })
            }
        }
        deserializer.deserialize_map(FieldsVisitor)
    }
}

/// None for a line that is not JSON. A line that is not an object is one value.
fn parse_line(line: &str) -> Option<Fields> {
    if line.trim_start().starts_with('{') {
        return serde_json::from_str(line).ok();
    }
    let value = serde_json::from_str(line).ok()?;
    Some(Fields {
        list: vec![("value".to_owned(), value)],
        cut: false,
    })
}

fn sql_value(value: Value) -> SqlValue {
    match value {
        Value::Null => SqlValue::Null,
        Value::String(text) => SqlValue::Text(text),
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(integer), _) => SqlValue::Integer(integer),
            (None, Some(real)) if !number.is_u64() => SqlValue::Real(real),
            _ => SqlValue::Text(number.to_string()),
        },
        other => SqlValue::Text(other.to_string()),
    }
}

fn load_jsonl(connection: &mut Connection, text: &str) -> Result<LoadedTable, DataBrowseError> {
    let lines = || text.lines().filter(|line| !line.trim().is_empty());
    let mut names: Vec<String> = Vec::new();
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut partial = false;
    let mut skipped_lines = 0;
    for line in lines() {
        let Some(fields) = parse_line(line) else {
            skipped_lines += 1;
            continue;
        };
        partial |= fields.cut;
        for (name, _) in fields.list {
            if places.contains_key(&name) {
                continue;
            }
            if names.len() == MAX_COLUMNS {
                partial = true;
                break;
            }
            places.insert(name.clone(), names.len());
            names.push(name);
        }
    }
    let width = names.len();
    if width > 0 {
        let insert = create_data_table(connection, width)?;
        let transaction = connection.transaction()?;
        {
            let mut statement = transaction.prepare(&insert)?;
            let mut rows_left = MAX_CELLS / width;
            for fields in lines().filter_map(parse_line) {
                if rows_left == 0 {
                    partial = true;
                    break;
                }
                rows_left -= 1;
                let mut row = vec![SqlValue::Null; width];
                for (name, value) in fields.list {
                    if let Some(index) = places.get(&name) {
                        row[*index] = sql_value(value);
                    }
                }
                statement.execute(params_from_iter(row))?;
            }
        }
        transaction.commit()?;
    }
    let columns = names
        .into_iter()
        .enumerate()
        .map(|(index, name)| data_column(index, name, false))
        .collect();
    Ok(LoadedTable {
        columns,
        partial,
        skipped_lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("se-db-browser-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn file(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, content).unwrap();
            path
        }

        fn database(&self, sql: &str) -> PathBuf {
            let path = self.0.join("a b#.db");
            Connection::open(&path).unwrap().execute_batch(sql).unwrap();
            path
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn page(path: &Path, request: DataPageRequest) -> Result<DataPage, DataBrowseError> {
        load_data_page(path, data_format(path)?, &request)
    }

    fn all(path: &Path) -> DataPage {
        page(path, DataPageRequest::default()).unwrap()
    }

    fn code(result: Result<DataPage, DataBrowseError>) -> &'static str {
        result.unwrap_err().code
    }

    fn column_names(page: &DataPage) -> Vec<&str> {
        page.columns
            .iter()
            .map(|column| column.name.as_str())
            .collect()
    }

    fn first_cells(page: &DataPage) -> Vec<Value> {
        page.rows.iter().map(|row| row[0].clone()).collect()
    }

    const PEOPLE: &str = "CREATE TABLE people(name TEXT, age INTEGER);
        INSERT INTO people VALUES('Ann', 30), ('Bob', 25), ('100%', 30), ('Cid', NULL);
        CREATE VIEW adults AS SELECT name FROM people WHERE age >= 30;";

    #[test]
    fn sqlite_pages_sorts_and_filters_without_touching_the_file() {
        let fixture = Fixture::new();
        let path = fixture.database(PEOPLE);
        let before = fs::read(&path).unwrap();

        let first = page(
            &path,
            DataPageRequest {
                limit: Some(3),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(first.table.as_deref(), Some("people"));
        assert_eq!(
            first
                .tables
                .iter()
                .map(|t| (t.name.as_str(), t.view))
                .collect::<Vec<_>>(),
            [("people", false), ("adults", true)]
        );
        assert_eq!(first.columns[1].data_type.as_deref(), Some("INTEGER"));
        assert_eq!((first.total, first.has_more), (Some(4), true));

        let rest = page(
            &path,
            DataPageRequest {
                offset: 3,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rest.rows, [[json!("Cid"), Value::Null]]);
        assert_eq!((rest.total, rest.has_more), (None, false));

        let sorted = page(
            &path,
            DataPageRequest {
                sort: Some(1),
                descending: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            first_cells(&sorted),
            [json!("Ann"), json!("100%"), json!("Bob"), json!("Cid")]
        );

        let filtered = page(
            &path,
            DataPageRequest {
                filter: Some("%".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(first_cells(&filtered), [json!("100%")]);

        let view = page(
            &path,
            DataPageRequest {
                table: Some("adults".into()),
                sort: Some(0),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(first_cells(&view), [json!("100%"), json!("Ann")]);

        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fixture.names(), ["a b#.db"]);
    }

    #[test]
    fn a_wal_database_is_read_live_and_left_without_new_files_when_idle() {
        let fixture = Fixture::new();
        let path = fixture.database("PRAGMA journal_mode=WAL; CREATE TABLE t(a);");
        assert_eq!(fixture.names(), ["a b#.db"]);
        assert_eq!(all(&path).rows.len(), 0);
        assert_eq!(fixture.names(), ["a b#.db"]);

        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("INSERT INTO t VALUES(1);").unwrap();
        assert_eq!(first_cells(&all(&path)), [json!(1)]);
    }

    #[test]
    fn cells_stay_exact_and_bounded() {
        let fixture = Fixture::new();
        let path = fixture.database(&format!(
            "CREATE TABLE t(big, blob, long);
             INSERT INTO t VALUES(9007199254740993, x'0102', '{}');",
            "字".repeat(MAX_CELL_CHARS + 1)
        ));
        assert_eq!(
            all(&path).rows[0],
            [
                json!("9007199254740993"),
                json!({ "blob": 2 }),
                json!({ "text": "字".repeat(MAX_CELL_CHARS) })
            ]
        );
    }

    #[test]
    fn a_page_stops_at_its_byte_budget_and_the_next_one_continues() {
        let fixture = Fixture::new();
        let path = fixture.database(&format!(
            "CREATE TABLE t(id, a, b, c, d);
             WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 400)
             INSERT INTO t SELECT x, '{0}', '{0}', '{0}', '{0}' FROM n;",
            "x".repeat(MAX_CELL_CHARS)
        ));
        let first = page(
            &path,
            DataPageRequest {
                limit: Some(400),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(first.has_more && first.rows.len() < 400);
        assert_eq!(first.total, Some(400));
        let next = page(
            &path,
            DataPageRequest {
                offset: first.rows.len() as u64,
                limit: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(next.rows[0][0], json!(first.rows.len() + 1));
    }

    #[test]
    fn an_endless_view_cannot_hang_the_reader() {
        let fixture = Fixture::new();
        let path = fixture.database(
            "CREATE VIEW endless AS WITH RECURSIVE n(x) AS
             (SELECT 1 UNION ALL SELECT x + 1 FROM n) SELECT x FROM n;",
        );
        let first = all(&path);
        assert_eq!((first.rows.len(), first.total), (200, None));
        assert!(first.has_more);
        let sorted = DataPageRequest {
            sort: Some(0),
            ..Default::default()
        };
        assert_eq!(code(page(&path, sorted)), "QUERY_TIMEOUT");
    }

    #[test]
    fn bad_requests_and_files_report_a_code() {
        let fixture = Fixture::new();
        let people = fixture.database(PEOPLE);
        let request = DataPageRequest::default;
        let fake = fixture.file("fake.db", "hello, this is not a database at all");
        assert_eq!(code(page(&fake, request())), "NOT_A_DATABASE");
        assert_eq!(all(&fixture.file("empty.db", "")).tables.len(), 0);
        assert_eq!(
            code(page(&fixture.0.join("missing.csv"), request())),
            "READ_ERROR"
        );
        assert_eq!(
            code(page(&fixture.file("a.txt", "a"), request())),
            "UNSUPPORTED_DATA_FORMAT"
        );
        assert_eq!(
            code(page(&fixture.0.join("..").join("x.csv"), request())),
            "PATH_TRAVERSAL"
        );
        let table = Some("people\"; DROP TABLE people".to_owned());
        assert_eq!(
            code(page(&people, DataPageRequest { table, ..request() })),
            "TABLE_NOT_FOUND"
        );
        assert_eq!(
            code(page(
                &people,
                DataPageRequest {
                    sort: Some(9),
                    ..request()
                }
            )),
            "INVALID_REQUEST"
        );
    }

    #[test]
    fn csv_finds_its_separator_header_and_numbers() {
        let fixture = Fixture::new();
        let path = fixture.file(
            "a.csv",
            "id;note\r\n10;\"two\nlines; quoted\"\r\n9;\r\n007;short\r\n",
        );
        let data = all(&path);
        assert_eq!(column_names(&data), ["id", "note"]);
        assert_eq!(data.rows[0], [json!("10"), json!("two\nlines; quoted")]);
        let sorted = page(
            &path,
            DataPageRequest {
                sort: Some(0),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            first_cells(&sorted),
            [json!("007"), json!("9"), json!("10")]
        );
    }

    #[test]
    fn csv_without_a_header_keeps_its_first_row_and_uneven_rows() {
        let fixture = Fixture::new();
        let data = all(&fixture.file("a.csv", "1,x\n2,y,extra\n"));
        assert_eq!(column_names(&data), ["1", "2", "3"]);
        assert_eq!(data.rows[0], [json!("1"), json!("x"), Value::Null]);
        assert_eq!(all(&fixture.file("empty.csv", "")).columns.len(), 0);
    }

    #[test]
    fn csv_reads_gbk_and_utf16() {
        let fixture = Fixture::new();
        let (gbk, _, _) = encoding_rs::GBK.encode("姓名,城市\n张三,北京\n");
        assert_eq!(
            all(&fixture.file("gbk.csv", &gbk)).rows[0],
            [json!("张三"), json!("北京")]
        );
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend("名\t值\n甲\t1\n".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(
            all(&fixture.file("wide.tsv", utf16)).rows[0],
            [json!("甲"), json!("1")]
        );
    }

    #[test]
    fn a_long_file_is_cut_at_a_line_and_says_so() {
        let fixture = Fixture::new();
        let lines = 20_000;
        let mut text = String::from("n\n");
        for n in 0..lines {
            text.push_str(&format!("行{n}\n"));
        }
        let data = all(&fixture.file("long.csv", text));
        assert!(data.partial);
        assert!(data.total.unwrap() < lines);
        assert_eq!(data.rows[0], [json!("行0")]);
    }

    #[test]
    fn jsonl_joins_fields_in_file_order_and_counts_bad_lines() {
        let fixture = Fixture::new();
        let data = all(&fixture.file(
            "a.jsonl",
            "{\"z\":1,\"a\":\"x\"}\n\n{broken\n{\"a\":true,\"m\":{\"k\":[1]}}\n7\n",
        ));
        assert_eq!(column_names(&data), ["z", "a", "m", "value"]);
        assert_eq!(data.skipped_lines, 1);
        assert_eq!(
            data.rows,
            [
                [json!(1), json!("x"), Value::Null, Value::Null],
                [
                    Value::Null,
                    json!("true"),
                    json!("{\"k\":[1]}"),
                    Value::Null
                ],
                [Value::Null, Value::Null, Value::Null, json!(7)]
            ]
        );
    }

    #[test]
    fn wide_files_keep_their_first_columns_and_say_so() {
        let fixture = Fixture::new();
        let cells = |count: usize| vec!["1"; count].join(",");
        let csv = all(&fixture.file("wide.csv", format!("{0}\n{0}\n", cells(600))));
        assert_eq!((csv.columns.len(), csv.rows.len()), (MAX_COLUMNS, 2));
        assert!(csv.partial);
        let object: Vec<_> = (0..600).map(|index| format!("\"k{index}\":1")).collect();
        let jsonl = all(&fixture.file("wide.jsonl", format!("{{{}}}\n", object.join(","))));
        assert_eq!((jsonl.columns.len(), jsonl.rows.len()), (MAX_COLUMNS, 1));
        assert!(jsonl.partial);
    }

    #[test]
    fn short_rows_below_a_wide_one_cannot_fill_the_memory() {
        let fixture = Fixture::new();
        let rows = MAX_CELLS / MAX_COLUMNS;
        let short = "1\n".repeat(rows * 2);
        let wide = vec!["1"; MAX_COLUMNS].join(",");
        let csv = all(&fixture.file("tail.csv", format!("{wide}\n{short}")));
        assert_eq!((csv.total, csv.partial), (Some(rows as u64), true));
        let keys: Vec<_> = (0..MAX_COLUMNS).map(|i| format!("\"k{i}\":1")).collect();
        let text = format!(
            "{{{}}}\n{}",
            keys.join(","),
            "{\"k0\":1}\n".repeat(rows * 2)
        );
        let jsonl = all(&fixture.file("tail.jsonl", text));
        assert_eq!((jsonl.total, jsonl.partial), (Some(rows as u64), true));
    }

    #[test]
    fn a_changed_file_is_read_again() {
        let fixture = Fixture::new();
        let path = fixture.file("a.csv", "n\none\n");
        assert_eq!(first_cells(&all(&path)), [json!("one")]);
        fixture.file("a.csv", "n\none\ntwo\n");
        assert_eq!(first_cells(&all(&path)), [json!("one"), json!("two")]);
    }
}
