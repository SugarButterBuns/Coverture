//! The Android entry: hosts [`MainUi`] / [`LockscreenUi`] in the system layer's activities
//! (`coverture_android::system::UiHost`) and passes the gettext localizer to the runtime.
//!
//! The system layer starts the playback service, performs launch intents and handles request
//! results and the lockscreen window rules; this module only shows the windows, forwards back
//! presses and feeds the UI the system's dynamic colours, locale and clock.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use coverture_android::components::{Activity, ActivityHooks};
use coverture_android::jni::JNIEnv;
use coverture_android::jni::objects::{JObject, JValue};
use coverture_android::main_thread::post_to_main;
use coverture_android::system::{self, Lockscreen, SystemConfig, UiHost};
use coverture_core::runtime::{AppEvent, AppRuntime, LaunchAction};
use coverture_core::text::Localizer;
use coverture_core::util::Subscription;
use slint::ComponentHandle;

use crate::ui::{DynamicColors, LockscreenUi, MainUi, SystemTheme, UiOptions};

coverture_android::android_main!(init);

fn init() {
    let localizer: Arc<dyn Localizer> = crate::i18n::localizer();
    system::start(SystemConfig { localizer: Some(localizer), runtime_factory: None }, || Rc::new(Host::default()));
}

/// The activity's locale tag: `getResources().getConfiguration().getLocales().get(0)`.
///
/// A per-app language picked in the system settings (API 33+) recreates the activity with the
/// new locale in its configuration, but leaves the process's `Locale.getDefault()` as it was until
/// the process restarts, so the activity's own configuration is the one to follow. Falls back to
/// the process default.
fn activity_locale(env: &mut JNIEnv, activity: &Activity) -> String {
    use coverture_android::rt;
    let read = |env: &mut JNIEnv| -> coverture_android::jni::errors::Result<Option<String>> {
        let res = env.call_method(activity.obj(), "getResources", "()Landroid/content/res/Resources;", &[])?.l()?;
        let config = env.call_method(&res, "getConfiguration", "()Landroid/content/res/Configuration;", &[])?.l()?;
        let locales = env.call_method(&config, "getLocales", "()Landroid/os/LocaleList;", &[])?.l()?;
        let locale = env.call_method(&locales, "get", "(I)Ljava/util/Locale;", &[JValue::Int(0)])?.l()?;
        if locale.is_null() {
            return Ok(None);
        }
        let t = env.call_method(&locale, "toLanguageTag", "()Ljava/lang/String;", &[])?.l()?;
        rt::jstring(env, &t).map(Some)
    };
    match read(env) {
        Ok(Some(tag)) if !tag.is_empty() && tag != "und" => tag,
        Ok(_) => system_locale(),
        Err(e) => {
            rt::log_error(env, "reading the activity locale", &e);
            system_locale()
        }
    }
}

/// The system's locale tag (`Locale.getDefault().toLanguageTag()`).
/// The installed package's version name ("About"), which apkbuild sets: the crates keep their
/// own version.
fn package_version() -> Option<String> {
    use coverture_android::rt;
    rt::try_with_env(|env| {
        let ctx = rt::context()?;
        let pm = env.call_method(ctx, "getPackageManager", "()Landroid/content/pm/PackageManager;", &[])?.l()?;
        let name = env.call_method(ctx, "getPackageName", "()Ljava/lang/String;", &[])?.l()?;
        let info = env
            .call_method(&pm, "getPackageInfo", "(Ljava/lang/String;I)Landroid/content/pm/PackageInfo;", &[JValue::Object(&name), JValue::Int(0)])?
            .l()?;
        let v = env.get_field(&info, "versionName", "Ljava/lang/String;")?.l()?;
        if v.is_null() { Ok(None) } else { rt::jstring(env, &v).map(Some) }
    })
    .flatten()
}

fn system_locale() -> String {
    system::platform().map(|p| coverture_core::platform::Platform::locale(&*p)).unwrap_or_else(|| "en".into())
}

/// Material You colours (API 31+): the palettes `android.R.color.system_{accent1..3,neutral1..2}_*`
/// and, since API 34, the role colours (`system_primary_light`...).
fn dynamic_colors() -> Option<DynamicColors> {
    if coverture_android::rt::sdk_int() < 31 {
        return None;
    }
    const PALETTES: [&str; 5] = ["accent1", "accent2", "accent3", "neutral1", "neutral2"];
    const SHADES: [u32; 13] = [0, 10, 50, 100, 200, 300, 400, 500, 600, 700, 800, 900, 1000];
    let mut table = [[0u32; 13]; 5];
    let ok = coverture_android::rt::try_with_env(|env| {
        for (p, name) in PALETTES.iter().enumerate() {
            for (s, shade) in SHADES.iter().enumerate() {
                table[p][s] = system_color(env, &format!("{name}_{shade}"))?;
            }
        }
        Ok(())
    });
    ok?;
    let tone = |p: usize, shade: u32| -> u32 {
        let i = SHADES.iter().position(|s| *s == shade).unwrap_or(0);
        table[p.min(4)][i]
    };
    let colors = crate::ui::dynamic_colors(tone);
    if coverture_android::rt::sdk_int() < 34 {
        return Some(colors);
    }
    Some(coverture_android::rt::try_with_env(|env| colors.with_system_roles(|role| system_color(env, role))).unwrap_or(colors))
}

/// The colour `android.R.color.system_<name>`, ARGB.
fn system_color(env: &mut JNIEnv, name: &str) -> coverture_android::jni::errors::Result<u32> {
    let ctx = coverture_android::rt::context()?;
    let id = env.get_static_field("android/R$color", format!("system_{name}"), "I")?.i()?;
    Ok(env.call_method(ctx, "getColor", "(I)I", &[JValue::Int(id)])?.i()? as u32)
}

/// Android's "Remove animations" (animator duration scale 0). It changes no configuration, so
/// it is read again each time an activity starts.
fn reduce_motion() -> bool {
    coverture_android::rt::sdk_int() >= 26
        && !coverture_android::rt::try_with_env(|env| {
            env.call_static_method("android/animation/ValueAnimator", "areAnimatorsEnabled", "()Z", &[])?.z()
        })
        .unwrap_or(true)
}

/// The logical size of each text style size for the system font size, as the original's `sp`
/// text got it. Read from the activity, which a font size change recreates.
fn text_sizes(env: &mut JNIEnv, activity: &Activity) -> [f32; 9] {
    let sizes = crate::support::TEXT_SIZES_SP;
    let read = |env: &mut JNIEnv| -> coverture_android::jni::errors::Result<[f32; 9]> {
        let res = env.call_method(activity.obj(), "getResources", "()Landroid/content/res/Resources;", &[])?.l()?;
        let dm = env.call_method(&res, "getDisplayMetrics", "()Landroid/util/DisplayMetrics;", &[])?.l()?;
        let density = env.get_field(&dm, "density", "F")?.f()?;
        let mut px = sizes;
        for p in &mut px {
            let v = env
                .call_static_method(
                    "android/util/TypedValue",
                    "applyDimension",
                    "(IFLandroid/util/DisplayMetrics;)F",
                    &[JValue::Int(2 /* COMPLEX_UNIT_SP */), JValue::Float(*p), JValue::Object(&dm)],
                )?
                .f()?;
            if density > 0.0 && v.is_finite() && v > 0.0 {
                *p = v / density;
            }
        }
        Ok(px)
    };
    match read(env) {
        Ok(px) => px,
        Err(e) => {
            coverture_android::rt::log_error(env, "reading the font size", &e);
            sizes
        }
    }
}

fn system_theme() -> SystemTheme {
    SystemTheme { dark: None, dynamic: dynamic_colors() }
}

/// `(time, date)` for the lockscreen clock, in the patterns of the original's two `TextClock`s
/// (day and month names follow the locale).
fn clock() -> (String, String) {
    const DATE: &str = "EEE MMM d, yyyy";
    coverture_android::rt::try_with_env(|env| {
        let ctx = coverture_android::rt::context()?;
        let is_24_hour = env
            .call_static_method("android/text/format/DateFormat", "is24HourFormat", "(Landroid/content/Context;)Z", &[JValue::Object(ctx)])?
            .z()?;
        let now = env.new_object("java/util/Date", "()V", &[])?;
        let mut format = |pattern: &str| {
            let pattern = env.new_string(pattern)?;
            let text = env
                .call_static_method(
                    "android/text/format/DateFormat",
                    "format",
                    "(Ljava/lang/CharSequence;Ljava/util/Date;)Ljava/lang/CharSequence;",
                    &[JValue::Object(&pattern), JValue::Object(&now)],
                )?
                .l()?;
            coverture_android::rt::char_sequence(env, &text)
        };
        Ok((format(if is_24_hour { "H:mm" } else { "h:mm a" })?, format(DATE)?))
    })
    .unwrap_or_default()
}

#[derive(Default)]
struct Host {
    main: OnceCell<Rc<MainUi>>,
}

impl UiHost for Host {
    fn main_activity(&self, _env: &mut JNIEnv, _activity: &Activity, rt: &AppRuntime) -> Rc<dyn ActivityHooks> {
        let ui = self
            .main
            .get_or_init(|| {
                let mut options = UiOptions { locale: Some(system_locale()), system: system_theme(), ..Default::default() };
                if let Some(v) = package_version() {
                    options.version = v;
                }
                Rc::new(MainUi::with_options(rt, options).expect("creating the main window"))
            })
            .clone();
        Rc::new(MainHooks { ui })
    }

    fn lockscreen_activity(
        &self,
        _env: &mut JNIEnv,
        _activity: &Activity,
        rt: &AppRuntime,
        lockscreen: Lockscreen,
    ) -> Rc<dyn ActivityHooks> {
        let ui = LockscreenUi::new(rt).expect("creating the lockscreen window");
        let l = lockscreen.clone();
        ui.on_unlock(move || l.request_unlock());
        ui.set_clock(clock);
        Rc::new(LockHooks { ui: Rc::new(ui), rt: rt.clone(), lockscreen, sub: RefCell::new(None) })
    }

    fn on_launch(&self, _env: &mut JNIEnv, _activity: &Activity, action: &LaunchAction) {
        if let Some(ui) = self.main.get() {
            ui.on_launch(action);
        }
    }
}

struct MainHooks {
    ui: Rc<MainUi>,
}

impl ActivityHooks for MainHooks {
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, _saved: &JObject) {
        // Recreated activities (rotation, night mode, locale) re-attach the same window.
        self.ui.set_locale(&activity_locale(env, activity));
        self.ui.set_system_theme(system_theme());
        if let Err(e) = coverture_android::ui::set_content(env, activity, self.ui.window().window()) {
            log::error!("set_content failed: {e}");
        }
    }

    // Started/stopped: the UI's tickers and looping animations only run while visible.
    fn on_start(&self, env: &mut JNIEnv, activity: &Activity) {
        self.ui.set_text_sizes(text_sizes(env, activity));
        self.ui.set_reduce_motion(reduce_motion());
        self.ui.set_shown(true);
    }

    fn on_stop(&self, _env: &mut JNIEnv, _activity: &Activity) {
        self.ui.set_shown(false);
    }

    fn on_back_pressed(&self, _env: &mut JNIEnv, _activity: &Activity) -> bool {
        self.ui.handle_back()
    }
}

struct LockHooks {
    ui: Rc<LockscreenUi>,
    rt: AppRuntime,
    lockscreen: Lockscreen,
    sub: RefCell<Option<Subscription>>,
}

fn load_art(ui: &Rc<LockscreenUi>, lockscreen: &Lockscreen) {
    let weak = Rc::downgrade(ui);
    lockscreen.load_art(move |art| {
        if let Some(ui) = weak.upgrade() {
            ui.set_art(art.map(|a| (a.cover_image(), a.backdrop_image())));
        }
    });
}

impl ActivityHooks for LockHooks {
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, _saved: &JObject) {
        self.ui.set_locale(&activity_locale(env, activity));
        self.ui.set_system_theme(system_theme());
        if let Err(e) = coverture_android::ui::set_content(env, activity, self.ui.window().window()) {
            log::error!("set_content failed: {e}");
        }
        load_art(&self.ui, &self.lockscreen);
        // Reload the (natively blurred) art when the song changes (the UI objects are
        // main-thread only: the subscription just posts `reload_lock_art`).
        let last = Arc::new(std::sync::Mutex::new(self.rt.playback().current_song().map(|s| s.music_uid())));
        let rt = self.rt.clone();
        let sub = self.rt.subscribe(move |e| {
            if !matches!(e, AppEvent::Playback(_)) {
                return;
            }
            let now = rt.playback().current_song().map(|s| s.music_uid());
            let mut l = last.lock().unwrap();
            if *l == now {
                return;
            }
            *l = now;
            post_to_main(reload_lock_art);
        });
        LOCK.with(|l| *l.borrow_mut() = Some((Rc::downgrade(&self.ui), self.lockscreen.clone())));
        *self.sub.borrow_mut() = Some(sub);
    }

    fn on_start(&self, env: &mut JNIEnv, activity: &Activity) {
        self.ui.set_text_sizes(text_sizes(env, activity));
        self.ui.set_reduce_motion(reduce_motion());
        self.ui.set_shown(true);
    }

    fn on_stop(&self, _env: &mut JNIEnv, _activity: &Activity) {
        self.ui.set_shown(false);
    }

    fn on_destroy(&self, _env: &mut JNIEnv, _activity: &Activity) {
        self.sub.borrow_mut().take();
    }
}

thread_local! {
    static LOCK: RefCell<Option<(std::rc::Weak<LockscreenUi>, Lockscreen)>> = const { RefCell::new(None) };
}

fn reload_lock_art() {
    LOCK.with(|l| {
        if let Some((w, ls)) = l.borrow().as_ref()
            && let Some(ui) = w.upgrade()
        {
            load_art(&ui, ls);
        }
    });
}
