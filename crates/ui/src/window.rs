//! A window: its view function, frame building, and everything that happens on touch, mouse and
//! key input.
//!
//! Input is matched against the areas ([`Region`]) of the last frame, topmost first, down to the
//! first opaque one. One gesture has one owner: a tap target, or, once the finger moved further
//! than [`SLOP`], the topmost area that wants a drag in that direction. When a drag wins, the tap
//! is off for good, so a swipe can never end as a click on something. The same goes for a swipe that
//! nothing wants, once it is longer than [`TAP_REACH`].

use std::any::Any;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::anim::{Scroll, Tween, Velocity};
use crate::runtime::{self, PlatformError, Timer, TimerMode};
use crate::scene::Scene;
use crate::types::{Insets, PhysicalSize, Point, Rect};
use crate::ui::{Axis, Drag, DragEvent, DragPhase, Id, Region, Ui};

/// How far a finger moves before a touch becomes a drag.
pub const SLOP: f32 = 8.0;
/// How far a finger may stray and still tap, when nothing takes the movement as a drag.
const TAP_REACH: f32 = 24.0;
const LONG_PRESS: Duration = Duration::from_millis(500);
/// In a list, a touch only looks pressed after this long: most are the start of a scroll.
const PRESS_DELAY: Duration = Duration::from_millis(80);
/// How long a quick tap stays lit.
const FLASH: Duration = Duration::from_millis(100);
const DOUBLE_CLICK: Duration = Duration::from_millis(300);

/// The native side of a window.
pub trait WindowAdapter {
    /// Draw a frame soon (at the next display refresh): call [`Window::build`] and render it.
    fn request_redraw(&self);
    fn set_visible(&self, _visible: bool) {}
    fn ime_request(&self, _request: ImeRequest) {}
    fn as_any(&self) -> Option<&dyn Any> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    /// A finger, by the system's pointer id.
    Touch(i32),
    Mouse,
    /// The secondary mouse button: acts as a long press.
    MouseSecondary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Text(String),
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Tab,
    Escape,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
}

/// Input, with positions in logical pixels and times on the interface clock.
#[derive(Clone, Debug)]
pub enum WindowEvent {
    Pointer { kind: PointerKind, phase: TouchPhase, pos: Point, time: Duration },
    /// The mouse moved with no button down (`None`: it left the window).
    Hover(Option<Point>),
    Wheel { pos: Point, dx: f32, dy: f32 },
    Key(Key, Modifiers),
}

/// What a text field holds: the text (with the part still being composed), the selection and the
/// composed part, as byte offsets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImeState {
    pub text: String,
    pub selection: Range<usize>,
    pub compose: Option<Range<usize>>,
    pub single_line: bool,
    /// Asks for a number keyboard.
    pub number: bool,
}

/// What the on-screen keyboard has to know.
#[derive(Clone, Debug)]
pub enum ImeRequest {
    /// A field got focus: show the keyboard.
    Enable(ImeState),
    /// The field changed other than by the keyboard.
    Update(ImeState),
    Disable,
}

struct Press {
    kind: PointerKind,
    start: Point,
    pos: Point,
    /// What was under the finger, topmost first, down to the first opaque area.
    under: Vec<Region>,
    /// The tap target; cleared once the gesture is something else.
    target: Option<Id>,
    /// When the target starts to look pressed.
    show_at: Duration,
    velocity: Velocity,
    active: Option<Active>,
}

#[derive(Clone)]
enum Active {
    Drag { drag: Drag, start: Point },
    Scroll { scroll: Rc<Scroll>, axis: Axis, last: Point },
    /// A mouse selecting text.
    Select(Id),
}

type View = Rc<dyn Fn(&mut Ui)>;
type OnSystemDark = Rc<dyn Fn(bool)>;
type KeyHandler = Rc<dyn Fn(&Key, Modifiers) -> bool>;
type Seen<T> = RefCell<HashMap<Id, (T, u64)>>;

pub(crate) struct WindowInner {
    adapter: OnceCell<Rc<dyn WindowAdapter>>,
    pub size: Cell<PhysicalSize>,
    scale: Cell<f32>,
    pub safe_area: Cell<Insets>,
    pub keyboard: Cell<f32>,
    system_dark: Cell<bool>,
    on_system_dark: RefCell<Option<OnSystemDark>>,
    view: RefCell<Option<View>>,
    key_handler: RefCell<Option<KeyHandler>>,
    pub anims: Seen<Tween>,
    pub states: Seen<Rc<dyn Any>>,
    pub frame: Cell<u64>,
    dirty: Cell<bool>,
    regions: RefCell<Vec<Region>>,
    press: RefCell<Option<Press>>,
    flash: Cell<Option<(Id, Duration)>>,
    last_click: Cell<Option<(Id, Duration)>>,
    pub hovered: Cell<Option<Id>>,
    pub focus: Cell<Option<Id>>,
    long_press: Timer,
    wake: Timer,
}

impl WindowInner {
    /// Asks the host for a frame, once until that frame is built.
    pub fn request_redraw(&self) {
        if !self.dirty.replace(true)
            && let Some(a) = self.adapter.get()
        {
            a.request_redraw();
        }
    }
    pub fn adapter(&self) -> Option<&Rc<dyn WindowAdapter>> {
        self.adapter.get()
    }

    /// Whether `id` looks pressed at `now`, and when to look again.
    pub fn is_pressed(&self, id: Id, now: Duration) -> (bool, Option<Duration>) {
        if let Some(p) = &*self.press.borrow()
            && p.target == Some(id)
        {
            let inside = p.under.iter().find(|r| r.id == id).is_some_and(|r| r.rect.contains(p.pos));
            return if !inside {
                (false, None)
            } else if now >= p.show_at {
                (true, None)
            } else {
                (false, Some(p.show_at - now))
            };
        }
        match self.flash.get() {
            Some((f, until)) if f == id && now < until => (true, Some(until - now)),
            _ => (false, None),
        }
    }

    fn under(&self, pos: Point) -> Vec<Region> {
        let mut out = Vec::new();
        for r in self.regions.borrow().iter().rev().filter(|r| r.rect.contains(pos)) {
            out.push(r.clone());
            if r.opaque {
                break;
            }
        }
        out
    }

    fn region(&self, id: Id) -> Option<Region> {
        self.regions.borrow().iter().rev().find(|r| r.id == id).cloned()
    }

    fn pointer(self: &Rc<Self>, kind: PointerKind, phase: TouchPhase, pos: Point, time: Duration) {
        match phase {
            TouchPhase::Down => self.down(kind, pos, time),
            TouchPhase::Move => self.moved(kind, pos, time),
            TouchPhase::Up => self.up(kind, pos, time),
            TouchPhase::Cancel => {
                if self.press.borrow().as_ref().is_some_and(|p| p.kind == kind) {
                    self.cancel();
                }
            }
        }
        self.request_redraw();
    }

    fn down(self: &Rc<Self>, kind: PointerKind, pos: Point, time: Duration) {
        // The first finger owns the gesture; others are ignored until it is lifted.
        if self.press.borrow().is_some() {
            return;
        }
        let under = self.under(pos);
        if kind == PointerKind::MouseSecondary {
            if let Some(f) = under.iter().find(|r| r.is_target()).and_then(|r| r.long_press.clone()) {
                f();
            }
            return;
        }
        // A finger on a moving list stops it, and is not a tap on whatever row is there.
        let mut caught = false;
        for (s, _) in under.iter().filter_map(|r| r.scroll.as_ref()) {
            caught |= s.is_moving();
            s.stop();
        }
        let target = under.iter().find(|r| r.is_target()).filter(|_| !caught).cloned();
        let in_list = under.iter().any(|r| r.scroll.as_ref().is_some_and(|(s, _)| s.can_scroll()));
        let mut velocity = Velocity::default();
        velocity.push(time, pos.x, pos.y);
        let mut active = None;
        if let Some(t) = &target {
            if t.text && kind == PointerKind::Mouse {
                self.focus_field(t.id);
                crate::edit::point(self, t.id, pos, crate::edit::PointAction::Place);
                active = Some(Active::Select(t.id));
            } else if let Some(d) = t.drag.clone().filter(|d| d.immediate) {
                active = Some(Active::Drag { drag: d, start: pos });
            } else if t.long_press.is_some() || t.text {
                let me = Rc::downgrade(self);
                self.long_press.start(TimerMode::SingleShot, runtime::platform().map_or(LONG_PRESS, |p| p.long_press()), move || {
                    if let Some(w) = me.upgrade() {
                        w.long_pressed();
                    }
                });
            }
        }
        *self.press.borrow_mut() = Some(Press {
            kind,
            start: pos,
            pos,
            under,
            target: target.map(|t| t.id),
            show_at: if in_list { runtime::now() + PRESS_DELAY } else { Duration::ZERO },
            velocity,
            active: active.clone(),
        });
        self.flash.set(None);
        if let Some(Active::Drag { drag, start }) = active {
            (drag.handler)(&DragEvent { phase: DragPhase::Start, start, pos, velocity: Point::default() });
        }
    }

    fn long_pressed(self: &Rc<Self>) {
        let (id, pos) = {
            let mut p = self.press.borrow_mut();
            let Some(p) = p.as_mut() else { return };
            // Taken: lifting the finger is no tap any more.
            let Some(id) = p.target.take() else { return };
            (id, p.pos)
        };
        if let Some(r) = self.region(id) {
            if r.text {
                self.focus_field(id);
                crate::edit::point(self, id, pos, crate::edit::PointAction::Word);
            } else if let Some(f) = r.long_press {
                f();
            }
        }
        self.request_redraw();
    }

    fn moved(self: &Rc<Self>, kind: PointerKind, pos: Point, time: Duration) {
        let mut cancelled = None;
        let step = {
            let mut guard = self.press.borrow_mut();
            let Some(p) = guard.as_mut().filter(|p| p.kind == kind) else { return };
            p.pos = pos;
            p.velocity.push(time, pos.x, pos.y);
            let d = pos - p.start;
            let undecided = match &p.active {
                None => true,
                // A slider in a page: moving clearly the other way scrolls the page instead.
                Some(Active::Drag { drag, start }) => {
                    drag.immediate && drag.axis != Axis::Both && *start == p.start && !along(drag.axis, d)
                }
                _ => false,
            };
            if undecided && d.x.hypot(d.y) > SLOP {
                let current = p.active.clone();
                let axis = if d.x.abs() > d.y.abs() { Axis::X } else { Axis::Y };
                if let Some(won) = p.under.iter().find_map(|r| wants(r, axis, d)) {
                    self.long_press.stop();
                    p.target = None;
                    // Movement counts from where the slop was used up, so nothing jumps.
                    let len = d.x.hypot(d.y);
                    let from = Point::new(p.start.x + d.x / len * SLOP, p.start.y + d.y / len * SLOP);
                    p.active = Some(match won {
                        Active::Drag { drag, .. } => Active::Drag { drag, start: from },
                        Active::Scroll { scroll, axis, .. } => Active::Scroll { scroll, axis, last: from },
                        s => s,
                    });
                    if let Some(Active::Drag { drag, start }) = current {
                        cancelled = Some((drag, start));
                    }
                    if let Some(Active::Drag { drag, start }) = p.active.clone() {
                        let e = DragEvent { phase: DragPhase::Start, start, pos: start, velocity: Point::default() };
                        drop(guard);
                        if let Some((d, start)) = cancelled {
                            (d.handler)(&DragEvent { phase: DragPhase::Cancel, start, pos, velocity: Point::default() });
                        }
                        (drag.handler)(&e);
                        (drag.handler)(&DragEvent { phase: DragPhase::Move, pos, ..e });
                        return;
                    }
                }
            }
            match &mut p.active {
                Some(Active::Scroll { scroll, axis, last }) => {
                    let by = if *axis == Axis::X { last.x - pos.x } else { last.y - pos.y };
                    *last = pos;
                    scroll.drag_by(by);
                    None
                }
                a => {
                    // Off the target for good once the finger left it or went too far for a tap
                    // (rows are wide), with nothing to drag.
                    if a.is_none()
                        && let Some(id) = p.target
                        && (d.x.hypot(d.y) > TAP_REACH
                            || !p.under.iter().any(|r| r.id == id && r.rect.inset(-SLOP, -SLOP).contains(pos)))
                    {
                        p.target = None;
                        self.long_press.stop();
                    }
                    a.clone()
                }
            }
        };
        // Handlers run with nothing borrowed: they may change any state, windows included.
        if let Some((d, start)) = cancelled {
            (d.handler)(&DragEvent { phase: DragPhase::Cancel, start, pos, velocity: Point::default() });
        }
        match step {
            Some(Active::Drag { drag, start }) => {
                (drag.handler)(&DragEvent { phase: DragPhase::Move, start, pos, velocity: Point::default() })
            }
            Some(Active::Select(id)) => crate::edit::point(self, id, pos, crate::edit::PointAction::Extend),
            _ => {}
        }
    }

    fn up(self: &Rc<Self>, kind: PointerKind, pos: Point, time: Duration) {
        if !self.press.borrow().as_ref().is_some_and(|p| p.kind == kind) {
            return;
        }
        // The last stretch may only be in the release (a very fast swipe).
        if self.press.borrow().as_ref().is_some_and(|p| p.pos != pos) {
            self.moved(kind, pos, time);
        }
        self.long_press.stop();
        let Some(p) = self.press.borrow_mut().take() else { return };
        let (vx, vy) = p.velocity.estimate(time);
        match p.active {
            Some(Active::Scroll { scroll, axis, .. }) => return scroll.fling(-if axis == Axis::X { vx } else { vy }),
            Some(Active::Select(_)) => return,
            Some(Active::Drag { drag, start }) => {
                (drag.handler)(&DragEvent { phase: DragPhase::End, start, pos, velocity: Point::new(vx, vy) });
                // An immediate drag that never moved is also a tap, if the area wants one.
                if !drag.immediate || (pos - p.start).x.hypot((pos - p.start).y) > SLOP {
                    return;
                }
            }
            None => {}
        }
        let Some(id) = p.target else { return };
        // The area as it is now: gone (a closed dialog) means there is nothing to tap.
        let Some(r) = self.region(id).filter(|r| r.rect.inset(-SLOP, -SLOP).contains(pos)) else { return };
        let now = runtime::now();
        self.flash.set(Some((id, now + FLASH)));
        if r.text {
            self.focus_field(id);
            let double = self.last_click.replace(Some((id, now))).is_some_and(|(l, t)| l == id && now - t < DOUBLE_CLICK);
            let action = if double { crate::edit::PointAction::Word } else { crate::edit::PointAction::Place };
            crate::edit::point(self, id, pos, action);
            return;
        }
        if let Some(f) = r.double_click
            && self.last_click.get().is_some_and(|(l, t)| l == id && now - t < DOUBLE_CLICK)
        {
            self.last_click.set(None);
            return f();
        }
        self.last_click.set(Some((id, now)));
        if let Some(f) = r.click {
            f();
        }
    }

    /// Ends the current gesture without any effect.
    fn cancel(&self) {
        self.long_press.stop();
        let Some(p) = self.press.borrow_mut().take() else { return };
        if let Some(Active::Drag { drag, start }) = p.active {
            (drag.handler)(&DragEvent { phase: DragPhase::Cancel, start, pos: p.pos, velocity: Point::default() });
        }
    }

    fn hover(&self, pos: Option<Point>) {
        let over = pos.and_then(|p| self.under(p).into_iter().find(Region::is_target)).map(|r| r.id);
        if self.hovered.replace(over) != over {
            self.request_redraw();
        }
    }

    fn wheel(&self, pos: Point, dx: f32, dy: f32) {
        for r in self.under(pos) {
            if let Some((s, axis)) = &r.scroll
                && s.wheel(-if *axis == Axis::X && dx != 0.0 { dx } else { dy })
            {
                return self.request_redraw();
            }
        }
    }

    pub fn focus_field(&self, id: Id) {
        if self.focus.replace(Some(id)) != Some(id) {
            crate::edit::focused(self, id);
            self.request_redraw();
        }
    }
    pub fn blur(&self) {
        if self.focus.take().is_some() {
            if let Some(a) = self.adapter.get() {
                a.ime_request(ImeRequest::Disable);
            }
            self.request_redraw();
        }
    }
}

fn along(axis: Axis, d: Point) -> bool {
    match axis {
        Axis::X => d.x.abs() >= d.y.abs(),
        Axis::Y => d.y.abs() >= d.x.abs(),
        Axis::Both => true,
    }
}

/// What `r` does with a drag along `axis`, if anything.
fn wants(r: &Region, axis: Axis, d: Point) -> Option<Active> {
    if let Some(drag) = &r.drag
        && (drag.axis == axis || drag.axis == Axis::Both)
        && drag.accept.as_ref().is_none_or(|f| f(d.x, d.y))
    {
        return Some(Active::Drag { drag: drag.clone(), start: Point::default() });
    }
    match &r.scroll {
        Some((s, a)) if *a == axis && s.can_scroll() => {
            Some(Active::Scroll { scroll: s.clone(), axis, last: Point::default() })
        }
        _ => None,
    }
}

/// A handle to a window; clones refer to the same one.
#[derive(Clone)]
pub struct Window(pub(crate) Rc<WindowInner>);

/// A handle that does not keep the window alive.
#[derive(Clone)]
pub struct WeakWindow(Weak<WindowInner>);

impl WeakWindow {
    pub fn upgrade(&self) -> Option<Window> {
        self.0.upgrade().map(Window)
    }
}

impl Window {
    pub fn new() -> Result<Window, PlatformError> {
        #[cfg(feature = "desktop")]
        if !runtime::has_platform() {
            crate::desktop::install()?;
        }
        let platform = runtime::platform().ok_or_else(|| PlatformError("no platform is installed".into()))?;
        let w = Window(Rc::new(WindowInner {
            adapter: OnceCell::new(),
            size: Cell::new(PhysicalSize::new(1, 1)),
            scale: Cell::new(1.0),
            safe_area: Cell::default(),
            keyboard: Cell::new(0.0),
            system_dark: Cell::new(false),
            on_system_dark: RefCell::new(None),
            view: RefCell::new(None),
            key_handler: RefCell::new(None),
            anims: RefCell::default(),
            states: RefCell::default(),
            frame: Cell::new(0),
            dirty: Cell::new(false),
            regions: RefCell::default(),
            press: RefCell::default(),
            flash: Cell::default(),
            last_click: Cell::default(),
            hovered: Cell::default(),
            focus: Cell::default(),
            long_press: Timer::default(),
            wake: Timer::default(),
        }));
        let adapter = platform.create_window(&w)?;
        let _ = w.0.adapter.set(adapter);
        runtime::register_window(&w.0);
        Ok(w)
    }

    pub fn downgrade(&self) -> WeakWindow {
        WeakWindow(Rc::downgrade(&self.0))
    }
    pub fn adapter(&self) -> Rc<dyn WindowAdapter> {
        self.0.adapter.get().expect("set in new()").clone()
    }

    /// The function that builds every frame. It should hold the state weakly if the state owns
    /// this window.
    pub fn set_view(&self, view: impl Fn(&mut Ui) + 'static) {
        *self.0.view.borrow_mut() = Some(Rc::new(view));
        self.0.request_redraw();
    }
    /// Gets the keys no text field used; returns whether it did something.
    pub fn set_key_handler(&self, f: impl Fn(&Key, Modifiers) -> bool + 'static) {
        *self.0.key_handler.borrow_mut() = Some(Rc::new(f));
    }

    pub fn size(&self) -> PhysicalSize {
        self.0.size.get()
    }
    pub fn scale_factor(&self) -> f32 {
        self.0.scale.get()
    }
    pub fn set_size(&self, s: PhysicalSize) {
        if self.0.size.replace(s) != s {
            self.0.request_redraw();
        }
    }
    pub fn set_scale_factor(&self, s: f32) {
        if self.0.scale.replace(s) != s {
            self.0.request_redraw();
        }
    }
    pub fn set_safe_area(&self, i: Insets) {
        if self.0.safe_area.replace(i) != i {
            self.0.request_redraw();
        }
    }
    pub fn safe_area(&self) -> Insets {
        self.0.safe_area.get()
    }
    pub fn set_keyboard_height(&self, h: f32) {
        if self.0.keyboard.replace(h) != h {
            self.0.request_redraw();
        }
    }
    pub fn keyboard_height(&self) -> f32 {
        self.0.keyboard.get()
    }
    /// The system's dark mode, as the host reports it.
    pub fn system_dark(&self) -> bool {
        self.0.system_dark.get()
    }
    pub fn set_system_dark(&self, dark: bool) {
        if self.0.system_dark.replace(dark) != dark {
            let f = self.0.on_system_dark.borrow().clone();
            if let Some(f) = f {
                f(dark);
            }
        }
    }
    pub fn on_system_dark_changed(&self, f: impl Fn(bool) + 'static) {
        *self.0.on_system_dark.borrow_mut() = Some(Rc::new(f));
    }
    pub fn show(&self) {
        self.adapter().set_visible(true);
        self.0.request_redraw();
    }
    pub fn hide(&self) {
        self.0.cancel();
        self.adapter().set_visible(false);
    }
    pub fn request_redraw(&self) {
        self.0.request_redraw();
    }
    /// Whether something changed since the last frame.
    pub fn is_dirty(&self) -> bool {
        self.0.dirty.get()
    }

    /// Handles input. Returns whether a key was used (always true for the pointer).
    pub fn dispatch(&self, event: WindowEvent) -> bool {
        let w = &self.0;
        match event {
            WindowEvent::Pointer { kind, phase, pos, time } => w.pointer(kind, phase, pos, time),
            WindowEvent::Hover(pos) => w.hover(pos),
            WindowEvent::Wheel { pos, dx, dy } => w.wheel(pos, dx, dy),
            WindowEvent::Key(key, mods) => {
                if let Some(id) = w.focus.get()
                    && crate::edit::key(w, id, &key, mods)
                {
                    w.request_redraw();
                    return true;
                }
                let h = w.key_handler.borrow().clone();
                return h.is_some_and(|h| h(&key, mods));
            }
        }
        true
    }

    /// The keyboard changed the focused field.
    pub fn set_ime_state(&self, state: ImeState) {
        if let Some(id) = self.0.focus.get() {
            crate::edit::set_ime_state(&self.0, id, state);
            self.0.request_redraw();
        }
    }
    /// Takes the focus away from any text field (and hides the keyboard).
    pub fn blur(&self) {
        self.0.blur();
    }

    /// Builds the next frame. Everything the frame does not mention any more is forgotten.
    pub fn build(&self) -> Scene {
        let w = &self.0;
        w.dirty.set(false);
        let frame = w.frame.get() + 1;
        w.frame.set(frame);
        crate::text::next_frame();
        let (size, scale) = (w.size.get(), w.scale.get());
        let full = Rect::new(0.0, 0.0, size.width as f32 / scale, size.height as f32 / scale);
        let mut ui = Ui::new(w, full, scale);
        let view = w.view.borrow().clone();
        if let Some(v) = view {
            v(&mut ui);
        }
        let (animating, wake, focus_seen) = (ui.animating, ui.wake, ui.focus_seen);
        let (scene, regions) = ui.finish();
        *w.regions.borrow_mut() = regions;
        w.anims.borrow_mut().retain(|_, (_, seen)| *seen == frame);
        // Dropped after the borrow ends: a state may own anything.
        let gone: Vec<_> = w.states.borrow_mut().extract_if(|_, (_, seen)| *seen != frame).collect();
        drop(gone);
        if w.focus.get().is_some() && !focus_seen {
            w.blur();
        }
        if animating {
            w.request_redraw();
        } else if let Some(d) = wake {
            let me = Rc::downgrade(w);
            w.wake.start(TimerMode::SingleShot, d, move || {
                if let Some(w) = me.upgrade() {
                    w.request_redraw();
                }
            });
        } else {
            w.wake.stop();
        }
        scene
    }

    // ---- for tests and tools

    /// A quick tap at `p`.
    pub fn tap(&self, p: Point) {
        self.drag(&[p]);
    }
    /// A touch along `points`, 8 ms apart on the event clock.
    pub fn drag(&self, points: &[Point]) {
        let kind = PointerKind::Touch(0);
        let mut time = runtime::now();
        let (Some(first), Some(last)) = (points.first(), points.last()) else { return };
        self.dispatch(WindowEvent::Pointer { kind, phase: TouchPhase::Down, pos: *first, time });
        for p in &points[1..] {
            time += Duration::from_millis(8);
            self.dispatch(WindowEvent::Pointer { kind, phase: TouchPhase::Move, pos: *p, time });
        }
        self.dispatch(WindowEvent::Pointer { kind, phase: TouchPhase::Up, pos: *last, time: time + Duration::from_millis(4) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::tests::{TestPlatform, install};
    use crate::types::Color;

    type Log = Rc<RefCell<Vec<String>>>;

    /// A list of rows with a bar over its lower end, as on the home screen.
    fn setup() -> (Rc<TestPlatform>, Window, Log, Rc<Scroll>) {
        let p = install();
        let w = Window::new().unwrap();
        w.set_size(PhysicalSize::new(400, 800));
        let log = Log::default();
        let scroll = Scroll::new();
        let (l, s) = (log.clone(), scroll.clone());
        w.set_view(move |ui| {
            let list = ui.id("list");
            ui.begin_scroll(list, Rect::new(0.0, 0.0, 400.0, 800.0), &s, Axis::Y, 5000.0);
            for i in 0..50 {
                let (a, b) = (l.clone(), l.clone());
                let id = ui.id(("row", i));
                ui.touch(id, Rect::new(0.0, i as f32 * 100.0, 400.0, 100.0))
                    .click(move || a.borrow_mut().push(format!("row {i}")))
                    .long_press(move || b.borrow_mut().push(format!("hold {i}")));
                if ui.pressed(id) {
                    ui.rect(Rect::new(0.0, i as f32 * 100.0, 400.0, 100.0), 0.0, Color::WHITE);
                }
            }
            ui.end_scroll();
            let bar = Rect::new(0.0, 700.0, 400.0, 100.0);
            ui.surface(bar);
            let (a, b) = (l.clone(), l.clone());
            let id = ui.id("bar");
            ui.touch(id, Rect::new(0.0, 700.0, 400.0, 60.0)).click(move || a.borrow_mut().push("bar".into()));
            let id = ui.id("swipe");
            ui.touch(id, bar).drag(Axis::Y, move |e| {
                if e.phase != DragPhase::Move {
                    b.borrow_mut().push(format!("{:?} {}", e.phase, (e.pos.y - e.start.y).round()));
                }
            });
        });
        w.build();
        (p, w, log, scroll)
    }
    fn take(l: &Log) -> Vec<String> {
        std::mem::take(&mut l.borrow_mut())
    }
    fn swipe(x: f32, y: f32, dy: f32, steps: usize) -> Vec<Point> {
        (0..=steps).map(|i| Point::new(x, y + dy * i as f32 / steps as f32)).collect()
    }

    #[test]
    fn a_bar_never_lets_touches_through() {
        let (_p, w, log, scroll) = setup();
        w.tap(Point::new(50.0, 730.0));
        assert_eq!(take(&log), ["bar"]);
        // The strip below the bar's button belongs to the bar as well.
        w.tap(Point::new(50.0, 790.0));
        assert!(take(&log).is_empty());
        for dy in [-6.0, -20.0, -300.0] {
            for steps in [1, 5, 40] {
                for y in [705.0, 755.0, 765.0, 795.0] {
                    w.drag(&swipe(50.0, y, dy, steps));
                    w.build();
                    assert!(take(&log).iter().all(|l| !l.starts_with("row")), "{y} {dy} {steps}");
                    assert_eq!(scroll.offset(), 0.0);
                }
            }
        }
        w.drag(&swipe(50.0, 790.0, -300.0, 10));
        assert_eq!(take(&log), ["Start 0", "End -292"]);
    }

    #[test]
    fn swiping_a_list_scrolls_and_never_clicks() {
        let (p, w, log, scroll) = setup();
        w.drag(&swipe(50.0, 600.0, -100.0, 10));
        assert!(take(&log).is_empty());
        assert_eq!(scroll.offset(), 92.0, "the slop is not a jump");
        assert!(scroll.is_moving(), "flings on");
        // Touching it stops it, without a click.
        p.0.set(Duration::from_millis(50));
        w.build();
        let at = scroll.offset();
        assert!(at > 92.0);
        w.tap(Point::new(50.0, 300.0));
        assert!(take(&log).is_empty() && !scroll.is_moving());
        w.tap(Point::new(50.0, 300.0));
        assert_eq!(take(&log).len(), 1);
    }

    /// Nothing here moves sideways, so nothing takes the swipe over; it is no tap either way.
    #[test]
    fn a_swipe_nobody_wants_is_not_a_click() {
        let (_p, w, log, _) = setup();
        let sideways = |dx: f32, steps: i32| -> Vec<Point> {
            (0..=steps).map(|i| Point::new(200.0 + dx * i as f32 / steps as f32, 350.0)).collect()
        };
        for (dx, steps) in [(-150.0, 10), (150.0, 10), (90.0, 1), (30.0, 4)] {
            w.drag(&sideways(dx, steps));
            assert!(take(&log).is_empty(), "{dx} in {steps} steps");
        }
        // Not even when the finger comes back.
        let mut there_and_back = sideways(100.0, 5);
        there_and_back.extend(sideways(100.0, 5).into_iter().rev());
        w.drag(&there_and_back);
        assert!(take(&log).is_empty());
        // A shaky tap still is one.
        w.drag(&sideways(14.0, 3));
        assert_eq!(take(&log), ["row 3"]);
    }

    #[test]
    fn long_press_replaces_the_click() {
        let (p, w, log, _) = setup();
        let ev = |phase, y| WindowEvent::Pointer { kind: PointerKind::Touch(0), phase, pos: Point::new(9.0, y), time: crate::now() };
        w.dispatch(ev(TouchPhase::Down, 150.0));
        p.0.set(LONG_PRESS);
        crate::update_timers();
        assert_eq!(take(&log), ["hold 1"]);
        w.dispatch(ev(TouchPhase::Up, 150.0));
        assert!(take(&log).is_empty());
        // Moving away in time is neither.
        w.dispatch(ev(TouchPhase::Down, 150.0));
        w.dispatch(ev(TouchPhase::Move, 180.0));
        p.0.set(LONG_PRESS * 3);
        crate::update_timers();
        w.dispatch(ev(TouchPhase::Up, 180.0));
        assert!(take(&log).is_empty());
        // A second finger does not disturb the first.
        w.dispatch(ev(TouchPhase::Down, 250.0));
        let second = |phase| WindowEvent::Pointer { kind: PointerKind::Touch(1), phase, pos: Point::new(9.0, 450.0), time: crate::now() };
        w.dispatch(second(TouchPhase::Down));
        w.dispatch(second(TouchPhase::Up));
        w.build();
        w.dispatch(ev(TouchPhase::Up, 250.0));
        assert_eq!(take(&log).len(), 1);
    }

    #[test]
    fn pressed_look_waits_in_lists_and_flashes_on_taps() {
        let (p, w, _, _) = setup();
        let lit = |w: &Window| w.build().cmds.iter().any(|c| matches!(c, crate::Cmd::Rect { .. }));
        w.dispatch(WindowEvent::Pointer { kind: PointerKind::Touch(0), phase: TouchPhase::Down, pos: Point::new(9.0, 9.0), time: Duration::ZERO });
        assert!(!lit(&w));
        p.0.set(PRESS_DELAY);
        crate::update_timers();
        assert!(w.is_dirty() && lit(&w));
        w.dispatch(WindowEvent::Pointer { kind: PointerKind::Touch(0), phase: TouchPhase::Cancel, pos: Point::new(9.0, 9.0), time: PRESS_DELAY });
        assert!(!lit(&w));
        w.tap(Point::new(9.0, 9.0));
        assert!(lit(&w), "a quick tap is still seen");
        p.0.set(PRESS_DELAY + FLASH);
        crate::update_timers();
        assert!(!lit(&w) && !w.is_dirty(), "and then the window rests");
    }
}
