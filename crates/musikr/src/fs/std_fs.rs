//! A `std::fs` implementation of the platform traits, for desktop builds and tests.
//!
//! URIs are plain file system paths. The whole local file system is modelled as one internal
//! volume rooted at `/` (on Windows the drive prefix, e.g. `C:`, is the first component).

use std::io;
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

use super::saf::{DocumentProvider, DocumentRow, SafExplorer, SafLocation, SafQuery};
use super::{Components, FileOpener, MIME_TYPE_DIR, Path, ReadSeek, StaticVolumes, Volume, VolumeKind};

/// The single volume representing the local file system.
pub fn local_volume() -> Arc<Volume> {
    static VOLUME: OnceLock<Arc<Volume>> = OnceLock::new();
    VOLUME
        .get_or_init(|| {
            Arc::new(Volume {
                kind: VolumeKind::Internal,
                media_store_name: None,
                components: Some(Components::root()),
                description: String::new(),
            })
        })
        .clone()
}

/// A [`super::VolumeManager`] containing only [`local_volume`].
pub fn local_volumes() -> StaticVolumes {
    StaticVolumes { internal: local_volume(), all: vec![local_volume()] }
}

/// Convert an absolute local path to a [`Path`].
pub fn local_path(p: &std::path::Path) -> Path {
    use std::path::Component;
    let parts = p.components().filter_map(|c| match c {
        Component::Prefix(prefix) => Some(prefix.as_os_str().to_string_lossy().into_owned()),
        Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
        Component::CurDir | Component::RootDir => None,
        Component::ParentDir => Some("..".to_owned()),
    });
    Path::new(local_volume(), Components::from_parts(parts))
}

/// Convert a [`Path`] on the local volume back to a file system path.
pub fn to_local_path(p: &Path) -> std::path::PathBuf {
    let parts = p.components.parts();
    let mut buf = std::path::PathBuf::new();
    if cfg!(windows) && parts.first().is_some_and(|f| f.ends_with(':')) {
        buf.push(format!("{}\\", parts[0]));
        for part in &parts[1..] {
            buf.push(part);
        }
    } else {
        buf.push("/");
        for part in parts {
            buf.push(part);
        }
    }
    buf
}

/// Guess a MIME type from a file name, like Android's `MimeTypeMap` does for document
/// providers. Unknown extensions map to `application/octet-stream`.
pub fn guess_mime_type(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "mp3" | "mpga" => "audio/mpeg",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "m4a" | "m4b" | "mp4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/x-wav",
        "wma" => "audio/x-ms-wma",
        "mka" => "audio/x-matroska",
        "m3u" | "m3u8" => "audio/x-mpegurl",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "txt" | "log" | "cue" => "text/plain",
        _ => "application/octet-stream",
    }
}

fn millis(t: std::io::Result<std::time::SystemTime>) -> Option<i64> {
    t.ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

/// A [`DocumentProvider`] over the local file system: tree URIs and document IDs are absolute
/// paths.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalDocuments;

impl DocumentProvider for LocalDocuments {
    fn list_children(&self, _tree_uri: &str, document_id: &str) -> io::Result<Vec<DocumentRow>> {
        let mut rows = Vec::new();
        for entry in std::fs::read_dir(document_id)? {
            let entry = entry?;
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            rows.push(DocumentRow {
                document_id: entry.path().to_string_lossy().into_owned(),
                mime_type: if meta.is_dir() { MIME_TYPE_DIR.to_owned() } else { guess_mime_type(&name).to_owned() },
                display_name: name,
                size: meta.len() as i64,
                last_modified: millis(meta.modified()).unwrap_or(0),
            });
        }
        rows.sort_by(|a, b| a.display_name.cmp(&b.display_name));
        Ok(rows)
    }

    fn tree_document_id(&self, tree_uri: &str) -> Option<String> {
        Some(tree_uri.to_owned())
    }

    fn document_uri(&self, _tree_uri: &str, document_id: &str) -> String {
        document_id.to_owned()
    }

    fn children_uri(&self, _tree_uri: &str, document_id: &str) -> Option<String> {
        Some(document_id.to_owned())
    }

    fn added_ms(&self, document_uri: &str) -> Option<i64> {
        let meta = std::fs::metadata(document_uri).ok()?;
        millis(meta.created()).or_else(|| millis(meta.modified()))
    }
}

/// A desktop explorer over local folders.
pub struct StdFsExplorer;

impl StdFsExplorer {
    /// Explore the given folders (absolute paths), skipping `exclude`d folders.
    pub fn explore(
        roots: &[std::path::PathBuf],
        exclude: &[std::path::PathBuf],
        with_hidden: bool,
    ) -> SafExplorer<LocalDocuments> {
        let sources = roots
            .iter()
            .map(|r| SafLocation { tree_uri: r.to_string_lossy().into_owned(), path: local_path(r) })
            .collect();
        let exclude = exclude.iter().map(|p| local_path(p)).collect();
        SafExplorer::new(
            Arc::new(LocalDocuments),
            SafQuery { sources, exclude, with_hidden, multithread: true },
        )
    }
}

/// Opens local files; URIs are file paths.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdFileOpener;

impl FileOpener for StdFileOpener {
    fn open(&self, uri: &str) -> io::Result<Box<dyn ReadSeek>> {
        Ok(Box::new(io::BufReader::new(std::fs::File::open(uri)?)))
    }

    fn create(&self, uri: &str) -> io::Result<Box<dyn io::Write + Send>> {
        Ok(Box::new(io::BufWriter::new(std::fs::File::create(uri)?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_paths_round_trip() {
        let p = std::env::temp_dir().join("musikr_x").join("a.mp3");
        let lp = local_path(&p);
        assert_eq!(lp.name(), Some("a.mp3"));
        assert_eq!(to_local_path(&lp), p);
    }
}
