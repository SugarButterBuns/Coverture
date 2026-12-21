//! The Android system integration: everything of the original app that is not UI.
//!
//! * [`AndroidPlatform`]: `coverture_core::Platform` on the framework (storage through SAF /
//!   MediaStore / `ParcelFileDescriptor`s, `StorageManager` volumes, `AudioTrack` output with a
//!   `MediaCodec` fallback decoder, pickers and permissions, toasts, share, clipboard, ...).
//! * The playback service (`AuxioService`): foreground lifecycle, `MediaSession`, the
//!   `MediaStyle` notification, the `MediaBrowserService` tree for Android Auto and other
//!   browsers, the music loading notification, headset / noisy / media button handling,
//!   audio focus, wake locks, audio effect sessions.
//! * The home screen widget (`WidgetProvider`), the lockscreen player (trigger notification
//!   and `LockscreenActivity` window rules), the cover `ContentProvider`, the media button
//!   receiver, the Tasker "start playback" action and the launcher shortcut.
//!
//! # Using it from the app crate
//!
//! The app crate calls [`start`] from its [`crate::android_main!`] init function (instead of
//! `components::set_components`) and implements [`UiHost`] to put its Slint windows into the
//! activities:
//!
//! ```ignore
//! coverture_android::android_main!(init);
//!
//! fn init() {
//!     coverture_android::system::start(SystemConfig::default(), || Rc::new(MyUi::default()));
//! }
//!
//! impl UiHost for MyUi {
//!     fn main_activity(&self, env: &mut JNIEnv, activity: &Activity, rt: &AppRuntime) -> Rc<dyn ActivityHooks> {
//!         // Returns hooks whose on_create() calls ui::set_content(env, activity, window)
//!         // with a (possibly reused) main window. on_back_pressed() drives in-app navigation.
//!     }
//!     fn lockscreen_activity(&self, env: &mut JNIEnv, activity: &Activity, rt: &AppRuntime,
//!                            lockscreen: Lockscreen) -> Rc<dyn ActivityHooks> {
//!         // Same for the lockscreen player window; use lockscreen.load_art() for the cover and
//!         // blurred backdrop, lockscreen.request_unlock() for the swipe-up / unlock button.
//!     }
//! }
//! ```
//!
//! What the system layer does around the UI's hooks (so the UI must not):
//!
//! * MainActivity: `onResume` starts the playback service and performs the launch intent
//!   (`ACTION_VIEW` of an audio file, the shuffle shortcut, or restoring the saved state), once
//!   per intent, exactly like the original `MainActivity`; `onNewIntent` too. Activity
//!   results / permission results of [`Platform::request`](coverture_core::Platform::request)
//!   (pickers, permissions, the equalizer) are consumed before the UI's hooks see them.
//! * LockscreenActivity: window flags (show when locked, no animations), closing when the
//!   device is unlocked (`USER_PRESENT`, `onStop`, focus changes) or nothing is playing, back /
//!   home gesture → unlock prompt, cancelling the launch notification.
//! * Tasker config activity: returns the plugin result and finishes (no UI).
//!
//! The UI gets the runtime with [`runtime`]. All UI hooks run on the main thread.

mod activities;
mod bitmap;
mod browser;
mod jx;
mod lockscreen;
mod platform;
mod provider;
mod requests;
mod res;
mod service;
mod session;
mod storage;
mod tasker;
mod widgets;

use std::io;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use coverture_core::platform::Platform;
use coverture_core::runtime::AppRuntime;
use coverture_core::text::Localizer;
use jni::JNIEnv;

use crate::components::{Activity, ActivityHooks};

pub use bitmap::{backdrop_image, slint_image};
pub use coverture_core::image::CoverImage;
pub use lockscreen::{Lockscreen, LockscreenArt};
pub use platform::AndroidPlatform;
pub use res::AndroidLocalizer;

/// Builds the runtime from the platform (default: [`AppRuntime::new`]).
pub type RuntimeFactory = Box<dyn Fn(Arc<dyn Platform>) -> io::Result<AppRuntime> + Send + Sync>;

/// Options for [`start`].
#[derive(Default)]
pub struct SystemConfig {
    /// The localizer for every string the runtime resolves (notifications, Android Auto,
    /// toasts). Default: [`AndroidLocalizer`] (the strings in `android/res`, with the original
    /// English strings as fallback). The app crate can pass its full translation catalog.
    pub localizer: Option<Arc<dyn Localizer>>,
    /// Creates the runtime. Default: [`AppRuntime::new`].
    pub runtime_factory: Option<RuntimeFactory>,
}

/// The app crate's UI, hosted in the system's activities. Main thread only.
#[allow(unused_variables)]
pub trait UiHost {
    /// `MainActivity` is being created: return its hooks. Their `on_create` should show the
    /// main window with [`crate::ui::set_content`] (reusing the window across recreations).
    /// The system layer handles launch intents, the service start and request results
    /// around these hooks.
    fn main_activity(&self, env: &mut JNIEnv, activity: &Activity, rt: &AppRuntime) -> Rc<dyn ActivityHooks>;

    /// `LockscreenActivity` is being created: return its hooks, whose `on_create` shows the
    /// lockscreen player window. Window flags, closing rules and the unlock prompt are handled
    /// by the system layer; `lockscreen` offers the cover art and the unlock request.
    fn lockscreen_activity(&self, env: &mut JNIEnv, activity: &Activity, rt: &AppRuntime, lockscreen: Lockscreen) -> Rc<dyn ActivityHooks>;

    /// A launch intent of the main activity was performed (after the runtime started the
    /// action), e.g. to show the playback panel for an opened file. Default: nothing.
    fn on_launch(&self, env: &mut JNIEnv, activity: &Activity, action: &coverture_core::runtime::LaunchAction) {}
}

struct System {
    config: SystemConfig,
    platform: Arc<AndroidPlatform>,
    runtime: OnceLock<Option<AppRuntime>>,
    ui: Box<dyn Fn() -> Rc<dyn UiHost> + Send + Sync>,
}

static SYSTEM: OnceLock<System> = OnceLock::new();

thread_local! {
    static UI: std::cell::OnceCell<Rc<dyn UiHost>> = const { std::cell::OnceCell::new() };
}

/// Installs the system integration: registers every component hook. Call once from the
/// [`crate::android_main!`] init function. `ui` is called once, on the main thread, the
/// first time an activity needs the UI.
pub fn start(config: SystemConfig, ui: impl Fn() -> Rc<dyn UiHost> + Send + Sync + 'static) {
    let platform = Arc::new(AndroidPlatform::new(config.localizer.clone()));
    if SYSTEM.set(System { config, platform, runtime: OnceLock::new(), ui: Box::new(ui) }).is_err() {
        log::warn!("system::start called twice; ignored");
        return;
    }
    crate::components::set_components(crate::components::Components {
        application: Some(Box::new(|| Rc::new(activities::Application))),
        activity: Some(Box::new(activities::create_activity_hooks)),
        service: Some(Box::new(|| service::new_service_hooks())),
        cover_provider: Some(Arc::new(provider::CoverProvider)),
        media_button_receiver: Some(Arc::new(provider::MediaButtonReceiver)),
        widget: Some(Arc::new(widgets::WidgetProvider)),
    });
}

/// The platform (once [`start`] ran).
pub fn platform() -> Option<Arc<AndroidPlatform>> {
    SYSTEM.get().map(|s| s.platform.clone())
}

/// The app runtime, created on first use (normally in `Application.onCreate`, so the service,
/// widget and provider work without an activity). `None` if [`start`] was not called or the
/// runtime could not be created (logged). Any thread.
pub fn runtime() -> Option<AppRuntime> {
    let sys = SYSTEM.get()?;
    sys.runtime
        .get_or_init(|| {
            let platform: Arc<dyn Platform> = sys.platform.clone();
            let r = match &sys.config.runtime_factory {
                Some(f) => f(platform),
                None => AppRuntime::new(platform),
            };
            match r {
                Ok(rt) => {
                    log::info!("app runtime created");
                    service::wire_runtime(&rt);
                    Some(rt)
                }
                Err(e) => {
                    log::error!("creating the app runtime failed: {e}");
                    None
                }
            }
        })
        .clone()
}

/// The runtime if it already exists (never creates it).
pub(crate) fn existing_runtime() -> Option<AppRuntime> {
    SYSTEM.get()?.runtime.get()?.clone()
}

fn ui_host() -> Option<Rc<dyn UiHost>> {
    let sys = SYSTEM.get()?;
    Some(UI.with(|u| u.get_or_init(|| (sys.ui)()).clone()))
}

