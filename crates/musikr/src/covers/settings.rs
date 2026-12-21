//! The app's cover configuration (`SettingCovers.kt`, `CoverMode.kt`,
//! `RevisionedTranscoding.kt` from the app module), provided here so every frontend builds the
//! same cover chain.

use std::io;
use std::path::Path as FsPath;
use std::sync::Arc;

use super::chained::{ChainedCovers, MutableChainedCovers};
use super::embedded::EmbeddedCovers;
use super::folder::{FolderCovers, MutableFolderCovers};
use super::stored::{CompressFormat, CoverStorage, MutableStoredCovers, StoredCovers, Transcoding};
use super::{Covers, MutableCovers, NullCovers};
use crate::fs::FileOpener;
use crate::uid::Uuid;

/// The cover quality setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum CoverMode {
    /// No covers; stored covers are deleted.
    Off,
    /// JPEG, ~500 px, quality 70.
    SaveSpace,
    /// JPEG, ~750 px, quality 85 (the default).
    #[default]
    Balanced,
    /// JPEG, ~1000 px, quality 100.
    HighQuality,
    /// Original bytes.
    AsIs,
}

impl CoverMode {
    /// The setting's integer code (`IntegerTable.COVER_MODE_*`).
    pub fn int_code(self) -> i32 {
        match self {
            CoverMode::Off => 0xA11C,
            CoverMode::SaveSpace => 0xA125,
            CoverMode::Balanced => 0xA11D,
            CoverMode::HighQuality => 0xA11E,
            CoverMode::AsIs => 0xA126,
        }
    }

    /// Parse an integer code.
    pub fn from_int_code(code: i32) -> Option<Self> {
        [CoverMode::Off, CoverMode::SaveSpace, CoverMode::Balanced, CoverMode::HighQuality, CoverMode::AsIs]
            .into_iter()
            .find(|m| m.int_code() == code)
    }

    /// The transcoding for this mode (`None` for [`CoverMode::Off`]).
    pub fn transcoding(self) -> Option<Transcoding> {
        let compress = |resolution, quality| Transcoding::Compress { format: CompressFormat::Jpeg, resolution, quality };
        match self {
            CoverMode::Off => None,
            CoverMode::SaveSpace => Some(compress(500, 70)),
            CoverMode::Balanced => Some(compress(750, 85)),
            CoverMode::HighQuality => Some(compress(1000, 100)),
            CoverMode::AsIs => Some(Transcoding::None),
        }
    }
}

/// The covers directory inside the app's files directory (`filesDir/covers`).
pub fn covers_dir(files_dir: &FsPath) -> std::path::PathBuf {
    files_dir.join("covers")
}

/// The cover chain used for a scan (`SettingCovers.mutate`): embedded covers stored with the
/// mode's revisioned transcoding, falling back to folder covers. `revision` is the library
/// revision (reused when scanning with the cache, new for a full rescan).
pub fn mutable_covers(
    mode: CoverMode,
    revision: Uuid,
    covers_dir: &FsPath,
    opener: Arc<dyn FileOpener>,
) -> io::Result<Arc<dyn MutableCovers>> {
    let storage = Arc::new(CoverStorage::at(covers_dir)?);
    let Some(transcoding) = mode.transcoding() else {
        return Ok(Arc::new(NullCovers::new(Some(storage))));
    };
    let revisioned = Transcoding::Revisioned { revision, inner: Box::new(transcoding) };
    let stored = MutableStoredCovers::new(Arc::new(EmbeddedCovers), storage, revisioned);
    let folder = MutableFolderCovers::new(opener);
    Ok(Arc::new(MutableChainedCovers::new(vec![Arc::new(stored), Arc::new(folder)])))
}

/// The cover resolver used outside scans, e.g. by the image loader (`SettingCovers.immutable`).
pub fn immutable_covers(covers_dir: &FsPath, opener: Arc<dyn FileOpener>) -> io::Result<Arc<dyn Covers>> {
    let storage = Arc::new(CoverStorage::at(covers_dir)?);
    Ok(Arc::new(ChainedCovers::new(vec![
        Arc::new(StoredCovers::new(storage)),
        Arc::new(FolderCovers::new(opener)),
    ])))
}
