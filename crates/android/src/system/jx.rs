//! Small JNI helpers for framework objects the system layer builds a lot of (intents, pending
//! intents, bundles, lists).

use std::sync::OnceLock;

use jni::JNIEnv;
use jni::objects::{JObject, JValue};

use crate::rt::{self, JResult};

pub const FLAG_IMMUTABLE: i32 = 0x0400_0000;
/// `PendingIntent.FLAG_MUTABLE` (API 31+).
pub const FLAG_MUTABLE: i32 = 0x0200_0000;
pub const FLAG_UPDATE_CURRENT: i32 = 0x0800_0000;
pub const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;
pub const FLAG_GRANT_READ_URI_PERMISSION: i32 = 0x1;
pub const FLAG_GRANT_WRITE_URI_PERMISSION: i32 = 0x2;
/// `IntegerTable.REQUEST_CODE`.
pub const REQUEST_CODE: i32 = 0xA0C0;

pub const MAIN_ACTIVITY: &str = "org.oxycblt.auxio.MainActivity";
pub const LOCKSCREEN_ACTIVITY: &str = "org.oxycblt.auxio.playback.lockscreen.LockscreenActivity";
pub const SERVICE: &str = "org.oxycblt.auxio.AuxioService";
pub const WIDGET_PROVIDER: &str = "org.oxycblt.auxio.widgets.WidgetProvider";
pub const MEDIA_BUTTON_RECEIVER: &str = "org.oxycblt.auxio.playback.service.MediaButtonReceiver";

static PACKAGE: OnceLock<String> = OnceLock::new();

/// The application id (`io.github.sugarbutterbuns.coverture[.debug]`).
pub fn package() -> &'static str {
    PACKAGE.get_or_init(|| rt::try_with_env(rt::package_name).unwrap_or_else(|| "io.github.sugarbutterbuns.coverture".into()))
}

/// A Java string as a `JObject`.
pub fn js<'l>(env: &mut JNIEnv<'l>, s: &str) -> JResult<JObject<'l>> {
    Ok(env.new_string(s)?.into())
}

/// `new Intent(action)` (no package).
pub fn intent<'l>(env: &mut JNIEnv<'l>, action: &str) -> JResult<JObject<'l>> {
    let a = js(env, action)?;
    env.new_object("android/content/Intent", "(Ljava/lang/String;)V", &[JValue::Object(&a)])
}

/// `new Intent(action).setPackage(<our package>)`, for broadcasts to ourselves.
pub fn own_intent<'l>(env: &mut JNIEnv<'l>, action: &str) -> JResult<JObject<'l>> {
    let i = intent(env, action)?;
    let p = js(env, package())?;
    env.call_method(&i, "setPackage", "(Ljava/lang/String;)Landroid/content/Intent;", &[JValue::Object(&p)])?;
    Ok(i)
}

/// An explicit intent for one of our components (`setClassName(package, class)`).
pub fn component_intent<'l>(env: &mut JNIEnv<'l>, class: &str, action: Option<&str>) -> JResult<JObject<'l>> {
    let i = env.new_object("android/content/Intent", "()V", &[])?;
    let p = js(env, package())?;
    let c = js(env, class)?;
    env.call_method(&i, "setClassName", "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;", &[JValue::Object(&p), JValue::Object(&c)])?;
    if let Some(a) = action {
        let a = js(env, a)?;
        env.call_method(&i, "setAction", "(Ljava/lang/String;)Landroid/content/Intent;", &[JValue::Object(&a)])?;
    }
    Ok(i)
}

/// `new ComponentName(package, class)`.
pub fn component_name<'l>(env: &mut JNIEnv<'l>, class: &str) -> JResult<JObject<'l>> {
    let p = js(env, package())?;
    let c = js(env, class)?;
    env.new_object("android/content/ComponentName", "(Ljava/lang/String;Ljava/lang/String;)V", &[JValue::Object(&p), JValue::Object(&c)])
}

pub fn put_extra_str(env: &mut JNIEnv, intent: &JObject, key: &str, value: &str) -> JResult<()> {
    let k = js(env, key)?;
    let v = js(env, value)?;
    env.call_method(intent, "putExtra", "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;", &[JValue::Object(&k), JValue::Object(&v)])?;
    Ok(())
}

pub fn put_extra_int(env: &mut JNIEnv, intent: &JObject, key: &str, value: i32) -> JResult<()> {
    let k = js(env, key)?;
    env.call_method(intent, "putExtra", "(Ljava/lang/String;I)Landroid/content/Intent;", &[JValue::Object(&k), JValue::Int(value)])?;
    Ok(())
}

pub fn put_extra_bool(env: &mut JNIEnv, intent: &JObject, key: &str, value: bool) -> JResult<()> {
    let k = js(env, key)?;
    env.call_method(intent, "putExtra", "(Ljava/lang/String;Z)Landroid/content/Intent;", &[JValue::Object(&k), JValue::Bool(value as u8)])?;
    Ok(())
}

pub fn put_extra_obj(env: &mut JNIEnv, intent: &JObject, key: &str, sig_type: &str, value: &JObject) -> JResult<()> {
    let k = js(env, key)?;
    let sig = format!("(Ljava/lang/String;{sig_type})Landroid/content/Intent;");
    env.call_method(intent, "putExtra", sig, &[JValue::Object(&k), JValue::Object(value)])?;
    Ok(())
}

pub fn add_flags(env: &mut JNIEnv, intent: &JObject, flags: i32) -> JResult<()> {
    env.call_method(intent, "addFlags", "(I)Landroid/content/Intent;", &[JValue::Int(flags)])?;
    Ok(())
}

/// `intent.getIntExtra(key, default)` (null intent → default).
pub fn int_extra(env: &mut JNIEnv, intent: &JObject, key: &str, default: i32) -> JResult<i32> {
    if intent.is_null() {
        return Ok(default);
    }
    let k = js(env, key)?;
    env.call_method(intent, "getIntExtra", "(Ljava/lang/String;I)I", &[JValue::Object(&k), JValue::Int(default)])?.i()
}

/// `intent.getBooleanExtra(key, default)`.
pub fn bool_extra(env: &mut JNIEnv, intent: &JObject, key: &str, default: bool) -> JResult<bool> {
    if intent.is_null() {
        return Ok(default);
    }
    let k = js(env, key)?;
    env.call_method(intent, "getBooleanExtra", "(Ljava/lang/String;Z)Z", &[JValue::Object(&k), JValue::Bool(default as u8)])?.z()
}

/// `intent.getAction()` (null intent / action → `None`).
pub fn action(env: &mut JNIEnv, intent: &JObject) -> JResult<Option<String>> {
    if intent.is_null() {
        return Ok(None);
    }
    let a = env.call_method(intent, "getAction", "()Ljava/lang/String;", &[])?.l()?;
    rt::opt_jstring(env, &a)
}

/// `intent.getData()?.toString()`.
pub fn data_string(env: &mut JNIEnv, intent: &JObject) -> JResult<Option<String>> {
    if intent.is_null() {
        return Ok(None);
    }
    let d = env.call_method(intent, "getData", "()Landroid/net/Uri;", &[])?.l()?;
    if d.is_null() {
        return Ok(None);
    }
    uri_string(env, &d).map(Some)
}

/// `uri.toString()`.
pub fn uri_string(env: &mut JNIEnv, uri: &JObject) -> JResult<String> {
    let s = env.call_method(uri, "toString", "()Ljava/lang/String;", &[])?.l()?;
    rt::jstring(env, &s)
}

/// `PendingIntent.getBroadcast(ctx, code, Intent(action).setPackage(pkg), IMMUTABLE|UPDATE_CURRENT)`
/// (`newBroadcastPendingIntent`).
pub fn broadcast_pending_intent<'l>(env: &mut JNIEnv<'l>, action: &str, code: i32) -> JResult<JObject<'l>> {
    let i = own_intent(env, action)?;
    let ctx = rt::context()?;
    env.call_static_method(
        "android/app/PendingIntent",
        "getBroadcast",
        "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;",
        &[JValue::Object(ctx), JValue::Int(code), JValue::Object(&i), JValue::Int(FLAG_IMMUTABLE | FLAG_UPDATE_CURRENT)],
    )?
    .l()
}

/// `PendingIntent.getActivity(ctx, code, intent, flags)`.
pub fn activity_pending_intent<'l>(env: &mut JNIEnv<'l>, intent: &JObject, code: i32, flags: i32) -> JResult<JObject<'l>> {
    let ctx = rt::context()?;
    env.call_static_method(
        "android/app/PendingIntent",
        "getActivity",
        "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;",
        &[JValue::Object(ctx), JValue::Int(code), JValue::Object(intent), JValue::Int(flags)],
    )?
    .l()
}

/// `newMainPendingIntent`: opens `MainActivity` (`ACTION_MAIN`).
pub fn main_pending_intent<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    let i = component_intent(env, MAIN_ACTIVITY, Some("android.intent.action.MAIN"))?;
    activity_pending_intent(env, &i, REQUEST_CODE, FLAG_IMMUTABLE)
}

/// `new Bundle()`.
pub fn bundle<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    env.new_object("android/os/Bundle", "()V", &[])
}

pub fn bundle_put_str(env: &mut JNIEnv, b: &JObject, key: &str, value: &str) -> JResult<()> {
    let k = js(env, key)?;
    let v = js(env, value)?;
    env.call_method(b, "putString", "(Ljava/lang/String;Ljava/lang/String;)V", &[JValue::Object(&k), JValue::Object(&v)])?;
    Ok(())
}

pub fn bundle_put_int(env: &mut JNIEnv, b: &JObject, key: &str, value: i32) -> JResult<()> {
    let k = js(env, key)?;
    env.call_method(b, "putInt", "(Ljava/lang/String;I)V", &[JValue::Object(&k), JValue::Int(value)])?;
    Ok(())
}

/// `bundle.getString(key)` (null bundle → `None`).
pub fn bundle_str(env: &mut JNIEnv, b: &JObject, key: &str) -> JResult<Option<String>> {
    if b.is_null() {
        return Ok(None);
    }
    let k = js(env, key)?;
    let v = env.call_method(b, "getString", "(Ljava/lang/String;)Ljava/lang/String;", &[JValue::Object(&k)])?.l()?;
    rt::opt_jstring(env, &v)
}

/// `bundle.getInt(key, default)` (null bundle → default).
pub fn bundle_int(env: &mut JNIEnv, b: &JObject, key: &str, default: i32) -> JResult<i32> {
    if b.is_null() {
        return Ok(default);
    }
    let k = js(env, key)?;
    env.call_method(b, "getInt", "(Ljava/lang/String;I)I", &[JValue::Object(&k), JValue::Int(default)])?.i()
}

/// `new ArrayList()`.
pub fn array_list<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    env.new_object("java/util/ArrayList", "()V", &[])
}

pub fn list_add(env: &mut JNIEnv, list: &JObject, item: &JObject) -> JResult<()> {
    env.call_method(list, "add", "(Ljava/lang/Object;)Z", &[JValue::Object(item)])?;
    Ok(())
}

/// Runs `f`, turning a Java exception into `None` (logged at warn level with `what`).
pub fn try_java<T>(env: &mut JNIEnv, what: &str, f: impl FnOnce(&mut JNIEnv) -> JResult<T>) -> Option<T> {
    match f(env) {
        Ok(v) => Some(v),
        Err(e) => {
            match rt::take_exception(env) {
                Some(t) => log::warn!("{what}: {}", t.lines().next().unwrap_or_default()),
                None => log::warn!("{what}: {e}"),
            }
            None
        }
    }
}

/// `context.startActivity(intent)` with `FLAG_ACTIVITY_NEW_TASK` from the application context
/// (or from a live activity, when there is one). Returns whether it started.
pub fn start_activity(env: &mut JNIEnv, intent: &JObject) -> bool {
    let activity = crate::components::Activity::all().into_iter().find(|a| a.is_resumed());
    try_java(env, "startActivity", |env| {
        match &activity {
            Some(a) => {
                env.call_method(a.obj(), "startActivity", "(Landroid/content/Intent;)V", &[JValue::Object(intent)])?;
            }
            None => {
                add_flags(env, intent, FLAG_ACTIVITY_NEW_TASK)?;
                env.call_method(rt::context()?, "startActivity", "(Landroid/content/Intent;)V", &[JValue::Object(intent)])?;
            }
        }
        Ok(())
    })
    .is_some()
}

/// `context.checkSelfPermission(permission) == GRANTED`.
pub fn has_permission(env: &mut JNIEnv, permission: &str) -> bool {
    try_java(env, "checkSelfPermission", |env| {
        let p = js(env, permission)?;
        env.call_method(rt::context()?, "checkSelfPermission", "(Ljava/lang/String;)I", &[JValue::Object(&p)])?.i()
    }) == Some(0)
}

/// `SystemClock.elapsedRealtime()`.
pub fn elapsed_realtime(env: &mut JNIEnv) -> JResult<i64> {
    env.call_static_method("android/os/SystemClock", "elapsedRealtime", "()J", &[])?.j()
}

/// The notification manager.
pub fn notification_manager<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    rt::system_service(env, "notification")
}

/// Creates (or updates) a notification channel (API 26+; no-op before). `importance`: 2 = LOW,
/// 4 = HIGH. Like the original's channels: no lights, vibration or badge; `silent` also
/// removes the sound.
pub fn ensure_channel(env: &mut JNIEnv, id: &str, name: &str, importance: i32, silent: bool) -> JResult<()> {
    if rt::sdk_int() < 26 {
        return Ok(());
    }
    let jid = js(env, id)?;
    let jname = js(env, name)?;
    let ch = env.new_object(
        "android/app/NotificationChannel",
        "(Ljava/lang/String;Ljava/lang/CharSequence;I)V",
        &[JValue::Object(&jid), JValue::Object(&jname), JValue::Int(importance)],
    )?;
    env.call_method(&ch, "enableLights", "(Z)V", &[JValue::Bool(0)])?;
    env.call_method(&ch, "enableVibration", "(Z)V", &[JValue::Bool(0)])?;
    env.call_method(&ch, "setShowBadge", "(Z)V", &[JValue::Bool(0)])?;
    if silent {
        env.call_method(&ch, "setSound", "(Landroid/net/Uri;Landroid/media/AudioAttributes;)V", &[JValue::Object(&JObject::null()), JValue::Object(&JObject::null())])?;
    }
    let nm = notification_manager(env)?;
    env.call_method(&nm, "createNotificationChannel", "(Landroid/app/NotificationChannel;)V", &[JValue::Object(&ch)])?;
    Ok(())
}

/// `new Notification.Builder(ctx, channel)` (API 26+) or `new Notification.Builder(ctx)`.
pub fn notification_builder<'l>(env: &mut JNIEnv<'l>, channel: &str) -> JResult<JObject<'l>> {
    let ctx = rt::context()?;
    if rt::sdk_int() >= 26 {
        let c = js(env, channel)?;
        env.new_object("android/app/Notification$Builder", "(Landroid/content/Context;Ljava/lang/String;)V", &[JValue::Object(ctx), JValue::Object(&c)])
    } else {
        env.new_object("android/app/Notification$Builder", "(Landroid/content/Context;)V", &[JValue::Object(ctx)])
    }
}

/// Calls a `Notification.Builder` setter returning the builder.
pub fn nb(env: &mut JNIEnv, b: &JObject, method: &str, arg_sig: &str, args: &[JValue]) -> JResult<()> {
    let sig = format!("({arg_sig})Landroid/app/Notification$Builder;");
    env.call_method(b, method, sig, args)?;
    Ok(())
}

/// `NotificationCompat.Builder.setSilent(true)`, done the way androidx does it.
///
/// The framework `Notification.Builder` has no public `setSilent` (it is an androidx feature), so
/// calling it fails with `NoSuchMethodError` on most versions. androidx clears the sound,
/// vibration and their defaults, and on API 26+ puts the notification in a "silent" group whose
/// alert behaviour is "summary only", so a child never makes a noise.
pub fn nb_silent(env: &mut JNIEnv, b: &JObject) -> JResult<()> {
    nb(env, b, "setOnlyAlertOnce", "Z", &[JValue::Bool(1)])?;
    nb(env, b, "setSound", "Landroid/net/Uri;", &[JValue::Object(&JObject::null())])?;
    nb(env, b, "setVibrate", "[J", &[JValue::Object(&JObject::null())])?;
    nb(env, b, "setDefaults", "I", &[JValue::Int(0)])?;
    if rt::sdk_int() >= 26 {
        let group = js(env, "silent")?;
        nb(env, b, "setGroup", "Ljava/lang/String;", &[JValue::Object(&group)])?;
        // Notification.GROUP_ALERT_SUMMARY
        nb(env, b, "setGroupAlertBehavior", "I", &[JValue::Int(1)])?;
    }
    Ok(())
}

/// `builder.setContentTitle/Text/SubText(text)`.
pub fn nb_text(env: &mut JNIEnv, b: &JObject, method: &str, text: &str) -> JResult<()> {
    let t = js(env, text)?;
    nb(env, b, method, "Ljava/lang/CharSequence;", &[JValue::Object(&t)])
}
