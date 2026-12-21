//! Import of playlists from the Kotlin app's Room database (`databases/user_music.db`,
//! `PlaylistDatabase` version 75), read with the pure-Rust [`legacy_sqlite`] reader.
//!
//! Schema: `PlaylistInfo(playlistUid TEXT PK, name TEXT)`, `PlaylistSong(songUid TEXT PK)`,
//! `PlaylistSongCrossRef(id INTEGER PK AUTOINCREMENT, playlistUid TEXT, songUid TEXT)`.
//! Room's `@Relation` read joined the cross references with `PlaylistSong` through the
//! `playlistUid` index, which yields entries in cross-reference id order with duplicates kept;
//! playlists came back in `PlaylistInfo` rowid order. Both orders are reproduced here. UIDs may be
//! in either string form; invalid ones are skipped (Room's converter would have produced null).

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use legacy_sqlite::{Database, Error};

use super::StoredPlaylist;
use crate::uid::Uid;

fn to_io(e: Error) -> io::Error {
    match e {
        Error::Io(e) => e,
        other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
    }
}

/// Read every playlist from a Room `user_music.db` (its `-wal` file is honoured if present).
pub fn read_room_playlists(db_path: &Path) -> io::Result<Vec<StoredPlaylist>> {
    let db = Database::open(db_path).map_err(to_io)?;
    read_from_database(&db).map_err(to_io)
}

/// Read every playlist from an opened database.
pub fn read_from_database(db: &Database) -> Result<Vec<StoredPlaylist>, Error> {
    if !db.has_table("PlaylistInfo") {
        return Ok(Vec::new());
    }
    let info_cols = db.table_columns("PlaylistInfo")?;
    let mut playlists = Vec::new();
    let mut index: HashMap<Uid, usize> = HashMap::new();
    for row in db.table_rows("PlaylistInfo")? {
        let Some(uid_str) = row.get(&info_cols, "playlistUid").and_then(|v| v.as_text()) else { continue };
        let Some(uid) = Uid::parse(uid_str) else { continue };
        let name = row.get(&info_cols, "name").and_then(|v| v.as_text()).unwrap_or("").to_owned();
        index.insert(uid, playlists.len());
        playlists.push(StoredPlaylist { uid, name, songs: Vec::new() });
    }

    let known_songs: Option<HashSet<String>> = if db.has_table("PlaylistSong") {
        let cols = db.table_columns("PlaylistSong")?;
        Some(
            db.table_rows("PlaylistSong")?
                .iter()
                .filter_map(|r| r.get(&cols, "songUid").and_then(|v| v.as_text()).map(str::to_owned))
                .collect(),
        )
    } else {
        None
    };

    if db.has_table("PlaylistSongCrossRef") {
        let cols = db.table_columns("PlaylistSongCrossRef")?;
        let mut refs = db.table_rows("PlaylistSongCrossRef")?;
        let id_of = |r: &legacy_sqlite::Row| r.get(&cols, "id").and_then(|v| v.as_integer()).unwrap_or(r.rowid);
        refs.sort_by_key(id_of);
        for r in refs {
            let (Some(p), Some(s)) = (
                r.get(&cols, "playlistUid").and_then(|v| v.as_text()),
                r.get(&cols, "songUid").and_then(|v| v.as_text()),
            ) else {
                continue;
            };
            if known_songs.as_ref().is_some_and(|k| !k.contains(s)) {
                continue;
            }
            let (Some(&i), Some(song)) = (Uid::parse(p).and_then(|p| index.get(&p)), Uid::parse(s)) else {
                continue;
            };
            playlists[i].songs.push(song);
        }
    }
    Ok(playlists)
}
