//! Plain values used everywhere: geometry, colours, shared strings and images.

use std::borrow::Borrow;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A point or vector in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

impl std::ops::Sub for Point {
    type Output = Point;
    fn sub(self, o: Point) -> Point {
        Point::new(self.x - o.x, self.y - o.y)
    }
}

/// A size in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

/// A size in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysicalSize {
    pub width: u32,
    pub height: u32,
}

impl PhysicalSize {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

/// Distances from the four window edges, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

/// A rectangle in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }
    pub fn translate(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
    /// Shrunk by `dx` on the left and right and `dy` on the top and bottom.
    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        Rect::new(x, y, (self.right().min(o.right()) - x).max(0.0), (self.bottom().min(o.bottom()) - y).max(0.0))
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        !self.intersect(o).is_empty()
    }
    /// A `w` x `h` rectangle centred in this one.
    pub fn center(&self, w: f32, h: f32) -> Rect {
        Rect::new(self.cx() - w / 2.0, self.cy() - h / 2.0, w, h)
    }
    /// Splits `h` off the top; `self` keeps the rest.
    pub fn cut_top(&mut self, h: f32) -> Rect {
        let r = Rect::new(self.x, self.y, self.w, h);
        self.y += h;
        self.h = (self.h - h).max(0.0);
        r
    }
    /// Splits `h` off the bottom; `self` keeps the rest.
    pub fn cut_bottom(&mut self, h: f32) -> Rect {
        self.h = (self.h - h).max(0.0);
        Rect::new(self.x, self.y + self.h, self.w, h)
    }
    /// The square-corner scale of the largest `w`:`h` box that fits (contain).
    pub fn fit(&self, w: f32, h: f32) -> Rect {
        if w <= 0.0 || h <= 0.0 {
            return *self;
        }
        let s = (self.w / w).min(self.h / h);
        self.center(w * s, h * s)
    }
}

/// Corner radii: top left, top right, bottom right, bottom left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Radii(pub [f32; 4]);

impl Radii {
    /// Different radii for the leading and trailing edges of a left-to-right row.
    pub const fn sides(left: f32, right: f32) -> Self {
        Radii([left, right, right, left])
    }
    pub const fn top(r: f32) -> Self {
        Radii([r, r, 0.0, 0.0])
    }
    pub fn is_zero(&self) -> bool {
        self.0.iter().all(|r| *r <= 0.0)
    }
    pub fn map(self, f: impl Fn(f32) -> f32) -> Self {
        Radii(self.0.map(f))
    }
    /// Radii that fit a `w` x `h` box.
    pub fn clamped(self, w: f32, h: f32) -> Self {
        let m = (w.min(h) / 2.0).max(0.0);
        self.map(|r| r.clamp(0.0, m))
    }
}

impl From<f32> for Radii {
    fn from(r: f32) -> Self {
        Radii([r; 4])
    }
}

/// A straight-alpha sRGB colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const WHITE: Color = Color::rgb(255, 255, 255);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
    /// `0xAARRGGBB`, Android's colour int.
    pub const fn from_argb(v: u32) -> Self {
        Self { a: (v >> 24) as u8, r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }
    }
    /// The same colour with its opacity multiplied by `f`.
    pub fn fade(self, f: f32) -> Self {
        Self { a: (self.a as f32 * f.clamp(0.0, 1.0)).round() as u8, ..self }
    }
    pub fn lerp(self, o: Color, t: f32) -> Color {
        // Interpolating premultiplied values keeps a fade from or to transparent in one hue.
        let (a0, a1) = (self.a as f32, o.a as f32);
        let a = a0 + (a1 - a0) * t;
        if a <= 0.0 {
            return Color { a: 0, ..o };
        }
        let m = |x: u8, y: u8| ((x as f32 * a0 * (1.0 - t) + y as f32 * a1 * t) / a).round().clamp(0.0, 255.0) as u8;
        Color { r: m(self.r, o.r), g: m(self.g, o.g), b: m(self.b, o.b), a: a.round() as u8 }
    }
    /// Perceived brightness, 0..=255.
    pub fn luma(self) -> f32 {
        0.299 * self.r as f32 + 0.587 * self.g as f32 + 0.114 * self.b as f32
    }
}

/// A cheaply cloned immutable string.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SharedString(Arc<str>);

impl SharedString {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl Default for SharedString {
    fn default() -> Self {
        SharedString(Arc::from(""))
    }
}
impl Deref for SharedString {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}
impl AsRef<str> for SharedString {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
impl Borrow<str> for SharedString {
    fn borrow(&self) -> &str {
        &self.0
    }
}
impl From<&str> for SharedString {
    fn from(s: &str) -> Self {
        SharedString(Arc::from(s))
    }
}
impl From<String> for SharedString {
    fn from(s: String) -> Self {
        SharedString(Arc::from(s))
    }
}
impl From<&String> for SharedString {
    fn from(s: &String) -> Self {
        SharedString(Arc::from(s.as_str()))
    }
}
impl From<SharedString> for String {
    fn from(s: SharedString) -> Self {
        s.0.as_ref().to_owned()
    }
}
impl PartialEq<str> for SharedString {
    fn eq(&self, o: &str) -> bool {
        &*self.0 == o
    }
}
impl PartialEq<&str> for SharedString {
    fn eq(&self, o: &&str) -> bool {
        &*self.0 == *o
    }
}
impl PartialEq<String> for SharedString {
    fn eq(&self, o: &String) -> bool {
        &*self.0 == o.as_str()
    }
}
impl PartialEq<SharedString> for &str {
    fn eq(&self, o: &SharedString) -> bool {
        *self == &*o.0
    }
}
impl fmt::Display for SharedString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl fmt::Debug for SharedString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

/// The pixels of an [`Image`]: premultiplied RGBA8, tightly packed.
pub struct ImageData {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub opaque: bool,
}

/// A shared, immutable picture. The default image is empty.
#[derive(Clone, Default)]
pub struct Image(Option<Arc<ImageData>>);

impl Image {
    /// From straight-alpha RGBA8 pixels.
    pub fn from_rgba8(width: u32, height: u32, rgba: &[u8]) -> Self {
        let mut px = rgba.to_vec();
        let mut opaque = true;
        for p in px.as_chunks_mut::<4>().0 {
            let a = p[3] as u32;
            if a != 255 {
                opaque = false;
                for c in &mut p[..3] {
                    *c = ((*c as u32 * a + 127) / 255) as u8;
                }
            }
        }
        Self::build(width, height, px, opaque)
    }

    /// From premultiplied RGBA8 pixels.
    pub fn from_rgba8_premultiplied(width: u32, height: u32, rgba: &[u8]) -> Self {
        let opaque = rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
        Self::build(width, height, rgba.to_vec(), opaque)
    }

    fn build(width: u32, height: u32, pixels: Vec<u8>, opaque: bool) -> Self {
        assert_eq!(pixels.len(), width as usize * height as usize * 4, "RGBA buffer size mismatch");
        if pixels.is_empty() {
            return Image(None);
        }
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        Image(Some(Arc::new(ImageData { id, width, height, pixels, opaque })))
    }

    pub fn data(&self) -> Option<&Arc<ImageData>> {
        self.0.as_ref()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
    /// Physical size, `(0, 0)` when empty.
    pub fn size(&self) -> PhysicalSize {
        self.0.as_ref().map(|d| PhysicalSize::new(d.width, d.height)).unwrap_or_default()
    }
}

impl PartialEq for Image {
    fn eq(&self, o: &Self) -> bool {
        match (&self.0, &o.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}
impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(d) => write!(f, "Image({}x{} #{})", d.width, d.height, d.id),
            None => f.write_str("Image(empty)"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_math() {
        assert_eq!(Color::from_argb(0x80102030), Color::rgba(0x10, 0x20, 0x30, 0x80));
        assert_eq!(Color::WHITE.fade(0.5).a, 128);
        // Fading in from transparent never darkens the hue.
        let c = Color::TRANSPARENT.lerp(Color::rgb(200, 100, 50), 0.5);
        assert_eq!((c.r, c.g, c.b, c.a), (200, 100, 50, 128));
        assert_eq!(Color::BLACK.lerp(Color::WHITE, 1.0), Color::WHITE);
    }

    #[test]
    fn rect_cuts() {
        let mut r = Rect::new(0.0, 0.0, 100.0, 50.0);
        assert_eq!(r.cut_top(20.0), Rect::new(0.0, 0.0, 100.0, 20.0));
        assert_eq!(r.cut_bottom(10.0), Rect::new(0.0, 40.0, 100.0, 10.0));
        assert_eq!(r, Rect::new(0.0, 20.0, 100.0, 20.0));
        assert!(!r.contains(Point::new(100.0, 20.0)));
    }

    #[test]
    fn images_premultiply() {
        let i = Image::from_rgba8(1, 1, &[255, 100, 0, 128]);
        assert_eq!(i.data().unwrap().pixels, [128, 50, 0, 128]);
        assert!(!i.data().unwrap().opaque);
        assert!(Image::default().is_empty());
        assert_ne!(i, Image::from_rgba8(1, 1, &[255, 100, 0, 128]));
        assert_eq!(i, i.clone());
    }
}
