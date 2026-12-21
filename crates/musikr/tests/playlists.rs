//! Playlist storage, the one-time Room database migration and M3U import/export.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use musikr::cache::NoCache;
use musikr::covers::NullCovers;
use musikr::fs::std_fs::{StdFileOpener, StdFsExplorer, local_path, local_volume};
use musikr::playlist::m3u::ExportConfig;
use musikr::playlist::{FilePlaylistStore, PlaylistStore, external, legacy};
use musikr::uid::{Uid, UidItem};
use musikr::{CancelToken, Config, Interpretation, Library};
use support::{Kind, Tags, temp_dir, write_fixture};

fn room_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../legacy-sqlite/tests/fixtures").join(name)
}

fn room_song(i: u32) -> Uid {
    Uid::parse(&format!("uas{:08x}-0000-4000-8000-{:012x}", i, i)).unwrap()
}

fn check_migrated(list: &[musikr::playlist::StoredPlaylist]) {
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].uid.to_string(), "uap22222222-3333-4444-5555-666666666666");
    assert_eq!(list[0].name.len(), 5 + 6000);
    assert_eq!(list[0].songs, [room_song(5), room_song(6), room_song(5)]);
    assert_eq!(list[1].uid.to_string(), "uap11111111-2222-3333-4444-555555555555");
    assert_eq!(list[1].name, "Road Trip \u{2764} \u{65e5}\u{672c}");
    assert_eq!(list[1].songs.len(), 702);
    assert_eq!(list[1].songs[0], room_song(0));
    assert_eq!(list[1].songs[699], room_song(699));
    assert_eq!(list[1].songs[700], room_song(3));
    // Legacy-format song UIDs are carried over (parsed into the same UID value).
    assert_eq!(list[1].songs[701].to_string(), "uas0123abcd-0000-4000-8000-00000000beef");
}

#[test]
fn room_migration_runs_once() {
    for (name, wal) in [("plain", false), ("wal", true)] {
        let dir = temp_dir(&format!("migration-{name}"));
        let db = dir.join("user_music.db");
        fs::copy(room_fixture(if wal { "room_wal.db" } else { "room_plain.db" }), &db).unwrap();
        if wal {
            fs::copy(room_fixture("room_wal.db-wal"), dir.join("user_music.db-wal")).unwrap();
        }
        check_migrated(&legacy::read_room_playlists(&db).unwrap());

        let store = FilePlaylistStore::open_with_migration(&dir, Some(&db)).unwrap();
        check_migrated(&store.read().unwrap());
        let first = store.read().unwrap()[0].uid;
        store.delete(&first).unwrap();
        drop(store);

        // Reopening never re-imports, and edits persist.
        let store = FilePlaylistStore::open_with_migration(&dir, Some(&db)).unwrap();
        let list = store.read().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Road Trip \u{2764} \u{65e5}\u{672c}");
        // The legacy database is untouched.
        assert!(db.exists());
    }
}

#[test]
fn failed_room_import_is_retried_and_merged() {
    let dir = temp_dir("migration-retry");
    let db = dir.join("user_music.db");
    // First launch: the legacy database is unreadable. The caller falls back to a plain store,
    // and the user creates a playlist (which saves `playlists.bin`).
    fs::write(&db, b"not a database").unwrap();
    assert!(FilePlaylistStore::open_with_migration(&dir, Some(&db)).is_err());
    let fallback = FilePlaylistStore::in_dir(&dir);
    let mine = fallback.create("Made while the import was failing", &[]).unwrap();
    drop(fallback);
    assert!(dir.join("playlists.bin").exists());

    // Next launch: the database reads, so the import runs and merges with the new playlist.
    fs::copy(room_fixture("room_plain.db"), &db).unwrap();
    let store = FilePlaylistStore::open_with_migration(&dir, Some(&db)).unwrap();
    let list = store.read().unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].uid, mine);
    check_migrated(&list[1..]);

    // Merging is idempotent, and once it succeeded it is not repeated (deletions stick).
    store.merge(legacy::read_room_playlists(&db).unwrap()).unwrap();
    assert_eq!(store.read().unwrap().len(), 3);
    store.delete(&list[1].uid).unwrap();
    drop(store);
    let store = FilePlaylistStore::open_with_migration(&dir, Some(&db)).unwrap();
    assert_eq!(store.read().unwrap().len(), 2);
}

#[test]
fn no_legacy_database_means_empty_store() {
    let dir = temp_dir("migration-none");
    let store = FilePlaylistStore::open_with_migration(&dir, Some(&dir.join("user_music.db"))).unwrap();
    assert!(store.read().unwrap().is_empty());
    assert!(dir.join("playlists.bin").exists());
}

#[test]
fn file_store_persists_every_operation() {
    let dir = temp_dir("store");
    let store = FilePlaylistStore::in_dir(&dir);
    let a = Uid::hashed(UidItem::Song, |h| {
        h.str(Some("a"));
    });
    let b = Uid::hashed(UidItem::Song, |h| {
        h.str(Some("b"));
    });
    let p = store.create("First", &[a]).unwrap();
    let q = store.create("Second", &[]).unwrap();
    store.add(&p, &[b, a]).unwrap();
    store.rename(&q, "Zweite").unwrap();
    store.rewrite(&q, &[b]).unwrap();
    assert!(store.rename(&Uid::random(UidItem::Playlist), "x").is_err());

    let reopened = FilePlaylistStore::in_dir(&dir);
    let list = reopened.read().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!((list[0].uid, list[0].name.as_str(), list[0].songs.clone()), (p, "First", vec![a, b, a]));
    assert_eq!((list[1].uid, list[1].name.as_str(), list[1].songs.clone()), (q, "Zweite", vec![b]));
    reopened.delete(&p).unwrap();
    assert_eq!(FilePlaylistStore::in_dir(&dir).read().unwrap().len(), 1);

    // A corrupt store is an error, never silently emptied.
    fs::write(dir.join("playlists.bin"), b"garbage").unwrap();
    assert!(FilePlaylistStore::in_dir(&dir).read().is_err());
}

fn scan(music: &Path, data: &Path) -> Library {
    let config = Config {
        explorer: Arc::new(StdFsExplorer::explore(&[music.to_path_buf()], &[], false)),
        opener: Arc::new(StdFileOpener),
        cache: Arc::new(NoCache),
        covers: Arc::new(NullCovers::new(None)),
        playlists: Arc::new(FilePlaylistStore::in_dir(data)),
        interpretation: Interpretation::default(),
    };
    musikr::run(&config, |_| {}, &CancelToken::new()).unwrap().library
}

#[test]
fn m3u_export_import_round_trip() {
    let root = temp_dir("m3u");
    let music = root.join("Music");
    let data = root.join("data");
    fs::create_dir_all(music.join("Album A")).unwrap();
    fs::create_dir_all(music.join("Playlists")).unwrap();
    fs::create_dir_all(&data).unwrap();
    for (i, kind) in [Kind::Mp3, Kind::Flac, Kind::Opus].into_iter().enumerate() {
        let tags = Tags { title: format!("Song {i}"), mbid: None, cover: None, ..Default::default() };
        write_fixture(kind, &music.join(format!("Album A/{i}.{}", kind.ext())), &tags);
    }
    let lib = scan(&music, &data);
    assert_eq!(lib.songs().len(), 3);
    let mut ids: Vec<_> = (0..3).map(musikr::SongId).collect();
    ids.reverse();
    ids.push(ids[0]); // duplicates are kept
    let (lib, uid) = lib.create_playlist("Export Me", &ids).unwrap();
    let playlist = lib.find_playlist(&uid).unwrap().clone();

    let volumes = vec![local_volume()];
    for config in [
        ExportConfig { absolute: false, windows_paths: false },
        ExportConfig { absolute: false, windows_paths: true },
        ExportConfig { absolute: true, windows_paths: false },
    ] {
        let file = music.join("Playlists/out.m3u");
        let uri = file.to_string_lossy().into_owned();
        let path = local_path(&file);
        external::export(&StdFileOpener, &lib, &playlist, &uri, &path, config).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("#EXTM3U\n#EXTENC:UTF-8\n#PLAYLIST:Export Me\n"), "{text}");
        assert!(text.contains("#EXTART:Artist One\n#EXTART:Artist Two\n"), "{text}");
        assert!(text.contains("#EXTGEN:Rock\n"), "{text}");
        if !config.absolute {
            let sep = if config.windows_paths { "\\" } else { "/" };
            assert!(text.contains(&format!(".{sep}..{sep}Album A{sep}2.opus\n")), "{text}");
        }

        let imported = external::import(&StdFileOpener, &uri, &path, &volumes).unwrap().unwrap();
        assert_eq!(imported.name.as_deref(), Some("Export Me"));
        assert_eq!(imported.resolve(&lib), playlist.songs, "{config:?}\n{text}");
    }

    // Unnamed playlists are named after the file.
    let file = music.join("Playlists/road_trip-mix.m3u8");
    fs::write(&file, "Album A/0.mp3\r\n../Album A/1.flac\r\n").unwrap();
    let imported =
        external::import(&StdFileOpener, &file.to_string_lossy(), &local_path(&file), &volumes).unwrap().unwrap();
    assert_eq!(imported.name.as_deref(), Some("road trip mix"));
    let resolved = imported.resolve(&lib);
    assert_eq!(resolved.len(), 1, "only the relative entry exists");
    assert_eq!(lib.song(resolved[0]).name.raw(), Some("Song 1"));

    // Playlists survive a rescan through the store.
    let lib2 = scan(&music, &data);
    let p2 = lib2.find_playlist(&uid).unwrap();
    let names = |l: &Library, s: &[musikr::SongId]| -> Vec<String> {
        s.iter().map(|id| l.song(*id).name.raw().unwrap().to_owned()).collect()
    };
    assert_eq!(names(&lib2, &p2.songs), names(&lib, &playlist.songs));
}
