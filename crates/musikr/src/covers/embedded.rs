//! Covers embedded in audio files (`EmbeddedCovers.kt`, `CoverIdentifier.kt`).

use std::io;
use std::sync::Arc;

use md5::{Digest, Md5};

use super::{Cover, CoverSource, Covers, MutableCovers};
use crate::fs::DeviceFile;
use crate::metadata::Metadata;

/// Lowercase hex MD5 of the image bytes: the identity of an embedded cover.
pub fn md5_id(data: &[u8]) -> String {
    let digest = Md5::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Produces in-memory covers from embedded images. Never resolves IDs (`obtain` always misses),
/// so it is used as the source for [`super::stored::StoredCovers`].
#[derive(Debug, Default, Clone, Copy)]
pub struct EmbeddedCovers;

impl Covers for EmbeddedCovers {
    fn obtain(&self, _id: &str) -> Option<Cover> {
        None
    }
}

impl MutableCovers for EmbeddedCovers {
    fn create(&self, _file: &DeviceFile, metadata: &Metadata) -> Option<Cover> {
        let data = metadata.cover.as_ref()?;
        Some(Cover::new(md5_id(data), CoverSource::Memory(Arc::from(data.as_slice()))))
    }

    fn cleanup(&self, _excluding: &[Cover]) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn md5_hex() {
        assert_eq!(super::md5_id(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(super::md5_id(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    }
}
