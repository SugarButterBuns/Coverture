//! The JNI runtime: the process-global `JavaVM`, the application `Context`, class lookup through
//! the app class loader, exception handling, and small conversion helpers.
//!
//! # Getting a `JNIEnv`
//!
//! * Inside a native callback (component lifecycle, listener, view callback) you are handed a
//!   `&mut JNIEnv` already: use it.
//! * Anywhere else (a Rust thread, a closure run later) use [`with_env`]: it attaches the
//!   current thread to the VM if needed (permanently, as a daemon, detached automatically when
//!   the thread exits) and runs the closure inside a JNI local frame so local references created
//!   in it are freed on return.
//!
//! # Classes
//!
//! `JNIEnv::find_class` resolves classes with the class loader of the *calling Java method*; on
//! a thread attached from Rust that is the system loader, which knows the framework
//! (`android.*`, `java.*`) but not our generated classes. [`class`] works on every thread: it
//! uses the application class loader for app classes, and caches a global reference to every
//! class it resolves.
//!
//! # Errors and exceptions
//!
//! JNI calls return `jni::errors::Result`. When the error is `JavaException`, the exception is
//! still pending; [`take_exception`] clears it and returns its stack trace as a string, and
//! [`log_error`] does that and logs it. Every exported native in this crate runs inside a guard
//! that catches panics and logs/clears exceptions, so a failing hook never crashes the process
//! (it returns the framework default instead).

pub(crate) mod handles;
pub(crate) mod logger;
pub mod main_thread;

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Mutex, OnceLock};

use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::jint;
use jni::{JNIEnv, JavaVM};

pub use jni;

/// The result type of JNI calls.
pub type JResult<T> = jni::errors::Result<T>;

static VM: OnceLock<JavaVM> = OnceLock::new();
static APP_CONTEXT: OnceLock<GlobalRef> = OnceLock::new();
static CLASS_LOADER: OnceLock<GlobalRef> = OnceLock::new();
static CLASSES: Mutex<Option<HashMap<String, GlobalRef>>> = Mutex::new(None);
static SDK_INT: OnceLock<i32> = OnceLock::new();

/// The process' `JavaVM`.
///
/// # Panics
/// If called before the library was loaded by the VM (never the case in practice: `JNI_OnLoad`
/// runs before any other code of the library).
pub fn vm() -> &'static JavaVM {
    VM.get().expect("JavaVM not initialized (JNI_OnLoad has not run)")
}

/// Whether the runtime has been initialized by `JNI_OnLoad`.
pub fn is_initialized() -> bool {
    VM.get().is_some()
}

/// Runs `f` with a `JNIEnv` for the current thread, attaching it to the VM if needed, inside a
/// local reference frame (locals created by `f` are released when it returns).
///
/// Errors (including Java exceptions, which are cleared) are logged and returned.
pub fn with_env<T>(f: impl FnOnce(&mut JNIEnv) -> JResult<T>) -> JResult<T> {
    let mut env = vm().attach_current_thread_as_daemon()?;
    let r = env.with_local_frame(16, |env| f(env));
    if let Err(e) = &r {
        log_error(&mut env, "with_env", e);
    }
    r
}

/// Like [`with_env`] but returns `None` (after logging) on error.
pub fn try_with_env<T>(f: impl FnOnce(&mut JNIEnv) -> JResult<T>) -> Option<T> {
    with_env(f).ok()
}

/// The `android.os.Build.VERSION.SDK_INT` of the device.
pub fn sdk_int() -> i32 {
    *SDK_INT.get_or_init(|| {
        try_with_env(|env| env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?.i()).unwrap_or(24)
    })
}

/// The application `Context` (an `android.app.Application`), available once any component
/// was created (the cover `ContentProvider` and the `Application` are created first, before any
/// activity/service/receiver callback).
pub fn app_context() -> Option<&'static GlobalRef> {
    APP_CONTEXT.get()
}

/// [`app_context`] as a `JObject`, or an error if not yet known.
pub fn context() -> JResult<&'static JObject<'static>> {
    app_context().map(|g| g.as_obj()).ok_or(jni::errors::Error::NullPtr("application context not yet available"))
}

/// Records the application context from any component (`this.getApplicationContext()`).
pub(crate) fn remember_context(env: &mut JNIEnv, component: &JObject) {
    if APP_CONTEXT.get().is_some() || component.is_null() {
        return;
    }
    let r = (|| -> JResult<()> {
        let app = env.call_method(component, "getApplicationContext", "()Landroid/content/Context;", &[])?.l()?;
        // A ContentProvider's getContext() may be the only context before Application.onCreate;
        // getApplicationContext() can return null that early, so fall back to the component.
        let ctx = if app.is_null() { env.new_global_ref(component)? } else { env.new_global_ref(&app)? };
        let _ = APP_CONTEXT.set(ctx);
        Ok(())
    })();
    if let Err(e) = r {
        log_error(env, "remember_context", &e);
    }
}

/// Records a context from a `ContentProvider` (whose `getContext()` is set before `onCreate`).
pub(crate) fn remember_context_from_provider(env: &mut JNIEnv, provider: &JObject) {
    if APP_CONTEXT.get().is_some() {
        return;
    }
    let r = (|| -> JResult<()> {
        let ctx = env.call_method(provider, "getContext", "()Landroid/content/Context;", &[])?.l()?;
        if !ctx.is_null() {
            remember_context(env, &ctx);
        }
        Ok(())
    })();
    if let Err(e) = r {
        log_error(env, "remember_context_from_provider", &e);
    }
}

/// Resolves a class by its JNI name (`android/media/AudioTrack`, `org/oxycblt/auxio/rust/NativeRunnable`)
/// or Java name (`android.media.AudioTrack`), from any thread. The result is cached for the
/// lifetime of the process.
pub fn class(env: &mut JNIEnv, name: &str) -> JResult<GlobalRef> {
    let jni_name = name.replace('.', "/");
    if let Some(c) = CLASSES.lock().unwrap().as_ref().and_then(|m| m.get(&jni_name)) {
        return Ok(c.clone());
    }
    let local: JObject = if let (Some(loader), true) = (CLASS_LOADER.get(), jni_name.starts_with("org/oxycblt/")) {
        let binary = env.new_string(jni_name.replace('/', "."))?;
        env.call_method(loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&binary)])?.l()?
    } else {
        env.find_class(&jni_name)?.into()
    };
    let global = env.new_global_ref(&local)?;
    env.delete_local_ref(local)?;
    CLASSES.lock().unwrap().get_or_insert_with(HashMap::new).insert(jni_name, global.clone());
    Ok(global)
}

/// Borrow a cached class reference as a `JClass`.
pub fn as_class(global: &GlobalRef) -> &JClass<'static> {
    <&JClass>::from(global.as_obj())
}

/// Creates an object of class `name` (any thread; app classes included).
pub fn new_object<'l>(env: &mut JNIEnv<'l>, name: &str, sig: &str, args: &[JValue]) -> JResult<JObject<'l>> {
    let c = class(env, name)?;
    env.new_object(as_class(&c), sig, args)
}

/// Calls a static method of class `name` (any thread; app classes included).
pub fn call_static<'l>(
    env: &mut JNIEnv<'l>,
    name: &str,
    method: &str,
    sig: &str,
    args: &[JValue],
) -> JResult<jni::objects::JValueOwned<'l>> {
    let c = class(env, name)?;
    env.call_static_method(as_class(&c), method, sig, args)
}

/// Reads a static field of class `name`.
pub fn static_field<'l>(env: &mut JNIEnv<'l>, name: &str, field: &str, sig: &str) -> JResult<jni::objects::JValueOwned<'l>> {
    let c = class(env, name)?;
    env.get_static_field(as_class(&c), field, sig)
}

/// Calls `superclass.method` on `obj` non-virtually (the framework implementation of a method a
/// generated class overrides with a `native` method).
pub fn call_super<'l>(
    env: &mut JNIEnv<'l>,
    obj: &JObject,
    superclass: &str,
    method: &str,
    sig: &str,
    args: &[JValue],
) -> JResult<jni::objects::JValueOwned<'l>> {
    use jni::objects::JValueOwned;
    let c = class(env, superclass)?;
    let mid = env.get_method_id(as_class(&c), method, sig)?;
    let jargs: Vec<jni::sys::jvalue> = args.iter().map(|a| a.as_jni()).collect();
    let raw = env.get_raw();
    let ret = sig.rsplit(')').next().unwrap_or("V");
    // SAFETY: method id from this class/signature; args converted from typed JValues.
    let value = unsafe {
        let f = &**raw;
        let (o, cl, m, a) = (obj.as_raw(), c.as_obj().as_raw(), mid.into_raw(), jargs.as_ptr());
        match ret.as_bytes().first() {
            Some(b'V') => {
                (f.CallNonvirtualVoidMethodA.unwrap())(raw, o, cl, m, a);
                JValueOwned::Void
            }
            Some(b'Z') => JValueOwned::Bool((f.CallNonvirtualBooleanMethodA.unwrap())(raw, o, cl, m, a)),
            Some(b'B') => JValueOwned::Byte((f.CallNonvirtualByteMethodA.unwrap())(raw, o, cl, m, a)),
            Some(b'C') => JValueOwned::Char((f.CallNonvirtualCharMethodA.unwrap())(raw, o, cl, m, a)),
            Some(b'S') => JValueOwned::Short((f.CallNonvirtualShortMethodA.unwrap())(raw, o, cl, m, a)),
            Some(b'I') => JValueOwned::Int((f.CallNonvirtualIntMethodA.unwrap())(raw, o, cl, m, a)),
            Some(b'J') => JValueOwned::Long((f.CallNonvirtualLongMethodA.unwrap())(raw, o, cl, m, a)),
            Some(b'F') => JValueOwned::Float((f.CallNonvirtualFloatMethodA.unwrap())(raw, o, cl, m, a)),
            Some(b'D') => JValueOwned::Double((f.CallNonvirtualDoubleMethodA.unwrap())(raw, o, cl, m, a)),
            _ => JValueOwned::Object(JObject::from_raw((f.CallNonvirtualObjectMethodA.unwrap())(raw, o, cl, m, a))),
        }
    };
    if env.exception_check()? {
        if let JValueOwned::Object(o) = value {
            let _ = env.delete_local_ref(o);
        }
        return Err(jni::errors::Error::JavaException);
    }
    Ok(value)
}

/// If a Java exception is pending: clears it and returns its stack trace
/// (`Log.getStackTraceString`).
pub fn take_exception(env: &mut JNIEnv) -> Option<String> {
    if !env.exception_check().unwrap_or(false) {
        return None;
    }
    let throwable = env.exception_occurred().ok()?;
    env.exception_clear().ok()?;
    let text = (|| -> JResult<String> {
        let s = env
            .call_static_method(
                "android/util/Log",
                "getStackTraceString",
                "(Ljava/lang/Throwable;)Ljava/lang/String;",
                &[JValue::Object(&throwable)],
            )?
            .l()?;
        let s = jstring(env, &s)?;
        Ok(s)
    })();
    let _ = env.exception_clear();
    Some(text.unwrap_or_else(|_| "<exception (could not describe)>".into()))
}

/// Whether the pending exception (if any) is an instance of `class` (e.g.
/// `java/lang/IllegalStateException`). Does not clear it.
pub fn pending_exception_is(env: &mut JNIEnv, class_name: &str) -> bool {
    if !env.exception_check().unwrap_or(false) {
        return false;
    }
    let Ok(t) = env.exception_occurred() else { return false };
    let _ = env.exception_clear();
    let is = env.is_instance_of(&t, class_name).unwrap_or(false);
    let _ = env.throw(t);
    is
}

/// Logs a JNI error (clearing and printing a pending Java exception).
pub fn log_error(env: &mut JNIEnv, what: &str, e: &jni::errors::Error) {
    match take_exception(env) {
        Some(trace) => log::error!("{what}: Java exception: {trace}"),
        None => log::error!("{what}: {e}"),
    }
}

/// Extension: log and discard a JNI error.
pub trait LogErr<T> {
    /// Logs the error (clearing a pending exception) with `what` as context and returns `None`.
    fn log_err(self, env: &mut JNIEnv, what: &str) -> Option<T>;
}

impl<T> LogErr<T> for JResult<T> {
    fn log_err(self, env: &mut JNIEnv, what: &str) -> Option<T> {
        match self {
            Ok(v) => Some(v),
            Err(e) => {
                log_error(env, what, &e);
                None
            }
        }
    }
}

/// Runs a native callback body: catches panics (logged by the panic hook) and JNI errors
/// (logged; a pending exception is cleared), returning `default` in both cases.
pub(crate) fn guard<'l, R>(env: &mut JNIEnv<'l>, what: &str, default: R, f: impl FnOnce(&mut JNIEnv<'l>) -> JResult<R>) -> R {
    match std::panic::catch_unwind(AssertUnwindSafe(|| f(env))) {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            log_error(env, what, &e);
            default
        }
        Err(_) => {
            log::error!("{what}: panicked (see above); returning the default");
            let _ = take_exception(env);
            default
        }
    }
}

/// Converts a Java string (any `JObject` that is a `java.lang.String`) to a Rust `String`; null
/// becomes an empty string.
pub fn jstring(env: &mut JNIEnv, s: &JObject) -> JResult<String> {
    if s.is_null() {
        return Ok(String::new());
    }
    let js = <&JString>::from(s);
    Ok(env.get_string(js)?.into())
}

/// Converts a nullable Java string to `Option<String>`.
pub fn opt_jstring(env: &mut JNIEnv, s: &JObject) -> JResult<Option<String>> {
    if s.is_null() { Ok(None) } else { jstring(env, s).map(Some) }
}

/// Converts any `CharSequence` (via `toString()`) to a Rust `String`; null becomes empty.
pub fn char_sequence(env: &mut JNIEnv, cs: &JObject) -> JResult<String> {
    if cs.is_null() {
        return Ok(String::new());
    }
    let s = env.call_method(cs, "toString", "()Ljava/lang/String;", &[])?.l()?;
    let r = jstring(env, &s);
    env.delete_local_ref(s)?;
    r
}

/// Reads a `String[]` (null → empty).
pub fn string_array(env: &mut JNIEnv, arr: &JObject) -> JResult<Vec<String>> {
    if arr.is_null() {
        return Ok(Vec::new());
    }
    let arr = <&jni::objects::JObjectArray>::from(arr);
    let n = env.get_array_length(arr)?;
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        let e = env.get_object_array_element(arr, i)?;
        out.push(jstring(env, &e)?);
        env.delete_local_ref(e)?;
    }
    Ok(out)
}

/// Creates a `String[]`.
pub fn new_string_array<'l>(env: &mut JNIEnv<'l>, items: &[&str]) -> JResult<jni::objects::JObjectArray<'l>> {
    let arr = env.new_object_array(items.len() as i32, "java/lang/String", JObject::null())?;
    for (i, s) in items.iter().enumerate() {
        let js = env.new_string(s)?;
        env.set_object_array_element(&arr, i as i32, &js)?;
        env.delete_local_ref(js)?;
    }
    Ok(arr)
}

/// Reads an `int[]` (null → empty).
pub fn int_array(env: &mut JNIEnv, arr: &JObject) -> JResult<Vec<i32>> {
    if arr.is_null() {
        return Ok(Vec::new());
    }
    let arr = <&jni::objects::JIntArray>::from(arr);
    let n = env.get_array_length(arr)?;
    let mut out = vec![0; n as usize];
    env.get_int_array_region(arr, 0, &mut out)?;
    Ok(out)
}

/// `Integer.valueOf(v)`.
pub fn box_int<'l>(env: &mut JNIEnv<'l>, v: jint) -> JResult<JObject<'l>> {
    env.call_static_method("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", &[JValue::Int(v)])?.l()
}

/// `Boolean.valueOf(v)`.
pub fn box_bool<'l>(env: &mut JNIEnv<'l>, v: bool) -> JResult<JObject<'l>> {
    env.call_static_method("java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", &[JValue::Bool(v as u8)])?.l()
}

/// `Long.valueOf(v)`.
pub fn box_long<'l>(env: &mut JNIEnv<'l>, v: i64) -> JResult<JObject<'l>> {
    env.call_static_method("java/lang/Long", "valueOf", "(J)Ljava/lang/Long;", &[JValue::Long(v)])?.l()
}

/// Unboxes a `java.lang.Number`/`Boolean`/`Character` argument as `i64` (booleans → 0/1).
pub fn unbox_i64(env: &mut JNIEnv, obj: &JObject) -> JResult<Option<i64>> {
    if obj.is_null() {
        return Ok(None);
    }
    if env.is_instance_of(obj, "java/lang/Number")? {
        return Ok(Some(env.call_method(obj, "longValue", "()J", &[])?.j()?));
    }
    if env.is_instance_of(obj, "java/lang/Boolean")? {
        return Ok(Some(env.call_method(obj, "booleanValue", "()Z", &[])?.z()? as i64));
    }
    Ok(None)
}

/// `context.getSystemService(name)` on the application context (e.g. `"audio"`).
pub fn system_service<'l>(env: &mut JNIEnv<'l>, name: &str) -> JResult<JObject<'l>> {
    let ctx = context()?;
    let n = env.new_string(name)?;
    env.call_method(ctx, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;", &[JValue::Object(&n)])?.l()
}

/// The app's package name.
pub fn package_name(env: &mut JNIEnv) -> JResult<String> {
    let ctx = context()?;
    let s = env.call_method(ctx, "getPackageName", "()Ljava/lang/String;", &[])?.l()?;
    jstring(env, &s)
}

/// The app's private files directory (`Context.getFilesDir()`).
pub fn files_dir(env: &mut JNIEnv) -> JResult<std::path::PathBuf> {
    let ctx = context()?;
    let f = env.call_method(ctx, "getFilesDir", "()Ljava/io/File;", &[])?.l()?;
    let p = env.call_method(&f, "getAbsolutePath", "()Ljava/lang/String;", &[])?.l()?;
    Ok(jstring(env, &p)?.into())
}

/// The app's cache directory (`Context.getCacheDir()`).
pub fn cache_dir(env: &mut JNIEnv) -> JResult<std::path::PathBuf> {
    let ctx = context()?;
    let f = env.call_method(ctx, "getCacheDir", "()Ljava/io/File;", &[])?.l()?;
    let p = env.call_method(&f, "getAbsolutePath", "()Ljava/lang/String;", &[])?.l()?;
    Ok(jstring(env, &p)?.into())
}

/// Called from `JNI_OnLoad`.
pub(crate) fn init_vm(vm: JavaVM) -> JResult<()> {
    logger::init();
    let mut env = vm.get_env()?;
    // The class loader of our generated classes. JNI_OnLoad runs in the context of the
    // System.loadLibrary call in a generated class' static initializer, so FindClass sees them.
    let loader = (|| -> JResult<GlobalRef> {
        let c = env.find_class("org/oxycblt/auxio/rust/NativeRunnable")?;
        let l = env.call_method(&c, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
        env.new_global_ref(l)
    })();
    match loader {
        Ok(l) => {
            let _ = CLASS_LOADER.set(l);
        }
        Err(e) => log_error(&mut env, "getting the app class loader", &e),
    }
    let _ = VM.set(vm);
    Ok(())
}

/// The application class loader (for `Proxy.newProxyInstance` and similar).
pub fn class_loader() -> Option<&'static GlobalRef> {
    CLASS_LOADER.get()
}

/// Current monotonic clock (`CLOCK_MONOTONIC`, the base of `System.nanoTime()`,
/// `SystemClock.uptimeMillis()` and `MotionEvent` times) in nanoseconds.
pub fn monotonic_nanos() -> i64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as i64 * 1_000_000_000 + ts.tv_nsec as i64
}

/// Whether the calling thread is the process' main (UI) thread.
pub fn is_main_thread() -> bool {
    // On Linux/Android the main thread's tid is the process id.
    unsafe { libc::gettid() == libc::getpid() }
}
