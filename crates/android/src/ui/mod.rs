//! Hosts `coverture-ui` windows in activities.
//!
//! [`set_content`] creates a `NativeSurfaceView` for a window, makes it the activity's content
//! view (edge to edge: the UI draws under the system bars) and shows the window. A window can
//! outlive the activity: when the activity is recreated (rotation, dark mode switch), call
//! [`set_content`] again from the new activity's `on_create` with the same window to keep all UI
//! state. Several windows (the main activity and the lockscreen activity) can be shown at the
//! same time, each in its own activity.
//!
//! What this provides:
//!
//! * Drawing with OpenGL ES (EGL on the surface's `ANativeWindow`), driven by the display's
//!   vsync (`AChoreographer`) on the main thread, only when a window asks for a frame. GPU
//!   resources survive the surface being destroyed while backgrounded.
//! * Timers (`coverture_ui::Timer`) and `coverture_ui::invoke_from_event_loop`, via the main
//!   looper. Timers only run while some window is visible ([`any_window_visible`]).
//! * Scale factor from the display density, dark mode from the configuration.
//! * Touch (multi-touch, flick speed from every touch sample), mouse, hardware keys, clipboard,
//!   the soft keyboard and its composition (shown while a text field has the focus).
//! * Insets: system bars, display cutout and keyboard are set on the window.
//! * System bar icon colours follow the background of the window.
//!
//! The back button/gesture goes to [`crate::components::ActivityHooks::on_back_pressed`]. The
//! Java main looper is the event loop: never call `run()`, use [`set_content`].

pub(crate) mod egl;
mod ime;
mod input;
mod platform;
mod view;
mod window;

use jni::JNIEnv;
use coverture_ui::Window;

use crate::components::Activity;
use crate::rt::JResult;

pub use platform::ensure_platform;

/// Shows `window` (the `window()` of a component) as the content of `activity`.
///
/// Replaces the activity's content view, detaches the window from a previous activity if it
/// was shown elsewhere, and calls `window.show()`. Main thread only.
pub fn set_content(env: &mut JNIEnv, activity: &Activity, window: &Window) -> JResult<()> {
    ensure_platform();
    let Some(adapter) = platform::adapter_for(window) else {
        log::error!("set_content: the window was not created by the Android platform");
        return Err(jni::errors::Error::NullPtr("not an Android window"));
    };
    adapter.bind(env, activity)?;
    window.show();
    platform::schedule_timers();
    Ok(())
}

/// Detaches `window` from its activity (its surface is released; the component stays alive).
pub fn detach(window: &Window) {
    if let Some(a) = platform::adapter_for(window) {
        a.unbind();
    }
}

/// The activity currently hosting `window`, if any.
pub fn hosting_activity(window: &Window) -> Option<Activity> {
    platform::adapter_for(window).and_then(|a| a.activity())
}

/// Insets of a hosted window in physical pixels: `(safe_area, keyboard)`, each
/// `[top, bottom, left, right]`. The same values (in logical pixels) are in
/// `Window::safe_area` and `Window::keyboard_height`.
pub fn insets(window: &Window) -> Option<([i32; 4], [i32; 4])> {
    platform::adapter_for(window).map(|a| a.insets())
}

/// Whether any window is currently in a visible (started) activity. While none is, the
/// backend stops driving timers (and renders nothing); they resume on the next
/// `onStart`. Main thread only. Non-UI periodic work must not rely on `coverture_ui::Timer`; code that
/// pushes state into the UI can skip that work while this is `false` and refresh on
/// `ActivityHooks::on_start`.
pub fn any_window_visible() -> bool {
    platform::is_installed() && platform::any_window_visible()
}

/// Requests a frame for every window (e.g. after changing state without `mark_dirty`).
pub fn request_redraw_all() {
    platform::for_each_window(|w| w.request_redraw_internal());
}

/// Re-schedules timers after arbitrary code started some on the main thread outside a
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
            // A window that outlives its activity is shown again by `set_content`.
            if let Some(window) = w.window() {
                window.hide();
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

pub(crate) fn trim_memory(level: i32) {
    if crate::rt::is_main_thread() && platform::is_installed() {
        platform::trim_memory(level);
    }
}
