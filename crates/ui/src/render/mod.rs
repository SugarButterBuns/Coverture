//! Drawing a [`Scene`](crate::Scene): with OpenGL (Android) or in software (desktop, tests).

#[cfg(feature = "opengl")]
pub mod gl;
#[cfg(feature = "software")]
pub mod soft;

use crate::types::Rect;

/// `r` in physical pixels with its edges on whole pixels (crisp lines and seamless neighbours).
pub(crate) fn snap(r: &Rect, scale: f32) -> Rect {
    let edge = |v: f32| (v * scale).round();
    let (x, y) = (edge(r.x), edge(r.y));
    // Something thin never disappears.
    let size = |a: f32, b: f32, len: f32| if len > 0.0 { (b - a).max(1.0) } else { 0.0 };
    Rect::new(x, y, size(x, edge(r.right()), r.w), size(y, edge(r.bottom()), r.h))
}

/// How much larger than the drawn size the shadow's soft edge is.
pub(crate) const SHADOW_FEATHER: f32 = 1.6;
