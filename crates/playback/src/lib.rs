//! # Coverture playback
//!
//! The playback layer of Coverture, ported from Auxio 4.1.5 (`org.oxycblt.auxio.playback`) to
//! pure Rust. It replaces Media3/ExoPlayer with its own engine:
//!
//! * [`engine`]: a decoder + output thread built on symphonia (MP1/2/3, AAC, ALAC, FLAC, Vorbis,
//!   PCM, ADPCM in WAV/AIFF/CAF/MP4/MKV/Ogg), with a pluggable [`FallbackDecoder`] for codecs
//!   symphonia lacks (Opus, ...), gapless transitions (encoder delay/padding trimming, next track
//!   pre-opened and written seamlessly), sink reconfiguration on format changes, seeking, and an
//!   [`AudioSink`] abstraction for the platform output.
//! * [`PlaybackStateManager`]: the queue (with `BetterShuffleOrder`), repeat modes, every queue
//!   command of the original (`play`, `next`, `prev`, `goto`, `play_next`, `add_to_queue`,
//!   `move_queue_item`, `remove_queue_item`, shuffle), deferred playback, change notifications
//!   ([`PlaybackEvent`] / [`PlaybackListener`]) and state persistence ([`persist`]).
//! * [`replaygain`]: the ReplayGain resolution and processing maths.
//! * [`service`]: the platform-independent parts of the playback service (auto-stop, start
//!   reasons).
//!
//! The music library is not a dependency: the app layer implements [`Track`] for its songs and
//! [`PlaybackHost`] for library access.

#![warn(missing_docs)]

pub mod command;
pub mod engine;
pub mod event;
mod manager;
pub mod persist;
pub mod progression;
pub mod queue;
pub mod replaygain;
pub mod service;
pub mod settings;
pub mod shuffle;
pub mod track;

pub use command::{DeferredPlayback, PlaybackCommand, ShuffleMode};
pub use engine::{
    AudioSink, CaptureSink, DecodedStream, FallbackDecoder, NullSink, SinkError, SinkFormat,
    StreamError, StreamFormat,
};
#[cfg(all(feature = "desktop", windows))]
pub use engine::desktop::DesktopSink;
pub use event::{
    PlaybackEvent, PlaybackListener, PlaybackSnapshot, QueueChange, QueueChangeType, QueueList,
    UpdateInstructions,
};
pub use manager::{
    PlaybackConfig, PlaybackHost, PlaybackStateManager, MAX_SEEK_TO_PREVIOUS_POSITION_MS,
    SAVE_BUFFER, STEP_INCREMENT_MS,
};
pub use persist::{PersistenceRepository, RawSavedState, SavedState};
pub use progression::Progression;
pub use queue::RawQueue;
pub use replaygain::{ReplayGainMode, ReplayGainPreAmp};
pub use settings::{ActionMode, PlaySong, PlaybackSettings, RepeatMode};
pub use track::{MediaSource, Parent, ParentKind, ReplayGainAdjustment, Track, TrackMedia};
