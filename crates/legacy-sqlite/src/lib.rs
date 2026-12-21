//! A minimal, read-only, pure-Rust reader for SQLite 3 database files.
//!
//! This exists for one purpose: migrating data out of the Room (SQLite) databases written by the
//! Kotlin app that Coverture 2.0 replaces, without linking the SQLite C library. It supports exactly
//! what that needs and nothing more:
//!
//! - the database header (page size, reserved bytes, text encoding),
//! - the `sqlite_schema` (`sqlite_master`) table, to find tables by name and their `CREATE TABLE`
//!   statement (from which column names and the `INTEGER PRIMARY KEY` rowid alias are derived),
//! - full scans of rowid **table** b-trees (interior + leaf pages, overflow pages),
//! - record decoding of every serial type (NULL, integers, REAL, TEXT in UTF-8/UTF-16LE/BE, BLOB),
//! - the **write-ahead log** (`<db>-wal`): committed frames whose salts and cumulative checksums
//!   are valid are overlaid on the main file, exactly like SQLite does when opening a database
//!   whose WAL was not checkpointed (Room uses WAL mode, so recent writes are usually only there).
//!
//! Not supported (returns [`Error::Unsupported`] or is ignored): `WITHOUT ROWID` tables, index
//! b-trees (not needed for scanning), writing, rollback journals (a hot `-journal` is ignored, which
//! can only lose an *uncommitted* transaction), and the legacy "pointer map" of auto-vacuum
//! databases (harmless for reads).
//!
//! ```no_run
//! let db = legacy_sqlite::Database::open("user_music.db")?;
//! for row in db.table_rows("PlaylistInfo")? {
//!     println!("{} {:?}", row.rowid, row.get(&db.table_columns("PlaylistInfo")?, "name"));
//! }
//! # Ok::<(), legacy_sqlite::Error>(())
//! ```

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// Errors produced by this crate.
#[derive(Debug)]
pub enum Error {
    /// The underlying file could not be read.
    Io(std::io::Error),
    /// The file is not a (valid) SQLite 3 database.
    Corrupt(String),
    /// The database uses a feature this reader does not implement.
    Unsupported(String),
    /// The requested table does not exist.
    NoSuchTable(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Corrupt(m) => write!(f, "corrupt database: {m}"),
            Error::Unsupported(m) => write!(f, "unsupported database feature: {m}"),
            Error::NoSuchTable(t) => write!(f, "no such table: {t}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, Error>;

fn corrupt<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Corrupt(msg.into()))
}

/// A decoded SQLite value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// SQL NULL.
    Null,
    /// A 64-bit signed integer.
    Integer(i64),
    /// An IEEE-754 double.
    Real(f64),
    /// Text, decoded according to the database text encoding.
    Text(String),
    /// A blob.
    Blob(Vec<u8>),
}

impl Value {
    /// The text content, if this is a TEXT value.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    /// The integer content, if this is an INTEGER value.
    pub fn as_integer(&self) -> Option<i64> {
        match self {
            Value::Integer(i) => Some(*i),
            _ => None,
        }
    }
}

/// One row of a table.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// The row's rowid (b-tree key).
    pub rowid: i64,
    /// The column values in declaration order. A column that is an alias of the rowid
    /// (`INTEGER PRIMARY KEY`) holds the rowid here, as SQLite would return it. Rows written
    /// before an `ALTER TABLE ADD COLUMN` may be shorter than the column list; missing trailing
    /// values read as [`Value::Null`] through [`Row::get`].
    pub values: Vec<Value>,
}

impl Row {
    /// Get a column value by name (case-insensitive, as in SQL).
    pub fn get(&self, columns: &[Column], name: &str) -> Option<&Value> {
        const NULL: Value = Value::Null;
        let idx = columns.iter().position(|c| c.name.eq_ignore_ascii_case(name))?;
        Some(self.values.get(idx).unwrap_or(&NULL))
    }
}

/// A column of a table, as declared in its `CREATE TABLE` statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// Column name, with quoting removed.
    pub name: String,
    /// Declared type (may be empty).
    pub declared_type: String,
    /// Whether this column is an alias for the rowid (`INTEGER PRIMARY KEY`).
    pub is_rowid_alias: bool,
}

/// An entry of the schema table.
#[derive(Debug, Clone)]
pub struct SchemaEntry {
    /// `table`, `index`, `view` or `trigger`.
    pub kind: String,
    /// Object name.
    pub name: String,
    /// Name of the table the object belongs to.
    pub table_name: String,
    /// Root page number (0 for views/triggers).
    pub root_page: u32,
    /// The SQL text, if any.
    pub sql: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// An opened (fully in-memory, read-only) SQLite database.
pub struct Database {
    main: Vec<u8>,
    page_size: usize,
    usable_size: usize,
    encoding: TextEncoding,
    /// Page number -> page image from the WAL (latest committed frame).
    wal_pages: HashMap<u32, Vec<u8>>,
    page_count: u32,
    schema: Vec<SchemaEntry>,
}

impl fmt::Debug for Database {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Database")
            .field("page_size", &self.page_size)
            .field("page_count", &self.page_count)
            .field("wal_pages", &self.wal_pages.len())
            .finish()
    }
}

fn wal_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push("-wal");
    PathBuf::from(s)
}

impl Database {
    /// Open the database at `path`, overlaying `<path>-wal` if it exists and is valid.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let main = std::fs::read(path)?;
        let wal = match std::fs::read(wal_path(path)) {
            Ok(w) => Some(w),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Self::from_bytes(main, wal)
    }

    /// Open a database from in-memory images of the main file and (optionally) its WAL.
    pub fn from_bytes(main: Vec<u8>, wal: Option<Vec<u8>>) -> Result<Self> {
        if main.len() < 100 || &main[..16] != b"SQLite format 3\0" {
            return corrupt("bad header magic");
        }
        let raw_page_size = u16::from_be_bytes([main[16], main[17]]) as usize;
        let page_size = if raw_page_size == 1 { 65536 } else { raw_page_size };
        if !(512..=65536).contains(&page_size) || !page_size.is_power_of_two() {
            return corrupt(format!("bad page size {page_size}"));
        }
        let reserved = main[20] as usize;
        let usable_size = page_size - reserved;
        if usable_size < 480 {
            return corrupt("usable page size too small");
        }
        let encoding = match u32::from_be_bytes([main[56], main[57], main[58], main[59]]) {
            0 | 1 => TextEncoding::Utf8,
            2 => TextEncoding::Utf16Le,
            3 => TextEncoding::Utf16Be,
            e => return corrupt(format!("bad text encoding {e}")),
        };
        let mut page_count = (main.len() / page_size) as u32;
        let mut wal_pages = HashMap::new();
        if let Some(wal) = wal
            && let Some((pages, db_size)) = read_wal(&wal, page_size)? {
                wal_pages = pages;
                page_count = db_size;
            }
        let mut db = Database {
            main,
            page_size,
            usable_size,
            encoding,
            wal_pages,
            page_count,
            schema: Vec::new(),
        };
        db.schema = db.read_schema()?;
        Ok(db)
    }

    /// Whether any pages were taken from the write-ahead log.
    pub fn used_wal(&self) -> bool {
        !self.wal_pages.is_empty()
    }

    /// All schema entries.
    pub fn schema(&self) -> &[SchemaEntry] {
        &self.schema
    }

    /// Whether a table with this name exists (case-insensitive).
    pub fn has_table(&self, name: &str) -> bool {
        self.find_table(name).is_some()
    }

    fn find_table(&self, name: &str) -> Option<&SchemaEntry> {
        self.schema.iter().find(|e| e.kind == "table" && e.name.eq_ignore_ascii_case(name))
    }

    /// The declared columns of a table.
    pub fn table_columns(&self, name: &str) -> Result<Vec<Column>> {
        let entry = self.find_table(name).ok_or_else(|| Error::NoSuchTable(name.to_owned()))?;
        let sql = entry
            .sql
            .as_deref()
            .ok_or_else(|| Error::Corrupt(format!("table {name} has no SQL")))?;
        parse_create_table(sql)
    }

    /// Scan every row of a table, in rowid order.
    pub fn table_rows(&self, name: &str) -> Result<Vec<Row>> {
        let entry = self.find_table(name).ok_or_else(|| Error::NoSuchTable(name.to_owned()))?;
        let columns = self.table_columns(name)?;
        if let Some(sql) = &entry.sql
            && sql.to_ascii_uppercase().contains("WITHOUT ROWID") {
                return Err(Error::Unsupported("WITHOUT ROWID tables".into()));
            }
        let alias = columns.iter().position(|c| c.is_rowid_alias);
        let mut rows = Vec::new();
        self.scan_table(entry.root_page, &mut |rowid, payload| {
            let mut values = self.decode_record(&payload)?;
            if let Some(i) = alias {
                if i < values.len() && values[i] == Value::Null {
                    values[i] = Value::Integer(rowid);
                } else if i >= values.len() {
                    values.resize(i, Value::Null);
                    values.push(Value::Integer(rowid));
                }
            }
            rows.push(Row { rowid, values });
            Ok(())
        })?;
        Ok(rows)
    }

    fn read_schema(&self) -> Result<Vec<SchemaEntry>> {
        let mut out = Vec::new();
        self.scan_table(1, &mut |_, payload| {
            let v = self.decode_record(&payload)?;
            let text = |i: usize| v.get(i).and_then(|v| v.as_text()).map(str::to_owned);
            out.push(SchemaEntry {
                kind: text(0).unwrap_or_default(),
                name: text(1).unwrap_or_default(),
                table_name: text(2).unwrap_or_default(),
                root_page: v.get(3).and_then(Value::as_integer).unwrap_or(0) as u32,
                sql: text(4),
            });
            Ok(())
        })?;
        Ok(out)
    }

    fn page(&self, no: u32) -> Result<&[u8]> {
        if no == 0 || no > self.page_count.max(1) && !self.wal_pages.contains_key(&no) {
            return corrupt(format!("page {no} out of range"));
        }
        if let Some(p) = self.wal_pages.get(&no) {
            return Ok(p);
        }
        let start = (no as usize - 1) * self.page_size;
        let end = start + self.page_size;
        if end > self.main.len() {
            return corrupt(format!("page {no} beyond end of file"));
        }
        Ok(&self.main[start..end])
    }

    /// The number of distinct pages that can be read (main file pages plus WAL-only pages).
    fn readable_pages(&self) -> usize {
        let main_pages = self.main.len() / self.page_size;
        main_pages + self.wal_pages.keys().filter(|&&p| p as usize > main_pages).count()
    }

    fn scan_table(
        &self,
        root: u32,
        visit: &mut dyn FnMut(i64, Vec<u8>) -> Result<()>,
    ) -> Result<()> {
        // Iterative DFS. In a well-formed b-tree every page is reached exactly once, so a page
        // seen twice means the (corrupt) tree has a cycle or shared subtree: without this check a
        // cycle through an interior page with several children would be traversed
        // exponentially often. The depth guard additionally bounds the stack.
        let mut visited = std::collections::HashSet::new();
        let mut stack = vec![(root, 0usize)];
        while let Some((page_no, depth)) = stack.pop() {
            if depth > 64 {
                return corrupt("b-tree too deep");
            }
            if !visited.insert(page_no) {
                return corrupt(format!("b-tree page {page_no} reached twice (cycle)"));
            }
            let page = self.page(page_no)?;
            let hdr = if page_no == 1 { 100 } else { 0 };
            let kind = *page.get(hdr).ok_or_else(|| Error::Corrupt("short page".into()))?;
            let ncells = be16(page, hdr + 3)? as usize;
            match kind {
                0x0D => {
                    for i in 0..ncells {
                        let ptr = be16(page, hdr + 8 + 2 * i)? as usize;
                        let (rowid, payload) = self.read_leaf_cell(page, ptr)?;
                        visit(rowid, payload)?;
                    }
                }
                0x05 => {
                    let right = be32(page, hdr + 8)?;
                    // Push in reverse so children are visited left-to-right.
                    stack.push((right, depth + 1));
                    for i in (0..ncells).rev() {
                        let ptr = be16(page, hdr + 12 + 2 * i)? as usize;
                        let child = be32(page, ptr)?;
                        stack.push((child, depth + 1));
                    }
                }
                0x02 | 0x0A => return Err(Error::Unsupported("index b-tree as table".into())),
                k => return corrupt(format!("bad b-tree page type {k:#x} on page {page_no}")),
            }
        }
        Ok(())
    }

    fn read_leaf_cell(&self, page: &[u8], ptr: usize) -> Result<(i64, Vec<u8>)> {
        let (payload_len, n1) = varint(page, ptr)?;
        let (rowid, n2) = varint(page, ptr + n1)?;
        let start = ptr + n1 + n2;
        let u = self.usable_size;
        // The payload varint is untrusted: a payload can be at most what fits locally plus one
        // full overflow page per readable page. Rejecting larger values keeps a corrupt length
        // from turning into a huge allocation below (or a truncation on 32-bit targets).
        let max_payload = self.readable_pages().saturating_mul(u);
        let p = match usize::try_from(payload_len) {
            Ok(p) if p <= max_payload => p,
            _ => return corrupt(format!("cell payload length {payload_len} exceeds the database size")),
        };
        let x = u - 35;
        if p <= x {
            let end = start + p;
            if end > page.len() {
                return corrupt("cell overflows page");
            }
            return Ok((rowid as i64, page[start..end].to_vec()));
        }
        let m = ((u - 12) * 32 / 255) - 23;
        let k = m + ((p - m) % (u - 4));
        let local = if k <= x { k } else { m };
        if start + local + 4 > page.len() {
            return corrupt("cell overflows page");
        }
        let mut payload = Vec::with_capacity(p);
        payload.extend_from_slice(&page[start..start + local]);
        let mut next = be32(page, start + local)?;
        let mut guard = 0usize;
        while payload.len() < p {
            if next == 0 {
                return corrupt("overflow chain ends early");
            }
            guard += 1;
            if guard > 1 << 20 {
                return corrupt("overflow chain loop");
            }
            let ov = self.page(next)?;
            next = be32(ov, 0)?;
            let take = (p - payload.len()).min(u - 4);
            payload.extend_from_slice(&ov[4..4 + take]);
        }
        Ok((rowid as i64, payload))
    }

    fn decode_record(&self, rec: &[u8]) -> Result<Vec<Value>> {
        /// `body + len`, failing (instead of overflowing) on corrupt lengths.
        fn end(body: usize, len: usize) -> Result<usize> {
            body.checked_add(len).ok_or_else(|| Error::Corrupt("record body offset overflow".into()))
        }
        let (hdr_len, n) = varint(rec, 0)?;
        let hdr_len = match usize::try_from(hdr_len) {
            Ok(h) if h <= rec.len() => h,
            _ => return corrupt("record header too long"),
        };
        let mut types = Vec::new();
        let mut off = n;
        while off < hdr_len {
            let (t, n) = varint(rec, off)?;
            types.push(t);
            off += n;
        }
        let mut body = hdr_len;
        let mut values = Vec::with_capacity(types.len());
        for t in types {
            let (value, len) = match t {
                0 => (Value::Null, 0),
                1..=6 => {
                    let len = [0, 1, 2, 3, 4, 6, 8][t as usize];
                    let bytes = rec
                        .get(body..end(body, len)?)
                        .ok_or_else(|| Error::Corrupt("record body short".into()))?;
                    let mut v: i64 = if bytes[0] & 0x80 != 0 { -1 } else { 0 };
                    for &b in bytes {
                        v = (v << 8) | b as i64;
                    }
                    (Value::Integer(v), len)
                }
                7 => {
                    let bytes = rec
                        .get(body..end(body, 8)?)
                        .ok_or_else(|| Error::Corrupt("record body short".into()))?;
                    (Value::Real(f64::from_be_bytes(bytes.try_into().unwrap())), 8)
                }
                8 => (Value::Integer(0), 0),
                9 => (Value::Integer(1), 0),
                10 | 11 => return corrupt("reserved serial type"),
                t => {
                    // Untrusted: may exceed `usize` on 32-bit targets.
                    let len = usize::try_from((t - 12) / 2)
                        .map_err(|_| Error::Corrupt("record value too long".into()))?;
                    let bytes = rec
                        .get(body..end(body, len)?)
                        .ok_or_else(|| Error::Corrupt("record body short".into()))?;
                    if t % 2 == 0 {
                        (Value::Blob(bytes.to_vec()), len)
                    } else {
                        (Value::Text(self.decode_text(bytes)), len)
                    }
                }
            };
            values.push(value);
            body = end(body, len)?;
        }
        Ok(values)
    }

    fn decode_text(&self, bytes: &[u8]) -> String {
        match self.encoding {
            TextEncoding::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
                let units: Vec<u16> = bytes
                    .as_chunks::<2>().0.iter()
                    .map(|c| {
                        if self.encoding == TextEncoding::Utf16Le {
                            u16::from_le_bytes([c[0], c[1]])
                        } else {
                            u16::from_be_bytes([c[0], c[1]])
                        }
                    })
                    .collect();
                String::from_utf16_lossy(&units)
            }
        }
    }
}

fn be16(b: &[u8], off: usize) -> Result<u16> {
    b.get(off..off + 2)
        .map(|s| u16::from_be_bytes([s[0], s[1]]))
        .ok_or_else(|| Error::Corrupt("short read".into()))
}

fn be32(b: &[u8], off: usize) -> Result<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| Error::Corrupt("short read".into()))
}

/// Decode an SQLite varint at `off`. Returns (value, bytes consumed).
fn varint(b: &[u8], off: usize) -> Result<(u64, usize)> {
    let mut v: u64 = 0;
    for i in 0..9 {
        let byte = *b.get(off + i).ok_or_else(|| Error::Corrupt("truncated varint".into()))?;
        if i == 8 {
            v = (v << 8) | byte as u64;
            return Ok((v, 9));
        }
        v = (v << 7) | (byte & 0x7F) as u64;
        if byte & 0x80 == 0 {
            return Ok((v, i + 1));
        }
    }
    unreachable!()
}

/// Committed WAL content: the newest copy of each page by page number, and the database size in
/// pages recorded by the last commit.
type WalPages = (HashMap<u32, Vec<u8>>, u32);

/// Read the committed content of a WAL file. Returns `None` if the WAL is empty/invalid or does
/// not match the page size (in which case SQLite would ignore it too).
fn read_wal(wal: &[u8], page_size: usize) -> Result<Option<WalPages>> {
    if wal.len() < 32 {
        return Ok(None);
    }
    let magic = u32::from_be_bytes(wal[0..4].try_into().unwrap());
    let big_endian = match magic {
        0x377f0682 => false,
        0x377f0683 => true,
        _ => return Ok(None),
    };
    let wal_page_size = u32::from_be_bytes(wal[8..12].try_into().unwrap()) as usize;
    let wal_page_size = if wal_page_size == 1 { 65536 } else { wal_page_size };
    if wal_page_size != page_size {
        return Ok(None);
    }
    let salt1 = &wal[16..20];
    let salt2 = &wal[20..24];
    let (mut s0, mut s1) = wal_checksum(&wal[0..24], 0, 0, big_endian);
    if s0 != u32::from_be_bytes(wal[24..28].try_into().unwrap())
        || s1 != u32::from_be_bytes(wal[28..32].try_into().unwrap())
    {
        return Ok(None);
    }
    let frame_size = 24 + page_size;
    let mut pending: Vec<(u32, usize)> = Vec::new();
    let mut committed: HashMap<u32, usize> = HashMap::new();
    let mut db_size = 0u32;
    let mut off = 32;
    while off + frame_size <= wal.len() {
        let fh = &wal[off..off + 24];
        if &fh[8..12] != salt1 || &fh[12..16] != salt2 {
            break;
        }
        let (c0, c1) = wal_checksum(&fh[0..8], s0, s1, big_endian);
        let (c0, c1) = wal_checksum(&wal[off + 24..off + frame_size], c0, c1, big_endian);
        if c0 != u32::from_be_bytes(fh[16..20].try_into().unwrap())
            || c1 != u32::from_be_bytes(fh[20..24].try_into().unwrap())
        {
            break;
        }
        s0 = c0;
        s1 = c1;
        let page_no = u32::from_be_bytes(fh[0..4].try_into().unwrap());
        let commit = u32::from_be_bytes(fh[4..8].try_into().unwrap());
        pending.push((page_no, off + 24));
        if commit != 0 {
            for (p, o) in pending.drain(..) {
                committed.insert(p, o);
            }
            db_size = commit;
        }
        off += frame_size;
    }
    if committed.is_empty() {
        return Ok(None);
    }
    let pages = committed
        .into_iter()
        .map(|(p, o)| (p, wal[o..o + page_size].to_vec()))
        .collect();
    Ok(Some((pages, db_size)))
}

fn wal_checksum(data: &[u8], mut s0: u32, mut s1: u32, big_endian: bool) -> (u32, u32) {
    for chunk in data.as_chunks::<8>().0 {
        let (x0, x1) = if big_endian {
            (
                u32::from_be_bytes(chunk[0..4].try_into().unwrap()),
                u32::from_be_bytes(chunk[4..8].try_into().unwrap()),
            )
        } else {
            (
                u32::from_le_bytes(chunk[0..4].try_into().unwrap()),
                u32::from_le_bytes(chunk[4..8].try_into().unwrap()),
            )
        };
        s0 = s0.wrapping_add(x0).wrapping_add(s1);
        s1 = s1.wrapping_add(x1).wrapping_add(s0);
    }
    (s0, s1)
}

/// Parse the column list of a `CREATE TABLE` statement.
fn parse_create_table(sql: &str) -> Result<Vec<Column>> {
    let open = sql.find('(').ok_or_else(|| Error::Corrupt("CREATE TABLE without '('".into()))?;
    let close = sql.rfind(')').ok_or_else(|| Error::Corrupt("CREATE TABLE without ')'".into()))?;
    let body = &sql[open + 1..close];
    // Split on top-level commas, honouring quotes and nested parentheses.
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut cur = String::new();
    for c in body.chars() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q || (q == '[' && c == ']') {
                    quote = None;
                }
            }
            None => match c {
                '"' | '`' | '\'' | '[' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '(' => {
                    depth += 1;
                    cur.push(c);
                }
                ')' => {
                    depth -= 1;
                    cur.push(c);
                }
                ',' if depth == 0 => parts.push(std::mem::take(&mut cur)),
                _ => cur.push(c),
            },
        }
    }
    parts.push(cur);

    let mut columns = Vec::new();
    let mut table_pk: Option<Vec<String>> = None;
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (first, rest) = take_identifier(part);
        let upper_first = first.to_ascii_uppercase();
        if ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"].contains(&upper_first.as_str())
            && !part.starts_with(['"', '`', '['])
        {
            let upper = part.to_ascii_uppercase();
            if upper.contains("PRIMARY KEY")
                && let (Some(a), Some(b)) = (part.find('('), part.rfind(')')) {
                    table_pk = Some(
                        part[a + 1..b].split(',').map(|s| unquote(s.trim()).to_owned()).collect(),
                    );
                }
            continue;
        }
        let rest_upper = rest.to_ascii_uppercase();
        let declared_type: String = rest
            .split_whitespace()
            .take_while(|w| {
                !matches!(
                    w.to_ascii_uppercase().as_str(),
                    "PRIMARY" | "NOT" | "NULL" | "UNIQUE" | "DEFAULT" | "CHECK" | "REFERENCES"
                        | "COLLATE" | "CONSTRAINT" | "GENERATED" | "AS"
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let is_pk = rest_upper.contains("PRIMARY KEY") && !rest_upper.contains("PRIMARY KEY DESC");
        let is_alias = is_pk && declared_type.eq_ignore_ascii_case("INTEGER");
        columns.push(Column { name: first.to_owned(), declared_type, is_rowid_alias: is_alias });
    }
    if let Some(pk) = table_pk
        && pk.len() == 1 {
            for c in &mut columns {
                if c.name.eq_ignore_ascii_case(&pk[0]) && c.declared_type.eq_ignore_ascii_case("INTEGER")
                {
                    c.is_rowid_alias = true;
                }
            }
        }
    Ok(columns)
}

fn unquote(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 2
        && ((b[0] == b'"' && b[b.len() - 1] == b'"')
            || (b[0] == b'`' && b[b.len() - 1] == b'`')
            || (b[0] == b'\'' && b[b.len() - 1] == b'\'')
            || (b[0] == b'[' && b[b.len() - 1] == b']'))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// Split a leading (possibly quoted) identifier off `s`.
fn take_identifier(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    let first = s.chars().next().unwrap_or(' ');
    let close = match first {
        '"' => Some('"'),
        '`' => Some('`'),
        '[' => Some(']'),
        '\'' => Some('\''),
        _ => None,
    };
    if let Some(close) = close
        && let Some(end) = s[1..].find(close) {
            return (&s[1..1 + end], &s[end + 2..]);
        }
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    (&s[..end], &s[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints() {
        assert_eq!(varint(&[0x05], 0).unwrap(), (5, 1));
        assert_eq!(varint(&[0x81, 0x00], 0).unwrap(), (128, 2));
        assert_eq!(varint(&[0xFF; 9], 0).unwrap(), (u64::MAX, 9));
    }

    /// A one-page (512-byte) database whose page 1 holds a b-tree page of `kind` with the given
    /// header extra bytes (the right pointer of interior pages) and cells. Cells are placed from
    /// offset 256 on.
    fn one_page_db(kind: u8, right: Option<u32>, cells: &[&[u8]]) -> Vec<u8> {
        let mut page = vec![0u8; 512];
        page[..16].copy_from_slice(b"SQLite format 3\0");
        page[16..18].copy_from_slice(&512u16.to_be_bytes());
        page[56..60].copy_from_slice(&1u32.to_be_bytes()); // UTF-8
        page[100] = kind;
        page[103..105].copy_from_slice(&(cells.len() as u16).to_be_bytes());
        let mut ptr_off = 108;
        if let Some(r) = right {
            page[108..112].copy_from_slice(&r.to_be_bytes());
            ptr_off = 112;
        }
        let mut at = 256;
        for (i, c) in cells.iter().enumerate() {
            page[ptr_off + 2 * i..ptr_off + 2 * i + 2].copy_from_slice(&(at as u16).to_be_bytes());
            page[at..at + c.len()].copy_from_slice(c);
            at += c.len();
        }
        page
    }

    fn assert_corrupt(r: Result<Database>) {
        match r {
            Err(Error::Corrupt(_)) => {}
            other => panic!("expected a corrupt-database error, got {other:?}"),
        }
    }

    #[test]
    fn empty_schema_opens() {
        let db = Database::from_bytes(one_page_db(0x0D, None, &[]), None).unwrap();
        assert!(db.schema().is_empty());
    }

    #[test]
    fn cyclic_interior_pages_are_corrupt_not_endless() {
        // Page 1 is an interior page whose two children and right pointer are all page 1:
        // a depth-only guard would visit 3^64 pages.
        let child: &[u8] = &[0, 0, 0, 1, 0x01];
        let bytes = one_page_db(0x05, Some(1), &[child, child]);
        assert_corrupt(Database::from_bytes(bytes, None));
    }

    #[test]
    fn huge_payload_length_is_corrupt_not_an_allocation() {
        // Payload length varint = u64::MAX, rowid 1.
        let mut cell = vec![0xFF; 9];
        cell.push(0x01);
        assert_corrupt(Database::from_bytes(one_page_db(0x0D, None, &[&cell]), None));
    }

    #[test]
    fn huge_record_value_length_is_corrupt() {
        // A 10-byte record: header length 10, then one serial type of u64::MAX (a TEXT value
        // of ~2^63 bytes) and no body.
        let mut record = vec![10u8];
        record.extend_from_slice(&[0xFF; 9]);
        let mut cell = vec![record.len() as u8, 0x01];
        cell.extend_from_slice(&record);
        assert_corrupt(Database::from_bytes(one_page_db(0x0D, None, &[&cell]), None));
    }

    #[test]
    fn create_table_parsing() {
        let cols = parse_create_table(
            "CREATE TABLE IF NOT EXISTS `PlaylistSongCrossRef` (`id` INTEGER PRIMARY KEY \
             AUTOINCREMENT NOT NULL, `playlistUid` TEXT NOT NULL, `songUid` TEXT NOT NULL)",
        )
        .unwrap();
        assert_eq!(cols.len(), 3);
        assert_eq!(cols[0].name, "id");
        assert!(cols[0].is_rowid_alias);
        assert_eq!(cols[1].name, "playlistUid");
        assert!(!cols[1].is_rowid_alias);
        let cols = parse_create_table(
            "CREATE TABLE `PlaylistInfo` (`playlistUid` TEXT NOT NULL, `name` TEXT NOT NULL, \
             PRIMARY KEY(`playlistUid`))",
        )
        .unwrap();
        assert_eq!(cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["playlistUid", "name"]);
        assert!(cols.iter().all(|c| !c.is_rowid_alias));
    }
}
