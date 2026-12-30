//! The event loop side: the [`Platform`] a host installs, the clock, [`Timer`]s, running code
//! on the interface thread, and marking windows for redrawing.

use std::cell::{Cell, OnceCell, RefCell};
use std::fmt;
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use std::time::Duration;

use crate::window::{Window, WindowAdapter, WindowInner};

/// What the host (Android, the desktop, the headless harness) provides.
pub trait Platform {
    /// Creates the native side of a new window.
    fn create_window(&self, window: &Window) -> Result<Rc<dyn WindowAdapter>, PlatformError>;
    /// Monotonic time since some fixed start.
    fn now(&self) -> Duration;
    /// Runs until the last window closes. Android has its own loop.
    fn run_event_loop(&self) -> Result<(), PlatformError> {
        Err(PlatformError("this platform has no event loop of its own".into()))
    }
    /// How long a finger rests for a long press (Android: the "touch and hold delay").
    fn long_press(&self) -> Duration {
        Duration::from_millis(500)
    }
    fn set_clipboard(&self, _text: &str) {}
    fn clipboard(&self) -> Option<String> {
        None
    }
}

/// Hands closures from any thread to the interface thread.
pub trait EventLoopProxy: Send + Sync {
    fn invoke(&self, f: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError>;
}

#[derive(Debug, Clone)]
pub struct PlatformError(pub String);
impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PlatformError {}

/// The event loop is gone or was never started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventLoopError;
impl fmt::Display for EventLoopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no event loop is running")
    }
}
impl std::error::Error for EventLoopError {}

thread_local! {
    static PLATFORM: OnceCell<Rc<dyn Platform>> = const { OnceCell::new() };
    static WINDOWS: RefCell<Vec<Weak<WindowInner>>> = const { RefCell::new(Vec::new()) };
    static TIMERS: RefCell<Timers> = const { RefCell::new(Timers { list: Vec::new(), next_id: 1 }) };
}
static PROXY: OnceLock<Box<dyn EventLoopProxy>> = OnceLock::new();

/// Installs the platform of this thread (the interface thread). Fails if there is one already.
pub fn set_platform(p: Rc<dyn Platform>, proxy: Option<Box<dyn EventLoopProxy>>) -> Result<(), PlatformError> {
    PLATFORM.with(|c| c.set(p)).map_err(|_| PlatformError("a platform is already installed".into()))?;
    if let Some(proxy) = proxy {
        let _ = PROXY.set(proxy);
    }
    Ok(())
}

pub fn has_platform() -> bool {
    PLATFORM.with(|p| p.get().is_some())
}

pub(crate) fn platform() -> Option<Rc<dyn Platform>> {
    PLATFORM.with(|p| p.get().cloned())
}

/// The interface clock.
pub fn now() -> Duration {
    platform().map(|p| p.now()).unwrap_or_default()
}

/// Runs `f` on the interface thread, from any thread.
pub fn invoke_from_event_loop(f: impl FnOnce() + Send + 'static) -> Result<(), EventLoopError> {
    PROXY.get().ok_or(EventLoopError)?.invoke(Box::new(f))
}

/// Runs the platform's event loop.
pub fn run_event_loop() -> Result<(), PlatformError> {
    platform().ok_or_else(|| PlatformError("no platform".into()))?.run_event_loop()
}

pub(crate) fn register_window(w: &Rc<WindowInner>) {
    WINDOWS.with(|l| {
        let mut l = l.borrow_mut();
        l.retain(|w| w.strong_count() > 0);
        l.push(Rc::downgrade(w));
    });
}

/// State changed: every window draws a new frame. Cheap to call often.
pub fn mark_dirty() {
    // `try_with`: values dropped at thread exit may still report changes.
    let windows = WINDOWS.try_with(|l| l.borrow().iter().filter_map(Weak::upgrade).collect::<Vec<_>>());
    for w in windows.unwrap_or_default() {
        w.request_redraw();
    }
}

// ---------------------------------------------------------------------------------------------
// Timers

struct Entry {
    id: u64,
    due: Duration,
    interval: Duration,
    repeated: bool,
    // Taken out while it runs, so that it may start, stop or drop any timer (itself included).
    callback: Option<Box<dyn FnMut()>>,
}

struct Timers {
    list: Vec<Entry>,
    next_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerMode {
    SingleShot,
    Repeated,
}

/// A timer on the interface thread. Dropping it stops it.
#[derive(Default)]
pub struct Timer(Cell<u64>);

impl Timer {
    /// (Re)starts the timer.
    pub fn start(&self, mode: TimerMode, interval: Duration, callback: impl FnMut() + 'static) {
        self.stop();
        self.0.set(add_timer(mode, interval, Box::new(callback)));
    }
    /// Calls `callback` once after `delay`.
    pub fn single_shot(delay: Duration, callback: impl FnOnce() + 'static) {
        let mut callback = Some(callback);
        add_timer(
            TimerMode::SingleShot,
            delay,
            Box::new(move || {
                if let Some(c) = callback.take() {
                    c()
                }
            }),
        );
    }
    pub fn stop(&self) {
        let id = self.0.replace(0);
        if id != 0 {
            // The removed callback is dropped after the borrow ends: it may own other timers.
            let removed = TIMERS.try_with(|t| {
                let mut t = t.borrow_mut();
                t.list.iter().position(|e| e.id == id).map(|i| t.list.swap_remove(i))
            });
            drop(removed);
        }
    }
    /// Holds the timer until [`restart`](Timer::restart).
    pub fn pause(&self) {
        self.set_due(|_| Duration::MAX);
    }
    /// Runs a paused timer again, from the start of its interval.
    pub fn restart(&self) {
        let now = now();
        self.set_due(|e| now + e.interval);
    }
    fn set_due(&self, due: impl Fn(&Entry) -> Duration) {
        TIMERS.with(|t| {
            if let Some(e) = t.borrow_mut().list.iter_mut().find(|e| e.id == self.0.get()) {
                e.due = due(e);
            }
        });
    }
    pub fn running(&self) -> bool {
        let id = self.0.get();
        id != 0 && TIMERS.with(|t| t.borrow().list.iter().any(|e| e.id == id && e.due != Duration::MAX))
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn add_timer(mode: TimerMode, interval: Duration, callback: Box<dyn FnMut()>) -> u64 {
    let due = now() + interval;
    TIMERS.with(|t| {
        let mut t = t.borrow_mut();
        let id = t.next_id;
        t.next_id += 1;
        t.list.push(Entry { id, due, interval, repeated: mode == TimerMode::Repeated, callback: Some(callback) });
        id
    })
}

/// Runs every timer that is due, earliest first.
pub fn update_timers() {
    let now = now();
    // Only timers that are due at the start: one that restarts itself with no delay must not
    // keep this loop going.
    let mut due: Vec<(Duration, u64)> =
        TIMERS.with(|t| t.borrow().list.iter().filter(|e| e.due <= now).map(|e| (e.due, e.id)).collect());
    due.sort_unstable();
    for (_, id) in due {
        let callback = TIMERS.with(|t| {
            let mut t = t.borrow_mut();
            // An earlier callback may have stopped it.
            let i = t.list.iter().position(|e| e.id == id)?;
            if t.list[i].repeated {
                // Overdue repeated timers fire once, not once per missed interval.
                let e = &mut t.list[i];
                let next = e.due + e.interval;
                e.due = if next > now { next } else { now + e.interval.max(Duration::from_millis(1)) };
                e.callback.take()
            } else {
                t.list.swap_remove(i).callback
            }
        });
        let Some(mut callback) = callback else { continue };
        callback();
        // Give it back unless the callback stopped its own timer; dropped outside the borrow.
        let _unused = TIMERS.with(|t| {
            match t.borrow_mut().list.iter_mut().find(|e| e.id == id) {
                Some(e) if e.callback.is_none() => {
                    e.callback = Some(callback);
                    None
                }
                _ => Some(callback),
            }
        });
    }
}

/// How long the host may sleep before [`update_timers`] has something to do.
pub fn duration_until_next_timer() -> Option<Duration> {
    let due = TIMERS.with(|t| t.borrow().list.iter().map(|e| e.due).filter(|d| *d != Duration::MAX).min())?;
    Some(due.saturating_sub(now()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A platform with a hand-moved clock and windows that draw nowhere.
    pub(crate) struct TestPlatform(pub Cell<Duration>);
    struct NoWindow;
    impl WindowAdapter for NoWindow {
        fn request_redraw(&self) {}
    }
    impl Platform for TestPlatform {
        fn create_window(&self, _: &Window) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(Rc::new(NoWindow))
        }
        fn now(&self) -> Duration {
            self.0.get()
        }
    }
    pub(crate) fn install() -> Rc<TestPlatform> {
        let p = Rc::new(TestPlatform(Cell::new(Duration::ZERO)));
        set_platform(p.clone(), None).unwrap();
        p
    }

    #[test]
    fn timers() {
        let p = install();
        let ms = Duration::from_millis;
        let n = Rc::new(Cell::new(0));
        let t = Rc::new(Timer::default());
        let (c, me) = (n.clone(), Rc::downgrade(&t));
        // Stops itself from its own callback on the third run.
        t.start(TimerMode::Repeated, ms(10), move || {
            c.set(c.get() + 1);
            if c.get() == 3 {
                me.upgrade().unwrap().stop();
            }
        });
        assert_eq!(duration_until_next_timer(), Some(ms(10)));
        t.pause();
        assert!(!t.running());
        assert_eq!(duration_until_next_timer(), None);
        t.restart();
        assert_eq!(duration_until_next_timer(), Some(ms(10)));
        p.0.set(ms(9));
        update_timers();
        assert_eq!(n.get(), 0);
        p.0.set(ms(500));
        update_timers();
        assert_eq!(n.get(), 1, "an overdue repeated timer fires once");
        p.0.set(ms(510));
        update_timers();
        p.0.set(ms(530));
        update_timers();
        p.0.set(ms(900));
        update_timers();
        assert_eq!(n.get(), 3);
        assert!(!t.running());
        let c = n.clone();
        Timer::single_shot(ms(5), move || {
            c.set(100);
            Timer::single_shot(ms(0), move || c.set(101));
        });
        p.0.set(ms(905));
        update_timers();
        assert_eq!(n.get(), 100);
        update_timers();
        assert_eq!(n.get(), 101);
        assert_eq!(duration_until_next_timer(), None);
    }
}
