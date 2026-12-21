//! The application object (`Auxio`) and the system side of the activities (`MainActivity`'s
//! launch intents, `LockscreenActivity`'s rules, the Tasker config activity).

use std::rc::Rc;

use coverture_core::runtime::{AppRuntime, LaunchAction};
use coverture_core::text::Text;
use jni::JNIEnv;
use jni::objects::{JObject, JValue};

use crate::components::{Activity, ActivityHooks, ActivityKind, ApplicationHooks};
use crate::rt::{self, JResult, LogErr};

use super::{jx, lockscreen, requests, res, service};

/// `Auxio.INTENT_KEY_SHORTCUT_SHUFFLE` (application-id based).
fn action_shortcut_shuffle() -> String {
    format!("{}.action.SHUFFLE_ALL", jx::package())
}
/// `MainActivity.KEY_INTENT_USED`.
fn key_intent_used() -> String {
    format!("{}.key.FILE_INTENT_USED", jx::package())
}
const SHORTCUT_SHUFFLE_ID: &str = "shortcut_shuffle";

pub(super) struct Application;

impl ApplicationHooks for Application {
    fn on_create(&self, env: &mut JNIEnv, _app: &JObject) {
        // Create the runtime early: the service, widget, media buttons and the cover provider
        // all need it without an activity.
        let Some(rt) = super::runtime() else { return };
        if let Err(e) = add_shuffle_shortcut(env, &rt) {
            rt::log_error(env, "adding the shuffle shortcut", &e);
        }
    }

    fn on_trim_memory(&self, _env: &mut JNIEnv, _app: &JObject, level: i32) {
        // TRIM_MEMORY_RUNNING_LOW and up, or the UI being hidden: drop decoded covers.
        if level >= 10
            && let Some(rt) = super::existing_runtime()
        {
            rt.images().clear();
        }
    }
}

/// `ShortcutManagerCompat.addDynamicShortcuts` (API 25+).
fn add_shuffle_shortcut(env: &mut JNIEnv, rt: &AppRuntime) -> JResult<()> {
    if rt::sdk_int() < 25 {
        return Ok(());
    }
    let ctx = rt::context()?;
    let id = jx::js(env, SHORTCUT_SHUFFLE_ID)?;
    let b = env.new_object("android/content/pm/ShortcutInfo$Builder", "(Landroid/content/Context;Ljava/lang/String;)V", &[JValue::Object(ctx), JValue::Object(&id)])?;
    let short = jx::js(env, &rt.resolve(&Text::res("lbl_shuffle_shortcut_short")))?;
    let long = jx::js(env, &rt.resolve(&Text::res("lbl_shuffle_shortcut_long")))?;
    env.call_method(&b, "setShortLabel", "(Ljava/lang/CharSequence;)Landroid/content/pm/ShortcutInfo$Builder;", &[JValue::Object(&short)])?;
    env.call_method(&b, "setLongLabel", "(Ljava/lang/CharSequence;)Landroid/content/pm/ShortcutInfo$Builder;", &[JValue::Object(&long)])?;
    let icon_id = res::drawable(env, "ic_shortcut_shuffle_24");
    let icon = env
        .call_static_method(
            "android/graphics/drawable/Icon",
            "createWithResource",
            "(Landroid/content/Context;I)Landroid/graphics/drawable/Icon;",
            &[JValue::Object(ctx), JValue::Int(icon_id)],
        )?
        .l()?;
    env.call_method(&b, "setIcon", "(Landroid/graphics/drawable/Icon;)Landroid/content/pm/ShortcutInfo$Builder;", &[JValue::Object(&icon)])?;
    let intent = jx::component_intent(env, jx::MAIN_ACTIVITY, Some(&action_shortcut_shuffle()))?;
    env.call_method(&b, "setIntent", "(Landroid/content/Intent;)Landroid/content/pm/ShortcutInfo$Builder;", &[JValue::Object(&intent)])?;
    let info = env.call_method(&b, "build", "()Landroid/content/pm/ShortcutInfo;", &[])?.l()?;
    let list = jx::array_list(env)?;
    jx::list_add(env, &list, &info)?;
    let sm = rt::system_service(env, "shortcut")?;
    jx::try_java(env, "addDynamicShortcuts", |env| {
        env.call_method(&sm, "addDynamicShortcuts", "(Ljava/util/List;)Z", &[JValue::Object(&list)])?;
        Ok(())
    });
    Ok(())
}

/// The `components` activity factory.
pub(super) fn create_activity_hooks(env: &mut JNIEnv, activity: &Activity) -> Option<Rc<dyn ActivityHooks>> {
    if activity.kind() == ActivityKind::TaskerConfig {
        return Some(Rc::new(TaskerConfig));
    }
    let rt = super::runtime()?;
    let ui = super::ui_host()?;
    match activity.kind() {
        ActivityKind::Main => {
            let inner = ui.main_activity(env, activity, &rt);
            Some(Rc::new(MainHooks { inner, rt, ui }))
        }
        ActivityKind::Lockscreen => Some(lockscreen::hooks(env, activity, &rt, &*ui)),
        ActivityKind::TaskerConfig => None,
    }
}

// --- MainActivity ---

struct MainHooks {
    inner: Rc<dyn ActivityHooks>,
    rt: AppRuntime,
    ui: Rc<dyn super::UiHost>,
}

impl MainHooks {
    /// `MainActivity.startIntentAction`: `None` if there is no action to perform, `Some(None)`
    /// if the intent was already used, `Some(Some(action))` to perform.
    fn intent_action(&self, env: &mut JNIEnv, intent: &JObject) -> Option<Option<LaunchAction>> {
        if intent.is_null() {
            log::debug!("no intent to handle");
            return None;
        }
        let used_key = key_intent_used();
        if jx::bool_extra(env, intent, &used_key, false).unwrap_or(false) {
            // onResume can run many times; don't replace the original action with a restore.
            log::debug!("already used this intent");
            return Some(None);
        }
        jx::put_extra_bool(env, intent, &used_key, true).log_err(env, "marking the intent used");
        let action = jx::action(env, intent).ok().flatten();
        let launch = match action.as_deref() {
            Some("android.intent.action.VIEW") => LaunchAction::Open(jx::data_string(env, intent).ok().flatten()?),
            Some(a) if a == action_shortcut_shuffle() || a == coverture_core::vm::auto::actions::SHORTCUT_SHUFFLE => LaunchAction::ShuffleAll,
            other => {
                log::debug!("unexpected intent {other:?}");
                return None;
            }
        };
        log::debug!("translated intent to {launch:?}");
        Some(Some(launch))
    }

    fn launch(&self, env: &mut JNIEnv, activity: &Activity, action: LaunchAction) {
        self.rt.launch(action.clone());
        self.ui.on_launch(env, activity, &action);
    }
}

impl ActivityHooks for MainHooks {
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, saved: &JObject) {
        self.inner.on_create(env, activity, saved);
    }
    fn on_start(&self, env: &mut JNIEnv, activity: &Activity) {
        self.inner.on_start(env, activity);
    }
    fn on_resume(&self, env: &mut JNIEnv, activity: &Activity) {
        self.inner.on_resume(env, activity);
        // startService(ACTION_START, START_ID_ACTIVITY)
        jx::try_java(env, "starting the service", |env| {
            let i = jx::component_intent(env, jx::SERVICE, Some(&service::action_start()))?;
            jx::put_extra_int(env, &i, &service::key_start_id(), service::START_ID_ACTIVITY)?;
            env.call_method(activity.obj(), "startService", "(Landroid/content/Intent;)Landroid/content/ComponentName;", &[JValue::Object(&i)])?;
            Ok(())
        });
        let intent = activity.intent(env).unwrap_or(JObject::null());
        match self.intent_action(env, &intent) {
            Some(Some(action)) => self.launch(env, activity, action),
            Some(None) => {}
            // No intent action: restore the previously saved state.
            None => self.launch(env, activity, LaunchAction::None),
        }
    }
    fn on_pause(&self, env: &mut JNIEnv, activity: &Activity) {
        self.inner.on_pause(env, activity);
    }
    fn on_stop(&self, env: &mut JNIEnv, activity: &Activity) {
        self.inner.on_stop(env, activity);
    }
    fn on_destroy(&self, env: &mut JNIEnv, activity: &Activity) {
        if activity.is_finishing(env) {
            requests::cancel_all();
        }
        self.inner.on_destroy(env, activity);
    }
    fn on_new_intent(&self, env: &mut JNIEnv, activity: &Activity, intent: &JObject) {
        // Nothing to launch here: the intent is the activity's current one by now, and onResume,
        // which always follows, acts on it. Marking it used here would make onResume skip
        // restoring the queue when Android had closed the app and it is opened from its icon.
        self.inner.on_new_intent(env, activity, intent);
    }
    fn on_activity_result(&self, env: &mut JNIEnv, activity: &Activity, code: i32, result: i32, data: &JObject) {
        if !requests::on_activity_result(env, code, result, data) {
            self.inner.on_activity_result(env, activity, code, result, data);
        }
    }
    fn on_request_permissions_result(&self, env: &mut JNIEnv, activity: &Activity, code: i32, perms: &[String], grants: &[i32]) {
        if !requests::on_permissions_result(env, code, grants) {
            self.inner.on_request_permissions_result(env, activity, code, perms, grants);
        }
    }
    fn on_configuration_changed(&self, env: &mut JNIEnv, activity: &Activity, config: &JObject) {
        self.inner.on_configuration_changed(env, activity, config);
    }
    fn on_window_focus_changed(&self, env: &mut JNIEnv, activity: &Activity, has_focus: bool) {
        self.inner.on_window_focus_changed(env, activity, has_focus);
    }
    fn on_save_instance_state(&self, env: &mut JNIEnv, activity: &Activity, out: &JObject) {
        self.inner.on_save_instance_state(env, activity, out);
    }
    fn on_user_leave_hint(&self, env: &mut JNIEnv, activity: &Activity) {
        self.inner.on_user_leave_hint(env, activity);
    }
    fn on_back_pressed(&self, env: &mut JNIEnv, activity: &Activity) -> bool {
        self.inner.on_back_pressed(env, activity)
    }
}

// --- Tasker ---

/// `ActivityConfigStartAction`: no configuration, just return the plugin result.
struct TaskerConfig;

impl ActivityHooks for TaskerConfig {
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, _saved: &JObject) {
        let r = (|| -> JResult<()> {
            let blurb = super::runtime()
                .map(|rt| rt.resolve(&Text::res("lng_tasker_start")))
                .unwrap_or_else(|| "Starts playback".into());
            let result = super::tasker::config_result(env, &blurb)?;
            env.call_method(activity.obj(), "setResult", "(ILandroid/content/Intent;)V", &[JValue::Int(-1 /* RESULT_OK */), JValue::Object(&result)])?;
            activity.finish(env)
        })();
        r.log_err(env, "finishing the Tasker config activity");
    }
}
