//! [`coverture_ui::Platform`] for Android: window registry, vsync-driven frames, timers.

use std::cell::{Cell, RefCell};
use std::ffi::{c_long, c_void};
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use coverture_ui::runtime::EventLoopProxy;
use coverture_ui::{EventLoopError, Platform, PlatformError, Window, WindowAdapter};
use jni::JNIEnv;
use jni::objects::JValue;

use super::window::AndroidWindowAdapter;
use crate::components::Activity;
use crate::rt::main_thread::{MainRunnable, post_to_main};
use crate::rt::{self, JResult, is_main_thread, monotonic_nanos, with_env};

/// Monotonic time (ns) at which the platform was created: the interface clock's origin.
static START_NANOS: OnceLock<i64> = OnceLock::new();

/// Converts a `CLOCK_MONOTONIC` time in nanoseconds (e.g. a `MotionEvent` time) to the
/// interface clock.
pub(crate) fn ui_time(monotonic: i64) -> Duration {
    let start = *START_NANOS.get_or_init(monotonic_nanos);
    Duration::from_nanos(monotonic.saturating_sub(start).max(0) as u64)
}

struct AndroidPlatform;

thread_local! {
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
    static WINDOWS: RefCell<Vec<Weak<AndroidWindowAdapter>>> = const { RefCell::new(Vec::new()) };
    /// The system is in night mode.
    static NIGHT: Cell<bool> = const { Cell::new(false) };
    /// The time of the frame being built: all of it, and so every animation in it, uses the
    /// moment of the display refresh, however late the callback runs.
    static FRAME_TIME: Cell<Option<Duration>> = const { Cell::new(None) };
    static FRAME_POSTED: Cell<bool> = const { Cell::new(false) };
    static TIMER: RefCell<Option<MainRunnable>> = const { RefCell::new(None) };
    static TIMER_DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Whether timers are being driven (some window visible).
    static TIMERS_RUNNING: Cell<bool> = const { Cell::new(false) };
    static LAST_FRAME: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static FRAME_STATS: Cell<(Option<Instant>, u32)> = const { Cell::new((None, 0)) };
}

/// Installs the interface platform on the main thread (idempotent; done automatically before any
/// activity hook runs). Does nothing on other threads.
pub fn ensure_platform() {
    if !is_main_thread() || INSTALLED.with(|i| i.get()) {
        return;
    }
    START_NANOS.get_or_init(monotonic_nanos);
    INSTALLED.with(|i| i.set(true));
    let _ = with_env(|env| {
        let config = read_configuration(env, rt::context()?)?;
        NIGHT.set(config.night == Some(true));
        Ok(())
    });
    if let Err(e) = coverture_ui::set_platform(Rc::new(AndroidPlatform), Some(Box::new(Proxy))) {
        log::error!("installing the interface platform failed: {e}");
    }
}

pub(crate) fn is_installed() -> bool {
    INSTALLED.with(|i| i.get())
}

pub(crate) fn register_window(w: &Rc<AndroidWindowAdapter>) {
    WINDOWS.with(|ws| {
        let mut ws = ws.borrow_mut();
        ws.retain(|w| w.strong_count() > 0);
        ws.push(Rc::downgrade(w));
    });
}

pub(crate) fn windows() -> Vec<Rc<AndroidWindowAdapter>> {
    WINDOWS.with(|ws| ws.borrow().iter().filter_map(Weak::upgrade).collect())
}

pub(crate) fn for_each_window(mut f: impl FnMut(&Rc<AndroidWindowAdapter>)) {
    for w in windows() {
        f(&w);
    }
}

pub(crate) fn window_by_id(id: i64) -> Option<Rc<AndroidWindowAdapter>> {
    windows().into_iter().find(|w| w.id == id)
}

pub(crate) fn adapter_for(window: &Window) -> Option<Rc<AndroidWindowAdapter>> {
    let adapter = window.adapter();
    windows().into_iter().find(|w| std::ptr::addr_eq(Rc::as_ptr(w), Rc::as_ptr(&adapter)))
}

impl Platform for AndroidPlatform {
    fn create_window(&self, window: &Window) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        window.set_system_dark(NIGHT.get());
        let w = AndroidWindowAdapter::new(window.downgrade());
        register_window(&w);
        Ok(w)
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        Err(PlatformError(
            "on Android the Java main looper is the event loop: use show() (ui::set_content), not run()".into(),
        ))
    }

    fn now(&self) -> Duration {
        FRAME_TIME.get().unwrap_or_else(|| ui_time(monotonic_nanos()))
    }

    fn set_clipboard(&self, text: &str) {
        let _ = with_env(|env| {
            let cm = rt::system_service(env, "clipboard")?;
            let label = env.new_string("")?;
            let t = env.new_string(text)?;
            let clip = env
                .call_static_method(
                    "android/content/ClipData",
                    "newPlainText",
                    "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;",
                    &[JValue::Object(&label), JValue::Object(&t)],
                )?
                .l()?;
            env.call_method(&cm, "setPrimaryClip", "(Landroid/content/ClipData;)V", &[JValue::Object(&clip)])?;
            Ok(())
        });
    }

    fn clipboard(&self) -> Option<String> {
        with_env(|env| {
            let cm = rt::system_service(env, "clipboard")?;
            let clip = env.call_method(&cm, "getPrimaryClip", "()Landroid/content/ClipData;", &[])?.l()?;
            if clip.is_null() || env.call_method(&clip, "getItemCount", "()I", &[])?.i()? == 0 {
                return Ok(None);
            }
            let item = env.call_method(&clip, "getItemAt", "(I)Landroid/content/ClipData$Item;", &[JValue::Int(0)])?.l()?;
            let ctx = rt::context()?;
            let text = env
                .call_method(&item, "coerceToText", "(Landroid/content/Context;)Ljava/lang/CharSequence;", &[JValue::Object(ctx)])?
                .l()?;
            Ok(Some(rt::char_sequence(env, &text)?))
        })
        .ok()
        .flatten()
    }

    fn long_press(&self) -> Duration {
        static TIMEOUT: OnceLock<u64> = OnceLock::new();
        Duration::from_millis(*TIMEOUT.get_or_init(|| {
            with_env(|env| env.call_static_method("android/view/ViewConfiguration", "getLongPressTimeout", "()I", &[])?.i())
                .map(|v| v.max(100) as u64)
                .unwrap_or(500)
        }))
    }
}

struct Proxy;

impl EventLoopProxy for Proxy {
    fn invoke(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
        post_to_main(move || {
            event();
            schedule_timers();
        });
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Configuration: density, night mode
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub(crate) struct Configuration {
    pub density: f32,
    /// `Some(true)` dark, `Some(false)` light.
    pub night: Option<bool>,
}

/// Reads the configuration of a `Context` (an activity for per-window values).
pub(crate) fn read_configuration(env: &mut JNIEnv, context: &jni::objects::JObject) -> JResult<Configuration> {
    let res = env.call_method(context, "getResources", "()Landroid/content/res/Resources;", &[])?.l()?;
    let dm = env.call_method(&res, "getDisplayMetrics", "()Landroid/util/DisplayMetrics;", &[])?.l()?;
    let density = env.get_field(&dm, "density", "F")?.f()?;
    let conf = env.call_method(&res, "getConfiguration", "()Landroid/content/res/Configuration;", &[])?.l()?;
    let ui_mode = env.get_field(&conf, "uiMode", "I")?.i()?;
    Ok(Configuration {
        density: if density > 0.0 { density } else { 1.0 },
        night: match ui_mode & 0x30 {
            0x10 => Some(false),
            0x20 => Some(true),
            _ => None,
        },
    })
}

/// Applies an activity's configuration (on create / configuration change).
pub(crate) fn apply_configuration(env: &mut JNIEnv, activity: &Activity) {
    match read_configuration(env, activity.obj()) {
        Ok(config) => {
            let night = config.night == Some(true);
            NIGHT.set(night);
            for_each_window(|w| {
                if let Some(window) = w.window() {
                    window.set_system_dark(night);
                }
                if w.activity().is_some_and(|a| a == *activity) {
                    w.set_scale_factor(config.density);
                }
            });
        }
        Err(e) => rt::log_error(env, "reading the configuration", &e),
    }
}

// ---------------------------------------------------------------------------------------------
// Frames (AChoreographer) and timers
// ---------------------------------------------------------------------------------------------

#[repr(C)]
struct AChoreographer {
    _p: [u8; 0],
}

type FrameCallback = unsafe extern "C" fn(frame_time_nanos: c_long, data: *mut c_void);
type FrameCallback64 = unsafe extern "C" fn(frame_time_nanos: i64, data: *mut c_void);

#[link(name = "android")]
unsafe extern "C" {
    fn AChoreographer_getInstance() -> *mut AChoreographer;
    fn AChoreographer_postFrameCallback(c: *mut AChoreographer, cb: FrameCallback, data: *mut c_void);
}

type PostFrameCallback64 = unsafe extern "C" fn(*mut AChoreographer, FrameCallback64, *mut c_void);

fn post_frame_callback_64() -> Option<PostFrameCallback64> {
    static F: OnceLock<usize> = OnceLock::new();
    let p = *F.get_or_init(|| unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"AChoreographer_postFrameCallback64".as_ptr()) as usize });
    (p != 0).then(|| unsafe { std::mem::transmute::<usize, PostFrameCallback64>(p) })
}

unsafe extern "C" fn frame_callback(_t: c_long, _data: *mut c_void) {
    // On 32-bit systems `c_long` is too short for the time.
    on_frame(monotonic_nanos());
}

unsafe extern "C" fn frame_callback_64(t: i64, _data: *mut c_void) {
    on_frame(t);
}

/// Whether any window is hosted by a started (i.e. visible) activity.
pub(crate) fn any_window_visible() -> bool {
    windows().iter().any(|w| w.activity().is_some_and(|a| a.is_started()))
}

/// Asks for a vsync callback (one at a time; main thread only). Nothing while no window has a
/// surface to draw on: the pending redraw is kept (`needs_redraw`) and done when a surface
/// comes back (`surface_created` / `surface_changed` / `onStart` request a frame again).
pub(crate) fn request_frame() {
    if !is_main_thread() {
        post_to_main(request_frame);
        return;
    }
    if !windows().iter().any(|w| w.can_render()) {
        return;
    }
    if FRAME_POSTED.with(|f| f.replace(true)) {
        return;
    }
    unsafe {
        let c = AChoreographer_getInstance();
        if c.is_null() {
            FRAME_POSTED.with(|f| f.set(false));
            log::error!("no AChoreographer on the main thread");
            return;
        }
        match post_frame_callback_64() {
            Some(post64) => post64(c, frame_callback_64, std::ptr::null_mut()),
            None => AChoreographer_postFrameCallback(c, frame_callback, std::ptr::null_mut()),
        }
    }
}

fn on_frame(time: i64) {
    FRAME_POSTED.with(|f| f.set(false));
    let time = ui_time(time);
    if windows().iter().any(|w| w.is_touched()) {
        // Ready for every refresh while a finger is down: asking for a frame only when the
        // finger has moved misses each refresh that comes right after the movement.
        request_frame();
    }
    // Never before a time that was already given out.
    let time = time.max(LAST_FRAME.get());
    LAST_FRAME.set(time);
    let r = std::panic::catch_unwind(|| {
        coverture_ui::update_timers();
        FRAME_TIME.set(Some(time));
        // Not `any`: every window gets its turn. One that animates asks for the next frame
        // itself while it is built.
        let rendered = windows().iter().filter(|w| w.render_if_needed()).count();
        FRAME_TIME.set(None);
        if rendered > 0 {
            count_frame();
        }
        schedule_timers();
    });
    if r.is_err() {
        FRAME_TIME.set(None);
        log::error!("frame callback panicked");
    }
}

/// Logs the frame rate every 5 s while frames are being rendered (debug builds).
fn count_frame() {
    if !cfg!(debug_assertions) {
        return;
    }
    FRAME_STATS.with(|s| {
        let (start, n) = s.get();
        let now = Instant::now();
        match start {
            Some(t) if now.duration_since(t) >= Duration::from_secs(5) => {
                let secs = now.duration_since(t).as_secs_f32();
                log::debug!("rendered {} frames in {secs:.1} s ({:.1} fps)", n + 1, (n + 1) as f32 / secs);
                s.set((Some(now), 0));
            }
            Some(t) if now.duration_since(t) >= Duration::from_millis(500) && n == 0 => s.set((Some(now), 1)),
            Some(t) => s.set((Some(t), n + 1)),
            None => s.set((Some(now), 1)),
        }
    });
}

/// Arms the main-thread timer for the next timer deadline.
///
/// Only while some window is visible: these timers drive the UI alone (tickers, animation and
/// snackbar timers), so with every activity stopped (music playing in the background) they
/// would only wake the CPU for nothing. They are resumed by the `onStart` callback (which ends
/// with [`schedule_timers`]); overdue repeated timers then fire once, as after any delay.
pub(crate) fn schedule_timers() {
    if !is_installed() {
        return;
    }
    let visible = any_window_visible();
    if TIMERS_RUNNING.with(|r| r.replace(visible)) != visible {
        log::debug!("interface timers {}", if visible { "resumed (a window is visible)" } else { "paused (no window visible)" });
    }
    let next = if visible { coverture_ui::duration_until_next_timer() } else { None };
    TIMER.with(|t| {
        let mut t = t.borrow_mut();
        let Some(delay) = next else {
            if TIMER_DEADLINE.with(|d| d.take()).is_some() {
                if let Some(r) = t.as_ref() {
                    r.cancel();
                }
            }
            return;
        };
        let now = Instant::now();
        let deadline = now + delay;
        if let Some(current) = TIMER_DEADLINE.with(|d| d.get()) {
            // A pending wake-up at (or just before) the same deadline is good enough.
            if current >= now && current <= deadline + Duration::from_millis(1) && current + Duration::from_millis(1) >= deadline {
                return;
            }
        }
        if t.is_none() {
            match MainRunnable::new(on_timer) {
                Ok(r) => *t = Some(r),
                Err(e) => {
                    log::error!("creating the timer runnable failed: {e}");
                    return;
                }
            }
        }
        // Round up so the timer is due when we wake (postDelayed has millisecond resolution).
        let ms = Duration::from_millis(delay.as_nanos().div_ceil(1_000_000) as u64);
        if t.as_ref().unwrap().post_delayed(ms) {
            TIMER_DEADLINE.with(|d| d.set(Some(deadline)));
        }
    });
}

fn on_timer() {
    TIMER_DEADLINE.with(|d| d.set(None));
    if any_window_visible() {
        coverture_ui::update_timers();
    }
    schedule_timers();
}

pub(crate) fn trim_memory(level: i32) {
    // TRIM_MEMORY_UI_HIDDEN (20) and above: the UI is not visible; free GPU caches of windows
    // without a surface.
    if level >= 20 {
        for_each_window(|w| w.release_gpu_resources_if_hidden());
    }
}
