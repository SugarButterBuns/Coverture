//! Natives of `org.oxycblt.auxio.rust.NativeSurfaceView` (`nativeHandle` = window id).
//!
//! Every callback checks that the calling view is the one the window is currently bound to,
//! so a stale view (from a destroyed activity) can never act on a window that moved to a new
//! activity.

use std::rc::Rc;

use i_slint_core::lengths::PhysicalEdges;
use jni::JNIEnv;
use jni::objects::{JObject, JValue};
use jni::sys::{jboolean, jint, jlong, jobject};

use super::window::AndroidWindowAdapter;
use super::{ime, input, platform};
use crate::rt::{self, JResult, guard, handles::handle_of};

fn bound_window(env: &mut JNIEnv, view: &JObject) -> JResult<Option<Rc<AndroidWindowAdapter>>> {
    let id = handle_of(env, view)?;
    Ok(platform::window_by_id(id).filter(|w| w.is_bound_view(env, view)))
}

const VIEW: &str = "android/view/View";
const SURFACE_VIEW: &str = "android/view/SurfaceView";

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_surfaceCreated<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    holder: JObject<'l>,
) {
    guard(&mut env, "surfaceCreated", (), |env| {
        if let Some(w) = bound_window(env, &this)? {
            w.surface_created(env, &holder)?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_surfaceChanged<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    _holder: JObject<'l>,
    _format: jint,
    width: jint,
    height: jint,
) {
    guard(&mut env, "surfaceChanged", (), |env| {
        if let Some(w) = bound_window(env, &this)? {
            w.surface_changed(width, height);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_surfaceDestroyed<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    _holder: JObject<'l>,
) {
    guard(&mut env, "surfaceDestroyed", (), |env| {
        // Also for a stale view: the window may still hold this view's surface.
        let id = handle_of(env, &this)?;
        if let Some(w) = platform::window_by_id(id) {
            if w.is_bound_view(env, &this) || w.view().is_none() {
                w.surface_destroyed();
            }
        }
        Ok(())
    })
}

/// Unused: frames come from `AChoreographer` (no JNI per frame). Exported because the class
/// implements `Choreographer.FrameCallback`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_doFrame<'l>(_env: JNIEnv<'l>, _this: JObject<'l>, _t: jlong) {
    platform::request_frame();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_onTouchEvent<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    ev: JObject<'l>,
) -> jboolean {
    guard(&mut env, "onTouchEvent", 0, |env| {
        let handled = match bound_window(env, &this)? {
            Some(w) => input::on_touch_event(env, &w, &ev)?,
            None => false,
        };
        platform::schedule_timers();
        Ok(handled as jboolean)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_onGenericMotionEvent<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    ev: JObject<'l>,
) -> jboolean {
    guard(&mut env, "onGenericMotionEvent", 0, |env| {
        let handled = match bound_window(env, &this)? {
            Some(w) => input::on_generic_motion_event(env, &w, &ev)?,
            None => false,
        };
        platform::schedule_timers();
        if handled {
            return Ok(1);
        }
        Ok(rt::call_super(env, &this, VIEW, "onGenericMotionEvent", "(Landroid/view/MotionEvent;)Z", &[JValue::Object(&ev)])?.z()?
            as jboolean)
    })
}

fn key<'l>(env: &mut JNIEnv<'l>, this: &JObject<'l>, code: jint, ev: &JObject<'l>, down: bool) -> JResult<jboolean> {
    let handled = match bound_window(env, this)? {
        Some(w) => input::on_key_event(env, &w, code, ev, down)?,
        None => false,
    };
    platform::schedule_timers();
    if handled {
        return Ok(1);
    }
    let method = if down { "onKeyDown" } else { "onKeyUp" };
    Ok(rt::call_super(env, this, SURFACE_VIEW, method, "(ILandroid/view/KeyEvent;)Z", &[JValue::Int(code), JValue::Object(ev)])?.z()?
        as jboolean)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_onKeyDown<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    code: jint,
    ev: JObject<'l>,
) -> jboolean {
    guard(&mut env, "onKeyDown", 0, |env| key(env, &this, code, &ev, true))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_onKeyUp<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    code: jint,
    ev: JObject<'l>,
) -> jboolean {
    guard(&mut env, "onKeyUp", 0, |env| key(env, &this, code, &ev, false))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_onCreateInputConnection<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    info: JObject<'l>,
) -> jobject {
    guard(&mut env, "onCreateInputConnection", std::ptr::null_mut(), |env| {
        Ok(match bound_window(env, &this)? {
            Some(w) => ime::on_create_input_connection(env, &w, &this, &info)?.into_raw(),
            None => std::ptr::null_mut(),
        })
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_onCheckIsTextEditor<'l>(mut env: JNIEnv<'l>, this: JObject<'l>) -> jboolean {
    guard(&mut env, "onCheckIsTextEditor", 0, |env| {
        Ok(bound_window(env, &this)?.is_some_and(|w| ime::on_check_is_text_editor(&w)) as jboolean)
    })
}

/// Reads `android.graphics.Insets` fields.
fn insets_fields(env: &mut JNIEnv, insets: &JObject) -> JResult<PhysicalEdges> {
    let f = |env: &mut JNIEnv, n: &str| env.get_field(insets, n, "I").and_then(|v| v.i());
    Ok(PhysicalEdges::new(f(env, "top")?, f(env, "bottom")?, f(env, "left")?, f(env, "right")?))
}

fn read_insets(env: &mut JNIEnv, view: &JObject, insets: &JObject) -> JResult<(PhysicalEdges, PhysicalEdges)> {
    let sdk = rt::sdk_int();
    if sdk >= 30 {
        let ty = |env: &mut JNIEnv, m: &str| env.call_static_method("android/view/WindowInsets$Type", m, "()I", &[]).and_then(|v| v.i());
        let safe_types = ty(env, "systemBars")? | ty(env, "displayCutout")?;
        let ime_type = ty(env, "ime")?;
        let safe = env.call_method(insets, "getInsets", "(I)Landroid/graphics/Insets;", &[JValue::Int(safe_types)])?.l()?;
        let ime = env.call_method(insets, "getInsets", "(I)Landroid/graphics/Insets;", &[JValue::Int(ime_type)])?.l()?;
        return Ok((insets_fields(env, &safe)?, insets_fields(env, &ime)?));
    }
    let g = |env: &mut JNIEnv, m: &str| env.call_method(insets, m, "()I", &[]).and_then(|v| v.i());
    // With adjustResize (set below API 30 by `window::edge_to_edge`) the system window bottom
    // inset grows by the keyboard while it shows; the stable inset is the bars alone. The stable
    // insets must come from the root view (as androidx's `WindowInsetsCompat` IME insets do
    // before API 30): the copy dispatched down to this view has them consumed (on API 26 its
    // stable bottom is 0 while the window's is the 126px nav bar).
    let system_bottom = g(env, "getSystemWindowInsetBottom")?;
    let root_stable_bottom = root_stable_bottom(env, view).unwrap_or_else(|e| {
        rt::log_error(env, "reading the root stable insets", &e);
        None
    });
    let (bars_bottom, keyboard_bottom) = match root_stable_bottom {
        Some(stable) if system_bottom > stable => (stable, system_bottom),
        Some(_) => (system_bottom, 0),
        None => {
            // No root insets: androidx's older rule, a bottom inset over 15% of the view's
            // height can only be the keyboard.
            let height = env.call_method(view, "getHeight", "()I", &[])?.i()?;
            if height > 0 && system_bottom as f32 > height as f32 * 0.15 { (0, system_bottom) } else { (system_bottom, 0) }
        }
    };
    let mut safe = PhysicalEdges::new(
        g(env, "getSystemWindowInsetTop")?,
        bars_bottom,
        g(env, "getSystemWindowInsetLeft")?,
        g(env, "getSystemWindowInsetRight")?,
    );
    if sdk >= 28 {
        let cutout = env.call_method(insets, "getDisplayCutout", "()Landroid/view/DisplayCutout;", &[])?.l()?;
        if !cutout.is_null() {
            let c = |env: &mut JNIEnv, m: &str| env.call_method(&cutout, m, "()I", &[]).and_then(|v| v.i());
            safe.top = safe.top.max(c(env, "getSafeInsetTop")?);
            safe.bottom = safe.bottom.max(c(env, "getSafeInsetBottom")?);
            safe.left = safe.left.max(c(env, "getSafeInsetLeft")?);
            safe.right = safe.right.max(c(env, "getSafeInsetRight")?);
        }
    }
    Ok((safe, PhysicalEdges::new(0, keyboard_bottom, 0, 0)))
}

/// `view.getRootWindowInsets().getStableInsetBottom()` (API 23+), or `None` while the view is
/// not attached.
fn root_stable_bottom(env: &mut JNIEnv, view: &JObject) -> JResult<Option<i32>> {
    let root = env.call_method(view, "getRootWindowInsets", "()Landroid/view/WindowInsets;", &[])?.l()?;
    if root.is_null() {
        return Ok(None);
    }
    Ok(Some(env.call_method(&root, "getStableInsetBottom", "()I", &[])?.i()?))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_oxycblt_auxio_rust_NativeSurfaceView_onApplyWindowInsets<'l>(
    mut env: JNIEnv<'l>,
    this: JObject<'l>,
    insets: JObject<'l>,
) -> jobject {
    let raw = insets.as_raw();
    guard(&mut env, "onApplyWindowInsets", raw, |env| {
        if let Some(w) = bound_window(env, &this)? {
            let (safe, keyboard) = read_insets(env, &this, &insets)?;
            w.set_insets(safe, keyboard);
            platform::schedule_timers();
        }
        Ok(raw)
    })
}
