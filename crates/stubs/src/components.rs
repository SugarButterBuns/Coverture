//! The manifest components. Class names must match `android/AndroidManifest.xml`
//! and stay identical to the original app's.
//!
//! Note on start-up order: Android instantiates the `Application` (running
//! its static initializer, which loads the library), then calls every
//! `ContentProvider.onCreate`, and only then `Application.onCreate`. Every
//! component also loads the library itself, so it is loaded even in processes
//! where the custom `Application` isn't used (e.g. restricted backup mode).

use crate::{lifecycle, t, LIBRARY_NAME};
use dexgen::{ClassSpec, ConstructorSpec, MethodSpec};

pub const APPLICATION: &str = "org.oxycblt.auxio.Auxio";
pub const MAIN_ACTIVITY: &str = "org.oxycblt.auxio.MainActivity";
pub const LOCKSCREEN_ACTIVITY: &str = "org.oxycblt.auxio.playback.lockscreen.LockscreenActivity";
pub const SERVICE: &str = "org.oxycblt.auxio.AuxioService";
pub const COVER_PROVIDER: &str = "org.oxycblt.auxio.image.CoverProvider";
pub const MEDIA_BUTTON_RECEIVER: &str = "org.oxycblt.auxio.playback.service.MediaButtonReceiver";
pub const WIDGET_PROVIDER: &str = "org.oxycblt.auxio.widgets.WidgetProvider";
pub const TASKER_ACTIVITY: &str = "org.oxycblt.auxio.tasker.ActivityConfigStartAction";

const NONE: &[&str] = &[];

/// A component class: public, no-arg constructor, loads the library.
fn component(name: &str, superclass: &str) -> ClassSpec {
    ClassSpec::new(name, superclass).load_library(LIBRARY_NAME).constructor(ConstructorSpec::default())
}

/// The activity lifecycle forwarded to Rust. Methods whose framework
/// implementation must (or should) run are `SuperThenNative`; `onBackPressed`
/// is fully native so Rust decides whether to navigate back or call
/// `Activity.onBackPressed` non-virtually.
pub fn activity(name: &str) -> ClassSpec {
    component(name, "android.app.Activity")
        .method(lifecycle("onCreate", &[t::BUNDLE]))
        .method(lifecycle("onStart", NONE))
        .method(lifecycle("onResume", NONE))
        .method(lifecycle("onPause", NONE))
        .method(lifecycle("onStop", NONE))
        .method(lifecycle("onDestroy", NONE))
        .method(lifecycle("onNewIntent", &[t::INTENT]))
        .method(lifecycle("onActivityResult", &[t::INT, t::INT, t::INTENT]))
        .method(lifecycle("onRequestPermissionsResult", &[t::INT, t::STRING_ARRAY, t::INT_ARRAY]))
        .method(lifecycle("onConfigurationChanged", &[t::CONFIGURATION]))
        .method(lifecycle("onWindowFocusChanged", &[t::BOOLEAN]))
        .method(lifecycle("onSaveInstanceState", &[t::BUNDLE]))
        // The lockscreen player asks to unlock when the user leaves it (home gesture).
        .method(lifecycle("onUserLeaveHint", NONE))
        .method(MethodSpec::native("onBackPressed", NONE, t::VOID))
}

/// All component classes.
pub fn all() -> Vec<ClassSpec> {
    vec![
        // Application: starts the process-global Rust runtime.
        component(APPLICATION, "android.app.Application")
            .method(lifecycle("onCreate", NONE))
            .method(lifecycle("onTrimMemory", &[t::INT])),
        activity(MAIN_ACTIVITY),
        activity(LOCKSCREEN_ACTIVITY),
        // Tasker "start playback" configuration activity.
        activity(TASKER_ACTIVITY),
        // Playback service + MediaBrowserService (Android Auto, other browsers).
        component(SERVICE, "android.service.media.MediaBrowserService")
            .method(lifecycle("onCreate", NONE))
            .method(lifecycle("onDestroy", NONE))
            .method(lifecycle("onTaskRemoved", &[t::INTENT]))
            .method(MethodSpec::native("onStartCommand", &[t::INTENT, t::INT, t::INT], t::INT))
            .method(MethodSpec::native("onGetRoot", &[t::STRING, t::INT, t::BUNDLE], t::BROWSER_ROOT))
            .method(MethodSpec::native("onLoadChildren", &[t::STRING, t::BROWSER_RESULT], t::VOID))
            .method(MethodSpec::native("onLoadItem", &[t::STRING, t::BROWSER_RESULT], t::VOID))
            // Browser search (Android Auto / Assistant).
            // Binding (a media browser connecting) also starts the service's work, like the
            // original; Rust calls MediaBrowserService.onBind non-virtually for the binder.
            .method(MethodSpec::native("onBind", &[t::INTENT], t::IBINDER)),
        // Cover art provider: all abstract methods + openFile.
        component(COVER_PROVIDER, "android.content.ContentProvider")
            .method(MethodSpec::native("onCreate", NONE, t::BOOLEAN))
            .method(MethodSpec::native(
                "query",
                &[t::URI, t::STRING_ARRAY, t::STRING, t::STRING_ARRAY, t::STRING],
                t::CURSOR,
            ))
            .method(MethodSpec::native("getType", &[t::URI], t::STRING))
            .method(MethodSpec::native("insert", &[t::URI, t::CONTENT_VALUES], t::URI))
            .method(MethodSpec::native("delete", &[t::URI, t::STRING, t::STRING_ARRAY], t::INT))
            .method(MethodSpec::native("update", &[t::URI, t::CONTENT_VALUES, t::STRING, t::STRING_ARRAY], t::INT))
            .method(MethodSpec::native("openFile", &[t::URI, t::STRING], t::PFD)),
        component(MEDIA_BUTTON_RECEIVER, "android.content.BroadcastReceiver")
            .method(MethodSpec::native("onReceive", &[t::CONTEXT, t::INTENT], t::VOID)),
        // AppWidgetProvider.onReceive dispatches to onUpdate & co., so it must
        // run before Rust sees the raw broadcast.
        component(WIDGET_PROVIDER, "android.appwidget.AppWidgetProvider")
            .method(MethodSpec::native("onUpdate", &[t::CONTEXT, t::APPWIDGET_MANAGER, t::INT_ARRAY], t::VOID))
            .method(MethodSpec::native(
                "onAppWidgetOptionsChanged",
                &[t::CONTEXT, t::APPWIDGET_MANAGER, t::INT, t::BUNDLE],
                t::VOID,
            ))
            .method(lifecycle("onReceive", &[t::CONTEXT, t::INTENT])),
    ]
}
