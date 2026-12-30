//! [`Ui`]: what a view function draws with and how it makes areas react to touch.

use std::any::Any;
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use crate::anim::{Ease, Scroll, Tween};
use crate::icon::Icon;
use crate::scene::{Cmd, Paint, PathData, Scene};
use crate::text::{self, Align, TextLayout, TextStyle, Wrap};
use crate::types::{Color, Image, Insets, Point, Radii, Rect, SharedString};
use crate::window::WindowInner;

/// Identifies a widget from frame to frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Id(pub(crate) u64);

impl Id {
    pub fn new(key: impl Hash) -> Self {
        Id(0).with(key)
    }
    pub fn with(self, key: impl Hash) -> Self {
        let mut h = DefaultHasher::new();
        self.0.hash(&mut h);
        key.hash(&mut h);
        Id(h.finish())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    /// Any direction.
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragPhase {
    Start,
    Move,
    End,
    /// The drag was taken away (by the system or another gesture).
    Cancel,
}

/// Positions are window coordinates, so an area that moves with the finger measures correctly.
#[derive(Clone, Copy, Debug)]
pub struct DragEvent {
    pub phase: DragPhase,
    /// Where the finger went down.
    pub start: Point,
    pub pos: Point,
    /// Finger speed when it was lifted (px/s).
    pub velocity: Point,
}

pub(crate) type Callback = Rc<dyn Fn()>;

#[derive(Clone)]
pub(crate) struct Drag {
    pub axis: Axis,
    /// Starts on touch, without waiting for movement (sliders, handles).
    pub immediate: bool,
    /// Refuses a drag that starts in this direction (dx, dy), leaving it to what is below.
    pub accept: Option<Rc<dyn Fn(f32, f32) -> bool>>,
    pub handler: Rc<dyn Fn(&DragEvent)>,
}

/// An area that reacts to input, in window coordinates.
#[derive(Clone)]
pub(crate) struct Region {
    pub id: Id,
    pub rect: Rect,
    /// Nothing below this area gets any touch inside it.
    pub opaque: bool,
    pub click: Option<Callback>,
    pub double_click: Option<Callback>,
    pub long_press: Option<Callback>,
    pub drag: Option<Drag>,
    pub scroll: Option<(Rc<Scroll>, Axis)>,
    /// A text field: gets focus and the cursor at the touched place.
    pub text: bool,
}

impl Region {
    fn new(id: Id, rect: Rect) -> Self {
        Region {
            id,
            rect,
            opaque: false,
            click: None,
            double_click: None,
            long_press: None,
            drag: None,
            scroll: None,
            text: false,
        }
    }
    /// Takes the touch itself (as opposed to only watching for drags).
    pub fn is_target(&self) -> bool {
        self.click.is_some()
            || self.long_press.is_some()
            || self.double_click.is_some()
            || self.text
            || self.drag.as_ref().is_some_and(|d| d.immediate)
    }
}

/// A touchable area being described; it takes effect when dropped.
pub struct Touch<'u, 'w> {
    ui: &'u mut Ui<'w>,
    region: Option<Region>,
}

impl Touch<'_, '_> {
    fn r(&mut self) -> &mut Region {
        self.region.as_mut().expect("present until drop")
    }
    pub fn click(mut self, f: impl Fn() + 'static) -> Self {
        self.r().click = Some(Rc::new(f));
        self
    }
    pub fn double_click(mut self, f: impl Fn() + 'static) -> Self {
        self.r().double_click = Some(Rc::new(f));
        self
    }
    pub fn long_press(mut self, f: impl Fn() + 'static) -> Self {
        self.r().long_press = Some(Rc::new(f));
        self
    }
    /// A drag that starts once the finger moved a little along `axis`.
    pub fn drag(mut self, axis: Axis, f: impl Fn(&DragEvent) + 'static) -> Self {
        self.r().drag = Some(Drag { axis, immediate: false, accept: None, handler: Rc::new(f) });
        self
    }
    /// A drag that starts with the touch. A list below may still take it over when the finger
    /// clearly moves across `axis`.
    pub fn grab(mut self, axis: Axis, f: impl Fn(&DragEvent) + 'static) -> Self {
        self.r().drag = Some(Drag { axis, immediate: true, accept: None, handler: Rc::new(f) });
        self
    }
    /// Only drags starting in a direction `f(dx, dy)` agrees to.
    pub fn accept(mut self, f: impl Fn(f32, f32) -> bool + 'static) -> Self {
        if let Some(d) = &mut self.r().drag {
            d.accept = Some(Rc::new(f));
        }
        self
    }
    /// Nothing below gets any touch in this area.
    pub fn opaque(mut self) -> Self {
        self.r().opaque = true;
        self
    }
}

impl Drop for Touch<'_, '_> {
    fn drop(&mut self) {
        if let Some(r) = self.region.take() {
            self.ui.push_region(r);
        }
    }
}

/// The frame being built. All coordinates are logical pixels relative to the current offset.
pub struct Ui<'w> {
    pub(crate) win: &'w WindowInner,
    pub(crate) cmds: Vec<Cmd>,
    pub(crate) regions: Vec<Region>,
    pub(crate) animating: bool,
    pub(crate) wake: Option<Duration>,
    pub(crate) focus_seen: bool,
    background: Color,
    offset: Point,
    offsets: Vec<Point>,
    /// Visible part of the window, one per open clip.
    clips: Vec<Rect>,
    alpha: f32,
    alphas: Vec<f32>,
    ids: Vec<Id>,
    pub(crate) touchable: bool,
    pub(crate) scale: f32,
    now: Duration,
}

impl<'w> Ui<'w> {
    pub(crate) fn new(win: &'w WindowInner, size: Rect, scale: f32) -> Self {
        Ui {
            win,
            cmds: Vec::with_capacity(256),
            regions: Vec::with_capacity(64),
            animating: false,
            wake: None,
            focus_seen: false,
            background: Color::BLACK,
            offset: Point::default(),
            offsets: Vec::new(),
            clips: vec![size],
            alpha: 1.0,
            alphas: Vec::new(),
            ids: vec![Id(0)],
            touchable: true,
            scale,
            now: crate::now(),
        }
    }

    pub(crate) fn finish(self) -> (Scene, Vec<Region>) {
        debug_assert!(self.clips.len() == 1 && self.offsets.is_empty() && self.alphas.is_empty() && self.ids.len() == 1);
        let scene = Scene { cmds: self.cmds, background: self.background, size: self.win.size.get(), scale: self.scale };
        (scene, self.regions)
    }

    // ---- frame information

    pub fn now(&self) -> Duration {
        self.now
    }
    /// The window's size in logical pixels.
    pub fn size(&self) -> (f32, f32) {
        (self.clips[0].w, self.clips[0].h)
    }
    pub fn scale(&self) -> f32 {
        self.scale
    }
    /// System bars and display cutout.
    pub fn safe_area(&self) -> Insets {
        self.win.safe_area.get()
    }
    pub fn keyboard_height(&self) -> f32 {
        self.win.keyboard.get()
    }
    /// The window colour: what shows where nothing is drawn, and what the system bars contrast.
    pub fn set_background(&mut self, c: Color) {
        self.background = c;
    }

    // ---- structure

    /// Until `pop_id`, widget keys are inside `key`.
    pub fn push_id(&mut self, key: impl Hash) {
        self.ids.push(self.id(key));
    }
    pub fn pop_id(&mut self) {
        self.ids.pop();
    }
    pub fn id(&self, key: impl Hash) -> Id {
        self.ids[self.ids.len() - 1].with(key)
    }
    pub fn push_offset(&mut self, dx: f32, dy: f32) {
        self.offsets.push(self.offset);
        self.offset = Point::new(self.offset.x + dx, self.offset.y + dy);
    }
    pub fn pop_offset(&mut self) {
        self.offset = self.offsets.pop().unwrap_or_default();
    }
    pub fn push_clip(&mut self, r: Rect, radius: f32) {
        let rect = self.place(r);
        self.cmds.push(Cmd::PushClip { rect, radius });
        self.clips.push(rect.intersect(self.visible()));
    }
    pub fn pop_clip(&mut self) {
        self.clips.pop();
        self.cmds.push(Cmd::PopClip);
    }
    /// Fades everything drawn until `pop_alpha`.
    pub fn push_alpha(&mut self, a: f32) {
        self.alphas.push(self.alpha);
        self.alpha *= a.clamp(0.0, 1.0);
    }
    pub fn pop_alpha(&mut self) {
        self.alpha = self.alphas.pop().unwrap_or(1.0);
    }
    /// Whether areas described from now on react to touch. Returns the previous setting.
    pub fn set_touchable(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.touchable, on)
    }

    fn place(&self, r: Rect) -> Rect {
        r.translate(self.offset.x, self.offset.y)
    }
    fn visible(&self) -> &Rect {
        &self.clips[self.clips.len() - 1]
    }
    /// Whether any of `r` is on screen (inside the current clip).
    pub fn is_visible(&self, r: Rect) -> bool {
        self.place(r).intersects(self.visible())
    }
    /// `r` in window coordinates.
    pub fn to_window(&self, r: Rect) -> Rect {
        self.place(r)
    }

    // ---- drawing

    fn shows(&self, r: &Rect, c: Color) -> Option<Color> {
        let c = c.fade(self.alpha);
        (c.a > 0 && r.intersects(self.visible())).then_some(c)
    }
    pub fn rect(&mut self, r: Rect, radii: impl Into<Radii>, color: Color) {
        let rect = self.place(r);
        if let Some(color) = self.shows(&rect, color) {
            self.cmds.push(Cmd::Rect { rect, radii: radii.into().clamped(rect.w, rect.h), color });
        }
    }
    pub fn border(&mut self, r: Rect, radii: impl Into<Radii>, width: f32, color: Color) {
        let rect = self.place(r);
        if let Some(color) = self.shows(&rect, color)
            && width > 0.0
        {
            self.cmds.push(Cmd::Border { rect, radii: radii.into().clamped(rect.w, rect.h), width, color });
        }
    }
    pub fn shadow(&mut self, r: Rect, radius: f32, blur: f32, dy: f32, color: Color) {
        let rect = self.place(r).translate(0.0, dy);
        if let Some(color) = self.shows(&rect.inset(-blur, -blur), color) {
            self.cmds.push(Cmd::Shadow { rect, radius: radius.min(rect.w / 2.0).min(rect.h / 2.0), blur, color });
        }
    }
    /// The image cropped to fill `r` (cover).
    pub fn image(&mut self, r: Rect, image: &Image, radii: impl Into<Radii>) {
        let size = image.size();
        let (iw, ih) = (size.width as f32, size.height as f32);
        if r.is_empty() || iw <= 0.0 {
            return;
        }
        let s = (r.w / iw).max(r.h / ih);
        let (w, h) = (r.w / s, r.h / s);
        self.image_part(r, image, Rect::new((iw - w) / 2.0, (ih - h) / 2.0, w, h), radii);
    }
    /// The part `src` (image pixels) of the image, stretched over `r`.
    pub fn image_part(&mut self, r: Rect, image: &Image, src: Rect, radii: impl Into<Radii>) {
        let rect = self.place(r);
        if self.alpha > 0.0 && !image.is_empty() && rect.intersects(self.visible()) {
            let radii = radii.into().clamped(rect.w, rect.h);
            self.cmds.push(Cmd::Image { image: image.clone(), src, rect, radii, alpha: self.alpha });
        }
    }
    pub fn icon(&mut self, r: Rect, icon: &'static Icon, tint: Color) {
        self.icon_turned(r, icon, tint, 0.0);
    }
    /// An icon turned clockwise by `degrees` around its centre.
    pub fn icon_turned(&mut self, r: Rect, icon: &'static Icon, tint: Color, degrees: f32) {
        let rect = self.place(r);
        if let Some(c) = self.shows(&rect, tint)
            && !icon.paths.is_empty()
        {
            self.cmds.push(Cmd::Icon { icon, rect, tint: Some(c), angle: degrees.to_radians(), alpha: 1.0 });
        }
    }
    /// An icon in its own colours.
    pub fn icon_colored(&mut self, r: Rect, icon: &'static Icon) {
        let rect = self.place(r);
        if self.alpha > 0.0 && rect.intersects(self.visible()) {
            self.cmds.push(Cmd::Icon { icon, rect, tint: None, angle: 0.0, alpha: self.alpha });
        }
    }
    /// A path drawn from a `view` x `view` box scaled into `r`, turned by `degrees`.
    pub fn path(&mut self, r: Rect, view: f32, path: PathData, paint: Paint, color: Color, degrees: f32) {
        let rect = self.place(r);
        if let Some(color) = self.shows(&rect, color) {
            self.cmds.push(Cmd::Path {
                path,
                at: Point::new(rect.x, rect.y),
                scale: rect.w / view,
                angle: degrees.to_radians(),
                center: Point::new(rect.cx(), rect.cy()),
                paint,
                color,
            });
        }
    }

    // ---- text

    pub fn layout(&self, text: &SharedString, style: &TextStyle, wrap: Wrap) -> Rc<TextLayout> {
        text::layout(text, style, wrap, self.scale)
    }
    pub fn text_width(&self, text: &SharedString, style: &TextStyle) -> f32 {
        // Rounded up to whole physical pixels, so that a box of this width never elides.
        (self.layout(text, style, Wrap::None).width * self.scale).ceil() / self.scale
    }
    /// The height of wrapped text in `width`.
    pub fn text_height(&self, text: &SharedString, style: &TextStyle, width: f32) -> f32 {
        self.layout(text, style, Wrap::Words(width, Align::Left)).height
    }
    /// One line, centred vertically in `r` and elided to fit it.
    pub fn text(&mut self, r: Rect, text: &SharedString, style: &TextStyle, align: Align, color: Color) {
        if text.is_empty() || r.w <= 0.0 || !self.is_visible(Rect::new(r.x, r.cy() - 60.0, r.w, 120.0)) {
            return;
        }
        let l = self.layout(text, style, Wrap::Elide(r.w));
        self.draw_layout(r, l, align, color);
    }
    /// A prepared layout, centred vertically in `r`.
    pub fn draw_layout(&mut self, r: Rect, l: Rc<TextLayout>, align: Align, color: Color) {
        let x = match align {
            Align::Left => r.x,
            Align::Center => r.x + (r.w - l.width) / 2.0,
            Align::Right => r.right() - l.width,
        };
        let y = r.y + (r.h - l.height) / 2.0;
        let rect = self.place(Rect::new(x, y, l.width.max(1.0), l.height));
        if let Some(color) = self.shows(&rect, color) {
            self.cmds.push(Cmd::Text { layout: l, at: Point::new(rect.x, rect.y), color });
        }
    }
    /// Wrapped text from the top of `r`. Returns its height.
    pub fn paragraph(&mut self, r: Rect, text: &SharedString, style: &TextStyle, align: Align, color: Color) -> f32 {
        let l = self.layout(text, style, Wrap::Words(r.w, align));
        let h = l.height;
        let rect = self.place(Rect::new(r.x, r.y, r.w, h));
        if let Some(color) = self.shows(&rect, color) {
            self.cmds.push(Cmd::Text { layout: l, at: Point::new(rect.x, rect.y), color });
        }
        h
    }

    // ---- animation and state

    /// Asks for another frame right after this one.
    pub fn keep_animating(&mut self) {
        self.animating = true;
    }
    /// Asks for a frame after `delay`.
    pub fn wake_after(&mut self, delay: Duration) {
        self.wake = Some(self.wake.map_or(delay, |w| w.min(delay)));
    }
    /// `target`, reached over `ms` whenever it changes. The first frame starts at the target.
    pub fn animate(&mut self, id: Id, target: f32, ms: u32, ease: Ease) -> f32 {
        let mut anims = self.win.anims.borrow_mut();
        let (tween, seen) = anims.entry(id).or_insert_with(|| (Tween::still(target), 0));
        *seen = self.win.frame.get();
        tween.retarget(target, self.now, Duration::from_millis(ms as u64), ease);
        self.animating |= !tween.done(self.now);
        tween.value(self.now)
    }
    /// The colour version of [`Ui::animate`].
    pub fn animate_color(&mut self, id: Id, target: Color, ms: u32) -> Color {
        let from: Rc<RefCell<(Color, Color, Duration)>> = self.state(id.with("color"), || (target, target, Duration::ZERO));
        let mut s = from.borrow_mut();
        let length = Duration::from_millis(ms as u64);
        let at = |s: &(Color, Color, Duration), now: Duration| {
            if length.is_zero() || now >= s.2 + length {
                (s.1, true)
            } else {
                (s.0.lerp(s.1, now.saturating_sub(s.2).as_secs_f32() / length.as_secs_f32()), false)
            }
        };
        if s.1 != target {
            let current = at(&s, self.now).0;
            // `max(1ms)`: a start of zero means "never animated".
            *s = (current, target, self.now.max(Duration::from_millis(1)));
        }
        if s.2.is_zero() {
            return s.1;
        }
        let (c, done) = at(&s, self.now);
        self.animating |= !done;
        c
    }
    /// State that lives as long as its widget is in every frame.
    pub fn state<T: 'static>(&mut self, id: Id, init: impl FnOnce() -> T) -> Rc<RefCell<T>> {
        let mut states = self.win.states.borrow_mut();
        let (value, seen) =
            states.entry(id).or_insert_with(|| (Rc::new(RefCell::new(init())) as Rc<dyn Any>, 0));
        *seen = self.win.frame.get();
        value.clone().downcast().expect("a widget id is used with one state type")
    }

    // ---- input

    pub(crate) fn push_region(&mut self, mut r: Region) {
        if !self.touchable {
            return;
        }
        r.rect = r.rect.intersect(self.visible());
        if !r.rect.is_empty() {
            self.regions.push(r);
        }
    }
    /// Makes `r` react to touch; say how with the methods of [`Touch`].
    pub fn touch(&mut self, id: Id, r: Rect) -> Touch<'_, 'w> {
        let region = Region::new(id, self.place(r));
        Touch { ui: self, region: Some(region) }
    }
    /// A solid surface: whatever is below `r` can no longer be touched. Every panel, bar, sheet
    /// and dialog starts with this, so that a gap between its controls is never a hole.
    pub fn surface(&mut self, r: Rect) {
        let id = self.id("surface");
        self.touch(id, r).opaque();
    }
    /// Whether `id` is held down (with the finger still on it).
    pub fn pressed(&mut self, id: Id) -> bool {
        let (pressed, again) = self.win.is_pressed(id, self.now);
        if let Some(d) = again {
            self.wake_after(d);
        }
        pressed
    }
    pub fn hovered(&self, id: Id) -> bool {
        self.win.hovered.get() == Some(id)
    }

    /// Starts a scrolling area: until `end_scroll`, drawing is clipped to `view` and moved by
    /// the scroll position. `length` is the content's size along the axis.
    pub fn begin_scroll(&mut self, id: Id, view: Rect, scroll: &Rc<Scroll>, axis: Axis, length: f32) {
        self.animating |= scroll.update(if axis == Axis::X { view.w } else { view.h }, length);
        let mut region = Region::new(id, self.place(view));
        region.scroll = Some((scroll.clone(), axis));
        self.push_region(region);
        self.push_clip(view, 0.0);
        // Whole physical pixels, so that text does not shimmer while it moves.
        let o = (scroll.offset() * self.scale).round() / self.scale;
        if axis == Axis::X {
            self.push_offset(-o, 0.0);
        } else {
            self.push_offset(0.0, -o);
        }
    }
    pub fn end_scroll(&mut self) {
        self.pop_offset();
        self.pop_clip();
    }

    pub(crate) fn text_region(&mut self, id: Id, r: Rect) {
        let mut region = Region::new(id, self.place(r));
        region.text = true;
        self.push_region(region);
    }
    pub(crate) fn push_cmd(&mut self, c: Cmd) {
        self.cmds.push(c);
    }
    pub(crate) fn fade_color(&self, c: Color) -> Color {
        c.fade(self.alpha)
    }
}
