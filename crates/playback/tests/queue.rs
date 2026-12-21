//! Queue command semantics (order, index, change types) with shuffle on and off, through the
//! public `PlaybackStateManager` API. Tracks are long, so nothing advances on its own.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use playback::*;

fn manager(n: usize, settings: PlaybackSettings) -> (PlaybackStateManager<TestTrack>, Vec<Arc<TestTrack>>) {
    let tracks = long_tracks(n, 60);
    let m = PlaybackStateManager::new(
        Box::new(NullSink::realtime(1.0, Duration::from_millis(100))),
        TestHost::new(tracks.clone()),
        PlaybackConfig { settings, shuffle_seed: Some(7), ..Default::default() },
    );
    (m, tracks)
}

fn q(m: &PlaybackStateManager<TestTrack>) -> Vec<String> {
    uids(&m.queue())
}

fn cmd(song: Option<&Arc<TestTrack>>, tracks: &[Arc<TestTrack>], shuffled: bool) -> PlaybackCommand<TestTrack> {
    PlaybackCommand::new(song.cloned(), None, tracks.to_vec(), shuffled).unwrap()
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn extra(uid: &str) -> Arc<TestTrack> {
    Arc::new(TestTrack {
        uid: uid.to_string(),
        uri: format!("mem://{uid}.wav"),
        data: ramp_wav(8000, 1, 8000 * 60, 0).into(),
        duration_ms: 60_000,
        gain: Default::default(),
        album: None,
    })
}

#[test]
fn command_validation() {
    let tracks = long_tracks(3, 1);
    assert!(PlaybackCommand::<TestTrack>::new(None, None, vec![], false).is_none());
    assert!(PlaybackCommand::new(Some(extra("x")), None, tracks.clone(), false).is_none());
    assert!(PlaybackCommand::new(Some(tracks[1].clone()), None, tracks.clone(), false).is_some());
    assert!(ShuffleMode::On.resolve(false, false));
    assert!(!ShuffleMode::Off.resolve(true, true));
    assert!(ShuffleMode::Implicit.resolve(true, true));
    assert!(!ShuffleMode::Implicit.resolve(false, true));
    assert!(!ShuffleMode::Implicit.resolve(true, false));
}

#[test]
fn new_playback_unshuffled() {
    let (m, t) = manager(5, Default::default());
    let rx = m.subscribe();
    m.play(cmd(Some(&t[2]), &t, false));
    assert_eq!(q(&m), s(&["song0", "song1", "song2", "song3", "song4"]));
    assert_eq!(m.index(), Some(2));
    assert!(!m.is_shuffled());
    assert_eq!(m.current_song().unwrap().uid, "song2");
    match wait_event(&rx, Duration::from_secs(2), |e| matches!(e, PlaybackEvent::NewPlayback { .. })) {
        PlaybackEvent::NewPlayback { index, is_shuffled, parent, .. } => {
            assert_eq!(index, Some(2));
            assert!(!is_shuffled);
            assert!(parent.is_none());
        }
        _ => unreachable!(),
    }
    // The play-when-ready state becomes visible through a progression change.
    wait_event(&rx, Duration::from_secs(2), |e| matches!(e, PlaybackEvent::ProgressionChanged(p) if p.is_playing));
    assert!(m.progression().is_playing);
}

#[test]
fn new_playback_without_song_starts_at_first() {
    let (m, t) = manager(4, Default::default());
    m.play(cmd(None, &t, false));
    assert_eq!(m.index(), Some(0));
    m.play(cmd(None, &t, true));
    assert!(m.is_shuffled());
    assert_eq!(m.index(), Some(0));
    let mut sorted = q(&m);
    sorted.sort();
    assert_eq!(sorted, s(&["song0", "song1", "song2", "song3"]));
}

#[test]
fn new_playback_shuffled_starts_with_song() {
    let (m, t) = manager(8, Default::default());
    m.play(cmd(Some(&t[5]), &t, true));
    assert!(m.is_shuffled());
    assert_eq!(m.index(), Some(0));
    assert_eq!(q(&m)[0], "song5");
    let mut sorted = q(&m);
    sorted.sort();
    assert_eq!(sorted, uids(&t));
}

#[test]
fn play_next_and_add_to_queue_unshuffled() {
    let (m, t) = manager(5, Default::default());
    m.play(cmd(Some(&t[2]), &t, false));
    let rx = m.subscribe();
    m.play_next(vec![extra("a"), extra("b")]);
    assert_eq!(q(&m), s(&["song0", "song1", "song2", "a", "b", "song3", "song4"]));
    assert_eq!(m.index(), Some(2));
    match wait_event(&rx, Duration::from_secs(1), |e| matches!(e, PlaybackEvent::QueueChanged { .. })) {
        PlaybackEvent::QueueChanged { change, index, .. } => {
            assert_eq!(change.kind, QueueChangeType::Mapping);
            assert_eq!(change.instructions, UpdateInstructions::Add { at: 3, size: 2 });
            assert_eq!(index, Some(2));
        }
        _ => unreachable!(),
    }
    m.add_to_queue(vec![extra("c")]);
    assert_eq!(q(&m), s(&["song0", "song1", "song2", "a", "b", "song3", "song4", "c"]));
    match wait_event(&rx, Duration::from_secs(1), |e| matches!(e, PlaybackEvent::QueueChanged { .. })) {
        PlaybackEvent::QueueChanged { change, .. } => {
            assert_eq!(change.instructions, UpdateInstructions::Add { at: 7, size: 1 })
        }
        _ => unreachable!(),
    }
    // Playing next at the last song appends.
    m.goto(7);
    m.play_next(vec![extra("d")]);
    assert_eq!(q(&m).last().unwrap(), "d");
    assert_eq!(m.index(), Some(7));
}

#[test]
fn play_next_with_nothing_playing_starts_playback() {
    let (m, _t) = manager(3, Default::default());
    m.play_next(vec![extra("x"), extra("y")]);
    assert_eq!(q(&m), s(&["x", "y"]));
    assert_eq!(m.index(), Some(0));
    assert!(!m.is_shuffled());
    assert!(m.parent().is_none());
    let (m, _t) = manager(3, Default::default());
    m.add_to_queue(vec![extra("z")]);
    assert_eq!(q(&m), s(&["z"]));
}

#[test]
fn play_next_and_add_to_queue_shuffled() {
    let (m, t) = manager(10, Default::default());
    m.play(cmd(Some(&t[3]), &t, true));
    m.next();
    m.next();
    assert_eq!(m.index(), Some(2));
    let before = q(&m);
    m.play_next(vec![extra("a"), extra("b")]);
    let after = q(&m);
    assert_eq!(m.index(), Some(2));
    let mut expected = before.clone();
    expected.splice(3..3, s(&["a", "b"]));
    assert_eq!(after, expected, "play next goes right after the current song, in order");
    m.add_to_queue(vec![extra("c"), extra("d")]);
    let mut expected2 = expected.clone();
    expected2.extend(s(&["c", "d"]));
    assert_eq!(q(&m), expected2);
    assert_eq!(m.index(), Some(2));

    // Unshuffling restores insertion (heap) order: "play next" songs were inserted in the heap
    // right before the song that followed the current one in shuffled order.
    let current = m.current_song().unwrap().uid.clone();
    let follower = before[3].clone();
    m.set_shuffled(false);
    let heap = q(&m);
    assert_eq!(heap[m.index().unwrap()], current);
    let fpos = heap.iter().position(|u| *u == follower).unwrap();
    assert_eq!(&heap[fpos - 2..fpos], &s(&["a", "b"])[..]);
    assert_eq!(&heap[heap.len() - 2..], &s(&["c", "d"])[..]);
}

#[test]
fn move_semantics() {
    let (m, t) = manager(5, Default::default());
    m.play(cmd(Some(&t[2]), &t, false));
    let rx = m.subscribe();
    // Adjacent move after the current song: mapping only.
    m.move_queue_item(3, 4);
    assert_eq!(q(&m), s(&["song0", "song1", "song2", "song4", "song3"]));
    assert_eq!(m.index(), Some(2));
    match wait_event(&rx, Duration::from_secs(1), |e| matches!(e, PlaybackEvent::QueueChanged { .. })) {
        PlaybackEvent::QueueChanged { change, .. } => {
            assert_eq!(change.kind, QueueChangeType::Mapping);
            assert_eq!(change.instructions, UpdateInstructions::Move { from: 3, to: 4 });
        }
        _ => unreachable!(),
    }
    // Moving the current song: the index follows it.
    m.move_queue_item(2, 1);
    assert_eq!(q(&m), s(&["song0", "song2", "song1", "song4", "song3"]));
    assert_eq!(m.index(), Some(1));
    match wait_event(&rx, Duration::from_secs(1), |e| matches!(e, PlaybackEvent::QueueChanged { .. })) {
        PlaybackEvent::QueueChanged { change, index, .. } => {
            assert_eq!(change.kind, QueueChangeType::Index);
            assert_eq!(index, Some(1));
        }
        _ => unreachable!(),
    }
    // Moving across the current song shifts the index.
    m.move_queue_item(0, 1);
    assert_eq!(q(&m), s(&["song2", "song0", "song1", "song4", "song3"]));
    assert_eq!(m.index(), Some(0));
    // Non-adjacent moves exchange the two positions (the original's double-move).
    m.move_queue_item(1, 4);
    assert_eq!(q(&m), s(&["song2", "song3", "song1", "song4", "song0"]));
    assert_eq!(m.current_song().unwrap().uid, "song2");
    // Out of range is ignored.
    m.move_queue_item(1, 9);
    assert_eq!(q(&m), s(&["song2", "song3", "song1", "song4", "song0"]));
}

#[test]
fn move_semantics_shuffled() {
    let (m, t) = manager(8, Default::default());
    m.play(cmd(Some(&t[0]), &t, true));
    m.goto(3);
    let before = q(&m);
    m.move_queue_item(4, 5);
    let mut expected = before.clone();
    expected.swap(4, 5);
    assert_eq!(q(&m), expected);
    assert_eq!(m.index(), Some(3));
    m.move_queue_item(3, 2);
    expected.swap(3, 2);
    assert_eq!(q(&m), expected);
    assert_eq!(m.index(), Some(2));
    assert_eq!(m.current_song().unwrap().uid, before[3]);
}

#[test]
fn remove_semantics() {
    let (m, t) = manager(6, Default::default());
    m.play(cmd(Some(&t[2]), &t, false));
    let rx = m.subscribe();
    // Before the current song: index shifts.
    m.remove_queue_item(0);
    assert_eq!(q(&m), s(&["song1", "song2", "song3", "song4", "song5"]));
    assert_eq!(m.index(), Some(1));
    match wait_event(&rx, Duration::from_secs(1), |e| matches!(e, PlaybackEvent::QueueChanged { .. })) {
        PlaybackEvent::QueueChanged { change, .. } => {
            assert_eq!(change.kind, QueueChangeType::Index);
            assert_eq!(change.instructions, UpdateInstructions::Remove { at: 0, size: 1 });
        }
        _ => unreachable!(),
    }
    // After: mapping only.
    m.remove_queue_item(4);
    assert_eq!(q(&m), s(&["song1", "song2", "song3", "song4"]));
    assert_eq!(m.index(), Some(1));
    match wait_event(&rx, Duration::from_secs(1), |e| matches!(e, PlaybackEvent::QueueChanged { .. })) {
        PlaybackEvent::QueueChanged { change, .. } => assert_eq!(change.kind, QueueChangeType::Mapping),
        _ => unreachable!(),
    }
    // The current song: the next one takes its place and playback continues.
    m.set_playing(false);
    m.remove_queue_item(1);
    assert_eq!(q(&m), s(&["song1", "song3", "song4"]));
    assert_eq!(m.index(), Some(1));
    assert_eq!(m.current_song().unwrap().uid, "song3");
    match wait_event(&rx, Duration::from_secs(1), |e| matches!(e, PlaybackEvent::QueueChanged { .. })) {
        PlaybackEvent::QueueChanged { change, .. } => assert_eq!(change.kind, QueueChangeType::Song),
        _ => unreachable!(),
    }
    wait_until(Duration::from_secs(2), || m.progression().is_playing);
    // The current song when it is the last one: playback "ends", going back to the start, paused.
    m.goto(2);
    m.remove_queue_item(2);
    assert_eq!(q(&m), s(&["song1", "song3"]));
    assert_eq!(m.index(), Some(0));
    wait_until(Duration::from_secs(2), || !m.progression().is_playing);
    // Removing everything empties the queue.
    m.remove_queue_item(0);
    m.remove_queue_item(0);
    assert!(q(&m).is_empty());
    assert!(m.current_song().is_none());
    assert_eq!(m.index(), None);
}

#[test]
fn remove_with_remember_pause_keeps_paused() {
    let settings = PlaybackSettings { remember_pause: true, ..Default::default() };
    let (m, t) = manager(4, settings);
    m.play(cmd(Some(&t[1]), &t, false));
    m.set_playing(false);
    m.remove_queue_item(1);
    assert_eq!(m.current_song().unwrap().uid, "song2");
    std::thread::sleep(Duration::from_millis(50));
    assert!(!m.progression().is_playing);
}

#[test]
fn remove_semantics_shuffled() {
    let (m, t) = manager(8, Default::default());
    m.play(cmd(Some(&t[0]), &t, true));
    m.goto(3);
    let before = q(&m);
    m.remove_queue_item(5);
    let mut expected = before.clone();
    expected.remove(5);
    assert_eq!(q(&m), expected);
    assert_eq!(m.index(), Some(3));
    m.remove_queue_item(1);
    expected.remove(1);
    assert_eq!(q(&m), expected);
    assert_eq!(m.index(), Some(2));
    // Removing the current song selects the next one in shuffled order.
    m.remove_queue_item(2);
    expected.remove(2);
    assert_eq!(q(&m), expected);
    assert_eq!(m.index(), Some(2));
    assert_eq!(m.current_song().unwrap().uid, expected[2]);
}

#[test]
fn shuffle_toggle_keeps_current_song() {
    let (m, t) = manager(10, Default::default());
    m.play(cmd(Some(&t[4]), &t, false));
    let rx = m.subscribe();
    m.set_shuffled(true);
    assert!(m.is_shuffled());
    assert_eq!(m.index(), Some(0));
    assert_eq!(m.current_song().unwrap().uid, "song4");
    match wait_event(&rx, Duration::from_secs(1), |e| matches!(e, PlaybackEvent::QueueReordered { .. })) {
        PlaybackEvent::QueueReordered { index, is_shuffled, .. } => {
            assert_eq!(index, Some(0));
            assert!(is_shuffled);
        }
        _ => unreachable!(),
    }
    m.goto(6);
    let cur = m.current_song().unwrap().uid.clone();
    m.set_shuffled(false);
    assert!(!m.is_shuffled());
    assert_eq!(q(&m), uids(&t));
    assert_eq!(q(&m)[m.index().unwrap()], cur);
    // Reshuffling puts the current song first again.
    m.toggle_shuffled();
    assert_eq!(m.index(), Some(0));
    assert_eq!(m.current_song().unwrap().uid, cur);
}

#[test]
fn next_and_wraparound() {
    let (m, t) = manager(3, Default::default());
    m.play(cmd(Some(&t[1]), &t, false));
    m.next();
    assert_eq!(m.index(), Some(2));
    wait_until(Duration::from_secs(2), || m.progression().is_playing);
    // No next song and repeat off: back to the first song, paused.
    m.next();
    assert_eq!(m.index(), Some(0));
    wait_until(Duration::from_secs(2), || !m.progression().is_playing);
    // Next always plays (remember_pause off).
    m.next();
    assert_eq!(m.index(), Some(1));
    wait_until(Duration::from_secs(2), || m.progression().is_playing);
    // With repeat all, wraps around and keeps playing.
    m.set_repeat_mode(RepeatMode::All);
    m.goto(2);
    m.next();
    assert_eq!(m.index(), Some(0));
    std::thread::sleep(Duration::from_millis(50));
    assert!(m.progression().is_playing);
    // Repeat-one navigates like repeat-off.
    m.set_repeat_mode(RepeatMode::Track);
    m.goto(2);
    m.next();
    assert_eq!(m.index(), Some(0));
    wait_until(Duration::from_secs(2), || !m.progression().is_playing);
}

#[test]
fn next_remember_pause() {
    let settings = PlaybackSettings { remember_pause: true, ..Default::default() };
    let (m, t) = manager(3, settings);
    m.play(cmd(Some(&t[0]), &t, false));
    m.set_playing(false);
    m.next();
    assert_eq!(m.index(), Some(1));
    std::thread::sleep(Duration::from_millis(50));
    assert!(!m.progression().is_playing);
    m.set_playing(true);
    m.goto(2);
    m.next();
    assert_eq!(m.index(), Some(0));
    std::thread::sleep(Duration::from_millis(50));
    assert!(m.progression().is_playing, "remember pause keeps playing on wraparound");
}

#[test]
fn prev_rewind_rule() {
    let (m, t) = manager(3, Default::default());
    m.play(cmd(Some(&t[1]), &t, false));
    // Within 3 s: previous song.
    m.prev();
    assert_eq!(m.index(), Some(0));
    // At the first song: rewinds.
    m.prev();
    assert_eq!(m.index(), Some(0));
    // More than 3 s in: rewinds instead of going back.
    m.goto(2);
    m.seek_to(10_000);
    wait_until(Duration::from_secs(2), || m.progression().elapsed_position_ms() >= 10_000);
    m.prev();
    assert_eq!(m.index(), Some(2));
    wait_until(Duration::from_secs(2), || m.progression().elapsed_position_ms() < 3000);
    m.prev();
    assert_eq!(m.index(), Some(1));
    // Repeat all: previous wraps from the first song to the last.
    m.set_repeat_mode(RepeatMode::All);
    m.goto(0);
    m.prev();
    assert_eq!(m.index(), Some(2));
}

#[test]
fn prev_without_rewind() {
    let settings = PlaybackSettings { rewind_with_prev: false, ..Default::default() };
    let (m, t) = manager(3, settings);
    m.play(cmd(Some(&t[2]), &t, false));
    m.seek_to(10_000);
    wait_until(Duration::from_secs(2), || m.progression().elapsed_position_ms() >= 10_000);
    m.prev();
    assert_eq!(m.index(), Some(1), "always goes back without rewind_with_prev");
    m.goto(0);
    m.seek_to(10_000);
    wait_until(Duration::from_secs(2), || m.progression().elapsed_position_ms() >= 10_000);
    m.prev();
    assert_eq!(m.index(), Some(0));
    wait_until(Duration::from_secs(2), || m.progression().elapsed_position_ms() < 3000);
}

#[test]
fn goto_and_index_events() {
    let (m, t) = manager(5, Default::default());
    m.play(cmd(Some(&t[0]), &t, false));
    m.set_playing(false);
    let rx = m.subscribe();
    m.goto(3);
    assert_eq!(m.index(), Some(3));
    wait_event(&rx, Duration::from_secs(1), |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(3) }));
    wait_until(Duration::from_secs(2), || m.progression().is_playing);
    m.goto(99);
    assert_eq!(m.index(), Some(3));
}

#[test]
fn repeat_mode_cycle_and_event() {
    let (m, t) = manager(2, Default::default());
    m.play(cmd(None, &t, false));
    let rx = m.subscribe();
    m.toggle_repeat_mode();
    assert_eq!(m.repeat_mode(), RepeatMode::All);
    wait_event(&rx, Duration::from_secs(1), |e| matches!(e, PlaybackEvent::RepeatModeChanged(RepeatMode::All)));
    m.toggle_repeat_mode();
    assert_eq!(m.repeat_mode(), RepeatMode::Track);
    m.toggle_repeat_mode();
    assert_eq!(m.repeat_mode(), RepeatMode::None);
}

#[test]
fn listener_receives_initial_state() {
    struct L(std::sync::Mutex<Vec<String>>);
    impl PlaybackListener<TestTrack> for L {
        fn on_new_playback(&self, _: Option<&Parent>, q: &QueueList<TestTrack>, i: Option<usize>, _: bool) {
            self.0.lock().unwrap().push(format!("new {} {:?}", q.len(), i));
        }
        fn on_repeat_mode_changed(&self, r: RepeatMode) {
            self.0.lock().unwrap().push(format!("repeat {r:?}"));
        }
    }
    let (m, t) = manager(3, Default::default());
    let l = Arc::new(L(Default::default()));
    m.add_listener(l.clone());
    assert!(l.0.lock().unwrap().is_empty(), "nothing before initialization");
    m.play(cmd(Some(&t[1]), &t, false));
    assert_eq!(l.0.lock().unwrap()[0], "new 3 Some(1)");
    let l2 = Arc::new(L(Default::default()));
    m.add_listener(l2.clone());
    let got = l2.0.lock().unwrap().clone();
    assert_eq!(got, vec!["new 3 Some(1)".to_string(), "repeat None".to_string()]);
    let dynl: Arc<dyn PlaybackListener<TestTrack>> = l.clone();
    m.add_listener(dynl.clone());
    m.remove_listener(&dynl);
}

#[test]
fn step_forward_and_backwards() {
    let (m, t) = manager(1, Default::default());
    m.play(cmd(None, &t, false));
    m.set_playing(false);
    wait_until(Duration::from_secs(2), || !m.progression().is_playing);
    m.step_forward();
    wait_until(Duration::from_secs(2), || m.progression().init_position_ms >= 10_000);
    m.step_backwards();
    wait_until(Duration::from_secs(2), || m.progression().init_position_ms < 1_000);
    m.seek_to(55_000);
    wait_until(Duration::from_secs(2), || m.progression().init_position_ms >= 55_000);
    m.step_forward();
    wait_until(Duration::from_secs(2), || m.progression().init_position_ms == 60_000);
}
