//! Persistence: file format round-trip, manager save/restore, missing-song correction, deferred
//! restore, save debouncing, session end, and the service helpers.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use playback::service::{PlaybackService, StartReason};
use playback::*;

const T: Duration = Duration::from_secs(5);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("coverture-playback-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn manager(
    tracks: &[Arc<TestTrack>],
    dir: &Path,
    save_delay: Duration,
) -> (PlaybackStateManager<TestTrack>, Arc<TestHost>) {
    let host = TestHost::new(tracks.to_vec());
    let m = PlaybackStateManager::new(
        Box::new(NullSink::realtime(1.0, Duration::from_millis(50))),
        host.clone(),
        PlaybackConfig {
            data_dir: Some(dir.to_path_buf()),
            shuffle_seed: Some(9),
            save_delay,
            ..Default::default()
        },
    );
    (m, host)
}

#[test]
fn raw_state_text_round_trip() {
    let raw = RawSavedState {
        index: 2,
        position_ms: 61_234,
        repeat_mode: RepeatMode::Track,
        song_uid: "org.oxycblt.auxio:10000-abcd".into(),
        parent_uid: Some("org.oxycblt.auxio:10001-ef\\01\nx".into()),
        heap: vec!["a".into(), "b\r\n\\".into(), "org.oxycblt.auxio:10000-abcd".into(), String::new()],
        shuffled_mapping: vec![3, 0, 2, 1],
    };
    let text = raw.to_text();
    assert_eq!(RawSavedState::from_text(&text), Some(raw.clone()));
    let no_parent = RawSavedState { parent_uid: None, shuffled_mapping: vec![], ..raw };
    assert_eq!(RawSavedState::from_text(&no_parent.to_text()), Some(no_parent));
    assert_eq!(RawSavedState::from_text("nonsense"), None);
    assert_eq!(RawSavedState::from_text(&text.replace("heap=4", "heap=9")), None);
}

#[test]
fn repository_write_read_delete() {
    let dir = temp_dir("repo");
    let repo = PersistenceRepository::new(&dir);
    assert_eq!(repo.read_raw().unwrap(), None);
    let raw = RawSavedState {
        index: 0,
        position_ms: 5,
        repeat_mode: RepeatMode::None,
        song_uid: "x".into(),
        parent_uid: None,
        heap: vec!["x".into()],
        shuffled_mapping: vec![],
    };
    repo.write_raw(Some(&raw)).unwrap();
    assert_eq!(repo.read_raw().unwrap(), Some(raw));
    repo.write_raw(None).unwrap();
    assert_eq!(repo.read_raw().unwrap(), None);
    assert!(!repo.path().exists());
}

#[test]
fn save_and_restore_round_trip_shuffled() {
    let dir = temp_dir("roundtrip");
    let tracks = long_tracks(8, 60);
    let (m, _) = manager(&tracks, &dir, Duration::from_secs(60));
    let album = Parent::new("album:7", ParentKind::Album);
    m.play(PlaybackCommand::new(Some(tracks[4].clone()), Some(album.clone()), tracks.clone(), true).unwrap());
    m.goto(3);
    m.set_repeat_mode(RepeatMode::All);
    m.seek_to(12_345);
    wait_until(T, || m.progression().elapsed_position_ms() >= 12_345);
    m.set_playing(false);
    wait_until(T, || !m.progression().is_playing);
    let position = m.progression().elapsed_position_ms();
    assert!(m.save_blocking());
    let queue = uids(&m.queue());
    drop(m);

    let (m2, _) = manager(&tracks, &dir, Duration::from_secs(60));
    let rx = m2.subscribe();
    m2.play_deferred(DeferredPlayback::RestoreState { play: false, fallback: None });
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::NewPlayback { .. }));
    assert_eq!(uids(&m2.queue()), queue);
    assert_eq!(m2.index(), Some(3));
    assert!(m2.is_shuffled());
    assert_eq!(m2.parent(), Some(album));
    assert_eq!(m2.repeat_mode(), RepeatMode::All);
    wait_until(T, || m2.progression().elapsed_position_ms() == position);
    assert!(!m2.progression().is_playing);
    // Unshuffling restores the original heap order.
    m2.set_shuffled(false);
    assert_eq!(uids(&m2.queue()), uids(&tracks));
}

#[test]
fn restore_drops_missing_songs_and_realigns() {
    let dir = temp_dir("missing");
    let tracks = long_tracks(6, 60);
    let (m, _) = manager(&tracks, &dir, Duration::from_secs(60));
    m.play(PlaybackCommand::new(Some(tracks[0].clone()), None, tracks.clone(), true).unwrap());
    m.goto(4);
    m.set_playing(false);
    assert!(m.save_blocking());
    let queue = uids(&m.queue());
    let current = m.current_song().unwrap().uid.clone();
    drop(m);

    // Remove two songs from the library that are not the current one; one of them before the
    // current song in play order.
    let gone: Vec<String> = vec![queue[1].clone(), queue[5].clone()];
    let remaining: Vec<_> = tracks.iter().filter(|t| !gone.contains(&t.uid)).cloned().collect();
    let (m2, _) = manager(&remaining, &dir, Duration::from_secs(60));
    let rx = m2.subscribe();
    m2.play_deferred(DeferredPlayback::RestoreState { play: false, fallback: None });
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::NewPlayback { .. }));
    let expected: Vec<String> = queue.iter().filter(|u| !gone.contains(u)).cloned().collect();
    assert_eq!(uids(&m2.queue()), expected);
    assert_eq!(m2.current_song().unwrap().uid, current);
    assert_eq!(m2.index(), Some(3));
}

#[test]
fn restore_with_missing_current_song_resets() {
    let tracks = long_tracks(4, 60);
    let dir = temp_dir("resets");
    let (m, _) = manager(&tracks, &dir, Duration::from_secs(60));
    let state = SavedState {
        position_ms: 0,
        repeat_mode: RepeatMode::None,
        parent: None,
        heap: vec![Some(tracks[0].clone()), None, Some(tracks[2].clone())],
        shuffled_mapping: vec![],
        index: 1,
        song_uid: "song1".into(),
    };
    m.apply_saved_state(state, true);
    assert!(m.queue().is_empty(), "the current song is gone: nothing to restore");
    assert_eq!(m.index(), None);

    // Index walked back when the saved index is past the song (e.g. queue shrank).
    let state = SavedState {
        position_ms: 0,
        repeat_mode: RepeatMode::None,
        parent: None,
        heap: vec![None, Some(tracks[1].clone()), Some(tracks[2].clone())],
        shuffled_mapping: vec![],
        index: 2,
        song_uid: "song2".into(),
    };
    m.apply_saved_state(state, true);
    assert_eq!(uids(&m.queue()), vec!["song1", "song2"]);
    assert_eq!(m.index(), Some(1));
}

#[test]
fn apply_saved_state_is_ignored_once_initialized() {
    let tracks = long_tracks(3, 60);
    let dir = temp_dir("ignored");
    let (m, _) = manager(&tracks, &dir, Duration::from_secs(60));
    m.play(PlaybackCommand::new(None, None, tracks.clone(), false).unwrap());
    let state = SavedState {
        position_ms: 0,
        repeat_mode: RepeatMode::None,
        parent: None,
        heap: vec![Some(tracks[2].clone())],
        shuffled_mapping: vec![],
        index: 0,
        song_uid: "song2".into(),
    };
    m.apply_saved_state(state.clone(), false);
    assert_eq!(m.queue().len(), 3);
    m.apply_saved_state(state, true);
    assert_eq!(m.queue().len(), 1);
}

#[test]
fn deferred_actions_wait_for_library() {
    let dir = temp_dir("deferred");
    let tracks = long_tracks(5, 60);
    let (m, host) = manager(&tracks, &dir, Duration::from_secs(60));
    *host.ready.lock().unwrap() = false;
    // No saved state: falls back to shuffle all, once the library is ready.
    m.play_deferred(DeferredPlayback::RestoreState {
        play: true,
        fallback: Some(Box::new(DeferredPlayback::ShuffleAll)),
    });
    std::thread::sleep(Duration::from_millis(50));
    assert!(m.queue().is_empty());
    *host.ready.lock().unwrap() = true;
    m.request_action();
    wait_until(T, || m.queue().len() == 5);
    assert!(m.is_shuffled());
    wait_until(T, || m.progression().is_playing);

    // Opening a URI plays that song from all songs.
    m.play_deferred(DeferredPlayback::Open { uri: "mem://song3.wav".into() });
    assert_eq!(m.current_song().unwrap().uid, "song3");
    assert_eq!(m.queue().len(), 5);
}

#[test]
fn saves_are_debounced_and_session_end_saves_immediately() {
    let dir = temp_dir("debounce");
    let tracks = long_tracks(3, 60);
    let (m, _) = manager(&tracks, &dir, Duration::from_millis(300));
    let repo = PersistenceRepository::new(&dir);
    m.play(PlaybackCommand::new(None, None, tracks.clone(), false).unwrap());
    std::thread::sleep(Duration::from_millis(150));
    m.goto(1);
    std::thread::sleep(Duration::from_millis(200));
    assert!(repo.read_raw().unwrap().is_none(), "the second change restarted the delay");
    wait_until(T, || repo.read_raw().unwrap().is_some());
    assert_eq!(repo.read_raw().unwrap().unwrap().index, 1);

    let rx = m.subscribe();
    m.goto(2);
    m.end_session();
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::SessionEnded));
    assert_eq!(repo.read_raw().unwrap().unwrap().index, 2);
    assert!(!m.session_ongoing());
    // Without a session, changes are not saved.
    m.toggle_repeat_mode();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(repo.read_raw().unwrap().unwrap().repeat_mode, RepeatMode::None);
}

/// The app may be stopped at any time while paused (an update, low memory): the place must be kept.
#[test]
fn pausing_saves_the_position() {
    let dir = temp_dir("pause");
    let tracks = long_tracks(1, 60);
    let (m, _) = manager(&tracks, &dir, Duration::from_millis(100));
    let repo = PersistenceRepository::new(&dir);
    m.play(PlaybackCommand::new(None, None, tracks.clone(), false).unwrap());
    wait_until(T, || repo.read_raw().unwrap().is_some());
    let early = repo.read_raw().unwrap().unwrap().position_ms;
    std::thread::sleep(Duration::from_millis(700));
    m.set_playing(false);
    wait_until(T, || repo.read_raw().unwrap().unwrap().position_ms >= early + 500);
}

#[test]
fn start_reasons_map_to_deferred_actions() {
    assert_eq!(StartReason::Activity.deferred_action(), None);
    let restore_play = Some(DeferredPlayback::RestoreState {
        play: true,
        fallback: Some(Box::new(DeferredPlayback::ShuffleAll)),
    });
    assert_eq!(StartReason::Tasker.deferred_action(), restore_play);
    assert_eq!(StartReason::MediaButton { handled: false }.deferred_action(), restore_play);
    assert_eq!(StartReason::MediaButton { handled: true }.deferred_action(), None);
    assert_eq!(
        StartReason::Other { media_button_handled: false }.deferred_action(),
        Some(DeferredPlayback::RestoreState { play: false, fallback: None })
    );
}

#[test]
fn auto_stop_ends_paused_session() {
    let dir = temp_dir("autostop");
    let tracks = long_tracks(2, 60);
    let (m, _) = manager(&tracks, &dir, Duration::from_secs(60));
    let service = PlaybackService::attach_with_delay(m.clone(), Duration::from_millis(200));
    let rx = m.subscribe();
    m.play(PlaybackCommand::new(None, None, tracks.clone(), false).unwrap());
    std::thread::sleep(Duration::from_millis(300));
    assert!(m.session_ongoing(), "playing: no auto-stop");
    m.set_playing(false);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::SessionEnded));
    assert!(!m.session_ongoing());
    assert!(PersistenceRepository::new(&dir).read_raw().unwrap().is_some());
    service.release();
}

#[test]
fn task_removed_ends_session_only_when_paused() {
    let dir = temp_dir("taskremoved");
    let tracks = long_tracks(2, 60);
    let (m, _) = manager(&tracks, &dir, Duration::from_secs(60));
    m.play(PlaybackCommand::new(None, None, tracks.clone(), false).unwrap());
    m.handle_task_removed();
    std::thread::sleep(Duration::from_millis(200));
    assert!(m.session_ongoing() && m.progression().is_playing);
    m.set_settings(PlaybackSettings { exit_on_task_removal: true, ..Default::default() });
    let rx = m.subscribe();
    m.handle_task_removed();
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::SessionEnded));
    assert!(!m.progression().is_playing);
}
