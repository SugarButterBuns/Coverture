//! A SharedPreferences-like key/value store persisted to a plain text file.
//!
//! Semantics follow Android's `SharedPreferences`: typed values under string keys, reads with
//! defaults (a value of the wrong type reads as the default instead of throwing), batched edits
//! committed atomically, and change listeners notified once per key whose value actually changed.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// A stored value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// `putBoolean`.
    Bool(bool),
    /// `putInt`.
    Int(i32),
    /// `putLong`.
    Long(i64),
    /// `putFloat`.
    Float(f32),
    /// `putString`.
    Str(String),
    /// `putStringSet` (kept in insertion order).
    StrSet(Vec<String>),
}

type Listener = Arc<dyn Fn(&str) + Send + Sync>;

/// The store.
pub struct Preferences {
    path: Option<PathBuf>,
    map: RwLock<BTreeMap<String, Value>>,
    listeners: Mutex<Vec<(u64, Listener)>>,
    next_listener: AtomicU64,
    write_lock: Mutex<()>,
}

/// Identifies a registered listener.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ListenerId(u64);

const HEADER: &str = "coverture-settings 1";

/// The settings file name inside the files directory.
pub const SETTINGS_FILE_NAME: &str = "settings.v1";

impl std::fmt::Debug for Preferences {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Preferences").field("path", &self.path).field("map", &*self.map.read().unwrap()).finish()
    }
}

impl Preferences {
    /// An in-memory store (tests).
    pub fn in_memory() -> Self {
        Self::with(None, BTreeMap::new())
    }

    fn with(path: Option<PathBuf>, map: BTreeMap<String, Value>) -> Self {
        Preferences {
            path,
            map: RwLock::new(map),
            listeners: Mutex::new(Vec::new()),
            next_listener: AtomicU64::new(1),
            write_lock: Mutex::new(()),
        }
    }

    /// Open (or create on first write) the store at `path`.
    ///
    /// A file that exists but is not in this format (an unknown header, e.g. written by a newer
    /// version, or not UTF-8) loads as empty, but is first copied to `<path>.unrecognized` so
    /// the next write cannot destroy it. If even that copy fails, the store is opened without a
    /// backing file (changes are kept in memory only) rather than risk overwriting it.
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::with(Some(path), BTreeMap::new())),
            Err(e) => return Err(e),
        };
        if let Some(map) = std::str::from_utf8(&bytes).ok().and_then(parse_file) {
            return Ok(Self::with(Some(path), map));
        }
        let backup = backup_path(&path);
        log::warn!("unrecognized settings file {}, ignoring it (backed up to {})", path.display(), backup.display());
        match fs::write(&backup, &bytes) {
            Ok(()) => Ok(Self::with(Some(path), BTreeMap::new())),
            Err(e) => {
                log::error!("unable to back up unrecognized settings file, not persisting settings: {e}");
                Ok(Self::with(None, BTreeMap::new()))
            }
        }
    }

    /// Write the current contents to the backing file (atomically), even if nothing changed.
    pub(crate) fn persist(&self) -> io::Result<()> {
        let _guard = self.write_lock.lock().unwrap();
        match &self.path {
            Some(path) => write_file(path, &self.all()),
            None => Ok(()),
        }
    }

    /// Whether the backing file exists.
    pub fn file_exists(path: &Path) -> bool {
        path.exists()
    }

    /// The backing file.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Raw value.
    pub fn get(&self, key: &str) -> Option<Value> {
        self.map.read().unwrap().get(key).cloned()
    }

    /// All entries.
    pub fn all(&self) -> BTreeMap<String, Value> {
        self.map.read().unwrap().clone()
    }

    /// `contains`.
    pub fn contains(&self, key: &str) -> bool {
        self.map.read().unwrap().contains_key(key)
    }

    /// `getBoolean`.
    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        match self.get(key) {
            Some(Value::Bool(b)) => b,
            _ => default,
        }
    }

    /// `getInt`.
    pub fn get_int(&self, key: &str, default: i32) -> i32 {
        match self.get(key) {
            Some(Value::Int(i)) => i,
            _ => default,
        }
    }

    /// `getLong`.
    pub fn get_long(&self, key: &str, default: i64) -> i64 {
        match self.get(key) {
            Some(Value::Long(i)) => i,
            _ => default,
        }
    }

    /// `getFloat`.
    pub fn get_float(&self, key: &str, default: f32) -> f32 {
        match self.get(key) {
            Some(Value::Float(f)) => f,
            _ => default,
        }
    }

    /// `getString`.
    pub fn get_string(&self, key: &str) -> Option<String> {
        match self.get(key) {
            Some(Value::Str(s)) => Some(s),
            _ => None,
        }
    }

    /// `getStringSet`.
    pub fn get_string_set(&self, key: &str) -> Option<Vec<String>> {
        match self.get(key) {
            Some(Value::StrSet(s)) => Some(s),
            _ => None,
        }
    }

    /// Start a batched edit.
    pub fn edit(&self) -> Editor<'_> {
        Editor { prefs: self, ops: Vec::new(), clear: false }
    }

    /// Shorthand: put one value and commit.
    pub fn put(&self, key: &str, value: Value) {
        self.edit().put(key, value).commit();
    }

    /// Shorthand: remove one key and commit.
    pub fn remove(&self, key: &str) {
        self.edit().remove(key).commit();
    }

    /// Register a change listener, called with each changed key after a commit.
    pub fn add_listener(&self, f: impl Fn(&str) + Send + Sync + 'static) -> ListenerId {
        let id = self.next_listener.fetch_add(1, Ordering::Relaxed);
        self.listeners.lock().unwrap().push((id, Arc::new(f)));
        ListenerId(id)
    }

    /// Unregister a listener.
    pub fn remove_listener(&self, id: ListenerId) {
        self.listeners.lock().unwrap().retain(|(i, _)| *i != id.0);
    }

    /// Apply an edit. A key counts as changed (once, in order of first modification) if its
    /// value after the whole edit differs from before it, like `SharedPreferences`, which
    /// compares the editor's final value per key with `equals`.
    fn apply(&self, ops: Vec<(String, Option<Value>)>, clear: bool) -> Vec<String> {
        let _guard = self.write_lock.lock().unwrap();
        let (changed, snapshot) = {
            let mut map = self.map.write().unwrap();
            // Keys in order of first modification, with their value before the edit.
            let mut touched: Vec<(String, Option<Value>)> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            if clear {
                for (key, value) in std::mem::take(&mut *map) {
                    seen.insert(key.clone());
                    touched.push((key, Some(value)));
                }
            }
            for (key, value) in ops {
                if seen.insert(key.clone()) {
                    touched.push((key.clone(), map.get(&key).cloned()));
                }
                match value {
                    Some(v) => {
                        map.insert(key, v);
                    }
                    None => {
                        map.remove(&key);
                    }
                }
            }
            let changed: Vec<String> = touched
                .into_iter()
                .filter(|(key, before)| !same_value(before.as_ref(), map.get(key)))
                .map(|(key, _)| key)
                .collect();
            if changed.is_empty() {
                return changed;
            }
            (changed, map.clone())
        };
        if let Some(path) = &self.path
            && let Err(e) = write_file(path, &snapshot)
        {
            log::error!("unable to persist settings: {e}");
        }
        changed
    }

    fn notify(&self, keys: &[String]) {
        let listeners: Vec<Listener> = self.listeners.lock().unwrap().iter().map(|(_, l)| l.clone()).collect();
        for key in keys {
            for l in &listeners {
                l(key);
            }
        }
    }
}

/// Value equality as Java's `equals`: floats compare by bit pattern with every NaN equal
/// (`Float.floatToIntBits`), so storing NaN again is not a change (and `0.0` vs `-0.0` is).
fn same_value(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(Value::Float(x)), Some(Value::Float(y))) => {
            x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan())
        }
        _ => a == b,
    }
}

/// `<path>.unrecognized`.
fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".unrecognized");
    PathBuf::from(s)
}

/// A batched edit (`SharedPreferences.Editor`).
pub struct Editor<'a> {
    prefs: &'a Preferences,
    ops: Vec<(String, Option<Value>)>,
    clear: bool,
}

impl Editor<'_> {
    /// Put a value.
    pub fn put(mut self, key: &str, value: Value) -> Self {
        self.ops.push((key.to_owned(), Some(value)));
        self
    }
    /// `putBoolean`.
    pub fn put_bool(self, key: &str, v: bool) -> Self {
        self.put(key, Value::Bool(v))
    }
    /// `putInt`.
    pub fn put_int(self, key: &str, v: i32) -> Self {
        self.put(key, Value::Int(v))
    }
    /// `putFloat`.
    pub fn put_float(self, key: &str, v: f32) -> Self {
        self.put(key, Value::Float(v))
    }
    /// `putString`.
    pub fn put_string(self, key: &str, v: impl Into<String>) -> Self {
        self.put(key, Value::Str(v.into()))
    }
    /// `remove`.
    pub fn remove(mut self, key: &str) -> Self {
        self.ops.push((key.to_owned(), None));
        self
    }
    /// `clear`.
    pub fn clear(mut self) -> Self {
        self.clear = true;
        self
    }
    /// Apply, persist and notify. Returns the changed keys.
    pub fn commit(self) -> Vec<String> {
        let changed = self.prefs.apply(self.ops, self.clear);
        self.prefs.notify(&changed);
        changed
    }
}

impl playback::settings::SettingsSource for Preferences {
    fn get_int(&self, key: &str, default: i32) -> i32 {
        Preferences::get_int(self, key, default)
    }
    fn get_bool(&self, key: &str, default: bool) -> bool {
        Preferences::get_bool(self, key, default)
    }
    fn get_float(&self, key: &str, default: f32) -> f32 {
        Preferences::get_float(self, key, default)
    }
    fn contains(&self, key: &str) -> bool {
        Preferences::contains(self, key)
    }
}

/// Adapter giving `playback`'s migration write access.
pub(crate) struct StoreAdapter<'a>(pub &'a Preferences);

impl playback::settings::SettingsSource for StoreAdapter<'_> {
    fn get_int(&self, key: &str, default: i32) -> i32 {
        self.0.get_int(key, default)
    }
    fn get_bool(&self, key: &str, default: bool) -> bool {
        self.0.get_bool(key, default)
    }
    fn get_float(&self, key: &str, default: f32) -> f32 {
        self.0.get_float(key, default)
    }
    fn contains(&self, key: &str) -> bool {
        self.0.contains(key)
    }
}

impl playback::settings::SettingsStore for StoreAdapter<'_> {
    fn put_int(&mut self, key: &str, value: i32) {
        self.0.put(key, Value::Int(value));
    }
    fn remove(&mut self, key: &str) {
        self.0.remove(key);
    }
}

// --- File format ---
//
// First line: the header. Then one entry per line: `<type>\t<key>\t<value>[\t<value>...]`, with
// `\`, tab, CR and LF escaped in keys and values. Types: b(ool), i(nt), l(ong), f(loat), s(tring),
// S(tring set; zero or more values).

fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub(crate) fn serialize(map: &BTreeMap<String, Value>) -> String {
    let mut out = String::from(HEADER);
    out.push('\n');
    for (key, value) in map {
        let (kind, values): (char, Vec<String>) = match value {
            Value::Bool(b) => ('b', vec![b.to_string()]),
            Value::Int(i) => ('i', vec![i.to_string()]),
            Value::Long(l) => ('l', vec![l.to_string()]),
            Value::Float(f) => ('f', vec![f.to_string()]),
            Value::Str(s) => ('s', vec![s.clone()]),
            Value::StrSet(set) => ('S', set.clone()),
        };
        out.push(kind);
        out.push('\t');
        escape(key, &mut out);
        for v in values {
            out.push('\t');
            escape(&v, &mut out);
        }
        out.push('\n');
    }
    out
}

/// Parse a settings file; `None` if the header is not this format's.
pub(crate) fn parse_file(text: &str) -> Option<BTreeMap<String, Value>> {
    let mut map = BTreeMap::new();
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return None;
    }
    for line in lines {
        let mut fields = line.split('\t');
        let (Some(kind), Some(key)) = (fields.next(), fields.next()) else { continue };
        let key = unescape(key);
        let mut rest = fields.map(unescape);
        let value = match kind {
            "b" => rest.next().and_then(|v| v.parse().ok()).map(Value::Bool),
            "i" => rest.next().and_then(|v| v.parse().ok()).map(Value::Int),
            "l" => rest.next().and_then(|v| v.parse().ok()).map(Value::Long),
            "f" => rest.next().and_then(|v| v.parse().ok()).map(Value::Float),
            "s" => Some(Value::Str(rest.next().unwrap_or_default())),
            "S" => Some(Value::StrSet(rest.collect())),
            _ => None,
        };
        if let Some(v) = value {
            map.insert(key, v);
        }
    }
    Some(map)
}

fn write_file(path: &Path, map: &BTreeMap<String, Value>) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(serialize(map).as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn round_trip_and_notifications() {
        let mut map = BTreeMap::new();
        map.insert("a\tb".to_owned(), Value::Str("x\\y\nz".into()));
        map.insert("f".to_owned(), Value::Float(-1.5));
        map.insert("set".to_owned(), Value::StrSet(vec!["1".into(), "".into(), "3".into()]));
        map.insert("i".to_owned(), Value::Int(i32::MIN));
        map.insert("b".to_owned(), Value::Bool(true));
        map.insert("l".to_owned(), Value::Long(1 << 40));
        assert_eq!(parse_file(&serialize(&map)), Some(map));

        let prefs = Preferences::in_memory();
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        prefs.add_listener(move |_| {
            c.fetch_add(1, Ordering::SeqCst);
        });
        prefs.edit().put_int("x", 1).put_bool("y", true).commit();
        assert_eq!(count.load(Ordering::SeqCst), 2);
        // Unchanged values do not notify.
        prefs.edit().put_int("x", 1).commit();
        assert_eq!(count.load(Ordering::SeqCst), 2);
        // Wrong types read as defaults.
        assert!(!prefs.get_bool("x", false));
        assert_eq!(prefs.get_int("x", 0), 1);
        prefs.remove("x");
        assert_eq!(count.load(Ordering::SeqCst), 3);
        assert!(!prefs.contains("x"));
    }

    fn recorder(prefs: &Preferences) -> Arc<Mutex<Vec<String>>> {
        let keys = Arc::new(Mutex::new(Vec::new()));
        let k = keys.clone();
        prefs.add_listener(move |key| k.lock().unwrap().push(key.to_owned()));
        keys
    }

    #[test]
    fn each_changed_key_is_reported_once_by_final_value() {
        let prefs = Preferences::in_memory();
        prefs.put("x", Value::Int(1));
        let keys = recorder(&prefs);
        // x changes twice (non-adjacently), z changes and changes back.
        let changed = prefs
            .edit()
            .put_int("x", 2)
            .put_int("y", 1)
            .put_int("z", 5)
            .put_int("x", 3)
            .remove("z")
            .commit();
        assert_eq!(changed, ["x", "y"]);
        assert_eq!(*keys.lock().unwrap(), ["x", "y"]);
        // Setting a value and restoring it in one edit is not a change.
        assert!(prefs.edit().put_int("x", 9).put_int("x", 3).commit().is_empty());
        // Clearing reports every removed key once, except ones put back unchanged.
        let changed = prefs.edit().clear().put_int("y", 1).put_int("x", 4).commit();
        assert_eq!(changed, ["x"]);
    }

    #[test]
    fn nan_is_not_a_change() {
        let prefs = Preferences::in_memory();
        assert_eq!(prefs.edit().put_float("f", f32::NAN).commit(), ["f"]);
        assert!(prefs.edit().put_float("f", f32::NAN).commit().is_empty());
        assert!(prefs.edit().put_float("f", -f32::NAN).commit().is_empty());
        assert_eq!(prefs.edit().put_float("f", 0.0).commit(), ["f"]);
        assert_eq!(prefs.edit().put_float("f", -0.0).commit(), ["f"]);
    }

    #[test]
    fn unrecognized_file_is_backed_up_before_being_overwritten() {
        let dir = std::env::temp_dir().join(format!("coverture-settings-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(SETTINGS_FILE_NAME);
        let future = "coverture-settings 2\nsome new format\n";
        fs::write(&path, future).unwrap();

        let prefs = Preferences::open(&path).unwrap();
        assert!(prefs.all().is_empty());
        prefs.put("a", Value::Int(1));
        // The original content survives the write.
        assert_eq!(fs::read_to_string(backup_path(&path)).unwrap(), future);
        assert_eq!(Preferences::open(&path).unwrap().get_int("a", 0), 1);

        // Not UTF-8 either.
        fs::write(&path, [0xFF, 0xFE, 0x00]).unwrap();
        let prefs = Preferences::open(&path).unwrap();
        assert!(prefs.all().is_empty());
        assert_eq!(fs::read(backup_path(&path)).unwrap(), [0xFF, 0xFE, 0x00]);
        let _ = fs::remove_dir_all(&dir);
    }
}
