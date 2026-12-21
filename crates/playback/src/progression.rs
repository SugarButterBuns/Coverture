//! Port of `Progression`: a snapshot of play state + position that can be extrapolated.

use std::time::{Duration, Instant};

/// The play state of the player at a point in time.
///
/// Equality ignores the creation time, so functionally identical states compare equal.
#[derive(Clone, Copy, Debug)]
pub struct Progression {
    /// Whether the player is playing, or set to play when ready (the user's intent).
    pub is_playing: bool,
    /// Whether audio is actually advancing right now (false while buffering/stalled or paused).
    pub is_advancing: bool,
    /// The position when this snapshot was created, in milliseconds.
    pub init_position_ms: u64,
    /// When this snapshot was created (monotonic clock).
    pub created_at: Instant,
}

impl PartialEq for Progression {
    fn eq(&self, other: &Self) -> bool {
        self.is_playing == other.is_playing
            && self.is_advancing == other.is_advancing
            && self.init_position_ms == other.init_position_ms
    }
}

impl Eq for Progression {}

impl Progression {
    /// Create a new snapshot. Advancing implies playing (`isPlaying && isAdvancing`).
    pub fn from(is_playing: bool, is_advancing: bool, position_ms: u64) -> Self {
        Self {
            is_playing,
            is_advancing: is_playing && is_advancing,
            init_position_ms: position_ms,
            created_at: Instant::now(),
        }
    }

    /// The "nothing playing" state.
    pub fn nil() -> Self {
        Self::from(false, false, 0)
    }

    /// The current position: the original position plus the elapsed time if advancing.
    pub fn elapsed_position_ms(&self) -> u64 {
        self.elapsed_position_ms_at(Instant::now())
    }

    /// Like [`elapsed_position_ms`](Self::elapsed_position_ms) at a given instant.
    pub fn elapsed_position_ms_at(&self, now: Instant) -> u64 {
        if self.is_advancing {
            self.init_position_ms + now.saturating_duration_since(self.created_at).as_millis() as u64
        } else {
            self.init_position_ms
        }
    }

    /// The playback speed to report to a media session: `1.0` if advancing, `0.0` otherwise.
    /// (The session "state" should be `PLAYING` iff [`is_playing`](Self::is_playing), since it
    /// represents the user's intent.)
    pub fn session_speed(&self) -> f32 {
        if self.is_advancing { 1.0 } else { 0.0 }
    }

    /// How long ago this snapshot was taken. A platform media session wants an update time on its
    /// own clock (e.g. Android `SystemClock.elapsedRealtime() - age()`).
    pub fn age(&self) -> Duration {
        self.created_at.elapsed()
    }
}
