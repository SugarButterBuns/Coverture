//! Which parts of the window a frame changes, so that only those are drawn again: while music
//! plays, a few small things move on a screen that otherwise stands still.

use std::collections::VecDeque;
use std::rc::Rc;

use crate::render::{SHADOW_FEATHER, snap};
use crate::scene::{Cmd, Paint, PathData, PathOp, Scene};
use crate::types::{Color, PhysicalSize, Rect};

/// Areas drawn one by one; more changes than this are merged.
const MAX_AREAS: usize = 4;
/// How many frames back a buffer may date from. Swap chains have two to four buffers.
const HISTORY: usize = 4;
/// Drawing everything is simpler once this much of the window changes.
const MOST: f32 = 0.7;

/// The areas (whole physical pixels) to draw for a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Repaint {
    /// What must be drawn again in the buffer that is drawn to; the rest of it is up to date.
    pub areas: Vec<Rect>,
    /// What looks different from the frame on the screen.
    pub changed: Vec<Rect>,
    /// `areas` is the whole window.
    pub full: bool,
}

/// A drawing command with the clips around it, and the pixels it can touch.
struct Placed {
    cmd: Cmd,
    /// Stands for all the clips around the command.
    clip: u64,
    bounds: Rect,
}

/// A rounded clip, in pixels.
#[derive(Clone, Copy)]
struct Rounded {
    rect: Rect,
    radius: f32,
}

/// Remembers what the last frames drew.
#[derive(Default)]
pub struct Damage {
    last: Option<(Color, PhysicalSize, f32)>,
    placed: Vec<Placed>,
    old: Vec<Placed>,
    rounded: Vec<Rounded>,
    /// What each of the last frames changed, newest first.
    history: VecDeque<Vec<Rect>>,
}

impl Damage {
    /// Forgets everything: the next frame is drawn whole. For a new surface or context.
    pub fn reset(&mut self) {
        *self = Damage::default();
    }

    /// What to draw of `scene` into a buffer that holds the frame shown `age` frames ago (1: the
    /// last one, 0: unknown). `None` when it looks just like the last frame.
    pub fn next(&mut self, scene: &Scene, age: usize) -> Option<Repaint> {
        std::mem::swap(&mut self.placed, &mut self.old);
        self.placed.clear();
        self.rounded.clear();
        place(scene, &mut self.placed, &mut self.rounded);
        let window = Rect::new(0.0, 0.0, scene.size.width as f32, scene.size.height as f32);
        let now = (scene.background, scene.size, scene.scale);
        let changed = if self.last.replace(now) == Some(now) {
            let mut a = compare(&self.old, &self.placed);
            fit(&mut a, &window);
            a
        } else {
            self.history.clear();
            vec![window]
        };
        if changed.is_empty() {
            return None;
        }
        self.history.push_front(changed.clone());
        self.history.truncate(HISTORY);
        let mut areas = Vec::new();
        let known = (1..=self.history.len()).contains(&age);
        if known {
            for r in self.history.iter().take(age).flatten() {
                add(&mut areas, *r);
            }
        }
        let full = !known
            || !self.keep_corners(&mut areas, &window)
            || areas.iter().map(|r| r.w * r.h).sum::<f32>() > window.w * window.h * MOST;
        if full {
            areas = vec![window];
        }
        Some(Repaint { areas, changed, full })
    }

    /// Whether the command of `scene` that comes `index`th, not counting clips, shows in `area`.
    #[cfg_attr(not(feature = "opengl"), allow(dead_code))]
    pub(crate) fn touches(&self, index: usize, area: &Rect) -> bool {
        self.placed.get(index).is_none_or(|p| overlap(&p.bounds, area))
    }

    /// An area may cut through a rounded clip only where that is straight: the renderer cuts
    /// everything to the area, and cannot cut to two shapes of which one is round. Otherwise the
    /// area grows around the clip. Returns `false` when that is not possible.
    fn keep_corners(&self, areas: &mut Vec<Rect>, window: &Rect) -> bool {
        loop {
            let cut = areas.iter().find_map(|a| {
                let c = self.rounded.iter().find(|c| {
                    overlap(a, &c.rect) && !holds(a, &c.rect) && !holds(&c.rect.inset(c.radius, c.radius), a)
                })?;
                Some(c.rect)
            });
            match cut {
                None => return true,
                Some(c) if holds(window, &c) => add(areas, c),
                Some(_) => return false,
            }
        }
    }
}

fn overlap(a: &Rect, b: &Rect) -> bool {
    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
}

fn holds(a: &Rect, b: &Rect) -> bool {
    a.x <= b.x && a.y <= b.y && a.right() >= b.right() && a.bottom() >= b.bottom()
}

fn union(a: &Rect, b: &Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}

fn cut(a: &Rect, b: &Rect) -> Rect {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    Rect::new(x, y, (a.right().min(b.right()) - x).max(0.0), (a.bottom().min(b.bottom()) - y).max(0.0))
}

/// Adds `r`, keeping the areas apart from each other and few.
fn add(areas: &mut Vec<Rect>, mut r: Rect) {
    if r.w <= 0.0 || r.h <= 0.0 {
        return;
    }
    loop {
        if let Some(i) = areas.iter().position(|a| overlap(a, &r)) {
            r = union(&r, &areas.swap_remove(i));
        } else if areas.len() < MAX_AREAS {
            return areas.push(r);
        } else {
            // Merged with the one that wastes the least.
            let waste = |a: &Rect| {
                let u = union(a, &r);
                u.w * u.h - a.w * a.h
            };
            let i = (0..areas.len()).min_by(|&a, &b| waste(&areas[a]).total_cmp(&waste(&areas[b]))).unwrap_or(0);
            r = union(&r, &areas.swap_remove(i));
        }
    }
}

/// Whole pixels, inside the window.
fn fit(areas: &mut Vec<Rect>, window: &Rect) {
    for r in std::mem::take(areas) {
        let (x, y) = (r.x.floor(), r.y.floor());
        add(areas, cut(&Rect::new(x, y, r.right().ceil() - x, r.bottom().ceil() - y), window));
    }
}

/// The areas that differ between two frames.
fn compare(old: &[Placed], new: &[Placed]) -> Vec<Rect> {
    let mut areas = Vec::new();
    let mut differ = |p: &Placed| add(&mut areas, p.bounds);
    if old.len() == new.len() {
        for (a, b) in old.iter().zip(new).filter(|(a, b)| !same(a, b)) {
            differ(a);
            differ(b);
        }
    } else {
        // Something came or went: all between the parts that are still the same.
        let start = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
        let (old, new) = (&old[start..], &new[start..]);
        let end = old.iter().rev().zip(new.iter().rev()).take_while(|(a, b)| same(a, b)).count();
        old[..old.len() - end].iter().chain(&new[..new.len() - end]).for_each(&mut differ);
    }
    areas
}

fn same(a: &Placed, b: &Placed) -> bool {
    use Cmd::*;
    a.clip == b.clip
        && match (&a.cmd, &b.cmd) {
            (Rect { rect, radii, color }, Rect { rect: r2, radii: q2, color: c2 }) => (rect, radii, color) == (r2, q2, c2),
            (Border { rect, radii, width, color }, Border { rect: r2, radii: q2, width: w2, color: c2 }) => {
                (rect, radii, width, color) == (r2, q2, w2, c2)
            }
            (Shadow { rect, radius, blur, color }, Shadow { rect: r2, radius: q2, blur: b2, color: c2 }) => {
                (rect, radius, blur, color) == (r2, q2, b2, c2)
            }
            // Layouts come from a cache, so the same text is the same allocation.
            (Text { layout, at, color }, Text { layout: l2, at: a2, color: c2 }) => {
                Rc::ptr_eq(layout, l2) && (at, color) == (a2, c2)
            }
            (Image { image, src, rect, radii, alpha }, Image { image: i2, src: s2, rect: r2, radii: q2, alpha: a2 }) => {
                (image, src, rect, radii, alpha) == (i2, s2, r2, q2, a2)
            }
            (Icon { icon, rect, tint, angle, alpha }, Icon { icon: i2, rect: r2, tint: t2, angle: g2, alpha: a2 }) => {
                std::ptr::eq(*icon, *i2) && (rect, tint, angle, alpha) == (r2, t2, g2, a2)
            }
            (
                Path { path, at, scale, angle, center, paint, color },
                Path { path: p2, at: a2, scale: s2, angle: g2, center: e2, paint: n2, color: c2 },
            ) => (at, scale, angle, center, paint, color) == (a2, s2, g2, e2, n2, c2) && same_path(path, p2),
            _ => false,
        }
}

fn same_path(a: &PathData, b: &PathData) -> bool {
    std::ptr::eq(a.ops(), b.ops()) || a.ops() == b.ops()
}

/// Lists the drawing commands of `scene` with the pixels they can touch.
fn place(scene: &Scene, out: &mut Vec<Placed>, rounded: &mut Vec<Rounded>) {
    let s = scene.scale;
    let window = Rect::new(0.0, 0.0, scene.size.width as f32, scene.size.height as f32);
    let mut clips = vec![(window, 0u64)];
    for cmd in &scene.cmds {
        let (inside, clip) = clips.last().copied().unwrap_or((window, 0));
        match cmd {
            Cmd::PushClip { rect, radius } => {
                let r = snap(rect, s);
                if *radius > 0.0 {
                    rounded.push(Rounded { rect: r, radius: (radius * s).ceil() });
                }
                // FNV-1a over the clip and all those around it.
                let mix = |h: u64, v: f32| (h ^ u64::from(v.to_bits())).wrapping_mul(0x100_0000_01b3);
                let key = [r.x, r.y, r.w, r.h, *radius].into_iter().fold(clip ^ 0xcbf2_9ce4_8422_2325, mix);
                clips.push((cut(&inside, &r), key));
            }
            Cmd::PopClip => {
                clips.pop();
            }
            _ => out.push(Placed { cmd: cmd.clone(), clip, bounds: cut(&inside, &bounds(cmd, s)) }),
        }
    }
}

/// The pixels a command can touch, rather too many than too few.
fn bounds(cmd: &Cmd, s: f32) -> Rect {
    // Smoothed edges reach a little over the shape.
    const EDGE: f32 = 1.5;
    match cmd {
        Cmd::Rect { rect, .. } | Cmd::Border { rect, .. } | Cmd::Image { rect, .. } => snap(rect, s).inset(-EDGE, -EDGE),
        Cmd::Shadow { rect, blur, .. } => {
            let b = blur * s * SHADOW_FEATHER + EDGE;
            Rect::new(rect.x * s, rect.y * s, rect.w * s, rect.h * s).inset(-b, -b)
        }
        Cmd::Text { layout, at, .. } => {
            // Letters may reach out of their line, by accents or a slant: a whole size all round.
            let over = layout.runs.iter().map(|r| r.size).fold(0.0, f32::max) + EDGE;
            Rect::new(at.x * s, at.y * s, layout.width * s, layout.height * s).inset(-over, -over)
        }
        Cmd::Icon { rect, angle, .. } => {
            let r = snap(rect, s);
            let r = if *angle == 0.0 { r } else { turned(&r, (r.cx(), r.cy())) };
            r.inset(-EDGE, -EDGE)
        }
        Cmd::Path { path, at, scale, angle, center, paint, .. } => {
            let mut b: Option<(f32, f32, f32, f32)> = None;
            // Control points are always around the curve.
            let mut to = |x: f32, y: f32| {
                let (x, y) = ((at.x + x * scale) * s, (at.y + y * scale) * s);
                b = Some(b.map_or((x, y, x, y), |(l, t, r, b)| (l.min(x), t.min(y), r.max(x), b.max(y))));
            };
            for op in path.ops() {
                match *op {
                    PathOp::Move(x, y) | PathOp::Line(x, y) => to(x, y),
                    PathOp::Quad(a, b, x, y) => {
                        to(a, b);
                        to(x, y);
                    }
                    PathOp::Cubic(a, b, c, d, x, y) => {
                        to(a, b);
                        to(c, d);
                        to(x, y);
                    }
                    PathOp::Close => {}
                }
            }
            let Some((x0, y0, x1, y1)) = b else { return Rect::default() };
            let r = Rect::new(x0, y0, x1 - x0, y1 - y0);
            let r = if *angle == 0.0 { r } else { turned(&r, (center.x * s, center.y * s)) };
            let over = EDGE + if let Paint::Stroke { width, .. } = paint { width * s } else { 0.0 };
            r.inset(-over, -over)
        }
        Cmd::PushClip { .. } | Cmd::PopClip => Rect::default(),
    }
}

/// Holds `r` turned around `c` by any angle.
fn turned(r: &Rect, c: (f32, f32)) -> Rect {
    let far = |a: f32, b: f32, c: f32| (a - c).abs().max((b - c).abs());
    let d = far(r.x, r.right(), c.0).hypot(far(r.y, r.bottom(), c.1));
    Rect::new(c.0 - d, c.1 - d, 2.0 * d, 2.0 * d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Radii;

    fn dot(x: f32, y: f32) -> Cmd {
        Cmd::Rect { rect: Rect::new(x, y, 10.0, 10.0), radii: Radii::default(), color: Color::rgb(255, 0, 0) }
    }
    fn scene(cmds: Vec<Cmd>) -> Scene {
        Scene { cmds, background: Color::rgb(0, 0, 0), size: PhysicalSize::new(400, 800), scale: 1.0 }
    }
    fn covers(areas: &[Rect], r: Rect) -> bool {
        areas.iter().any(|a| holds(a, &r))
    }

    #[test]
    fn a_frame_like_the_last_one_is_not_drawn() {
        let mut d = Damage::default();
        assert!(d.next(&scene(vec![dot(5.0, 5.0)]), 0).unwrap().full, "the first frame is drawn whole");
        assert_eq!(d.next(&scene(vec![dot(5.0, 5.0)]), 1), None);
        d.reset();
        assert!(d.next(&scene(vec![dot(5.0, 5.0)]), 1).unwrap().full);
    }

    #[test]
    fn only_what_moved_is_drawn() {
        let mut d = Damage::default();
        d.next(&scene(vec![dot(5.0, 5.0), dot(5.0, 700.0)]), 0);
        let r = d.next(&scene(vec![dot(5.0, 5.0), dot(50.0, 700.0)]), 1).unwrap();
        assert!(!r.full && r.areas == r.changed);
        assert!(covers(&r.areas, Rect::new(5.0, 700.0, 10.0, 10.0)), "where it was");
        assert!(covers(&r.areas, Rect::new(50.0, 700.0, 10.0, 10.0)), "where it is");
        assert!(!r.areas.iter().any(|a| overlap(a, &Rect::new(0.0, 0.0, 400.0, 600.0))));
        assert!(!d.touches(0, &r.areas[0]) && r.areas.iter().any(|a| d.touches(1, a)));
    }

    #[test]
    fn an_older_buffer_also_gets_what_changed_since() {
        let mut d = Damage::default();
        for y in [100.0, 200.0, 300.0] {
            d.next(&scene(vec![dot(5.0, y)]), 1);
        }
        let r = d.next(&scene(vec![dot(5.0, 400.0)]), 2).unwrap();
        assert!([200.0, 300.0, 400.0].iter().all(|y| covers(&r.areas, Rect::new(5.0, *y, 10.0, 10.0))));
        assert!(!covers(&r.changed, Rect::new(5.0, 200.0, 10.0, 10.0)), "but that is on the screen already");
        assert!(d.next(&scene(vec![dot(5.0, 500.0)]), 9).unwrap().full, "too old to know");
    }

    #[test]
    fn something_new_in_between_leaves_the_rest_alone() {
        let mut d = Damage::default();
        d.next(&scene(vec![dot(5.0, 5.0), dot(5.0, 700.0)]), 0);
        let r = d.next(&scene(vec![dot(5.0, 5.0), dot(200.0, 300.0), dot(5.0, 700.0)]), 1).unwrap();
        assert_eq!(r.areas.len(), 1);
        assert!(!overlap(&r.areas[0], &Rect::new(5.0, 5.0, 10.0, 10.0)) && !overlap(&r.areas[0], &Rect::new(5.0, 700.0, 10.0, 10.0)));
    }

    #[test]
    fn a_moved_clip_counts() {
        let clipped = |y: f32| {
            let rect = Rect::new(0.0, y, 100.0, 20.0);
            scene(vec![Cmd::PushClip { rect, radius: 0.0 }, dot(5.0, 105.0), Cmd::PopClip])
        };
        let mut d = Damage::default();
        d.next(&clipped(100.0), 0);
        assert!(d.next(&clipped(110.0), 1).is_some());
    }

    #[test]
    fn areas_do_not_cut_through_round_corners() {
        let card = Rect::new(100.0, 100.0, 200.0, 200.0);
        let with = |x: f32, y: f32| scene(vec![Cmd::PushClip { rect: card, radius: 20.0 }, dot(x, y), Cmd::PopClip]);
        let mut d = Damage::default();
        d.next(&with(150.0, 150.0), 0);
        let r = d.next(&with(160.0, 150.0), 1).unwrap();
        assert!(!holds(&r.areas[0], &card), "the middle is straight");
        let r = d.next(&with(102.0, 102.0), 1).unwrap();
        assert!(covers(&r.areas, card), "a corner takes the whole card");
    }

    #[test]
    fn areas_stay_apart_and_few() {
        let mut a = Vec::new();
        for i in 0..40 {
            add(&mut a, Rect::new((i * 37 % 390) as f32, (i * 91 % 780) as f32, 9.0, 9.0));
        }
        assert!(a.len() <= MAX_AREAS);
        for (i, r) in a.iter().enumerate() {
            assert!(!a[i + 1..].iter().any(|o| overlap(o, r)));
        }
    }
}
