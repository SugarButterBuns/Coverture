//! The native side of one window ([`WindowAdapter`]), and its binding to an activity's
//! `NativeSurfaceView`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use coverture_ui::damage::Damage;
use coverture_ui::render::gl::GlRenderer;
use coverture_ui::{Color, ImeRequest, Insets, PhysicalSize, PlatformError, WeakWindow, Window, WindowAdapter};
use jni::JNIEnv;
use jni::objects::{GlobalRef, JObject, JValue};

use super::egl::GlContext;
use super::ime::Ime;
use super::platform;
use crate::components::Activity;
use crate::rt::{self, JResult, LogErr, handles::next_handle, with_env};

pub(crate) const VIEW_CLASS: &str = "org/oxycblt/auxio/rust/NativeSurfaceView";

/// Insets in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Edges {
    pub top: i32,
    pub bottom: i32,
    pub left: i32,
    pub right: i32,
}

impl Edges {
    pub(crate) fn new(top: i32, bottom: i32, left: i32, right: i32) -> Self {
        Edges { top, bottom, left, right }
    }
}

pub(crate) struct Binding {
    pub view: GlobalRef,
    pub activity: Activity,
}

pub(crate) struct AndroidWindowAdapter {
    pub(crate) id: i64,
    window: WeakWindow,
    renderer: RefCell<Option<GlRenderer>>,
    gl: RefCell<Option<Rc<GlContext>>>,
    damage: RefCell<Damage>,
    needs_redraw: Cell<bool>,
    binding: RefCell<Option<Binding>>,
    safe_area: Cell<Edges>,
    keyboard: Cell<Edges>,
    light_bars: Cell<Option<bool>>,
    pub(crate) ime: Ime,
    pub(crate) input: super::input::InputState,
    self_weak: Weak<Self>,
}

impl AndroidWindowAdapter {
    pub(crate) fn new(window: WeakWindow) -> Rc<Self> {
        Rc::new_cyclic(|w: &Weak<Self>| Self {
            id: next_handle(),
            window,
            renderer: RefCell::new(None),
            gl: RefCell::new(None),
            damage: RefCell::default(),
            needs_redraw: Cell::new(true),
            binding: RefCell::new(None),
            safe_area: Cell::new(Edges::default()),
            keyboard: Cell::new(Edges::default()),
            light_bars: Cell::new(None),
            ime: Ime::default(),
            input: Default::default(),
            self_weak: w.clone(),
        })
    }

    /// The window, unless it is being created or dropped.
    pub(crate) fn window(&self) -> Option<Window> {
        self.window.upgrade()
    }

    pub(crate) fn rc(&self) -> Option<Rc<Self>> {
        self.self_weak.upgrade()
    }

    pub(crate) fn activity(&self) -> Option<Activity> {
        self.binding.borrow().as_ref().map(|b| b.activity.clone())
    }

    pub(crate) fn view(&self) -> Option<GlobalRef> {
        self.binding.borrow().as_ref().map(|b| b.view.clone())
    }

    /// Whether `view` is the view this window is currently shown in.
    pub(crate) fn is_bound_view(&self, env: &mut JNIEnv, view: &JObject) -> bool {
        match self.view() {
            Some(v) => env.is_same_object(v.as_obj(), view).unwrap_or(false),
            None => false,
        }
    }

    pub(crate) fn scale_factor(&self) -> f32 {
        self.window().map_or(1.0, |w| w.scale_factor())
    }

    pub(crate) fn insets(&self) -> ([i32; 4], [i32; 4]) {
        let s = self.safe_area.get();
        let k = self.keyboard.get();
        ([s.top, s.bottom, s.left, s.right], [k.top, k.bottom, k.left, k.right])
    }

    // -----------------------------------------------------------------------------------------
    // Binding to an activity
    // -----------------------------------------------------------------------------------------

    pub(crate) fn bind(&self, env: &mut JNIEnv, activity: &Activity) -> JResult<()> {
        self.unbind();
        let view = rt::new_object(
            env,
            VIEW_CLASS,
            "(Landroid/content/Context;J)V",
            &[JValue::Object(activity.obj()), JValue::Long(self.id)],
        )?;
        let holder = env.call_method(&view, "getHolder", "()Landroid/view/SurfaceHolder;", &[])?.l()?;
        env.call_method(&holder, "addCallback", "(Landroid/view/SurfaceHolder$Callback;)V", &[JValue::Object(&view)])?;
        env.call_method(&view, "setFocusable", "(Z)V", &[JValue::Bool(1)])?;
        env.call_method(&view, "setFocusableInTouchMode", "(Z)V", &[JValue::Bool(1)])?;
        env.call_method(activity.obj(), "setContentView", "(Landroid/view/View;)V", &[JValue::Object(&view)])?;
        env.call_method(&view, "requestFocus", "()Z", &[])?;
        *self.binding.borrow_mut() = Some(Binding { view: env.new_global_ref(&view)?, activity: activity.clone() });
        edge_to_edge(env, activity).log_err(env, "edge-to-edge setup");
        if let Ok(config) = platform::read_configuration(env, activity.obj()) {
            self.set_scale_factor(config.density);
        }
        if let Some(light) = self.light_bars.get() {
            set_light_system_bars(env, activity, light).log_err(env, "system bar appearance");
        }
        env.call_method(&view, "requestApplyInsets", "()V", &[])?;
        log::debug!("window {} bound to {activity:?}", self.id);
        Ok(())
    }

    pub(crate) fn unbind(&self) {
        if let Some(gl) = self.gl.borrow().as_ref() {
            gl.clear_window();
        }
        self.ime.reset();
        self.input.touched.set(false);
        if let Some(b) = self.binding.borrow_mut().take() {
            log::debug!("window {} unbound from {:?}", self.id, b.activity);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Surface
    // -----------------------------------------------------------------------------------------

    fn gl_context(&self) -> Result<Rc<GlContext>, PlatformError> {
        if let Some(gl) = self.gl.borrow().as_ref().filter(|g| !g.is_lost()) {
            return Ok(gl.clone());
        }
        self.drop_graphics();
        let gl = GlContext::new().map_err(|e| PlatformError(e.to_string()))?;
        *self.gl.borrow_mut() = Some(gl.clone());
        Ok(gl)
    }

    /// Releases the renderer's GPU state and the GL context.
    fn drop_graphics(&self) {
        if let Some(renderer) = self.renderer.borrow_mut().take() {
            // Dropping it frees its textures and programs, which needs their context.
            if let Some(Err(e)) = self.gl.borrow().as_ref().map(|gl| gl.make_current()) {
                log::warn!("clearing the graphics context: {e}");
            }
            drop(renderer);
        }
        if let Some(gl) = self.gl.borrow_mut().take() {
            gl.clear_window();
        }
    }

    fn start_renderer(&self, gl: &GlContext) -> Result<(), PlatformError> {
        gl.make_current().map_err(|e| PlatformError(e.to_string()))?;
        // SAFETY: the context was just made current, and `proc_address` looks its functions up.
        let renderer = unsafe { GlRenderer::new(|name| gl.proc_address(name)) }.map_err(PlatformError)?;
        *self.renderer.borrow_mut() = Some(renderer);
        self.damage.borrow_mut().reset();
        Ok(())
    }

    pub(crate) fn surface_created(&self, env: &mut JNIEnv, holder: &JObject) -> JResult<()> {
        let surface = env.call_method(holder, "getSurface", "()Landroid/view/Surface;", &[])?.l()?;
        let native = unsafe { ndk_sys::ANativeWindow_fromSurface(env.get_raw() as *mut _, surface.as_raw() as *mut _) };
        if native.is_null() {
            log::error!("ANativeWindow_fromSurface returned null");
            return Ok(());
        }
        let r = (|| -> Result<(), PlatformError> {
            let gl = match self.gl_context() {
                Ok(gl) => gl,
                Err(e) => {
                    // `set_window` takes over the reference (releasing it on failure); without a
                    // context it never got that far.
                    unsafe { ndk_sys::ANativeWindow_release(native) };
                    return Err(e);
                }
            };
            gl.set_window(native).map_err(|e| PlatformError(e.to_string()))?;
            self.damage.borrow_mut().reset();
            if self.renderer.borrow().is_none() {
                self.start_renderer(&gl)?;
            }
            if let Some((w, h)) = gl.window_size() {
                self.set_physical_size(w, h);
            }
            Ok(())
        })();
        if let Err(e) = r {
            log::error!("window {}: setting up rendering failed: {e}", self.id);
        }
        self.request_redraw_internal();
        Ok(())
    }

    pub(crate) fn surface_changed(&self, width: i32, height: i32) {
        if width > 0 && height > 0 {
            self.set_physical_size(width as u32, height as u32);
        }
        // Draw right away so the new surface never shows stale or empty content.
        self.damage.borrow_mut().reset();
        coverture_ui::update_timers();
        self.needs_redraw.set(true);
        self.render_if_needed();
        platform::schedule_timers();
    }

    pub(crate) fn surface_destroyed(&self) {
        self.input.touched.set(false);
        if let Some(gl) = self.gl.borrow().as_ref() {
            gl.clear_window();
        }
    }

    pub(crate) fn release_gpu_resources_if_hidden(&self) {
        let hidden = self.gl.borrow().as_ref().is_none_or(|g| !g.has_window());
        if hidden && self.renderer.borrow().is_some() {
            log::debug!("window {}: releasing GPU resources while hidden", self.id);
            self.drop_graphics();
            self.needs_redraw.set(true);
        }
    }

    pub(crate) fn can_render(&self) -> bool {
        self.renderer.borrow().is_some() && self.gl.borrow().as_ref().is_some_and(|g| g.has_window())
    }

    pub(crate) fn wants_frame(&self) -> bool {
        self.needs_redraw.get() && self.can_render()
    }

    pub(crate) fn is_touched(&self) -> bool {
        self.input.touched.get() && self.can_render()
    }

    /// Renders if a redraw was requested and a surface exists. Returns whether it rendered: a frame
    /// that looks like the last one is not drawn.
    pub(crate) fn render_if_needed(&self) -> bool {
        if !self.wants_frame() {
            return false;
        }
        let Some(window) = self.window() else { return false };
        self.needs_redraw.set(false);
        let scene = window.build();
        self.contrast_system_bars(scene.background);
        let drawn = {
            let gl = self.gl.borrow().clone();
            match (gl, &mut *self.renderer.borrow_mut()) {
                (Some(gl), Some(renderer)) => gl.make_current().and_then(|()| {
                    let damage = &mut *self.damage.borrow_mut();
                    let Some(repaint) = damage.next(&scene, gl.buffer_age()) else { return Ok(false) };
                    let height = scene.size.height;
                    gl.set_region(&repaint.areas, height);
                    renderer.render(&scene, damage, &repaint);
                    gl.swap(&repaint.changed, height).map(|()| true)
                }),
                _ => return false,
            }
        };
        drawn.unwrap_or_else(|e| {
            log::error!("window {}: rendering failed: {e}", self.id);
            self.damage.borrow_mut().reset();
            let lost = self.gl.borrow().as_ref().is_some_and(|g| g.is_lost());
            if lost {
                log::warn!("window {}: EGL context lost, recreating", self.id);
                self.recover_context();
            }
            false
        })
    }

    fn recover_context(&self) {
        // Keep the native window: detach it from the lost context, then rebuild everything.
        let native = self.gl.borrow().as_ref().and_then(|g| g.take_native_window());
        self.drop_graphics();
        if let Some(native) = native {
            let r = (|| -> Result<(), PlatformError> {
                let gl = match self.gl_context() {
                    Ok(gl) => gl,
                    Err(e) => {
                        unsafe { ndk_sys::ANativeWindow_release(native) };
                        return Err(e);
                    }
                };
                gl.set_window(native).map_err(|e| PlatformError(e.to_string()))?;
                self.start_renderer(&gl)
            })();
            if let Err(e) = r {
                log::error!("window {}: recreating the context failed: {e}", self.id);
            }
        }
        self.request_redraw_internal();
    }

    pub(crate) fn request_redraw_internal(&self) {
        self.needs_redraw.set(true);
        platform::request_frame();
    }

    // -----------------------------------------------------------------------------------------
    // Geometry
    // -----------------------------------------------------------------------------------------

    fn set_physical_size(&self, width: u32, height: u32) {
        if let Some(w) = self.window() {
            w.set_size(PhysicalSize::new(width, height));
        }
    }

    pub(crate) fn set_scale_factor(&self, scale: f32) {
        if let Some(w) = self.window() {
            w.set_scale_factor(scale);
            self.update_insets();
        }
    }

    pub(crate) fn set_insets(&self, safe_area: Edges, keyboard: Edges) {
        self.safe_area.set(safe_area);
        self.keyboard.set(keyboard);
        self.update_insets();
    }

    /// Hands the insets to the window, which redraws if they changed.
    fn update_insets(&self) {
        let Some(w) = self.window() else { return };
        let (e, k, px) = (self.safe_area.get(), self.keyboard.get(), |v: i32| v as f32 / w.scale_factor());
        w.set_safe_area(Insets { top: px(e.top), bottom: px(e.bottom), left: px(e.left), right: px(e.right) });
        w.set_keyboard_height(px(k.bottom.max(0)));
    }

    /// Dark system bar icons on a light window background, and the other way round.
    fn contrast_system_bars(&self, background: Color) {
        let light = background.luma() > 127.5;
        if self.light_bars.replace(Some(light)) != Some(light) {
            if let Some(a) = self.activity() {
                let _ = with_env(|env| set_light_system_bars(env, &a, light));
            }
        }
    }
}

impl Drop for AndroidWindowAdapter {
    fn drop(&mut self) {
        self.drop_graphics();
    }
}

impl WindowAdapter for AndroidWindowAdapter {
    fn request_redraw(&self) {
        self.request_redraw_internal();
    }

    fn set_visible(&self, visible: bool) {
        if visible {
            self.request_redraw_internal();
        }
    }

    fn ime_request(&self, request: ImeRequest) {
        if let Some(this) = self.rc() {
            super::ime::ime_request(&this, request);
        }
    }
}

/// Lets the activity draw under the system bars (the theme makes them transparent).
fn edge_to_edge(env: &mut JNIEnv, activity: &Activity) -> JResult<()> {
    let window = env.call_method(activity.obj(), "getWindow", "()Landroid/view/Window;", &[])?.l()?;
    if rt::sdk_int() >= 30 {
        env.call_method(&window, "setDecorFitsSystemWindows", "(Z)V", &[JValue::Bool(0)])?;
    } else {
        let decor = env.call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?.l()?;
        let flags = env.call_method(&decor, "getSystemUiVisibility", "()I", &[])?.i()?;
        // LAYOUT_STABLE | LAYOUT_HIDE_NAVIGATION | LAYOUT_FULLSCREEN
        env.call_method(&decor, "setSystemUiVisibility", "(I)V", &[JValue::Int(flags | 0x100 | 0x200 | 0x400)])?;
    }
    // adjustResize (the manifest leaves it unspecified, which may pan the whole window up):
    // laid out edge to edge as above, the window is not actually resized, the keyboard just
    // arrives as an inset. Before API 30 that is the only way to see it at all (as the system
    // window bottom inset; see `view::read_insets`).
    let attrs = env.call_method(&window, "getAttributes", "()Landroid/view/WindowManager$LayoutParams;", &[])?.l()?;
    let mode = env.get_field(&attrs, "softInputMode", "I")?.i()?;
    const SOFT_INPUT_MASK_ADJUST: i32 = 0xf0;
    const SOFT_INPUT_ADJUST_RESIZE: i32 = 0x10;
    let mode = (mode & !SOFT_INPUT_MASK_ADJUST) | SOFT_INPUT_ADJUST_RESIZE;
    env.call_method(&window, "setSoftInputMode", "(I)V", &[JValue::Int(mode)])?;
    Ok(())
}

/// Dark (`light = true`) or light system bar icons.
fn set_light_system_bars(env: &mut JNIEnv, activity: &Activity, light: bool) -> JResult<()> {
    let window = env.call_method(activity.obj(), "getWindow", "()Landroid/view/Window;", &[])?.l()?;
    if rt::sdk_int() >= 30 {
        let controller = env.call_method(&window, "getInsetsController", "()Landroid/view/WindowInsetsController;", &[])?.l()?;
        if !controller.is_null() {
            let mask = 0x8 | 0x10; // APPEARANCE_LIGHT_STATUS_BARS | APPEARANCE_LIGHT_NAVIGATION_BARS
            env.call_method(&controller, "setSystemBarsAppearance", "(II)V", &[JValue::Int(if light { mask } else { 0 }), JValue::Int(mask)])?;
        }
    } else {
        let decor = env.call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?.l()?;
        let flags = env.call_method(&decor, "getSystemUiVisibility", "()I", &[])?.i()?;
        // LIGHT_STATUS_BAR (API 23) | LIGHT_NAVIGATION_BAR (API 26)
        let mask = 0x2000 | if rt::sdk_int() >= 26 { 0x10 } else { 0 };
        let flags = if light { flags | mask } else { flags & !mask };
        env.call_method(&decor, "setSystemUiVisibility", "(I)V", &[JValue::Int(flags)])?;
    }
    Ok(())
}
