//! MediaStore exploration (`MediaStore.kt`, `MediaStorePathInterpreter.kt`).
//!
//! The platform implements [`MediaStoreProvider`] (one `ContentResolver.query` over
//! `MediaStore.Audio.Media.EXTERNAL_CONTENT_URI`) and a [`VolumeManager`]; this module builds
//! the selection exactly like the original and turns rows into [`DeviceFile`]s.

use std::io;
use std::sync::Arc;

use super::{AddedMs, Components, DeviceFile, ExploreSink, Explorer, Path, VolumeManager};

/// How file paths are read from MediaStore rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathMode {
    /// From the deprecated absolute `DATA` column. The original used this below Android 10 and
    /// on Huawei devices.
    Data,
    /// From `VOLUME_NAME` + `RELATIVE_PATH` + `DISPLAY_NAME` (Android 10+).
    Volume,
}

impl PathMode {
    /// The columns this mode needs, in addition to [`BASE_PROJECTION`].
    pub fn projection(self) -> &'static [&'static str] {
        match self {
            PathMode::Data => &["_display_name", "_data"],
            PathMode::Volume => &["_display_name", "volume_name", "relative_path"],
        }
    }
}

/// Columns every query needs: `_id`, `date_added`, `date_modified`, `_size`, `mime_type`.
pub const BASE_PROJECTION: &[&str] = &["_id", "date_added", "date_modified", "_size", "mime_type"];

/// One row of the audio query. Optional columns are `None` when not projected or NULL.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaStoreRow {
    /// `_ID`.
    pub id: i64,
    /// `DATE_ADDED`, in seconds.
    pub date_added_secs: i64,
    /// `DATE_MODIFIED`, in seconds.
    pub date_modified_secs: i64,
    /// `SIZE`.
    pub size: i64,
    /// `MIME_TYPE`.
    pub mime_type: Option<String>,
    /// `DISPLAY_NAME`.
    pub display_name: Option<String>,
    /// `DATA` (absolute path), in [`PathMode::Data`].
    pub data: Option<String>,
    /// `VOLUME_NAME`, in [`PathMode::Volume`].
    pub volume_name: Option<String>,
    /// `RELATIVE_PATH`, in [`PathMode::Volume`].
    pub relative_path: Option<String>,
}

/// Runs MediaStore queries; implemented by the platform.
pub trait MediaStoreProvider: Send + Sync {
    /// Which path columns to use on this device.
    fn path_mode(&self) -> PathMode;
    /// Query `MediaStore.Audio.Media.EXTERNAL_CONTENT_URI` with `projection`, `selection` and
    /// `args`, returning every row.
    fn query_audio(
        &self,
        projection: &[&str],
        selection: &str,
        args: &[String],
    ) -> io::Result<Vec<MediaStoreRow>>;
    /// The content URI of an audio row (`EXTERNAL_CONTENT_URI/<id>`).
    fn audio_uri(&self, id: i64) -> String {
        format!("content://media/external/audio/media/{id}")
    }
}

/// Include or exclude the filtered folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FilterMode {
    /// Only index the filtered folders.
    Include,
    /// Index everything except the filtered folders (the default).
    #[default]
    Exclude,
}

/// What to explore (`MediaStore.Query`).
#[derive(Clone, Debug)]
pub struct MediaStoreQuery {
    /// Include or exclude mode.
    pub mode: FilterMode,
    /// The filtered folders.
    pub filtered: Vec<Path>,
    /// Whether to restrict to `IS_MUSIC=1`.
    pub exclude_non_music: bool,
}

/// A SQL selection with arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    /// The template with `?` placeholders.
    pub template: String,
    /// The arguments.
    pub args: Vec<String>,
}

/// Build the path selector for folders (`MediaStorePathInterpreter.Factory.createSelector`).
pub fn create_selector(mode: PathMode, paths: &[Path]) -> Option<Selector> {
    let mut args = Vec::new();
    let mut template = String::new();
    for path in paths {
        match mode {
            PathMode::Data => {
                let Some(volume) = &path.volume.components else { continue };
                template += if args.is_empty() { "_data LIKE ?" } else { " OR _data LIKE ?" };
                args.push(format!("/{volume}/{}%", path.components));
            }
            PathMode::Volume => {
                template += if args.is_empty() {
                    "(volume_name LIKE ? AND relative_path LIKE ?)"
                } else {
                    " OR (volume_name LIKE ? AND relative_path LIKE ?)"
                };
                args.push(path.volume.media_store_name.clone()?);
                args.push(format!("{}%", path.components));
            }
        }
    }
    if template.is_empty() { None } else { Some(Selector { template, args }) }
}

/// Build the full selection for a query.
pub fn build_selection(mode: PathMode, query: &MediaStoreQuery) -> Selector {
    let mut template = String::from("NOT _size=0");
    let mut args = Vec::new();
    if query.exclude_non_music {
        template += " AND is_music=1";
    }
    if let Some(sel) = create_selector(mode, &query.filtered) {
        match query.mode {
            FilterMode::Include => template += &format!(" AND ({})", sel.template),
            FilterMode::Exclude => template += &format!(" AND NOT ({})", sel.template),
        }
        args.extend(sel.args);
    }
    Selector { template, args }
}

/// Extract the path of a row (`MediaStorePathInterpreter.extract`).
pub fn extract_path(mode: PathMode, volumes: &[Arc<super::Volume>], row: &MediaStoreRow) -> Option<Path> {
    match mode {
        PathMode::Data => {
            let data = Components::parse_unix(row.data.as_deref()?);
            for volume in volumes {
                let Some(vp) = &volume.components else { continue };
                if vp.contains(&data) {
                    return Some(Path::new(volume.clone(), data.depth(vp.len())));
                }
            }
            None
        }
        PathMode::Volume => {
            let volume_name = row.volume_name.as_deref()?;
            let volume = volumes.iter().find(|v| v.media_store_name.as_deref() == Some(volume_name))?;
            let components = Components::parse_unix(row.relative_path.as_deref().unwrap_or(""))
                .child(row.display_name.as_deref().unwrap_or(""));
            Some(Path::new(volume.clone(), components))
        }
    }
}

/// Explores the MediaStore audio table.
pub struct MediaStoreExplorer<P: MediaStoreProvider> {
    provider: P,
    volumes: Arc<dyn VolumeManager>,
    query: MediaStoreQuery,
}

impl<P: MediaStoreProvider> MediaStoreExplorer<P> {
    /// Create an explorer.
    pub fn new(provider: P, volumes: Arc<dyn VolumeManager>, query: MediaStoreQuery) -> Self {
        MediaStoreExplorer { provider, volumes, query }
    }
}

impl<P: MediaStoreProvider> Explorer for MediaStoreExplorer<P> {
    fn explore(&self, sink: &dyn ExploreSink) -> io::Result<()> {
        let mode = self.provider.path_mode();
        let selection = build_selection(mode, &self.query);
        let mut projection: Vec<&str> = BASE_PROJECTION.to_vec();
        projection.extend_from_slice(mode.projection());
        let rows = self.provider.query_audio(&projection, &selection.template, &selection.args)?;
        let volumes = self.volumes.volumes();
        for row in rows {
            if sink.is_cancelled() {
                break;
            }
            let Some(path) = extract_path(mode, &volumes, &row) else { continue };
            sink.file(DeviceFile {
                uri: self.provider.audio_uri(row.id),
                path,
                added_ms: AddedMs::Known(row.date_added_secs * 1000),
                modified_ms: row.date_modified_secs * 1000,
                mime_type: row.mime_type.unwrap_or_else(|| "audio/*".to_owned()),
                size: row.size,
                parent: None,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{Volume, VolumeKind};

    fn internal() -> Arc<Volume> {
        Arc::new(Volume {
            kind: VolumeKind::Internal,
            media_store_name: Some("external_primary".into()),
            components: Some(Components::parse_unix("/storage/emulated/0")),
            description: "Internal".into(),
        })
    }

    #[test]
    fn selectors() {
        let v = internal();
        let paths = vec![
            Path::new(v.clone(), Components::parse_unix("Music")),
            Path::new(v.clone(), Components::parse_unix("Podcasts/x")),
        ];
        let s = create_selector(PathMode::Data, &paths).unwrap();
        assert_eq!(s.template, "_data LIKE ? OR _data LIKE ?");
        assert_eq!(s.args, ["/storage/emulated/0/Music%", "/storage/emulated/0/Podcasts/x%"]);
        let s = create_selector(PathMode::Volume, &paths).unwrap();
        assert_eq!(s.template, "(volume_name LIKE ? AND relative_path LIKE ?) OR (volume_name LIKE ? AND relative_path LIKE ?)");
        assert_eq!(s.args, ["external_primary", "Music%", "external_primary", "Podcasts/x%"]);
        let q = MediaStoreQuery { mode: FilterMode::Exclude, filtered: paths, exclude_non_music: true };
        let sel = build_selection(PathMode::Volume, &q);
        assert!(sel.template.starts_with("NOT _size=0 AND is_music=1 AND NOT ((volume_name"));
        let q = MediaStoreQuery { mode: FilterMode::Include, filtered: vec![], exclude_non_music: false };
        assert_eq!(build_selection(PathMode::Data, &q).template, "NOT _size=0");
    }

    #[test]
    fn path_extraction() {
        let vols = vec![internal()];
        let row = MediaStoreRow { data: Some("/storage/emulated/0/Music/a.mp3".into()), ..Default::default() };
        let p = extract_path(PathMode::Data, &vols, &row).unwrap();
        assert_eq!(p.components.unix_string(), "Music/a.mp3");
        let row = MediaStoreRow {
            volume_name: Some("external_primary".into()),
            relative_path: Some("Music/Album/".into()),
            display_name: Some("b.flac".into()),
            ..Default::default()
        };
        let p = extract_path(PathMode::Volume, &vols, &row).unwrap();
        assert_eq!(p.components.unix_string(), "Music/Album/b.flac");
        let row = MediaStoreRow { volume_name: Some("other".into()), ..Default::default() };
        assert!(extract_path(PathMode::Volume, &vols, &row).is_none());
    }
}
