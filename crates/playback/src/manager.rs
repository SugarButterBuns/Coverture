//! The playback state manager: port of `PlaybackStateManagerImpl` (state mirror, listeners,
//! deferred playback, saved-state application) fused with `ExoPlaybackStateHolder` (queue,
//! shuffle and repeat handling, command semantics, engine events, persistence scheduling).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use crate::command::{DeferredPlayback, PlaybackCommand, ShuffleMode};
use crate::engine::{AudioSink, Cmd, Engine, EngineEvent, FallbackDecoder, Item, NextItem};
use crate::event::{
    dispatch, PlaybackEvent, PlaybackListener, PlaybackSnapshot, QueueChange, QueueChangeType,
    QueueList, UpdateInstructions,
};
use crate::persist::{PersistenceRepository, SavedState};
use crate::progression::Progression;
use crate::queue::{Queue, RawQueue};
use crate::replaygain::track_volume;
use crate::settings::{PlaybackSettings, RepeatMode};
use crate::shuffle::{BetterShuffleOrder, ShuffleRng};
use crate::track::{Parent, Track, TrackMedia};

/// The default delay of deferred saves (`SAVE_BUFFER`).
pub const SAVE_BUFFER: Duration = Duration::from_millis(5000);
/// Within this position, "previous" goes to the previous song instead of rewinding (media3's
/// default `maxSeekToPreviousPositionMs`).
pub const MAX_SEEK_TO_PREVIOUS_POSITION_MS: u64 = 3000;
/// The step of [`PlaybackStateManager::step_forward`] / [`step_backwards`](PlaybackStateManager::step_backwards).
pub const STEP_INCREMENT_MS: u64 = 10_000;

/// Services the app layer provides to the playback manager.
///
/// Methods are called without the manager's lock held, except [`library_ready`](Self::library_ready),
/// which must be cheap and must not call back into the manager.
pub trait PlaybackHost<T: Track>: Send + Sync {
    /// Whether the music library is loaded and non-empty. Deferred actions wait until it is
    /// (call [`PlaybackStateManager::request_action`] when it becomes ready).
    fn library_ready(&self) -> bool;
    /// Find a song by UID (for state restoration).
    fn resolve_track(&self, uid: &str) -> Option<Arc<T>>;
    /// Find a music parent by UID (for state restoration).
    fn resolve_parent(&self, uid: &str) -> Option<Parent>;
    /// The command for "shuffle all": all songs (sorted with the song sort), `shuffled = true`.
    fn shuffle_all(&self) -> Option<PlaybackCommand<T>>;
    /// The command to play the file at `uri` from all songs (`songFromAll`), matching the song by
    /// display name and size like the original. `shuffled` is the resolved implicit shuffle mode.
    fn open_uri(&self, uri: &str, shuffled: bool) -> Option<PlaybackCommand<T>>;
}

/// Construction parameters of a [`PlaybackStateManager`].
pub struct PlaybackConfig {
    /// Initial settings (update with [`PlaybackStateManager::set_settings`]).
    pub settings: PlaybackSettings,
    /// Where to persist the playback state; `None` disables persistence.
    pub data_dir: Option<PathBuf>,
    /// The decoder to use when symphonia cannot handle a file.
    pub fallback_decoder: Option<Arc<dyn FallbackDecoder>>,
    /// Fixed shuffle seed (tests); `None` for random.
    pub shuffle_seed: Option<u64>,
    /// The deferred-save delay ([`SAVE_BUFFER`] by default).
    pub save_delay: Duration,
}

impl Default for PlaybackConfig {
    fn default() -> Self {
        Self {
            settings: PlaybackSettings::default(),
            data_dir: None,
            fallback_decoder: None,
            shuffle_seed: None,
            save_delay: SAVE_BUFFER,
        }
    }
}

/// Acknowledgements from the holder to the manager (`StateAck`).
enum Ack {
    IndexMoved,
    PlayNext { at: usize, size: usize },
    AddToQueue { at: usize, size: usize },
    Move { from: usize, to: usize },
    Remove { index: usize },
    QueueReordered,
    NewPlayback,
    ProgressionChanged,
    RepeatModeChanged,
    SessionEnded,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum SaveReq {
    #[default]
    None,
    Defer,
}

/// Side effects produced while the state lock is held.
struct Ctx<T> {
    events: Vec<PlaybackEvent<T>>,
    save: SaveReq,
}

impl<T> Ctx<T> {
    fn new() -> Self {
        Self { events: Vec::new(), save: SaveReq::None }
    }
}

struct Mirror<T> {
    progression: Progression,
    repeat_mode: RepeatMode,
    parent: Option<Parent>,
    queue: QueueList<T>,
    index: Option<usize>,
    is_shuffled: bool,
    raw: RawQueue<T>,
}

/// The `ExoPlaybackStateHolder` half.
struct Holder<T> {
    engine: Engine,
    queue: Queue<T>,
    parent: Option<Parent>,
    repeat_mode: RepeatMode,
    play_when_ready: bool,
    settings: PlaybackSettings,
    session_ongoing: bool,
    audio_effect_open: bool,
    generation: u64,
    seq: u64,
    predicted_position_ms: u64,
    consecutive_errors: usize,
}

struct State<T> {
    mirror: Mirror<T>,
    initialized: bool,
    pending_deferred: Option<DeferredPlayback>,
    holder: Holder<T>,
}

struct Dispatch<T> {
    queue: VecDeque<PlaybackEvent<T>>,
    dispatching: bool,
    listeners: Vec<Arc<dyn PlaybackListener<T>>>,
    subscribers: Vec<Sender<PlaybackEvent<T>>>,
}

/// Work to run on the saver thread right after an immediate save.
type AfterSave<T> = Box<dyn FnOnce(&PlaybackStateManager<T>) + Send>;

enum SaveCmd<T: Track> {
    Defer,
    Now(AfterSave<T>),
}

struct Inner<T: Track> {
    state: Mutex<State<T>>,
    dispatch: Mutex<Dispatch<T>>,
    host: Arc<dyn PlaybackHost<T>>,
    persistence: Option<PersistenceRepository>,
    saver: Mutex<Sender<SaveCmd<T>>>,
}

/// The central playback controller (port of `PlaybackStateManager` + `ExoPlaybackStateHolder`).
///
/// Cheap to clone (shared handle). All methods are thread-safe. Commands take effect immediately
/// on the queue state and are forwarded to the audio engine thread; listeners/subscribers are
/// notified of the resulting changes.
pub struct PlaybackStateManager<T: Track> {
    inner: Arc<Inner<T>>,
}

impl<T: Track> Clone for PlaybackStateManager<T> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone() }
    }
}

impl<T: Track> PlaybackStateManager<T> {
    /// Create the manager and start the audio engine on its own thread, writing to `sink`.
    pub fn new(sink: Box<dyn AudioSink>, host: Arc<dyn PlaybackHost<T>>, config: PlaybackConfig) -> Self {
        let (engine_tx, engine_rx) = mpsc::channel::<EngineEvent>();
        let engine = Engine::spawn(sink, config.fallback_decoder.clone(), engine_tx);
        let rng = match config.shuffle_seed {
            Some(seed) => ShuffleRng::with_seed(seed),
            None => ShuffleRng::from_entropy(),
        };
        let holder = Holder {
            engine,
            queue: Queue::new(rng),
            parent: None,
            repeat_mode: RepeatMode::None,
            play_when_ready: false,
            settings: config.settings,
            session_ongoing: false,
            audio_effect_open: false,
            generation: 0,
            seq: 0,
            predicted_position_ms: 0,
            consecutive_errors: 0,
        };
        let state = State {
            mirror: Mirror {
                progression: Progression::nil(),
                repeat_mode: RepeatMode::None,
                parent: None,
                queue: Arc::new(Vec::new()),
                index: None,
                is_shuffled: false,
                raw: RawQueue::nil(),
            },
            initialized: false,
            pending_deferred: None,
            holder,
        };
        let (save_tx, save_rx) = mpsc::channel::<SaveCmd<T>>();
        let inner = Arc::new(Inner {
            state: Mutex::new(state),
            dispatch: Mutex::new(Dispatch {
                queue: VecDeque::new(),
                dispatching: false,
                listeners: Vec::new(),
                subscribers: Vec::new(),
            }),
            host,
            persistence: config.data_dir.map(PersistenceRepository::new),
            saver: Mutex::new(save_tx),
        });

        // Engine event pump.
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new()
            .name("coverture-playback-events".into())
            .spawn(move || {
                while let Ok(event) = engine_rx.recv() {
                    let Some(inner) = weak.upgrade() else { break };
                    let manager = PlaybackStateManager { inner };
                    manager.with_state(|state, ctx| state.on_engine_event(event, ctx));
                }
            })
            .expect("failed to spawn the playback event thread");

        // Saver (the original's saveScope with a single cancellable job).
        let weak = Arc::downgrade(&inner);
        let delay = config.save_delay;
        std::thread::Builder::new()
            .name("coverture-playback-save".into())
            .spawn(move || saver_loop(weak, save_rx, delay))
            .expect("failed to spawn the playback save thread");

        Self { inner }
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run `f` on the state, then publish the events it produced (in order, outside the lock) and
    /// schedule a save if requested.
    fn with_state<R>(&self, f: impl FnOnce(&mut State<T>, &mut Ctx<T>) -> R) -> R {
        let mut ctx = Ctx::new();
        let result;
        {
            let mut state = self.lock();
            result = f(&mut state, &mut ctx);
            // Enqueue while still holding the state lock so concurrent changes keep their order.
            if !ctx.events.is_empty() {
                let mut d = self.inner.dispatch.lock().unwrap_or_else(|e| e.into_inner());
                d.queue.extend(ctx.events.drain(..));
            }
        }
        if ctx.save == SaveReq::Defer {
            let _ = self.inner.saver.lock().unwrap().send(SaveCmd::Defer);
        }
        self.drain_events();
        result
    }

    fn drain_events(&self) {
        {
            let mut d = self.inner.dispatch.lock().unwrap_or_else(|e| e.into_inner());
            if d.dispatching || d.queue.is_empty() {
                return;
            }
            d.dispatching = true;
        }
        loop {
            let (event, listeners) = {
                let mut d = self.inner.dispatch.lock().unwrap_or_else(|e| e.into_inner());
                match d.queue.pop_front() {
                    Some(e) => {
                        d.subscribers.retain(|s| s.send(e.clone()).is_ok());
                        (e, d.listeners.clone())
                    }
                    None => {
                        d.dispatching = false;
                        return;
                    }
                }
            };
            for l in &listeners {
                dispatch(l.as_ref(), &event);
            }
        }
    }

    // --- STATE ACCESS ---

    /// The current play state and position (as last acknowledged).
    pub fn progression(&self) -> Progression {
        self.lock().mirror.progression
    }

    /// The current repeat mode.
    pub fn repeat_mode(&self) -> RepeatMode {
        self.lock().mirror.repeat_mode
    }

    /// What is being played from (`None` = all songs / arbitrary list).
    pub fn parent(&self) -> Option<Parent> {
        self.lock().mirror.parent.clone()
    }

    /// The current song.
    pub fn current_song(&self) -> Option<Arc<T>> {
        let s = self.lock();
        s.mirror.index.and_then(|i| s.mirror.queue.get(i).cloned())
    }

    /// The queue in play order.
    pub fn queue(&self) -> QueueList<T> {
        self.lock().mirror.queue.clone()
    }

    /// The index of the current song in [`queue`](Self::queue).
    pub fn index(&self) -> Option<usize> {
        self.lock().mirror.index
    }

    /// Whether the queue is shuffled.
    pub fn is_shuffled(&self) -> bool {
        self.lock().mirror.is_shuffled
    }

    /// The audio session id of the output, if any.
    pub fn audio_session_id(&self) -> Option<i32> {
        self.lock().holder.engine.status().audio_session_id
    }

    /// Whether a playback session is ongoing (started playing and not ended). The platform should
    /// keep its media notification while this is true.
    pub fn session_ongoing(&self) -> bool {
        self.lock().holder.session_ongoing
    }

    /// A full snapshot of the state.
    pub fn snapshot(&self) -> PlaybackSnapshot<T> {
        let s = self.lock();
        PlaybackSnapshot {
            progression: s.mirror.progression,
            repeat_mode: s.mirror.repeat_mode,
            parent: s.mirror.parent.clone(),
            queue: s.mirror.queue.clone(),
            index: s.mirror.index,
            is_shuffled: s.mirror.is_shuffled,
            audio_session_id: s.holder.engine.status().audio_session_id,
            session_ongoing: s.holder.session_ongoing,
        }
    }

    /// The current settings.
    pub fn settings(&self) -> PlaybackSettings {
        self.lock().holder.settings.clone()
    }

    /// Resolve a [`ShuffleMode`] against "keep shuffle" and the current shuffle state.
    pub fn resolve_shuffle(&self, mode: ShuffleMode) -> bool {
        let s = self.lock();
        mode.resolve(s.holder.settings.keep_shuffle, s.mirror.is_shuffled)
    }

    // --- LISTENERS ---

    /// Add a listener. If playback was initialized, it immediately receives `on_new_playback`,
    /// `on_progression_changed` and `on_repeat_mode_changed` with the current state.
    pub fn add_listener(&self, listener: Arc<dyn PlaybackListener<T>>) {
        let initial = self.initial_events();
        self.inner.dispatch.lock().unwrap().listeners.push(listener.clone());
        for e in &initial {
            dispatch(listener.as_ref(), e);
        }
    }

    /// Remove a listener previously added (compared by pointer).
    pub fn remove_listener(&self, listener: &Arc<dyn PlaybackListener<T>>) {
        let mut d = self.inner.dispatch.lock().unwrap();
        let before = d.listeners.len();
        d.listeners.retain(|l| !Arc::ptr_eq(l, listener));
        if d.listeners.len() == before {
            log::warn!("listener was not added prior, cannot remove");
        }
    }

    /// Subscribe to events through a channel. If playback was initialized, the initial state is
    /// sent first (as for [`add_listener`](Self::add_listener)). Dropping the receiver
    /// unsubscribes.
    pub fn subscribe(&self) -> Receiver<PlaybackEvent<T>> {
        let (tx, rx) = mpsc::channel();
        let state = self.lock();
        let initial = Self::initial_events_of(&state);
        for e in initial {
            let _ = tx.send(e);
        }
        // Register while holding the state lock so no event is missed or duplicated.
        self.inner.dispatch.lock().unwrap().subscribers.push(tx);
        drop(state);
        rx
    }

    fn initial_events(&self) -> Vec<PlaybackEvent<T>> {
        Self::initial_events_of(&self.lock())
    }

    fn initial_events_of(s: &State<T>) -> Vec<PlaybackEvent<T>> {
        if !s.initialized {
            return Vec::new();
        }
        vec![
            PlaybackEvent::NewPlayback {
                parent: s.mirror.parent.clone(),
                queue: s.mirror.queue.clone(),
                index: s.mirror.index,
                is_shuffled: s.mirror.is_shuffled,
            },
            PlaybackEvent::ProgressionChanged(s.mirror.progression),
            PlaybackEvent::RepeatModeChanged(s.mirror.repeat_mode),
        ]
    }

    // --- PLAYING FUNCTIONS ---

    /// Start new playback.
    pub fn play(&self, command: PlaybackCommand<T>) {
        log::debug!("playing {command:?}");
        self.with_state(|s, ctx| {
            s.initialized = true;
            s.new_playback(command, ctx);
        });
    }

    /// Go to the next song (wrapping to the start, paused, if there is none and repeat is off).
    pub fn next(&self) {
        self.with_state(|s, ctx| s.next(ctx));
    }

    /// Go to the previous song, or rewind (see [`PlaybackSettings::rewind_with_prev`]).
    pub fn prev(&self) {
        self.with_state(|s, ctx| s.prev(ctx));
    }

    /// Play the song at `index` in the queue (play order).
    pub fn goto(&self, index: usize) {
        self.with_state(|s, ctx| s.goto(index, ctx));
    }

    /// Add songs right after the current song. Starts a new playback if nothing is playing.
    pub fn play_next(&self, songs: Vec<Arc<T>>) {
        if songs.is_empty() {
            return;
        }
        self.with_state(|s, ctx| {
            if s.current_song().is_none() {
                s.initialized = true;
                s.new_playback(PlaybackCommand { song: None, parent: None, queue: songs, shuffled: false }, ctx);
            } else {
                let at = s.mirror.index.map_or(0, |i| i + 1);
                s.play_next(songs, at, ctx);
            }
        });
    }

    /// Add songs to the end of the queue. Starts a new playback if nothing is playing.
    pub fn add_to_queue(&self, songs: Vec<Arc<T>>) {
        if songs.is_empty() {
            return;
        }
        self.with_state(|s, ctx| {
            if s.current_song().is_none() {
                s.initialized = true;
                s.new_playback(PlaybackCommand { song: None, parent: None, queue: songs, shuffled: false }, ctx);
            } else {
                let at = s.mirror.queue.len();
                s.add_to_queue(songs, at, ctx);
            }
        });
    }

    /// Move a queue item (play-order positions). Like the original, this exchanges the two
    /// positions (identical to a move for the adjacent steps a drag produces).
    pub fn move_queue_item(&self, from: usize, to: usize) {
        self.with_state(|s, ctx| s.move_item(from, to, ctx));
    }

    /// Remove the queue item at `at` (play order).
    pub fn remove_queue_item(&self, at: usize) {
        self.with_state(|s, ctx| s.remove(at, ctx));
    }

    /// (Re)shuffle or unshuffle the queue, keeping the current song.
    pub fn set_shuffled(&self, shuffled: bool) {
        self.with_state(|s, ctx| s.shuffled(shuffled, ctx));
    }

    /// Start or pause playback.
    pub fn set_playing(&self, playing: bool) {
        self.with_state(|s, ctx| s.holder_playing(playing, ctx));
    }

    /// Set the repeat mode.
    pub fn set_repeat_mode(&self, mode: RepeatMode) {
        self.with_state(|s, ctx| s.repeat_mode(mode, ctx));
    }

    /// Seek in the current song.
    pub fn seek_to(&self, position_ms: u64) {
        self.with_state(|s, ctx| s.seek_to(position_ms, ctx));
    }

    /// Toggle play/pause (`PlaybackViewModel.togglePlaying`).
    pub fn toggle_playing(&self) {
        let playing = self.progression().is_playing;
        self.set_playing(!playing);
    }

    /// Toggle shuffle (`toggleShuffled`).
    pub fn toggle_shuffled(&self) {
        let shuffled = self.is_shuffled();
        self.set_shuffled(!shuffled);
    }

    /// Cycle the repeat mode (`toggleRepeatMode`).
    pub fn toggle_repeat_mode(&self) {
        let mode = self.repeat_mode();
        self.set_repeat_mode(mode.increment());
    }

    /// Seek 10 s back, not before 0 (`stepBackwards`).
    pub fn step_backwards(&self) {
        let pos = self.progression().elapsed_position_ms();
        self.seek_to(pos.saturating_sub(STEP_INCREMENT_MS));
    }

    /// Seek 10 s forward, not past the song's duration (`stepForward`).
    pub fn step_forward(&self) {
        let pos = self.progression().elapsed_position_ms();
        if let Some(song) = self.current_song() {
            self.seek_to((pos + STEP_INCREMENT_MS).min(song.duration_ms()));
        }
    }

    /// Set the output volume in `[0, 1]`. Independent of ReplayGain and of the duck multiplier
    /// ([`set_duck_volume`](Self::set_duck_volume)).
    pub fn set_volume(&self, volume: f32) {
        self.lock().holder.engine.set_volume(volume);
    }

    /// Set the audio-focus duck multiplier in `[0, 1]` (1 = not ducked). The output volume is
    /// `volume * duck`, so ducking never overwrites a volume set with
    /// [`set_volume`](Self::set_volume) (and vice versa).
    pub fn set_duck_volume(&self, duck: f32) {
        self.lock().holder.engine.set_duck_volume(duck);
    }

    /// Update the settings. ReplayGain changes are applied to the current/next songs immediately,
    /// and a "pause on repeat" change updates the end-of-song behaviour.
    pub fn set_settings(&self, settings: PlaybackSettings) {
        self.with_state(|s, _| {
            let old = std::mem::replace(&mut s.holder.settings, settings);
            let new = &s.holder.settings;
            if old.replay_gain_mode != new.replay_gain_mode
                || old.replay_gain_pre_amp != new.replay_gain_pre_amp
            {
                s.refresh_gain();
            }
            if old.pause_on_repeat != new.pause_on_repeat {
                s.sync_next();
            }
        });
    }

    // --- DEFERRED PLAYBACK ---

    /// Perform a [`DeferredPlayback`] now if the library is ready, otherwise remember it until
    /// [`request_action`](Self::request_action).
    pub fn play_deferred(&self, action: DeferredPlayback) {
        if !self.handle_deferred(&action) {
            log::debug!("library not ready, deferring {action:?}");
            self.lock().pending_deferred = Some(action);
        }
    }

    /// Perform the pending deferred action, if any and if the library is now ready. Call when the
    /// library finished loading (`onMusicChanges`).
    pub fn request_action(&self) {
        let pending = self.lock().pending_deferred.clone();
        if let Some(action) = pending
            && self.handle_deferred(&action) {
                let mut s = self.lock();
                if s.pending_deferred.as_ref() == Some(&action) {
                    s.pending_deferred = None;
                }
            }
    }

    fn handle_deferred(&self, action: &DeferredPlayback) -> bool {
        if !self.inner.host.library_ready() {
            return false;
        }
        match action {
            DeferredPlayback::RestoreState { play, fallback } => {
                let manager = self.clone();
                let play = *play;
                let fallback = fallback.clone();
                std::thread::spawn(move || {
                    let state = manager.read_saved_state();
                    match state {
                        Some(state) => {
                            manager.apply_saved_state(state, false);
                            if play {
                                manager.set_playing(true);
                            }
                        }
                        None => {
                            if let Some(fb) = fallback {
                                manager.play_deferred(*fb);
                            }
                        }
                    }
                });
            }
            DeferredPlayback::ShuffleAll => match self.inner.host.shuffle_all() {
                Some(cmd) => self.play(cmd),
                None => log::error!("invalid playback parameters for shuffle all"),
            },
            DeferredPlayback::Open { uri } => {
                let shuffled = self.resolve_shuffle(ShuffleMode::Implicit);
                if let Some(cmd) = self.inner.host.open_uri(uri, shuffled) {
                    self.play(cmd);
                }
            }
        }
        true
    }

    // --- SESSION / PERSISTENCE ---

    /// End the playback session (exit action, task removal while paused, auto-stop): pause, save
    /// immediately, then, if still paused, mark the session as ended and notify
    /// [`PlaybackEvent::SessionEnded`].
    pub fn end_session(&self) {
        self.set_playing(false);
        let _ = self.inner.saver.lock().unwrap().send(SaveCmd::Now(Box::new(|m: &PlaybackStateManager<T>| {
            m.with_state(|s, ctx| {
                if !s.mirror.progression.is_playing {
                    s.holder.session_ongoing = false;
                    s.ack(Ack::SessionEnded, ctx);
                }
            });
        })));
    }

    /// Service hook (`handleTaskRemoved`): end the session if paused or if "exit on task removal"
    /// is enabled.
    pub fn handle_task_removed(&self) {
        let (playing, exit) = {
            let s = self.lock();
            (s.mirror.progression.is_playing, s.holder.settings.exit_on_task_removal)
        };
        if !playing || exit {
            self.end_session();
        }
    }

    /// Save the state now (if a session is ongoing), cancelling any pending deferred save. Use
    /// when the process is about to be torn down.
    pub fn save_now(&self) {
        let _ = self.inner.saver.lock().unwrap().send(SaveCmd::Now(Box::new(|_| {})));
    }

    /// Save synchronously on the calling thread (if a session is ongoing). Returns whether the
    /// state was written.
    pub fn save_blocking(&self) -> bool {
        self.save_if_ongoing()
    }

    fn save_if_ongoing(&self) -> bool {
        let Some(persistence) = &self.inner.persistence else { return false };
        let state = {
            let s = self.lock();
            if !s.holder.session_ongoing {
                return false;
            }
            s.to_saved_state()
        };
        persistence.save_state(state.as_ref())
    }

    fn read_saved_state(&self) -> Option<SavedState<T>> {
        let persistence = self.inner.persistence.as_ref()?;
        let host = self.inner.host.clone();
        let host2 = host.clone();
        persistence.read_state(&move |uid| host.resolve_track(uid), &move |uid| host2.resolve_parent(uid))
    }

    /// The current state in persistable form, or `None` if nothing is playing.
    pub fn to_saved_state(&self) -> Option<SavedState<T>> {
        self.lock().to_saved_state()
    }

    /// Apply a saved state. Ignored if playback was already initialized and not `destructive`.
    /// Songs that no longer exist (`None` in the heap) are dropped, the shuffled mapping is
    /// re-aligned, and the index is moved back until it points at the saved current song; if it
    /// cannot be found, the queue is reset.
    pub fn apply_saved_state(&self, saved: SavedState<T>, destructive: bool) {
        self.with_state(|s, ctx| {
            if s.initialized && !destructive {
                // Normal when the app is reopened while it is still running.
                log::debug!("already initialized, not applying the saved state");
                return;
            }
            let mut heap = Vec::new();
            let mut adjustments: Vec<Option<isize>> = Vec::new();
            let mut shift = 0isize;
            for song in saved.heap {
                match song {
                    Some(song) => {
                        heap.push(song);
                        adjustments.push(Some(shift));
                    }
                    None => {
                        adjustments.push(None);
                        shift -= 1;
                    }
                }
            }
            let shuffled_mapping: Vec<usize> = saved
                .shuffled_mapping
                .iter()
                .filter_map(|&i| adjustments.get(i).copied().flatten().map(|a| (i as isize + a) as usize))
                .collect();
            let pointing_at_song = |index: i64| -> bool {
                if index < 0 {
                    return false;
                }
                let song = if !shuffled_mapping.is_empty() {
                    shuffled_mapping.get(index as usize).and_then(|&h| heap.get(h))
                } else {
                    heap.get(index as usize)
                };
                song.is_some_and(|s| s.uid() == saved.song_uid)
            };
            let mut index = saved.index;
            while !pointing_at_song(index) && index > -1 {
                index -= 1;
            }
            let mapping_valid = shuffled_mapping.iter().all(|&i| i < heap.len())
                && (shuffled_mapping.is_empty()
                    || BetterShuffleOrder::try_from_order(shuffled_mapping.clone()).is_some());
            if index < 0 || !mapping_valid {
                if !mapping_valid {
                    log::error!("queue inconsistency detected in saved state, resetting");
                }
                s.reset(ctx);
                return;
            }
            let index = index as usize;
            let heap_index = if shuffled_mapping.is_empty() { index } else { shuffled_mapping[index] };
            let raw = RawQueue { heap, shuffled_mapping, heap_index: Some(heap_index) };
            s.holder_apply_saved_state(saved.parent, raw, saved.position_ms, saved.repeat_mode, true, ctx);
            s.initialized = true;
        });
    }
}

fn saver_loop<T: Track>(weak: Weak<Inner<T>>, rx: Receiver<SaveCmd<T>>, delay: Duration) {
    let mut deadline: Option<Instant> = None;
    loop {
        let cmd = match deadline {
            Some(d) => match rx.recv_timeout(d.saturating_duration_since(Instant::now())) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            },
        };
        let Some(inner) = weak.upgrade() else { return };
        let manager = PlaybackStateManager { inner };
        match cmd {
            // A new job replaces (cancels) the prior one.
            Some(SaveCmd::Defer) => deadline = Some(Instant::now() + delay),
            Some(SaveCmd::Now(cb)) => {
                deadline = None;
                manager.save_if_ongoing();
                cb(&manager);
            }
            None => {
                deadline = None;
                manager.save_if_ongoing();
            }
        }
    }
}

impl<T: Track> State<T> {
    fn current_song(&self) -> Option<Arc<T>> {
        self.mirror.index.and_then(|i| self.mirror.queue.get(i).cloned())
    }

    fn to_saved_state(&self) -> Option<SavedState<T>> {
        let current = self.current_song()?;
        Some(SavedState {
            position_ms: self.mirror.progression.elapsed_position_ms(),
            repeat_mode: self.mirror.repeat_mode,
            parent: self.mirror.parent.clone(),
            heap: self.mirror.raw.heap.iter().cloned().map(Some).collect(),
            shuffled_mapping: self.mirror.raw.shuffled_mapping.clone(),
            index: self.mirror.index.map_or(-1, |i| i as i64),
            song_uid: current.uid().to_string(),
        })
    }

    // --- ACKS (PlaybackStateManagerImpl.ack) ---

    fn ack(&mut self, ack: Ack, ctx: &mut Ctx<T>) {
        let m = &mut self.mirror;
        match ack {
            Ack::IndexMoved => {
                let raw = self.holder.queue.raw();
                m.index = raw.resolve_index();
                m.raw = raw;
                ctx.events.push(PlaybackEvent::IndexMoved { index: m.index });
                // The media item transition is also a position discontinuity.
                m.progression = self.holder.progression();
                ctx.events.push(PlaybackEvent::ProgressionChanged(m.progression));
            }
            Ack::PlayNext { at, size } | Ack::AddToQueue { at, size } => {
                let raw = self.holder.queue.raw();
                let change = QueueChange {
                    kind: QueueChangeType::Mapping,
                    instructions: UpdateInstructions::Add { at, size },
                };
                m.queue = Arc::new(raw.resolve_songs());
                m.raw = raw;
                ctx.events.push(PlaybackEvent::QueueChanged { queue: m.queue.clone(), index: m.index, change });
            }
            Ack::Move { from, to } => {
                let raw = self.holder.queue.raw();
                let new_index = raw.resolve_index();
                let kind = if m.index != new_index { QueueChangeType::Index } else { QueueChangeType::Mapping };
                let change = QueueChange { kind, instructions: UpdateInstructions::Move { from, to } };
                m.queue = Arc::new(raw.resolve_songs());
                m.index = new_index;
                m.raw = raw;
                ctx.events.push(PlaybackEvent::QueueChanged { queue: m.queue.clone(), index: m.index, change });
            }
            Ack::Remove { index } => {
                let raw = self.holder.queue.raw();
                let new_index = raw.resolve_index();
                let kind = if Some(index) == m.index {
                    QueueChangeType::Song
                } else if m.index != new_index {
                    QueueChangeType::Index
                } else {
                    QueueChangeType::Mapping
                };
                let change =
                    QueueChange { kind, instructions: UpdateInstructions::Remove { at: index, size: 1 } };
                m.queue = Arc::new(raw.resolve_songs());
                m.index = new_index;
                m.raw = raw;
                ctx.events.push(PlaybackEvent::QueueChanged { queue: m.queue.clone(), index: m.index, change });
            }
            Ack::QueueReordered => {
                let raw = self.holder.queue.raw();
                m.queue = Arc::new(raw.resolve_songs());
                m.index = raw.resolve_index();
                m.is_shuffled = raw.is_shuffled();
                m.raw = raw;
                ctx.events.push(PlaybackEvent::QueueReordered {
                    queue: m.queue.clone(),
                    index: m.index,
                    is_shuffled: m.is_shuffled,
                });
            }
            Ack::NewPlayback => {
                let raw = self.holder.queue.raw();
                m.parent = self.holder.parent.clone();
                m.queue = Arc::new(raw.resolve_songs());
                m.index = raw.resolve_index();
                m.is_shuffled = raw.is_shuffled();
                m.raw = raw;
                ctx.events.push(PlaybackEvent::NewPlayback {
                    parent: m.parent.clone(),
                    queue: m.queue.clone(),
                    index: m.index,
                    is_shuffled: m.is_shuffled,
                });
            }
            Ack::ProgressionChanged => {
                m.progression = self.holder.progression();
                ctx.events.push(PlaybackEvent::ProgressionChanged(m.progression));
            }
            Ack::RepeatModeChanged => {
                m.repeat_mode = self.holder.repeat_mode;
                ctx.events.push(PlaybackEvent::RepeatModeChanged(m.repeat_mode));
            }
            Ack::SessionEnded => ctx.events.push(PlaybackEvent::SessionEnded),
        }
    }

    // --- HOLDER (ExoPlaybackStateHolder) ---

    fn gain_for(&self, track: &T) -> f32 {
        let s = &self.holder.settings;
        track_volume(Some(track), self.holder.parent.as_ref(), s.replay_gain_mode, s.replay_gain_pre_amp)
    }

    fn item_for(&self, heap_index: usize) -> Item {
        let entry = self.holder.queue.entry(heap_index);
        Item {
            entry: entry.id,
            media: entry.track.clone() as Arc<dyn TrackMedia>,
            gain: self.gain_for(&entry.track),
        }
    }

    /// What follows `heap_index` when it finishes on its own.
    fn next_spec(&self, heap_index: usize) -> Option<NextItem> {
        let h = &self.holder;
        h.queue.next_index(heap_index, h.repeat_mode).map(|n| NextItem {
            item: self.item_for(n),
            pause_before: h.repeat_mode == RepeatMode::Track && h.settings.pause_on_repeat,
        })
    }

    /// Tell the engine what follows the current item.
    fn sync_next(&self) {
        if let Some(cur) = self.holder.queue.current() {
            self.holder.engine.send(Cmd::SetNext {
                generation: self.holder.generation,
                after: self.holder.queue.entry(cur).id,
                // The current (audible) item, not a repeat of it already written after it.
                slot: None,
                next: self.next_spec(cur),
            });
        }
    }

    /// Re-send ReplayGain volumes after a settings/parent change.
    fn refresh_gain(&self) {
        let q = &self.holder.queue;
        for i in 0..q.len() {
            let e = q.entry(i);
            self.holder.engine.send(Cmd::SetGain { entry: e.id, gain: self.gain_for(&e.track) });
        }
    }

    /// Load the current queue item into the engine (ExoPlayer `seekTo(index, position)`).
    fn load_current(&mut self, start_ms: u64) {
        let h = &mut self.holder;
        h.generation += 1;
        h.seq += 1;
        h.predicted_position_ms = start_ms;
        let (generation, seq) = (h.generation, h.seq);
        match h.queue.current() {
            None => h.engine.send(Cmd::Stop { seq, generation }),
            Some(cur) => {
                let item = self.item_for(cur);
                let play = self.holder.play_when_ready;
                self.holder.engine.send(Cmd::Load { seq, generation, item, start_ms, play });
                self.sync_next();
            }
        }
    }

    fn engine_seek(&mut self, position_ms: u64) {
        let h = &mut self.holder;
        if h.queue.current().is_none() {
            return;
        }
        h.seq += 1;
        h.predicted_position_ms = position_ms;
        h.engine.send(Cmd::Seek { seq: h.seq, generation: h.generation, position_ms });
    }

    /// `player.playWhenReady = playing`.
    fn set_play_when_ready(&mut self, playing: bool, ctx: &mut Ctx<T>) {
        if self.holder.play_when_ready == playing {
            return;
        }
        let pos = self.holder.position_ms();
        let h = &mut self.holder;
        h.predicted_position_ms = pos;
        h.play_when_ready = playing;
        h.seq += 1;
        h.engine.send(if playing { Cmd::Play { seq: h.seq } } else { Cmd::Pause { seq: h.seq } });
        self.on_play_when_ready_changed(ctx);
        // The process may be stopped any time from now on: keep the place in the song. (The
        // original saved only at the next change of the queue.)
        if !playing {
            self.defer_save(ctx);
        }
    }

    /// `onPlayWhenReadyChanged`: session flag and audio-effect session; the play state is
    /// published right away (`EVENT_PLAY_WHEN_READY_CHANGED` → `ProgressionChanged`).
    fn on_play_when_ready_changed(&mut self, ctx: &mut Ctx<T>) {
        self.ack(Ack::ProgressionChanged, ctx);
        let h = &mut self.holder;
        if h.play_when_ready {
            h.session_ongoing = true;
            if !h.audio_effect_open {
                h.audio_effect_open = true;
                ctx.events.push(PlaybackEvent::AudioEffectSession {
                    open: true,
                    audio_session_id: h.engine.status().audio_session_id,
                });
            }
        } else if h.audio_effect_open {
            h.audio_effect_open = false;
            ctx.events.push(PlaybackEvent::AudioEffectSession {
                open: false,
                audio_session_id: h.engine.status().audio_session_id,
            });
        }
    }

    fn holder_playing(&mut self, playing: bool, ctx: &mut Ctx<T>) {
        self.set_play_when_ready(playing, ctx);
    }

    fn defer_save(&self, ctx: &mut Ctx<T>) {
        ctx.save = SaveReq::Defer;
    }

    fn new_playback(&mut self, command: PlaybackCommand<T>, ctx: &mut Ctx<T>) {
        let start = match &command.song {
            Some(song) => match command.queue.iter().position(|q| q.uid() == song.uid()) {
                Some(i) => Some(i),
                None => {
                    log::error!("start song not in queue");
                    return;
                }
            },
            None => None,
        };
        let h = &mut self.holder;
        h.parent = command.parent;
        h.consecutive_errors = 0;
        let len = command.queue.len();
        let shuffle = command.shuffled.then(|| BetterShuffleOrder::new(len, start, &mut h.queue.rng));
        let target = start.unwrap_or_else(|| shuffle.as_ref().and_then(|o| o.first_index()).unwrap_or(0));
        h.queue.set_items(command.queue, shuffle, target);
        // player.play(). The new item is loaded first so the progression published for the play
        // state change already refers to it (position 0), not to the previous track's end.
        let was_playing = h.play_when_ready;
        h.play_when_ready = true;
        self.load_current(0);
        if !was_playing {
            self.on_play_when_ready_changed(ctx);
        }
        self.ack(Ack::NewPlayback, ctx);
        if was_playing {
            // The play state didn't change, but the position jumped to the new item's start
            // (EVENT_POSITION_DISCONTINUITY).
            self.ack(Ack::ProgressionChanged, ctx);
        }
        self.defer_save(ctx);
    }

    /// Navigation repeat mode (media3 maps REPEAT_MODE_ONE to OFF for next/previous).
    fn nav_repeat(&self) -> RepeatMode {
        match self.holder.repeat_mode {
            RepeatMode::Track => RepeatMode::None,
            other => other,
        }
    }

    fn next(&mut self, ctx: &mut Ctx<T>) {
        let nav = self.nav_repeat();
        if let Some(cur) = self.holder.queue.current() {
            match self.holder.queue.next_index(cur, nav) {
                Some(next) => {
                    // seekToNext (REPEAT_ALL always has a next item)
                    self.holder.queue.set_current(next);
                    self.load_current(0);
                    if !self.holder.settings.remember_pause {
                        self.set_play_when_ready(true, ctx);
                    }
                }
                None => {
                    // Wrap around to the first item, but pause.
                    if let Some(first) = self.holder.queue.first_index() {
                        self.holder.queue.set_current(first);
                    }
                    self.load_current(0);
                    if !self.holder.settings.remember_pause {
                        self.set_play_when_ready(false, ctx);
                    }
                }
            }
        }
        self.ack(Ack::IndexMoved, ctx);
        self.defer_save(ctx);
    }

    fn prev(&mut self, ctx: &mut Ctx<T>) {
        let nav = self.nav_repeat();
        if let Some(cur) = self.holder.queue.current() {
            let previous = self.holder.queue.previous_index(cur, nav);
            let go_previous = if self.holder.settings.rewind_with_prev {
                // seekToPrevious
                previous.is_some() && self.holder.position_ms() <= MAX_SEEK_TO_PREVIOUS_POSITION_MS
            } else {
                previous.is_some()
            };
            match previous {
                Some(p) if go_previous => {
                    self.holder.queue.set_current(p);
                    self.load_current(0);
                }
                _ => self.engine_seek(0),
            }
            if !self.holder.settings.remember_pause {
                self.set_play_when_ready(true, ctx);
            }
        }
        self.ack(Ack::IndexMoved, ctx);
        self.defer_save(ctx);
    }

    fn goto(&mut self, index: usize, ctx: &mut Ctx<T>) {
        let Some(heap_index) = self.holder.queue.heap_index_at(index) else { return };
        self.holder.consecutive_errors = 0;
        self.holder.queue.set_current(heap_index);
        self.load_current(0);
        if !self.holder.settings.remember_pause {
            self.set_play_when_ready(true, ctx);
        }
        self.ack(Ack::IndexMoved, ctx);
        self.defer_save(ctx);
    }

    fn play_next(&mut self, songs: Vec<Arc<T>>, ack_at: usize, ctx: &mut Ctx<T>) {
        let size = songs.len();
        let q = &mut self.holder.queue;
        let next = q.current().and_then(|c| q.next_index(c, RepeatMode::None));
        match next {
            None => q.append(songs),
            Some(n) => q.insert(n, songs),
        }
        self.sync_next();
        self.ack(Ack::PlayNext { at: ack_at, size }, ctx);
        self.defer_save(ctx);
    }

    fn add_to_queue(&mut self, songs: Vec<Arc<T>>, ack_at: usize, ctx: &mut Ctx<T>) {
        let size = songs.len();
        self.holder.queue.append(songs);
        self.sync_next();
        self.ack(Ack::AddToQueue { at: ack_at, size }, ctx);
        self.defer_save(ctx);
    }

    fn move_item(&mut self, from: usize, to: usize, ctx: &mut Ctx<T>) {
        let q = &mut self.holder.queue;
        let order = q.play_order();
        if order.is_empty() {
            return;
        }
        let (Some(&true_from), Some(&true_to)) = (order.get(from), order.get(to)) else { return };
        // ExoPlayer does not update its ShuffleOrder when moving items; this "no-op swap" moves
        // the item while keeping the order sane.
        if true_from > true_to {
            q.move_item(true_from, true_to);
            q.move_item(true_to + 1, true_from);
        } else if true_to > true_from {
            q.move_item(true_from, true_to);
            q.move_item(true_to - 1, true_from);
        }
        self.sync_next();
        self.ack(Ack::Move { from, to }, ctx);
        self.defer_save(ctx);
    }

    fn remove(&mut self, at: usize, ctx: &mut Ctx<T>) {
        let Some(true_index) = self.holder.queue.heap_index_at(at) else { return };
        let repeat = self.holder.repeat_mode;
        let outcome = self.holder.queue.remove(true_index, repeat);
        if outcome.current_removed {
            if !outcome.ended {
                self.load_current(0);
                if !self.holder.settings.remember_pause {
                    self.set_play_when_ready(true, ctx);
                }
            } else if self.holder.queue.is_empty() {
                self.load_current(0);
            }
        } else {
            self.sync_next();
        }
        self.ack(Ack::Remove { index: at }, ctx);
        if outcome.ended {
            // ExoPlayer reaches STATE_ENDED when no item follows the removed current one.
            self.on_ended(ctx);
        }
        self.defer_save(ctx);
    }

    fn shuffled(&mut self, shuffled: bool, ctx: &mut Ctx<T>) {
        let q = &mut self.holder.queue;
        if shuffled {
            let order = BetterShuffleOrder::new(q.len(), q.current(), &mut q.rng);
            q.set_shuffle(Some(order));
        } else {
            q.set_shuffle(None);
        }
        self.sync_next();
        self.ack(Ack::QueueReordered, ctx);
        self.defer_save(ctx);
    }

    fn repeat_mode(&mut self, mode: RepeatMode, ctx: &mut Ctx<T>) {
        self.holder.repeat_mode = mode;
        // updatePauseOnRepeat + the next item for auto-advance.
        self.sync_next();
        self.ack(Ack::RepeatModeChanged, ctx);
        self.defer_save(ctx);
    }

    fn seek_to(&mut self, position_ms: u64, ctx: &mut Ctx<T>) {
        self.engine_seek(position_ms);
        // EVENT_POSITION_DISCONTINUITY → ProgressionChanged.
        self.ack(Ack::ProgressionChanged, ctx);
        self.defer_save(ctx);
    }

    fn reset(&mut self, ctx: &mut Ctx<T>) {
        self.holder.queue.set_items(Vec::new(), None, 0);
        self.load_current(0);
        self.ack(Ack::NewPlayback, ctx);
        self.defer_save(ctx);
    }

    fn holder_apply_saved_state(
        &mut self,
        parent: Option<Parent>,
        raw: RawQueue<T>,
        position_ms: u64,
        repeat_mode: RepeatMode,
        send_ack: bool,
        ctx: &mut Ctx<T>,
    ) {
        let mut send_new_playback = false;
        let mut should_seek = false;
        if self.holder.parent != parent {
            self.holder.parent = parent;
            send_new_playback = true;
        }
        if raw != self.holder.queue.raw() {
            let shuffle = if raw.is_shuffled() {
                BetterShuffleOrder::try_from_order(raw.shuffled_mapping.clone())
            } else {
                None
            };
            self.holder.queue.set_items(raw.heap, shuffle, raw.heap_index.unwrap_or(0));
            // prepare(); pause()
            self.set_play_when_ready(false, ctx);
            self.load_current(position_ms);
            send_new_playback = true;
            should_seek = true;
        }
        self.repeat_mode(repeat_mode, ctx);
        // Avoid a meaningless seek on a "tight restore" (e.g. the library was reloaded).
        if !should_seek && self.holder.position_ms().abs_diff(position_ms) > 1000 {
            self.engine_seek(position_ms);
        }
        if send_new_playback && send_ack {
            self.ack(Ack::NewPlayback, ctx);
        }
    }

    /// `onPlaybackStateChanged(STATE_ENDED)`.
    fn on_ended(&mut self, ctx: &mut Ctx<T>) {
        if self.holder.repeat_mode != RepeatMode::All {
            if !self.holder.queue.is_empty() {
                self.goto(0, ctx);
            }
            self.set_play_when_ready(false, ctx);
        }
    }

    fn on_engine_event(&mut self, event: EngineEvent, ctx: &mut Ctx<T>) {
        let generation = self.holder.generation;
        match event {
            EngineEvent::StateChanged { generation: g } if g == generation => {
                self.ack(Ack::ProgressionChanged, ctx);
            }
            EngineEvent::Transitioned { generation: g, from, to } if g == generation => {
                self.holder.consecutive_errors = 0;
                match self.holder.queue.heap_index_of(to) {
                    Some(h) => {
                        self.holder.queue.set_current(h);
                        if from != to {
                            // MEDIA_ITEM_TRANSITION_REASON_AUTO (a repeat of the same item is
                            // REASON_REPEAT, which the original ignored).
                            self.ack(Ack::IndexMoved, ctx);
                            self.defer_save(ctx);
                        }
                        self.sync_next();
                    }
                    None => {
                        // The engine moved into an item that was removed meanwhile; follow the
                        // queue instead.
                        let cur = self.holder.queue.current();
                        let next = cur.and_then(|c| self.holder.queue.next_index(c, self.holder.repeat_mode));
                        match next {
                            Some(n) => {
                                self.holder.queue.set_current(n);
                                self.load_current(0);
                                self.ack(Ack::IndexMoved, ctx);
                                self.defer_save(ctx);
                            }
                            None => self.on_ended(ctx),
                        }
                    }
                }
            }
            EngineEvent::NeedNext { generation: g, after, slot } if g == generation => {
                if let Some(h) = self.holder.queue.heap_index_of(after) {
                    let next = self.next_spec(h);
                    self.holder.engine.send(Cmd::SetNext { generation, after, slot: Some(slot), next });
                }
            }
            EngineEvent::Ended { generation: g } if g == generation => self.on_ended(ctx),
            EngineEvent::PausedAtEnd { generation: g } if g == generation => {
                self.holder.play_when_ready = false;
                self.holder.predicted_position_ms = self.holder.position_ms();
                self.on_play_when_ready_changed(ctx);
            }
            EngineEvent::Error { generation: g, entry, message } if g == generation => {
                let uid = self
                    .holder
                    .queue
                    .heap_index_of(entry)
                    .map(|h| self.holder.queue.entry(h).track.uid().to_string())
                    .unwrap_or_default();
                log::error!("player error on {uid}: {message}");
                ctx.events.push(PlaybackEvent::PlaybackError { uid, message });
                self.holder.consecutive_errors += 1;
                if self.holder.consecutive_errors > self.holder.queue.len() {
                    // Every song failed: stop instead of cycling forever.
                    self.set_play_when_ready(false, ctx);
                } else {
                    // "If there's any issue, just go to the next song."
                    self.next(ctx);
                }
            }
            _ => {}
        }
    }
}

impl<T: Track> Holder<T> {
    /// The current position in ms (the engine's if it is up to date, else the predicted one).
    fn position_ms(&self) -> u64 {
        let status = self.engine.status();
        let current = self.queue.current_entry();
        let up_to_date = status.seq >= self.seq && status.generation == self.generation;
        let pos = if !up_to_date {
            self.predicted_position_ms
        } else if status.entry.is_some() && status.entry != current.map(|e| e.id) {
            // The engine already moved on; the transition event is on its way.
            current.map_or(0, |e| e.track.duration_ms())
        } else {
            status.position_ms()
        };
        match current {
            Some(e) => pos.min(e.track.duration_ms()),
            None => 0,
        }
    }

    fn progression(&self) -> Progression {
        let Some(current) = self.queue.current_entry() else { return Progression::nil() };
        let status = self.engine.status();
        let up_to_date = status.seq >= self.seq && status.generation == self.generation;
        let advancing = up_to_date && status.advancing && status.entry == Some(current.id);
        Progression::from(self.play_when_ready, advancing, self.position_ms())
    }
}
