//! Platform requests that need an activity (pickers, permissions, the equalizer) and the small
//! UI services (toasts, links, share, clipboard).
//!
//! Requests are started from the main activity with `startActivityForResult` /
//! `requestPermissions` under request codes of their own; the main activity's system hooks hand
//! the results back here ([`on_activity_result`], [`on_permissions_result`]) before the UI's
//! hooks see them.

use std::cell::RefCell;
use std::collections::HashMap;

use coverture_core::platform::{PlatformRequest, PlatformResponse, Responder};
use coverture_core::text::{Localizer, Text};
use jni::JNIEnv;
use jni::objects::{JObject, JValue};

use crate::callbacks::parse_uri;
use crate::components::{Activity, ActivityKind};
use crate::main_thread::{post_to_main, run_on_main};
use crate::rt::{self, JResult};

use super::jx;

const RESULT_OK: i32 = -1;
/// Request codes used by the system layer (the UI may use anything below).
const FIRST_CODE: i32 = 0x5C00;

enum Pending {
    Uri(Responder),
    StoragePermission(Responder),
    NotificationPermission(Responder),
    Ignore,
}

thread_local! {
    static PENDING: RefCell<HashMap<i32, Pending>> = RefCell::new(HashMap::new());
    static NEXT_CODE: std::cell::Cell<i32> = const { std::cell::Cell::new(FIRST_CODE) };
}

fn next_code() -> i32 {
    NEXT_CODE.with(|c| {
        let v = c.get();
        c.set(if v >= FIRST_CODE + 0x3FF { FIRST_CODE } else { v + 1 });
        v
    })
}

/// The storage permission for this API level (`READ_MEDIA_AUDIO` from Android 13).
pub fn storage_permission() -> &'static str {
    if rt::sdk_int() >= 33 { "android.permission.READ_MEDIA_AUDIO" } else { "android.permission.READ_EXTERNAL_STORAGE" }
}

fn host_activity() -> Option<Activity> {
    Activity::find(ActivityKind::Main).or_else(|| Activity::all().into_iter().find(|a| a.is_resumed()))
}

/// [`coverture_core::Platform::request`]. Any thread; responds on the main thread.
pub fn request(request: PlatformRequest, respond: Responder) {
    run_on_main(move || {
        let _ = rt::with_env(|env| {
            start_request(env, request, respond);
            Ok(())
        });
    });
}

fn start_request(env: &mut JNIEnv, request: PlatformRequest, respond: Responder) {
    let Some(activity) = host_activity() else {
        log::warn!("platform request {request:?} without an activity; cancelled");
        respond(PlatformResponse::Cancelled);
        return;
    };
    match request {
        PlatformRequest::PickFolder { .. } => {
            // ActivityResultContracts.OpenDocumentTree (both the normal and the "local only"
            // launcher of the original used it unchanged).
            let r = jx::intent(env, "android.intent.action.OPEN_DOCUMENT_TREE");
            launch_for_uri(env, &activity, r, respond);
        }
        PlatformRequest::PickPlaylistFile => {
            // ActivityResultContracts.GetContent().launch(M3U.MIME_TYPE)
            let r = (|| {
                let i = jx::intent(env, "android.intent.action.GET_CONTENT")?;
                let c = jx::js(env, "android.intent.category.OPENABLE")?;
                env.call_method(&i, "addCategory", "(Ljava/lang/String;)Landroid/content/Intent;", &[JValue::Object(&c)])?;
                let t = jx::js(env, musikr::fs::M3U_MIME_TYPE)?;
                env.call_method(&i, "setType", "(Ljava/lang/String;)Landroid/content/Intent;", &[JValue::Object(&t)])?;
                Ok(i)
            })();
            launch_for_uri(env, &activity, r, respond);
        }
        PlatformRequest::CreatePlaylistFile { suggested_name, mime_type } => {
            // ActivityResultContracts.CreateDocument(mime).launch(name)
            let r = (|| {
                let i = jx::intent(env, "android.intent.action.CREATE_DOCUMENT")?;
                let t = jx::js(env, &mime_type)?;
                env.call_method(&i, "setType", "(Ljava/lang/String;)Landroid/content/Intent;", &[JValue::Object(&t)])?;
                jx::put_extra_str(env, &i, "android.intent.extra.TITLE", &suggested_name)?;
                Ok(i)
            })();
            launch_for_uri(env, &activity, r, respond);
        }
        PlatformRequest::StoragePermission => {
            let permission = storage_permission();
            if activity.has_permission(env, permission) {
                respond(PlatformResponse::Granted(true));
                return;
            }
            let code = next_code();
            match activity.request_permissions(env, &[permission], code) {
                Ok(()) => {
                    PENDING.with(|p| p.borrow_mut().insert(code, Pending::StoragePermission(respond)));
                }
                Err(e) => {
                    rt::log_error(env, "requesting the storage permission", &e);
                    show_toast_now(env, &res_text("err_no_app"));
                    respond(PlatformResponse::Granted(false));
                }
            }
        }
        PlatformRequest::LockscreenAccess => {
            if rt::sdk_int() >= 33 {
                // Already-granted permissions return immediately, then continue in the callback.
                let code = next_code();
                match activity.request_permissions(env, &["android.permission.POST_NOTIFICATIONS"], code) {
                    Ok(()) => {
                        PENDING.with(|p| p.borrow_mut().insert(code, Pending::NotificationPermission(respond)));
                    }
                    Err(e) => {
                        rt::log_error(env, "requesting the notification permission", &e);
                        request_full_screen_access(env);
                        respond(PlatformResponse::Granted(true));
                    }
                }
            } else {
                request_full_screen_access(env);
                respond(PlatformResponse::Granted(true));
            }
        }
    }
}

fn launch_for_uri(env: &mut JNIEnv, activity: &Activity, intent: rt::JResult<JObject>, respond: Responder) {
    let code = next_code();
    let started = match intent {
        Ok(i) => jx::try_java(env, "starting a picker", |env| activity.start_activity_for_result(env, &i, code)).is_some(),
        Err(e) => {
            rt::log_error(env, "building a picker intent", &e);
            false
        }
    };
    if started {
        PENDING.with(|p| p.borrow_mut().insert(code, Pending::Uri(respond)));
    } else {
        show_toast_now(env, &res_text("err_no_app"));
        respond(PlatformResponse::Cancelled);
    }
}

/// `requestFullScreenAccess`: on Android 14+, without full-screen intent access, open its
/// settings page. The lockscreen setting stays on either way (as in the original, whose summary
/// then says the access is missing).
fn request_full_screen_access(env: &mut JNIEnv) {
    if rt::sdk_int() >= 34 && !super::lockscreen::can_show_full_screen() {
        log::debug!("opening full-screen notification access settings");
        let r = (|| -> JResult<JObject> {
            let i = jx::intent(env, "android.settings.MANAGE_APP_USE_FULL_SCREEN_INTENT")?;
            let u = parse_uri(env, &format!("package:{}", jx::package()))?;
            env.call_method(&i, "setData", "(Landroid/net/Uri;)Landroid/content/Intent;", &[JValue::Object(&u)])?;
            Ok(i)
        })();
        if let Ok(i) = r {
            jx::start_activity(env, &i);
        }
    }
}

/// Main activity `onActivityResult`: returns `true` if the result was ours.
pub fn on_activity_result(env: &mut JNIEnv, request_code: i32, result_code: i32, data: &JObject) -> bool {
    let Some(p) = PENDING.with(|p| p.borrow_mut().remove(&request_code)) else { return false };
    match p {
        Pending::Uri(respond) => {
            let uri = if result_code == RESULT_OK { jx::data_string(env, data).ok().flatten() } else { None };
            respond(match uri {
                Some(u) => PlatformResponse::Uri(u),
                None => PlatformResponse::Cancelled,
            });
        }
        Pending::StoragePermission(r) | Pending::NotificationPermission(r) => r(PlatformResponse::Cancelled),
        Pending::Ignore => {}
    }
    true
}

/// Main activity `onRequestPermissionsResult`: returns `true` if the result was ours.
pub fn on_permissions_result(env: &mut JNIEnv, request_code: i32, grants: &[i32]) -> bool {
    let Some(p) = PENDING.with(|p| p.borrow_mut().remove(&request_code)) else { return false };
    let granted = grants.first() == Some(&0);
    match p {
        Pending::StoragePermission(respond) => respond(PlatformResponse::Granted(granted)),
        Pending::NotificationPermission(respond) => {
            request_full_screen_access(env);
            respond(PlatformResponse::Granted(true));
        }
        Pending::Uri(respond) => respond(PlatformResponse::Cancelled),
        Pending::Ignore => {}
    }
    true
}

/// The main activity went away for good: cancel what is pending.
pub fn cancel_all() {
    let pending: Vec<Pending> = PENDING.with(|p| p.borrow_mut().drain().map(|(_, v)| v).collect());
    for p in pending {
        match p {
            Pending::Uri(r) | Pending::StoragePermission(r) | Pending::NotificationPermission(r) => r(PlatformResponse::Cancelled),
            Pending::Ignore => {}
        }
    }
}

fn res_text(key: &'static str) -> String {
    let l = super::platform().map(|p| coverture_core::platform::Platform::localizer(&*p));
    match l {
        Some(l) => Text::res(key).resolve(&*l),
        None => Text::res(key).english(),
    }
}

// ---------------------------------------------------------------------------------------------
// UI services
// ---------------------------------------------------------------------------------------------

fn show_toast_now(env: &mut JNIEnv, text: &str) {
    jx::try_java(env, "Toast", |env| {
        let t = jx::js(env, text)?;
        let toast = env
            .call_static_method(
                "android/widget/Toast",
                "makeText",
                "(Landroid/content/Context;Ljava/lang/CharSequence;I)Landroid/widget/Toast;",
                &[JValue::Object(rt::context()?), JValue::Object(&t), JValue::Int(0)],
            )?
            .l()?;
        env.call_method(&toast, "show", "()V", &[])?;
        Ok(())
    });
}

/// `Context.showToast` (short). Any thread.
pub fn show_toast(text: String) {
    post_to_main(move || {
        let _ = rt::with_env(|env| {
            show_toast_now(env, &text);
            Ok(())
        });
    });
}

/// `openInBrowser`. Returns whether an app took the link.
pub fn open_url(url: &str) -> bool {
    rt::try_with_env(|env| {
        let i = jx::intent(env, "android.intent.action.VIEW")?;
        let u = parse_uri(env, url)?;
        env.call_method(&i, "setData", "(Landroid/net/Uri;)Landroid/content/Intent;", &[JValue::Object(&u)])?;
        jx::add_flags(env, &i, jx::FLAG_ACTIVITY_NEW_TASK)?;
        if jx::start_activity(env, &i) {
            return Ok(true);
        }
        if rt::sdk_int() < 30 {
            // Older versions may need the app chooser when no default browser is set.
            let chooser = jx::intent(env, "android.intent.action.CHOOSER")?;
            jx::put_extra_obj(env, &chooser, "android.intent.extra.INTENT", "Landroid/os/Parcelable;", &i)?;
            return Ok(jx::start_activity(env, &chooser));
        }
        Ok(false)
    })
    .unwrap_or(false)
}

/// `Context.share(songs)`: `ACTION_SEND(_MULTIPLE)` with the files' URIs, in the chooser.
pub fn share(items: &[(String, String)], localizer: &dyn Localizer) -> bool {
    if items.is_empty() {
        return false;
    }
    let r = rt::with_env(|env| {
        let single = items.len() == 1;
        let i = jx::intent(env, if single { "android.intent.action.SEND" } else { "android.intent.action.SEND_MULTIPLE" })?;
        let mut mimes: Vec<&str> = items.iter().map(|(_, m)| m.as_str()).collect();
        mimes.dedup();
        let mime = if mimes.len() == 1 { mimes[0] } else { "audio/*" };
        let t = jx::js(env, mime)?;
        env.call_method(&i, "setType", "(Ljava/lang/String;)Landroid/content/Intent;", &[JValue::Object(&t)])?;
        let mut clip: Option<JObject> = None;
        let list = jx::array_list(env)?;
        for (uri, _) in items {
            let u = parse_uri(env, uri)?;
            jx::list_add(env, &list, &u)?;
            match &clip {
                None => {
                    let label = jx::js(env, "")?;
                    let resolver = crate::callbacks::content_resolver(env)?;
                    let c = env
                        .call_static_method(
                            "android/content/ClipData",
                            "newUri",
                            "(Landroid/content/ContentResolver;Ljava/lang/CharSequence;Landroid/net/Uri;)Landroid/content/ClipData;",
                            &[JValue::Object(&resolver), JValue::Object(&label), JValue::Object(&u)],
                        )?
                        .l()?;
                    clip = Some(c);
                }
                Some(c) => {
                    let item = env.new_object("android/content/ClipData$Item", "(Landroid/net/Uri;)V", &[JValue::Object(&u)])?;
                    env.call_method(c, "addItem", "(Landroid/content/ClipData$Item;)V", &[JValue::Object(&item)])?;
                }
            }
            if single {
                jx::put_extra_obj(env, &i, "android.intent.extra.STREAM", "Landroid/os/Parcelable;", &u)?;
            }
        }
        if !single {
            let k = jx::js(env, "android.intent.extra.STREAM")?;
            env.call_method(&i, "putParcelableArrayListExtra", "(Ljava/lang/String;Ljava/util/ArrayList;)Landroid/content/Intent;", &[JValue::Object(&k), JValue::Object(&list)])?;
        }
        if let Some(c) = clip {
            env.call_method(&i, "setClipData", "(Landroid/content/ClipData;)V", &[JValue::Object(&c)])?;
        }
        jx::add_flags(env, &i, jx::FLAG_GRANT_READ_URI_PERMISSION)?;
        let chooser = env
            .call_static_method(
                "android/content/Intent",
                "createChooser",
                "(Landroid/content/Intent;Ljava/lang/CharSequence;)Landroid/content/Intent;",
                &[JValue::Object(&i), JValue::Object(&JObject::null())],
            )?
            .l()?;
        let activity = Activity::all().into_iter().find(|a| a.is_resumed());
        let r = (|| -> rt::JResult<()> {
            match &activity {
                Some(a) => a.start_activity(env, &chooser),
                None => {
                    jx::add_flags(env, &chooser, jx::FLAG_ACTIVITY_NEW_TASK)?;
                    env.call_method(rt::context()?, "startActivity", "(Landroid/content/Intent;)V", &[JValue::Object(&chooser)])?;
                    Ok(())
                }
            }
        })();
        if r.is_err() {
            let too_large = rt::take_exception(env).is_some_and(|t| t.contains("TransactionTooLargeException"));
            let key = if too_large { "err_share_too_large" } else { "err_share_failed" };
            log::error!("failed to share {} songs", items.len());
            show_toast(Text::res(key).resolve(localizer));
            return Ok(false);
        }
        Ok(true)
    });
    r.unwrap_or(false)
}

/// Copies plain text (`ClipData.newPlainText("Exception Stack Trace", text)`).
pub fn copy_to_clipboard(text: &str) {
    let text = text.to_owned();
    run_on_main(move || {
        let _ = rt::with_env(|env| {
            let cm = rt::system_service(env, "clipboard")?;
            let label = jx::js(env, "Exception Stack Trace")?;
            let t = jx::js(env, &text)?;
            let clip = env
                .call_static_method(
                    "android/content/ClipData",
                    "newPlainText",
                    "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;",
                    &[JValue::Object(&label), JValue::Object(&t)],
                )?
                .l()?;
            env.call_method(&cm, "setPrimaryClip", "(Landroid/content/ClipData;)V", &[JValue::Object(&clip)])?;
            Ok(())
        });
    });
}

/// Opens the system equalizer for the audio session (started for a result, like the
/// original's launcher). Returns `false` if no app handles it.
pub fn open_equalizer(session: Option<i32>) -> bool {
    let go = move |env: &mut JNIEnv| -> bool {
        let Some(activity) = Activity::all().into_iter().find(|a| a.is_resumed()).or_else(host_activity) else { return false };
        let Ok(intent) = crate::audio::equalizer_intent(env, session.unwrap_or(0)) else { return false };
        let code = next_code();
        let ok = jx::try_java(env, "opening the equalizer", |env| activity.start_activity_for_result(env, &intent, code)).is_some();
        if ok {
            PENDING.with(|p| p.borrow_mut().insert(code, Pending::Ignore));
        }
        ok
    };
    if rt::is_main_thread() {
        rt::try_with_env(|env| Ok(go(env))).unwrap_or(false)
    } else {
        post_to_main(move || {
            let _ = rt::with_env(|env| Ok(go(env)));
        });
        true
    }
}
