//! OpenGL drawing with femtovg. The caller owns the context and makes it current.

use std::collections::HashMap;
use std::ffi::{CStr, c_void};

use femtovg::renderer::OpenGl;
use femtovg::{
    Canvas, Color as VgColor, FontId, ImageFlags, ImageId, ImageSource, LineCap, LineJoin, Paint as VgPaint, Path,
    PositionedGlyph, TextContext,
};
use imgref::ImgRef;
use rgb::FromSlice;

use super::{SHADOW_FEATHER, snap};
use crate::damage::{Damage, Repaint};
use crate::icon::{self, Icon};
use crate::scene::{Cmd, Paint, PathOp, Scene};
use crate::types::{Color, ImageData, Radii, Rect};

#[derive(PartialEq, Eq, Hash)]
enum TextureKey {
    Image(u64),
    Icon(*const Icon, u32, u32, bool),
}

struct Texture {
    id: ImageId,
    bytes: usize,
    used: u64,
}

/// Rectangles not drawn in the last frame are dropped once there are more than this.
const MOST_SHAPES: usize = 1024;

/// Textures not drawn recently are dropped once all of them take more than this.
const TEXTURE_BUDGET: usize = 48 << 20;

pub struct GlRenderer {
    canvas: Canvas<OpenGl>,
    fonts: TextContext,
    font_ids: HashMap<(u64, u32), Option<FontId>>,
    textures: HashMap<TextureKey, Texture>,
    shapes: Shapes,
    bytes: usize,
    frame: u64,
}

fn color(c: Color) -> VgColor {
    VgColor::rgba(c.r, c.g, c.b, c.a)
}

/// Rectangles drawn lately. A [`Path`] keeps its triangles for the next time it is drawn, and most
/// of a frame is the same as the one before it.
#[derive(Default)]
struct Shapes(HashMap<[u32; 8], (Path, u64)>);

impl Shapes {
    fn get(&mut self, r: &Rect, radii: &Radii, frame: u64) -> &Path {
        let [tl, tr, br, bl] = radii.0;
        let key = [r.x, r.y, r.w, r.h, tl, tr, br, bl].map(f32::to_bits);
        let (path, used) = self.0.entry(key).or_insert_with(|| {
            let mut p = Path::new();
            if radii.is_zero() {
                p.rect(r.x, r.y, r.w, r.h);
            } else {
                p.rounded_rect_varying(r.x, r.y, r.w, r.h, tl, tr, br, bl);
            }
            (p, frame)
        });
        *used = frame;
        path
    }
}

impl GlRenderer {
    /// # Safety
    /// An OpenGL ES 2 (or later) context must be current, and `load` must return its functions.
    pub unsafe fn new(load: impl FnMut(&CStr) -> *const c_void) -> Result<Self, String> {
        // SAFETY: passed on to the caller.
        let gl = unsafe { OpenGl::new_from_function_cstr(load) }.map_err(|e| e.to_string())?;
        let fonts = TextContext::default();
        let canvas = Canvas::new_with_text_context(gl, fonts.clone()).map_err(|e| e.to_string())?;
        Ok(GlRenderer { canvas, fonts, font_ids: HashMap::new(), textures: HashMap::new(), shapes: Shapes::default(), bytes: 0, frame: 0 })
    }

    /// Frees every texture that can be made again.
    pub fn trim(&mut self) {
        for (_, t) in self.textures.drain() {
            self.canvas.delete_image(t.id);
        }
        self.shapes.0.clear();
        self.bytes = 0;
    }

    fn upload(&mut self, key: TextureKey, px: &[u8], w: u32, h: u32, flags: ImageFlags) -> Option<ImageId> {
        let src = ImageSource::Rgba(ImgRef::new(px.as_rgba(), w as usize, h as usize));
        let id = self
            .canvas
            .create_image(src, ImageFlags::PREMULTIPLIED | flags)
            .inspect_err(|e| log::error!("uploading a {w}x{h} image failed: {e}"))
            .ok()?;
        self.bytes += px.len();
        self.textures.insert(key, Texture { id, bytes: px.len(), used: self.frame });
        Some(id)
    }

    fn image(&mut self, d: &ImageData, shrink: f32) -> Option<ImageId> {
        if let Some(t) = self.textures.get_mut(&TextureKey::Image(d.id)) {
            t.used = self.frame;
            return Some(t.id);
        }
        // Mipmaps only when drawn much smaller: they cost memory and time.
        let flags = if shrink > 1.5 { ImageFlags::GENERATE_MIPMAPS } else { ImageFlags::empty() };
        self.upload(TextureKey::Image(d.id), &d.pixels, d.width, d.height, flags)
    }

    fn icon(&mut self, i: &'static Icon, w: u32, h: u32, mask: bool) -> Option<ImageId> {
        let key = TextureKey::Icon(i, w, h, mask);
        if let Some(t) = self.textures.get_mut(&key) {
            t.used = self.frame;
            return Some(t.id);
        }
        let px = icon::rasterize(i, w, h, mask)?;
        self.upload(key, px.data(), w, h, ImageFlags::empty())
    }

    /// Draws the parts of `scene` that `repaint` names into the current surface, without swapping
    /// buffers. `damage` is what `repaint` came from.
    pub fn render(&mut self, scene: &Scene, damage: &Damage, repaint: &Repaint) {
        self.frame += 1;
        self.canvas.set_size(scene.size.width, scene.size.height, 1.0);
        self.canvas.reset();
        for area in &repaint.areas {
            self.canvas.clear_rect(area.x as u32, area.y as u32, area.w as u32, area.h as u32, color(scene.background));
            self.canvas.save();
            if !repaint.full {
                self.canvas.scissor(area.x, area.y, area.w, area.h);
            }
            self.draw(scene, |i| repaint.full || damage.touches(i, area));
            self.canvas.restore();
        }
        self.canvas.flush_to_output(());
        if self.shapes.0.len() > MOST_SHAPES {
            self.shapes.0.retain(|_, (_, used)| *used == self.frame);
        }
        self.evict();
    }

    /// Draws the commands for which `shows` is true, given their number not counting clips.
    fn draw(&mut self, scene: &Scene, shows: impl Fn(usize) -> bool) {
        let s = scene.scale;
        let mut index = 0;
        // Everything below is in physical pixels.
        for c in &scene.cmds {
            if !matches!(c, Cmd::PushClip { .. } | Cmd::PopClip) {
                index += 1;
                if !shows(index - 1) {
                    // Still on the screen, so its picture is still in use.
                    if let Cmd::Image { image, .. } = c
                        && let Some(t) = image.data().and_then(|d| self.textures.get_mut(&TextureKey::Image(d.id)))
                    {
                        t.used = self.frame;
                    }
                    continue;
                }
            }
            match c {
                Cmd::PushClip { rect, radius } => {
                    let r = snap(rect, s);
                    self.canvas.save();
                    self.canvas.intersect_rounded_scissor(r.x, r.y, r.w, r.h, radius * s);
                }
                Cmd::PopClip => self.canvas.restore(),
                Cmd::Rect { rect, radii, color: c } => {
                    let r = snap(rect, s);
                    // Square corners on whole pixels need no smoothing (and then cost less).
                    let paint = VgPaint::color(color(*c)).with_anti_alias(!radii.is_zero());
                    self.canvas.fill_path(self.shapes.get(&r, &radii.map(|v| v * s), self.frame), &paint);
                }
                Cmd::Border { rect, radii, width, color: c } => {
                    let bw = (width * s).round().max(1.0);
                    let r = snap(rect, s).inset(bw / 2.0, bw / 2.0);
                    let path = self.shapes.get(&r, &radii.map(|v| (v * s - bw / 2.0).max(0.0)), self.frame);
                    self.canvas.stroke_path(path, &VgPaint::color(color(*c)).with_line_width(bw));
                }
                Cmd::Shadow { rect, radius, blur, color: c } => {
                    let r = Rect::new(rect.x * s, rect.y * s, rect.w * s, rect.h * s);
                    let (b, f) = (blur * s, blur * s * SHADOW_FEATHER);
                    let paint = VgPaint::box_gradient(
                        r.x, r.y, r.w, r.h, radius * s + b * 0.5, f, color(*c), color(Color { a: 0, ..*c }),
                    );
                    let o = r.inset(-b, -b);
                    self.canvas.fill_path(self.shapes.get(&o, &Radii::default(), self.frame), &paint.with_anti_alias(false));
                }
                Cmd::Text { layout, at, color: c } => {
                    let (x0, y0) = ((at.x * s).round(), (at.y * s).round());
                    for run in &layout.runs {
                        let key = (run.font.data.id(), run.font.index);
                        let fonts = &self.fonts;
                        let Some(font) = *self.font_ids.entry(key).or_insert_with(|| {
                            fonts
                                .add_shared_font_with_index(run.font.data.clone(), run.font.index)
                                .inspect_err(|e| log::error!("loading a font failed: {e}"))
                                .ok()
                        }) else {
                            continue;
                        };
                        let paint = VgPaint::color(color(*c)).with_font_size(run.size);
                        let glyphs = run.glyphs.iter().map(|g| PositionedGlyph {
                            x: x0 + g.x,
                            y: (y0 + g.y).round(),
                            glyph_id: g.id,
                        });
                        if let Err(e) = self.canvas.fill_glyph_run(font, &run.coords, glyphs, &paint) {
                            log::error!("drawing text failed: {e}");
                        }
                    }
                }
                Cmd::Image { image, src, rect, radii, alpha } => {
                    let Some(d) = image.data() else { continue };
                    let r = snap(rect, s);
                    let (sx, sy) = (r.w / src.w, r.h / src.h);
                    let Some(id) = self.image(d, 1.0 / sx) else { continue };
                    let (iw, ih) = (d.width as f32 * sx, d.height as f32 * sy);
                    let paint = VgPaint::image(id, r.x - src.x * sx, r.y - src.y * sy, iw, ih, 0.0, *alpha)
                        .with_anti_alias(!radii.is_zero());
                    self.canvas.fill_path(self.shapes.get(&r, &radii.map(|v| v * s), self.frame), &paint);
                }
                Cmd::Icon { icon, rect, tint, angle, alpha } => {
                    let r = snap(rect, s);
                    let Some(id) = self.icon(icon, r.w as u32, r.h as u32, tint.is_some()) else { continue };
                    self.canvas.save();
                    if *angle != 0.0 {
                        self.canvas.translate(r.cx(), r.cy());
                        self.canvas.rotate(*angle);
                        self.canvas.translate(-r.cx(), -r.cy());
                    }
                    let paint = match tint {
                        Some(t) => VgPaint::image_tint(id, r.x, r.y, r.w, r.h, 0.0, color(*t)),
                        None => VgPaint::image(id, r.x, r.y, r.w, r.h, 0.0, *alpha),
                    };
                    self.canvas.fill_path(self.shapes.get(&r, &Radii::default(), self.frame), &paint.with_anti_alias(*angle != 0.0));
                    self.canvas.restore();
                }
                Cmd::Path { path, at, scale, angle, center, paint, color: c } => {
                    self.canvas.save();
                    if *angle != 0.0 {
                        self.canvas.translate(center.x * s, center.y * s);
                        self.canvas.rotate(*angle);
                        self.canvas.translate(-center.x * s, -center.y * s);
                    }
                    let k = scale * s;
                    let (ox, oy) = (at.x * s, at.y * s);
                    let (x, y) = (|v: f32| ox + v * k, |v: f32| oy + v * k);
                    let mut p = Path::new();
                    for op in path.ops() {
                        match *op {
                            PathOp::Move(a, b) => p.move_to(x(a), y(b)),
                            PathOp::Line(a, b) => p.line_to(x(a), y(b)),
                            PathOp::Quad(a, b, c, d) => p.quad_to(x(a), y(b), x(c), y(d)),
                            PathOp::Cubic(a, b, c, d, e, f) => p.bezier_to(x(a), y(b), x(c), y(d), x(e), y(f)),
                            PathOp::Close => p.close(),
                        }
                    }
                    let vg = VgPaint::color(color(*c));
                    match *paint {
                        Paint::Fill => self.canvas.fill_path(&p, &vg),
                        Paint::Stroke { width, round } => {
                            let cap = if round { LineCap::Round } else { LineCap::Butt };
                            let vg = vg.with_line_width(width * s).with_line_cap(cap).with_line_join(LineJoin::Round);
                            self.canvas.stroke_path(&p, &vg)
                        }
                    }
                    self.canvas.restore();
                }
            }
        }
    }

    fn evict(&mut self) {
        if self.bytes <= TEXTURE_BUDGET {
            return;
        }
        let mut old: Vec<u64> = self.textures.values().map(|t| t.used).filter(|u| *u < self.frame).collect();
        old.sort_unstable();
        // The older half goes: evicting one by one would do this work every frame.
        let Some(&limit) = old.get(old.len() / 2) else { return };
        let frame = self.frame;
        for (_, t) in self.textures.extract_if(|_, t| t.used <= limit && t.used < frame) {
            self.canvas.delete_image(t.id);
            self.bytes -= t.bytes;
        }
    }
}
