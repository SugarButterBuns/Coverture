//! The Android platform layer of Coverture: JNI runtime, component lifecycle, a Slint platform
//! backend and audio output — 100% Rust (framework classes via JNI, NDK C APIs via FFI).
//!
//! # Getting started
//!
//! The app crate (a `cdylib` loaded by the generated `Auxio` application class) registers its
//! hooks from an init function declared with [`android_main!`]. That function runs inside
//! `JNI_OnLoad`, before any component callback:
//!
//! ```ignore
//! coverture_android::android_main!(init);
//!
//! fn init() {
//!     coverture_android::components::set_components(Components {
//!         activity: Some(Box::new(|kind| Box::new(MyActivityHooks::new(kind)))),
//!         ..Default::default()
//!     });
//! }
//! ```
//!
//! # Modules
//!
//! * [`rt`]: the JVM, the app context, the class cache (app classes through the app class
//!   loader, so any thread can use them), helpers for framework calls, exceptions and
//!   logging (`log` → logcat; panics are logged too).
//! * [`main_thread`]: run closures on the main (UI) thread, reusable Java `Runnable`s.
//! * [`components`]: hooks for the application, the three activities, the playback service,
//!   the cover content provider, the media button receiver and the widget; [`components::Activity`]
//!   handles with permission / activity-result helpers.
//! * [`callbacks`]: Java interfaces implemented by Rust closures (`JavaProxy`), broadcast
//!   receivers, content observers, audio device callbacks, media session callbacks.
//! * [`ui`]: the Slint platform: [`ui::set_content`] shows a Slint window in an activity.
//! * [`audio`]: `AudioTrack` sink, `MediaCodec` fallback decoder, audio focus, noisy/effects.
//! * [`system`]: the whole system integration on top of the above (`Platform` implementation,
//!   playback service, media session, notifications, Android Auto browser, widget, lockscreen
//!   player, cover provider, Tasker). The app crate calls [`system::start`] with its
//!   [`system::UiHost`] instead of [`components::set_components`].
//!
//! # Threads
//!
//! Component hooks, UI and Java-interface callbacks run on the main thread. Any thread may make
//! framework calls through [`rt::with_env`] (threads are attached as daemons on first use).
//! Every exported native catches panics and Java exceptions: a failing hook logs an error and
//! returns a safe default; it never crashes the app.

#![cfg(target_os = "android")]
// Casts differ per ABI (c_long, time_t); nested `if let`s are kept readable.
#![allow(clippy::unnecessary_cast, clippy::collapsible_if, clippy::missing_transmute_annotations, clippy::too_many_arguments)]

pub mod audio;
pub mod callbacks;
pub mod components;
pub mod rt;
pub mod system;
pub mod ui;

pub use rt::main_thread;

pub use jni;
pub use slint;

/// The `long` field holding the Rust handle in every generated helper class.
pub(crate) const HANDLE_FIELD: &str = "nativeHandle";

/// Name of the app init function defined by [`android_main!`].
const MAIN_SYMBOL: &std::ffi::CStr = c"coverture_android_main";

/// Declares the app's init function, called once from `JNI_OnLoad` (on the thread loading the
/// library, normally the main thread, before `Application.onCreate`). Register component
/// hooks there with [`components::set_components`].
#[macro_export]
macro_rules! android_main {
    ($init:path) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn coverture_android_main() {
            $init()
        }
    };
}

/// Finds the app's [`android_main!`] function in the library containing this crate.
fn find_main() -> Option<extern "C" fn()> {
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        let here = find_main as *const () as *const libc::c_void;
        let mut handle = std::ptr::null_mut();
        if libc::dladdr(here, &mut info) != 0 && !info.dli_fname.is_null() {
            handle = libc::dlopen(info.dli_fname, libc::RTLD_NOW | libc::RTLD_NOLOAD);
        }
        let sym = if handle.is_null() {
            libc::dlsym(libc::RTLD_DEFAULT, MAIN_SYMBOL.as_ptr())
        } else {
            let s = libc::dlsym(handle, MAIN_SYMBOL.as_ptr());
            libc::dlclose(handle);
            s
        };
        (!sym.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, extern "C" fn()>(sym))
    }
}

/// Called by the VM when `System.loadLibrary` loads us.
///
/// # Safety
///
/// Only the VM calls this, with a valid `JavaVM` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn JNI_OnLoad(vm: *mut jni::sys::JavaVM, _reserved: *mut std::ffi::c_void) -> jni::sys::jint {
    let r = std::panic::catch_unwind(|| {
        let vm = match unsafe { jni::JavaVM::from_raw(vm) } {
            Ok(vm) => vm,
            Err(_) => return,
        };
        if let Err(e) = rt::init_vm(vm) {
            log::error!("initializing the JNI runtime failed: {e}");
            return;
        }
        let _ = rt::with_env(|env| {
            if let Err(e) = main_thread::init(env) {
                rt::log_error(env, "initializing the main thread handler", &e);
            }
            Ok(())
        });
        log::info!("Coverture native library loaded (API {})", rt::sdk_int());
        match find_main() {
            Some(main) => main(),
            None => log::warn!("no android_main! function found: all component hooks use defaults"),
        }
    });
    if r.is_err() {
        log::error!("JNI_OnLoad panicked");
    }
    jni::sys::JNI_VERSION_1_6
}
