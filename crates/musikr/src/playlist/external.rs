//! Importing and exporting playlist files chosen by the user (`ExternalPlaylistManager.kt`).
//!
//! The platform resolves the picked document URI to a [`Path`] (see
//! [`crate::fs::documents::DocumentPaths::document_path`]) and opens it through its
//! [`FileOpener`]; everything else happens here.

use std::io;
use std::sync::Arc;

use super::m3u::{self, ExportConfig, ImportedPlaylist};
use crate::fs::{Components, FileOpener, Path, Volume};
use crate::model::{Library, Playlist};

/// Derive a playlist name from a file name: text before the first `.`, with `_`/`-` replaced by
/// spaces and runs of whitespace collapsed.
pub fn name_from_file_name(file_name: &str) -> String {
    let base = file_name.split('.').next().unwrap_or("");
    let replaced: String = base.chars().map(|c| if c == '_' || c == '-' { ' ' } else { c }).collect();
    let mut out = String::with_capacity(replaced.len());
    let mut in_ws = false;
    for c in replaced.chars() {
        if c.is_whitespace() {
            if !in_ws {
                out.push(' ');
            }
            in_ws = true;
        } else {
            out.push(c);
            in_ws = false;
        }
    }
    out
}

/// Import an M3U file at `uri` whose path is `file_path`. Unnamed playlists are named after the
/// file. Returns `Ok(None)` if the file had no entries.
pub fn import(
    opener: &dyn FileOpener,
    uri: &str,
    file_path: &Path,
    volumes: &[Arc<Volume>],
) -> io::Result<Option<ImportedPlaylist>> {
    let reader = io::BufReader::new(opener.open(uri)?);
    let Some(imported) = m3u::read(reader, &file_path.directory(), volumes)? else { return Ok(None) };
    if imported.name.is_some() {
        return Ok(Some(imported));
    }
    let Some(file_name) = file_path.name() else { return Ok(Some(imported)) };
    Ok(Some(ImportedPlaylist { name: Some(name_from_file_name(file_name)), paths: imported.paths }))
}

/// Export `playlist` to `uri` whose path is `file_path`.
pub fn export(
    opener: &dyn FileOpener,
    library: &Library,
    playlist: &Playlist,
    uri: &str,
    file_path: &Path,
    config: ExportConfig,
) -> io::Result<()> {
    let working_directory = if config.absolute {
        Path::new(file_path.volume.clone(), Components::root())
    } else {
        file_path.directory()
    };
    let out = opener.create(uri)?;
    m3u::write(library, playlist, out, &working_directory, config)
}

#[cfg(test)]
mod tests {
    #[test]
    fn names() {
        assert_eq!(super::name_from_file_name("my_road-trip.m3u"), "my road trip");
        assert_eq!(super::name_from_file_name("a  _ b.m3u8"), "a b");
        assert_eq!(super::name_from_file_name("noext"), "noext");
    }
}
