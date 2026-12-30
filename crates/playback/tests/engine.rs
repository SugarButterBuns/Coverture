//! Audio engine behaviour through the manager: gapless continuity, format changes, seeking,
//! repeat modes, pause-on-repeat, errors, the fallback decoder, ReplayGain in the pipeline and
//! position accounting with sink latency.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use playback::engine::{Capture, CaptureEvent};
use playback::*;

const T: Duration = Duration::from_secs(10);

fn manager_with(
    sink: Box<dyn AudioSink>,
    tracks: Vec<Arc<TestTrack>>,
    settings: PlaybackSettings,
    fallback: Option<Arc<dyn FallbackDecoder>>,
) -> PlaybackStateManager<TestTrack> {
    PlaybackStateManager::new(
        sink,
        TestHost::new(tracks),
        PlaybackConfig { settings, shuffle_seed: Some(1), fallback_decoder: fallback, ..Default::default() },
    )
}

fn play_all(m: &PlaybackStateManager<TestTrack>, tracks: &[Arc<TestTrack>]) {
    m.play(PlaybackCommand::new(None, None, tracks.to_vec(), false).unwrap());
}

/// Samples captured after the last flush/configure event.
fn after_last_discontinuity(c: &Capture) -> Vec<f32> {
    let at = c
        .events
        .iter()
        .filter(|(_, e)| matches!(e, CaptureEvent::Flush | CaptureEvent::Configure(_)))
        .map(|(i, _)| *i)
        .next_back()
        .unwrap_or(0);
    c.samples[at..].to_vec()
}

#[test]
fn gapless_same_format_is_sample_contiguous() {
    // Three tracks whose ramps continue each other; odd lengths so boundaries fall mid-packet.
    let a = TestTrack::new("a", ramp_wav(44100, 2, 10_007, 0), 227);
    let b = TestTrack::new("b", ramp_wav(44100, 2, 7_919, 10_007), 180);
    let c = TestTrack::new("c", ramp_wav(44100, 2, 3_001, 17_926), 68);
    let (sink, cap) = CaptureSink::instant();
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone(), c.clone()], Default::default(), None);
    let rx = m.subscribe();
    play_all(&m, &[a, b, c]);
    // Two automatic transitions, then the end of the queue (back to the start, paused).
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(2) }));
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(0) }));
    wait_until(T, || !m.progression().is_playing);
    let cap = cap.lock().unwrap();
    assert_eq!(cap.formats(), vec![SinkFormat { sample_rate: 44100, channels: 2 }]);
    // Everything up to the end-of-queue flush must be one contiguous ramp: no gap, no repeat.
    let first_flush = cap
        .events
        .iter()
        .skip(1)
        .find(|(_, e)| matches!(e, CaptureEvent::Flush))
        .map(|(i, _)| *i)
        .unwrap_or(cap.samples.len());
    let samples = &cap.samples[..first_flush];
    let total = 10_007 + 7_919 + 3_001;
    assert_eq!(samples.len(), total * 2, "every frame written exactly once");
    for (i, frame) in samples.chunks(2).enumerate() {
        let want = (i as u32) % 32768;
        assert_eq!(ramp_value(frame[0]), want, "discontinuity at frame {i}");
        assert_eq!(frame[0], frame[1]);
    }
}

#[test]
fn format_change_reconfigures_without_losing_audio() {
    let a = TestTrack::new("a", ramp_wav(44100, 2, 5_000, 0), 113);
    let b = TestTrack::new("b", ramp_wav(22050, 1, 4_000, 5_000), 181);
    let (sink, cap) = CaptureSink::instant();
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone()], Default::default(), None);
    let rx = m.subscribe();
    play_all(&m, &[a, b]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(0) }));
    let cap = cap.lock().unwrap();
    let formats = cap.formats();
    assert_eq!(formats[0], SinkFormat { sample_rate: 44100, channels: 2 });
    assert_eq!(formats[1], SinkFormat { sample_rate: 22050, channels: 1 });
    let (reconf_at, _) = cap
        .events
        .iter()
        .filter(|(_, e)| matches!(e, CaptureEvent::Configure(_)))
        .nth(1)
        .unwrap();
    let a_part = &cap.samples[..*reconf_at];
    assert_eq!(a_part.len(), 5_000 * 2);
    // Nothing of "a" was discarded before the reconfiguration.
    assert!(!cap.events.iter().any(|(i, e)| *e == CaptureEvent::Flush && i > &0 && i <= reconf_at));
    let b_part = &cap.samples[*reconf_at..*reconf_at + 4_000];
    for (i, s) in b_part.iter().enumerate() {
        assert_eq!(ramp_value(*s), 5_000 + i as u32);
    }
}

#[test]
fn seek_is_frame_accurate() {
    let rate = 44100;
    let a = TestTrack::new("a", ramp_wav(rate, 2, rate * 3, 0), 3000);
    let (sink, cap) = CaptureSink::realtime(1.0, Duration::from_millis(100));
    let m = manager_with(Box::new(sink), vec![a.clone()], Default::default(), None);
    play_all(&m, &[a]);
    std::thread::sleep(Duration::from_millis(100));
    for target_ms in [1234u64, 250, 2000] {
        m.seek_to(target_ms);
        std::thread::sleep(Duration::from_millis(150));
        let samples = after_last_discontinuity(&cap.lock().unwrap());
        let want = (target_ms * rate as u64 / 1000) as u32 % 32768;
        assert!(!samples.is_empty());
        assert_eq!(ramp_value(samples[0]), want, "first frame after seeking to {target_ms} ms");
        let pos = m.progression().elapsed_position_ms();
        assert!(pos >= target_ms && pos < target_ms + 400, "reported position {pos} after seeking to {target_ms}");
    }
}

#[test]
fn position_accounts_for_sink_latency() {
    let rate = 8000;
    let a = TestTrack::new("a", ramp_wav(rate, 1, rate * 10, 0), 10_000);
    // 500 ms of output buffering: the written position runs far ahead of the audible one.
    let (sink, cap) = CaptureSink::realtime(1.0, Duration::from_millis(500));
    let m = manager_with(Box::new(sink), vec![a.clone()], Default::default(), None);
    play_all(&m, &[a]);
    wait_until(T, || m.progression().is_advancing);
    let start = std::time::Instant::now();
    std::thread::sleep(Duration::from_millis(600));
    let elapsed = start.elapsed().as_millis() as u64;
    let snapshot = m.snapshot();
    let pos = snapshot.progression.elapsed_position_ms();
    let written_ms = cap.lock().unwrap().samples.len() as u64 * 1000 / rate as u64;
    assert!(written_ms >= elapsed + 300, "sink buffer filled ahead ({written_ms} ms written)");
    assert!(pos + 150 >= elapsed && pos <= elapsed + 150, "position {pos} vs elapsed {elapsed}");
}

#[test]
fn repeat_track_loops_gaplessly_without_index_moves() {
    let a = TestTrack::new("a", ramp_wav(8000, 1, 1_000, 0), 125);
    let b = TestTrack::new("b", ramp_wav(8000, 1, 1_000, 5_000), 125);
    let (sink, cap) = CaptureSink::realtime(20.0, Duration::from_millis(50));
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone()], Default::default(), None);
    m.set_repeat_mode(RepeatMode::Track);
    play_all(&m, &[a, b]);
    let rx = m.subscribe();
    std::thread::sleep(Duration::from_millis(100));
    m.set_playing(false);
    assert_eq!(m.index(), Some(0));
    while let Ok(e) = rx.try_recv() {
        assert!(!matches!(e, PlaybackEvent::IndexMoved { .. }), "repeat must not move the index");
    }
    let cap = cap.lock().unwrap();
    let samples = after_last_discontinuity(&cap);
    assert!(samples.len() > 3_000, "looped several times ({} samples)", samples.len());
    for (i, s) in samples.iter().enumerate() {
        assert_eq!(ramp_value(*s), (i % 1_000) as u32, "loop not seamless at {i}");
    }
}

#[test]
fn pause_on_repeat_pauses_then_restarts() {
    let a = TestTrack::new("a", ramp_wav(8000, 1, 1_600, 0), 200);
    let settings = PlaybackSettings { pause_on_repeat: true, ..Default::default() };
    let (sink, cap) = CaptureSink::instant();
    let m = manager_with(Box::new(sink), vec![a.clone()], settings, None);
    m.set_repeat_mode(RepeatMode::Track);
    let rx = m.subscribe();
    play_all(&m, &[a]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::ProgressionChanged(p) if !p.is_playing));
    assert_eq!(m.index(), Some(0));
    assert_eq!(m.progression().init_position_ms, 200, "paused at the end of the song");
    assert_eq!(cap.lock().unwrap().samples.len(), 1_600);
    std::thread::sleep(Duration::from_millis(50));
    while rx.try_recv().is_ok() {}
    m.set_playing(true);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::ProgressionChanged(p) if p.is_playing));
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::ProgressionChanged(p) if !p.is_playing));
    let cap = cap.lock().unwrap();
    assert_eq!(cap.samples.len(), 3_200, "played exactly once more");
    assert_eq!(ramp_value(cap.samples[1_600]), 0);
}

#[test]
fn repeat_all_wraps_with_index_move() {
    let a = TestTrack::new("a", ramp_wav(8000, 1, 400, 0), 50);
    let b = TestTrack::new("b", ramp_wav(8000, 1, 400, 400), 50);
    let (sink, _cap) = CaptureSink::realtime(4.0, Duration::from_millis(20));
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone()], Default::default(), None);
    m.set_repeat_mode(RepeatMode::All);
    let rx = m.subscribe();
    play_all(&m, &[a, b]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(0) }));
    assert!(m.progression().is_playing, "repeat all keeps playing");
    m.set_playing(false);
}

#[test]
fn end_of_queue_returns_to_start_paused() {
    let tracks: Vec<_> = (0..3).map(|i| TestTrack::new(&format!("t{i}"), ramp_wav(8000, 1, 800, 0), 100)).collect();
    let (sink, _cap) = CaptureSink::instant();
    let m = manager_with(Box::new(sink), tracks.clone(), Default::default(), None);
    let rx = m.subscribe();
    m.play(PlaybackCommand::new(Some(tracks[1].clone()), None, tracks.clone(), false).unwrap());
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(2) }));
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(0) }));
    wait_until(T, || !m.progression().is_playing);
    assert_eq!(m.progression().init_position_ms, 0);
    assert_eq!(m.current_song().unwrap().uid, "t0");
}

#[test]
fn shuffled_auto_advance_follows_shuffle_order() {
    let tracks: Vec<_> = (0..6).map(|i| TestTrack::new(&format!("t{i}"), ramp_wav(8000, 1, 400, 0), 50)).collect();
    let (sink, _cap) = CaptureSink::instant();
    let m = manager_with(Box::new(sink), tracks.clone(), Default::default(), None);
    let rx = m.subscribe();
    m.play(PlaybackCommand::new(Some(tracks[3].clone()), None, tracks.clone(), true).unwrap());
    let order = uids(&m.queue());
    for i in 1..6 {
        wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(x) } if *x == i));
    }
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(0) }));
    assert_eq!(uids(&m.queue()), order);
}

#[test]
fn queue_edit_while_next_is_buffered_rewrites_next() {
    // The current song is nearly over and the next one was already written ahead into the sink's
    // buffer; inserting a "play next" song must make *it* the next one.
    let a = TestTrack::new("a", ramp_wav(8000, 1, 8000, 0), 1000);
    let b = TestTrack::new("b", ramp_wav(8000, 1, 8000, 10_000), 1000);
    let x = TestTrack::new("x", ramp_wav(8000, 1, 8000, 20_000), 1000);
    let (sink, cap) = CaptureSink::realtime(1.0, Duration::from_millis(400));
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone()], Default::default(), None);
    let rx = m.subscribe();
    play_all(&m, &[a, b]);
    m.seek_to(800);
    std::thread::sleep(Duration::from_millis(100));
    // By now "b" was written after "a" (the 400 ms buffer reaches past a's end).
    m.play_next(vec![x]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    assert_eq!(m.current_song().unwrap().uid, "x");
    std::thread::sleep(Duration::from_millis(150));
    m.set_playing(false);
    let samples = after_last_discontinuity(&cap.lock().unwrap());
    let first_x = samples.iter().position(|s| ramp_value(*s) >= 20_000 && ramp_value(*s) < 20_000 + 8000).unwrap();
    // Contiguous a → x after the rewrite, and no "b" audio.
    assert_eq!(ramp_value(samples[first_x]), 20_000);
    assert_eq!(ramp_value(samples[first_x - 1]), 7_999);
    assert!(samples.iter().all(|s| !(10_000..18_000).contains(&ramp_value(*s))));
}

#[test]
fn decode_error_skips_to_next() {
    let bad = TestTrack::new("bad", b"definitely not audio data at all, sorry".repeat(50), 1000);
    let good = TestTrack::new("good", ramp_wav(8000, 1, 8000 * 30, 0), 30_000);
    let (sink, _cap) = CaptureSink::realtime(1.0, Duration::from_millis(50));
    let m = manager_with(Box::new(sink), vec![bad.clone(), good.clone()], Default::default(), None);
    let rx = m.subscribe();
    play_all(&m, &[bad, good]);
    match wait_event(&rx, T, |e| matches!(e, PlaybackEvent::PlaybackError { .. })) {
        PlaybackEvent::PlaybackError { uid, .. } => assert_eq!(uid, "bad"),
        _ => unreachable!(),
    }
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    wait_until(T, || m.progression().is_advancing);
    assert_eq!(m.current_song().unwrap().uid, "good");
}

#[test]
fn all_tracks_failing_stops_instead_of_looping() {
    let tracks: Vec<_> =
        (0..3).map(|i| TestTrack::new(&format!("bad{i}"), vec![0u8; 100], 1000)).collect();
    let (sink, _cap) = CaptureSink::instant();
    let m = manager_with(Box::new(sink), tracks.clone(), Default::default(), None);
    m.set_repeat_mode(RepeatMode::All);
    let rx = m.subscribe();
    play_all(&m, &tracks);
    let mut errors = 0;
    loop {
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(PlaybackEvent::PlaybackError { .. }) => errors += 1,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    assert_eq!(errors, 4);
    assert!(!m.progression().is_playing);
}

/// A fake platform decoder for a made-up `.fake` format: a 440 Hz sine of fixed length.
struct FakeDecoder {
    opened: Mutex<Vec<String>>,
}

struct FakeStream {
    pos: u64,
    len: u64,
}

impl DecodedStream for FakeStream {
    fn format(&self) -> StreamFormat {
        StreamFormat { sample_rate: 16000, channels: 1 }
    }
    fn duration_frames(&self) -> Option<u64> {
        Some(self.len)
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, StreamError> {
        if self.pos >= self.len {
            return Ok(false);
        }
        let n = 512.min(self.len - self.pos);
        for i in 0..n {
            out.push(((self.pos + i) as f32 * 440.0 * std::f32::consts::TAU / 16000.0).sin() * 0.5);
        }
        self.pos += n;
        Ok(true)
    }
    fn seek(&mut self, frame: u64) -> Result<(), StreamError> {
        self.pos = frame;
        Ok(())
    }
}

impl FallbackDecoder for FakeDecoder {
    fn open(&self, media: &dyn TrackMedia) -> Result<Box<dyn DecodedStream>, StreamError> {
        if media.extension() != Some("fake") {
            return Err(StreamError::Unsupported("not fake".into()));
        }
        self.opened.lock().unwrap().push(media.uri().to_string());
        Ok(Box::new(FakeStream { pos: 0, len: 16000 }))
    }
}

#[test]
fn fallback_decoder_is_used_when_symphonia_fails() {
    let fake = TestTrack::with_uri("f", "content://media/song.fake", b"OpusHead....".repeat(20), 1000);
    let wav = TestTrack::new("w", ramp_wav(16000, 1, 1600, 0), 100);
    let decoder = Arc::new(FakeDecoder { opened: Mutex::new(Vec::new()) });
    let (sink, cap) = CaptureSink::instant();
    let m = manager_with(
        Box::new(sink),
        vec![fake.clone(), wav.clone()],
        Default::default(),
        Some(decoder.clone() as Arc<dyn FallbackDecoder>),
    );
    let rx = m.subscribe();
    play_all(&m, &[wav, fake]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(0) }));
    assert_eq!(decoder.opened.lock().unwrap().as_slice(), ["content://media/song.fake"]);
    let cap = cap.lock().unwrap();
    // WAV (1600 frames) then the fake stream (16000 frames), gaplessly in one configuration.
    assert_eq!(cap.formats().len(), 1);
    assert!(cap.samples.len() >= 1600 + 16000);
    assert!((cap.samples[1600 + 100] - (100.0f32 * 440.0 * std::f32::consts::TAU / 16000.0).sin() * 0.5).abs() < 1e-6);
}

#[test]
fn replaygain_is_applied_in_the_pipeline() {
    let mut data = ramp_wav(8000, 1, 1000, 1000);
    // Keep values small so +6 dB does not clip.
    let _ = &mut data;
    let a = Arc::new(TestTrack {
        uid: "a".into(),
        uri: "mem://a.wav".into(),
        data: data.into(),
        duration_ms: 125,
        gain: ReplayGainAdjustment { track: Some(-6.0), album: Some(3.0) },
        album: Some("album:1".into()),
    });
    let settings = PlaybackSettings {
        replay_gain_mode: ReplayGainMode::Track,
        replay_gain_pre_amp: ReplayGainPreAmp { with: 1.0, without: 0.0 },
        ..Default::default()
    };
    let (sink, cap) = CaptureSink::instant();
    let m = manager_with(Box::new(sink), vec![a.clone()], settings, None);
    let rx = m.subscribe();
    play_all(&m, &[a]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::ProgressionChanged(p) if !p.is_playing));
    let cap = cap.lock().unwrap();
    let volume = 10f32.powf((-6.0 + 1.0) / 20.0);
    for (i, s) in cap.samples[..1000].iter().enumerate() {
        let original = (1000 + i) as f32 / 32768.0;
        assert!((s - original * volume).abs() < 1e-6, "sample {i}");
    }
}

#[test]
fn volume_ducking_scales_output() {
    let a = TestTrack::new("a", ramp_wav(8000, 1, 2000, 1000), 250);
    let (sink, cap) = CaptureSink::instant();
    let m = manager_with(Box::new(sink), vec![a.clone()], Default::default(), None);
    m.set_volume(0.25);
    let rx = m.subscribe();
    play_all(&m, &[a]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::ProgressionChanged(p) if !p.is_playing));
    let cap = cap.lock().unwrap();
    assert!((cap.samples[10] - 1010.0 / 32768.0 * 0.25).abs() < 1e-6);
}

#[test]
fn audio_effect_session_events() {
    let a = TestTrack::new("a", ramp_wav(8000, 1, 8000 * 10, 0), 10_000);
    let (sink, _cap) = CaptureSink::realtime(1.0, Duration::from_millis(50));
    let m = manager_with(Box::new(sink), vec![a.clone()], Default::default(), None);
    let rx = m.subscribe();
    play_all(&m, &[a]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::AudioEffectSession { open: true, .. }));
    assert!(m.session_ongoing());
    m.set_playing(false);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::AudioEffectSession { open: false, .. }));
    m.end_session();
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::SessionEnded));
    assert!(!m.session_ongoing());
}

#[test]
fn format_change_drains_before_reconfiguring_realtime() {
    let a = TestTrack::new("a", ramp_wav(16000, 2, 3_200, 0), 200);
    let b = TestTrack::new("b", ramp_wav(8000, 1, 1_600, 3_200), 200);
    let (sink, cap) = CaptureSink::realtime(1.0, Duration::from_millis(150));
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone()], Default::default(), None);
    let rx = m.subscribe();
    play_all(&m, &[a, b]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(0) }));
    let cap = cap.lock().unwrap();
    let configures: Vec<usize> = cap
        .events
        .iter()
        .filter(|(_, e)| matches!(e, CaptureEvent::Configure(_)))
        .map(|(i, _)| *i)
        .collect();
    assert_eq!(configures[1], 3_200 * 2, "all of a was written before reconfiguring");
    // The drain hint precedes the reconfiguration (a's tail was still buffered).
    let drain = cap.events.iter().position(|(_, e)| *e == CaptureEvent::Drain).unwrap();
    let reconf = cap.events.iter().position(|(i, e)| matches!(e, CaptureEvent::Configure(_)) && *i == configures[1]).unwrap();
    assert!(drain < reconf);
    for (i, s) in cap.samples[configures[1]..configures[1] + 1_600].iter().enumerate() {
        assert_eq!(ramp_value(*s), 3_200 + i as u32);
    }
}

#[test]
fn transitions_are_reported_when_audible_not_when_written() {
    let a = TestTrack::new("a", ramp_wav(8000, 1, 2_400, 0), 300);
    let b = TestTrack::new("b", ramp_wav(8000, 1, 8000 * 10, 0), 10_000);
    // 500 ms of buffering: "b" starts being written long before it is heard.
    let (sink, _cap) = CaptureSink::realtime(1.0, Duration::from_millis(500));
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone()], Default::default(), None);
    let rx = m.subscribe();
    let start = std::time::Instant::now();
    play_all(&m, &[a, b]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    let at = start.elapsed().as_millis();
    assert!((250..450).contains(&at), "transition reported at {at} ms (expected ~300)");
    let pos = m.progression().elapsed_position_ms();
    assert!(pos < 150, "position restarts with the new song ({pos})");
    m.set_playing(false);
}

#[test]
fn duck_volume_multiplies_with_volume() {
    let a = TestTrack::new("a", ramp_wav(8000, 1, 2000, 1000), 250);
    let (sink, cap) = CaptureSink::instant();
    let m = manager_with(Box::new(sink), vec![a.clone()], Default::default(), None);
    m.set_volume(0.5);
    m.set_duck_volume(0.2);
    let rx = m.subscribe();
    play_all(&m, &[a]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::ProgressionChanged(p) if !p.is_playing));
    let cap = cap.lock().unwrap();
    assert!((cap.samples[10] - 1010.0 / 32768.0 * 0.1).abs() < 1e-6);
}

#[test]
fn new_playback_progression_starts_at_zero() {
    let a = TestTrack::new("a", ramp_wav(8000, 1, 8000 * 8, 0), 8000);
    let b = TestTrack::new("b", ramp_wav(8000, 1, 8000 * 8, 0), 8000);
    let sink = NullSink::realtime(1.0, Duration::from_millis(50));
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone()], Default::default(), None);
    // Play `a`, then leave it paused near its end.
    play_all(&m, std::slice::from_ref(&a));
    m.seek_to(7000);
    m.set_playing(false);
    wait_until(T, || m.progression().init_position_ms >= 7000);
    for was_playing in [false, true] {
        if was_playing {
            m.set_playing(true);
            m.seek_to(7000);
            wait_until(T, || m.progression().init_position_ms >= 7000);
        }
        // Let the engine's own events for the seek/pause settle first.
        std::thread::sleep(Duration::from_millis(300));
        let rx = m.subscribe();
        // Skip the replayed initial state (new playback, progression, repeat mode).
        wait_event(&rx, T, |e| matches!(e, PlaybackEvent::RepeatModeChanged(_)));
        m.play(PlaybackCommand::new(None, None, vec![b.clone()], false).unwrap());
        // Every progression published up to (and right after) the new playback is at the start.
        let mut seen_new = false;
        let mut checked = 0;
        while let Ok(e) = rx.recv_timeout(Duration::from_millis(200)) {
            match e {
                PlaybackEvent::NewPlayback { .. } => seen_new = true,
                PlaybackEvent::ProgressionChanged(p) => {
                    assert!(p.init_position_ms < 1000, "was_playing={was_playing}: stale position {}", p.init_position_ms);
                    checked += 1;
                }
                _ => {}
            }
            if seen_new && checked > 0 {
                break;
            }
        }
        assert!(seen_new && checked > 0, "was_playing={was_playing}");
    }
}

#[test]
fn repeat_one_turned_off_after_the_repeat_was_buffered_plays_the_next_song() {
    // With repeat one, the repeat of "a" is written ahead of its end; turning repeat off in
    // those last moments must still make "b" follow (the repeat already written is rewritten).
    let a = TestTrack::new("a", ramp_wav(8000, 1, 8000, 0), 1000);
    let b = TestTrack::new("b", ramp_wav(8000, 1, 8000, 10_000), 1000);
    let (sink, cap) = CaptureSink::realtime(1.0, Duration::from_millis(400));
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone()], Default::default(), None);
    m.set_repeat_mode(RepeatMode::Track);
    let rx = m.subscribe();
    play_all(&m, &[a, b]);
    m.seek_to(800);
    // By now the repeat of "a" was written after it (the buffer reaches past a's end).
    std::thread::sleep(Duration::from_millis(100));
    m.set_repeat_mode(RepeatMode::None);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    assert_eq!(m.current_song().unwrap().uid, "b");
    std::thread::sleep(Duration::from_millis(150));
    m.set_playing(false);
    let samples = after_last_discontinuity(&cap.lock().unwrap());
    let first_b = samples.iter().position(|s| (10_000..18_000).contains(&ramp_value(*s))).unwrap();
    assert_eq!(ramp_value(samples[first_b]), 10_000);
    assert_eq!(ramp_value(samples[first_b - 1]), 7_999, "a → b contiguously");
    // "a" was not started again after its end.
    assert!(samples[..first_b].windows(2).all(|w| ramp_value(w[1]) == ramp_value(w[0]) + 1));
}

/// A fallback decoder for `.fake` media whose streams misbehave as configured.
struct TrickyDecoder {
    channels: u16,
    /// Panic in `open`.
    panic_open: bool,
    /// Panic in `read` after this many frames.
    panic_read_after: Option<u64>,
    /// Sleep in `open` (a slow file system / codec).
    open_delay: Duration,
    opened_at: Mutex<Vec<std::time::Instant>>,
}

impl TrickyDecoder {
    fn new(channels: u16) -> Self {
        Self { channels, panic_open: false, panic_read_after: None, open_delay: Duration::ZERO, opened_at: Mutex::new(Vec::new()) }
    }
}

struct TrickyStream {
    channels: u16,
    pos: u64,
    len: u64,
    panic_after: Option<u64>,
}

impl DecodedStream for TrickyStream {
    fn format(&self) -> StreamFormat {
        StreamFormat { sample_rate: 8000, channels: self.channels }
    }
    fn duration_frames(&self) -> Option<u64> {
        Some(self.len)
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Result<bool, StreamError> {
        if self.panic_after.is_some_and(|p| self.pos >= p) {
            panic!("malformed packet");
        }
        if self.pos >= self.len {
            return Ok(false);
        }
        let n = 256.min(self.len - self.pos);
        for _ in 0..n {
            for c in 0..self.channels {
                // Even channels carry 0.25, odd ones 0.5, so a downmix is recognizable.
                out.push(if c % 2 == 0 { 0.25 } else { 0.5 });
            }
        }
        self.pos += n;
        Ok(true)
    }
    fn seek(&mut self, frame: u64) -> Result<(), StreamError> {
        self.pos = frame;
        Ok(())
    }
}

impl FallbackDecoder for TrickyDecoder {
    fn open(&self, media: &dyn TrackMedia) -> Result<Box<dyn DecodedStream>, StreamError> {
        if media.extension() != Some("fake") {
            return Err(StreamError::Unsupported("not fake".into()));
        }
        self.opened_at.lock().unwrap().push(std::time::Instant::now());
        std::thread::sleep(self.open_delay);
        if self.panic_open {
            panic!("decoder bug while probing");
        }
        Ok(Box::new(TrickyStream { channels: self.channels, pos: 0, len: 8000, panic_after: self.panic_read_after }))
    }
}

fn fake_track(uid: &str) -> Arc<TestTrack> {
    TestTrack::with_uri(uid, &format!("content://media/{uid}.fake"), b"not a real container".repeat(20), 1000)
}

#[test]
fn decoder_panic_while_reading_skips_to_next() {
    let bad = fake_track("bad");
    let good = TestTrack::new("good", ramp_wav(8000, 1, 8000 * 30, 0), 30_000);
    let decoder = TrickyDecoder { panic_read_after: Some(1000), ..TrickyDecoder::new(1) };
    let (sink, _cap) = CaptureSink::realtime(1.0, Duration::from_millis(50));
    let m = manager_with(Box::new(sink), vec![bad.clone(), good.clone()], Default::default(), Some(Arc::new(decoder)));
    let rx = m.subscribe();
    play_all(&m, &[bad, good]);
    match wait_event(&rx, T, |e| matches!(e, PlaybackEvent::PlaybackError { .. })) {
        PlaybackEvent::PlaybackError { uid, .. } => assert_eq!(uid, "bad"),
        _ => unreachable!(),
    }
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    // The engine thread survived the panic and plays on.
    wait_until(T, || m.progression().is_advancing);
    assert_eq!(m.current_song().unwrap().uid, "good");
    m.set_playing(false);
}

#[test]
fn decoder_panic_while_opening_skips_to_next() {
    let bad = fake_track("bad");
    let good = TestTrack::new("good", ramp_wav(8000, 1, 8000 * 30, 0), 30_000);
    let decoder = TrickyDecoder { panic_open: true, ..TrickyDecoder::new(1) };
    let (sink, _cap) = CaptureSink::realtime(1.0, Duration::from_millis(50));
    let m = manager_with(Box::new(sink), vec![bad.clone(), good.clone()], Default::default(), Some(Arc::new(decoder)));
    let rx = m.subscribe();
    play_all(&m, &[bad, good]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::PlaybackError { uid, .. } if uid == "bad"));
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    wait_until(T, || m.progression().is_advancing);
    m.set_playing(false);
}

#[test]
fn more_than_eight_channels_are_downmixed_to_stereo() {
    let wide = fake_track("wide");
    let (sink, cap) = CaptureSink::instant();
    let m = manager_with(Box::new(sink), vec![wide.clone()], Default::default(), Some(Arc::new(TrickyDecoder::new(10))));
    let rx = m.subscribe();
    play_all(&m, &[wide]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::ProgressionChanged(p) if !p.is_playing));
    let cap = cap.lock().unwrap();
    assert_eq!(cap.formats(), vec![SinkFormat { sample_rate: 8000, channels: 2 }]);
    assert_eq!(cap.samples.len(), 8000 * 2);
    assert!((cap.samples[0] - 0.25).abs() < 1e-6 && (cap.samples[1] - 0.5).abs() < 1e-6);
}

#[test]
fn next_item_is_opened_well_before_the_current_one_ends() {
    // The next item opens slowly; it must be opened while the current one still plays, not at
    // its end (where the stall would starve the sink and break gapless playback).
    let a = TestTrack::new("a", ramp_wav(8000, 1, 8000, 0), 1000);
    let next = fake_track("next");
    let decoder = Arc::new(TrickyDecoder { open_delay: Duration::from_millis(300), ..TrickyDecoder::new(1) });
    let (sink, cap) = CaptureSink::realtime(1.0, Duration::from_millis(100));
    let m = manager_with(Box::new(sink), vec![a.clone(), next.clone()], Default::default(), Some(decoder.clone()));
    let rx = m.subscribe();
    let start = std::time::Instant::now();
    play_all(&m, &[a, next]);
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    let opened = decoder.opened_at.lock().unwrap().clone();
    assert!(!opened.is_empty());
    let at = opened[0].duration_since(start);
    assert!(at < Duration::from_millis(500), "opened {at:?} after the start of a 1 s song");
    m.set_playing(false);
    // Gapless: a's last frame is directly followed by the next item's audio.
    let cap = cap.lock().unwrap();
    let last_a = cap.samples.iter().position(|s| ramp_value(*s) == 7_999).unwrap();
    assert!((cap.samples[last_a + 1] - 0.25).abs() < 1e-6);
}

/// A sink whose writes fail while `fail` is set.
struct FlakySink {
    inner: NullSink,
    fail: Arc<std::sync::atomic::AtomicBool>,
    errors: Arc<std::sync::atomic::AtomicU32>,
    configures: Arc<std::sync::atomic::AtomicU32>,
}

impl AudioSink for FlakySink {
    fn configure(&mut self, format: SinkFormat) -> Result<(), SinkError> {
        self.configures.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.configure(format)
    }
    fn write(&mut self, samples: &[f32]) -> Result<usize, SinkError> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            self.errors.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Err(SinkError("dead object".into()));
        }
        self.inner.write(samples)
    }
    fn play(&mut self) {
        self.inner.play()
    }
    fn pause(&mut self) {
        self.inner.pause()
    }
    fn flush(&mut self) {
        self.inner.flush()
    }
    fn drain(&mut self) {
        self.inner.drain()
    }
    fn played_frames(&self) -> u64 {
        self.inner.played_frames()
    }
}

#[test]
fn failing_sink_backs_off_and_recovers() {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    let a = TestTrack::new("a", ramp_wav(8000, 1, 8000 * 2, 0), 2000);
    let b = TestTrack::new("b", ramp_wav(8000, 1, 800, 0), 100);
    let fail = Arc::new(AtomicBool::new(false));
    let errors = Arc::new(AtomicU32::new(0));
    let configures = Arc::new(AtomicU32::new(0));
    let sink = FlakySink {
        inner: NullSink::realtime(1.0, Duration::from_millis(50)),
        fail: fail.clone(),
        errors: errors.clone(),
        configures: configures.clone(),
    };
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone()], Default::default(), None);
    let rx = m.subscribe();
    play_all(&m, &[a, b]);
    std::thread::sleep(Duration::from_millis(300));
    let before = m.progression().elapsed_position_ms();
    fail.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(1000));
    // Backoff (100, 200, 400, 800 ms...): a handful of attempts, not one every few ms.
    let n = errors.load(Ordering::SeqCst);
    assert!((1..=6).contains(&n), "{n} failed writes in a second");
    fail.store(false, Ordering::SeqCst);
    // The output is rebuilt (configured again) and playback goes on from where it was.
    wait_until(T, || configures.load(Ordering::SeqCst) >= 2 && m.progression().is_advancing);
    let after = m.progression().elapsed_position_ms();
    assert!(after + 100 >= before, "position went back from {before} to {after}");
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    m.set_playing(false);
}
/// A sink with a big buffer that wants to be left alone while it is full. Counts the looks at its
/// clock and the volumes it gets.
struct LazySink {
    inner: NullSink,
    looks: Arc<std::sync::atomic::AtomicU32>,
    volumes: Arc<Mutex<Vec<f32>>>,
}

impl AudioSink for LazySink {
    fn configure(&mut self, format: SinkFormat) -> Result<(), SinkError> {
        self.inner.configure(format)
    }
    fn write(&mut self, samples: &[f32]) -> Result<usize, SinkError> {
        self.inner.write(samples)
    }
    fn refill_after(&self) -> Duration {
        Duration::from_millis(500)
    }
    fn play(&mut self) {
        self.inner.play()
    }
    fn pause(&mut self) {
        self.inner.pause()
    }
    fn flush(&mut self) {
        self.inner.flush()
    }
    fn played_frames(&self) -> u64 {
        self.looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.played_frames()
    }
    fn set_volume(&mut self, volume: f32) -> bool {
        self.volumes.lock().unwrap().push(volume);
        true
    }
}

/// With the screen off the processor should sleep between refills; what the user does and the end
/// of a song still get through at once.
#[test]
fn the_engine_sleeps_while_the_sink_is_full() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let a = TestTrack::new("a", ramp_wav(8000, 1, 8000 * 4, 0), 4000);
    let b = TestTrack::new("b", ramp_wav(8000, 1, 8000 * 3, 0), 3000);
    let (looks, volumes) = (Arc::new(AtomicU32::new(0)), Arc::new(Mutex::new(Vec::new())));
    let sink = LazySink {
        inner: NullSink::realtime(1.0, Duration::from_millis(1000)),
        looks: looks.clone(),
        volumes: volumes.clone(),
    };
    let m = manager_with(Box::new(sink), vec![a.clone(), b.clone()], Default::default(), None);
    let rx = m.subscribe();
    play_all(&m, &[a, b]);
    wait_until(T, || m.progression().is_advancing);
    let start = Instant::now();
    std::thread::sleep(Duration::from_millis(1500));
    let before = looks.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(1000));
    let n = looks.load(Ordering::SeqCst) - before;
    assert!(n < 60, "looked at the clock {n} times in a second");
    // A volume change does not wait for the next refill.
    m.set_duck_volume(0.25);
    let asked = Instant::now();
    wait_until(T, || volumes.lock().unwrap().last() == Some(&0.25));
    assert!(asked.elapsed() < Duration::from_millis(200), "ducking took {:?}", asked.elapsed());
    // Nor does the switch to the next song.
    wait_event(&rx, T, |e| matches!(e, PlaybackEvent::IndexMoved { index: Some(1) }));
    let at = start.elapsed();
    assert!((Duration::from_millis(3700)..Duration::from_millis(4300)).contains(&at), "the next song came after {at:?}");
    m.set_playing(false);
}
