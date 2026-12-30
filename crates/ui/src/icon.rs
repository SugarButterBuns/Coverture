//! Vector icons, compiled into the program as path data (see the app's `build.rs`).

#[cfg(any(feature = "opengl", feature = "software"))]
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::scene::PathOp;

/// One shape of an icon.
#[derive(Debug)]
pub struct IconPath {
    pub ops: &'static [PathOp],
    /// Fill colour (`0xAARRGGBB`), if filled.
    pub fill: Option<u32>,
    pub even_odd: bool,
    /// Stroke colour, width, round ends and round joins, if outlined.
    pub stroke: Option<(u32, f32, bool, bool)>,
}

#[derive(Debug)]
pub struct Icon {
    pub name: &'static str,
    pub w: f32,
    pub h: f32,
    pub paths: &'static [IconPath],
}

impl PartialEq for &'static Icon {
    fn eq(&self, o: &Self) -> bool {
        std::ptr::eq(*self, *o)
    }
}

/// Nothing: for optional icons in data.
pub static NO_ICON: Icon = Icon { name: "", w: 24.0, h: 24.0, paths: &[] };

impl Default for &'static Icon {
    fn default() -> Self {
        &NO_ICON
    }
}

#[cfg(any(feature = "opengl", feature = "software"))]
pub(crate) fn build_path(ops: &[PathOp]) -> Option<tiny_skia::Path> {
    let mut b = PathBuilder::new();
    for op in ops {
        match *op {
            PathOp::Move(x, y) => b.move_to(x, y),
            PathOp::Line(x, y) => b.line_to(x, y),
            PathOp::Quad(a, c, x, y) => b.quad_to(a, c, x, y),
            PathOp::Cubic(a, c, d, e, x, y) => b.cubic_to(a, c, d, e, x, y),
            PathOp::Close => b.close(),
        }
    }
    b.finish()
}

/// The icon at `w` x `h` physical pixels, premultiplied. `mask`: in white, for tinting.
#[cfg(any(feature = "opengl", feature = "software"))]
pub(crate) fn rasterize(icon: &Icon, w: u32, h: u32, mask: bool) -> Option<Pixmap> {
    let mut px = Pixmap::new(w.max(1), h.max(1))?;
    let s = (w as f32 / icon.w).min(h as f32 / icon.h);
    let t = Transform::from_translate((w as f32 - icon.w * s) / 2.0, (h as f32 - icon.h * s) / 2.0).pre_scale(s, s);
    let paint = |argb: u32| {
        let mut p = Paint { anti_alias: true, ..Default::default() };
        let c = if mask { argb | 0x00ff_ffff } else { argb };
        p.set_color_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8);
        p
    };
    for p in icon.paths {
        let Some(path) = build_path(p.ops) else { continue };
        if let Some(c) = p.fill {
            let rule = if p.even_odd { FillRule::EvenOdd } else { FillRule::Winding };
            px.fill_path(&path, &paint(c), rule, t, None);
        }
        if let Some((c, width, cap, join)) = p.stroke {
            let stroke = Stroke {
                width,
                line_cap: if cap { LineCap::Round } else { LineCap::Butt },
                line_join: if join { LineJoin::Round } else { LineJoin::Miter },
                ..Default::default()
            };
            px.stroke_path(&path, &paint(c), &stroke, t, None);
        }
    }
    Some(px)
}
