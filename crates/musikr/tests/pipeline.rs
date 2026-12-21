//! End-to-end scans of a real directory tree with the `std::fs` platform implementation:
//! exploration, extraction, cache hits/invalidation/cleanup, covers, progress, cancellation.

mod support;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use musikr::cache::{Cache, CacheResult, FileCache, MutableCache};
use musikr::covers::settings::{CoverMode, covers_dir, mutable_covers};
use musikr::fs::std_fs::{StdFileOpener, StdFsExplorer, local_path};
use musikr::fs::{FileOpener, ReadSeek};
use musikr::playlist::FilePlaylistStore;
use musikr::uid::Uuid;
use musikr::{CancelToken, Config, IndexingProgress, Interpretation, Library, ScanError};
use support::{Kind, Tags, png, temp_dir, write_fixture};

/// Counts opens of audio files (cover/folder probing excluded).
struct CountingOpener {
    audio_opens: AtomicUsize,
}

impl FileOpener for CountingOpener {
    fn open(&self, uri: &str) -> io::Result<Box<dyn ReadSeek>> {
        if [".mp3", ".flac", ".ogg"].iter().any(|e| uri.ends_with(e)) {
            self.audio_opens.fetch_add(1, Ordering::SeqCst);
        }
        StdFileOpener.open(uri)
    }
}

struct Env {
    music: PathBuf,
    data: PathBuf,
    opener: Arc<CountingOpener>,
}

impl Env {
    fn config(&self) -> (Config, Arc<FileCache>) {
        let cache = Arc::new(FileCache::in_dir(&self.data));
        let opener: Arc<dyn FileOpener> = self.opener.clone();
        let config = Config {
            explorer: Arc::new(StdFsExplorer::explore(std::slice::from_ref(&self.music), &[], false)),
            opener: opener.clone(),
            cache: cache.clone(),
            covers: mutable_covers(CoverMode::Balanced, Uuid { msb: 1, lsb: 2 }, &covers_dir(&self.data), opener)
                .unwrap(),
            playlists: Arc::new(FilePlaylistStore::in_dir(&self.data)),
            interpretation: Interpretation::default(),
        };
        (config, cache)
    }

    fn scan(&self) -> (Library, Vec<IndexingProgress>, musikr::LibraryResult, Arc<FileCache>) {
        let (config, cache) = self.config();
        self.opener.audio_opens.store(0, Ordering::SeqCst);
        let mut progress = Vec::new();
        let result = musikr::run(&config, |p| progress.push(p), &CancelToken::new()).unwrap();
        (result.library.clone(), progress, result, cache)
    }

    fn opens(&self) -> usize {
        self.opener.audio_opens.load(Ordering::SeqCst)
    }
}

fn tags(title: &str, album: &str, cover: Option<Vec<u8>>) -> Tags {
    Tags {
        title: title.into(),
        album: album.into(),
        artists: vec!["Band".into()],
        album_artist: None,
        mbid: None,
        cover,
        ..Default::default()
    }
}

fn setup(name: &str) -> Env {
    let root = temp_dir(name);
    let music = root.join("Music");
    let data = root.join("data");
    fs::create_dir_all(music.join("AlbumX")).unwrap();
    fs::create_dir_all(music.join("AlbumY")).unwrap();
    fs::create_dir_all(music.join(".hidden")).unwrap();
    fs::create_dir_all(&data).unwrap();
    write_fixture(Kind::Mp3, &music.join("AlbumX/01.mp3"), &tags("X1", "AlbumX", None));
    write_fixture(Kind::Flac, &music.join("AlbumX/02.flac"), &tags("X2", "AlbumX", None));
    fs::write(music.join("AlbumX/cover.png"), png([0, 0, 255], 4)).unwrap();
    write_fixture(Kind::Vorbis, &music.join("AlbumY/y.ogg"), &tags("Y", "AlbumY", Some(png([0, 255, 0], 1600))));
    write_fixture(Kind::Mp3, &music.join(".hidden/h.mp3"), &tags("Hidden", "H", None));
    fs::write(music.join("notes.txt"), b"not music").unwrap();
    fs::write(music.join("list.m3u"), b"#EXTM3U\nAlbumX/01.mp3\n").unwrap();
    Env { music, data, opener: Arc::new(CountingOpener { audio_opens: AtomicUsize::new(0) }) }
}

fn titles(lib: &Library) -> Vec<String> {
    let mut t: Vec<String> = lib.songs().iter().map(|s| s.name.raw().unwrap().to_owned()).collect();
    t.sort();
    t
}

fn stored_covers(data: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(covers_dir(data))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn scan_cache_and_covers() {
    let env = setup("pipeline");

    // First scan: everything is extracted.
    let (lib, progress, result, cache) = env.scan();
    assert_eq!(titles(&lib), ["X1", "X2", "Y"]);
    assert_eq!(env.opens(), 3);
    assert_eq!(lib.albums().len(), 2);
    assert_eq!(lib.artists().len(), 1);
    assert_eq!(progress.first(), Some(&IndexingProgress::Songs { loaded: 0, explored: 0 }));
    assert_eq!(progress.last(), Some(&IndexingProgress::Indeterminate));
    let IndexingProgress::Songs { loaded, explored } = progress[progress.len() - 2] else { panic!() };
    assert_eq!(loaded, explored);
    assert_eq!(explored, 6, "3 songs, cover.png, notes.txt, list.m3u (.hidden is skipped)");
    result.cleanup().unwrap();
    assert_eq!(cache.len(), 3);

    // Covers: folder cover for AlbumX, stored (transcoded) embedded cover for AlbumY.
    let x1 = lib.songs().iter().find(|s| s.name.raw() == Some("X1")).unwrap();
    let x_cover = x1.cover.as_ref().expect("folder cover");
    assert!(x_cover.id().starts_with("mcf:"), "{}", x_cover.id());
    assert_eq!(x_cover.read_all().unwrap().unwrap(), png([0, 0, 255], 4));
    let y = lib.songs().iter().find(|s| s.name.raw() == Some("Y")).unwrap();
    let y_cover = y.cover.as_ref().expect("embedded cover");
    assert!(y_cover.id().starts_with("mcs:"), "{}", y_cover.id());
    let stored = y_cover.read_all().unwrap().unwrap();
    let decoded = image::load_from_memory(&stored).unwrap();
    assert_eq!(image::guess_format(&stored).unwrap(), image::ImageFormat::Jpeg);
    assert_eq!(decoded.width(), 800, "1600px cover subsampled by 2 for the 750px Balanced mode");
    assert_eq!(stored_covers(&env.data).len(), 1);
    let album_x = lib.album(x1.album);
    assert_eq!(album_x.covers.first().map(|c| c.id()), Some(x_cover.id()));

    // Second scan: the persisted cache answers everything; nothing changes.
    let (lib2, _, _, _) = env.scan();
    assert_eq!(env.opens(), 0, "cache hits must not reopen files");
    assert!(!lib2.device_music_changed(&lib));
    let y2 = lib2.songs().iter().find(|s| s.name.raw() == Some("Y")).unwrap();
    assert_eq!(y2.uid, y.uid);
    assert_eq!(y2.cover.as_ref().map(|c| c.id()), Some(y_cover.id()));

    // Modify one file: only it is re-extracted.
    let x1_path = env.music.join("AlbumX/01.mp3");
    write_fixture(Kind::Mp3, &x1_path, &tags("X1 (Remaster)", "AlbumX", None));
    let f = fs::OpenOptions::new().write(true).open(&x1_path).unwrap();
    f.set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
    drop(f);
    let (lib3, _, _, _) = env.scan();
    assert_eq!(env.opens(), 1);
    assert_eq!(titles(&lib3), ["X1 (Remaster)", "X2", "Y"]);
    assert!(lib3.device_music_changed(&lib2));

    // Delete the song with the stored cover: the cache entry and the cover file go away.
    fs::remove_file(env.music.join("AlbumY/y.ogg")).unwrap();
    let (lib4, _, result4, cache4) = env.scan();
    assert_eq!(titles(&lib4), ["X1 (Remaster)", "X2"]);
    assert_eq!(lib4.albums().len(), 1);
    result4.cleanup().unwrap();
    assert!(stored_covers(&env.data).is_empty());
    assert_eq!(cache4.len(), 2);
    let fresh = FileCache::in_dir(&env.data);
    assert_eq!(fresh.len(), 2, "cache cleanup is persisted");
    let _ = fresh.flush();
}

#[test]
fn cache_invalidation_by_modified_time() {
    let env = setup("cache-invalidation");
    let (lib, _, _, cache) = env.scan();
    drop(cache);
    let cache = FileCache::in_dir(&env.data);
    // Rebuild the device file as the explorer saw it.
    let song = lib.songs().iter().find(|s| s.name.raw() == Some("X2")).unwrap();
    let path = env.music.join("AlbumX/02.flac");
    assert_eq!(song.path, local_path(&path));
    let file = musikr::fs::DeviceFile {
        uri: song.uri.clone(),
        path: song.path.clone(),
        added_ms: musikr::fs::AddedMs::Unknown,
        modified_ms: song.modified_ms,
        mime_type: "audio/flac".into(),
        size: song.size,
        parent: None,
    };
    let mut newer = file.clone();
    newer.modified_ms += 1;
    match cache.read(file) {
        CacheResult::Hit(c) => assert_eq!(c.audio.unwrap().tags.name.as_deref(), Some("X2")),
        _ => panic!("expected a hit"),
    }
    assert!(matches!(cache.read(newer), CacheResult::Stale { .. }));
}

#[test]
fn cancelled_scan_and_missing_root() {
    let env = setup("cancel");
    let (config, _) = env.config();
    let token = CancelToken::new();
    token.cancel();
    assert!(matches!(musikr::run(&config, |_| {}, &token), Err(ScanError::Cancelled)));

    let mut bad = config.clone();
    bad.explorer = Arc::new(StdFsExplorer::explore(&[env.music.join("does-not-exist")], &[], false));
    assert!(matches!(musikr::run(&bad, |_| {}, &CancelToken::new()), Err(ScanError::Io(_))));
}

#[test]
fn covers_off_and_hidden_files() {
    let env = setup("covers-off");
    let (mut config, _) = env.config();
    config.covers =
        mutable_covers(CoverMode::Off, Uuid { msb: 0, lsb: 0 }, &covers_dir(&env.data), config.opener.clone()).unwrap();
    config.explorer = Arc::new(StdFsExplorer::explore(std::slice::from_ref(&env.music), &[], true));
    let result = musikr::run(&config, |_| {}, &CancelToken::new()).unwrap();
    assert_eq!(titles(&result.library), ["Hidden", "X1", "X2", "Y"]);
    // Like the original's NullCovers, every song gets the data-less "null" cover.
    for song in result.library.songs() {
        let cover = song.cover.as_ref().unwrap();
        assert_eq!(cover.id(), "null");
        assert!(cover.read_all().unwrap().is_none());
    }
    assert!(stored_covers(&env.data).is_empty());
}
