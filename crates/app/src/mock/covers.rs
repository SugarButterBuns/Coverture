//! Procedural album art for the mock library: deterministic per seed, cached.

use std::cell::RefCell;
use std::collections::HashMap;

use coverture_ui::Image;

use crate::support::image_from_rgba;

fn hsv(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h = (h.rem_euclid(1.0)) * 6.0;
    let i = h.floor() as i32;
    let f = h - i as f32;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8]
}

fn rng(seed: u64) -> impl FnMut() -> f32 {
    let mut s = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) | 1;
    move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Renders a square RGBA cover: a two-colour gradient with a few soft shapes.
pub fn render_cover(seed: u64, size: u32) -> Vec<u8> {
    let mut r = rng(seed);
    let hue = r();
    let c1 = hsv(hue, 0.45 + r() * 0.4, 0.55 + r() * 0.4);
    let c2 = hsv(hue + 0.08 + r() * 0.3, 0.5 + r() * 0.4, 0.25 + r() * 0.4);
    let style = (r() * 4.0) as u32;
    let circles: Vec<(f32, f32, f32, [u8; 3])> = (0..3)
        .map(|_| (r(), r(), 0.12 + r() * 0.35, hsv(hue + 0.5 + r() * 0.2, 0.3 + r() * 0.5, 0.7 + r() * 0.3)))
        .collect();
    let angle = r() * std::f32::consts::PI;
    let (ca, sa) = (angle.cos(), angle.sin());
    let mut out = vec![0u8; (size * size * 4) as usize];
    let n = size as f32;
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 / n, y as f32 / n);
            let t = ((fx - 0.5) * ca + (fy - 0.5) * sa + 0.5).clamp(0.0, 1.0);
            let mut px = [0f32; 3];
            for k in 0..3 {
                px[k] = c1[k] as f32 * (1.0 - t) + c2[k] as f32 * t;
            }
            match style {
                0 => {
                    for (cx, cy, rad, col) in &circles {
                        let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                        let a = (1.0 - ((d - rad) / 0.01).clamp(0.0, 1.0)) * 0.55;
                        for k in 0..3 {
                            px[k] = px[k] * (1.0 - a) + col[k] as f32 * a;
                        }
                    }
                }
                1 => {
                    let stripe = (((fx + fy) * 8.0).floor() as i32) % 2 == 0;
                    if stripe {
                        for v in &mut px {
                            *v *= 0.82;
                        }
                    }
                }
                2 => {
                    let (cx, cy, _, col) = circles[0];
                    let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                    let ring = ((d * 14.0).sin() * 0.5 + 0.5) * 0.35;
                    for k in 0..3 {
                        px[k] = px[k] * (1.0 - ring) + col[k] as f32 * ring;
                    }
                }
                _ => {
                    let (cx, cy, rad, col) = circles[1];
                    if (fx - cx).abs() < rad * 0.6 && (fy - cy).abs() < rad * 0.6 {
                        for k in 0..3 {
                            px[k] = px[k] * 0.4 + col[k] as f32 * 0.6;
                        }
                    }
                }
            }
            let i = ((y * size + x) * 4) as usize;
            out[i] = px[0] as u8;
            out[i + 1] = px[1] as u8;
            out[i + 2] = px[2] as u8;
            out[i + 3] = 255;
        }
    }
    out
}

/// Lazily rendered covers, keyed by seed.
#[derive(Default)]
pub struct CoverCache {
    small: RefCell<HashMap<u64, Image>>,
    large: RefCell<HashMap<u64, Image>>,
}

impl CoverCache {
    /// List-size cover (rendered at 144 px, ~56 dp at 2.625x).
    pub fn small(&self, seed: u64) -> Image {
        self.small
            .borrow_mut()
            .entry(seed)
            .or_insert_with(|| image_from_rgba(144, 144, &render_cover(seed, 144)))
            .clone()
    }

    /// Hero / playback panel cover.
    pub fn large(&self, seed: u64) -> Image {
        self.large
            .borrow_mut()
            .entry(seed)
            .or_insert_with(|| image_from_rgba(640, 640, &render_cover(seed, 640)))
            .clone()
    }

    /// A tiny blurred copy for the lockscreen backdrop (stretched by the UI).
    pub fn backdrop(&self, seed: u64) -> Image {
        let big = render_cover(seed, 64);
        // Box blur a few times.
        let n = 64usize;
        let mut buf = big;
        for _ in 0..3 {
            let src = buf.clone();
            for y in 0..n {
                for x in 0..n {
                    let mut acc = [0u32; 3];
                    let mut cnt = 0;
                    for dy in -3i32..=3 {
                        for dx in -3i32..=3 {
                            let (sx, sy) = (x as i32 + dx, y as i32 + dy);
                            if sx >= 0 && sy >= 0 && (sx as usize) < n && (sy as usize) < n {
                                let i = (sy as usize * n + sx as usize) * 4;
                                for k in 0..3 {
                                    acc[k] += src[i + k] as u32;
                                }
                                cnt += 1;
                            }
                        }
                    }
                    let i = (y * n + x) * 4;
                    for k in 0..3 {
                        buf[i + k] = (acc[k] / cnt) as u8;
                    }
                }
            }
        }
        image_from_rgba(64, 64, &buf)
    }
}
