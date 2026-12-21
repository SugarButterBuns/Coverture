//! Minimal EGL (1.4) bindings and the per-window OpenGL ES context handed to FemtoVG.
//!
//! Hand-written instead of `khronos-egl` so only EGL 1.4 symbols (present since API 24) are
//! referenced; GL functions are resolved at run time from `libGLESv2.so` / `eglGetProcAddress`.

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_void};
use std::num::NonZeroU32;
use std::rc::Rc;

use ndk_sys::ANativeWindow;

type EGLDisplay = *mut c_void;
type EGLConfig = *mut c_void;
type EGLContext = *mut c_void;
type EGLSurface = *mut c_void;
type EGLint = i32;
type EGLBoolean = u32;

const EGL_NONE: EGLint = 0x3038;
const EGL_RED_SIZE: EGLint = 0x3024;
const EGL_GREEN_SIZE: EGLint = 0x3023;
const EGL_BLUE_SIZE: EGLint = 0x3022;
const EGL_ALPHA_SIZE: EGLint = 0x3021;
const EGL_DEPTH_SIZE: EGLint = 0x3025;
const EGL_STENCIL_SIZE: EGLint = 0x3026;
const EGL_SURFACE_TYPE: EGLint = 0x3033;
const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
const EGL_WINDOW_BIT: EGLint = 0x0004;
const EGL_PBUFFER_BIT: EGLint = 0x0001;
const EGL_OPENGL_ES2_BIT: EGLint = 0x0004;
const EGL_OPENGL_ES3_BIT: EGLint = 0x0040;
const EGL_CONTEXT_CLIENT_VERSION: EGLint = 0x3098;
const EGL_NATIVE_VISUAL_ID: EGLint = 0x302E;
const EGL_WIDTH: EGLint = 0x3057;
const EGL_HEIGHT: EGLint = 0x3056;
const EGL_DRAW: EGLint = 0x3059;
const EGL_SUCCESS: EGLint = 0x3000;
const EGL_CONTEXT_LOST: EGLint = 0x300E;

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetDisplay(display_id: *mut c_void) -> EGLDisplay;
    fn eglInitialize(dpy: EGLDisplay, major: *mut EGLint, minor: *mut EGLint) -> EGLBoolean;
    fn eglChooseConfig(
        dpy: EGLDisplay,
        attrib_list: *const EGLint,
        configs: *mut EGLConfig,
        config_size: EGLint,
        num_config: *mut EGLint,
    ) -> EGLBoolean;
    fn eglGetConfigAttrib(dpy: EGLDisplay, config: EGLConfig, attribute: EGLint, value: *mut EGLint) -> EGLBoolean;
    fn eglCreateContext(dpy: EGLDisplay, config: EGLConfig, share: EGLContext, attrib_list: *const EGLint) -> EGLContext;
    fn eglCreateWindowSurface(dpy: EGLDisplay, config: EGLConfig, win: *mut ANativeWindow, attrib_list: *const EGLint) -> EGLSurface;
    fn eglCreatePbufferSurface(dpy: EGLDisplay, config: EGLConfig, attrib_list: *const EGLint) -> EGLSurface;
    fn eglMakeCurrent(dpy: EGLDisplay, draw: EGLSurface, read: EGLSurface, ctx: EGLContext) -> EGLBoolean;
    fn eglSwapBuffers(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
    fn eglSwapInterval(dpy: EGLDisplay, interval: EGLint) -> EGLBoolean;
    fn eglDestroySurface(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
    fn eglDestroyContext(dpy: EGLDisplay, ctx: EGLContext) -> EGLBoolean;
    fn eglGetError() -> EGLint;
    fn eglGetProcAddress(name: *const c_char) -> *const c_void;
    fn eglGetCurrentContext() -> EGLContext;
    fn eglGetCurrentSurface(readdraw: EGLint) -> EGLSurface;
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

fn egl_error(what: &str) -> BoxError {
    format!("{what} failed: EGL error {:#x}", unsafe { eglGetError() }).into()
}

struct Display {
    display: EGLDisplay,
    config: EGLConfig,
    visual_id: EGLint,
    gles3: bool,
    gles_lib: *mut c_void,
}

thread_local! {
    static DISPLAY: std::cell::OnceCell<Option<Rc<Display>>> = const { std::cell::OnceCell::new() };
}

fn display() -> Result<Rc<Display>, BoxError> {
    DISPLAY.with(|d| d.get_or_init(|| init_display().map_err(|e| log::error!("EGL init: {e}")).ok()).clone())
        .ok_or_else(|| "EGL is unavailable".into())
}

fn init_display() -> Result<Rc<Display>, BoxError> {
    unsafe {
        let display = eglGetDisplay(std::ptr::null_mut());
        if display.is_null() {
            return Err(egl_error("eglGetDisplay"));
        }
        let (mut major, mut minor) = (0, 0);
        if eglInitialize(display, &mut major, &mut minor) == 0 {
            return Err(egl_error("eglInitialize"));
        }
        // FemtoVG needs a stencil buffer for path filling; no depth buffer.
        let choose = |renderable: EGLint| -> Option<EGLConfig> {
            let attribs = [
                EGL_SURFACE_TYPE,
                EGL_WINDOW_BIT | EGL_PBUFFER_BIT,
                EGL_RENDERABLE_TYPE,
                renderable,
                EGL_RED_SIZE,
                8,
                EGL_GREEN_SIZE,
                8,
                EGL_BLUE_SIZE,
                8,
                EGL_ALPHA_SIZE,
                8,
                EGL_DEPTH_SIZE,
                0,
                EGL_STENCIL_SIZE,
                8,
                EGL_NONE,
            ];
            let mut configs = [std::ptr::null_mut(); 16];
            let mut n = 0;
            if eglChooseConfig(display, attribs.as_ptr(), configs.as_mut_ptr(), configs.len() as i32, &mut n) == 0 || n == 0 {
                return None;
            }
            // Prefer an exact RGBA8888 match (some drivers list deeper formats first).
            let exact = configs[..n as usize].iter().copied().find(|&c| {
                let attr = |a| {
                    let mut v = 0;
                    eglGetConfigAttrib(display, c, a, &mut v);
                    v
                };
                attr(EGL_RED_SIZE) == 8 && attr(EGL_GREEN_SIZE) == 8 && attr(EGL_BLUE_SIZE) == 8 && attr(EGL_ALPHA_SIZE) == 8
            });
            Some(exact.unwrap_or(configs[0]))
        };
        let (config, gles3) = match choose(EGL_OPENGL_ES3_BIT) {
            Some(c) => (c, true),
            None => (choose(EGL_OPENGL_ES2_BIT).ok_or_else(|| egl_error("eglChooseConfig"))?, false),
        };
        let mut visual_id = 0;
        eglGetConfigAttrib(display, config, EGL_NATIVE_VISUAL_ID, &mut visual_id);
        let gles_lib = libc::dlopen(c"libGLESv2.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        log::info!("EGL {major}.{minor} initialized (GLES{} config, visual {visual_id:#x})", if gles3 { 3 } else { 2 });
        Ok(Rc::new(Display { display, config, visual_id, gles3, gles_lib }))
    }
}

/// An OpenGL ES context with an optional window surface. Without a window surface (the
/// Android surface was destroyed), a 1×1 pbuffer keeps the context current-able, so GPU
/// resources (textures, glyph atlases) survive backgrounding.
pub(crate) struct GlContext {
    display: Rc<Display>,
    context: EGLContext,
    pbuffer: EGLSurface,
    window_surface: Cell<EGLSurface>,
    native_window: Cell<*mut ANativeWindow>,
    lost: Cell<bool>,
}

impl GlContext {
    pub(crate) fn new() -> Result<Rc<Self>, BoxError> {
        let display = display()?;
        unsafe {
            let mut context = std::ptr::null_mut();
            for version in if display.gles3 { &[3, 2][..] } else { &[2][..] } {
                let attribs = [EGL_CONTEXT_CLIENT_VERSION, *version, EGL_NONE];
                context = eglCreateContext(display.display, display.config, std::ptr::null_mut(), attribs.as_ptr());
                if !context.is_null() {
                    break;
                }
            }
            if context.is_null() {
                return Err(egl_error("eglCreateContext"));
            }
            let pb_attribs = [EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE];
            let pbuffer = eglCreatePbufferSurface(display.display, display.config, pb_attribs.as_ptr());
            if pbuffer.is_null() {
                let e = egl_error("eglCreatePbufferSurface");
                eglDestroyContext(display.display, context);
                return Err(e);
            }
            Ok(Rc::new(Self {
                display,
                context,
                pbuffer,
                window_surface: Cell::new(std::ptr::null_mut()),
                native_window: Cell::new(std::ptr::null_mut()),
                lost: Cell::new(false),
            }))
        }
    }

    /// Whether the context was lost (`EGL_CONTEXT_LOST`) and must be recreated.
    pub(crate) fn is_lost(&self) -> bool {
        self.lost.get()
    }

    pub(crate) fn has_window(&self) -> bool {
        !self.window_surface.get().is_null()
    }

    /// Attaches the context to `window` (takes ownership of one reference to it).
    pub(crate) fn set_window(&self, window: *mut ANativeWindow) -> Result<(), BoxError> {
        self.clear_window();
        unsafe {
            ndk_sys::ANativeWindow_setBuffersGeometry(window, 0, 0, self.display.visual_id);
            let attribs = [EGL_NONE];
            let surface = eglCreateWindowSurface(self.display.display, self.display.config, window, attribs.as_ptr());
            if surface.is_null() {
                ndk_sys::ANativeWindow_release(window);
                return Err(egl_error("eglCreateWindowSurface"));
            }
            self.window_surface.set(surface);
            self.native_window.set(window);
            if eglMakeCurrent(self.display.display, surface, surface, self.context) != 0 {
                eglSwapInterval(self.display.display, 1);
            }
        }
        Ok(())
    }

    /// Destroys the window surface (before the Android surface goes away).
    pub(crate) fn clear_window(&self) {
        let surface = self.window_surface.replace(std::ptr::null_mut());
        let window = self.native_window.replace(std::ptr::null_mut());
        unsafe {
            if !surface.is_null() {
                if eglGetCurrentSurface(EGL_DRAW) == surface {
                    eglMakeCurrent(self.display.display, self.pbuffer, self.pbuffer, self.context);
                }
                eglDestroySurface(self.display.display, surface);
            }
            if !window.is_null() {
                ndk_sys::ANativeWindow_release(window);
            }
        }
    }

    /// Destroys the window surface but hands back the native window (for context recovery).
    pub(crate) fn take_native_window(&self) -> Option<*mut ANativeWindow> {
        let window = self.native_window.replace(std::ptr::null_mut());
        let surface = self.window_surface.replace(std::ptr::null_mut());
        unsafe {
            if !surface.is_null() {
                if eglGetCurrentSurface(EGL_DRAW) == surface {
                    eglMakeCurrent(self.display.display, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
                }
                eglDestroySurface(self.display.display, surface);
            }
        }
        (!window.is_null()).then_some(window)
    }

    /// The window size in physical pixels, if attached.
    pub(crate) fn window_size(&self) -> Option<(u32, u32)> {
        let w = self.native_window.get();
        if w.is_null() {
            return None;
        }
        unsafe {
            let (width, height) = (ndk_sys::ANativeWindow_getWidth(w), ndk_sys::ANativeWindow_getHeight(w));
            (width > 0 && height > 0).then_some((width as u32, height as u32))
        }
    }

    pub(crate) fn make_current(&self) -> Result<(), BoxError> {
        let target = if self.window_surface.get().is_null() { self.pbuffer } else { self.window_surface.get() };
        unsafe {
            if eglGetCurrentContext() == self.context && eglGetCurrentSurface(EGL_DRAW) == target {
                return Ok(());
            }
            if eglMakeCurrent(self.display.display, target, target, self.context) == 0 {
                if eglGetError() == EGL_CONTEXT_LOST {
                    self.lost.set(true);
                }
                return Err(egl_error("eglMakeCurrent"));
            }
        }
        Ok(())
    }

    fn swap(&self) -> Result<(), BoxError> {
        let surface = self.window_surface.get();
        if surface.is_null() {
            return Ok(());
        }
        unsafe {
            if eglSwapBuffers(self.display.display, surface) == 0 {
                let e = eglGetError();
                if e == EGL_CONTEXT_LOST {
                    self.lost.set(true);
                }
                if e != EGL_SUCCESS {
                    return Err(format!("eglSwapBuffers failed: EGL error {e:#x}").into());
                }
            }
        }
        Ok(())
    }

    fn proc_address(&self, name: &CStr) -> *const c_void {
        unsafe {
            if !self.display.gles_lib.is_null() {
                let p = libc::dlsym(self.display.gles_lib, name.as_ptr());
                if !p.is_null() {
                    return p as *const c_void;
                }
            }
            eglGetProcAddress(name.as_ptr())
        }
    }
}

impl Drop for GlContext {
    fn drop(&mut self) {
        self.clear_window();
        unsafe {
            if eglGetCurrentContext() == self.context {
                eglMakeCurrent(self.display.display, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            }
            eglDestroySurface(self.display.display, self.pbuffer);
            eglDestroyContext(self.display.display, self.context);
        }
    }
}

/// The `OpenGLInterface` given to the FemtoVG renderer (shares the context with the window
/// adapter, which manages its surface).
pub(crate) struct GlInterface(pub(crate) Rc<GlContext>);

unsafe impl i_slint_renderer_femtovg::opengl::OpenGLInterface for GlInterface {
    fn ensure_current(&self) -> Result<(), BoxError> {
        self.0.make_current()
    }

    fn swap_buffers(&self) -> Result<(), BoxError> {
        self.0.swap()
    }

    fn resize(&self, _width: NonZeroU32, _height: NonZeroU32) -> Result<(), BoxError> {
        Ok(())
    }

    fn get_proc_address(&self, name: &CStr) -> *const c_void {
        self.0.proc_address(name)
    }
}
