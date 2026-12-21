//! The Tasker "start playback" plugin action, speaking the Locale/Tasker plugin protocol that the
//! original got from `com.joaomgcd.taskerpluginlibrary` (`TaskerPluginConfigHelper`,
//! `TaskerPluginRunnerAction`, `TaskerPlugin.Setting.signalFinish`).
//!
//! Flow: the config activity returns a result whose extras ask Tasker to wait (up to
//! [`REQUESTED_TIMEOUT_MS`]) for the action to finish. When the action fires, the
//! `MediaButtonReceiver` starts the service and calls [`finish_when_foreground`], which waits on a
//! background thread until the service is in the foreground (as `StartActionRunner` did) and then
//! sends Tasker the completion intent it put in the fire intent.

use std::time::{Duration, Instant};

use jni::JNIEnv;
use jni::objects::{JObject, JValue};

use crate::rt::{self, JResult};

use super::{jx, service};

pub const EXTRA_BLURB: &str = "com.twofortyfouram.locale.intent.extra.BLURB";
pub const EXTRA_BUNDLE: &str = "com.twofortyfouram.locale.intent.extra.BUNDLE";
const EXTRA_REQUESTED_TIMEOUT: &str = "net.dinglisch.android.tasker.extras.REQUESTED_TIMEOUT";
const EXTRA_COMPLETION_INTENT: &str = "net.dinglisch.android.tasker.extras.COMPLETION_INTENT";
const EXTRA_RESULT_CODE: &str = "net.dinglisch.android.tasker.extras.RESULT_CODE";
const EXTRA_VARIABLES: &str = "net.dinglisch.android.tasker.extras.VARIABLES";
const EXTRA_CALL_SERVICE_PACKAGE: &str = "net.dinglisch.android.tasker.EXTRA_CALL_SERVICE_PACKAGE";
const EXTRA_CALL_SERVICE: &str = "net.dinglisch.android.tasker.EXTRA_CALL_SERVICE";
const EXTRA_CALL_SERVICE_FOREGROUND: &str = "net.dinglisch.android.tasker.EXTRA_CALL_SERVICE_FOREGROUND";
const BUNDLE_RUNNER_CLASS: &str = "net.dinglisch.android.tasker.extras.ACTION_RUNNER_CLASS";
const BUNDLE_WAS_CONFIGURED: &str = "net.dinglisch.android.tasker.extras.EXTRA_WAS_CONFIGURED_BEFORE";

/// `TaskerPluginConfigHelper.timeoutSeconds` (60 s) in milliseconds.
const REQUESTED_TIMEOUT_MS: i32 = 60_000;
/// `Activity.RESULT_OK` / `TaskerPlugin.Setting.RESULT_CODE_FAILED` (`RESULT_FIRST_USER + 1`).
const RESULT_OK: i32 = -1;
const RESULT_FAILED: i32 = 2;
/// `Intent.URI_INTENT_SCHEME`.
const URI_INTENT_SCHEME: i32 = 1;

/// The config activity's result `Intent` (what `finishForTasker` returned).
pub fn config_result<'l>(env: &mut JNIEnv<'l>, blurb: &str) -> JResult<JObject<'l>> {
    let result = env.new_object("android/content/Intent", "()V", &[])?;
    jx::put_extra_str(env, &result, EXTRA_BLURB, blurb)?;
    let bundle = jx::bundle(env)?;
    // Same keys the library stored, so a configuration made by either version looks alike.
    jx::bundle_put_str(env, &bundle, BUNDLE_RUNNER_CLASS, "org.oxycblt.auxio.tasker.StartActionRunner")?;
    let key = jx::js(env, BUNDLE_WAS_CONFIGURED)?;
    env.call_method(&bundle, "putBoolean", "(Ljava/lang/String;Z)V", &[JValue::Object(&key), JValue::Bool(1)])?;
    jx::put_extra_obj(env, &result, EXTRA_BUNDLE, "Landroid/os/Bundle;", &bundle)?;
    jx::put_extra_int(env, &result, EXTRA_REQUESTED_TIMEOUT, REQUESTED_TIMEOUT_MS)?;
    Ok(result)
}

/// Signals completion to Tasker once the service is foreground. Does nothing if Tasker did not
/// ask to be told (no completion intent in `fire_intent`, e.g. older hosts or no timeout).
pub fn finish_when_foreground(env: &mut JNIEnv, fire_intent: &JObject) {
    let completion = jx::try_java(env, "reading the Tasker completion intent", |env| {
        string_extra(env, fire_intent, EXTRA_COMPLETION_INTENT)
    });
    let Some(Some(completion)) = completion else { return };
    // `onReceive` runs on the main thread, which also brings the service to the foreground, so
    // the wait must happen elsewhere. A plain thread is enough: the service being started keeps
    // the process alive.
    let spawned = std::thread::Builder::new().name("tasker-finish".into()).spawn(move || {
        let deadline = Instant::now() + Duration::from_millis(REQUESTED_TIMEOUT_MS as u64 - 5_000);
        while !service::is_foreground() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let ok = service::is_foreground();
        // The original slept a little longer: the new media session does not accept media button
        // events immediately.
        std::thread::sleep(Duration::from_millis(100));
        let _ = rt::with_env(|env| signal_finish(env, &completion, ok));
    });
    if let Err(e) = spawned {
        log::error!("spawning the Tasker completion thread: {e}");
    }
}

/// `TaskerPlugin.Setting.signalFinish`.
fn signal_finish(env: &mut JNIEnv, completion: &str, ok: bool) -> JResult<()> {
    let uri = jx::js(env, completion)?;
    let intent = env
        .call_static_method(
            "android/content/Intent",
            "parseUri",
            "(Ljava/lang/String;I)Landroid/content/Intent;",
            &[JValue::Object(&uri), JValue::Int(URI_INTENT_SCHEME)],
        )?
        .l()?;
    jx::put_extra_int(env, &intent, EXTRA_RESULT_CODE, if ok { RESULT_OK } else { RESULT_FAILED })?;
    if !ok {
        // TaskerPluginResultError's variables.
        let vars = jx::bundle(env)?;
        jx::bundle_put_str(env, &vars, "%err", "1")?;
        jx::bundle_put_str(env, &vars, "%errmsg", "Playback did not start")?;
        jx::put_extra_obj(env, &intent, EXTRA_VARIABLES, "Landroid/os/Bundle;", &vars)?;
    }
    let ctx = rt::context()?;
    let pkg = string_extra(env, &intent, EXTRA_CALL_SERVICE_PACKAGE)?;
    let class = string_extra(env, &intent, EXTRA_CALL_SERVICE)?;
    let fg_key = jx::js(env, EXTRA_CALL_SERVICE_FOREGROUND)?;
    let has_fg = env.call_method(&intent, "hasExtra", "(Ljava/lang/String;)Z", &[JValue::Object(&fg_key)])?.z()?;
    match (pkg, class, has_fg) {
        (Some(pkg), Some(class), true) => {
            let foreground = jx::bool_extra(env, &intent, EXTRA_CALL_SERVICE_FOREGROUND, false)?;
            let (p, c) = (jx::js(env, &pkg)?, jx::js(env, &class)?);
            let cn = env.new_object(
                "android/content/ComponentName",
                "(Ljava/lang/String;Ljava/lang/String;)V",
                &[JValue::Object(&p), JValue::Object(&c)],
            )?;
            env.call_method(&intent, "setComponent", "(Landroid/content/ComponentName;)Landroid/content/Intent;", &[JValue::Object(&cn)])?;
            let method = if foreground && rt::sdk_int() >= 26 { "startForegroundService" } else { "startService" };
            env.call_method(ctx, method, "(Landroid/content/Intent;)Landroid/content/ComponentName;", &[JValue::Object(&intent)])?;
        }
        _ => {
            env.call_method(ctx, "sendBroadcast", "(Landroid/content/Intent;)V", &[JValue::Object(&intent)])?;
        }
    }
    log::debug!("told Tasker the start action finished (ok = {ok})");
    Ok(())
}

fn string_extra(env: &mut JNIEnv, intent: &JObject, key: &str) -> JResult<Option<String>> {
    let k = jx::js(env, key)?;
    let s = env.call_method(intent, "getStringExtra", "(Ljava/lang/String;)Ljava/lang/String;", &[JValue::Object(&k)])?.l()?;
    Ok(if s.is_null() { None } else { Some(env.get_string(&s.into())?.into()) })
}
