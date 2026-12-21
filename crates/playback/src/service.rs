//! Platform-independent parts of the playback service (port of `PlaybackServiceFragment`): the
//! 30-minute auto-stop timer, task-removal handling and the mapping of service start reasons to
//! deferred playback actions.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::command::DeferredPlayback;
use crate::event::{PlaybackListener, QueueList};
use crate::manager::PlaybackStateManager;
use crate::progression::Progression;
use crate::track::{Parent, Track};

/// How long playback may stay paused (with an ongoing session) before the session is ended.
pub const AUTO_STOP_DELAY: Duration = Duration::from_secs(30 * 60);

/// Why the playback service was started (the original `INTENT_KEY_START_ID` values).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartReason {
    /// Started by the app's activity: nothing to do.
    Activity,
    /// Started by the Tasker plugin: restore and play, or shuffle all.
    Tasker,
    /// Started for a media button. `handled` is whether the platform could dispatch the button
    /// event to the session; if not (malformed intent), restore and play, or shuffle all.
    MediaButton {
        /// Whether the media button intent was dispatched.
        handled: bool,
    },
    /// Started some other way (e.g. by an external app or Android Auto). `media_button_handled`
    /// is whether the intent turned out to be a media button intent that was dispatched.
    Other {
        /// Whether the intent was a dispatched media button intent.
        media_button_handled: bool,
    },
}

impl StartReason {
    /// The deferred action to perform for this start, if any (`PlaybackServiceFragment.start`).
    pub fn deferred_action(self) -> Option<DeferredPlayback> {
        let restore_and_play = || DeferredPlayback::RestoreState {
            play: true,
            fallback: Some(Box::new(DeferredPlayback::ShuffleAll)),
        };
        match self {
            StartReason::Activity => None,
            StartReason::Tasker => Some(restore_and_play()),
            StartReason::MediaButton { handled } => (!handled).then(restore_and_play),
            StartReason::Other { media_button_handled } => (!media_button_handled)
                .then_some(DeferredPlayback::RestoreState { play: false, fallback: None }),
        }
    }
}

struct Timer {
    deadline: Mutex<(Option<Instant>, bool)>,
    cond: Condvar,
}

/// Schedules the auto-stop on play-state changes (`updateAutoStopTimer`) and cancels it on new
/// playback.
struct AutoStopListener<T: Track> {
    timer: Arc<Timer>,
    manager: PlaybackStateManager<T>,
    delay: Duration,
}

impl<T: Track> PlaybackListener<T> for AutoStopListener<T> {
    fn on_new_playback(&self, _: Option<&Parent>, _: &QueueList<T>, _: Option<usize>, _: bool) {
        self.timer.deadline.lock().unwrap().0 = None;
        self.timer.cond.notify_all();
    }

    fn on_progression_changed(&self, progression: Progression) {
        let mut d = self.timer.deadline.lock().unwrap();
        if progression.is_playing {
            d.0 = None;
        } else if self.manager.session_ongoing() {
            d.0 = Some(Instant::now() + self.delay);
        }
        self.timer.cond.notify_all();
    }
}

/// The service-scoped helper. Create it when the platform playback service starts and call
/// [`release`](Self::release) when it is destroyed.
pub struct PlaybackService<T: Track> {
    manager: PlaybackStateManager<T>,
    listener: Arc<dyn PlaybackListener<T>>,
    timer: Arc<Timer>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl<T: Track> PlaybackService<T> {
    /// Attach to the manager and start the auto-stop timer.
    pub fn attach(manager: PlaybackStateManager<T>) -> Self {
        Self::attach_with_delay(manager, AUTO_STOP_DELAY)
    }

    /// Like [`attach`](Self::attach) with a custom auto-stop delay (tests).
    pub fn attach_with_delay(manager: PlaybackStateManager<T>, delay: Duration) -> Self {
        let timer = Arc::new(Timer { deadline: Mutex::new((None, false)), cond: Condvar::new() });
        let listener = Arc::new(AutoStopListener { timer: timer.clone(), manager: manager.clone(), delay });
        let thread_timer = timer.clone();
        let thread_manager = manager.clone();
        let thread = std::thread::Builder::new()
            .name("coverture-autostop".into())
            .spawn(move || {
                let mut d = thread_timer.deadline.lock().unwrap();
                loop {
                    if d.1 {
                        return;
                    }
                    match d.0 {
                        None => d = thread_timer.cond.wait(d).unwrap(),
                        Some(deadline) => {
                            let now = Instant::now();
                            if now >= deadline {
                                d.0 = None;
                                drop(d);
                                log::debug!("auto-stop timer expired");
                                thread_manager.end_session();
                                d = thread_timer.deadline.lock().unwrap();
                            } else {
                                d = thread_timer.cond.wait_timeout(d, deadline - now).unwrap().0;
                            }
                        }
                    }
                }
            })
            .expect("failed to spawn the auto-stop thread");
        let listener: Arc<dyn PlaybackListener<T>> = listener;
        manager.add_listener(listener.clone());
        let service = Self { manager, listener, timer, thread: Some(thread) };
        let playing = service.manager.progression().is_playing;
        service.update_timer(playing, delay);
        service
    }

    fn update_timer(&self, is_playing: bool, delay: Duration) {
        let mut d = self.timer.deadline.lock().unwrap();
        if is_playing {
            d.0 = None;
        } else if self.manager.session_ongoing() {
            d.0 = Some(Instant::now() + delay);
        }
        self.timer.cond.notify_all();
    }

    /// `handleTaskRemoved`: end the session if paused, or if "exit on task removal" is on.
    pub fn handle_task_removed(&self) {
        self.manager.handle_task_removed();
    }

    /// `start`: perform the deferred action for this start reason.
    pub fn start(&self, reason: StartReason) {
        if let Some(action) = reason.deferred_action() {
            self.manager.play_deferred(action);
        }
    }

    /// Stop the timer and detach from the manager.
    pub fn release(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.manager.remove_listener(&self.listener);
        {
            let mut d = self.timer.deadline.lock().unwrap();
            d.1 = true;
            self.timer.cond.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl<T: Track> Drop for PlaybackService<T> {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.shutdown();
        }
    }
}
