//! Generic callback classes in [`crate::HELPER_PACKAGE`], instantiated from
//! Rust. Each stores the `long nativeHandle` passed as its constructor's last
//! argument; native methods read it (`GetLongField(this, "nativeHandle")`) to
//! find the Rust object. Rust owns the handle's lifetime: free it when the
//! Java object is unregistered (and optionally zero the field).
//!
//! For plain Java interfaces, `NativeInvocationHandler` + `java.lang.reflect.Proxy`
//! avoids a dedicated class; abstract framework classes (`MediaSession.Callback`,
//! `ContentObserver`, ...) and views need a real subclass, below.

use crate::{t, HELPER_PACKAGE};
use dexgen::{ClassSpec, ConstructorSpec, FieldSpec, MethodSpec};

const NONE: &[&str] = &[];
pub const HANDLE_FIELD: &str = "nativeHandle";

/// `org.oxycblt.auxio.rust.<simple>`.
pub fn helper_name(simple: &str) -> String {
    format!("{HELPER_PACKAGE}.{simple}")
}

/// A helper class with a `long nativeHandle` field and a constructor
/// `(super_params..., long nativeHandle)`.
pub fn helper(simple: &str, superclass: &str, super_params: &[&str]) -> ClassSpec {
    ClassSpec::new(helper_name(simple), superclass)
        .field(FieldSpec::instance(HANDLE_FIELD, t::LONG))
        .constructor(ConstructorSpec::new(super_params, &[HANDLE_FIELD]))
}

fn n(name: &str, params: &[&str], ret: &str) -> MethodSpec {
    MethodSpec::native(name, params, ret)
}

/// All helper classes.
pub fn all() -> Vec<ClassSpec> {
    vec![
        // For java.lang.reflect.Proxy.newProxyInstance(loader, interfaces, handler).
        helper("NativeInvocationHandler", t::OBJECT, NONE)
            .implements("java.lang.reflect.InvocationHandler")
            .method(n("invoke", &[t::OBJECT, t::METHOD, t::OBJECT_ARRAY], t::OBJECT)),
        // Handler.post / View.post / Executor targets.
        helper("NativeRunnable", t::OBJECT, NONE).implements("java.lang.Runnable").method(n("run", NONE, t::VOID)),
        // Dynamically registered receivers (noisy audio, headset plug, ...).
        helper("NativeBroadcastReceiver", "android.content.BroadcastReceiver", NONE)
            .method(n("onReceive", &[t::CONTEXT, t::INTENT], t::VOID)),
        // MediaSession transport controls. The framework Callback has no
        // repeat/shuffle hooks (those are MediaSessionCompat-only): they
        // arrive as custom actions.
        helper("NativeMediaSessionCallback", "android.media.session.MediaSession$Callback", NONE)
            .method(n("onPlay", NONE, t::VOID))
            .method(n("onPause", NONE, t::VOID))
            .method(n("onStop", NONE, t::VOID))
            .method(n("onPrepare", NONE, t::VOID))
            .method(n("onSkipToNext", NONE, t::VOID))
            .method(n("onSkipToPrevious", NONE, t::VOID))
            .method(n("onFastForward", NONE, t::VOID))
            .method(n("onRewind", NONE, t::VOID))
            .method(n("onSeekTo", &[t::LONG], t::VOID))
            .method(n("onSkipToQueueItem", &[t::LONG], t::VOID))
            .method(n("onCustomAction", &[t::STRING, t::BUNDLE], t::VOID))
            .method(n("onPlayFromMediaId", &[t::STRING, t::BUNDLE], t::VOID))
            .method(n("onPlayFromSearch", &[t::STRING, t::BUNDLE], t::VOID))
            .method(n("onPlayFromUri", &[t::URI, t::BUNDLE], t::VOID))
            .method(n("onCommand", &[t::STRING, t::BUNDLE, t::RESULT_RECEIVER], t::VOID))
            .method(n("onMediaButtonEvent", &[t::INTENT], t::BOOLEAN)),
        // The UI surface: EGL rendering, input, IME and insets.
        helper("NativeSurfaceView", "android.view.SurfaceView", &[t::CONTEXT])
            .implements("android.view.SurfaceHolder$Callback")
            .implements("android.view.Choreographer$FrameCallback")
            .method(n("surfaceCreated", &[t::SURFACE_HOLDER], t::VOID))
            .method(n("surfaceChanged", &[t::SURFACE_HOLDER, t::INT, t::INT, t::INT], t::VOID))
            .method(n("surfaceDestroyed", &[t::SURFACE_HOLDER], t::VOID))
            .method(n("doFrame", &[t::LONG], t::VOID))
            .method(n("onTouchEvent", &[t::MOTION_EVENT], t::BOOLEAN))
            .method(n("onGenericMotionEvent", &[t::MOTION_EVENT], t::BOOLEAN))
            .method(n("onKeyDown", &[t::INT, t::KEY_EVENT], t::BOOLEAN))
            .method(n("onKeyUp", &[t::INT, t::KEY_EVENT], t::BOOLEAN))
            .method(n("onCreateInputConnection", &[t::EDITOR_INFO], t::INPUT_CONNECTION))
            .method(n("onCheckIsTextEditor", NONE, t::BOOLEAN))
            .method(n("onApplyWindowInsets", &[t::WINDOW_INSETS], t::WINDOW_INSETS)),
        // IME connection returned by NativeSurfaceView.onCreateInputConnection.
        helper("NativeInputConnection", "android.view.inputmethod.BaseInputConnection", &[t::VIEW, t::BOOLEAN])
            .method(n("commitText", &[t::CHAR_SEQUENCE, t::INT], t::BOOLEAN))
            .method(n("setComposingText", &[t::CHAR_SEQUENCE, t::INT], t::BOOLEAN))
            .method(n("setComposingRegion", &[t::INT, t::INT], t::BOOLEAN))
            .method(n("finishComposingText", NONE, t::BOOLEAN))
            .method(n("deleteSurroundingText", &[t::INT, t::INT], t::BOOLEAN))
            .method(n("sendKeyEvent", &[t::KEY_EVENT], t::BOOLEAN))
            .method(n("performEditorAction", &[t::INT], t::BOOLEAN))
            .method(n("getTextBeforeCursor", &[t::INT, t::INT], t::CHAR_SEQUENCE))
            .method(n("getTextAfterCursor", &[t::INT, t::INT], t::CHAR_SEQUENCE))
            .method(n("getSelectedText", &[t::INT], t::CHAR_SEQUENCE))
            .method(n("setSelection", &[t::INT, t::INT], t::BOOLEAN)),
        // Predictive back (API 33+; the class only loads there).
        helper("NativeOnBackInvokedCallback", t::OBJECT, NONE)
            .implements("android.window.OnBackInvokedCallback")
            .method(n("onBackInvoked", NONE, t::VOID)),
        // MediaStore change observation ("automatic reloading").
        helper("NativeContentObserver", "android.database.ContentObserver", &[t::HANDLER])
            .method(n("onChange", &[t::BOOLEAN, t::URI], t::VOID)),
        // Headset connect/disconnect (headset autoplay).
        helper("NativeAudioDeviceCallback", "android.media.AudioDeviceCallback", NONE)
            .method(n("onAudioDevicesAdded", &[t::AUDIO_DEVICE_INFO_ARRAY], t::VOID))
            .method(n("onAudioDevicesRemoved", &[t::AUDIO_DEVICE_INFO_ARRAY], t::VOID)),
    ]
}
