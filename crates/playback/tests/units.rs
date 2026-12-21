//! ReplayGain maths, BetterShuffleOrder, settings and progression.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use playback::replaygain::*;
use playback::settings::{int_codes, keys, SettingsSource, SettingsStore, WhichKind};
use playback::shuffle::{BetterShuffleOrder, ShuffleRng};
use playback::*;

fn rg(track: Option<f32>, album: Option<f32>) -> ReplayGainAdjustment {
    ReplayGainAdjustment { track, album }
}

#[test]
fn replaygain_resolution_matches_original() {
    use ReplayGainMode::*;
    let pre = ReplayGainPreAmp { with: 2.0, without: -3.0 };
    let both = rg(Some(-7.5), Some(-5.0));
    let only_album = rg(None, Some(-6.0));
    let only_track = rg(Some(-8.0), None);
    let none = rg(None, None);

    // OFF never resolves: the "without" pre-amp applies.
    assert_eq!(resolve_gain_db(Off, pre, both, true), -3.0);

    // TRACK: track, else album; plus the "with" pre-amp.
    assert_eq!(resolve_gain_db(Track, pre, both, false), -5.5);
    assert_eq!(resolve_gain_db(Track, pre, only_album, false), -4.0);
    assert_eq!(resolve_gain_db(Track, pre, none, false), -3.0);

    // ALBUM: album, else track.
    assert_eq!(resolve_gain_db(Album, pre, both, false), -3.0);
    assert_eq!(resolve_gain_db(Album, pre, only_track, false), -6.0);

    // DYNAMIC: album only when playing from the song's album, else track.
    assert_eq!(resolve_gain_db(Dynamic, pre, both, true), -3.0);
    assert_eq!(resolve_gain_db(Dynamic, pre, both, false), -5.5);
    assert_eq!(resolve_gain_db(Dynamic, pre, only_album, false), -3.0);
    assert_eq!(resolve_gain_db(Dynamic, pre, only_album, true), -4.0);
    assert_eq!(resolve_gain_db(Dynamic, pre, only_track, true), -6.0);
}

#[test]
fn replaygain_volume_and_context() {
    assert!((db_to_volume(0.0) - 1.0).abs() < 1e-7);
    assert!((db_to_volume(-6.0) - 0.501_187_2).abs() < 1e-6);
    assert!((db_to_volume(6.0) - 1.995_262_3).abs() < 1e-6);

    let mut t = Arc::try_unwrap(TestTrack::new("s", vec![], 0)).ok().unwrap();
    t.album = Some("album:1".into());
    t.gain = rg(Some(-10.0), Some(-4.0));
    let album = Parent::new("album:1", ParentKind::Album);
    let other_album = Parent::new("album:2", ParentKind::Album);
    let artist = Parent::new("album:1", ParentKind::Artist);
    assert!(in_album_context(&t, Some(&album)));
    assert!(!in_album_context(&t, Some(&other_album)));
    assert!(!in_album_context(&t, Some(&artist)));
    assert!(!in_album_context(&t, None));

    let pre = ReplayGainPreAmp::default();
    let v = track_volume(Some(&t), Some(&album), ReplayGainMode::Dynamic, pre);
    assert!((v - 10f32.powf(-4.0 / 20.0)).abs() < 1e-7);
    let v = track_volume(Some(&t), None, ReplayGainMode::Dynamic, pre);
    assert!((v - 10f32.powf(-10.0 / 20.0)).abs() < 1e-7);
    assert_eq!(track_volume::<TestTrack>(None, None, ReplayGainMode::Track, pre), 1.0);
}

#[test]
fn replaygain_processing() {
    // i16 path: exactly `(sample * volume).toInt()` with clamping.
    let mut s = [1000i16, -1000, 32767, -32768, 3, -3];
    apply_volume_i16(&mut s, 0.5);
    assert_eq!(s, [500, -500, 16383, -16384, 1, -1]);
    let mut s = [20000i16, -20000, 7];
    apply_volume_i16(&mut s, 2.0);
    assert_eq!(s, [32767, -32768, 14]);
    let mut s = [123i16];
    apply_volume_i16(&mut s, 1.0);
    assert_eq!(s, [123]);
    // f32 path: clamped to [-1, 1].
    let mut f = [0.25f32, -0.75, 0.6];
    apply_volume_f32(&mut f, 2.0);
    assert_eq!(f, [0.5, -1.0, 1.0]);
}

#[test]
fn replaygain_int_codes() {
    for m in [ReplayGainMode::Off, ReplayGainMode::Track, ReplayGainMode::Album, ReplayGainMode::Dynamic] {
        assert_eq!(ReplayGainMode::from_int_code(m.int_code()), Some(m));
    }
    assert_eq!(ReplayGainMode::Off.int_code(), 0xA110);
    assert_eq!(ReplayGainMode::Dynamic.int_code(), 0xA113);
    assert_eq!(ReplayGainMode::from_int_code(0), None);
}

fn is_permutation(order: &[usize]) -> bool {
    let mut sorted = order.to_vec();
    sorted.sort_unstable();
    sorted.iter().enumerate().all(|(i, &v)| i == v)
}

#[test]
fn shuffle_order_construction() {
    let mut rng = ShuffleRng::with_seed(42);
    for len in [0usize, 1, 2, 5, 50] {
        let o = BetterShuffleOrder::new(len, None, &mut rng);
        assert_eq!(o.len(), len);
        assert!(is_permutation(o.as_slice()));
        if len > 0 {
            let start = len / 2;
            let o = BetterShuffleOrder::new(len, Some(start), &mut rng);
            assert_eq!(o.first_index(), Some(start), "start index plays first");
            assert!(is_permutation(o.as_slice()));
        }
    }
    // Seeded shuffles are deterministic; different seeds differ.
    let a = BetterShuffleOrder::new(30, None, &mut ShuffleRng::with_seed(1));
    let b = BetterShuffleOrder::new(30, None, &mut ShuffleRng::with_seed(1));
    let c = BetterShuffleOrder::new(30, None, &mut ShuffleRng::with_seed(2));
    assert_eq!(a, b);
    assert_ne!(a, c);
}

#[test]
fn shuffle_order_navigation() {
    let o = BetterShuffleOrder::from_order(vec![2, 0, 3, 1]);
    assert_eq!(o.first_index(), Some(2));
    assert_eq!(o.last_index(), Some(1));
    assert_eq!(o.next_index(2), Some(0));
    assert_eq!(o.next_index(1), None);
    assert_eq!(o.previous_index(0), Some(2));
    assert_eq!(o.previous_index(2), None);
    assert_eq!(o.position_of(3), 2);
    assert!(BetterShuffleOrder::try_from_order(vec![0, 0, 1]).is_none());
    assert!(BetterShuffleOrder::try_from_order(vec![0, 3]).is_none());
}

#[test]
fn shuffle_order_clone_and_insert() {
    let mut rng = ShuffleRng::with_seed(3);
    let o = BetterShuffleOrder::from_order(vec![2, 0, 3, 1]);
    // "Play next" while heap item 0 plays: 2 songs inserted at heap index 3 (the next item in
    // play order). They take its place in the order, and it plays after them (now heap 5).
    let n = o.clone_and_insert(3, 2, &mut rng);
    assert_eq!(n.as_slice(), &[2, 0, 3, 4, 5, 1]);
    // Appending puts the new items at the end of the order.
    let n = o.clone_and_insert(4, 2, &mut rng);
    assert_eq!(n.as_slice(), &[2, 0, 3, 1, 4, 5]);
    // Inserting into an empty order creates a fresh shuffle.
    let empty = BetterShuffleOrder::from_order(vec![]);
    let n = empty.clone_and_insert(0, 5, &mut rng);
    assert!(is_permutation(n.as_slice()) && n.len() == 5);
}

#[test]
fn shuffle_order_clone_and_remove_and_clear() {
    let o = BetterShuffleOrder::from_order(vec![2, 0, 3, 1]);
    assert_eq!(o.clone_and_remove(1, 3).as_slice(), &[0, 1]);
    assert_eq!(o.clone_and_remove(0, 1).as_slice(), &[1, 2, 0]);
    assert!(o.clone_and_clear().is_empty());
}

#[derive(Default)]
struct Prefs(HashMap<String, f64>);

impl SettingsSource for Prefs {
    fn get_int(&self, key: &str, default: i32) -> i32 {
        self.0.get(key).map_or(default, |v| *v as i32)
    }
    fn get_bool(&self, key: &str, default: bool) -> bool {
        self.0.get(key).map_or(default, |v| *v != 0.0)
    }
    fn get_float(&self, key: &str, default: f32) -> f32 {
        self.0.get(key).map_or(default, |v| *v as f32)
    }
    fn contains(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }
}

impl SettingsStore for Prefs {
    fn put_int(&mut self, key: &str, value: i32) {
        self.0.insert(key.into(), value as f64);
    }
    fn remove(&mut self, key: &str) {
        self.0.remove(key);
    }
}

#[test]
fn settings_defaults_and_load() {
    let defaults = PlaybackSettings::load(&Prefs::default());
    assert_eq!(defaults, PlaybackSettings::default());
    assert_eq!(defaults.replay_gain_mode, ReplayGainMode::Dynamic);
    assert!(defaults.keep_shuffle && defaults.rewind_with_prev);
    assert!(!defaults.pause_on_repeat && !defaults.remember_pause && !defaults.exit_on_task_removal);
    assert_eq!(defaults.play_in_list_with, int_codes::PLAY_SONG_FROM_ALL);
    assert_eq!(defaults.in_parent_playback_mode, None);
    assert_eq!(defaults.bar_action, ActionMode::Next);

    let mut p = Prefs::default();
    p.put_int(keys::REPLAY_GAIN, int_codes::REPLAY_GAIN_MODE_ALBUM);
    p.0.insert(keys::PRE_AMP_WITH.into(), 1.5);
    p.0.insert(keys::PRE_AMP_WITHOUT.into(), -2.5);
    p.0.insert(keys::KEEP_SHUFFLE.into(), 0.0);
    p.0.insert(keys::REPEAT_PAUSE.into(), 1.0);
    p.put_int(keys::BAR_ACTION, int_codes::ACTION_MODE_SHUFFLE);
    p.put_int(keys::PLAY_IN_PARENT_WITH, int_codes::PLAY_SONG_BY_ITSELF);
    p.put_int(keys::PLAY_IN_LIST_WITH, 12345); // invalid: falls back to the default
    let s = PlaybackSettings::load(&p);
    assert_eq!(s.replay_gain_mode, ReplayGainMode::Album);
    assert_eq!(s.replay_gain_pre_amp, ReplayGainPreAmp { with: 1.5, without: -2.5 });
    assert!(!s.keep_shuffle);
    assert!(s.pause_on_repeat);
    assert_eq!(s.bar_action, ActionMode::Shuffle);
    assert_eq!(s.in_parent_playback_mode, Some(int_codes::PLAY_SONG_BY_ITSELF));
    assert_eq!(s.play_in_list_with, int_codes::PLAY_SONG_FROM_ALL);
}

#[test]
fn settings_migration() {
    let mut p = Prefs::default();
    p.put_int(keys::OLD_LIB_MUSIC_PLAYBACK_MODE, int_codes::MUSIC_MODE_ALBUMS);
    p.put_int(keys::OLD_DETAIL_MUSIC_PLAYBACK_MODE, int_codes::MUSIC_MODE_PLAYLISTS);
    PlaybackSettings::migrate(&mut p);
    assert!(!p.contains(keys::OLD_LIB_MUSIC_PLAYBACK_MODE));
    assert!(!p.contains(keys::OLD_DETAIL_MUSIC_PLAYBACK_MODE));
    assert_eq!(p.get_int(keys::PLAY_IN_LIST_WITH, 0), int_codes::PLAY_SONG_FROM_ALBUM);
    assert_eq!(p.get_int(keys::PLAY_IN_PARENT_WITH, 0), i32::MIN);
    let s = PlaybackSettings::load(&p);
    assert_eq!(s.play_in_list_with, int_codes::PLAY_SONG_FROM_ALBUM);
    assert_eq!(s.in_parent_playback_mode, None);
}

#[test]
fn settings_enums() {
    assert_eq!(RepeatMode::None.increment(), RepeatMode::All);
    assert_eq!(RepeatMode::All.increment(), RepeatMode::Track);
    assert_eq!(RepeatMode::Track.increment(), RepeatMode::None);
    for m in [RepeatMode::None, RepeatMode::All, RepeatMode::Track] {
        assert_eq!(RepeatMode::from_int_code(m.int_code()), Some(m));
        assert_eq!(RepeatMode::from_name(m.name()), Some(m));
    }
    assert_eq!(RepeatMode::All.int_code(), 0xA101);
    let p: Option<PlaySong<&str>> =
        PlaySong::from_int_code(int_codes::PLAY_SONG_FROM_ALBUM, None);
    assert!(p.is_some());
    assert_eq!(p.unwrap().int_code(), int_codes::PLAY_SONG_FROM_ALBUM);
    let p = PlaySong::from_int_code(int_codes::PLAY_SONG_FROM_PLAYLIST, Some(("pl", WhichKind::Playlist)));
    assert_eq!(p.map(|p| p.int_code()), Some(int_codes::PLAY_SONG_FROM_PLAYLIST));
}

#[test]
fn progression_extrapolates() {
    let p = Progression::from(true, true, 1000);
    std::thread::sleep(Duration::from_millis(50));
    let pos = p.elapsed_position_ms();
    assert!((1040..1500).contains(&pos), "{pos}");
    let paused = Progression::from(true, false, 1000);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(paused.elapsed_position_ms(), 1000);
    assert_eq!(Progression::from(true, true, 5), Progression::from(true, true, 5));
    assert_eq!(Progression::nil().elapsed_position_ms(), 0);
}
