//! Routing of the manifest components' lifecycle into Rust.
//!
//! The generated component classes (see `crates/stubs/src/components.rs`) call the natives at
//! the bottom of this file. They dispatch to hooks the application registers **once**, from its
//! init function (see [`crate::android_main!`]), with [`set_components`]:
//!
//! ```ignore
//! fn init() {
//!     coverture_android::components::set_components(Components {
//!         activity: Some(Box::new(|env, activity| match activity.kind() {
//!             ActivityKind::Main => Some(Rc::new(MainActivityHooks::new()) as Rc<dyn ActivityHooks>),
//!             _ => None,
//!         })),
//!         ..Default::default()
//!     });
//! }
//! coverture_android::android_main!(init);
//! ```
//!
//! Every hook has a safe default (do nothing / the framework's behaviour), so unregistered
//! components and unimplemented hooks never crash. All hooks run on the main thread except
//! [`ProviderHooks`] (binder threads too).
//!
//! Before any hook runs, the runtime records the application context
//! ([`crate::rt::app_context`]) and, on the main thread, installs the Slint platform.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use jni::JNIEnv;
use jni::objects::{GlobalRef, JIntArray, JObject, JObjectArray, JValue};
use jni::sys::{jboolean, jint, jobject};

use crate::rt::{self, JResult, guard};

// ---------------------------------------------------------------------------------------------
// Hook traits
// ---------------------------------------------------------------------------------------------

/// `org.oxycblt.auxio.Auxio` (the `Application`). Main thread.
#[allow(unused_variables)]
pub trait ApplicationHooks {
    /// `Application.onCreate` (after every `ContentProvider.onCreate`).
    fn on_create(&self, env: &mut JNIEnv, app: &JObject) {}
    /// `Application.onTrimMemory(level)`.
    fn on_trim_memory(&self, env: &mut JNIEnv, app: &JObject, level: i32) {}
}

/// Which activity class an [`Activity`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActivityKind {
    /// `org.oxycblt.auxio.MainActivity`.
    Main,
    /// `org.oxycblt.auxio.playback.lockscreen.LockscreenActivity`.
    Lockscreen,
    /// `org.oxycblt.auxio.tasker.ActivityConfigStartAction`.
    TaskerConfig,
}

/// One activity's lifecycle. One instance per Java activity object (created by the factory in
/// `Components::activity` during `onCreate`); main thread only, so it may hold `Rc`s and Slint
/// components. Use interior mutability: hooks can be re-entered (e.g. a hook that calls into
/// the framework, which synchronously calls another hook).
#[allow(unused_variables)]
pub trait ActivityHooks {
    /// `onCreate(savedInstanceState)` (`saved_state` may be null). Typically creates/reuses a
    /// Slint component and calls [`crate::ui::set_content`].
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, saved_state: &JObject) {}
    fn on_start(&self, env: &mut JNIEnv, activity: &Activity) {}
    fn on_resume(&self, env: &mut JNIEnv, activity: &Activity) {}
    fn on_pause(&self, env: &mut JNIEnv, activity: &Activity) {}
    fn on_stop(&self, env: &mut JNIEnv, activity: &Activity) {}
    /// `onDestroy`. [`Activity::is_changing_configurations`] tells a rotation/theme change
    /// (a new instance follows immediately) from a real finish. The hosted Slint window is
    /// detached automatically afterwards.
    fn on_destroy(&self, env: &mut JNIEnv, activity: &Activity) {}
    /// `onNewIntent(intent)` (singleTask relaunch).
    fn on_new_intent(&self, env: &mut JNIEnv, activity: &Activity, intent: &JObject) {}
    /// `onActivityResult(requestCode, resultCode, data)` (`data` may be null).
    fn on_activity_result(&self, env: &mut JNIEnv, activity: &Activity, request_code: i32, result_code: i32, data: &JObject) {}
    /// `onRequestPermissionsResult`; `grants[i]` is `0` (granted) or `-1` (denied).
    fn on_request_permissions_result(
        &self,
        env: &mut JNIEnv,
        activity: &Activity,
        request_code: i32,
        permissions: &[String],
        grants: &[i32],
    ) {
    }
    /// `onConfigurationChanged` (only for changes declared in the manifest's `configChanges`;
    /// other changes recreate the activity). The UI's scale factor, color scheme and font size
    /// are updated automatically before this is called.
    fn on_configuration_changed(&self, env: &mut JNIEnv, activity: &Activity, config: &JObject) {}
    fn on_window_focus_changed(&self, env: &mut JNIEnv, activity: &Activity, has_focus: bool) {}
    /// `onSaveInstanceState(outState)` (after the framework saved its state into the bundle).
    fn on_save_instance_state(&self, env: &mut JNIEnv, activity: &Activity, out_state: &JObject) {}
    /// `onUserLeaveHint` (the user is leaving through home / recents, not a dialog or call).
    fn on_user_leave_hint(&self, env: &mut JNIEnv, activity: &Activity) {}
    /// Back button / gesture. Return `true` if handled; `false` (default) runs the framework
    /// behaviour (`Activity.onBackPressed`: finish or move the task back).
    fn on_back_pressed(&self, env: &mut JNIEnv, activity: &Activity) -> bool {
        false
    }
}

/// `org.oxycblt.auxio.AuxioService` (`MediaBrowserService`). One instance per service
/// lifetime (created before `onCreate`, dropped after `onDestroy`). Main thread.
#[allow(unused_variables)]
pub trait ServiceHooks {
    fn on_create(&self, env: &mut JNIEnv, service: &JObject) {}
    fn on_destroy(&self, env: &mut JNIEnv, service: &JObject) {}
    fn on_task_removed(&self, env: &mut JNIEnv, service: &JObject, root_intent: &JObject) {}
    /// `onStartCommand`. `None` (default) runs `Service.onStartCommand` (returns
    /// `START_STICKY`); otherwise the returned `START_*` constant.
    fn on_start_command(&self, env: &mut JNIEnv, service: &JObject, intent: &JObject, flags: i32, start_id: i32) -> Option<i32> {
        None
    }
    /// `onGetRoot`: return a `MediaBrowserService.BrowserRoot`, or null (default) to refuse.
    fn on_get_root<'l>(
        &self,
        env: &mut JNIEnv<'l>,
        service: &JObject<'l>,
        client_package: &str,
        client_uid: i32,
        root_hints: &JObject<'l>,
    ) -> JResult<JObject<'l>> {
        Ok(JObject::null())
    }
    /// `onLoadChildren(parentId, result)`. Return `true` if you called `result.sendResult(...)`
    /// or `result.detach()`; `false` (default) sends a null result.
    fn on_load_children(&self, env: &mut JNIEnv, service: &JObject, parent_id: &str, result: &JObject) -> bool {
        false
    }
    /// `onLoadItem(itemId, result)`. Return `true` if handled; `false` runs the framework
    /// default ("not implemented").
    fn on_load_item(&self, env: &mut JNIEnv, service: &JObject, item_id: &str, result: &JObject) -> bool {
        false
    }
    /// `onBind(intent)`, after `MediaBrowserService.onBind` produced the binder (a media browser
    /// or the system connecting).
    fn on_bind(&self, env: &mut JNIEnv, service: &JObject, intent: &JObject) {}
}

/// `org.oxycblt.auxio.image.CoverProvider`. Called on the main thread (`on_create`) and on
/// binder threads (everything else), hence `Send + Sync`.
#[allow(unused_variables)]
pub trait ProviderHooks: Send + Sync {
    /// `onCreate` (before `Application.onCreate`). Default `true`.
    fn on_create(&self, env: &mut JNIEnv, provider: &JObject) -> bool {
        true
    }
    fn query<'l>(
        &self,
        env: &mut JNIEnv<'l>,
        provider: &JObject<'l>,
        uri: &JObject<'l>,
        projection: &JObject<'l>,
        selection: &JObject<'l>,
        selection_args: &JObject<'l>,
        sort_order: &JObject<'l>,
    ) -> JResult<JObject<'l>> {
        Ok(JObject::null())
    }
    fn get_type<'l>(&self, env: &mut JNIEnv<'l>, provider: &JObject<'l>, uri: &JObject<'l>) -> JResult<JObject<'l>> {
        Ok(JObject::null())
    }
    /// `openFile(uri, mode)`. `Ok(None)` (default) runs `ContentProvider.openFile`, which throws
    /// `FileNotFoundException`. To fail with your own exception, `env.throw_new(...)` and
    /// return `Ok(Some(JObject::null()))`.
    fn open_file<'l>(
        &self,
        env: &mut JNIEnv<'l>,
        provider: &JObject<'l>,
        uri: &JObject<'l>,
        mode: &str,
    ) -> JResult<Option<JObject<'l>>> {
        Ok(None)
    }
}

/// A manifest `BroadcastReceiver` (`MediaButtonReceiver`). Main thread.
#[allow(unused_variables)]
pub trait ReceiverHooks: Send + Sync {
    fn on_receive(&self, env: &mut JNIEnv, context: &JObject, intent: &JObject) {}
}

/// `org.oxycblt.auxio.widgets.WidgetProvider`. Main thread.
#[allow(unused_variables)]
pub trait WidgetHooks: Send + Sync {
    fn on_update(&self, env: &mut JNIEnv, context: &JObject, manager: &JObject, widget_ids: &[i32]) {}
    fn on_options_changed(&self, env: &mut JNIEnv, context: &JObject, manager: &JObject, widget_id: i32, options: &JObject) {}
    /// Every broadcast, after `AppWidgetProvider.onReceive` dispatched the standard ones.
    fn on_receive(&self, env: &mut JNIEnv, context: &JObject, intent: &JObject) {}
}

/// Factories and hooks for every component; register with [`set_components`].
#[derive(Default)]
#[allow(clippy::type_complexity)]
pub struct Components {
    /// Called once on the main thread, before `Application.onCreate`.
    pub application: Option<Box<dyn Fn() -> Rc<dyn ApplicationHooks> + Send + Sync>>,
    /// Called during each activity's `onCreate`; `None` = no hooks (all defaults).
    pub activity: Option<Box<dyn Fn(&mut JNIEnv, &Activity) -> Option<Rc<dyn ActivityHooks>> + Send + Sync>>,
    /// Called before each `AuxioService.onCreate`.
    pub service: Option<Box<dyn Fn() -> Rc<dyn ServiceHooks> + Send + Sync>>,
    pub cover_provider: Option<Arc<dyn ProviderHooks>>,
    pub media_button_receiver: Option<Arc<dyn ReceiverHooks>>,
    pub widget: Option<Arc<dyn WidgetHooks>>,
}

static COMPONENTS: OnceLock<Components> = OnceLock::new();

/// Registers the component hooks. Call once, from the init function given to
/// [`crate::android_main!`] (it runs in `JNI_OnLoad`, before any component callback). Later
/// calls are ignored (logged).
pub fn set_components(components: Components) {
    if COMPONENTS.set(components).is_err() {
        log::warn!("set_components called more than once; ignored");
    }
}

fn components() -> Option<&'static Components> {
    COMPONENTS.get()
}

// ---------------------------------------------------------------------------------------------
// Activity
// ---------------------------------------------------------------------------------------------

struct ActivityInner {
    id: i64,
    kind: ActivityKind,
    obj: GlobalRef,
    hooks: RefCell<Option<Rc<dyn ActivityHooks>>>,
    back_callback: RefCell<Option<GlobalRef>>,
    intercept_back: Cell<bool>,
    resumed: Cell<bool>,
    started: Cell<bool>,
}

/// A live activity (cheap to clone; main thread only).
///
/// For any framework call not wrapped here, use [`obj`](Self::obj) with `env.call_method`.
#[derive(Clone)]
pub struct Activity(Rc<ActivityInner>);

impl std::fmt::Debug for Activity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Activity({:?}#{})", self.0.kind, self.0.id)
    }
}

impl PartialEq for Activity {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}

thread_local! {
    static ACTIVITIES: RefCell<Vec<Activity>> = const { RefCell::new(Vec::new()) };
}

impl Activity {
    /// A process-unique id of this activity instance.
    pub fn id(&self) -> i64 {
        self.0.id
    }

    pub fn kind(&self) -> ActivityKind {
        self.0.kind
    }

    /// The `android.app.Activity` object.
    pub fn obj(&self) -> &JObject<'static> {
        self.0.obj.as_obj()
    }

    /// A global reference to the activity object.
    pub fn global(&self) -> &GlobalRef {
        &self.0.obj
    }

    /// Whether the activity is between `onResume` and `onPause`.
    pub fn is_resumed(&self) -> bool {
        self.0.resumed.get()
    }

    /// Whether the activity is between `onStart` and `onStop` (visible).
    pub fn is_started(&self) -> bool {
        self.0.started.get()
    }

    /// The hooks object of this activity, if any.
    pub fn hooks(&self) -> Option<Rc<dyn ActivityHooks>> {
        self.0.hooks.borrow().clone()
    }

    /// All live activities.
    pub fn all() -> Vec<Activity> {
        ACTIVITIES.with(|a| a.borrow().clone())
    }

    /// The live activity of `kind` created last, if any.
    pub fn find(kind: ActivityKind) -> Option<Activity> {
        ACTIVITIES.with(|a| a.borrow().iter().rev().find(|x| x.kind() == kind).cloned())
    }

    pub(crate) fn by_id(id: i64) -> Option<Activity> {
        ACTIVITIES.with(|a| a.borrow().iter().find(|x| x.id() == id).cloned())
    }

    fn lookup(env: &mut JNIEnv, obj: &JObject) -> Option<Activity> {
        let list = ACTIVITIES.with(|a| a.borrow().clone());
        list.into_iter().find(|a| env.is_same_object(a.obj(), obj).unwrap_or(false))
    }

    /// `Activity.finish()`.
    pub fn finish(&self, env: &mut JNIEnv) -> JResult<()> {
        env.call_method(self.obj(), "finish", "()V", &[])?;
        Ok(())
    }

    /// `Activity.getIntent()`.
    pub fn intent<'l>(&self, env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
        env.call_method(self.obj(), "getIntent", "()Landroid/content/Intent;", &[])?.l()
    }

    /// `Activity.isChangingConfigurations()` (true in `on_destroy` during a rotation etc.).
    pub fn is_changing_configurations(&self, env: &mut JNIEnv) -> bool {
        env.call_method(self.obj(), "isChangingConfigurations", "()Z", &[]).and_then(|v| v.z()).unwrap_or(false)
    }

    /// `Activity.isFinishing()`.
    pub fn is_finishing(&self, env: &mut JNIEnv) -> bool {
        env.call_method(self.obj(), "isFinishing", "()Z", &[]).and_then(|v| v.z()).unwrap_or(false)
    }

    /// `Activity.requestPermissions(permissions, requestCode)`; the result arrives in
    /// [`ActivityHooks::on_request_permissions_result`].
    pub fn request_permissions(&self, env: &mut JNIEnv, permissions: &[&str], request_code: i32) -> JResult<()> {
        let arr = rt::new_string_array(env, permissions)?;
        env.call_method(self.obj(), "requestPermissions", "([Ljava/lang/String;I)V", &[JValue::Object(&arr), JValue::Int(request_code)])?;
        Ok(())
    }

    /// `Context.checkSelfPermission(permission) == PERMISSION_GRANTED`.
    pub fn has_permission(&self, env: &mut JNIEnv, permission: &str) -> bool {
        (|| -> JResult<bool> {
            let p = env.new_string(permission)?;
            Ok(env.call_method(self.obj(), "checkSelfPermission", "(Ljava/lang/String;)I", &[JValue::Object(&p)])?.i()? == 0)
        })()
        .unwrap_or(false)
    }

    /// `Activity.startActivityForResult(intent, requestCode)`; the result arrives in
    /// [`ActivityHooks::on_activity_result`].
    pub fn start_activity_for_result(&self, env: &mut JNIEnv, intent: &JObject, request_code: i32) -> JResult<()> {
        env.call_method(
            self.obj(),
            "startActivityForResult",
            "(Landroid/content/Intent;I)V",
            &[JValue::Object(intent), JValue::Int(request_code)],
        )?;
        Ok(())
    }

    /// `Activity.startActivity(intent)`.
    pub fn start_activity(&self, env: &mut JNIEnv, intent: &JObject) -> JResult<()> {
        env.call_method(self.obj(), "startActivity", "(Landroid/content/Intent;)V", &[JValue::Object(intent)])?;
        Ok(())
    }

    /// Whether back presses go to [`ActivityHooks::on_back_pressed`] (default `true`). On API
    /// 33+ this registers/unregisters an `OnBackInvokedCallback`; turning it off when the UI
    /// has nothing to go back to lets the system play its predictive "back to home" animation.
    pub fn set_back_interception(&self, env: &mut JNIEnv, enabled: bool) {
        self.0.intercept_back.set(enabled);
        if rt::sdk_int() >= 33 {
            let r = if enabled { self.register_back_callback(env) } else { self.unregister_back_callback(env) };
            if let Err(e) = r {
                rt::log_error(env, "set_back_interception", &e);
            }
        }
    }

    /// Runs the framework's back behaviour (`Activity.onBackPressed`, non-virtually).
    pub fn system_back(&self, env: &mut JNIEnv) -> JResult<()> {
        rt::call_super(env, self.obj(), "android/app/Activity", "onBackPressed", "()V", &[])?;
        Ok(())
    }

    fn register_back_callback(&self, env: &mut JNIEnv) -> JResult<()> {
        if self.0.back_callback.borrow().is_some() {
            return Ok(());
        }
        let cb = rt::new_object(env, "org/oxycblt/auxio/rust/NativeOnBackInvokedCallback", "(J)V", &[JValue::Long(self.id())])?;
        let dispatcher =
            env.call_method(self.obj(), "getOnBackInvokedDispatcher", "()Landroid/window/OnBackInvokedDispatcher;", &[])?.l()?;
        env.call_method(
            &dispatcher,
            "registerOnBackInvokedCallback",
            "(ILandroid/window/OnBackInvokedCallback;)V",
            &[JValue::Int(0 /* PRIORITY_DEFAULT */), JValue::Object(&cb)],
        )?;
        *self.0.back_callback.borrow_mut() = Some(env.new_global_ref(cb)?);
        Ok(())
    }

    fn unregister_back_callback(&self, env: &mut JNIEnv) -> JResult<()> {
        let Some(cb) = self.0.back_callback.borrow_mut().take() else { return Ok(()) };
        let dispatcher =
            env.call_method(self.obj(), "getOnBackInvokedDispatcher", "()Landroid/window/OnBackInvokedDispatcher;", &[])?.l()?;
        env.call_method(
            &dispatcher,
            "unregisterOnBackInvokedCallback",
            "(Landroid/window/OnBackInvokedCallback;)V",
            &[JValue::Object(cb.as_obj())],
        )?;
        Ok(())
    }

    fn back(&self, env: &mut JNIEnv) {
        let handled = match self.hooks() {
            Some(h) => h.on_back_pressed(env, self),
            None => false,
        };
        crate::ui::after_callback();
        if !handled {
            if let Err(e) = self.system_back(env) {
                rt::log_error(env, "Activity.onBackPressed", &e);
            }
        }
    }
}

fn activity_create(env: &mut JNIEnv, this: &JObject, kind: ActivityKind, saved: &JObject) -> JResult<()> {
    rt::remember_context(env, this);
    crate::ui::ensure_platform();
    let activity = Activity(Rc::new(ActivityInner {
        id: rt::handles::next_handle(),
        kind,
        obj: env.new_global_ref(this)?,
        hooks: RefCell::new(None),
        back_callback: RefCell::new(None),
        intercept_back: Cell::new(true),
        resumed: Cell::new(false),
        started: Cell::new(false),
    }));
    ACTIVITIES.with(|a| a.borrow_mut().push(activity.clone()));
    log::debug!("{activity:?} onCreate");
    crate::ui::activity_created(env, &activity);
    if rt::sdk_int() >= 33 {
        activity.register_back_callback(env).log_err_ok(env, "registering the back callback");
    }
    let hooks = components().and_then(|c| c.activity.as_ref()).and_then(|f| f(env, &activity));
    *activity.0.hooks.borrow_mut() = hooks.clone();
    if let Some(h) = hooks {
        h.on_create(env, &activity, saved);
    }
    crate::ui::after_callback();
    Ok(())
}

trait LogErrOk {
    fn log_err_ok(self, env: &mut JNIEnv, what: &str);
}

impl LogErrOk for JResult<()> {
    fn log_err_ok(self, env: &mut JNIEnv, what: &str) {
        if let Err(e) = self {
            rt::log_error(env, what, &e);
        }
    }
}

fn with_activity(env: &mut JNIEnv, this: &JObject, what: &str, f: impl FnOnce(&mut JNIEnv, &Activity, Option<Rc<dyn ActivityHooks>>)) {
    match Activity::lookup(env, this) {
        Some(a) => {
            let hooks = a.hooks();
            f(env, &a, hooks);
            crate::ui::after_callback();
        }
        None => log::warn!("{what}: unknown activity"),
    }
}

fn activity_destroy(env: &mut JNIEnv, this: &JObject) {
    with_activity(env, this, "onDestroy", |env, a, hooks| {
        log::debug!("{a:?} onDestroy");
        if let Some(h) = hooks {
            h.on_destroy(env, a);
        }
        crate::ui::activity_destroyed(env, a);
        let _ = a.unregister_back_callback(env).map_err(|e| rt::log_error(env, "unregistering the back callback", &e));
        *a.0.hooks.borrow_mut() = None;
        ACTIVITIES.with(|list| list.borrow_mut().retain(|x| x.id() != a.id()));
    });
}

macro_rules! activity_natives {
    ($kind:expr, $prefix:literal) => {
        paste_natives!($kind, $prefix);
    };
}

/// Generates the 14 natives of one activity class.
macro_rules! paste_natives {
    ($kind:expr, $prefix:literal) => {
        const _: () = {
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnCreate"))]
            extern "system" fn on_create<'l>(mut env: JNIEnv<'l>, this: JObject<'l>, saved: JObject<'l>) {
                guard(&mut env, "Activity.onCreate", (), |env| activity_create(env, &this, $kind, &saved))
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnStart"))]
            extern "system" fn on_start<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
                guard(&mut env, "Activity.onStart", (), |env| {
                    with_activity(env, &this, "onStart", |env, a, h| {
                        a.0.started.set(true);
                        crate::ui::activity_visibility_changed(env, a);
                        if let Some(h) = h {
                            h.on_start(env, a)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnResume"))]
            extern "system" fn on_resume<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
                guard(&mut env, "Activity.onResume", (), |env| {
                    with_activity(env, &this, "onResume", |env, a, h| {
                        a.0.resumed.set(true);
                        if let Some(h) = h {
                            h.on_resume(env, a)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnPause"))]
            extern "system" fn on_pause<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
                guard(&mut env, "Activity.onPause", (), |env| {
                    with_activity(env, &this, "onPause", |env, a, h| {
                        a.0.resumed.set(false);
                        if let Some(h) = h {
                            h.on_pause(env, a)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnStop"))]
            extern "system" fn on_stop<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
                guard(&mut env, "Activity.onStop", (), |env| {
                    with_activity(env, &this, "onStop", |env, a, h| {
                        a.0.started.set(false);
                        crate::ui::activity_visibility_changed(env, a);
                        if let Some(h) = h {
                            h.on_stop(env, a)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnDestroy"))]
            extern "system" fn on_destroy<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
                guard(&mut env, "Activity.onDestroy", (), |env| {
                    activity_destroy(env, &this);
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnNewIntent"))]
            extern "system" fn on_new_intent<'l>(mut env: JNIEnv<'l>, this: JObject<'l>, intent: JObject<'l>) {
                guard(&mut env, "Activity.onNewIntent", (), |env| {
                    // Like the original, make getIntent() return the new intent.
                    env.call_method(&this, "setIntent", "(Landroid/content/Intent;)V", &[JValue::Object(&intent)])?;
                    with_activity(env, &this, "onNewIntent", |env, a, h| {
                        if let Some(h) = h {
                            h.on_new_intent(env, a, &intent)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnActivityResult"))]
            extern "system" fn on_activity_result<'l>(
                mut env: JNIEnv<'l>,
                this: JObject<'l>,
                request: jint,
                result: jint,
                data: JObject<'l>,
            ) {
                guard(&mut env, "Activity.onActivityResult", (), |env| {
                    with_activity(env, &this, "onActivityResult", |env, a, h| {
                        if let Some(h) = h {
                            h.on_activity_result(env, a, request, result, &data)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnRequestPermissionsResult"))]
            extern "system" fn on_request_permissions_result<'l>(
                mut env: JNIEnv<'l>,
                this: JObject<'l>,
                request: jint,
                permissions: JObjectArray<'l>,
                grants: JIntArray<'l>,
            ) {
                guard(&mut env, "Activity.onRequestPermissionsResult", (), |env| {
                    let permissions = rt::string_array(env, &permissions)?;
                    let grants = rt::int_array(env, &grants)?;
                    with_activity(env, &this, "onRequestPermissionsResult", |env, a, h| {
                        if let Some(h) = h {
                            h.on_request_permissions_result(env, a, request, &permissions, &grants)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnConfigurationChanged"))]
            extern "system" fn on_configuration_changed<'l>(mut env: JNIEnv<'l>, this: JObject<'l>, config: JObject<'l>) {
                guard(&mut env, "Activity.onConfigurationChanged", (), |env| {
                    with_activity(env, &this, "onConfigurationChanged", |env, a, h| {
                        crate::ui::configuration_changed(env, a);
                        if let Some(h) = h {
                            h.on_configuration_changed(env, a, &config)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnWindowFocusChanged"))]
            extern "system" fn on_window_focus_changed<'l>(mut env: JNIEnv<'l>, this: JObject<'l>, focus: jboolean) {
                guard(&mut env, "Activity.onWindowFocusChanged", (), |env| {
                    with_activity(env, &this, "onWindowFocusChanged", |env, a, h| {
                        crate::ui::window_focus_changed(a, focus != 0);
                        if let Some(h) = h {
                            h.on_window_focus_changed(env, a, focus != 0)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnSaveInstanceState"))]
            extern "system" fn on_save_instance_state<'l>(mut env: JNIEnv<'l>, this: JObject<'l>, out: JObject<'l>) {
                guard(&mut env, "Activity.onSaveInstanceState", (), |env| {
                    with_activity(env, &this, "onSaveInstanceState", |env, a, h| {
                        if let Some(h) = h {
                            h.on_save_instance_state(env, a, &out)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_nativeOnUserLeaveHint"))]
            extern "system" fn on_user_leave_hint<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
                guard(&mut env, "Activity.onUserLeaveHint", (), |env| {
                    with_activity(env, &this, "onUserLeaveHint", |env, a, h| {
                        if let Some(h) = h {
                            h.on_user_leave_hint(env, a)
                        }
                    });
                    Ok(())
                })
            }
            #[unsafe(export_name = concat!("Java_", $prefix, "_onBackPressed"))]
            extern "system" fn on_back_pressed<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
                guard(&mut env, "Activity.onBackPressed", (), |env| {
                    match Activity::lookup(env, &this) {
                        Some(a) => a.back(env),
                        None => {
                            rt::call_super(env, &this, "android/app/Activity", "onBackPressed", "()V", &[])?;
                        }
                    }
                    Ok(())
                })
            }
        };
    };
}

activity_natives!(ActivityKind::Main, "org_oxycblt_auxio_MainActivity");
activity_natives!(ActivityKind::Lockscreen, "org_oxycblt_auxio_playback_lockscreen_LockscreenActivity");
activity_natives!(ActivityKind::TaskerConfig, "org_oxycblt_auxio_tasker_ActivityConfigStartAction");

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeOnBackInvokedCallback_onBackInvoked<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
    guard(&mut env, "OnBackInvokedCallback.onBackInvoked", (), |env| {
        let id = rt::handles::handle_of(env, &this)?;
        if let Some(a) = Activity::by_id(id) {
            a.back(env);
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------------------------
// Application
// ---------------------------------------------------------------------------------------------

thread_local! {
    static APPLICATION: RefCell<Option<Rc<dyn ApplicationHooks>>> = const { RefCell::new(None) };
    static SERVICE: RefCell<Option<Rc<dyn ServiceHooks>>> = const { RefCell::new(None) };
}

fn application_hooks() -> Option<Rc<dyn ApplicationHooks>> {
    APPLICATION.with(|a| a.borrow().clone())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_Auxio_nativeOnCreate<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
    guard(&mut env, "Auxio.onCreate", (), |env| {
        rt::remember_context(env, &this);
        crate::ui::ensure_platform();
        let hooks = components().and_then(|c| c.application.as_ref()).map(|f| f());
        APPLICATION.with(|a| *a.borrow_mut() = hooks.clone());
        if let Some(h) = hooks {
            h.on_create(env, &this);
        }
        crate::ui::after_callback();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_Auxio_nativeOnTrimMemory<'l>(mut env: JNIEnv<'l>, this: JObject<'l>, level: jint) {
    guard(&mut env, "Auxio.onTrimMemory", (), |env| {
        crate::ui::trim_memory(level);
        if let Some(h) = application_hooks() {
            h.on_trim_memory(env, &this, level);
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------------------------

const SERVICE_CLASS: &str = "android/service/media/MediaBrowserService";

fn service_hooks() -> Option<Rc<dyn ServiceHooks>> {
    SERVICE.with(|s| s.borrow().clone())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_AuxioService_nativeOnCreate<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
    guard(&mut env, "AuxioService.onCreate", (), |env| {
        rt::remember_context(env, &this);
        let hooks = components().and_then(|c| c.service.as_ref()).map(|f| f());
        SERVICE.with(|s| *s.borrow_mut() = hooks.clone());
        if let Some(h) = hooks {
            h.on_create(env, &this);
        }
        crate::ui::after_callback();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_AuxioService_nativeOnDestroy<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) {
    guard(&mut env, "AuxioService.onDestroy", (), |env| {
        if let Some(h) = service_hooks() {
            h.on_destroy(env, &this);
        }
        SERVICE.with(|s| *s.borrow_mut() = None);
        crate::ui::after_callback();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_AuxioService_nativeOnTaskRemoved<'l>(mut env: JNIEnv<'l>, this: JObject<'l>, intent: JObject<'l>) {
    guard(&mut env, "AuxioService.onTaskRemoved", (), |env| {
        if let Some(h) = service_hooks() {
            h.on_task_removed(env, &this, &intent);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_AuxioService_onStartCommand<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    intent: JObject<'l>,
    flags: jint,
    start_id: jint,
) -> jint {
    guard(&mut env, "AuxioService.onStartCommand", 2 /* START_NOT_STICKY */, |env| {
        if let Some(r) = service_hooks().and_then(|h| h.on_start_command(env, &this, &intent, flags, start_id)) {
            return Ok(r);
        }
        rt::call_super(
            env,
            &this,
            "android/app/Service",
            "onStartCommand",
            "(Landroid/content/Intent;II)I",
            &[JValue::Object(&intent), JValue::Int(flags), JValue::Int(start_id)],
        )?
        .i()
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_AuxioService_onGetRoot<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    package: JObject<'l>,
    uid: jint,
    hints: JObject<'l>,
) -> jobject {
    guard(&mut env, "AuxioService.onGetRoot", std::ptr::null_mut(), |env| {
        let Some(h) = service_hooks() else { return Ok(std::ptr::null_mut()) };
        let package = rt::jstring(env, &package)?;
        Ok(h.on_get_root(env, &this, &package, uid, &hints)?.into_raw())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_AuxioService_onLoadChildren<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    parent_id: JObject<'l>,
    result: JObject<'l>,
) {
    guard(&mut env, "AuxioService.onLoadChildren", (), |env| {
        let parent = rt::jstring(env, &parent_id)?;
        let handled = service_hooks().is_some_and(|h| h.on_load_children(env, &this, &parent, &result));
        if !handled {
            // The framework throws if a result was neither sent nor detached.
            env.call_method(&result, "sendResult", "(Ljava/lang/Object;)V", &[JValue::Object(&JObject::null())])?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_AuxioService_onLoadItem<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    item_id: JObject<'l>,
    result: JObject<'l>,
) {
    guard(&mut env, "AuxioService.onLoadItem", (), |env| {
        let item = rt::jstring(env, &item_id)?;
        let handled = service_hooks().is_some_and(|h| h.on_load_item(env, &this, &item, &result));
        if !handled {
            rt::call_super(
                env,
                &this,
                SERVICE_CLASS,
                "onLoadItem",
                "(Ljava/lang/String;Landroid/service/media/MediaBrowserService$Result;)V",
                &[JValue::Object(&item_id), JValue::Object(&result)],
            )?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_AuxioService_onBind<'l>(mut env: JNIEnv<'l>, this: JObject<'l>, intent: JObject<'l>) -> jobject {
    guard(&mut env, "AuxioService.onBind", std::ptr::null_mut(), |env| {
        // Like the original: the framework binder first, then the service's start work (which
        // handles its own errors, so a failure there can't lose the binder).
        let binder = rt::call_super(env, &this, SERVICE_CLASS, "onBind", "(Landroid/content/Intent;)Landroid/os/IBinder;", &[JValue::Object(&intent)])?.l()?;
        if let Some(h) = service_hooks() {
            h.on_bind(env, &this, &intent);
        }
        crate::ui::after_callback();
        Ok(binder.into_raw())
    })
}

// ---------------------------------------------------------------------------------------------
// Cover provider
// ---------------------------------------------------------------------------------------------

fn provider() -> Option<&'static Arc<dyn ProviderHooks>> {
    components().and_then(|c| c.cover_provider.as_ref())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_image_CoverProvider_onCreate<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) -> jboolean {
    guard(&mut env, "CoverProvider.onCreate", 1, |env| {
        rt::remember_context_from_provider(env, &this);
        Ok(provider().map(|p| p.on_create(env, &this)).unwrap_or(true) as jboolean)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_image_CoverProvider_query<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    uri: JObject<'l>,
    projection: JObject<'l>,
    selection: JObject<'l>,
    selection_args: JObject<'l>,
    sort_order: JObject<'l>,
) -> jobject {
    guard(&mut env, "CoverProvider.query", std::ptr::null_mut(), |env| {
        let Some(p) = provider() else { return Ok(std::ptr::null_mut()) };
        Ok(p.query(env, &this, &uri, &projection, &selection, &selection_args, &sort_order)?.into_raw())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_image_CoverProvider_getType<'l>(mut env: JNIEnv<'l>, this: JObject<'l>, uri: JObject<'l>) -> jobject {
    guard(&mut env, "CoverProvider.getType", std::ptr::null_mut(), |env| {
        let Some(p) = provider() else { return Ok(std::ptr::null_mut()) };
        Ok(p.get_type(env, &this, &uri)?.into_raw())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_image_CoverProvider_insert<'l>(
    _env: JNIEnv<'l>,
    _this: JObject<'l>,
    _uri: JObject<'l>,
    _values: JObject<'l>,
) -> jobject {
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_image_CoverProvider_delete<'l>(
    _env: JNIEnv<'l>,
    _this: JObject<'l>,
    _uri: JObject<'l>,
    _selection: JObject<'l>,
    _args: JObject<'l>,
) -> jint {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_image_CoverProvider_update<'l>(
    _env: JNIEnv<'l>,
    _this: JObject<'l>,
    _uri: JObject<'l>,
    _values: JObject<'l>,
    _selection: JObject<'l>,
    _args: JObject<'l>,
) -> jint {
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_image_CoverProvider_openFile<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    uri: JObject<'l>,
    mode: JObject<'l>,
) -> jobject {
    // Not wrapped in `guard`'s exception clearing for the default path: the framework's
    // FileNotFoundException must reach the caller.
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> JResult<jobject> {
        if let Some(p) = provider() {
            let m = rt::jstring(&mut env, &mode)?;
            if let Some(pfd) = p.open_file(&mut env, &this, &uri, &m)? {
                return Ok(pfd.into_raw());
            }
        }
        // Throws FileNotFoundException; leave it pending for the caller.
        let _ = rt::call_super(
            &mut env,
            &this,
            "android/content/ContentProvider",
            "openFile",
            "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;",
            &[JValue::Object(&uri), JValue::Object(&mode)],
        );
        Ok(std::ptr::null_mut())
    }));
    match r {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => {
            if !env.exception_check().unwrap_or(false) {
                log::error!("CoverProvider.openFile: {e}");
                let _ = env.throw_new("java/io/FileNotFoundException", e.to_string());
            }
            std::ptr::null_mut()
        }
        Err(_) => {
            let _ = env.exception_clear();
            let _ = env.throw_new("java/io/FileNotFoundException", "internal error");
            std::ptr::null_mut()
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Receivers and widget
// ---------------------------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_playback_service_MediaButtonReceiver_onReceive<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    context: JObject<'l>,
    intent: JObject<'l>,
) {
    guard(&mut env, "MediaButtonReceiver.onReceive", (), |env| {
        rt::remember_context(env, &context);
        if let Some(h) = components().and_then(|c| c.media_button_receiver.as_ref()) {
            h.on_receive(env, &context, &intent);
        }
        Ok(())
    })
}

fn widget() -> Option<&'static Arc<dyn WidgetHooks>> {
    components().and_then(|c| c.widget.as_ref())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_widgets_WidgetProvider_onUpdate<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    context: JObject<'l>,
    manager: JObject<'l>,
    ids: JIntArray<'l>,
) {
    guard(&mut env, "WidgetProvider.onUpdate", (), |env| {
        rt::remember_context(env, &context);
        if let Some(h) = widget() {
            let ids = rt::int_array(env, &ids)?;
            h.on_update(env, &context, &manager, &ids);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_widgets_WidgetProvider_onAppWidgetOptionsChanged<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    context: JObject<'l>,
    manager: JObject<'l>,
    id: jint,
    options: JObject<'l>,
) {
    guard(&mut env, "WidgetProvider.onAppWidgetOptionsChanged", (), |env| {
        rt::remember_context(env, &context);
        if let Some(h) = widget() {
            h.on_options_changed(env, &context, &manager, id, &options);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_widgets_WidgetProvider_nativeOnReceive<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    context: JObject<'l>,
    intent: JObject<'l>,
) {
    guard(&mut env, "WidgetProvider.onReceive", (), |env| {
        rt::remember_context(env, &context);
        if let Some(h) = widget() {
            h.on_receive(env, &context, &intent);
        }
        Ok(())
    })
}
