//! Change notifications from the [`PlaybackStateManager`](crate::PlaybackStateManager) (the
//! original `PlaybackStateManager.Listener` callbacks), and the full state snapshot.

use std::sync::Arc;

use crate::progression::Progression;
use crate::settings::RepeatMode;
use crate::track::Parent;

/// An immutable, cheaply clonable list of songs in play order.
pub type QueueList<T> = Arc<Vec<Arc<T>>>;

/// How a list UI should update itself (the subset of the original `UpdateInstructions` used by
/// playback).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateInstructions {
    /// Replace everything from `from` onwards.
    Replace {
        /// First replaced position.
        from: usize,
    },
    /// `size` items were inserted at `at`.
    Add {
        /// Insertion position.
        at: usize,
        /// Number of inserted items.
        size: usize,
    },
    /// An item moved from `from` to `to`.
    Move {
        /// Source position.
        from: usize,
        /// Destination position.
        to: usize,
    },
    /// `size` items were removed at `at`.
    Remove {
        /// Removal position.
        at: usize,
        /// Number of removed items.
        size: usize,
    },
}

/// What kind of queue change happened (port of `QueueChange.Type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueChangeType {
    /// Only the mapping changed.
    Mapping,
    /// The mapping changed and the index changed to stay aligned with it.
    Index,
    /// The current song changed (possibly with the mapping and index).
    Song,
}

/// A queue change (port of `QueueChange`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueChange {
    /// The kind of change.
    pub kind: QueueChangeType,
    /// How to update a list displaying the queue.
    pub instructions: UpdateInstructions,
}

/// A playback state change notification.
pub enum PlaybackEvent<T> {
    /// The current position in the queue moved (the song changed), nothing else changed.
    IndexMoved {
        /// The new index.
        index: Option<usize>,
    },
    /// The queue changed as described by `change` (play next, add, move, remove).
    QueueChanged {
        /// The new queue.
        queue: QueueList<T>,
        /// The new index.
        index: Option<usize>,
        /// What changed.
        change: QueueChange,
    },
    /// The queue was reordered (shuffled/unshuffled) but the current song did not change.
    QueueReordered {
        /// The new queue.
        queue: QueueList<T>,
        /// The new index.
        index: Option<usize>,
        /// Whether the queue is now shuffled.
        is_shuffled: bool,
    },
    /// A completely new playback configuration was created (or restored).
    NewPlayback {
        /// What is being played from.
        parent: Option<Parent>,
        /// The new queue.
        queue: QueueList<T>,
        /// The index of the current song.
        index: Option<usize>,
        /// Whether the queue is shuffled.
        is_shuffled: bool,
    },
    /// The play state or position changed discontinuously.
    ProgressionChanged(Progression),
    /// The repeat mode changed.
    RepeatModeChanged(RepeatMode),
    /// The playback session ended (the platform should leave the foreground and remove its
    /// notification).
    SessionEnded,
    /// Coverture extension (done inside the original holder): an audio-effect control session
    /// should be opened (`ACTION_OPEN_AUDIO_EFFECT_CONTROL_SESSION`, when play-when-ready turns on)
    /// or closed (`ACTION_CLOSE_...`, when it turns off), for external equalizers.
    AudioEffectSession {
        /// Open (`true`) or close (`false`).
        open: bool,
        /// The sink's audio session id.
        audio_session_id: Option<i32>,
    },
    /// Coverture extension: a track could not be played (the player skips to the next song, as
    /// the original did). Useful for logging or a toast.
    PlaybackError {
        /// The UID of the failed song.
        uid: String,
        /// A description of the error.
        message: String,
    },
}

impl<T> Clone for PlaybackEvent<T> {
    fn clone(&self) -> Self {
        match self {
            Self::IndexMoved { index } => Self::IndexMoved { index: *index },
            Self::QueueChanged { queue, index, change } => {
                Self::QueueChanged { queue: queue.clone(), index: *index, change: *change }
            }
            Self::QueueReordered { queue, index, is_shuffled } => {
                Self::QueueReordered { queue: queue.clone(), index: *index, is_shuffled: *is_shuffled }
            }
            Self::NewPlayback { parent, queue, index, is_shuffled } => Self::NewPlayback {
                parent: parent.clone(),
                queue: queue.clone(),
                index: *index,
                is_shuffled: *is_shuffled,
            },
            Self::ProgressionChanged(p) => Self::ProgressionChanged(*p),
            Self::RepeatModeChanged(r) => Self::RepeatModeChanged(*r),
            Self::SessionEnded => Self::SessionEnded,
            Self::AudioEffectSession { open, audio_session_id } => {
                Self::AudioEffectSession { open: *open, audio_session_id: *audio_session_id }
            }
            Self::PlaybackError { uid, message } => {
                Self::PlaybackError { uid: uid.clone(), message: message.clone() }
            }
        }
    }
}

impl<T> std::fmt::Debug for PlaybackEvent<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IndexMoved { index } => write!(f, "IndexMoved({index:?})"),
            Self::QueueChanged { queue, index, change } => {
                write!(f, "QueueChanged(len={}, index={index:?}, {change:?})", queue.len())
            }
            Self::QueueReordered { queue, index, is_shuffled } => {
                write!(f, "QueueReordered(len={}, index={index:?}, shuffled={is_shuffled})", queue.len())
            }
            Self::NewPlayback { parent, queue, index, is_shuffled } => write!(
                f,
                "NewPlayback(parent={parent:?}, len={}, index={index:?}, shuffled={is_shuffled})",
                queue.len()
            ),
            Self::ProgressionChanged(p) => write!(f, "ProgressionChanged({p:?})"),
            Self::RepeatModeChanged(r) => write!(f, "RepeatModeChanged({r:?})"),
            Self::SessionEnded => write!(f, "SessionEnded"),
            Self::AudioEffectSession { open, audio_session_id } => {
                write!(f, "AudioEffectSession(open={open}, id={audio_session_id:?})")
            }
            Self::PlaybackError { uid, message } => write!(f, "PlaybackError({uid}: {message})"),
        }
    }
}

/// Callback-style listener (port of `PlaybackStateManager.Listener`). All methods default to no-ops.
///
/// Callbacks are invoked on whichever thread caused the change, *outside* the manager's internal
/// lock, in the order the changes happened; calling back into the manager from a callback is
/// allowed (resulting notifications are delivered after the current one).
#[allow(unused_variables)]
pub trait PlaybackListener<T>: Send + Sync {
    /// See [`PlaybackEvent::IndexMoved`].
    fn on_index_moved(&self, index: Option<usize>) {}
    /// See [`PlaybackEvent::QueueChanged`].
    fn on_queue_changed(&self, queue: &QueueList<T>, index: Option<usize>, change: QueueChange) {}
    /// See [`PlaybackEvent::QueueReordered`].
    fn on_queue_reordered(&self, queue: &QueueList<T>, index: Option<usize>, is_shuffled: bool) {}
    /// See [`PlaybackEvent::NewPlayback`].
    fn on_new_playback(
        &self,
        parent: Option<&Parent>,
        queue: &QueueList<T>,
        index: Option<usize>,
        is_shuffled: bool,
    ) {
    }
    /// See [`PlaybackEvent::ProgressionChanged`].
    fn on_progression_changed(&self, progression: Progression) {}
    /// See [`PlaybackEvent::RepeatModeChanged`].
    fn on_repeat_mode_changed(&self, repeat_mode: RepeatMode) {}
    /// See [`PlaybackEvent::SessionEnded`].
    fn on_session_ended(&self) {}
    /// See [`PlaybackEvent::AudioEffectSession`].
    fn on_audio_effect_session(&self, open: bool, audio_session_id: Option<i32>) {}
    /// See [`PlaybackEvent::PlaybackError`].
    fn on_playback_error(&self, uid: &str, message: &str) {}
}

pub(crate) fn dispatch<T>(listener: &dyn PlaybackListener<T>, event: &PlaybackEvent<T>) {
    match event {
        PlaybackEvent::IndexMoved { index } => listener.on_index_moved(*index),
        PlaybackEvent::QueueChanged { queue, index, change } => {
            listener.on_queue_changed(queue, *index, *change)
        }
        PlaybackEvent::QueueReordered { queue, index, is_shuffled } => {
            listener.on_queue_reordered(queue, *index, *is_shuffled)
        }
        PlaybackEvent::NewPlayback { parent, queue, index, is_shuffled } => {
            listener.on_new_playback(parent.as_ref(), queue, *index, *is_shuffled)
        }
        PlaybackEvent::ProgressionChanged(p) => listener.on_progression_changed(*p),
        PlaybackEvent::RepeatModeChanged(r) => listener.on_repeat_mode_changed(*r),
        PlaybackEvent::SessionEnded => listener.on_session_ended(),
        PlaybackEvent::AudioEffectSession { open, audio_session_id } => {
            listener.on_audio_effect_session(*open, *audio_session_id)
        }
        PlaybackEvent::PlaybackError { uid, message } => listener.on_playback_error(uid, message),
    }
}

/// A full copy of the playback state as mirrored by the manager (what a UI, widget or media
/// session needs).
pub struct PlaybackSnapshot<T> {
    /// Play state and position.
    pub progression: Progression,
    /// The repeat mode.
    pub repeat_mode: RepeatMode,
    /// What is being played from.
    pub parent: Option<Parent>,
    /// The queue in play order.
    pub queue: QueueList<T>,
    /// The index of the current song in `queue`.
    pub index: Option<usize>,
    /// Whether the queue is shuffled.
    pub is_shuffled: bool,
    /// The audio session id of the output, if any (for external equalizers).
    pub audio_session_id: Option<i32>,
    /// Whether a playback session is ongoing (playback was started and the session was not
    /// ended): the platform should keep its media notification / foreground state.
    pub session_ongoing: bool,
}

impl<T> PlaybackSnapshot<T> {
    /// The current song.
    pub fn current_song(&self) -> Option<&Arc<T>> {
        self.index.and_then(|i| self.queue.get(i))
    }
}

impl<T> Clone for PlaybackSnapshot<T> {
    fn clone(&self) -> Self {
        Self {
            progression: self.progression,
            repeat_mode: self.repeat_mode,
            parent: self.parent.clone(),
            queue: self.queue.clone(),
            index: self.index,
            is_shuffled: self.is_shuffled,
            audio_session_id: self.audio_session_id,
            session_ongoing: self.session_ongoing,
        }
    }
}
