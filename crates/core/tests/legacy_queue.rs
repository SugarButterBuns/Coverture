//! Importing the queue saved by the Kotlin app after updating from 1.0.

mod support;

use std::fs;
use std::path::Path;
use std::time::Duration;

use coverture_core::legacy_queue::{LEGACY_IMPORTED_MARKER, read_room_state};
use coverture_core::player::ParentRef;
use coverture_core::runtime::{AppRuntime, LaunchAction};
use playback::{PersistenceRepository, RepeatMode, ShuffleMode};
use support::*;

const T: Duration = Duration::from_secs(10);
const DB: &str = "playback_persistence.db";

/// Put the 1.0 database where the Kotlin app kept it.
fn install_legacy_db(env: &Env) {
    let dir = env.data.join("databases");
    fs::create_dir_all(&dir).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for name in [DB.to_owned(), format!("{DB}-wal")] {
        fs::copy(fixtures.join(&name), dir.join(&name)).unwrap();
    }
}

fn queue_titles(rt: &AppRuntime) -> Vec<String> {
    rt.playback().queue().iter().map(|t| t.song().name.raw().unwrap().to_owned()).collect()
}

fn current_title(rt: &AppRuntime) -> Option<String> {
    rt.playback().current_song().map(|t| t.song().name.raw().unwrap().to_owned())
}

#[test]
fn restores_the_queue_of_1_0() {
    let env = Env::new("legacy-queue");
    install_legacy_db(&env);
    let (rt, _p) = env.started();
    rt.launch(LaunchAction::None);
    wait_until("restored", T, || current_title(&rt).as_deref() == Some("Track 2"));
    // Play order, without the song that no longer exists.
    assert_eq!(queue_titles(&rt), ["Track 10", "Intro", "Track 2"]);
    assert_eq!(rt.playback().index(), Some(2));
    assert_eq!(rt.playback().repeat_mode(), RepeatMode::All);
    assert_eq!(rt.playback().progression().elapsed_position_ms(), 2500);
    assert!(!rt.playback().progression().is_playing, "restoring must not start playback");
    let lib = rt.library().unwrap();
    let parent = rt.playback().parent().and_then(|p| ParentRef::from_parent(&p, &lib));
    assert_eq!(parent, Some(ParentRef::Album(album(&lib, "An Awesome Wave"))));
    rt.shutdown();
}

#[test]
fn keeps_a_newer_queue_and_imports_only_once() {
    let env = Env::new("legacy-queue-newer");
    // 2.0 already played something before this importer existed.
    let (rt, _p) = env.started();
    rt.launch(LaunchAction::None);
    let lib = rt.library().unwrap();
    let abbey = lib.album(album(&lib, "Abbey Road")).uid;
    coverture_core::vm::PlaybackViewModel::new(&rt).play_parent(&abbey, ShuffleMode::Off);
    wait_until("playing", T, || current_title(&rt).is_some());
    rt.shutdown();
    drop(rt);

    install_legacy_db(&env);
    let files = env.data.join("files");
    let repo = PersistenceRepository::new(&files);
    let saved = repo.read_raw().unwrap().expect("2.0 saved its queue");
    drop(env.runtime());
    assert_eq!(repo.read_raw().unwrap().as_ref(), Some(&saved));
    assert!(files.join(LEGACY_IMPORTED_MARKER).exists());

    // Once the queue was emptied, the old one must not come back.
    repo.write_raw(None).unwrap();
    drop(env.runtime());
    assert_eq!(repo.read_raw().unwrap(), None);
}

#[test]
fn an_unreadable_database_does_not_stop_the_app() {
    let env = Env::new("legacy-queue-corrupt");
    let dir = env.data.join("databases");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(DB), b"not a database").unwrap();
    let (rt, _p) = env.started();
    rt.launch(LaunchAction::None);
    let files = env.data.join("files");
    assert!(!files.join(LEGACY_IMPORTED_MARKER).exists(), "retried on the next launch");
    assert_eq!(PersistenceRepository::new(&files).read_raw().unwrap(), None);
    rt.shutdown();
}

#[test]
fn reads_the_save_that_is_only_in_the_wal() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let state = read_room_state(&fixtures.join(DB)).unwrap().unwrap();
    assert_eq!((state.index, state.position_ms), (3, 2500));
    assert_eq!(state.shuffled_mapping, [3, 0, 2, 1]);
    assert_eq!(state.heap.len(), 4, "missing songs keep their place so the mapping stays right");
    assert_eq!(state.heap[1], state.song_uid, "the older UID form is converted");

    // Without the WAL, the older save is what is left.
    let dir = temp_dir("legacy-queue-no-wal");
    fs::copy(fixtures.join(DB), dir.join(DB)).unwrap();
    let state = read_room_state(&dir.join(DB)).unwrap().unwrap();
    assert_eq!((state.heap.len(), state.repeat_mode), (1, RepeatMode::None));
}
