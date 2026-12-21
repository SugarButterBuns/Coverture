//! End-to-end smoke test of the APK toolchain (`apkbuild build --crate smoke`).
//!
//! Implements the natives the stub classes call at app start, using raw
//! `jni-sys`:
//! - `Auxio.onCreate` logs via `__android_log_write`;
//! - `CoverProvider.onCreate` returns true (providers start before the app);
//! - `MainActivity.onCreate` builds a `TextView` through JNI, calls
//!   `setContentView`, and posts a `NativeRunnable` (handle 0x5eed) to it,
//!   whose native `run` reads the handle field back and updates the text;
//! - the other `MainActivity` lifecycle natives just log.
//!
//! Logcat tag: `CovertureSmoke`.

#![cfg(target_os = "android")]
#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::ffi::{c_char, c_int, CString};

use jni_sys::*;

const TAG: &std::ffi::CStr = c"CovertureSmoke";
const RUNNABLE_HANDLE: jlong = 0x5eed;

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

fn log(msg: &str) {
    let text = CString::new(msg.replace('\0', "?")).unwrap();
    unsafe { __android_log_write(4 /* INFO */, TAG.as_ptr(), text.as_ptr()) };
}

/// Thin helpers over the JNI function table.
struct Env(*mut JNIEnv);

impl Env {
    unsafe fn f(&self) -> &JNINativeInterface_ {
        unsafe { &**self.0 }
    }
    unsafe fn class(&self, name: &std::ffi::CStr) -> jclass {
        unsafe { (self.f().FindClass.unwrap())(self.0, name.as_ptr()) }
    }
    unsafe fn method(&self, class: jclass, name: &std::ffi::CStr, sig: &std::ffi::CStr) -> jmethodID {
        unsafe { (self.f().GetMethodID.unwrap())(self.0, class, name.as_ptr(), sig.as_ptr()) }
    }
    unsafe fn string(&self, s: &str) -> jstring {
        let c = CString::new(s).unwrap();
        unsafe { (self.f().NewStringUTF.unwrap())(self.0, c.as_ptr()) }
    }
    unsafe fn call_void(&self, obj: jobject, class: jclass, name: &std::ffi::CStr, sig: &std::ffi::CStr, args: &[jvalue]) {
        unsafe {
            let m = self.method(class, name, sig);
            (self.f().CallVoidMethodA.unwrap())(self.0, obj, m, args.as_ptr());
        }
    }
    unsafe fn call_bool(&self, obj: jobject, class: jclass, name: &std::ffi::CStr, sig: &std::ffi::CStr, args: &[jvalue]) -> bool {
        unsafe {
            let m = self.method(class, name, sig);
            (self.f().CallBooleanMethodA.unwrap())(self.0, obj, m, args.as_ptr()) != 0
        }
    }
    unsafe fn exception_check(&self, what: &str) {
        unsafe {
            if (self.f().ExceptionCheck.unwrap())(self.0) != 0 {
                log(&format!("Java exception during {what}"));
                (self.f().ExceptionDescribe.unwrap())(self.0);
                (self.f().ExceptionClear.unwrap())(self.0);
            }
        }
    }
}

fn obj(l: jobject) -> jvalue {
    jvalue { l }
}

// ---- Application ----

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_Auxio_nativeOnCreate(_env: *mut JNIEnv, _this: jobject) {
    log("Auxio.onCreate reached Rust (smoke)");
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_Auxio_nativeOnTrimMemory(_env: *mut JNIEnv, _this: jobject, level: jint) {
    log(&format!("Auxio.onTrimMemory({level})"));
}

// ---- Cover provider (created before Application.onCreate) ----

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_image_CoverProvider_onCreate(_env: *mut JNIEnv, _this: jobject) -> jboolean {
    log("CoverProvider.onCreate reached Rust (smoke)");
    JNI_TRUE
}

// ---- MainActivity ----

#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_org_oxycblt_auxio_MainActivity_nativeOnCreate(env: *mut JNIEnv, this: jobject, _state: jobject) {
    log("MainActivity.onCreate reached Rust (smoke)");
    unsafe {
        let e = Env(env);
        load_all_stub_classes(&e);
        let text_view = e.class(c"android/widget/TextView");
        let ctor = e.method(text_view, c"<init>", c"(Landroid/content/Context;)V");
        let tv = (e.f().NewObjectA.unwrap())(env, text_view, ctor, [obj(this)].as_ptr());
        e.exception_check("new TextView");
        let text = e.string("Hello from Rust (Coverture smoke test)");
        e.call_void(tv, text_view, c"setText", c"(Ljava/lang/CharSequence;)V", &[obj(text)]);
        e.call_void(tv, text_view, c"setTextSize", c"(F)V", &[jvalue { f: 24.0 }]);
        e.call_void(tv, text_view, c"setGravity", c"(I)V", &[jvalue { i: 0x11 /* CENTER */ }]);
        let activity = (e.f().GetObjectClass.unwrap())(env, this);
        e.call_void(this, activity, c"setContentView", c"(Landroid/view/View;)V", &[obj(tv)]);
        e.exception_check("setContentView");

        // Exercise a helper: new NativeRunnable(0x5eed), posted to the view.
        let runnable_class = e.class(c"org/oxycblt/auxio/rust/NativeRunnable");
        e.exception_check("FindClass NativeRunnable");
        let rctor = e.method(runnable_class, c"<init>", c"(J)V");
        let runnable = (e.f().NewObjectA.unwrap())(env, runnable_class, rctor, [jvalue { j: RUNNABLE_HANDLE }].as_ptr());
        e.exception_check("new NativeRunnable");
        // Keep the TextView reachable from run(): stash it in a global ref.
        TEXT_VIEW.store((e.f().NewGlobalRef.unwrap())(env, tv) as usize, std::sync::atomic::Ordering::SeqCst);
        let view = e.class(c"android/view/View");
        let posted = e.call_bool(tv, view, c"post", c"(Ljava/lang/Runnable;)Z", &[obj(runnable)]);
        e.exception_check("View.post");
        log(&format!("posted NativeRunnable: {posted}"));
    }
}

/// FindClass (load + link + initialize) every generated class; a broken
/// class would throw VerifyError/NoClassDefFoundError here.
unsafe fn load_all_stub_classes(e: &Env) {
    let classes = stubs::all_classes();
    let mut failed = 0;
    for c in &classes {
        let name = CString::new(c.name.replace('.', "/")).unwrap();
        let cls = unsafe { e.class(&name) };
        unsafe { e.exception_check(&c.name) };
        if cls.is_null() {
            failed += 1;
            log(&format!("FAILED to load {}", c.name));
        } else {
            unsafe { (e.f().DeleteLocalRef.unwrap())(e.0, cls) };
        }
    }
    log(&format!("loaded {}/{} generated classes", classes.len() - failed, classes.len()));
}

static TEXT_VIEW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_org_oxycblt_auxio_rust_NativeRunnable_run(env: *mut JNIEnv, this: jobject) {
    unsafe {
        let e = Env(env);
        let class = (e.f().GetObjectClass.unwrap())(env, this);
        let fid = (e.f().GetFieldID.unwrap())(env, class, c"nativeHandle".as_ptr(), c"J".as_ptr());
        let handle = (e.f().GetLongField.unwrap())(env, this, fid);
        log(&format!("NativeRunnable.run reached Rust, nativeHandle={handle:#x}"));
        let tv = TEXT_VIEW.load(std::sync::atomic::Ordering::SeqCst) as jobject;
        if !tv.is_null() && handle == RUNNABLE_HANDLE {
            let text_view = e.class(c"android/widget/TextView");
            let text = e.string("Hello from Rust (Coverture smoke test)\nNativeRunnable OK");
            e.call_void(tv, text_view, c"setText", c"(Ljava/lang/CharSequence;)V", &[obj(text)]);
        }
    }
}

macro_rules! logging_natives {
    ($($sym:ident ( $($arg:ident : $ty:ty),* ) => $msg:literal;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "system" fn $sym(_env: *mut JNIEnv, _this: jobject $(, $arg: $ty)*) {
            $(let _ = $arg;)*
            log($msg);
        }
    )*};
}

logging_natives! {
    Java_org_oxycblt_auxio_MainActivity_nativeOnStart() => "MainActivity.onStart";
    Java_org_oxycblt_auxio_MainActivity_nativeOnResume() => "MainActivity.onResume";
    Java_org_oxycblt_auxio_MainActivity_nativeOnPause() => "MainActivity.onPause";
    Java_org_oxycblt_auxio_MainActivity_nativeOnStop() => "MainActivity.onStop";
    Java_org_oxycblt_auxio_MainActivity_nativeOnDestroy() => "MainActivity.onDestroy";
    Java_org_oxycblt_auxio_MainActivity_nativeOnNewIntent(intent: jobject) => "MainActivity.onNewIntent";
    Java_org_oxycblt_auxio_MainActivity_nativeOnActivityResult(a: jint, b: jint, c: jobject) => "MainActivity.onActivityResult";
    Java_org_oxycblt_auxio_MainActivity_nativeOnRequestPermissionsResult(a: jint, b: jobjectArray, c: jintArray) => "MainActivity.onRequestPermissionsResult";
    Java_org_oxycblt_auxio_MainActivity_nativeOnConfigurationChanged(c: jobject) => "MainActivity.onConfigurationChanged";
    Java_org_oxycblt_auxio_MainActivity_nativeOnWindowFocusChanged(f: jboolean) => "MainActivity.onWindowFocusChanged";
    Java_org_oxycblt_auxio_MainActivity_nativeOnSaveInstanceState(b: jobject) => "MainActivity.onSaveInstanceState";
}

/// Back: fall through to the framework's `Activity.onBackPressed` with a
/// non-virtual call (calling it virtually would re-enter this native).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_org_oxycblt_auxio_MainActivity_onBackPressed(env: *mut JNIEnv, this: jobject) {
    log("MainActivity.onBackPressed -> Activity.onBackPressed (non-virtual)");
    unsafe {
        let e = Env(env);
        let activity = e.class(c"android/app/Activity");
        let m = e.method(activity, c"onBackPressed", c"()V");
        (e.f().CallNonvirtualVoidMethodA.unwrap())(env, this, activity, m, std::ptr::null());
        e.exception_check("Activity.onBackPressed");
    }
}
