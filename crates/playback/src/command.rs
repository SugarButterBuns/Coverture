//! Playback commands (port of `PlaybackCommand`, `ShuffleMode`, `DeferredPlayback`).

use std::sync::Arc;

use crate::track::{Parent, Track};

/// How a new playback should be shuffled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShuffleMode {
    /// Shuffle.
    On,
    /// Do not shuffle.
    Off,
    /// Shuffle if "keep shuffle" is enabled and the current queue is shuffled.
    Implicit,
}

impl ShuffleMode {
    /// Resolve to a concrete choice (`PlaybackCommandFactoryImpl.isShuffled`).
    pub fn resolve(self, keep_shuffle: bool, currently_shuffled: bool) -> bool {
        match self {
            ShuffleMode::On => true,
            ShuffleMode::Off => false,
            ShuffleMode::Implicit => keep_shuffle && currently_shuffled,
        }
    }
}

/// Parameters of a new playback (port of `PlaybackCommand`).
///
/// The app layer builds these the way `PlaybackCommandFactoryImpl` does: it picks the song list
/// (all songs, an album, an artist, a genre, a playlist, or an arbitrary list), sorts it with the
/// user's list sort, and resolves [`ShuffleMode`] (see
/// [`PlaybackStateManager::resolve_shuffle`](crate::PlaybackStateManager::resolve_shuffle)).
pub struct PlaybackCommand<T> {
    /// The song to start with, or `None` to start with the first song of the (possibly shuffled)
    /// queue.
    pub song: Option<Arc<T>>,
    /// What is being played from; `None` for "all songs" or an arbitrary list.
    pub parent: Option<Parent>,
    /// The songs of the new queue, in order.
    pub queue: Vec<Arc<T>>,
    /// Whether to shuffle.
    pub shuffled: bool,
}

impl<T> Clone for PlaybackCommand<T> {
    fn clone(&self) -> Self {
        Self {
            song: self.song.clone(),
            parent: self.parent.clone(),
            queue: self.queue.clone(),
            shuffled: self.shuffled,
        }
    }
}

impl<T: Track> std::fmt::Debug for PlaybackCommand<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Only show the queue size, like the original.
        write!(
            f,
            "PlaybackCommand(song={:?}, parent={:?}, queue={} songs, shuffled={})",
            self.song.as_ref().map(|s| s.uid()),
            self.parent,
            self.queue.len(),
            self.shuffled
        )
    }
}

impl<T: Track> PlaybackCommand<T> {
    /// Create a validated command: returns `None` if `queue` is empty or `song` is not in it
    /// (as the original factory does).
    pub fn new(
        song: Option<Arc<T>>,
        parent: Option<Parent>,
        queue: Vec<Arc<T>>,
        shuffled: bool,
    ) -> Option<Self> {
        if queue.is_empty() {
            return None;
        }
        if let Some(s) = &song
            && !queue.iter().any(|q| q.uid() == s.uid()) {
                return None;
            }
        Some(Self { song, parent, queue, shuffled })
    }
}

/// A playback action that may have to wait until the music library is loaded (port of
/// `DeferredPlayback`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeferredPlayback {
    /// Restore the saved playback state; start playing if `play`. If there is no saved state,
    /// perform `fallback` instead.
    RestoreState {
        /// Whether to start playing after restoring.
        play: bool,
        /// What to do if there is no saved state.
        fallback: Option<Box<DeferredPlayback>>,
    },
    /// Shuffle the whole library ("Shuffle all" shortcut).
    ShuffleAll,
    /// Play the audio file at the given URI (e.g. an `ACTION_VIEW` intent).
    Open {
        /// The URI to open.
        uri: String,
    },
}
