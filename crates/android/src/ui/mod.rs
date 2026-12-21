//! The Slint platform backend: Slint windows hosted in activities.
//!
//! # Showing a Slint UI in an activity
//!
//! ```ignore
//! slint::slint! { export component MainWindow inherits Window { /* ... */ } }
//!
//! impl ActivityHooks for MainHooks {
//!     fn on_create(&self, env: &mut JNIEnv, activity: &Activity, _saved: &JObject) {
//!         // Created on the main thread; the platform is already installed.
//!         let ui = self.ui.get_or_init(|| MainWindow::new().unwrap());
//!         coverture_android::ui::set_content(env, activity, ui.window()).unwrap();
//!     }
//! }
//! ```
//!
//! [`set_content`] creates a `NativeSurfaceView` for the window, makes it the activity's
//! content view (edge to edge: the UI draws under the system bars) and shows the window. The
//! Slint component can outlive the activity: when the activity is recreated (rotation, dark
//! mode switch), call [`set_content`] again from the new activity's `on_create` with the same
//! component to keep all UI state. Several windows (e.g. the main activity and the lockscreen
//! activity) can be shown at the same time, each in its own activity.
//!
//! # What the backend provides
//!
//! * Rendering with FemtoVG on OpenGL ES (EGL on the surface's `ANativeWindow`), driven by the
//!   display's vsync (`AChoreographer`) on the main thread, only when Slint requests a redraw
//!   or animations run. GPU resources survive the surface being destroyed while backgrounded.
//! * Slint timers (`slint::Timer`) and `slint::invoke_from_event_loop` / `spawn_local`, via
//!   the main looper. Timers only run while some window is visible ([`any_window_visible`]).
//! * Scale factor from the display density, font size from the system font scale, light/dark
//!   color scheme from the configuration (`Palette.color-scheme`), reduced motion when
//!   animations are disabled.
//! * Touch (multi-touch, flick velocity from the touch samples), mouse wheel / hover,
//!   hardware keys, the soft keyboard and IME composition for `TextInput`/`LineEdit`
//!   (shown/hidden automatically when a text input gains/loses focus), clipboard.
//! * Insets: `Window.safe-area-insets` (system bars + display cutout) and
//!   `Window.virtual-keyboard-position/size` (the IME) are set on the Slint `Window`, so the
//!   `.slint` code can pad itself, e.g. `padding-top: root.safe-area-insets.top;`.
//! * System bar icon colors follow the window `background` (light background → dark icons).
//!
//! The back button/gesture goes to [`crate::components::ActivityHooks::on_back_pressed`], not
//! to Slint.
//!
//! `slint::run_event_loop()` / `ComponentHandle::run()` must not be used on Android: the Java
//! main looper is the event loop. Use `show()` (done by [`set_content`]).

pub(crate) mod egl;
mod ime;
mod input;
mod platform;
mod view;
mod window;

use jni::JNIEnv;
use slint::platform::WindowAdapter;

use crate::components::Activity;
use crate::rt::JResult;

pub use platform::ensure_platform;

/// Shows `window` (the `window()` of a Slint component) as the content of `activity`.
///
/// Replaces the activity's content view, detaches the window from a previous activity if it
/// was shown elsewhere, and calls `window.show()`. Main thread only.
pub fn set_content(env: &mut JNIEnv, activity: &Activity, window: &slint::Window) -> JResult<()> {
    ensure_platform();
    let Some(adapter) = platform::adapter_for(window) else {
        log::error!("set_content: the window was not created by the Android platform");
        return Err(jni::errors::Error::NullPtr("not an Android Slint window"));
    };
    adapter.bind(env, activity)?;
    if let Err(e) = window.show() {
        log::error!("set_content: window.show() failed: {e}");
    }
    platform::schedule_timers();
    Ok(())
}

/// Detaches `window` from its activity (its surface is released; the component stays alive).
pub fn detach(window: &slint::Window) {
    if let Some(a) = platform::adapter_for(window) {
        a.unbind();
    }
}

/// The activity currently hosting `window`, if any.
pub fn hosting_activity(window: &slint::Window) -> Option<Activity> {
    platform::adapter_for(window).and_then(|a| a.activity())
}

/// Insets of a hosted window in physical pixels: `(safe_area, keyboard)`, each
/// `[top, bottom, left, right]`. The same values (in logical pixels) are available in `.slint`
/// as `Window.safe-area-insets` and `Window.virtual-keyboard-size`.
pub fn insets(window: &slint::Window) -> Option<([i32; 4], [i32; 4])> {
    platform::adapter_for(window).map(|a| a.insets())
}

/// Whether any Slint window is currently in a visible (started) activity. While none is, the
/// backend stops driving Slint timers (and renders nothing); they resume on the next
/// `onStart`. Main thread only. Non-UI periodic work must not rely on `slint::Timer`; code that
/// pushes state into the UI can skip that work while this is `false` and refresh on
/// `ActivityHooks::on_start`.
pub fn any_window_visible() -> bool {
    platform::is_installed() && platform::any_window_visible()
}

/// Requests a frame for every window (e.g. after changing state Slint can't observe).
pub fn request_redraw_all() {
    platform::for_each_window(|w| w.request_redraw_internal());
}

/// Re-schedules Slint timers after arbitrary code touched Slint on the main thread outside a
/// callback of this crate (e.g. from a closure posted with `post_local`). Callbacks of this
/// crate (lifecycle hooks, input, `invoke_from_event_loop`) do it automatically.
pub fn after_callback() {
    if crate::rt::is_main_thread() && platform::is_installed() {
        platform::schedule_timers();
    }
}

pub(crate) fn activity_created(env: &mut JNIEnv, activity: &Activity) {
    platform::apply_configuration(env, activity);
}

pub(crate) fn activity_destroyed(_env: &mut JNIEnv, activity: &Activity) {
    platform::for_each_window(|w| {
        if w.activity().is_some_and(|a| a == *activity) {
            w.unbind();
            // Slint keeps a strong reference to the component of a shown window, so without this
            // a window made for one activity (the lockscreen player) would never be freed, nor
            // would its GL context. A window that outlives its activity is shown again by
            // `set_content`.
            if let Err(e) = w.window().hide() {
                log::error!("hiding a window of {activity:?} failed: {e}");
            }
        }
    });
}

pub(crate) fn activity_visibility_changed(env: &mut JNIEnv, activity: &Activity) {
    let started = activity.is_started();
    // "Remove animations" changes no configuration: re-read it whenever the user comes back.
    if started {
        platform::apply_configuration(env, activity);
    }
    platform::for_each_window(|w| {
        if w.activity().is_some_and(|a| a == *activity) && started {
            w.request_redraw_internal();
        }
    });
}

pub(crate) fn configuration_changed(env: &mut JNIEnv, activity: &Activity) {
    platform::apply_configuration(env, activity);
}

pub(crate) fn window_focus_changed(activity: &Activity, focused: bool) {
    platform::for_each_window(|w| {
        if w.activity().is_some_and(|a| a == *activity) {
            w.set_active(focused);
        }
    });
}

pub(crate) fn trim_memory(level: i32) {
    if crate::rt::is_main_thread() && platform::is_installed() {
        platform::trim_memory(level);
    }
}
