//! Drawing in software (tiny-skia for shapes, swash for glyphs).

use std::collections::HashMap;

use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::{Angle, Format, Transform as ZTransform, Vector};
use tiny_skia::{
    FillRule, FilterQuality, LineCap, LineJoin, Mask, Paint as SkPaint, PathBuilder, Pattern, Pixmap, PixmapPaint,
    PixmapRef, Shader, SpreadMode, Stroke, Transform,
};

use super::{SHADOW_FEATHER, snap};
use crate::icon::{self, Icon};
use crate::scene::{Cmd, Paint, Scene};
use crate::text::{GlyphRun, coords_hash};
use crate::types::{Color, ImageData, Radii, Rect};

struct GlyphImage {
    left: i32,
    top: i32,
    w: usize,
    h: usize,
    color: bool,
    data: Vec<u8>,
}

#[derive(PartialEq, Eq, Hash)]
struct GlyphKey {
    font: (u64, u32),
    size: u32,
    coords: u64,
    glyph: u16,
    /// Quarter pixel of the horizontal position.
    bin: u8,
    synthesis: (u32, bool),
}

#[derive(Default)]
pub struct SoftRenderer {
    pixmap: Option<Pixmap>,
    scaler: ScaleContext,
    glyphs: HashMap<GlyphKey, Option<GlyphImage>>,
    icons: HashMap<(*const Icon, u32, u32, bool), Option<Pixmap>>,
    /// Halved copies of images drawn much smaller than they are.
    small: HashMap<(u64, u32), Pixmap>,
}

/// The open clips. A mask is only made when something is not simply inside or outside.
struct Clips {
    stack: Vec<(Rect, f32)>,
    /// The intersection of all rectangles.
    bounds: Vec<Rect>,
    mask: Option<Mask>,
}

impl Clips {
    fn current(&self) -> Rect {
        self.bounds[self.bounds.len() - 1]
    }
    /// The mask to draw something covering `r` with; `Err` if it is not visible at all.
    fn mask(&mut self, r: &Rect, size: (u32, u32)) -> Result<Option<&Mask>, ()> {
        let cur = self.current();
        if !r.intersects(&cur) {
            return Err(());
        }
        let covers = |c: &(Rect, f32)| {
            let i = c.0.inset(c.1 * 0.3, c.1 * 0.3);
            r.x >= i.x && r.y >= i.y && r.right() <= i.right() && r.bottom() <= i.bottom()
        };
        if self.stack.iter().all(covers) {
            return Ok(None);
        }
        if self.mask.is_none() {
            let mut m = Mask::new(size.0, size.1).ok_or(())?;
            for (i, (r, radius)) in self.stack.iter().enumerate() {
                if let Some(p) = rounded(r, &Radii::from(*radius)) {
                    if i == 0 {
                        m.fill_path(&p, FillRule::Winding, *radius > 0.0, Transform::identity());
                    } else {
                        m.intersect_path(&p, FillRule::Winding, *radius > 0.0, Transform::identity());
                    }
                }
            }
            self.mask = Some(m);
        }
        Ok(self.mask.as_ref())
    }
}

fn rounded(r: &Rect, radii: &Radii) -> Option<tiny_skia::Path> {
    if r.is_empty() {
        return None;
    }
    if radii.is_zero() {
        return Some(PathBuilder::from_rect(tiny_skia::Rect::from_xywh(r.x, r.y, r.w, r.h)?));
    }
    let [tl, tr, br, bl] = radii.clamped(r.w, r.h).0;
    const K: f32 = 0.552_284_8;
    let (x0, y0, x1, y1) = (r.x, r.y, r.right(), r.bottom());
    let k = |v: f32| v * (1.0 - K);
    let mut b = PathBuilder::new();
    b.move_to(x0 + tl, y0);
    b.line_to(x1 - tr, y0);
    b.cubic_to(x1 - k(tr), y0, x1, y0 + k(tr), x1, y0 + tr);
    b.line_to(x1, y1 - br);
    b.cubic_to(x1, y1 - k(br), x1 - k(br), y1, x1 - br, y1);
    b.line_to(x0 + bl, y1);
    b.cubic_to(x0 + k(bl), y1, x0, y1 - k(bl), x0, y1 - bl);
    b.line_to(x0, y0 + tl);
    b.cubic_to(x0, y0 + k(tl), x0 + k(tl), y0, x0 + tl, y0);
    b.close();
    b.finish()
}

fn solid(c: Color) -> SkPaint<'static> {
    let mut p = SkPaint { anti_alias: true, ..Default::default() };
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p
}

/// `dst = src + dst * (1 - alpha)` for one premultiplied pixel.
fn over(dst: &mut [u8], src: [u32; 4]) {
    let inv = 255 - src[3];
    for (d, s) in dst.iter_mut().zip(src) {
        *d = (s + (*d as u32 * inv + 127) / 255).min(255) as u8;
    }
}

impl SoftRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Draws the scene and returns its pixels (premultiplied RGBA, opaque).
    pub fn render(&mut self, scene: &Scene) -> &[u8] {
        let (w, h) = (scene.size.width.max(1), scene.size.height.max(1));
        let s = scene.scale;
        let mut px = match self.pixmap.take() {
            Some(p) if (p.width(), p.height()) == (w, h) => p,
            _ => Pixmap::new(w, h).expect("a window has a sane size"),
        };
        let bg = scene.background;
        px.fill(tiny_skia::Color::from_rgba8(bg.r, bg.g, bg.b, 255));
        let full = Rect::new(0.0, 0.0, w as f32, h as f32);
        let mut clips = Clips { stack: Vec::new(), bounds: vec![full], mask: None };
        for c in &scene.cmds {
            self.draw(&mut px, c, s, (w, h), &mut clips);
        }
        if self.glyphs.len() > 8192 {
            self.glyphs.clear();
        }
        if self.small.len() > 256 {
            self.small.clear();
        }
        self.pixmap.insert(px).data()
    }

    fn draw(&mut self, px: &mut Pixmap, c: &Cmd, s: f32, size: (u32, u32), clips: &mut Clips) {
        let id = Transform::identity();
        match c {
            Cmd::PushClip { rect, radius } => {
                let r = snap(rect, s);
                clips.bounds.push(clips.current().intersect(&r));
                clips.stack.push((r, radius * s));
                clips.mask = None;
            }
            Cmd::PopClip => {
                clips.bounds.pop();
                clips.stack.pop();
                clips.mask = None;
            }
            Cmd::Rect { rect, radii, color } => {
                let r = snap(rect, s);
                let Ok(mask) = clips.mask(&r, size) else { return };
                if let Some(p) = rounded(&r, &radii.map(|v| v * s)) {
                    px.fill_path(&p, &solid(*color), FillRule::Winding, id, mask);
                }
            }
            Cmd::Border { rect, radii, width, color } => {
                let bw = (width * s).round().max(1.0);
                let outer = snap(rect, s);
                let Ok(mask) = clips.mask(&outer, size) else { return };
                let r = outer.inset(bw / 2.0, bw / 2.0);
                if let Some(p) = rounded(&r, &radii.map(|v| (v * s - bw / 2.0).max(0.0))) {
                    let stroke = Stroke { width: bw, ..Default::default() };
                    px.stroke_path(&p, &solid(*color), &stroke, id, mask);
                }
            }
            Cmd::Shadow { rect, radius, blur, color } => {
                let r = Rect::new(rect.x * s, rect.y * s, rect.w * s, rect.h * s);
                let b = blur * s;
                let o = r.inset(-b, -b);
                let clip = clips.current();
                let Ok(mask) = clips.mask(&o, size) else { return };
                let area = o.intersect(&clip);
                let feather = (b * SHADOW_FEATHER).max(0.01);
                let rad = (radius * s + b * 0.5).min(r.w / 2.0).min(r.h / 2.0);
                let stride = size.0 as usize;
                for y in area.y as usize..(area.bottom().ceil() as usize).min(size.1 as usize) {
                    for x in area.x as usize..(area.right().ceil() as usize).min(stride) {
                        let dx = (x as f32 + 0.5 - r.cx()).abs() - (r.w / 2.0 - rad);
                        let dy = (y as f32 + 0.5 - r.cy()).abs() - (r.h / 2.0 - rad);
                        let d = dx.max(dy).min(0.0) + dx.max(0.0).hypot(dy.max(0.0)) - rad;
                        let mut a = (0.5 - d / feather).clamp(0.0, 1.0) * color.a as f32;
                        let i = y * stride + x;
                        if let Some(m) = mask {
                            a *= m.data()[i] as f32 / 255.0;
                        }
                        let a = a.round() as u32;
                        if a > 0 {
                            let p = |c: u8| c as u32 * a / 255;
                            over(&mut px.data_mut()[i * 4..i * 4 + 4], [p(color.r), p(color.g), p(color.b), a]);
                        }
                    }
                }
            }
            Cmd::Text { layout, at, color } => {
                let (x0, y0) = ((at.x * s).round(), (at.y * s).round());
                let area = Rect::new(x0, y0, layout.width * s, layout.height * s).inset(-8.0, -8.0);
                let clip = clips.current();
                let Ok(mask) = clips.mask(&area, size) else { return };
                for run in &layout.runs {
                    self.text(px, run, (x0, y0), *color, &clip, mask);
                }
            }
            Cmd::Image { image, src, rect, radii, alpha } => {
                let Some(d) = image.data() else { return };
                let r = snap(rect, s);
                let Ok(mask) = clips.mask(&r, size) else { return };
                let Some(path) = rounded(&r, &radii.map(|v| v * s)) else { return };
                let (data, k) = self.shrunk(d, src.w / r.w);
                let t = Transform::from_translate(r.x, r.y)
                    .pre_scale(r.w / src.w * k, r.h / src.h * k)
                    .pre_translate(-src.x / k, -src.y / k);
                let shader: Shader = Pattern::new(data, SpreadMode::Pad, FilterQuality::Bilinear, *alpha, t);
                let paint = SkPaint { shader, anti_alias: !radii.is_zero(), ..Default::default() };
                px.fill_path(&path, &paint, FillRule::Winding, id, mask);
            }
            Cmd::Icon { icon, rect, tint, angle, alpha } => {
                let r = snap(rect, s);
                let Ok(mask) = clips.mask(&r, size) else { return };
                let key = (*icon as *const Icon, r.w as u32, r.h as u32, tint.is_some());
                let image =
                    self.icons.entry(key).or_insert_with(|| icon::rasterize(icon, r.w as u32, r.h as u32, tint.is_some()));
                let Some(image) = image else { return };
                let tinted;
                let image = match tint {
                    Some(t) => {
                        let mut i = image.clone();
                        for p in i.data_mut().as_chunks_mut::<4>().0 {
                            let a = p[3] as u32 * t.a as u32 / 255;
                            *p = [t.r, t.g, t.b, 255].map(|c| (c as u32 * a / 255) as u8);
                        }
                        tinted = i;
                        &tinted
                    }
                    None => image,
                };
                let t = Transform::from_rotate_at(angle.to_degrees(), r.cx(), r.cy()).pre_translate(r.x, r.y);
                let quality = if *angle == 0.0 { FilterQuality::Nearest } else { FilterQuality::Bilinear };
                px.draw_pixmap(0, 0, image.as_ref(), &PixmapPaint { opacity: *alpha, quality, ..Default::default() }, t, mask);
            }
            Cmd::Path { path, at, scale, angle, center, paint, color } => {
                let Some(p) = icon::build_path(path.ops()) else { return };
                let t = Transform::from_rotate_at(angle.to_degrees(), center.x * s, center.y * s)
                    .pre_translate(at.x * s, at.y * s)
                    .pre_scale(scale * s, scale * s);
                let Some(p) = p.transform(t) else { return };
                let b = p.bounds();
                let area = Rect::new(b.x(), b.y(), b.width(), b.height()).inset(-20.0, -20.0);
                let Ok(mask) = clips.mask(&area, size) else { return };
                match *paint {
                    Paint::Fill => px.fill_path(&p, &solid(*color), FillRule::Winding, id, mask),
                    Paint::Stroke { width, round } => {
                        let line_cap = if round { LineCap::Round } else { LineCap::Butt };
                        let stroke = Stroke { width: width * s, line_cap, line_join: LineJoin::Round, ..Default::default() };
                        px.stroke_path(&p, &solid(*color), &stroke, id, mask);
                    }
                }
            }
        }
    }

    /// The image, or a halved copy when it is drawn `shrink` times smaller; and the halving.
    fn shrunk<'a>(&'a mut self, d: &'a ImageData, shrink: f32) -> (PixmapRef<'a>, f32) {
        let level = shrink.max(1.0).log2().floor() as u32;
        if level == 0 {
            return (PixmapRef::from_bytes(&d.pixels, d.width, d.height).expect("checked when created"), 1.0);
        }
        let n = 1u32 << level;
        let small = self.small.entry((d.id, level)).or_insert_with(|| {
            let (w, h) = (d.width.div_ceil(n), d.height.div_ceil(n));
            let mut out = Pixmap::new(w, h).expect("smaller than the original");
            for (i, o) in out.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x0, y0) = (i as u32 % w * n, i as u32 / w * n);
                let mut sum = [0u32; 4];
                let mut count = 0;
                for y in y0..(y0 + n).min(d.height) {
                    for x in x0..(x0 + n).min(d.width) {
                        let at = (y * d.width + x) as usize * 4;
                        for (s, v) in sum.iter_mut().zip(&d.pixels[at..at + 4]) {
                            *s += *v as u32;
                        }
                        count += 1;
                    }
                }
                *o = sum.map(|v| (v / count) as u8);
            }
            out
        });
        (small.as_ref(), n as f32)
    }

    fn text(&mut self, px: &mut Pixmap, run: &GlyphRun, at: (f32, f32), c: Color, clip: &Rect, mask: Option<&Mask>) {
        let Some(font) = swash::FontRef::from_index(run.font.data.data(), run.font.index as usize) else { return };
        let coords = coords_hash(&run.coords);
        let stride = px.width() as usize;
        let (cx0, cy0) = (clip.x.max(0.0) as i32, clip.y.max(0.0) as i32);
        let (cx1, cy1) = ((clip.right() as i32).min(px.width() as i32), (clip.bottom() as i32).min(px.height() as i32));
        for g in &run.glyphs {
            let (x, y) = (at.0 + g.x, (at.1 + g.y).round() as i32);
            let bin = ((x - x.floor()) * 4.0) as u8;
            let key = GlyphKey {
                font: (run.font.data.id(), run.font.index),
                size: run.size.to_bits(),
                coords,
                glyph: g.id,
                bin,
                synthesis: (run.skew.unwrap_or(0.0).to_bits(), run.embolden),
            };
            let scaler = &mut self.scaler;
            let image = self.glyphs.entry(key).or_insert_with(|| {
                let mut sc = scaler.builder(font).size(run.size).hint(false).normalized_coords(&run.coords).build();
                let i = Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline])
                    .format(Format::Alpha)
                    .offset(Vector::new(bin as f32 / 4.0, 0.0))
                    .embolden(if run.embolden { run.size / 48.0 } else { 0.0 })
                    .transform(run.skew.map(|a| ZTransform::skew(Angle::from_degrees(a), Angle::ZERO)))
                    .render(&mut sc, g.id)?;
                Some(GlyphImage {
                    left: i.placement.left,
                    top: i.placement.top,
                    w: i.placement.width as usize,
                    h: i.placement.height as usize,
                    color: i.content == Content::Color,
                    data: i.data,
                })
            });
            let Some(i) = image else { continue };
            let (left, top) = (x.floor() as i32 + i.left, y - i.top);
            for gy in (cy0 - top).max(0)..(cy1 - top).min(i.h as i32) {
                for gx in (cx0 - left).max(0)..(cx1 - left).min(i.w as i32) {
                    let o = ((top + gy) as usize * stride) + (left + gx) as usize;
                    let m = mask.map_or(255, |m| m.data()[o] as u32) * c.a as u32 / 255;
                    let p = gy as usize * i.w + gx as usize;
                    let src = if i.color {
                        // Straight alpha from swash; the text colour only sets the opacity.
                        let q = &i.data[p * 4..p * 4 + 4];
                        let a = q[3] as u32 * m / 255;
                        [q[0] as u32 * a / 255, q[1] as u32 * a / 255, q[2] as u32 * a / 255, a]
                    } else {
                        let a = i.data[p] as u32 * m / 255;
                        [c.r as u32 * a / 255, c.g as u32 * a / 255, c.b as u32 * a / 255, a]
                    };
                    if src[3] > 0 {
                        over(&mut px.data_mut()[o * 4..o * 4 + 4], src);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Image, PhysicalSize};

    fn render(cmds: Vec<Cmd>) -> Vec<u8> {
        let scene = Scene { cmds, background: Color::BLACK, size: PhysicalSize::new(20, 20), scale: 2.0 };
        SoftRenderer::new().render(&scene).to_vec()
    }
    fn at(px: &[u8], x: usize, y: usize) -> [u8; 3] {
        let i = (y * 20 + x) * 4;
        [px[i], px[i + 1], px[i + 2]]
    }

    #[test]
    fn clips_shapes_and_images() {
        let r = Rect::new(0.0, 0.0, 10.0, 10.0);
        let white = Cmd::Rect { rect: r, radii: Radii::default(), color: Color::WHITE };
        let px = render(vec![
            Cmd::PushClip { rect: Rect::new(2.0, 2.0, 6.0, 6.0), radius: 3.0 },
            white,
            Cmd::PopClip,
        ]);
        assert_eq!(at(&px, 10, 10), [255; 3]);
        assert_eq!(at(&px, 4, 4), [0; 3], "rounded corner");
        assert_eq!(at(&px, 3, 10), [0; 3]);
        // The left half of a two-pixel image, stretched.
        let image = Image::from_rgba8(2, 1, &[255, 0, 0, 255, 0, 255, 0, 255]);
        let src = Rect::new(0.0, 0.0, 1.0, 1.0);
        let px = render(vec![Cmd::Image { image, src, rect: r, radii: Radii::default(), alpha: 1.0 }]);
        assert_eq!(at(&px, 2, 10), [255, 0, 0]);
    }

    #[test]
    fn shadows_fade_outwards() {
        let px = render(vec![Cmd::Shadow { rect: Rect::new(3.0, 3.0, 4.0, 4.0), radius: 0.0, blur: 2.0, color: Color::WHITE }]);
        let line: Vec<u8> = (0..10).map(|x| at(&px, x, 10)[0]).collect();
        assert!(line.windows(2).all(|w| w[0] <= w[1]) && line[1] == 0 && line[9] > 150, "{line:?}");
    }
}
