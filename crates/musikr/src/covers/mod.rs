//! Cover art: embedded, folder, stored/transcoded and chained cover sources (`covers/**`).
//!
//! A [`Cover`] is a cheap, clonable handle with a stable string ID; the ID is what the scan cache
//! stores, and [`Covers::obtain`] turns it back into a cover on the next scan. IDs use the same
//! prefixes as the original: `mcs:<file>` for stored covers, `mcf:<uri>` for folder covers,
//! a lowercase MD5 hex digest for raw embedded covers and `null` when covers are disabled.
//!
//! The app-level configuration (cover quality modes, storage directory, revisioning) is in
//! [`settings`].

pub mod chained;
pub mod embedded;
pub mod folder;
pub mod settings;
pub mod stored;

use std::fmt;
use std::io::{self, Read};
use std::sync::Arc;

use crate::fs::{DeviceFile, FileOpener};
use crate::metadata::Metadata;

/// Where a cover's bytes come from.
#[derive(Clone)]
pub enum CoverSource {
    /// Bytes held in memory (raw embedded covers).
    Memory(Arc<[u8]>),
    /// A file in the cover storage directory.
    File(std::path::PathBuf),
    /// A file opened through the platform (folder covers).
    Uri {
        /// The URI.
        uri: String,
        /// The opener.
        opener: Arc<dyn FileOpener>,
    },
    /// No data (covers disabled).
    Null,
}

struct CoverInner {
    id: String,
    source: CoverSource,
}

/// A cover image. Equality and hashing are by [`Cover::id`].
#[derive(Clone)]
pub struct Cover(Arc<CoverInner>);

impl Cover {
    /// Create a cover.
    pub fn new(id: impl Into<String>, source: CoverSource) -> Self {
        Cover(Arc::new(CoverInner { id: id.into(), source }))
    }

    /// The stable identifier.
    pub fn id(&self) -> &str {
        &self.0.id
    }

    /// The source of the cover data.
    pub fn source(&self) -> &CoverSource {
        &self.0.source
    }

    /// Open the image data. `Ok(None)` for null covers.
    pub fn open(&self) -> io::Result<Option<Box<dyn Read + Send>>> {
        Ok(match &self.0.source {
            CoverSource::Memory(data) => Some(Box::new(io::Cursor::new(data.clone()))),
            CoverSource::File(path) => Some(Box::new(io::BufReader::new(std::fs::File::open(path)?))),
            CoverSource::Uri { uri, opener } => Some(Box::new(opener.open(uri)?)),
            CoverSource::Null => None,
        })
    }

    /// Read the whole image into memory. `Ok(None)` for null covers.
    pub fn read_all(&self) -> io::Result<Option<Vec<u8>>> {
        if let CoverSource::Memory(data) = &self.0.source {
            return Ok(Some(data.to_vec()));
        }
        match self.open()? {
            Some(mut r) => {
                let mut v = Vec::new();
                r.read_to_end(&mut v)?;
                Ok(Some(v))
            }
            None => Ok(None),
        }
    }
}

impl PartialEq for Cover {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}
impl Eq for Cover {}
impl std::hash::Hash for Cover {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.id.hash(state)
    }
}
impl fmt::Debug for Cover {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cover({})", self.0.id)
    }
}

/// The distinct covers of a group of songs, most common first (`CoverCollection`).
#[derive(Clone, Debug, PartialEq, Eq, Default, Hash)]
pub struct CoverCollection {
    covers: Vec<Cover>,
}

impl CoverCollection {
    /// Group covers by ID, order groups by descending ID, then (stably) by descending size, and
    /// keep the first cover of each group.
    pub fn from_covers<'a>(covers: impl IntoIterator<Item = &'a Cover>) -> Self {
        let mut groups: indexmap::IndexMap<&str, (usize, &Cover)> = indexmap::IndexMap::new();
        for c in covers {
            groups.entry(c.id()).or_insert((0, c)).0 += 1;
        }
        let mut entries: Vec<(&str, (usize, &Cover))> = groups.into_iter().collect();
        // Java String.compareTo compares UTF-16 code units.
        entries.sort_by(|a, b| b.0.encode_utf16().cmp(a.0.encode_utf16()));
        entries.sort_by_key(|e| std::cmp::Reverse(e.1.0));
        CoverCollection { covers: entries.into_iter().map(|(_, (_, c))| c.clone()).collect() }
    }

    /// The covers.
    pub fn covers(&self) -> &[Cover] {
        &self.covers
    }

    /// The most representative cover.
    pub fn first(&self) -> Option<&Cover> {
        self.covers.first()
    }
}

/// Looks up covers by ID (`Covers<T>`).
pub trait Covers: Send + Sync {
    /// Resolve a previously created cover ID, or `None` if it no longer exists.
    fn obtain(&self, id: &str) -> Option<Cover>;
}

/// Creates covers during a scan (`MutableCovers<T>`).
pub trait MutableCovers: Covers {
    /// Find or create the cover for a newly extracted file.
    fn create(&self, file: &DeviceFile, metadata: &Metadata) -> Option<Cover>;
    /// Delete stored data not referenced by `excluding` (the covers of the new library).
    fn cleanup(&self, excluding: &[Cover]) -> io::Result<()>;
}

/// Covers disabled (`NullCovers` in the app): every file gets the `null` cover, and cleanup
/// deletes all stored covers.
pub struct NullCovers {
    storage: Option<Arc<stored::CoverStorage>>,
}

impl NullCovers {
    /// Create; `storage` is wiped on cleanup.
    pub fn new(storage: Option<Arc<stored::CoverStorage>>) -> Self {
        NullCovers { storage }
    }

    /// The shared null cover.
    pub fn cover() -> Cover {
        Cover::new("null", CoverSource::Null)
    }
}

impl Covers for NullCovers {
    fn obtain(&self, _id: &str) -> Option<Cover> {
        Some(Self::cover())
    }
}

impl MutableCovers for NullCovers {
    fn create(&self, _file: &DeviceFile, _metadata: &Metadata) -> Option<Cover> {
        Some(Self::cover())
    }
    fn cleanup(&self, _excluding: &[Cover]) -> io::Result<()> {
        if let Some(s) = &self.storage {
            for name in s.ls(&Default::default())? {
                s.rm(&name)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: &str) -> Cover {
        Cover::new(id, CoverSource::Null)
    }

    #[test]
    fn collection_order() {
        let covers = [c("a"), c("b"), c("b"), c("c"), c("a"), c("d")];
        let col = CoverCollection::from_covers(covers.iter());
        let ids: Vec<&str> = col.covers().iter().map(|c| c.id()).collect();
        // count desc, ties by id desc
        assert_eq!(ids, ["b", "a", "d", "c"]);
        assert!(CoverCollection::from_covers([].iter()).first().is_none());
    }
}
