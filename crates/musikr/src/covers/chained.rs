//! Try several cover sources in order (`ChainedCovers.kt`).

use std::io;
use std::sync::Arc;

use super::{Cover, Covers, MutableCovers};
use crate::fs::DeviceFile;
use crate::metadata::Metadata;

/// The first source that resolves an ID wins.
pub struct ChainedCovers {
    many: Vec<Arc<dyn Covers>>,
}

impl ChainedCovers {
    /// Chain the given sources.
    pub fn new(many: Vec<Arc<dyn Covers>>) -> Self {
        ChainedCovers { many }
    }
}

impl Covers for ChainedCovers {
    fn obtain(&self, id: &str) -> Option<Cover> {
        self.many.iter().find_map(|c| c.obtain(id))
    }
}

/// The first source that creates a cover wins; cleanup runs on every source.
pub struct MutableChainedCovers {
    many: Vec<Arc<dyn MutableCovers>>,
}

impl MutableChainedCovers {
    /// Chain the given sources.
    pub fn new(many: Vec<Arc<dyn MutableCovers>>) -> Self {
        MutableChainedCovers { many }
    }
}

impl Covers for MutableChainedCovers {
    fn obtain(&self, id: &str) -> Option<Cover> {
        self.many.iter().find_map(|c| c.obtain(id))
    }
}

impl MutableCovers for MutableChainedCovers {
    fn create(&self, file: &DeviceFile, metadata: &Metadata) -> Option<Cover> {
        self.many.iter().find_map(|c| c.create(file, metadata))
    }

    fn cleanup(&self, excluding: &[Cover]) -> io::Result<()> {
        let mut first_err = None;
        for c in &self.many {
            if let Err(e) = c.cleanup(excluding) {
                first_err.get_or_insert(e);
            }
        }
        first_err.map_or(Ok(()), Err)
    }
}
