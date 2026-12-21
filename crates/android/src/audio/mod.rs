//! Audio output for the playback engine.
//!
//! * [`AudioTrackSink`]: `playback::AudioSink` on `android.media.AudioTrack`.
//! * [`MediaCodecDecoder`]: `playback::FallbackDecoder` on NDK `AMediaExtractor`/`AMediaCodec`.
//! * [`AudioFocus`], [`on_becoming_noisy`], [`broadcast_audio_effect_session`]: the system
//!   integration Auxio's `ExoPlaybackStateHolder` / `SystemPlaybackReceiver` provided.
//!
//! Typical wiring (in the playback service):
//!
//! ```ignore
//! let sink = AudioTrackSink::new()?;
//! let session = sink.session_id();
//! let config = PlaybackConfig { fallback_decoder: Some(Arc::new(MediaCodecDecoder::new())), ..Default::default() };
//! let manager = PlaybackStateManager::new(Box::new(sink), host, config);
//! let focus = AudioFocus::new(Arc::new(MyFocusPlayer(manager.clone())));
//! // On play: if focus.request() { manager.set_playing(true) }
//! // PlaybackListener::on_audio_effect_session(open, id) → broadcast_audio_effect_session(open, id)
//! let _noisy = on_becoming_noisy(move || manager.set_playing(false))?;
//! ```

mod decoder;
mod focus;
mod sink;

pub use decoder::MediaCodecDecoder;
pub use focus::{AudioFocus, DUCK_VOLUME, FocusPlayer, broadcast_audio_effect_session, equalizer_intent, media_attributes, on_becoming_noisy};
pub use sink::AudioTrackSink;
