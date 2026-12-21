//! Cover images stored next to the music (`FSCovers.kt`).

use std::io;
use std::sync::Arc;

use super::{Cover, CoverSource, Covers, MutableCovers};
use crate::fs::{DeviceFile, DirectoryChild, FileOpener};
use crate::metadata::Metadata;
use crate::util::{contains_ignore_case, equals_ignore_case, substring_after_last, substring_before_last};

const PREFIX: &str = "mcf:";
const PREFERRED_COVER_NAMES: [&str; 5] = ["front", "art", "album", "folder", "cover"];
const PREFERRED_FORMATS: [&str; 4] = ["image/webp", "image/jpg", "image/jpeg", "image/png"];
const PREFERRED_EXTENSIONS: [&str; 4] = ["webp", "jpg", "jpeg", "png"];

fn folder_cover(uri: &str, opener: &Arc<dyn FileOpener>) -> Cover {
    Cover::new(format!("{PREFIX}{uri}"), CoverSource::Uri { uri: uri.to_owned(), opener: opener.clone() })
}

/// Resolves `mcf:` IDs, checking that the image still exists.
pub struct FolderCovers {
    opener: Arc<dyn FileOpener>,
}

impl FolderCovers {
    /// Create with the opener used to check and read images.
    pub fn new(opener: Arc<dyn FileOpener>) -> Self {
        FolderCovers { opener }
    }
}

impl Covers for FolderCovers {
    fn obtain(&self, id: &str) -> Option<Cover> {
        let uri = id.strip_prefix(PREFIX)?;
        self.opener.open(uri).ok()?;
        Some(folder_cover(uri, &self.opener))
    }
}

/// Picks the best image in a song's directory. Only works with explorers that provide directory
/// listings (SAF / desktop).
pub struct MutableFolderCovers {
    inner: FolderCovers,
}

impl MutableFolderCovers {
    /// Create with the opener used to check and read images.
    pub fn new(opener: Arc<dyn FileOpener>) -> Self {
        MutableFolderCovers { inner: FolderCovers::new(opener) }
    }
}

/// The folder cover score of a directory entry: 0 for non-images; otherwise the sum of
/// (index + 1) of each preferred name (front, art, album, folder, cover, `<directory name>`) the
/// file name contains, multiplied by format and extension preference factors.
pub fn cover_art_score(child: &DirectoryChild, directory_name: Option<&str>) -> i64 {
    let is_image = child.mime_type.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("image/"));
    if !is_image {
        return 0;
    }
    let filename = child.path.name().unwrap_or("");
    let name = substring_before_last(filename, '.');
    let extension = substring_after_last(filename, '.', "");
    let mut score: i64 = 0;
    let candidates = PREFERRED_COVER_NAMES.iter().copied().chain(directory_name);
    for (i, candidate) in candidates.enumerate() {
        if contains_ignore_case(name, candidate) {
            score += i as i64 + 1;
        }
    }
    let format_index = PREFERRED_FORMATS
        .iter()
        .position(|f| equals_ignore_case(&child.mime_type, f))
        .map_or(-1, |i| i as i64);
    score *= format_index + 2;
    let ext_index = PREFERRED_EXTENSIONS
        .iter()
        .position(|e| equals_ignore_case(extension, e))
        .map_or(-1, |i| i as i64);
    score *= ext_index + 2;
    score
}

impl Covers for MutableFolderCovers {
    fn obtain(&self, id: &str) -> Option<Cover> {
        self.inner.obtain(id)
    }
}

impl MutableCovers for MutableFolderCovers {
    fn create(&self, file: &DeviceFile, _metadata: &Metadata) -> Option<Cover> {
        let parent = file.parent.as_ref()?;
        let dir_name = parent.path.name();
        // maxBy: first maximum wins.
        let mut best: Option<(&DirectoryChild, i64)> = None;
        for child in &parent.children {
            let s = cover_art_score(child, dir_name);
            if best.is_none_or(|(_, b)| s > b) {
                best = Some((child, s));
            }
        }
        let (child, score) = best?;
        (score > 0).then(|| folder_cover(&child.uri, &self.inner.opener))
    }

    fn cleanup(&self, _excluding: &[Cover]) -> io::Result<()> {
        // Folder covers are the user's files; nothing to clean.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{Components, Path, std_fs::local_volume};

    fn child(name: &str, mime: &str) -> DirectoryChild {
        DirectoryChild {
            uri: name.into(),
            path: Path::new(local_volume(), Components::parse_unix("Music/Album").child(name)),
            mime_type: mime.into(),
        }
    }

    #[test]
    fn scores() {
        assert_eq!(cover_art_score(&child("song.mp3", "audio/mpeg"), Some("Album")), 0);
        // "cover" (5) * jpeg (2+2) * jpg (1+2)
        assert_eq!(cover_art_score(&child("cover.jpg", "image/jpeg"), Some("X")), 5 * 4 * 3);
        // "folder" (4) * png (3+2) * png (3+2)
        assert_eq!(cover_art_score(&child("Folder.PNG", "image/png"), Some("X")), 4 * 5 * 5);
        // "front"(1) + "cover"(5) + "album"(3) + dir name "album"(6)
        assert_eq!(cover_art_score(&child("album front cover.webp", "image/webp"), Some("Album")), 15 * 2 * 2);
        assert_eq!(cover_art_score(&child("random.jpg", "image/jpeg"), Some("X")), 0);
        // unknown format/extension multiply by 1
        assert_eq!(cover_art_score(&child("cover.gif", "image/gif"), Some("X")), 5);
    }
}
