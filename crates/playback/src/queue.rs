//! The queue model: a "heap" of entries in insertion order, an optional [`BetterShuffleOrder`],
//! and the current heap index. This reproduces the parts of ExoPlayer's playlist/timeline
//! semantics that `ExoPlaybackStateHolder` relied on (window navigation with repeat/shuffle, index
//! bookkeeping on insert/move/remove, shuffle-order cloning).

use std::sync::Arc;

use crate::settings::RepeatMode;
use crate::shuffle::{BetterShuffleOrder, ShuffleRng};
use crate::track::{same_track, Track};

/// A stable identifier of a queue entry (one occurrence of a song in the queue). It survives queue
/// edits, so the engine can tell whether the "next" item really changed.
pub type EntryId = u64;

/// A queue state snapshot in raw form (port of `RawQueue`).
pub struct RawQueue<T> {
    /// All songs in insertion ("heap") order.
    pub heap: Vec<Arc<T>>,
    /// The shuffled play order as heap indices. Empty if not shuffled.
    pub shuffled_mapping: Vec<usize>,
    /// The heap index of the current song, `None` if the queue is empty.
    pub heap_index: Option<usize>,
}

impl<T> Clone for RawQueue<T> {
    fn clone(&self) -> Self {
        Self {
            heap: self.heap.clone(),
            shuffled_mapping: self.shuffled_mapping.clone(),
            heap_index: self.heap_index,
        }
    }
}

impl<T: Track> std::fmt::Debug for RawQueue<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawQueue")
            .field("heap", &self.heap.iter().map(|t| t.uid()).collect::<Vec<_>>())
            .field("shuffled_mapping", &self.shuffled_mapping)
            .field("heap_index", &self.heap_index)
            .finish()
    }
}

impl<T: Track> PartialEq for RawQueue<T> {
    fn eq(&self, other: &Self) -> bool {
        self.heap.len() == other.heap.len()
            && self.heap.iter().zip(&other.heap).all(|(a, b)| same_track(a, b))
            && self.shuffled_mapping == other.shuffled_mapping
            && self.heap_index == other.heap_index
    }
}

impl<T> RawQueue<T> {
    /// An empty queue.
    pub fn nil() -> Self {
        Self { heap: Vec::new(), shuffled_mapping: Vec::new(), heap_index: None }
    }

    /// Whether the queue is shuffled.
    pub fn is_shuffled(&self) -> bool {
        !self.shuffled_mapping.is_empty()
    }

    /// The songs in play order.
    pub fn resolve_songs(&self) -> Vec<Arc<T>> {
        if self.is_shuffled() {
            self.shuffled_mapping.iter().map(|&i| self.heap[i].clone()).collect()
        } else {
            self.heap.clone()
        }
    }

    /// The current index in play order.
    pub fn resolve_index(&self) -> Option<usize> {
        let heap_index = self.heap_index?;
        if self.is_shuffled() {
            self.shuffled_mapping.iter().position(|&i| i == heap_index)
        } else {
            Some(heap_index)
        }
    }
}

pub(crate) struct Entry<T> {
    pub id: EntryId,
    pub track: Arc<T>,
}

impl<T> Clone for Entry<T> {
    fn clone(&self) -> Self {
        Self { id: self.id, track: self.track.clone() }
    }
}

/// Outcome of [`Queue::remove`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RemoveOutcome {
    /// The current song was the one removed.
    pub current_removed: bool,
    /// No subsequent item could be found for the removed current song (ExoPlayer would end
    /// playback); the current index was set to the first item of the new order.
    pub ended: bool,
}

pub(crate) struct Queue<T> {
    entries: Vec<Entry<T>>,
    shuffle: Option<BetterShuffleOrder>,
    current: usize,
    next_id: EntryId,
    pub rng: ShuffleRng,
}

impl<T: Track> Queue<T> {
    pub fn new(rng: ShuffleRng) -> Self {
        Self { entries: Vec::new(), shuffle: None, current: 0, next_id: 1, rng }
    }

    fn make_entries(&mut self, tracks: impl IntoIterator<Item = Arc<T>>) -> Vec<Entry<T>> {
        tracks
            .into_iter()
            .map(|track| {
                let id = self.next_id;
                self.next_id += 1;
                Entry { id, track }
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The current heap index, `None` if the queue is empty.
    pub fn current(&self) -> Option<usize> {
        (!self.entries.is_empty()).then_some(self.current)
    }

    pub fn entry(&self, heap_index: usize) -> &Entry<T> {
        &self.entries[heap_index]
    }

    pub fn current_entry(&self) -> Option<&Entry<T>> {
        self.current().map(|i| &self.entries[i])
    }

    pub fn heap_index_of(&self, id: EntryId) -> Option<usize> {
        self.entries.iter().position(|e| e.id == id)
    }

    /// Replace all items (ExoPlayer `setMediaItems`), resetting the shuffle order and index.
    pub fn set_items(&mut self, tracks: Vec<Arc<T>>, shuffle: Option<BetterShuffleOrder>, current: usize) {
        self.entries = self.make_entries(tracks);
        if let Some(order) = &shuffle {
            assert_eq!(order.len(), self.entries.len(), "shuffle order length mismatch");
        }
        self.shuffle = shuffle;
        self.current = if self.entries.is_empty() { 0 } else { current.min(self.entries.len() - 1) };
    }

    pub fn set_current(&mut self, heap_index: usize) {
        if heap_index < self.entries.len() {
            self.current = heap_index;
        }
    }

    /// Enable shuffle with a given order, or disable it.
    pub fn set_shuffle(&mut self, order: Option<BetterShuffleOrder>) {
        self.shuffle = order;
    }

    /// The play order as heap indices (`unscrambleQueueIndices`).
    pub fn play_order(&self) -> Vec<usize> {
        match &self.shuffle {
            Some(order) => order.as_slice().to_vec(),
            None => (0..self.entries.len()).collect(),
        }
    }

    /// The heap index at a play-order position.
    pub fn heap_index_at(&self, position: usize) -> Option<usize> {
        match &self.shuffle {
            Some(order) => order.as_slice().get(position).copied(),
            None => (position < self.entries.len()).then_some(position),
        }
    }

    /// `Timeline.getFirstWindowIndex(shuffleModeEnabled)`.
    pub fn first_index(&self) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        match &self.shuffle {
            Some(order) => order.first_index(),
            None => Some(0),
        }
    }

    fn last_index(&self) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        match &self.shuffle {
            Some(order) => order.last_index(),
            None => Some(self.entries.len() - 1),
        }
    }

    /// `Timeline.getNextWindowIndex(index, repeatMode, shuffleModeEnabled)`.
    pub fn next_index(&self, index: usize, repeat: RepeatMode) -> Option<usize> {
        if repeat == RepeatMode::Track {
            return Some(index);
        }
        let next = match &self.shuffle {
            Some(order) => order.next_index(index),
            None => (index + 1 < self.entries.len()).then_some(index + 1),
        };
        match (next, repeat) {
            (None, RepeatMode::All) => self.first_index(),
            (next, _) => next,
        }
    }

    /// `Timeline.getPreviousWindowIndex(index, repeatMode, shuffleModeEnabled)`.
    pub fn previous_index(&self, index: usize, repeat: RepeatMode) -> Option<usize> {
        if repeat == RepeatMode::Track {
            return Some(index);
        }
        let prev = match &self.shuffle {
            Some(order) => order.previous_index(index),
            None => index.checked_sub(1),
        };
        match (prev, repeat) {
            (None, RepeatMode::All) => self.last_index(),
            (prev, _) => prev,
        }
    }

    /// Insert tracks at a heap index (ExoPlayer `addMediaItems(index, items)`).
    pub fn insert(&mut self, at: usize, tracks: Vec<Arc<T>>) {
        let count = tracks.len();
        if count == 0 {
            return;
        }
        let was_empty = self.entries.is_empty();
        let at = at.min(self.entries.len());
        let new = self.make_entries(tracks);
        self.entries.splice(at..at, new);
        if let Some(order) = &self.shuffle {
            self.shuffle = Some(order.clone_and_insert(at, count, &mut self.rng));
        }
        if !was_empty && self.current >= at {
            self.current += count;
        }
    }

    /// Append tracks (ExoPlayer `addMediaItems(items)`).
    pub fn append(&mut self, tracks: Vec<Arc<T>>) {
        let len = self.entries.len();
        self.insert(len, tracks);
    }

    /// Move a heap item (ExoPlayer `moveMediaItem(from, to)`): the shuffle order is left as is,
    /// and the current index follows the current entry.
    pub fn move_item(&mut self, from: usize, to: usize) {
        if from == to || from >= self.entries.len() || to >= self.entries.len() {
            return;
        }
        let item = self.entries.remove(from);
        self.entries.insert(to, item);
        let cur = self.current;
        self.current = if cur == from {
            to
        } else if from < cur && to >= cur {
            cur - 1
        } else if from > cur && to <= cur {
            cur + 1
        } else {
            cur
        };
    }

    /// Remove a heap item (ExoPlayer `removeMediaItem`). If the current item is removed, the new
    /// current item is the next item of the old order that still exists (wrapping only with
    /// [`RepeatMode::All`]); if there is none, the first item of the new order is selected and
    /// `ended` is reported.
    pub fn remove(&mut self, heap_index: usize, repeat: RepeatMode) -> RemoveOutcome {
        if heap_index >= self.entries.len() {
            return RemoveOutcome { current_removed: false, ended: false };
        }
        let current_removed = self.current == heap_index;
        // Resolve the subsequent item in the *old* timeline. ExoPlayer would use REPEAT_MODE_ONE
        // literally here (and so never find a subsequent item); we treat it like OFF, the same as
        // its navigation methods do.
        let nav = if repeat == RepeatMode::Track { RepeatMode::None } else { repeat };
        let subsequent = if current_removed {
            self.next_index(heap_index, nav).filter(|&i| i != heap_index)
        } else {
            None
        };
        self.entries.remove(heap_index);
        if let Some(order) = &self.shuffle {
            self.shuffle = Some(order.clone_and_remove(heap_index, heap_index + 1));
        }
        let adjust = |i: usize| if i > heap_index { i - 1 } else { i };
        let mut ended = false;
        if current_removed {
            match subsequent {
                Some(s) => self.current = adjust(s),
                None => {
                    ended = true;
                    self.current = self.first_index().unwrap_or(0);
                }
            }
        } else {
            self.current = adjust(self.current);
        }
        RemoveOutcome { current_removed, ended }
    }

    /// The queue as a [`RawQueue`] (`resolveQueue`).
    pub fn raw(&self) -> RawQueue<T> {
        RawQueue {
            heap: self.entries.iter().map(|e| e.track.clone()).collect(),
            shuffled_mapping: self.shuffle.as_ref().map(|o| o.as_slice().to_vec()).unwrap_or_default(),
            heap_index: self.current(),
        }
    }
}
