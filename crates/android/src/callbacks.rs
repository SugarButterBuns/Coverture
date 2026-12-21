//! Java callback objects backed by Rust closures.
//!
//! | Need | Use |
//! |---|---|
//! | Any Java *interface* (`OnAudioFocusChangeListener`, `ServiceConnection`...) | [`JavaProxy::new`] (`java.lang.reflect.Proxy` + `NativeInvocationHandler`) |
//! | `Runnable` | [`crate::main_thread::MainRunnable`] |
//! | Dynamically registered `BroadcastReceiver` | [`Receiver::register`] |
//! | `ContentObserver` | [`ContentObserver::register`] |
//! | `AudioDeviceCallback` | [`AudioDeviceCallback::register`] |
//! | `MediaSession.Callback` | [`MediaSessionCallback::new`] + [`MediaSessionHooks`] |
//!
//! Every wrapper owns its Rust closure through the handle registry; dropping the wrapper
//! unregisters it from the framework (where applicable) and frees the closure. A Java object
//! the framework keeps calling after that is harmless (its callbacks become no-ops).

use std::sync::Arc;

use jni::JNIEnv;
use jni::objects::{GlobalRef, JObject, JObjectArray, JValue};
use jni::sys::{jboolean, jlong, jobject};

use crate::rt::handles::{Registry, handle_of};
use crate::rt::main_thread::main_handler;
use crate::rt::{self, JResult, as_class, class, guard, new_object, with_env};

// ---------------------------------------------------------------------------------------------
// InvocationHandler proxies
// ---------------------------------------------------------------------------------------------

/// One call of a proxied interface method.
pub struct ProxyCall<'a, 'l> {
    /// The method name (`onAudioFocusChange`).
    pub name: &'a str,
    /// The `java.lang.reflect.Method`.
    pub method: &'a JObject<'l>,
    /// The arguments (boxed primitives); may be a null array for no-arg methods.
    pub args: &'a JObjectArray<'l>,
    /// The proxy object itself.
    pub proxy: &'a JObject<'l>,
}

impl<'a, 'l> ProxyCall<'a, 'l> {
    /// Number of arguments.
    pub fn arg_count(&self, env: &mut JNIEnv) -> JResult<i32> {
        if self.args.is_null() { Ok(0) } else { env.get_array_length(self.args) }
    }

    /// Argument `i` (null if out of range).
    pub fn arg(&self, env: &mut JNIEnv<'l>, i: i32) -> JResult<JObject<'l>> {
        if i >= self.arg_count(env)? {
            return Ok(JObject::null());
        }
        env.get_object_array_element(self.args, i)
    }

    /// Argument `i` unboxed to `i64` (`Integer`, `Long`, `Boolean`...).
    pub fn arg_i64(&self, env: &mut JNIEnv<'l>, i: i32) -> JResult<Option<i64>> {
        let a = self.arg(env, i)?;
        rt::unbox_i64(env, &a)
    }
}

/// The handler of a [`JavaProxy`]: returns the (boxed) return value, or null. A null return for
/// a method returning a primitive is replaced by the boxed zero/false.
pub type ProxyHandler = dyn for<'a, 'l> Fn(&mut JNIEnv<'l>, &ProxyCall<'a, 'l>) -> JResult<JObject<'l>> + Send + Sync;

static PROXIES: Registry<ProxyHandler> = Registry::new();

/// A `java.lang.reflect.Proxy` implementing Java interfaces with a Rust closure.
///
/// `hashCode`, `equals` and `toString` are answered automatically (identity semantics).
pub struct JavaProxy {
    id: i64,
    proxy: GlobalRef,
}

impl JavaProxy {
    /// Creates a proxy implementing `interfaces` (Java or JNI names, e.g.
    /// `android.media.AudioManager$OnAudioFocusChangeListener`).
    ///
    /// ```ignore
    /// let listener = JavaProxy::new(env, &["android.media.AudioManager$OnAudioFocusChangeListener"], |env, call| {
    ///     if call.name == "onAudioFocusChange" {
    ///         let change = call.arg_i64(env, 0)?.unwrap_or(0);
    ///         log::info!("focus change {change}");
    ///     }
    ///     Ok(JObject::null())
    /// })?;
    /// ```
    pub fn new<F>(env: &mut JNIEnv, interfaces: &[&str], handler: F) -> JResult<Self>
    where
        F: for<'a, 'l> Fn(&mut JNIEnv<'l>, &ProxyCall<'a, 'l>) -> JResult<JObject<'l>> + Send + Sync + 'static,
    {
        let id = PROXIES.insert(Arc::new(handler));
        let r = (|| -> JResult<GlobalRef> {
            let h = new_object(env, "org/oxycblt/auxio/rust/NativeInvocationHandler", "(J)V", &[JValue::Long(id)])?;
            let arr = env.new_object_array(interfaces.len() as i32, "java/lang/Class", JObject::null())?;
            for (i, name) in interfaces.iter().enumerate() {
                let c = class(env, name)?;
                env.set_object_array_element(&arr, i as i32, c.as_obj())?;
            }
            let loader = match rt::class_loader() {
                Some(l) => env.new_local_ref(l.as_obj())?,
                None => JObject::null(),
            };
            let proxy = env
                .call_static_method(
                    "java/lang/reflect/Proxy",
                    "newProxyInstance",
                    "(Ljava/lang/ClassLoader;[Ljava/lang/Class;Ljava/lang/reflect/InvocationHandler;)Ljava/lang/Object;",
                    &[JValue::Object(&loader), JValue::Object(&arr), JValue::Object(&h)],
                )?
                .l()?;
            env.new_global_ref(proxy)
        })();
        match r {
            Ok(proxy) => Ok(Self { id, proxy }),
            Err(e) => {
                PROXIES.remove(id);
                Err(e)
            }
        }
    }

    /// The proxy object.
    pub fn as_obj(&self) -> &JObject<'static> {
        self.proxy.as_obj()
    }

    /// A global reference to the proxy.
    pub fn global(&self) -> &GlobalRef {
        &self.proxy
    }
}

impl Drop for JavaProxy {
    fn drop(&mut self) {
        PROXIES.remove(self.id);
    }
}

fn boxed_default<'l>(env: &mut JNIEnv<'l>, method: &JObject) -> JResult<JObject<'l>> {
    let rt_class = env.call_method(method, "getReturnType", "()Ljava/lang/Class;", &[])?.l()?;
    let name = env.call_method(&rt_class, "getName", "()Ljava/lang/String;", &[])?.l()?;
    let name = rt::jstring(env, &name)?;
    Ok(match name.as_str() {
        "boolean" => rt::box_bool(env, false)?,
        "int" => rt::box_int(env, 0)?,
        "long" => rt::box_long(env, 0)?,
        "byte" => env.call_static_method("java/lang/Byte", "valueOf", "(B)Ljava/lang/Byte;", &[JValue::Byte(0)])?.l()?,
        "short" => env.call_static_method("java/lang/Short", "valueOf", "(S)Ljava/lang/Short;", &[JValue::Short(0)])?.l()?,
        "char" => env.call_static_method("java/lang/Character", "valueOf", "(C)Ljava/lang/Character;", &[JValue::Char(0)])?.l()?,
        "float" => env.call_static_method("java/lang/Float", "valueOf", "(F)Ljava/lang/Float;", &[JValue::Float(0.0)])?.l()?,
        "double" => env.call_static_method("java/lang/Double", "valueOf", "(D)Ljava/lang/Double;", &[JValue::Double(0.0)])?.l()?,
        _ => JObject::null(),
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeInvocationHandler_invoke<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    proxy: JObject<'l>,
    method: JObject<'l>,
    args: JObjectArray<'l>,
) -> jobject {
    let mut completed = false;
    let raw = guard(&mut env, "NativeInvocationHandler.invoke", std::ptr::null_mut(), |env| {
        let id = handle_of(env, &this)?;
        let name = env.call_method(&method, "getName", "()Ljava/lang/String;", &[])?.l()?;
        let name = rt::jstring(env, &name)?;
        let call = ProxyCall { name: &name, method: &method, args: &args, proxy: &proxy };
        let result = match name.as_str() {
            "hashCode" if call.arg_count(env)? == 0 => rt::box_int(env, (id as i32) ^ ((id >> 32) as i32))?,
            "equals" if call.arg_count(env)? == 1 => {
                let other = call.arg(env, 0)?;
                let same = env.is_same_object(&proxy, &other)?;
                rt::box_bool(env, same)?
            }
            "toString" if call.arg_count(env)? == 0 => env.new_string(format!("NativeProxy#{id}"))?.into(),
            _ => match PROXIES.get(id) {
                Some(h) => h(env, &call)?,
                None => JObject::null(),
            },
        };
        let result = if result.is_null() { boxed_default(env, &method)? } else { result };
        completed = true;
        Ok(result.into_raw())
    });
    if completed {
        return raw;
    }
    // The handler failed (or panicked) and the guard returned null: for a method returning a
    // primitive the proxy would unbox that null and throw a NullPointerException into the
    // framework, so answer with the boxed zero/false instead (null for void/object methods).
    guard(&mut env, "NativeInvocationHandler.invoke (default)", std::ptr::null_mut(), |env| Ok(boxed_default(env, &method)?.into_raw()))
}

// ---------------------------------------------------------------------------------------------
// BroadcastReceiver
// ---------------------------------------------------------------------------------------------

/// `(env, context, intent)` handler of a [`Receiver`].
pub type ReceiverHandler = dyn for<'l> Fn(&mut JNIEnv<'l>, &JObject<'l>, &JObject<'l>) + Send + Sync;

static RECEIVERS: Registry<ReceiverHandler> = Registry::new();

/// A dynamically registered `BroadcastReceiver` (on the application context; callbacks on the
/// main thread). Unregistered on drop.
pub struct Receiver {
    id: i64,
    receiver: GlobalRef,
}

impl Receiver {
    /// Registers a receiver for `actions`. `exported`: whether other apps may send these
    /// broadcasts (API 33+ `RECEIVER_EXPORTED` / `RECEIVER_NOT_EXPORTED`; system broadcasts
    /// are always delivered).
    pub fn register<F>(env: &mut JNIEnv, actions: &[&str], exported: bool, f: F) -> JResult<Self>
    where
        F: for<'l> Fn(&mut JNIEnv<'l>, &JObject<'l>, &JObject<'l>) + Send + Sync + 'static,
    {
        let id = RECEIVERS.insert(Arc::new(f));
        let r = (|| -> JResult<GlobalRef> {
            let receiver = new_object(env, "org/oxycblt/auxio/rust/NativeBroadcastReceiver", "(J)V", &[JValue::Long(id)])?;
            let filter = env.new_object("android/content/IntentFilter", "()V", &[])?;
            for a in actions {
                let s = env.new_string(a)?;
                env.call_method(&filter, "addAction", "(Ljava/lang/String;)V", &[JValue::Object(&s)])?;
            }
            let ctx = rt::context()?;
            if rt::sdk_int() >= 33 {
                let flags = if exported { 2 } else { 4 };
                env.call_method(
                    ctx,
                    "registerReceiver",
                    "(Landroid/content/BroadcastReceiver;Landroid/content/IntentFilter;Ljava/lang/String;Landroid/os/Handler;I)Landroid/content/Intent;",
                    &[
                        JValue::Object(&receiver),
                        JValue::Object(&filter),
                        JValue::Object(&JObject::null()),
                        JValue::Object(main_handler().as_obj()),
                        JValue::Int(flags),
                    ],
                )?;
            } else {
                env.call_method(
                    ctx,
                    "registerReceiver",
                    "(Landroid/content/BroadcastReceiver;Landroid/content/IntentFilter;)Landroid/content/Intent;",
                    &[JValue::Object(&receiver), JValue::Object(&filter)],
                )?;
            }
            env.new_global_ref(receiver)
        })();
        match r {
            Ok(receiver) => Ok(Self { id, receiver }),
            Err(e) => {
                RECEIVERS.remove(id);
                Err(e)
            }
        }
    }

    /// The `BroadcastReceiver` object.
    pub fn as_obj(&self) -> &JObject<'static> {
        self.receiver.as_obj()
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        RECEIVERS.remove(self.id);
        let _ = with_env(|env| {
            let ctx = rt::context()?;
            env.call_method(
                ctx,
                "unregisterReceiver",
                "(Landroid/content/BroadcastReceiver;)V",
                &[JValue::Object(self.receiver.as_obj())],
            )?;
            Ok(())
        });
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeBroadcastReceiver_onReceive<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    context: JObject<'l>,
    intent: JObject<'l>,
) {
    guard(&mut env, "NativeBroadcastReceiver.onReceive", (), |env| {
        let id = handle_of(env, &this)?;
        if let Some(f) = RECEIVERS.get(id) {
            f(env, &context, &intent);
        }
        Ok(())
    })
}

/// The action of an `Intent` (empty if none).
pub fn intent_action(env: &mut JNIEnv, intent: &JObject) -> JResult<String> {
    if intent.is_null() {
        return Ok(String::new());
    }
    let a = env.call_method(intent, "getAction", "()Ljava/lang/String;", &[])?.l()?;
    rt::jstring(env, &a)
}

// ---------------------------------------------------------------------------------------------
// ContentObserver
// ---------------------------------------------------------------------------------------------

/// `(self_change, uri)` handler of a [`ContentObserver`].
pub type ObserverHandler = dyn Fn(bool, Option<String>) + Send + Sync;

static OBSERVERS: Registry<ObserverHandler> = Registry::new();

/// A registered `ContentObserver` (callbacks on the main thread). Unregistered on drop.
pub struct ContentObserver {
    id: i64,
    observer: GlobalRef,
}

impl ContentObserver {
    /// `ContentResolver.registerContentObserver(uri, notify_descendants, observer)`.
    pub fn register(
        env: &mut JNIEnv,
        uri: &str,
        notify_descendants: bool,
        f: impl Fn(bool, Option<String>) + Send + Sync + 'static,
    ) -> JResult<Self> {
        let id = OBSERVERS.insert(Arc::new(f));
        let r = (|| -> JResult<GlobalRef> {
            let observer = new_object(
                env,
                "org/oxycblt/auxio/rust/NativeContentObserver",
                "(Landroid/os/Handler;J)V",
                &[JValue::Object(main_handler().as_obj()), JValue::Long(id)],
            )?;
            let resolver = content_resolver(env)?;
            let uri = parse_uri(env, uri)?;
            env.call_method(
                &resolver,
                "registerContentObserver",
                "(Landroid/net/Uri;ZLandroid/database/ContentObserver;)V",
                &[JValue::Object(&uri), JValue::Bool(notify_descendants as u8), JValue::Object(&observer)],
            )?;
            env.new_global_ref(observer)
        })();
        match r {
            Ok(observer) => Ok(Self { id, observer }),
            Err(e) => {
                OBSERVERS.remove(id);
                Err(e)
            }
        }
    }
}

impl Drop for ContentObserver {
    fn drop(&mut self) {
        OBSERVERS.remove(self.id);
        let _ = with_env(|env| {
            let resolver = content_resolver(env)?;
            env.call_method(
                &resolver,
                "unregisterContentObserver",
                "(Landroid/database/ContentObserver;)V",
                &[JValue::Object(self.observer.as_obj())],
            )?;
            Ok(())
        });
    }
}

/// `context.getContentResolver()` of the application context.
pub fn content_resolver<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    let ctx = rt::context()?;
    env.call_method(ctx, "getContentResolver", "()Landroid/content/ContentResolver;", &[])?.l()
}

/// `Uri.parse(s)`.
pub fn parse_uri<'l>(env: &mut JNIEnv<'l>, s: &str) -> JResult<JObject<'l>> {
    let js = env.new_string(s)?;
    env.call_static_method("android/net/Uri", "parse", "(Ljava/lang/String;)Landroid/net/Uri;", &[JValue::Object(&js)])?.l()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeContentObserver_onChange<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    self_change: jboolean,
    uri: JObject<'l>,
) {
    guard(&mut env, "NativeContentObserver.onChange", (), |env| {
        let id = handle_of(env, &this)?;
        if let Some(f) = OBSERVERS.get(id) {
            let uri = if uri.is_null() {
                None
            } else {
                let s = env.call_method(&uri, "toString", "()Ljava/lang/String;", &[])?.l()?;
                Some(rt::jstring(env, &s)?)
            };
            f(self_change != 0, uri);
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------------------------
// AudioDeviceCallback
// ---------------------------------------------------------------------------------------------

/// `(env, added, devices)` handler of an [`AudioDeviceCallback`]; `devices` is an
/// `AudioDeviceInfo[]`.
pub type DeviceHandler = dyn for<'l> Fn(&mut JNIEnv<'l>, bool, &JObjectArray<'l>) + Send + Sync;

static DEVICE_CALLBACKS: Registry<DeviceHandler> = Registry::new();

/// A registered `AudioManager` device callback (main thread). Unregistered on drop.
pub struct AudioDeviceCallback {
    id: i64,
    callback: GlobalRef,
}

impl AudioDeviceCallback {
    /// `AudioManager.registerAudioDeviceCallback(callback, mainHandler)`. Note that the
    /// framework immediately reports the currently connected devices as "added".
    pub fn register<F>(env: &mut JNIEnv, f: F) -> JResult<Self>
    where
        F: for<'l> Fn(&mut JNIEnv<'l>, bool, &JObjectArray<'l>) + Send + Sync + 'static,
    {
        let id = DEVICE_CALLBACKS.insert(Arc::new(f));
        let r = (|| -> JResult<GlobalRef> {
            let cb = new_object(env, "org/oxycblt/auxio/rust/NativeAudioDeviceCallback", "(J)V", &[JValue::Long(id)])?;
            let am = rt::system_service(env, "audio")?;
            env.call_method(
                &am,
                "registerAudioDeviceCallback",
                "(Landroid/media/AudioDeviceCallback;Landroid/os/Handler;)V",
                &[JValue::Object(&cb), JValue::Object(main_handler().as_obj())],
            )?;
            env.new_global_ref(cb)
        })();
        match r {
            Ok(callback) => Ok(Self { id, callback }),
            Err(e) => {
                DEVICE_CALLBACKS.remove(id);
                Err(e)
            }
        }
    }
}

impl Drop for AudioDeviceCallback {
    fn drop(&mut self) {
        DEVICE_CALLBACKS.remove(self.id);
        let _ = with_env(|env| {
            let am = rt::system_service(env, "audio")?;
            env.call_method(
                &am,
                "unregisterAudioDeviceCallback",
                "(Landroid/media/AudioDeviceCallback;)V",
                &[JValue::Object(self.callback.as_obj())],
            )?;
            Ok(())
        });
    }
}

fn device_callback<'l>(env: &mut JNIEnv<'l>, this: &JObject<'l>, added: bool, devices: &JObjectArray<'l>) -> JResult<()> {
    let id = handle_of(env, this)?;
    if let Some(f) = DEVICE_CALLBACKS.get(id) {
        f(env, added, devices);
    }
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeAudioDeviceCallback_onAudioDevicesAdded<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    devices: JObjectArray<'l>,
) {
    guard(&mut env, "NativeAudioDeviceCallback.onAudioDevicesAdded", (), |env| device_callback(env, &this, true, &devices))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeAudioDeviceCallback_onAudioDevicesRemoved<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    devices: JObjectArray<'l>,
) {
    guard(&mut env, "NativeAudioDeviceCallback.onAudioDevicesRemoved", (), |env| device_callback(env, &this, false, &devices))
}

// ---------------------------------------------------------------------------------------------
// MediaSession.Callback
// ---------------------------------------------------------------------------------------------

/// The `MediaSession.Callback` methods. All default to doing nothing, except
/// [`on_media_button_event`](Self::on_media_button_event), whose default runs the framework
/// implementation (which turns play/pause/next/... key events into the other callbacks).
///
/// Repeat/shuffle (not part of the framework callback) arrive as custom actions.
#[allow(unused_variables)]
pub trait MediaSessionHooks: Send + Sync {
    fn on_play(&self, env: &mut JNIEnv) {}
    fn on_pause(&self, env: &mut JNIEnv) {}
    fn on_stop(&self, env: &mut JNIEnv) {}
    fn on_prepare(&self, env: &mut JNIEnv) {}
    fn on_skip_to_next(&self, env: &mut JNIEnv) {}
    fn on_skip_to_previous(&self, env: &mut JNIEnv) {}
    fn on_fast_forward(&self, env: &mut JNIEnv) {}
    fn on_rewind(&self, env: &mut JNIEnv) {}
    fn on_seek_to(&self, env: &mut JNIEnv, position_ms: i64) {}
    fn on_skip_to_queue_item(&self, env: &mut JNIEnv, id: i64) {}
    fn on_custom_action(&self, env: &mut JNIEnv, action: &str, extras: &JObject) {}
    fn on_play_from_media_id(&self, env: &mut JNIEnv, media_id: &str, extras: &JObject) {}
    fn on_play_from_search(&self, env: &mut JNIEnv, query: &str, extras: &JObject) {}
    fn on_play_from_uri(&self, env: &mut JNIEnv, uri: &JObject, extras: &JObject) {}
    fn on_command(&self, env: &mut JNIEnv, command: &str, args: &JObject, cb: &JObject) {}
    /// Return `Some(handled)` to handle the media button intent yourself; `None` (default) runs
    /// `MediaSession.Callback.onMediaButtonEvent`.
    fn on_media_button_event(&self, env: &mut JNIEnv, intent: &JObject) -> Option<bool> {
        None
    }
}

static SESSION_CALLBACKS: Registry<dyn MediaSessionHooks> = Registry::new();

/// A `MediaSession.Callback` routing to a [`MediaSessionHooks`]. Pass [`as_obj`](Self::as_obj)
/// to `MediaSession.setCallback(callback, handler)`. Keep it alive as long as the session.
pub struct MediaSessionCallback {
    id: i64,
    callback: GlobalRef,
}

impl MediaSessionCallback {
    /// Creates the callback object.
    pub fn new(env: &mut JNIEnv, hooks: Arc<dyn MediaSessionHooks>) -> JResult<Self> {
        let id = SESSION_CALLBACKS.insert(hooks);
        match new_object(env, "org/oxycblt/auxio/rust/NativeMediaSessionCallback", "(J)V", &[JValue::Long(id)])
            .and_then(|o| env.new_global_ref(o))
        {
            Ok(callback) => Ok(Self { id, callback }),
            Err(e) => {
                SESSION_CALLBACKS.remove(id);
                Err(e)
            }
        }
    }

    /// The `MediaSession.Callback` object.
    pub fn as_obj(&self) -> &JObject<'static> {
        self.callback.as_obj()
    }
}

impl Drop for MediaSessionCallback {
    fn drop(&mut self) {
        SESSION_CALLBACKS.remove(self.id);
    }
}

fn session_hooks(env: &mut JNIEnv, this: &JObject) -> JResult<Option<Arc<dyn MediaSessionHooks>>> {
    let id = handle_of(env, this)?;
    Ok(SESSION_CALLBACKS.get(id))
}

macro_rules! session_natives {
    ($($sym:ident => $method:ident;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "system" fn $sym<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
            guard(&mut env, stringify!($method), (), |env| {
                if let Some(h) = session_hooks(env, &this)? {
                    h.$method(env);
                }
                Ok(())
            })
        }
    )*};
}

session_natives! {
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onPlay => on_play;
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onPause => on_pause;
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onStop => on_stop;
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onPrepare => on_prepare;
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onSkipToNext => on_skip_to_next;
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onSkipToPrevious => on_skip_to_previous;
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onFastForward => on_fast_forward;
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onRewind => on_rewind;
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onSeekTo<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    pos: jlong,
) {
    guard(&mut env, "onSeekTo", (), |env| {
        if let Some(h) = session_hooks(env, &this)? {
            h.on_seek_to(env, pos);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onSkipToQueueItem<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    id: jlong,
) {
    guard(&mut env, "onSkipToQueueItem", (), |env| {
        if let Some(h) = session_hooks(env, &this)? {
            h.on_skip_to_queue_item(env, id);
        }
        Ok(())
    })
}

macro_rules! session_string_natives {
    ($($sym:ident => $method:ident;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "system" fn $sym<'l>(mut env: JNIEnv<'l>, this: JObject<'l>, s: JObject<'l>, extras: JObject<'l>) {
            guard(&mut env, stringify!($method), (), |env| {
                if let Some(h) = session_hooks(env, &this)? {
                    let s = rt::jstring(env, &s)?;
                    h.$method(env, &s, &extras);
                }
                Ok(())
            })
        }
    )*};
}

session_string_natives! {
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onCustomAction => on_custom_action;
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onPlayFromMediaId => on_play_from_media_id;
    Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onPlayFromSearch => on_play_from_search;
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onPlayFromUri<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    uri: JObject<'l>,
    extras: JObject<'l>,
) {
    guard(&mut env, "onPlayFromUri", (), |env| {
        if let Some(h) = session_hooks(env, &this)? {
            h.on_play_from_uri(env, &uri, &extras);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onCommand<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    command: JObject<'l>,
    args: JObject<'l>,
    cb: JObject<'l>,
) {
    guard(&mut env, "onCommand", (), |env| {
        if let Some(h) = session_hooks(env, &this)? {
            let command = rt::jstring(env, &command)?;
            h.on_command(env, &command, &args, &cb);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeMediaSessionCallback_onMediaButtonEvent<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    intent: JObject<'l>,
) -> jboolean {
    guard(&mut env, "onMediaButtonEvent", 0, |env| {
        if let Some(h) = session_hooks(env, &this)? {
            if let Some(handled) = h.on_media_button_event(env, &intent) {
                return Ok(handled as jboolean);
            }
        }
        let r = rt::call_super(
            env,
            &this,
            "android/media/session/MediaSession$Callback",
            "onMediaButtonEvent",
            "(Landroid/content/Intent;)Z",
            &[JValue::Object(&intent)],
        )?
        .z()?;
        Ok(r as jboolean)
    })
}

/// Unused helper kept so `as_class` stays referenced for doc links.
#[allow(dead_code)]
fn _class_of(c: &GlobalRef) -> &jni::objects::JClass<'static> {
    as_class(c)
}
