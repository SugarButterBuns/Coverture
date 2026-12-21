//! ReplayGain: mode/pre-amp settings, gain resolution and the sample processor (port of
//! `ReplayGainAudioProcessor`).
//!
//! Like the original, the gain is applied to the PCM data itself (so positive gains work), with
//! clamping to the representable range to avoid wrap-around pops.

use crate::settings::int_codes;
use crate::track::{Parent, ParentKind, ReplayGainAdjustment, Track};

/// The ReplayGain strategy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReplayGainMode {
    /// Ignore ReplayGain tags. The "without tags" pre-amp still applies, as in the original (see
    /// [`resolve_gain_db`]).
    Off,
    /// Apply the track gain, falling back to the album gain.
    Track,
    /// Apply the album gain, falling back to the track gain.
    Album,
    /// Apply the album gain only when playing from the song's album, track gain otherwise.
    #[default]
    Dynamic,
}

impl ReplayGainMode {
    /// The integer code of this mode.
    pub fn int_code(self) -> i32 {
        match self {
            ReplayGainMode::Off => int_codes::REPLAY_GAIN_MODE_OFF,
            ReplayGainMode::Track => int_codes::REPLAY_GAIN_MODE_TRACK,
            ReplayGainMode::Album => int_codes::REPLAY_GAIN_MODE_ALBUM,
            ReplayGainMode::Dynamic => int_codes::REPLAY_GAIN_MODE_DYNAMIC,
        }
    }

    /// Parse an integer code. Returns `None` if invalid.
    pub fn from_int_code(code: i32) -> Option<Self> {
        match code {
            int_codes::REPLAY_GAIN_MODE_OFF => Some(ReplayGainMode::Off),
            int_codes::REPLAY_GAIN_MODE_TRACK => Some(ReplayGainMode::Track),
            int_codes::REPLAY_GAIN_MODE_ALBUM => Some(ReplayGainMode::Album),
            int_codes::REPLAY_GAIN_MODE_DYNAMIC => Some(ReplayGainMode::Dynamic),
            _ => None,
        }
    }
}

/// The ReplayGain pre-amp configuration, in dB.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReplayGainPreAmp {
    /// Pre-amp used when a ReplayGain adjustment was resolved.
    pub with: f32,
    /// Pre-amp used when no adjustment was resolved (no tags, or mode off).
    pub without: f32,
}

/// Resolve the total adjustment in dB for a track, exactly as `applyReplayGain` does:
///
/// * `Off` → no adjustment; `Track` → track ?: album; `Album` → album ?: track;
///   `Dynamic` → album if `in_album_context`, else track.
/// * If an adjustment was resolved, add `pre_amp.with`; otherwise use `pre_amp.without`.
///
/// Note that in `Off` mode the "without tags" pre-amp is still applied, as in the original.
pub fn resolve_gain_db(
    mode: ReplayGainMode,
    pre_amp: ReplayGainPreAmp,
    gain: ReplayGainAdjustment,
    in_album_context: bool,
) -> f32 {
    let resolved = match mode {
        ReplayGainMode::Off => None,
        ReplayGainMode::Track => gain.track.or(gain.album),
        ReplayGainMode::Album => gain.album.or(gain.track),
        ReplayGainMode::Dynamic => gain.album.filter(|_| in_album_context).or(gain.track),
    };
    match resolved {
        Some(adjustment) => adjustment + pre_amp.with,
        None => pre_amp.without,
    }
}

/// Whether `track` is being played from its own album (the `DYNAMIC` condition
/// `parent is Album && currentSong.album == parent`).
pub fn in_album_context<T: Track>(track: &T, parent: Option<&Parent>) -> bool {
    match (parent, track.album_uid()) {
        (Some(p), Some(album)) => p.kind == ParentKind::Album && p.uid == album,
        _ => false,
    }
}

/// Convert a dB adjustment into a linear volume factor: `10^(db / 20)`.
pub fn db_to_volume(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// The linear ReplayGain volume for `track` (or `1.0` if `track` is `None`, as when nothing is
/// playing).
pub fn track_volume<T: Track>(
    track: Option<&T>,
    parent: Option<&Parent>,
    mode: ReplayGainMode,
    pre_amp: ReplayGainPreAmp,
) -> f32 {
    match track {
        None => 1.0,
        Some(t) => {
            db_to_volume(resolve_gain_db(mode, pre_amp, t.replay_gain(), in_album_context(t, parent)))
        }
    }
}

/// Apply a linear volume to interleaved `f32` samples, clamping to `[-1, 1]`. A volume of exactly
/// `1.0` is a no-op (as in the original, which copies the data unchanged).
pub fn apply_volume_f32(samples: &mut [f32], volume: f32) {
    if volume == 1.0 {
        return;
    }
    for s in samples {
        *s = (*s * volume).clamp(-1.0, 1.0);
    }
}

/// Apply a linear volume to 16-bit PCM samples exactly like `ReplayGainAudioProcessor.queueInput`:
/// `(sample * volume).toInt()` (truncation toward zero), clamped to the `i16` range.
pub fn apply_volume_i16(samples: &mut [i16], volume: f32) {
    if volume == 1.0 {
        return;
    }
    for s in samples {
        // Kotlin's Float.toInt() truncates toward zero and saturates; `as i32` does the same.
        let v = (*s as f32 * volume) as i32;
        *s = v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    }
}
