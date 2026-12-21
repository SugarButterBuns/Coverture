//! The "Now Playing" home screen widget (`WidgetProvider`, `WidgetComponent`, `WidgetUtil`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use coverture_core::image::{CoverImage, ImageStyle};
use coverture_core::runtime::AppRuntime;
use coverture_core::text::Text;
use coverture_core::vm::auto::actions;
use coverture_core::vm::widget::{CoverCorners, WidgetLayout, WidgetState, widget_state};
use jni::JNIEnv;
use jni::objects::{GlobalRef, JObject, JValue};
use playback::RepeatMode;

use crate::components::WidgetHooks;
use crate::main_thread::post_to_main;
use crate::rt::{self, JResult};

use super::session::{repeat_icon, shuffle_icon};
use super::{bitmap, jx, res};

pub struct WidgetProvider;

impl WidgetHooks for WidgetProvider {
    fn on_update(&self, env: &mut JNIEnv, _ctx: &JObject, _manager: &JObject, _ids: &[i32]) {
        // Revert to the default layout until the playback state is known (which only a running
        // service provides; see `update_now`).
        reset(env, super::existing_runtime().as_ref());
        request_update();
    }

    fn on_options_changed(&self, _env: &mut JNIEnv, _ctx: &JObject, _manager: &JObject, _id: i32, _options: &JObject) {
        // Pre-31 adaptive layouts are picked per widget size by us.
        if rt::sdk_int() < 31 {
            request_update();
        }
    }
}

static UPDATE_PENDING: AtomicBool = AtomicBool::new(false);
/// Incremented per update, so a late cover load doesn't overwrite a newer state.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// [`coverture_core::Platform::update_widgets`]: coalesced, runs on the main thread. Any thread.
pub fn request_update() {
    if UPDATE_PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    post_to_main(|| {
        UPDATE_PENDING.store(false, Ordering::SeqCst);
        let _ = rt::with_env(|env| {
            update_now(env);
            Ok(())
        });
    });
}

/// `WidgetComponent.release`: the service is going away, and with it the receiver that handles
/// the widget's buttons, so go back to the default layout (which just opens the app) instead of
/// leaving dead controls behind.
pub fn release(env: &mut JNIEnv) {
    reset(env, super::existing_runtime().as_ref());
}

/// `WidgetComponent.update`. Only while the service runs (the original's `WidgetComponent`
/// lived in it): its receiver is what makes the playback controls work.
pub fn update_now(env: &mut JNIEnv) {
    if super::service::current().is_none() {
        log::debug!("no playback service, leaving the widget as is");
        return;
    }
    let ids = widget_ids(env);
    if ids.is_empty() {
        return;
    }
    let rt = super::existing_runtime();
    let Some(rt) = rt else { return };
    let Some(state) = widget_state(&rt) else {
        log::debug!("no song, resetting the widget");
        reset(env, Some(&rt));
        return;
    };
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let Some(request) = state.song.cover.clone() else {
        apply(env, &rt, &state, None);
        return;
    };
    // WidgetBitmapTransformation: cap the area to what fits the RemoteViews bitmap budget.
    let corner_radius = match state.cover_corner_radius {
        CoverCorners::System => {
            let r = res::android_dimen(env, "system_app_widget_inner_radius");
            r.unwrap_or_else(|| res::dp(16.0))
        }
        CoverCorners::Large => res::dp(16.0),
        CoverCorners::None => 0.0,
    };
    let (sw, sh) = screen_size(env);
    let reduce = if corner_radius > 0.0 { 15.0 } else { 3.0 };
    let max_area = 1.5 * sw * sh / reduce;
    let load_size = ((max_area.sqrt() * 1.5) as u32).clamp(64, 2048);
    let square = state.square_cover;
    let rt2 = rt.clone();
    rt.images().load_async(request, load_size, ImageStyle::default(), move |img| {
        let cover = img.map(|img| {
            let mut c: CoverImage = if square { bitmap::square_crop(&img) } else { (*img).clone() };
            let area = (c.width * c.height).max(1) as f32;
            if (area - max_area).abs() > 1.0 {
                let scale = (max_area / area).sqrt();
                let w = ((c.width as f32 * scale) as u32).max(1);
                let h = ((c.height as f32 * scale) as u32).max(1);
                c = bitmap::resize_area(&c, w, h);
            }
            if corner_radius > 0.0 {
                bitmap::round_corners(&mut c, corner_radius);
            }
            c
        });
        post_to_main(move || {
            if GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            let _ = rt::with_env(|env| {
                let bm = match &cover {
                    Some(c) => {
                        let b = bitmap::to_bitmap(env, c)?;
                        Some(env.new_global_ref(b)?)
                    }
                    None => None,
                };
                apply(env, &rt2, &state, bm.as_ref());
                Ok(())
            });
        });
    });
}

fn screen_size(env: &mut JNIEnv) -> (f32, f32) {
    jx::try_java(env, "reading the display metrics", |env| {
        let res = env.call_method(rt::context()?, "getResources", "()Landroid/content/res/Resources;", &[])?.l()?;
        let dm = env.call_method(&res, "getDisplayMetrics", "()Landroid/util/DisplayMetrics;", &[])?.l()?;
        let w = env.get_field(&dm, "widthPixels", "I")?.i()?;
        let h = env.get_field(&dm, "heightPixels", "I")?.i()?;
        Ok((w as f32, h as f32))
    })
    .unwrap_or((1080.0, 2400.0))
}

fn widget_manager<'l>(env: &mut JNIEnv<'l>) -> JResult<JObject<'l>> {
    env.call_static_method(
        "android/appwidget/AppWidgetManager",
        "getInstance",
        "(Landroid/content/Context;)Landroid/appwidget/AppWidgetManager;",
        &[JValue::Object(rt::context()?)],
    )?
    .l()
}

fn widget_ids(env: &mut JNIEnv) -> Vec<i32> {
    jx::try_java(env, "getAppWidgetIds", |env| {
        let awm = widget_manager(env)?;
        let cn = jx::component_name(env, jx::WIDGET_PROVIDER)?;
        let arr = env.call_method(&awm, "getAppWidgetIds", "(Landroid/content/ComponentName;)[I", &[JValue::Object(&cn)])?.l()?;
        rt::int_array(env, &arr)
    })
    .unwrap_or_default()
}

// --- RemoteViews helpers ---

fn rv_int(env: &mut JNIEnv, rv: &JObject, view: i32, method: &str, value: i32) -> JResult<()> {
    let m = jx::js(env, method)?;
    env.call_method(rv, "setInt", "(ILjava/lang/String;I)V", &[JValue::Int(view), JValue::Object(&m), JValue::Int(value)])?;
    Ok(())
}

fn rv_text(env: &mut JNIEnv, rv: &JObject, method: &str, view: i32, text: Option<&str>) -> JResult<()> {
    let t = match text {
        Some(t) => jx::js(env, t)?,
        None => JObject::null(),
    };
    env.call_method(rv, method, "(ILjava/lang/CharSequence;)V", &[JValue::Int(view), JValue::Object(&t)])?;
    Ok(())
}

fn rv_click(env: &mut JNIEnv, rv: &JObject, view: i32, pi: &JObject) -> JResult<()> {
    env.call_method(rv, "setOnClickPendingIntent", "(ILandroid/app/PendingIntent;)V", &[JValue::Int(view), JValue::Object(pi)])?;
    Ok(())
}

fn rv_image(env: &mut JNIEnv, rv: &JObject, view: i32, drawable: i32) -> JResult<()> {
    env.call_method(rv, "setImageViewResource", "(II)V", &[JValue::Int(view), JValue::Int(drawable)])?;
    Ok(())
}

fn android_background_id(env: &mut JNIEnv) -> JResult<i32> {
    rt::static_field(env, "android/R$id", "background", "I")?.i()
}

/// `newRemoteViews`: the layout, with a click on the background opening the app.
fn new_remote_views<'l>(env: &mut JNIEnv<'l>, layout: &str) -> JResult<JObject<'l>> {
    let pkg = jx::js(env, jx::package())?;
    let id = res::layout(env, layout);
    let rv = env.new_object("android/widget/RemoteViews", "(Ljava/lang/String;I)V", &[JValue::Object(&pkg), JValue::Int(id)])?;
    let bg = android_background_id(env)?;
    let main = jx::main_pending_intent(env)?;
    rv_click(env, &rv, bg, &main)?;
    Ok(rv)
}

fn rounded(rt: Option<&AppRuntime>) -> bool {
    rt::sdk_int() >= 31 || rt.is_some_and(|rt| rt.settings().round_mode())
}

fn bg_drawable(env: &mut JNIEnv, rounded: bool) -> i32 {
    res::drawable(env, if rounded { "ui_widget_bg_round" } else { "ui_widget_bg_sharp" })
}

/// `WidgetProvider.reset`: the default layout.
fn reset(env: &mut JNIEnv, rt: Option<&AppRuntime>) {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    let rounded = rounded(rt);
    jx::try_java(env, "resetting the widget", |env| {
        log::debug!("using the default widget layout");
        let rv = new_remote_views(env, "widget_default")?;
        let bg = android_background_id(env)?;
        let d = bg_drawable(env, rounded);
        rv_int(env, &rv, bg, "setBackgroundResource", d)?;
        let awm = widget_manager(env)?;
        let cn = jx::component_name(env, jx::WIDGET_PROVIDER)?;
        env.call_method(&awm, "updateAppWidget", "(Landroid/content/ComponentName;Landroid/widget/RemoteViews;)V", &[JValue::Object(&cn), JValue::Object(&rv)])?;
        Ok(())
    });
}

struct Ctx<'a> {
    rt: &'a AppRuntime,
    state: &'a WidgetState,
    cover: Option<&'a GlobalRef>,
}

fn layout_name(l: WidgetLayout) -> &'static str {
    match l {
        WidgetLayout::Default => "widget_default",
        WidgetLayout::ThinStick => "widget_stick_thin",
        WidgetLayout::WideStick => "widget_stick_wide",
        WidgetLayout::ThinWafer => "widget_wafer_thin",
        WidgetLayout::WideWafer => "widget_wafer_wide",
        WidgetLayout::ThinDocked => "widget_docked_thin",
        WidgetLayout::WideDocked => "widget_docked_wide",
        WidgetLayout::ThinPane => "widget_pane_thin",
        WidgetLayout::WidePane => "widget_pane_wide",
    }
}

/// Builds one layout (`newThinStickLayout`, ...).
fn build<'l>(env: &mut JNIEnv<'l>, c: &Ctx, layout: WidgetLayout) -> JResult<JObject<'l>> {
    let rv = new_remote_views(env, layout_name(layout))?;
    let rounded = c.state.rounded;
    let bg_id = android_background_id(env)?;
    let bg = bg_drawable(env, rounded);
    let wafer_cover = rt::sdk_int() >= 31 || !c.rt.settings().round_mode();
    match layout {
        WidgetLayout::ThinStick | WidgetLayout::WideStick | WidgetLayout::Default => {}
        WidgetLayout::ThinWafer | WidgetLayout::WideWafer => {
            rv_int(env, &rv, bg_id, "setBackgroundResource", bg)?;
            setup_cover(env, &rv, c, wafer_cover)?;
            // setupFillingCover
            let cover = res::view_id(env, "widget_cover");
            rv_int(env, &rv, cover, "setBackgroundResource", bg)?;
        }
        WidgetLayout::ThinDocked | WidgetLayout::WideDocked => {
            // setupBar
            let controls = res::view_id(env, "widget_controls");
            rv_int(env, &rv, controls, "setBackgroundResource", bg)?;
            setup_cover(env, &rv, c, true)?;
        }
        WidgetLayout::ThinPane | WidgetLayout::WidePane => {
            rv_int(env, &rv, bg_id, "setBackgroundResource", bg)?;
            setup_cover(env, &rv, c, true)?;
            let song = res::view_id(env, "widget_song");
            let artist = res::view_id(env, "widget_artist");
            rv_text(env, &rv, "setTextViewText", song, Some(&c.rt.resolve(&c.state.song.title)))?;
            rv_text(env, &rv, "setTextViewText", artist, Some(&c.rt.resolve(&c.state.song.artists)))?;
        }
    }
    setup_timeline_controls(env, &rv, c.state)?;
    if layout.full_controls() {
        setup_full_controls(env, &rv, c.state.repeat_mode, c.state.is_shuffled)?;
    }
    Ok(rv)
}

fn setup_cover(env: &mut JNIEnv, rv: &JObject, c: &Ctx, show: bool) -> JResult<()> {
    let view = res::view_id(env, "widget_cover");
    if !show {
        env.call_method(rv, "setImageViewBitmap", "(ILandroid/graphics/Bitmap;)V", &[JValue::Int(view), JValue::Object(&JObject::null())])?;
        rv_text(env, rv, "setContentDescription", view, None)?;
        return Ok(());
    }
    match c.cover {
        Some(bm) => {
            env.call_method(rv, "setImageViewBitmap", "(ILandroid/graphics/Bitmap;)V", &[JValue::Int(view), JValue::Object(bm.as_obj())])?;
            let desc = c.rt.resolve(&Text::fmt("desc_album_cover", vec![c.state.song.album.clone().into()]));
            rv_text(env, rv, "setContentDescription", view, Some(&desc))?;
        }
        None => discard_cover(env, rv, c.rt)?,
    }
    Ok(())
}

fn discard_cover(env: &mut JNIEnv, rv: &JObject, rt: &AppRuntime) -> JResult<()> {
    let view = res::view_id(env, "widget_cover");
    let d = res::drawable(env, "ic_remote_default_cover_24");
    rv_image(env, rv, view, d)?;
    let desc = rt.resolve(&Text::res("desc_no_cover"));
    rv_text(env, rv, "setContentDescription", view, Some(&desc))
}

fn setup_timeline_controls(env: &mut JNIEnv, rv: &JObject, state: &WidgetState) -> JResult<()> {
    // setupBasicControls
    let pp = res::view_id(env, "widget_play_pause");
    let pi = jx::broadcast_pending_intent(env, actions::PLAY_PAUSE, jx::REQUEST_CODE)?;
    rv_click(env, rv, pp, &pi)?;
    let (icon, bg) = if state.is_playing {
        ("ic_pause_24", "ui_remote_fab_container_playing")
    } else {
        ("ic_play_24", "ui_remote_fab_container_paused")
    };
    let icon = res::drawable(env, icon);
    let bg = res::drawable(env, bg);
    rv_image(env, rv, pp, icon)?;
    rv_int(env, rv, pp, "setBackgroundResource", bg)?;
    // Timeline elements are always left-to-right.
    let controls = res::view_id(env, "widget_controls");
    rv_int(env, rv, controls, "setLayoutDirection", 0 /* LAYOUT_DIRECTION_LTR */)?;
    for (view, action) in [("widget_skip_prev", actions::SKIP_PREV), ("widget_skip_next", actions::SKIP_NEXT)] {
        let v = res::view_id(env, view);
        let pi = jx::broadcast_pending_intent(env, action, jx::REQUEST_CODE)?;
        rv_click(env, rv, v, &pi)?;
    }
    Ok(())
}

fn setup_full_controls(env: &mut JNIEnv, rv: &JObject, repeat: RepeatMode, shuffled: bool) -> JResult<()> {
    for (view, action, icon) in [
        ("widget_repeat", actions::INC_REPEAT_MODE, repeat_icon(repeat)),
        ("widget_shuffle", actions::INVERT_SHUFFLE, shuffle_icon(shuffled)),
    ] {
        let v = res::view_id(env, view);
        let pi = jx::broadcast_pending_intent(env, action, jx::REQUEST_CODE)?;
        rv_click(env, rv, v, &pi)?;
        let d = res::drawable(env, icon);
        rv_image(env, rv, v, d)?;
    }
    Ok(())
}

/// The order in which cover layouts are stripped of their cover when the RemoteViews exceed the
/// bitmap memory limit (least to most commonly used).
const VICTIMS: [WidgetLayout; 6] = [
    WidgetLayout::ThinWafer,
    WidgetLayout::WideWafer,
    WidgetLayout::ThinPane,
    WidgetLayout::WidePane,
    WidgetLayout::ThinDocked,
    WidgetLayout::WideDocked,
];

/// `WidgetProvider.update`.
fn apply(env: &mut JNIEnv, rt: &AppRuntime, state: &WidgetState, cover: Option<&GlobalRef>) {
    let c = Ctx { rt, state, cover };
    let mut stripped: Vec<WidgetLayout> = Vec::new();
    loop {
        let r = env.with_local_frame(64, |env| -> JResult<Option<String>> {
            let mut views: Vec<((f32, f32), WidgetLayout, JObject)> = Vec::new();
            for ((w, h), layout) in coverture_core::vm::widget::LAYOUTS {
                let rv = build(env, &c, layout)?;
                if stripped.contains(&layout) {
                    discard_cover(env, &rv, rt)?;
                }
                views.push(((w, h), layout, rv));
            }
            match update_app_widget(env, &views) {
                Ok(()) => Ok(None),
                Err(jni::errors::Error::JavaException) => Ok(Some(rt::take_exception(env).unwrap_or_default())),
                Err(e) => Err(e),
            }
        });
        match r {
            Ok(None) => {
                log::debug!("widget updated");
                return;
            }
            Ok(Some(msg)) if msg.contains("exceeds maximum bitmap memory usage") => {
                // Some Android 12-14 devices count bitmaps shared across layouts once per
                // layout: progressively drop covers until it fits.
                match VICTIMS.iter().find(|v| !stripped.contains(v)) {
                    Some(v) => {
                        log::warn!("widget bitmap too large, dropping the cover of {v:?}");
                        stripped.push(*v);
                    }
                    None => {
                        log::warn!("unable to update the widget: bitmap too large");
                        reset(env, Some(rt));
                        return;
                    }
                }
            }
            Ok(Some(msg)) => {
                log::warn!("unable to update the widget: {msg}");
                reset(env, Some(rt));
                return;
            }
            Err(e) => {
                rt::log_error(env, "updating the widget", &e);
                reset(env, Some(rt));
                return;
            }
        }
    }
}

/// `updateAppWidgetCompat`.
fn update_app_widget(env: &mut JNIEnv, views: &[((f32, f32), WidgetLayout, JObject)]) -> JResult<()> {
    let awm = widget_manager(env)?;
    let cn = jx::component_name(env, jx::WIDGET_PROVIDER)?;
    if rt::sdk_int() >= 31 {
        let map = env.new_object("android/util/ArrayMap", "()V", &[])?;
        for ((w, h), _, rv) in views {
            let size = env.new_object("android/util/SizeF", "(FF)V", &[JValue::Float(*w), JValue::Float(*h)])?;
            env.call_method(&map, "put", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", &[JValue::Object(&size), JValue::Object(rv)])?;
        }
        let rv = env.new_object("android/widget/RemoteViews", "(Ljava/util/Map;)V", &[JValue::Object(&map)])?;
        env.call_method(&awm, "updateAppWidget", "(Landroid/content/ComponentName;Landroid/widget/RemoteViews;)V", &[JValue::Object(&cn), JValue::Object(&rv)])?;
        return Ok(());
    }
    // Backport adaptive layouts: pick per widget from its current size.
    let res_obj = env.call_method(rt::context()?, "getResources", "()Landroid/content/res/Resources;", &[])?.l()?;
    let config = env.call_method(&res_obj, "getConfiguration", "()Landroid/content/res/Configuration;", &[])?.l()?;
    let landscape = env.get_field(&config, "orientation", "I")?.i()? == 2;
    let arr = env.call_method(&awm, "getAppWidgetIds", "(Landroid/content/ComponentName;)[I", &[JValue::Object(&cn)])?.l()?;
    for id in rt::int_array(env, &arr)? {
        let options = env.call_method(&awm, "getAppWidgetOptions", "(I)Landroid/os/Bundle;", &[JValue::Int(id)])?.l()?;
        let (wk, hk) = if landscape { ("appWidgetMaxWidth", "appWidgetMinHeight") } else { ("appWidgetMinWidth", "appWidgetMaxHeight") };
        let w = jx::bundle_int(env, &options, wk, 0)? as f32;
        let h = jx::bundle_int(env, &options, hk, 0)? as f32;
        let fits = views.iter().filter(|((vw, vh), _, _)| *vw <= w && *vh <= h).max_by(|a, b| (a.0.0 * a.0.1).total_cmp(&(b.0.0 * b.0.1)));
        let chosen = fits.or_else(|| views.iter().min_by(|a, b| (a.0.0 * a.0.1).total_cmp(&(b.0.0 * b.0.1))));
        if let Some((_, layout, rv)) = chosen {
            log::debug!("widget {id}: {w}x{h} dp → {layout:?}");
            env.call_method(&awm, "updateAppWidget", "(ILandroid/widget/RemoteViews;)V", &[JValue::Int(id), JValue::Object(rv)])?;
        }
    }
    Ok(())
}
