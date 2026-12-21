//! Covers copied (and optionally transcoded) into app storage (`StoredCovers.kt`,
//! `CoverStorage.kt`, `Transcoding.kt`).

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::{Cover, CoverSource, Covers, MutableCovers};
use crate::fs::DeviceFile;
use crate::metadata::Metadata;

const PREFIX: &str = "mcs:";

/// A flat directory of cover files with atomic (temp file + rename) writes.
pub struct CoverStorage {
    dir: PathBuf,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl CoverStorage {
    /// Use `dir` (created if missing).
    pub fn at(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(CoverStorage { dir, locks: Mutex::new(HashMap::new()) })
    }

    /// The directory.
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    /// The path of a stored file, if it exists.
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        let p = self.dir.join(name);
        p.is_file().then_some(p)
    }

    /// Write `name` with `block` unless it already exists. Concurrent writers of the same name
    /// are serialized.
    pub fn write(
        &self,
        name: &str,
        block: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<PathBuf> {
        let lock = self.locks.lock().unwrap().entry(name.to_owned()).or_default().clone();
        let _guard = lock.lock().unwrap();
        let target = self.dir.join(name);
        if target.exists() {
            return Ok(target);
        }
        let temp = self.dir.join(format!("{name}.tmp"));
        let result = (|| {
            let mut f = io::BufWriter::new(std::fs::File::create(&temp)?);
            block(&mut f)?;
            f.flush()?;
            drop(f);
            std::fs::rename(&temp, &target)
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_file(&temp);
            return Err(e);
        }
        Ok(target)
    }

    /// Names of stored files not in `exclude`.
    pub fn ls(&self, exclude: &HashSet<String>) -> io::Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.dir)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if !exclude.contains(&name) {
                out.push(name);
            }
        }
        Ok(out)
    }

    /// Delete a stored file (or directory).
    pub fn rm(&self, name: &str) -> io::Result<()> {
        let p = self.dir.join(name);
        let r = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        match r {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Image output format for [`Transcoding::Compress`] (Android `Bitmap.CompressFormat`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressFormat {
    /// JPEG (`jpeg` in tags).
    Jpeg,
    /// PNG (`png` in tags; quality is ignored).
    Png,
}

/// How embedded covers are stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transcoding {
    /// Store the original bytes; tag `.img`.
    None,
    /// Decode, downsample by powers of two towards `resolution`, re-encode; tag
    /// `_{resolution}x{quality}.{format}`.
    Compress {
        /// Output format.
        format: CompressFormat,
        /// Target size in pixels (see [`in_sample_size`]).
        resolution: u32,
        /// JPEG quality 0-100.
        quality: u8,
    },
    /// Another transcoding whose tag is prefixed with `_{revision}` (`RevisionedTranscoding`),
    /// so a full rescan writes fresh files and the old ones are cleaned up.
    Revisioned {
        /// The library revision UUID.
        revision: crate::uid::Uuid,
        /// The wrapped transcoding.
        inner: Box<Transcoding>,
    },
}

/// Android's `inSampleSize` calculation: the largest power of two such that both halved
/// dimensions divided by it stay at or above `size`.
pub fn in_sample_size(width: u32, height: u32, size: u32) -> u32 {
    let mut s = 1;
    if height > size || width > size {
        let (hh, hw) = (height / 2, width / 2);
        while hh / s >= size && hw / s >= size {
            s *= 2;
        }
    }
    s
}

impl Transcoding {
    /// The file name suffix identifying this transcoding.
    pub fn tag(&self) -> String {
        match self {
            Transcoding::None => ".img".into(),
            Transcoding::Compress { format, resolution, quality } => {
                let f = match format {
                    CompressFormat::Jpeg => "jpeg",
                    CompressFormat::Png => "png",
                };
                format!("_{resolution}x{quality}.{f}")
            }
            Transcoding::Revisioned { revision, inner } => format!("_{revision}{}", inner.tag()),
        }
    }

    /// Write `data`, transcoded, into `out`.
    pub fn transcode_into(&self, data: &[u8], out: &mut dyn Write) -> io::Result<()> {
        match self {
            Transcoding::None => out.write_all(data),
            Transcoding::Revisioned { inner, .. } => inner.transcode_into(data, out),
            Transcoding::Compress { format, resolution, quality } => {
                let img = image::load_from_memory(data)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                let s = in_sample_size(img.width(), img.height(), *resolution);
                let img = if s > 1 {
                    // BitmapFactory subsamples by `s`, rounding up.
                    let w = img.width().div_ceil(s).max(1);
                    let h = img.height().div_ceil(s).max(1);
                    img.resize_exact(w, h, image::imageops::FilterType::Triangle)
                } else {
                    img
                };
                let enc_err = |e: image::ImageError| io::Error::other(e);
                match format {
                    CompressFormat::Jpeg => {
                        let rgb = img.to_rgb8();
                        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(
                            &mut *out,
                            (*quality).clamp(1, 100),
                        );
                        enc.encode_image(&rgb).map_err(enc_err)
                    }
                    CompressFormat::Png => {
                        let enc = image::codecs::png::PngEncoder::new(&mut *out);
                        img.write_with_encoder(enc).map_err(enc_err)
                    }
                }
            }
        }
    }
}

fn stored_cover(name: &str, path: PathBuf) -> Cover {
    Cover::new(format!("{PREFIX}{name}"), CoverSource::File(path))
}

/// Resolves `mcs:` IDs against a [`CoverStorage`].
pub struct StoredCovers {
    storage: Arc<CoverStorage>,
}

impl StoredCovers {
    /// Create.
    pub fn new(storage: Arc<CoverStorage>) -> Self {
        StoredCovers { storage }
    }
}

impl Covers for StoredCovers {
    fn obtain(&self, id: &str) -> Option<Cover> {
        let name = id.strip_prefix(PREFIX)?;
        let path = self.storage.find(name)?;
        Some(stored_cover(name, path))
    }
}

/// Stores covers from `src` (usually [`super::embedded::EmbeddedCovers`]) as
/// `<src id><transcoding tag>` files.
pub struct MutableStoredCovers {
    src: Arc<dyn MutableCovers>,
    storage: Arc<CoverStorage>,
    transcoding: Transcoding,
    base: StoredCovers,
}

impl MutableStoredCovers {
    /// Create.
    pub fn new(src: Arc<dyn MutableCovers>, storage: Arc<CoverStorage>, transcoding: Transcoding) -> Self {
        MutableStoredCovers { src, base: StoredCovers::new(storage.clone()), storage, transcoding }
    }
}

impl Covers for MutableStoredCovers {
    fn obtain(&self, id: &str) -> Option<Cover> {
        self.base.obtain(id)
    }
}

impl MutableCovers for MutableStoredCovers {
    fn create(&self, file: &DeviceFile, metadata: &Metadata) -> Option<Cover> {
        let memory = self.src.create(file, metadata)?;
        let data = memory.read_all().ok()??;
        let name = format!("{}{}", memory.id(), self.transcoding.tag());
        let path = self.storage.write(&name, |out| self.transcoding.transcode_into(&data, out)).ok()?;
        Some(stored_cover(&name, path))
    }

    fn cleanup(&self, excluding: &[Cover]) -> io::Result<()> {
        self.src.cleanup(excluding)?;
        let used: HashSet<String> =
            excluding.iter().filter_map(|c| c.id().strip_prefix(PREFIX).map(str::to_owned)).collect();
        for name in self.storage.ls(&used)? {
            self.storage.rm(&name)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_sizes() {
        assert_eq!(in_sample_size(500, 500, 750), 1);
        assert_eq!(in_sample_size(1400, 1400, 1000), 1);
        assert_eq!(in_sample_size(3000, 3000, 750), 4);
        assert_eq!(in_sample_size(6000, 6000, 750), 8);
        assert_eq!(in_sample_size(6000, 1000, 750), 1);
    }

    #[test]
    fn tags() {
        assert_eq!(Transcoding::None.tag(), ".img");
        let c = Transcoding::Compress { format: CompressFormat::Jpeg, resolution: 750, quality: 85 };
        assert_eq!(c.tag(), "_750x85.jpeg");
        let u = crate::uid::Uuid::parse_java("0123abcd-0000-4000-8000-00000000beef").unwrap();
        let r = Transcoding::Revisioned { revision: u, inner: Box::new(c) };
        assert_eq!(r.tag(), "_0123abcd-0000-4000-8000-00000000beef_750x85.jpeg");
    }
}
