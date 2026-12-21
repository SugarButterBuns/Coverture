//! The Slint `WindowAdapter` of one window, and its binding to an activity's
//! `NativeSurfaceView`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use i_slint_core::lengths::PhysicalEdges;
use i_slint_core::window::{InputMethodRequest, WindowAdapterInternal, WindowInner};
use i_slint_renderer_femtovg::{FemtoVGOpenGLRenderer, FemtoVGOpenGLRendererExt, FemtoVGRendererExt};
use jni::JNIEnv;
use jni::objects::{GlobalRef, JObject, JValue};
use slint::platform::{WindowAdapter, WindowEvent};
use slint::{LogicalPosition, LogicalSize, PhysicalSize, PlatformError};

use super::egl::{GlContext, GlInterface};
use super::ime::Ime;
use super::platform;
use crate::components::Activity;
use crate::rt::{self, JResult, LogErr, handles::next_handle, with_env};

pub(crate) const VIEW_CLASS: &str = "org/oxycblt/auxio/rust/NativeSurfaceView";

pub(crate) struct Binding {
    pub view: GlobalRef,
    pub activity: Activity,
}

pub(crate) struct AndroidWindowAdapter {
    pub(crate) id: i64,
    window: slint::Window,
    // Declared before `gl`: dropped first, while the GL context still exists.
    renderer: FemtoVGOpenGLRenderer,
    renderer_ready: Cell<bool>,
    gl: RefCell<Option<Rc<GlContext>>>,
    size: Cell<PhysicalSize>,
    scale_factor: Cell<f32>,
    needs_redraw: Cell<bool>,
    visible: Cell<bool>,
    binding: RefCell<Option<Binding>>,
    safe_area: Cell<PhysicalEdges>,
    keyboard: Cell<PhysicalEdges>,
    light_bars: Cell<Option<bool>>,
    pub(crate) ime: Ime,
    pub(crate) input: super::input::InputState,
    self_weak: Weak<Self>,
}

impl AndroidWindowAdapter {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new_cyclic(|w: &Weak<Self>| Self {
            id: next_handle(),
            window: slint::Window::new(w.clone() as Weak<dyn WindowAdapter>),
            renderer: FemtoVGOpenGLRenderer::new_suspended(),
            renderer_ready: Cell::new(false),
            gl: RefCell::new(None),
            size: Cell::new(PhysicalSize::new(0, 0)),
            scale_factor: Cell::new(1.0),
            needs_redraw: Cell::new(true),
            visible: Cell::new(false),
            binding: RefCell::new(None),
            safe_area: Cell::new(PhysicalEdges::default()),
            keyboard: Cell::new(PhysicalEdges::default()),
            light_bars: Cell::new(None),
            ime: Ime::default(),
            input: Default::default(),
            self_weak: w.clone(),
        })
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
        self.scale_factor.get()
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
        let gl = GlContext::new().map_err(|e| PlatformError::Other(e.to_string()))?;
        *self.gl.borrow_mut() = Some(gl.clone());
        Ok(gl)
    }

    /// Releases the renderer's GPU state and the GL context.
    fn drop_graphics(&self) {
        if self.renderer_ready.replace(false) {
            if let Err(e) = self.renderer.clear_graphics_context() {
                log::warn!("clearing the graphics context: {e}");
            }
        }
        if let Some(gl) = self.gl.borrow_mut().take() {
            gl.clear_window();
        }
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
            gl.set_window(native).map_err(|e| PlatformError::Other(e.to_string()))?;
            if !self.renderer_ready.get() {
                gl.make_current().map_err(|e| PlatformError::Other(e.to_string()))?;
                self.renderer.set_opengl_context(GlInterface(gl.clone()))?;
                self.renderer_ready.set(true);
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
        slint::platform::update_timers_and_animations();
        self.needs_redraw.set(true);
        self.render_if_needed();
        platform::schedule_timers();
    }

    pub(crate) fn surface_destroyed(&self) {
        if let Some(gl) = self.gl.borrow().as_ref() {
            gl.clear_window();
        }
    }

    pub(crate) fn release_gpu_resources_if_hidden(&self) {
        let hidden = self.gl.borrow().as_ref().is_none_or(|g| !g.has_window());
        if hidden && self.renderer_ready.get() {
            log::debug!("window {}: releasing GPU resources while hidden", self.id);
            self.drop_graphics();
            self.needs_redraw.set(true);
        }
    }

    pub(crate) fn can_render(&self) -> bool {
        self.renderer_ready.get() && self.gl.borrow().as_ref().is_some_and(|g| g.has_window())
    }

    /// Renders if a redraw was requested and a surface exists. Returns whether it rendered.
    pub(crate) fn render_if_needed(&self) -> bool {
        if !self.needs_redraw.get() || !self.can_render() {
            return false;
        }
        self.needs_redraw.set(false);
        if let Err(e) = self.renderer.render() {
            log::error!("window {}: rendering failed: {e}", self.id);
            let lost = self.gl.borrow().as_ref().is_some_and(|g| g.is_lost());
            if lost {
                log::warn!("window {}: EGL context lost, recreating", self.id);
                self.recover_context();
            }
            return false;
        }
        true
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
                gl.set_window(native).map_err(|e| PlatformError::Other(e.to_string()))?;
                gl.make_current().map_err(|e| PlatformError::Other(e.to_string()))?;
                self.renderer.set_opengl_context(GlInterface(gl))?;
                self.renderer_ready.set(true);
                Ok(())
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
        let size = PhysicalSize::new(width, height);
        if self.size.replace(size) != size {
            let scale = self.scale_factor.get();
            self.window.dispatch_event(WindowEvent::Resized { size: size.to_logical(scale) });
            self.update_slint_insets();
            self.request_redraw_internal();
        }
    }

    pub(crate) fn set_scale_factor(&self, scale: f32) {
        if (self.scale_factor.get() - scale).abs() > f32::EPSILON || self.window.scale_factor() != scale {
            self.scale_factor.set(scale);
            self.window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
            let size = self.size.get();
            if size.width > 0 {
                self.window.dispatch_event(WindowEvent::Resized { size: size.to_logical(scale) });
            }
            self.update_slint_insets();
            self.request_redraw_internal();
        }
    }

    pub(crate) fn set_insets(&self, safe_area: PhysicalEdges, keyboard: PhysicalEdges) {
        let safe_changed = self.safe_area.replace(safe_area) != safe_area;
        let keyboard_changed = self.keyboard.replace(keyboard) != keyboard;
        if safe_changed || keyboard_changed {
            self.update_slint_insets();
            self.request_redraw_internal();
        }
    }

    fn update_slint_insets(&self) {
        let scale = self.scale_factor.get();
        WindowInner::from_pub(&self.window).set_window_item_safe_area(self.safe_area.get().to_logical(scale));
        let k = self.keyboard.get();
        let size = self.size.get().to_logical(scale);
        let (origin, ksize) = if k.bottom > 0 {
            let h = k.bottom as f32 / scale;
            (LogicalPosition::new(0.0, size.height - h), LogicalSize::new(size.width, h))
        } else {
            (LogicalPosition::new(0.0, 0.0), LogicalSize::new(0.0, 0.0))
        };
        self.window.set_virtual_keyboard(origin, ksize, i_slint_core::InternalToken);
    }

    pub(crate) fn set_active(&self, active: bool) {
        self.window.dispatch_event(WindowEvent::WindowActiveChanged(active));
    }
}

impl WindowAdapter for AndroidWindowAdapter {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        self.size.get()
    }

    fn renderer(&self) -> &dyn slint::platform::Renderer {
        &self.renderer
    }

    fn request_redraw(&self) {
        self.request_redraw_internal();
    }

    fn set_visible(&self, visible: bool) -> Result<(), PlatformError> {
        self.visible.set(visible);
        if visible {
            self.request_redraw_internal();
        }
        Ok(())
    }

    fn update_window_properties(&self, properties: slint::platform::WindowProperties<'_>) {
        // Contrast the system bar icons with the window background.
        let c = properties.background().color();
        let luma = 0.299 * c.red() as f32 + 0.587 * c.green() as f32 + 0.114 * c.blue() as f32;
        let light = c.alpha() == 0 || luma > 127.5;
        if self.light_bars.replace(Some(light)) != Some(light) {
            if let Some(a) = self.activity() {
                let _ = with_env(|env| set_light_system_bars(env, &a, light));
            }
        }
    }

    fn internal(&self, _: i_slint_core::InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }
}

impl WindowAdapterInternal for AndroidWindowAdapter {
    fn input_method_request(&self, request: InputMethodRequest) {
        if let Some(this) = self.rc() {
            super::ime::input_method_request(&this, request);
        }
    }

    fn safe_area_inset(&self) -> PhysicalEdges {
        self.safe_area.get()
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
