//! What a frame draws: a flat list of commands in paint order, in logical window pixels.

use std::rc::Rc;

use crate::icon::Icon;
use crate::text::TextLayout;
use crate::types::{Color, Image, PhysicalSize, Point, Radii, Rect};

/// One step of a path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathOp {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}

/// A path in its own coordinates; placed and scaled by [`Cmd::Path`].
#[derive(Clone, Debug)]
pub enum PathData {
    Static(&'static [PathOp]),
    Owned(Rc<Vec<PathOp>>),
}

impl PathData {
    pub fn ops(&self) -> &[PathOp] {
        match self {
            PathData::Static(s) => s,
            PathData::Owned(v) => v,
        }
    }
    /// An arc of the circle around `(cx, cy)`; angles in radians, clockwise from the right.
    pub fn arc(cx: f32, cy: f32, r: f32, from: f32, sweep: f32) -> Self {
        let n = (sweep.abs() / std::f32::consts::FRAC_PI_4).ceil().max(1.0) as usize;
        let step = sweep / n as f32;
        let k = 4.0 / 3.0 * (step / 4.0).tan() * r;
        let at = |a: f32| (cx + r * a.cos(), cy + r * a.sin());
        let (x, y) = at(from);
        let mut v = vec![PathOp::Move(x, y)];
        for i in 0..n {
            let (a, b) = (from + step * i as f32, from + step * (i + 1) as f32);
            let ((x0, y0), (x1, y1)) = (at(a), at(b));
            v.push(PathOp::Cubic(x0 - k * a.sin(), y0 + k * a.cos(), x1 + k * b.sin(), y1 - k * b.cos(), x1, y1));
        }
        PathData::Owned(Rc::new(v))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paint {
    Fill,
    /// Stroke `width` (logical pixels), with round ends or square cut ones.
    Stroke { width: f32, round: bool },
}

#[derive(Clone)]
pub enum Cmd {
    Rect { rect: Rect, radii: Radii, color: Color },
    /// A frame of `width` just inside `rect`.
    Border { rect: Rect, radii: Radii, width: f32, color: Color },
    /// The soft shadow of a rounded box. `blur` is how far it fades out.
    Shadow { rect: Rect, radius: f32, blur: f32, color: Color },
    Text { layout: Rc<TextLayout>, at: Point, color: Color },
    /// `src` is the part of the image shown, in image pixels.
    Image { image: Image, src: Rect, rect: Rect, radii: Radii, alpha: f32 },
    /// `tint: None` draws the icon's own colours. `angle` turns it around its centre (radians).
    Icon { icon: &'static Icon, rect: Rect, tint: Option<Color>, angle: f32, alpha: f32 },
    Path { path: PathData, at: Point, scale: f32, angle: f32, center: Point, paint: Paint, color: Color },
    /// Everything up to the matching `PopClip` is cut to the (rounded) rectangle.
    PushClip { rect: Rect, radius: f32 },
    PopClip,
}

/// A finished frame.
pub struct Scene {
    pub cmds: Vec<Cmd>,
    /// Fills the window before anything else.
    pub background: Color,
    pub size: PhysicalSize,
    pub scale: f32,
}

impl Scene {
    /// The visible texts and where they are, for tests.
    pub fn texts(&self) -> impl Iterator<Item = (&str, Rect)> {
        self.cmds.iter().filter_map(|c| match c {
            Cmd::Text { layout, at, color } if color.a > 0 => {
                Some((layout.text.as_str(), Rect::new(at.x, at.y, layout.width, layout.height)))
            }
            _ => None,
        })
    }
    pub fn find_text(&self, text: &str) -> Option<Rect> {
        self.texts().find(|(t, _)| *t == text).map(|(_, r)| r)
    }
}
