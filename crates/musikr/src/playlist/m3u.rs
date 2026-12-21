//! M3U reading and writing (`M3U.kt`).

use std::io::{self, BufRead, Write};

use crate::fs::{Components, Path, Volume};
use crate::model::{Library, Playlist};
use crate::util::correct_whitespace;
use std::sync::Arc;

/// The M3U MIME type.
pub const MIME_TYPE: &str = "audio/x-mpegurl";

/// The candidate paths of one playlist entry, most likely first.
pub type PossiblePaths = Vec<Path>;

/// A playlist read from an M3U file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedPlaylist {
    /// The `#PLAYLIST:` name, if any.
    pub name: Option<String>,
    /// One entry per song.
    pub paths: Vec<PossiblePaths>,
}

impl ImportedPlaylist {
    /// Resolve the entries against a library: for each entry, the first candidate path that is a
    /// song in the library (unresolvable entries are dropped).
    pub fn resolve(&self, library: &Library) -> Vec<crate::model::SongId> {
        self.paths
            .iter()
            .filter_map(|candidates| candidates.iter().find_map(|p| library.find_song_by_path(p)))
            .collect()
    }
}

/// Export options (`ExportConfig`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ExportConfig {
    /// Write absolute paths instead of paths relative to the M3U file.
    pub absolute: bool,
    /// Use `\` separators (and a `C:` prefix for absolute paths).
    pub windows_paths: bool,
}

struct InterpretedPath {
    components: Components,
    likely_absolute: bool,
}

fn is_windows_volume_prefix(path: &str) -> bool {
    // ^[A-Za-z]:\\.*  (matched against the whole line, which has no line terminators)
    let b = path.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
}

fn interpret_path(path: &str) -> Vec<InterpretedPath> {
    let ip = |components, likely_absolute| InterpretedPath { components, likely_absolute };
    if path.starts_with('/') {
        vec![ip(Components::parse_unix(path), true)]
    } else if path.starts_with("./") {
        vec![ip(Components::parse_unix(path), false)]
    } else if is_windows_volume_prefix(path) {
        vec![ip(Components::parse_windows(&path[2..]), true)]
    } else if path.starts_with('\\') {
        vec![ip(Components::parse_windows(path), true)]
    } else if path.starts_with(".\\") {
        vec![ip(Components::parse_windows(path), false)]
    } else {
        vec![ip(Components::parse_unix(path), false), ip(Components::parse_windows(path), true)]
    }
}

fn absolute_to(components: &Components, working: &Components) -> Components {
    let mut out = working.clone();
    for c in components.parts() {
        match c.as_str() {
            ".." => out = out.parent(),
            "." => {}
            other => out = out.child(other),
        }
    }
    out
}

fn relative_to(components: &Components, working: &Components) -> Components {
    let a = components.parts();
    let w = working.parts();
    let mut common = 0;
    while common < a.len() && common < w.len() && a[common] == w[common] {
        common += 1;
    }
    let mut rel = Components::parse_unix(".");
    if common == a.len() && common == w.len() {
        // Same path; shouldn't happen.
    } else if common == a.len() {
        for _ in 0..w.len() - common {
            rel = rel.child("..");
        }
    } else if common == w.len() {
        rel = rel.child_components(&components.depth(common));
    } else {
        for _ in 0..w.len() - common {
            rel = rel.child("..");
        }
        rel = rel.child_components(&components.depth(common));
    }
    rel
}

fn expand(path: &InterpretedPath, working: &Path, volumes: &[Arc<Volume>]) -> Vec<Path> {
    let absolute = Path::new(working.volume.clone(), path.components.clone());
    let relative = Path::new(working.volume.clone(), absolute_to(&path.components, &working.components));
    let volume_match = volumes
        .iter()
        .find(|v| v.components.as_ref().is_some_and(|c| c.contains(&path.components)))
        .map(|v| Path::new(v.clone(), v.components.as_ref().unwrap().containing(&path.components)));
    let mut out = Vec::with_capacity(3);
    if path.likely_absolute {
        out.extend(volume_match);
        out.push(absolute);
        out.push(relative);
    } else {
        out.push(relative);
        out.extend(volume_match);
        out.push(absolute);
    }
    out
}

/// Read an M3U playlist. `working_directory` is the directory containing the file (relative
/// entries are resolved against it); `volumes` are the device volumes (absolute entries that fall
/// inside one are mapped onto it). Returns `None` if no entries were found.
pub fn read(
    reader: impl BufRead,
    working_directory: &Path,
    volumes: &[Arc<Volume>],
) -> io::Result<Option<ImportedPlaylist>> {
    let mut name = None;
    let mut paths = Vec::new();
    for line in read_lines(reader)? {
        let Some(line) = correct_whitespace(&line) else { continue };
        if line.starts_with('#') {
            let (key, value) = match line.split_once(':') {
                Some((k, v)) => (k, Some(v)),
                None => (line.as_str(), None),
            };
            if key == "#PLAYLIST" {
                name = value.and_then(correct_whitespace);
            }
            continue;
        }
        let possibilities: Vec<Path> =
            interpret_path(&line).iter().flat_map(|ip| expand(ip, working_directory, volumes)).collect();
        paths.push(possibilities);
    }
    Ok(if paths.is_empty() { None } else { Some(ImportedPlaylist { name, paths }) })
}

/// `BufferedReader.readLine` semantics: lines end at `\n`, `\r` or `\r\n`. Input is decoded as
/// UTF-8 (lossily).
fn read_lines(mut reader: impl BufRead) -> io::Result<Vec<String>> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => lines.push(std::mem::take(&mut cur)),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut cur));
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    Ok(lines)
}

/// Write a playlist as extended M3U. `working_directory` is the M3U file's directory (or the
/// volume root for absolute exports, see [`super::external::export`]).
pub fn write(
    library: &Library,
    playlist: &Playlist,
    out: impl Write,
    working_directory: &Path,
    config: ExportConfig,
) -> io::Result<()> {
    // Each line is several small writes; `out` is usually an unbuffered file or SAF stream.
    let mut out = io::BufWriter::new(out);
    let mut line = |s: &str| -> io::Result<()> {
        out.write_all(s.as_bytes())?;
        out.write_all(b"\n")
    };
    line("#EXTM3U")?;
    line("#EXTENC:UTF-8")?;
    line(&format!("#PLAYLIST:{}", playlist.name.raw().unwrap_or("")))?;
    for &id in &playlist.songs {
        let song = library.song(id);
        line(&format!("#EXTINF:{},{}", song.duration_ms, song.name.raw().unwrap_or("")))?;
        if let Some(album) = library.album(song.album).name.raw() {
            line(&format!("#EXTALB:{album}"))?;
        }
        for &a in &song.artists {
            if let Some(n) = library.artist(a).name.raw() {
                line(&format!("#EXTART:{n}"))?;
            }
        }
        for &g in &song.genres {
            if let Some(n) = library.genre(g).name.raw() {
                line(&format!("#EXTGEN:{n}"))?;
            }
        }
        let path = &song.path;
        let formatted = if config.absolute {
            if config.windows_paths {
                // Assumes the C volume; the doubled backslash is what the original wrote.
                let vol = path
                    .volume
                    .components
                    .as_ref()
                    .filter(|c| !c.is_empty())
                    .map(|c| format!("{}\\", c.windows_string()))
                    .unwrap_or_default();
                format!("C:\\\\{vol}{}", path.components.windows_string())
            } else {
                // (An empty volume prefix, i.e. the desktop root volume, is skipped to avoid `//`.)
                let vol = path
                    .volume
                    .components
                    .as_ref()
                    .filter(|c| !c.is_empty())
                    .map(|c| format!("{}/", c.unix_string()))
                    .unwrap_or_default();
                format!("/{vol}{}", path.components.unix_string())
            }
        } else {
            let rel = relative_to(&path.components, &working_directory.components);
            if config.windows_paths { rel.windows_string() } else { rel.unix_string() }
        };
        line(&formatted)?;
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::VolumeKind;

    fn vol() -> Arc<Volume> {
        Arc::new(Volume {
            kind: VolumeKind::Internal,
            media_store_name: Some("external_primary".into()),
            components: Some(Components::parse_unix("/storage/emulated/0")),
            description: "Internal".into(),
        })
    }

    fn p(v: &Arc<Volume>, s: &str) -> Path {
        Path::new(v.clone(), Components::parse_unix(s))
    }

    #[test]
    fn relative_paths() {
        let c = |s| Components::parse_unix(s);
        assert_eq!(relative_to(&c("Music/A/x.mp3"), &c("Music/A")).unix_string(), "./x.mp3");
        assert_eq!(relative_to(&c("Music/B/x.mp3"), &c("Music/A")).unix_string(), "./../B/x.mp3");
        assert_eq!(relative_to(&c("Music"), &c("Music/A/B")).unix_string(), "./../..");
        assert_eq!(relative_to(&c("x.mp3"), &c("Playlists")).unix_string(), "./../x.mp3");
        assert_eq!(absolute_to(&c("./../B/x.mp3"), &c("Music/A")).unix_string(), "Music/B/x.mp3");
    }

    #[test]
    fn reading() {
        let v = vol();
        let wd = p(&v, "Music/Playlists");
        let text = "#EXTM3U\r\n#PLAYLIST: My List \r\n#EXTINF:1,x\n../A/one.mp3\n\n/storage/emulated/0/Music/two.flac\nC:\\Users\\me\\three.mp3\n./four.ogg";
        let pl = read(text.as_bytes(), &wd, std::slice::from_ref(&v)).unwrap().unwrap();
        assert_eq!(pl.name.as_deref(), Some("My List"));
        assert_eq!(pl.paths.len(), 4);
        // bare relative: unix relative first, then (no volume match), then absolute; then the
        // windows interpretation (absolute-likely)
        assert_eq!(pl.paths[0][0], p(&v, "Music/A/one.mp3"));
        assert_eq!(pl.paths[0][1], p(&v, "../A/one.mp3"));
        // absolute unix inside the volume: volume match first
        assert_eq!(pl.paths[1][0], p(&v, "Music/two.flac"));
        assert_eq!(pl.paths[1][1], p(&v, "storage/emulated/0/Music/two.flac"));
        // windows absolute: drive stripped
        assert_eq!(pl.paths[2][0], p(&v, "Users/me/three.mp3"));
        assert_eq!(pl.paths[3][0], p(&v, "Music/Playlists/four.ogg"));
        assert!(read("#EXTM3U\n# nothing".as_bytes(), &wd, &[]).unwrap().is_none());
    }
}
