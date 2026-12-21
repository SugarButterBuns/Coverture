//! `QueueViewModel`: the queue sheet.

use std::sync::{Arc, Mutex};

use playback::{PlaybackEvent, QueueChangeType};

use super::Instructions;
use super::playback::NowPlaying;
use crate::player::SongTrack;
use crate::runtime::{AppEvent, AppRuntime};
use crate::util::{Event, Notifier, Subscription};

#[derive(Default)]
struct State {
    queue: Vec<Arc<SongTrack>>,
    index: Option<usize>,
}

/// A queue row.
#[derive(Clone, Debug, PartialEq)]
pub struct QueueRow {
    /// The song.
    pub song: NowPlaying,
    /// Whether this is the current song.
    pub is_current: bool,
    /// Whether it was already played (drawn dimmed in the original).
    pub is_previous: bool,
}

/// The queue view model.
#[derive(Clone)]
pub struct QueueViewModel {
    rt: AppRuntime,
    state: Arc<Mutex<State>>,
    notifier: Notifier,
    /// List update for the last change (`queueInstructions`).
    pub instructions: Arc<Event<Instructions>>,
    /// Position to scroll to (`scrollTo`).
    pub scroll_to: Arc<Event<usize>>,
    _sub: Arc<Subscription>,
}

impl QueueViewModel {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        let pm = rt.playback();
        let state = Arc::new(Mutex::new(State { queue: pm.queue().to_vec(), index: pm.index() }));
        let notifier = Notifier::new();
        let instructions = Arc::new(Event::default());
        let scroll_to = Arc::new(Event::default());
        let (s, n, i, sc) = (state.clone(), notifier.clone(), instructions.clone(), scroll_to.clone());
        let sub = rt.subscribe(move |e| {
            let AppEvent::Playback(e) = e else { return };
            let mut st = s.lock().unwrap();
            match e {
                PlaybackEvent::IndexMoved { index } => {
                    if let Some(ix) = index {
                        sc.put(*ix);
                    }
                    st.index = *index;
                }
                PlaybackEvent::QueueChanged { queue, index, change } => {
                    i.put(change.instructions.into());
                    st.queue = queue.to_vec();
                    if change.kind != QueueChangeType::Mapping {
                        st.index = *index;
                    }
                }
                PlaybackEvent::QueueReordered { queue, index, .. } | PlaybackEvent::NewPlayback { queue, index, .. } => {
                    i.put(Instructions::Replace { from: 0 });
                    if let Some(ix) = index {
                        sc.put(*ix);
                    }
                    st.queue = queue.to_vec();
                    st.index = *index;
                }
                PlaybackEvent::SessionEnded => {
                    st.queue.clear();
                    st.index = None;
                }
                _ => return,
            }
            drop(st);
            n.notify();
        });
        QueueViewModel { rt: rt.clone(), state, notifier, instructions, scroll_to, _sub: Arc::new(sub) }
    }

    /// Change notification.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// The queue.
    pub fn queue(&self) -> Vec<Arc<SongTrack>> {
        self.state.lock().unwrap().queue.clone()
    }

    /// The current index.
    pub fn index(&self) -> Option<usize> {
        self.state.lock().unwrap().index
    }

    /// Display rows.
    pub fn rows(&self) -> Vec<QueueRow> {
        let st = self.state.lock().unwrap();
        st.queue
            .iter()
            .enumerate()
            .map(|(i, t)| QueueRow {
                song: NowPlaying::of(t),
                is_current: Some(i) == st.index,
                is_previous: st.index.is_some_and(|c| i < c),
            })
            .collect()
    }

    fn in_range(&self, i: usize) -> bool {
        i < self.state.lock().unwrap().queue.len()
    }

    /// Jump to a queue item.
    pub fn goto(&self, index: usize) {
        if self.in_range(index) {
            self.rt.playback().goto(index);
        }
    }

    /// Remove a queue item (swipe).
    pub fn remove(&self, index: usize) {
        if self.in_range(index) {
            self.rt.playback().remove_queue_item(index);
        }
    }

    /// Move a queue item (drag); whether it was valid.
    pub fn move_item(&self, from: usize, to: usize) -> bool {
        if !self.in_range(from) || !self.in_range(to) {
            return false;
        }
        self.rt.playback().move_queue_item(from, to);
        true
    }
}
