//! nib-sqlite: safe, read-only SQLite browsing for untrusted files.
//!
//! Pure Rust, synchronous, no UI dependency. Call from a background thread.
//! The database is opened read-only (never created, never written), with
//! `query_only`, `trusted_schema=OFF`, a memory cap, and an authorizer that
//! denies ATTACH/DETACH and PRAGMA writes.

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use std::fmt;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Max characters kept for a text cell.
pub const MAX_CELL_CHARS: usize = 4096;
/// Default maximum number of rows returned by [`Db::query`].
pub const DEFAULT_MAX_ROWS: usize = 5000;
/// Default timeout for internal queries (paging, counting).
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
/// Row counts stop at this cap (shown as "at least").
pub const COUNT_CAP: u64 = 1_000_000;
/// Hard cap on page size.
pub const MAX_PAGE: usize = 10_000;
const BLOB_PREVIEW: usize = 16;

/// A single result cell.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
    /// Text truncated to [`MAX_CELL_CHARS`] characters.
    Text(String),
    Blob { len: usize, preview_hex: String },
}

impl fmt::Display for Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Cell::Null => write!(f, "NULL"),
            Cell::Int(i) => write!(f, "{i}"),
            Cell::Real(r) => write!(f, "{r}"),
            Cell::Text(s) => write!(f, "{s}"),
            Cell::Blob { len, .. } => write!(f, "<blob {len} bytes>"),
        }
    }
}

/// Result set.
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub cols: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
    /// Total row count of the table (capped at [`COUNT_CAP`]); None for ad-hoc queries.
    pub total: Option<u64>,
    /// True if more rows were available than returned.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableKind {
    Table,
    View,
}

#[derive(Debug, Clone)]
pub struct ColInfo {
    pub name: String,
    pub decl_type: String,
    pub pk: bool,
}

#[derive(Debug, Clone)]
pub struct TableInfo {
    pub name: String,
    pub kind: TableKind,
    /// Row count capped at [`COUNT_CAP`]; None for views.
    pub rows: Option<u64>,
    pub columns: Vec<ColInfo>,
}

/// Read-only database handle.
pub struct Db {
    conn: Connection,
}

/// True if the file starts with the 16-byte SQLite header.
pub fn is_sqlite_file(path: &Path) -> bool {
    let mut buf = [0u8; 16];
    match std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut buf)) {
        Ok(()) => &buf == b"SQLite format 3\0",
        Err(_) => false,
    }
}

/// Quote an identifier for SQL (double quotes, embedded quotes doubled).
pub fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn authorizer(ctx: AuthContext<'_>) -> Authorization {
    match ctx.action {
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
        AuthAction::Pragma { pragma_name, pragma_value } => {
            let safe_read = matches!(
                pragma_name.to_ascii_lowercase().as_str(),
                "table_info"
                    | "table_xinfo"
                    | "table_list"
                    | "index_list"
                    | "index_info"
                    | "index_xinfo"
                    | "foreign_key_list"
                    | "database_list"
                    | "collation_list"
                    | "function_list"
                    | "module_list"
                    | "pragma_list"
                    | "compile_options"
            );
            if pragma_value.is_none() || safe_read {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        AuthAction::Insert { .. }
        | AuthAction::Update { .. }
        | AuthAction::Delete { .. }
        | AuthAction::CreateTable { .. }
        | AuthAction::CreateIndex { .. }
        | AuthAction::CreateView { .. }
        | AuthAction::CreateTrigger { .. }
        | AuthAction::CreateTempTable { .. }
        | AuthAction::CreateTempIndex { .. }
        | AuthAction::CreateTempView { .. }
        | AuthAction::CreateTempTrigger { .. }
        | AuthAction::DropTable { .. }
        | AuthAction::DropIndex { .. }
        | AuthAction::DropView { .. }
        | AuthAction::DropTrigger { .. }
        | AuthAction::DropTempTable { .. }
        | AuthAction::DropTempIndex { .. }
        | AuthAction::DropTempView { .. }
        | AuthAction::DropTempTrigger { .. }
        | AuthAction::AlterTable { .. }
        | AuthAction::Reindex { .. }
        | AuthAction::Analyze { .. }
        | AuthAction::CreateVtable { .. }
        | AuthAction::DropVtable { .. } => Authorization::Deny,
        _ => Authorization::Allow,
    }
}

fn pct_encode(path: &str) -> String {
    let mut out = String::new();
    for b in path.replace('\\', "/").bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Process-wide hard heap ceiling (set once): a runaway query errors out instead of exhausting memory.
const HARD_HEAP_LIMIT: i64 = 256 * 1024 * 1024;

fn set_global_limits() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: plain configuration call, valid at any time; only lowers the heap ceiling.
        unsafe {
            rusqlite::ffi::sqlite3_hard_heap_limit64(HARD_HEAP_LIMIT);
        }
    });
}

fn configure(conn: &Connection) -> Result<(), String> {
    use rusqlite::limits::Limit;
    let e = |e: rusqlite::Error| e.to_string();
    set_global_limits();
    // randomblob(999999999), zeroblob, printf('%.*c', 1e9, 'x') ... must fail fast, not allocate GBs.
    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, 16 * 1024 * 1024);
    conn.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, 1024 * 1024);
    conn.set_limit(Limit::SQLITE_LIMIT_EXPR_DEPTH, 200);
    conn.set_limit(Limit::SQLITE_LIMIT_COMPOUND_SELECT, 50);
    conn.set_limit(Limit::SQLITE_LIMIT_LIKE_PATTERN_LENGTH, 4096);
    conn.pragma_update(None, "query_only", true).map_err(e)?;
    conn.pragma_update(None, "trusted_schema", false).map_err(e)?;
    conn.pragma_update(None, "cache_size", -4096).map_err(e)?; // 4 MiB
    conn.pragma_update(None, "mmap_size", 0).map_err(e)?;
    conn.pragma_update(None, "soft_heap_limit", 64 * 1024 * 1024).map_err(e)?;
    conn.pragma_update(None, "temp_store", 0).map_err(e)?;
    conn.busy_timeout(Duration::from_millis(200)).map_err(e)?;
    // Probe: validates the header/schema (fails on corrupt/non-db files).
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))
        .map_err(e)?;
    // Lock down after setup (setup uses pragmas with values).
    conn.authorizer(Some(authorizer));
    Ok(())
}

fn cell_from(v: ValueRef<'_>) -> Cell {
    match v {
        ValueRef::Null => Cell::Null,
        ValueRef::Integer(i) => Cell::Int(i),
        ValueRef::Real(r) => Cell::Real(r),
        ValueRef::Text(t) => {
            let s = String::from_utf8_lossy(t);
            match s.char_indices().nth(MAX_CELL_CHARS) {
                Some((idx, _)) => Cell::Text(s[..idx].to_string()),
                None => Cell::Text(s.into_owned()),
            }
        }
        ValueRef::Blob(b) => {
            let mut hex = String::new();
            for byte in b.iter().take(BLOB_PREVIEW) {
                hex.push_str(&format!("{byte:02x}"));
            }
            Cell::Blob { len: b.len(), preview_hex: hex }
        }
    }
}

impl Db {
    /// Open read-only. Never creates or writes. If the file is locked or WAL
    /// side files cannot be used, falls back to an immutable read.
    pub fn open(path: &Path) -> Result<Db, String> {
        if !path.is_file() {
            return Err(format!("not a file: {}", path.display()));
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let first = Connection::open_with_flags(path, flags)
            .map_err(|e| e.to_string())
            .and_then(|c| configure(&c).map(|_| c));
        match first {
            Ok(conn) => Ok(Db { conn }),
            Err(first_err) => {
                let uri = format!("file:{}?immutable=1", {
                    let p = pct_encode(&path.to_string_lossy());
                    if p.starts_with('/') { p } else { format!("/{p}") }
                });
                let flags = flags | OpenFlags::SQLITE_OPEN_URI;
                Connection::open_with_flags(&uri, flags)
                    .map_err(|e| e.to_string())
                    .and_then(|c| configure(&c).map(|_| c))
                    .map(|conn| Db { conn })
                    .map_err(|_| first_err)
            }
        }
    }

    /// List tables and views. `include_internal` shows `sqlite_*` tables.
    pub fn tables(&self, include_internal: bool) -> Result<Vec<TableInfo>, String> {
        let e = |e: rusqlite::Error| e.to_string();
        let mut stmt = self
            .conn
            .prepare("SELECT name, type FROM sqlite_master WHERE type IN ('table','view') ORDER BY name COLLATE NOCASE")
            .map_err(e)?;
        let list: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(e)?
            .collect::<Result<_, _>>()
            .map_err(e)?;
        let mut out = Vec::new();
        for (name, ty) in list {
            if !include_internal && name.starts_with("sqlite_") {
                continue;
            }
            let kind = if ty == "view" { TableKind::View } else { TableKind::Table };
            let columns = self.columns(&name)?;
            let rows = if kind == TableKind::Table { self.count(&name).ok() } else { None };
            out.push(TableInfo { name, kind, rows, columns });
        }
        Ok(out)
    }

    fn columns(&self, table: &str) -> Result<Vec<ColInfo>, String> {
        let e = |e: rusqlite::Error| e.to_string();
        let mut stmt = self
            .conn
            .prepare("SELECT name, type, pk FROM pragma_table_info(?1)")
            .map_err(e)?;
        let cols = stmt
            .query_map([table], |r| {
                Ok(ColInfo { name: r.get(0)?, decl_type: r.get(1)?, pk: r.get::<_, i64>(2)? > 0 })
            })
            .map_err(e)?
            .collect::<Result<_, _>>()
            .map_err(e)?;
        Ok(cols)
    }

    fn count(&self, table: &str) -> Result<u64, String> {
        let sql = format!(
            "SELECT count(*) FROM (SELECT 1 FROM {} LIMIT {})",
            quote_ident(table),
            COUNT_CAP
        );
        let cancel = AtomicBool::new(false);
        let p = self.run(&sql, usize::MAX, DEFAULT_TIMEOUT_MS, &cancel, false)?;
        match p.rows.first().and_then(|r| r.first()) {
            Some(Cell::Int(n)) => Ok((*n).max(0) as u64),
            _ => Err("count failed".into()),
        }
    }

    /// Fetch one page of a table or view. `order_by` column must exist.
    pub fn page(
        &self,
        table: &str,
        offset: u64,
        limit: usize,
        order_by: Option<(&str, bool)>,
    ) -> Result<Page, String> {
        if table.contains('\0') {
            return Err("invalid table name".into());
        }
        let cols = self.columns(table)?;
        if cols.is_empty() {
            return Err(format!("no such table: {table}"));
        }
        let mut sql = format!("SELECT * FROM {}", quote_ident(table));
        if let Some((col, asc)) = order_by {
            if !cols.iter().any(|c| c.name == col) {
                return Err(format!("no such column: {col}"));
            }
            sql.push_str(&format!(" ORDER BY {} {}", quote_ident(col), if asc { "ASC" } else { "DESC" }));
        }
        let limit = limit.clamp(1, MAX_PAGE);
        sql.push_str(&format!(" LIMIT {limit} OFFSET {}", offset.min(i64::MAX as u64)));
        let cancel = AtomicBool::new(false);
        let mut page = self.run(&sql, limit, DEFAULT_TIMEOUT_MS, &cancel, true)?;
        page.total = self.count(table).ok();
        Ok(page)
    }

    /// Run a single read-only statement. `max_rows` defaults to [`DEFAULT_MAX_ROWS`].
    /// Aborts on `timeout_ms` or when `cancel` becomes true.
    pub fn query(
        &self,
        sql: &str,
        max_rows: Option<usize>,
        timeout_ms: u64,
        cancel: &AtomicBool,
    ) -> Result<Page, String> {
        self.run(sql, max_rows.unwrap_or(DEFAULT_MAX_ROWS), timeout_ms, cancel, true)
    }

    fn run(
        &self,
        sql: &str,
        max_rows: usize,
        timeout_ms: u64,
        cancel: &AtomicBool,
        check_single: bool,
    ) -> Result<Page, String> {
        let e = |e: rusqlite::Error| match e {
            rusqlite::Error::MultipleStatement => "only a single statement is allowed".to_string(),
            other => other.to_string(),
        };
        if check_single {
            let mut batch = rusqlite::Batch::new(&self.conn, sql);
            let first = batch.next().map_err(e)?;
            if first.is_none() {
                return Err("empty statement".into());
            }
            if batch.next().map_err(e)?.is_some() {
                return Err("only a single statement is allowed".into());
            }
        }
        let mut stmt = self.conn.prepare(sql).map_err(e)?;
        if check_single && (stmt.column_count() == 0 || !stmt.readonly()) {
            return Err("only read-only SELECT statements are allowed".into());
        }
        let cols: Vec<String> = stmt.column_names().into_iter().map(String::from).collect();
        let ncols = cols.len();
        let handle = self.conn.get_interrupt_handle();
        let done = AtomicBool::new(false);
        let timed_out = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);

        let result: Result<(Vec<Vec<Cell>>, bool), rusqlite::Error> = std::thread::scope(|s| {
            s.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    if cancel.load(Ordering::Relaxed) {
                        handle.interrupt();
                        return;
                    }
                    if Instant::now() >= deadline {
                        timed_out.store(true, Ordering::Release);
                        handle.interrupt();
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let r = (|| {
                let mut rows_out = Vec::new();
                let mut truncated = false;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    if rows_out.len() >= max_rows {
                        truncated = true;
                        break;
                    }
                    let mut v = Vec::with_capacity(ncols);
                    for i in 0..ncols {
                        v.push(cell_from(row.get_ref(i)?));
                    }
                    rows_out.push(v);
                }
                Ok((rows_out, truncated))
            })();
            done.store(true, Ordering::Release);
            r
        });
        match result {
            Ok((rows, truncated)) => Ok(Page { cols, rows, total: None, truncated }),
            Err(err) => {
                if timed_out.load(Ordering::Acquire) {
                    Err(format!("query timed out after {timeout_ms} ms"))
                } else if cancel.load(Ordering::Relaxed) {
                    Err("query cancelled".into())
                } else {
                    Err(e(err))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Tmp {
            let d = std::env::temp_dir().join(format!("nib_sqlite_t_{}_{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
        fn file(&self, n: &str) -> PathBuf {
            self.0.join(n)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make(tmp: &Tmp) -> PathBuf {
        let p = tmp.file("a.db");
        let c = Connection::open(&p).unwrap();
        c.execute_batch(
            "CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT, score REAL, data BLOB);
             INSERT INTO t VALUES (1,'a',1.5,x'00ff10'),(2,NULL,2.0,NULL),(3,'c',NULL,x'');
             CREATE TABLE \"we\"\"ird; DROP TABLE t;--\"(\"co\"\"l\" INT);
             INSERT INTO \"we\"\"ird; DROP TABLE t;--\" VALUES (7);
             CREATE VIEW v AS SELECT id FROM t;",
        )
        .unwrap();
        p
    }

    fn q(db: &Db, sql: &str) -> Result<Page, String> {
        db.query(sql, None, 5000, &AtomicBool::new(false))
    }

    #[test]
    fn memory_bombs_fail_fast() {
        let tmp = Tmp::new("bomb");
        let p = make(&tmp);
        let db = Db::open(&p).unwrap();
        let t0 = std::time::Instant::now();
        for sql in [
            "SELECT randomblob(999999999)",
            "SELECT zeroblob(999999999)",
            "SELECT hex(zeroblob(100000000))",
            "SELECT replace(printf('%.*c', 10000000, 'x'), 'x', 'yyyyyyyyyyyy')",
        ] {
            assert!(q(&db, sql).is_err(), "{sql}");
        }
        // printf caps the repeat count itself: whatever it returns must be small and instant
        if let Ok(p) = q(&db, "SELECT printf('%.*c', 1000000000, 'x')") {
            let big = p.rows.iter().flatten().any(|c| matches!(c, Cell::Text(t) if t.len() > 1_000_000));
            assert!(!big);
        }
        assert!(t0.elapsed().as_secs() < 10, "must error quickly");
        assert!(q(&db, "SELECT randomblob(1000)").is_ok());
    }

    #[test]
    fn read_only_guarantee() {
        let tmp = Tmp::new("ro");
        let p = make(&tmp);
        let before = std::fs::read(&p).unwrap();
        let db = Db::open(&p).unwrap();
        for sql in [
            "INSERT INTO t(id) VALUES (99)",
            "DROP TABLE t",
            "UPDATE t SET name='x'",
            "CREATE TABLE z(a)",
            "ATTACH DATABASE ':memory:' AS m",
            "PRAGMA query_only=0",
            "PRAGMA writable_schema=1",
            "PRAGMA journal_mode=WAL",
            "VACUUM",
        ] {
            assert!(q(&db, sql).is_err(), "should reject: {sql}");
        }
        assert_eq!(q(&db, "SELECT count(*) FROM t").unwrap().rows[0][0], Cell::Int(3));
        drop(db);
        assert_eq!(before, std::fs::read(&p).unwrap());
        assert!(!tmp.file("a.db-wal").exists() && !tmp.file("a.db-journal").exists());
    }

    #[test]
    fn multi_statement_rejected() {
        let tmp = Tmp::new("multi");
        let db = Db::open(&make(&tmp)).unwrap();
        assert!(q(&db, "SELECT 1; SELECT 2").is_err());
        assert!(q(&db, "SELECT 1; DROP TABLE t").is_err());
        assert!(q(&db, "SELECT 1;").is_ok());
        assert!(q(&db, "").is_err());
    }

    #[test]
    fn timeout_and_cancel() {
        let tmp = Tmp::new("to");
        let db = Db::open(&make(&tmp)).unwrap();
        let sql = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c) SELECT count(*) FROM c";
        let t = Instant::now();
        let err = db.query(sql, None, 200, &AtomicBool::new(false)).unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(t.elapsed() < Duration::from_secs(5));
        let cancel = AtomicBool::new(true);
        let err = db.query(sql, None, 60_000, &cancel).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        // connection still usable
        assert!(q(&db, "SELECT 1").is_ok());
    }

    #[test]
    fn weird_names_and_paging() {
        let tmp = Tmp::new("page");
        let db = Db::open(&make(&tmp)).unwrap();
        let tabs = db.tables(false).unwrap();
        assert_eq!(tabs.len(), 3);
        let w = tabs.iter().find(|t| t.name.starts_with("we")).unwrap();
        assert_eq!(w.columns[0].name, "co\"l");
        let p = db.page(&w.name, 0, 10, Some(("co\"l", false))).unwrap();
        assert_eq!(p.rows, vec![vec![Cell::Int(7)]]);
        assert!(db.page("t; DROP TABLE t", 0, 10, None).is_err());
        assert!(db.page("t", 0, 10, Some(("id\"; --", true))).is_err());
        let t = tabs.iter().find(|t| t.name == "t").unwrap();
        assert_eq!(t.rows, Some(3));
        assert!(t.columns[0].pk && !t.columns[1].pk);
        assert_eq!(tabs.iter().find(|t| t.name == "v").unwrap().kind, TableKind::View);
        let p = db.page("t", 1, 1, Some(("id", false))).unwrap();
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[0][0], Cell::Int(2));
        assert_eq!(p.total, Some(3));
        assert_eq!(db.page("t", 5, 10, None).unwrap().rows.len(), 0);
    }

    #[test]
    fn cells() {
        let tmp = Tmp::new("cells");
        let db = Db::open(&make(&tmp)).unwrap();
        let p = db.page("t", 0, 10, Some(("id", true))).unwrap();
        assert_eq!(p.rows[0][2], Cell::Real(1.5));
        assert_eq!(p.rows[1][1], Cell::Null);
        match &p.rows[0][3] {
            Cell::Blob { len, preview_hex } => {
                assert_eq!(*len, 3);
                assert_eq!(preview_hex, "00ff10");
            }
            c => panic!("{c:?}"),
        }
        assert_eq!(p.rows[0][3].to_string(), "<blob 3 bytes>");
        assert_eq!(p.rows[1][1].to_string(), "NULL");
        let big = q(&db, "SELECT replace(hex(zeroblob(5000)),'0','é')").unwrap();
        match &big.rows[0][0] {
            Cell::Text(s) => assert_eq!(s.chars().count(), MAX_CELL_CHARS),
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn max_rows_truncation() {
        let tmp = Tmp::new("trunc");
        let db = Db::open(&make(&tmp)).unwrap();
        let p = db
            .query("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<100) SELECT x FROM c", Some(10), 5000, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(p.rows.len(), 10);
        assert!(p.truncated);
        assert!(!q(&db, "SELECT * FROM t").unwrap().truncated);
    }

    #[test]
    fn header_detection_and_corrupt() {
        let tmp = Tmp::new("hdr");
        let p = make(&tmp);
        assert!(is_sqlite_file(&p));
        let txt = tmp.file("x.txt");
        std::fs::write(&txt, "hello world, not a db at all.").unwrap();
        assert!(!is_sqlite_file(&txt));
        assert!(!is_sqlite_file(&tmp.file("missing")));
        assert!(Db::open(&txt).is_err());
        let mut bytes = std::fs::read(&p).unwrap();
        for b in bytes.iter_mut().skip(100).take(2000) {
            *b = 0xAB;
        }
        let bad = tmp.file("bad.db");
        std::fs::write(&bad, &bytes).unwrap();
        // header is valid, content corrupt: must not panic
        if let Ok(db) = Db::open(&bad) {
            let _ = db.tables(true);
        }
        assert!(Db::open(&tmp.file("nope.db")).is_err());
        assert!(!tmp.file("nope.db").exists());
    }

    #[test]
    fn internal_tables_flag() {
        let tmp = Tmp::new("int");
        let p = tmp.file("s.db");
        Connection::open(&p)
            .unwrap()
            .execute_batch("CREATE TABLE a(id INTEGER PRIMARY KEY AUTOINCREMENT); INSERT INTO a DEFAULT VALUES;")
            .unwrap();
        let db = Db::open(&p).unwrap();
        assert_eq!(db.tables(false).unwrap().len(), 1);
        assert_eq!(db.tables(true).unwrap().len(), 2);
    }
}
