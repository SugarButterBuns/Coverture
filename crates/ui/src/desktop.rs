//! A desktop window (winit), drawn in software. For development: the app itself is for Android.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent as WinitEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy as WinitProxy};
use winit::keyboard::{Key as WinitKey, NamedKey};
use winit::window::{Window as NativeWindow, WindowId};

use crate::render::soft::SoftRenderer;
use crate::runtime::{EventLoopError, EventLoopProxy, Platform, PlatformError, set_platform};
use crate::types::{PhysicalSize, Point};
use crate::window::{Key, Modifiers, PointerKind, TouchPhase, WeakWindow, Window, WindowAdapter, WindowEvent};

type Job = Box<dyn FnOnce() + Send>;
type Surface = softbuffer::Surface<Rc<NativeWindow>, Rc<NativeWindow>>;

struct Native {
    window: Rc<NativeWindow>,
    surface: Surface,
}

struct Adapter {
    window: WeakWindow,
    native: RefCell<Option<Native>>,
    visible: Cell<bool>,
    pointer: Cell<Point>,
    down: Cell<bool>,
}

impl WindowAdapter for Adapter {
    fn request_redraw(&self) {
        if let Some(n) = &*self.native.borrow() {
            n.window.request_redraw();
        }
    }
    fn set_visible(&self, visible: bool) {
        self.visible.set(visible);
        if let Some(n) = &*self.native.borrow() {
            n.window.set_visible(visible);
        }
    }
}

struct Proxy(WinitProxy<Job>);
impl EventLoopProxy for Proxy {
    fn invoke(&self, f: Job) -> Result<(), EventLoopError> {
        self.0.send_event(f).map_err(|_| EventLoopError)
    }
}

struct Desktop {
    start: Instant,
    event_loop: Cell<Option<EventLoop<Job>>>,
    adapters: Rc<RefCell<Vec<Rc<Adapter>>>>,
}

/// Installs the desktop platform on this thread.
pub(crate) fn install() -> Result<(), PlatformError> {
    let event_loop = EventLoop::<Job>::with_user_event().build().map_err(|e| PlatformError(e.to_string()))?;
    let proxy = Proxy(event_loop.create_proxy());
    let d = Desktop { start: Instant::now(), event_loop: Cell::new(Some(event_loop)), adapters: Rc::default() };
    set_platform(Rc::new(d), Some(Box::new(proxy)))
}

impl Platform for Desktop {
    fn create_window(&self, window: &Window) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let a = Rc::new(Adapter {
            window: window.downgrade(),
            native: RefCell::new(None),
            visible: Cell::new(false),
            pointer: Cell::default(),
            down: Cell::new(false),
        });
        self.adapters.borrow_mut().push(a.clone());
        Ok(a)
    }
    fn now(&self) -> Duration {
        self.start.elapsed()
    }
    fn run_event_loop(&self) -> Result<(), PlatformError> {
        let l = self.event_loop.take().ok_or_else(|| PlatformError("the event loop already ran".into()))?;
        let mut app = App {
            adapters: self.adapters.clone(),
            start: self.start,
            renderer: SoftRenderer::new(),
            mods: Modifiers::default(),
            ids: HashMap::new(),
        };
        l.run_app(&mut app).map_err(|e| PlatformError(e.to_string()))
    }
    fn set_clipboard(&self, text: &str) {
        if let Err(e) = arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            log::warn!("clipboard: {e}");
        }
    }
    fn clipboard(&self) -> Option<String> {
        arboard::Clipboard::new().and_then(|mut c| c.get_text()).ok()
    }
}

struct App {
    adapters: Rc<RefCell<Vec<Rc<Adapter>>>>,
    start: Instant,
    renderer: SoftRenderer,
    mods: Modifiers,
    ids: HashMap<WindowId, Rc<Adapter>>,
}

impl App {
    /// Native windows can only be made while the loop runs, so they follow on demand.
    fn create_missing(&mut self, l: &ActiveEventLoop) {
        let missing: Vec<_> =
            self.adapters.borrow().iter().filter(|a| a.visible.get() && a.native.borrow().is_none()).cloned().collect();
        for a in missing {
            let Some(w) = a.window.upgrade() else { continue };
            let attrs = NativeWindow::default_attributes().with_title("Coverture").with_inner_size(LogicalSize::new(412.0, 915.0));
            let native = match l.create_window(attrs) {
                Ok(n) => Rc::new(n),
                Err(e) => return log::error!("creating a window failed: {e}"),
            };
            let surface = softbuffer::Context::new(native.clone()).and_then(|c| softbuffer::Surface::new(&c, native.clone()));
            let surface = match surface {
                Ok(s) => s,
                Err(e) => return log::error!("creating a surface failed: {e}"),
            };
            let size = native.inner_size();
            w.set_scale_factor(native.scale_factor() as f32);
            w.set_size(PhysicalSize::new(size.width.max(1), size.height.max(1)));
            self.ids.insert(native.id(), a.clone());
            native.request_redraw();
            *a.native.borrow_mut() = Some(Native { window: native, surface });
        }
    }

    fn draw(&mut self, a: &Adapter, w: &Window) {
        let scene = w.build();
        let px = self.renderer.render(&scene);
        let mut native = a.native.borrow_mut();
        let Some(n) = native.as_mut() else { return };
        let (Some(sw), Some(sh)) = (NonZeroU32::new(scene.size.width), NonZeroU32::new(scene.size.height)) else { return };
        let shown = n.surface.resize(sw, sh).and_then(|()| {
            let mut b = n.surface.buffer_mut()?;
            for (o, p) in b.iter_mut().zip(px.as_chunks::<4>().0) {
                *o = (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32;
            }
            b.present()
        });
        if let Err(e) = shown {
            log::error!("showing a frame failed: {e}");
        }
    }
}

impl ApplicationHandler<Job> for App {
    fn resumed(&mut self, l: &ActiveEventLoop) {
        self.create_missing(l);
    }
    fn user_event(&mut self, _: &ActiveEventLoop, job: Job) {
        job();
    }
    fn about_to_wait(&mut self, l: &ActiveEventLoop) {
        crate::update_timers();
        self.create_missing(l);
        l.set_control_flow(match crate::duration_until_next_timer() {
            Some(d) => ControlFlow::WaitUntil(Instant::now() + d),
            None => ControlFlow::Wait,
        });
    }
    fn window_event(&mut self, l: &ActiveEventLoop, id: WindowId, e: WinitEvent) {
        let Some(a) = self.ids.get(&id).cloned() else { return };
        let Some(w) = a.window.upgrade() else { return };
        let time = self.start.elapsed();
        let pointer = |kind, phase, pos| {
            w.dispatch(WindowEvent::Pointer { kind, phase, pos, time });
        };
        let logical = |x: f64, y: f64| Point::new(x as f32 / w.scale_factor(), y as f32 / w.scale_factor());
        match e {
            WinitEvent::CloseRequested => l.exit(),
            WinitEvent::RedrawRequested => self.draw(&a, &w),
            WinitEvent::Resized(s) if s.width > 0 && s.height > 0 => w.set_size(PhysicalSize::new(s.width, s.height)),
            WinitEvent::ScaleFactorChanged { scale_factor, .. } => w.set_scale_factor(scale_factor as f32),
            WinitEvent::ModifiersChanged(m) => {
                self.mods = Modifiers { shift: m.state().shift_key(), ctrl: m.state().control_key() };
            }
            WinitEvent::CursorMoved { position, .. } => {
                let p = logical(position.x, position.y);
                a.pointer.set(p);
                if a.down.get() {
                    pointer(PointerKind::Mouse, TouchPhase::Move, p);
                } else {
                    w.dispatch(WindowEvent::Hover(Some(p)));
                }
            }
            WinitEvent::CursorLeft { .. } => {
                w.dispatch(WindowEvent::Hover(None));
            }
            WinitEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                match button {
                    MouseButton::Left => {
                        a.down.set(pressed);
                        pointer(PointerKind::Mouse, if pressed { TouchPhase::Down } else { TouchPhase::Up }, a.pointer.get());
                    }
                    MouseButton::Right if pressed => pointer(PointerKind::MouseSecondary, TouchPhase::Down, a.pointer.get()),
                    _ => {}
                }
            }
            WinitEvent::Touch(t) => {
                let phase = match t.phase {
                    winit::event::TouchPhase::Started => TouchPhase::Down,
                    winit::event::TouchPhase::Moved => TouchPhase::Move,
                    winit::event::TouchPhase::Ended => TouchPhase::Up,
                    winit::event::TouchPhase::Cancelled => TouchPhase::Cancel,
                };
                pointer(PointerKind::Touch(t.id as i32), phase, logical(t.location.x, t.location.y));
            }
            WinitEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x * 64.0, y * 64.0),
                    MouseScrollDelta::PixelDelta(p) => {
                        let p = logical(p.x, p.y);
                        (p.x, p.y)
                    }
                };
                w.dispatch(WindowEvent::Wheel { pos: a.pointer.get(), dx, dy });
            }
            WinitEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let key = match &event.logical_key {
                    WinitKey::Character(c) => Key::Text(c.to_string()),
                    WinitKey::Named(n) => match n {
                        NamedKey::Space => Key::Text(" ".into()),
                        NamedKey::Enter => Key::Enter,
                        NamedKey::Backspace => Key::Backspace,
                        NamedKey::Delete => Key::Delete,
                        NamedKey::ArrowLeft => Key::Left,
                        NamedKey::ArrowRight => Key::Right,
                        NamedKey::ArrowUp => Key::Up,
                        NamedKey::ArrowDown => Key::Down,
                        NamedKey::Home => Key::Home,
                        NamedKey::End => Key::End,
                        NamedKey::Tab => Key::Tab,
                        NamedKey::Escape => Key::Escape,
                        _ => return,
                    },
                    _ => return,
                };
                w.dispatch(WindowEvent::Key(key, self.mods));
            }
            _ => {}
        }
    }
}
