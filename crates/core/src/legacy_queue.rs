//! One-time import of the queue saved by the Kotlin app (1.0) from its Room database
//! (`databases/playback_persistence.db`, `PersistenceDatabase` version 38), so updating to the
//! Rust app does not forget what was playing.
//!
//! Schema: `PlaybackState(id PK, index, positionMs, repeatMode TEXT, songUid TEXT, parentUid TEXT?)`
//! with a single row of id 0, `QueueHeapItem(id PK, uid TEXT)` and
//! `QueueShuffledMappingItem(id PK, index)`. The columns map one to one onto [`RawSavedState`].

use std::io;
use std::path::Path;

use legacy_sqlite::{Column, Database, Error, Row};
use musikr::Uid;
use playback::{PersistenceRepository, RawSavedState, RepeatMode};

/// The marker file (in the files directory) recording that the legacy queue was dealt with.
pub const LEGACY_IMPORTED_MARKER: &str = "playback_state.legacy-imported";

/// Import the queue from `legacy_db` into the state file in `files_dir`, until that has succeeded
/// once. A state this app already saved always wins, and the legacy database is only read.
///
/// The marker is needed besides the state file because emptying the queue deletes that file: going
/// by the file alone, the old queue would come back on the next launch.
pub fn import_once(files_dir: &Path, legacy_db: &Path) -> io::Result<()> {
    let marker = files_dir.join(LEGACY_IMPORTED_MARKER);
    if marker.exists() || !legacy_db.exists() {
        return Ok(());
    }
    let repo = PersistenceRepository::new(files_dir);
    if !repo.path().exists()
        && let Some(state) = read_room_state(legacy_db)?
    {
        repo.write_raw(Some(&state))?;
        log::info!("imported a queue of {} songs from {}", state.heap.len(), legacy_db.display());
    }
    std::fs::write(marker, b"")
}

/// Read the saved state from a Room `playback_persistence.db` (its `-wal` file is honoured if
/// present). `Ok(None)` if no queue was saved.
pub fn read_room_state(db_path: &Path) -> io::Result<Option<RawSavedState>> {
    Database::open(db_path).and_then(|db| read_from_database(&db)).map_err(|e| match e {
        Error::Io(e) => e,
        other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
    })
}

fn read_from_database(db: &Database) -> Result<Option<RawSavedState>, Error> {
    const TABLES: [&str; 3] = ["PlaybackState", "QueueHeapItem", "QueueShuffledMappingItem"];
    // Other table names mean a database from a much older version, which 1.0 discarded as well.
    if !TABLES.iter().all(|t| db.has_table(t)) {
        return Ok(None);
    }
    let cols = db.table_columns("PlaybackState")?;
    let rows = db.table_rows("PlaybackState")?;
    let Some(row) = rows.iter().find(|r| integer(r, &cols, "id").is_ok_and(|id| id == 0)) else {
        return Ok(None);
    };

    // Rows come back in rowid order, and `id` is the rowid: the order 1.0 saved them in.
    let heap_cols = db.table_columns("QueueHeapItem")?;
    let heap: Vec<String> =
        db.table_rows("QueueHeapItem")?.iter().map(|r| uid(r, &heap_cols, "uid")).collect::<Result<_, _>>()?;
    // 1.0 wrote its tables one after the other, so it may have been killed before the heap.
    if heap.is_empty() {
        return Ok(None);
    }
    let map_cols = db.table_columns("QueueShuffledMappingItem")?;
    let shuffled_mapping = db
        .table_rows("QueueShuffledMappingItem")?
        .iter()
        .map(|r| {
            let i = integer(r, &map_cols, "index")?;
            usize::try_from(i).map_err(|_| Error::Corrupt(format!("negative queue index {i}")))
        })
        .collect::<Result<_, _>>()?;

    Ok(Some(RawSavedState {
        index: integer(row, &cols, "index")?,
        position_ms: integer(row, &cols, "positionMs")?.try_into().unwrap_or(0),
        repeat_mode: RepeatMode::from_name(text(row, &cols, "repeatMode")?).unwrap_or_default(),
        song_uid: uid(row, &cols, "songUid")?,
        parent_uid: uid(row, &cols, "parentUid").ok(),
        heap,
        shuffled_mapping,
    }))
}

fn integer(row: &Row, cols: &[Column], name: &str) -> Result<i64, Error> {
    row.get(cols, name).and_then(|v| v.as_integer()).ok_or_else(|| Error::Corrupt(format!("no integer in {name}")))
}

fn text<'r>(row: &'r Row, cols: &[Column], name: &str) -> Result<&'r str, Error> {
    row.get(cols, name).and_then(|v| v.as_text()).ok_or_else(|| Error::Corrupt(format!("no text in {name}")))
}

/// A UID in this app's string form, because restoring compares UIDs as strings and databases may
/// hold the older `org.oxycblt.auxio:` form. An unknown UID is kept as it is: it resolves to no
/// song, but dropping it here would shift the heap positions the mapping refers to.
fn uid(row: &Row, cols: &[Column], name: &str) -> Result<String, Error> {
    let s = text(row, cols, name)?;
    Ok(Uid::parse(s).map_or_else(|| s.to_owned(), |u| u.to_string()))
}
