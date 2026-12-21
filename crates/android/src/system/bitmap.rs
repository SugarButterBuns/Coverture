//! Cover images: conversion to `android.graphics.Bitmap` / `slint::Image`, and the pixel work the
//! original did with Coil transformations and `RenderEffect` (crop, scale, round, blur) — in
//! Rust, on straight RGBA8 buffers.

use coverture_core::image::CoverImage;
use jni::JNIEnv;
use jni::objects::{JObject, JValue};

use crate::rt::{self, JResult};

/// A Slint image of a cover (for the UI crate).
pub fn slint_image(img: &CoverImage) -> slint::Image {
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&img.rgba, img.width, img.height);
    slint::Image::from_rgba8(buf)
}

/// A `Bitmap` (ARGB_8888) with the pixels of `img`.
pub fn to_bitmap<'l>(env: &mut JNIEnv<'l>, img: &CoverImage) -> JResult<JObject<'l>> {
    let (w, h) = (img.width.max(1) as i32, img.height.max(1) as i32);
    let config = env.get_static_field("android/graphics/Bitmap$Config", "ARGB_8888", "Landroid/graphics/Bitmap$Config;")?.l()?;
    let bitmap = env
        .call_static_method(
            "android/graphics/Bitmap",
            "createBitmap",
            "(IILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;",
            &[JValue::Int(w), JValue::Int(h), JValue::Object(&config)],
        )?
        .l()?;
    if img.rgba.len() >= (w * h * 4) as usize {
        // ARGB_8888 is stored as premultiplied R, G, B, A bytes.
        let mut px: Vec<u8> = img.rgba[..(w * h * 4) as usize].to_vec();
        for p in px.as_chunks_mut::<4>().0 {
            let a = p[3] as u32;
            if a != 255 {
                p[0] = ((p[0] as u32 * a + 127) / 255) as u8;
                p[1] = ((p[1] as u32 * a + 127) / 255) as u8;
                p[2] = ((p[2] as u32 * a + 127) / 255) as u8;
            }
        }
        // SAFETY: the buffer outlives the copyPixelsFromBuffer call that reads it.
        let buffer = unsafe { env.new_direct_byte_buffer(px.as_mut_ptr(), px.len())? };
        env.call_method(&bitmap, "copyPixelsFromBuffer", "(Ljava/nio/Buffer;)V", &[JValue::Object(&buffer)])?;
        drop(px);
    }
    Ok(bitmap)
}

/// A transparent bitmap (the notification's `EMPTY_BITMAP`, 2x2 so palette extraction works).
pub fn empty_bitmap<'l>(env: &mut JNIEnv<'l>, w: i32, h: i32) -> JResult<JObject<'l>> {
    let config = env.get_static_field("android/graphics/Bitmap$Config", "ARGB_8888", "Landroid/graphics/Bitmap$Config;")?.l()?;
    env.call_static_method(
        "android/graphics/Bitmap",
        "createBitmap",
        "(IILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;",
        &[JValue::Int(w), JValue::Int(h), JValue::Object(&config)],
    )?
    .l()
}

/// Center square crop.
pub fn square_crop(img: &CoverImage) -> CoverImage {
    let s = img.width.min(img.height);
    crop(img, (img.width - s) / 2, (img.height - s) / 2, s, s)
}

fn crop(img: &CoverImage, x0: u32, y0: u32, w: u32, h: u32) -> CoverImage {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in y0..y0 + h {
        let start = ((y * img.width + x0) * 4) as usize;
        rgba.extend_from_slice(&img.rgba[start..start + (w * 4) as usize]);
    }
    CoverImage { width: w, height: h, rgba }
}

/// Box-filter resize (each target pixel averages its source area, alpha-weighted).
pub fn resize_area(img: &CoverImage, tw: u32, th: u32) -> CoverImage {
    let (sw, sh) = (img.width as usize, img.height as usize);
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for ty in 0..th as usize {
        let y0 = ty * sh / th as usize;
        let y1 = (((ty + 1) * sh).div_ceil(th as usize)).max(y0 + 1).min(sh);
        for tx in 0..tw as usize {
            let x0 = tx * sw / tw as usize;
            let x1 = (((tx + 1) * sw).div_ceil(tw as usize)).max(x0 + 1).min(sw);
            let (mut r, mut g, mut b, mut a, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for y in y0..y1 {
                let row = y * sw * 4;
                for x in x0..x1 {
                    let p = &img.rgba[row + x * 4..row + x * 4 + 4];
                    let pa = p[3] as u64;
                    r += p[0] as u64 * pa;
                    g += p[1] as u64 * pa;
                    b += p[2] as u64 * pa;
                    a += pa;
                    n += 1;
                }
            }
            let o = (ty * tw as usize + tx) * 4;
            if let (Some(r), Some(g), Some(b)) = (r.checked_div(a), g.checked_div(a), b.checked_div(a)) {
                out[o] = r as u8;
                out[o + 1] = g as u8;
                out[o + 2] = b as u8;
            }
            out[o + 3] = (a / n.max(1)) as u8;
        }
    }
    CoverImage { width: tw, height: th, rgba: out }
}

/// Rounds the corners (anti-aliased alpha mask), `radius` in pixels.
pub fn round_corners(img: &mut CoverImage, radius: f32) {
    let r = radius.min(img.width as f32 / 2.0).min(img.height as f32 / 2.0);
    if r <= 0.0 {
        return;
    }
    let (w, h) = (img.width as f32, img.height as f32);
    let ri = r.ceil() as u32;
    for y in 0..img.height {
        let in_top = y < ri;
        let in_bottom = y + ri >= img.height;
        if !in_top && !in_bottom {
            continue;
        }
        for x in 0..img.width {
            let in_left = x < ri;
            let in_right = x + ri >= img.width;
            if !in_left && !in_right {
                continue;
            }
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let cx = if in_left { r } else { w - r };
            let cy = if in_top { r } else { h - r };
            let (dx, dy) = (px - cx, py - cy);
            if (in_left && px > cx) || (in_right && px < cx) || (in_top && py > cy) || (in_bottom && py < cy) {
                continue;
            }
            let d = (dx * dx + dy * dy).sqrt();
            let cover = (r - d + 0.5).clamp(0.0, 1.0);
            if cover < 1.0 {
                let i = ((y * img.width + x) * 4 + 3) as usize;
                img.rgba[i] = (img.rgba[i] as f32 * cover).round() as u8;
            }
        }
    }
}

/// Three box-blur passes (≈ gaussian with sigma ≈ radius / 1.7), in place, clamped edges.
pub fn blur(img: &mut CoverImage, radius: u32) {
    if radius == 0 {
        return;
    }
    for _ in 0..3 {
        box_blur_h(img, radius);
        box_blur_v(img, radius);
    }
}

fn box_blur_h(img: &mut CoverImage, r: u32) {
    let (w, h) = (img.width as i64, img.height as i64);
    let r = r as i64;
    let mut line = vec![0u32; (w * 4) as usize];
    for y in 0..h {
        let row = (y * w * 4) as usize;
        let mut acc = [0u32; 4];
        let px = |x: i64, c: usize, rgba: &[u8]| rgba[row + (x.clamp(0, w - 1) * 4) as usize + c] as u32;
        for (c, a) in acc.iter_mut().enumerate() {
            for x in -r..=r {
                *a += px(x, c, &img.rgba);
            }
        }
        let n = (2 * r + 1) as u32;
        for x in 0..w {
            for c in 0..4 {
                line[(x * 4) as usize + c] = acc[c] / n;
                acc[c] = acc[c] + px(x + r + 1, c, &img.rgba) - px(x - r, c, &img.rgba);
            }
        }
        for (i, v) in line.iter().enumerate() {
            img.rgba[row + i] = *v as u8;
        }
    }
}

fn box_blur_v(img: &mut CoverImage, r: u32) {
    let (w, h) = (img.width as i64, img.height as i64);
    let r = r as i64;
    let mut col = vec![0u32; (h * 4) as usize];
    for x in 0..w {
        let mut acc = [0u32; 4];
        let px = |y: i64, c: usize, rgba: &[u8]| rgba[((y.clamp(0, h - 1) * w + x) * 4) as usize + c] as u32;
        for (c, a) in acc.iter_mut().enumerate() {
            for y in -r..=r {
                *a += px(y, c, &img.rgba);
            }
        }
        let n = (2 * r + 1) as u32;
        for y in 0..h {
            for c in 0..4 {
                col[(y * 4) as usize + c] = acc[c] / n;
                acc[c] = acc[c] + px(y + r + 1, c, &img.rgba) - px(y - r, c, &img.rgba);
            }
        }
        for y in 0..h {
            for c in 0..4 {
                img.rgba[((y * w + x) * 4) as usize + c] = col[(y * 4) as usize + c] as u8;
            }
        }
    }
}

/// Width of the backdrop copy (`BLUR_WIDTH_PX`, `OLD_BLUR_WIDTH_PX` before Android 12).
const BLUR_WIDTH_PX: u32 = 96;
const OLD_BLUR_WIDTH_PX: u32 = 12;
/// `BLUR_RADIUS_DP`.
const BLUR_RADIUS_DP: f32 = 40.0;

/// The lockscreen player's backdrop (`LockscreenActivity.showCover` + `setupBackdropBlur`): a
/// small copy of the cover, blurred. The original blurred the 96 px copy on the GPU with a 40 dp
/// radius *at screen scale* (Android 12+), and just stretched a 12 px copy before; this blurs
/// the 96 px copy on the CPU with the equivalent radius (in small-image pixels) and keeps the
/// 12 px behaviour below Android 12. Show it stretched (`image-fit: cover`, smooth scaling).
pub fn backdrop_image(cover: &CoverImage) -> CoverImage {
    let new = rt::sdk_int() >= 31;
    let width = if new { BLUR_WIDTH_PX } else { OLD_BLUR_WIDTH_PX };
    let height = ((width as f32 * cover.height as f32 / cover.width.max(1) as f32) as u32).max(1);
    let mut small = resize_area(cover, width.min(cover.width.max(1)), height.min(cover.height.max(1)));
    if new {
        let screen = screen_width_px().max(1.0);
        let radius = super::res::dp(BLUR_RADIUS_DP) * small.width as f32 / screen;
        // Three box passes of radius r ≈ a gaussian of sigma ≈ r; RenderEffect's radius is ~2σ.
        blur(&mut small, (radius / 2.0).round().max(1.0) as u32);
    }
    small
}

fn screen_width_px() -> f32 {
    rt::try_with_env(|env| {
        let res = env.call_method(rt::context()?, "getResources", "()Landroid/content/res/Resources;", &[])?.l()?;
        let dm = env.call_method(&res, "getDisplayMetrics", "()Landroid/util/DisplayMetrics;", &[])?.l()?;
        let w = env.get_field(&dm, "widthPixels", "I")?.i()?;
        let h = env.get_field(&dm, "heightPixels", "I")?.i()?;
        Ok(w.min(h) as f32)
    })
    .unwrap_or(1080.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, c: [u8; 4]) -> CoverImage {
        CoverImage { width: w, height: h, rgba: c.iter().copied().cycle().take((w * h * 4) as usize).collect() }
    }

    #[test]
    fn resize_keeps_color() {
        let img = solid(100, 50, [10, 20, 30, 255]);
        let s = resize_area(&img, 10, 5);
        assert_eq!((s.width, s.height), (10, 5));
        assert_eq!(&s.rgba[..4], &[10, 20, 30, 255]);
    }

    #[test]
    fn rounding_clears_corners_only() {
        let mut img = solid(40, 40, [255, 255, 255, 255]);
        round_corners(&mut img, 10.0);
        assert_eq!(img.rgba[3], 0);
        assert_eq!(img.rgba[((20 * 40 + 20) * 4 + 3) as usize], 255);
    }
}
