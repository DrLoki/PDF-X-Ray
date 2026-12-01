//! Page skew of scans: estimated from the text lines and corrected before
//! the OCR.
//!
//! The detector boxes text with axis-aligned rectangles, so a page turned by
//! a fraction of a degree is enough for a long line to drift into the next
//! one (2000 px at 0.5° drift by 17 px): the box then holds pieces of two
//! lines and the recognition fails. The angle is the one that makes the
//! row profile of the dark pixels sharpest (lines fall on few rows); the
//! page is turned back when that clearly beats the page as it is, which
//! leaves comics and drawings (no dominant direction) alone.

use crate::model::Bounds;
use image::{Rgb, RgbImage};

/// Largest skew looked for, in degrees.
const MAX_SKEW: f32 = 4.0;
/// Smallest skew worth correcting, in degrees.
const MIN_SKEW: f32 = 0.1;
/// The best angle's profile must beat the unturned one by this factor.
const MIN_GAIN: f64 = 1.02;
/// Luminance under which a pixel counts as ink.
const DARK: u32 = 110;

/// Skew of the text lines in degrees: lines run along y = c − x·tan(a)
/// (positive: rising to the right). `None` when the page looks straight or
/// has no dominant line direction.
pub fn estimate_skew(img: &RgbImage) -> Option<f32> {
    let (w, h) = img.dimensions();
    let k = (w.max(h)).div_ceil(1000).max(1);
    let (sw, sh) = (w / k, h / k);
    if sw < 50 || sh < 50 {
        return None;
    }
    // ink pixels of the page reduced to ~1000 px (block means)
    let mut ink: Vec<(f32, f32)> = Vec::new();
    for by in 0..sh {
        for bx in 0..sw {
            let mut sum = 0u32;
            for y in by * k..(by + 1) * k {
                for x in bx * k..(bx + 1) * k {
                    let p = img.get_pixel(x, y);
                    sum += (p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10;
                }
            }
            if sum / (k * k) < DARK {
                ink.push((bx as f32, by as f32));
            }
        }
    }
    if ink.len() < 200 {
        return None;
    }
    let rows = (sh as f32 + sw as f32 * (MAX_SKEW + 0.5).to_radians().tan()) as usize * 2 + 2;
    let mut hist = vec![0u32; rows];
    let off = sw as f32 * (MAX_SKEW + 0.5).to_radians().tan() + 1.0;
    let mut score = |a: f32| -> f64 {
        hist.iter_mut().for_each(|v| *v = 0);
        let t = a.to_radians().tan();
        for &(x, y) in &ink {
            hist[(y + x * t + off).round() as usize] += 1;
        }
        hist.iter().map(|&v| (v as f64) * (v as f64)).sum()
    };
    let flat = score(0.0);
    let mut best = (0.0f32, flat);
    let mut a = -MAX_SKEW;
    while a <= MAX_SKEW + 1e-3 {
        let s = score(a);
        if s > best.1 {
            best = (a, s);
        }
        a += 0.2;
    }
    let coarse = best.0;
    let mut a = coarse - 0.2;
    while a <= coarse + 0.2 + 1e-3 {
        let s = score(a);
        if s > best.1 {
            best = (a, s);
        }
        a += 0.02;
    }
    (best.0.abs() >= MIN_SKEW && best.1 >= flat * MIN_GAIN).then_some(best.0)
}

/// Source pixel of output pixel (x, y) for a turn of `phi` degrees
/// counter-clockwise about the centre (also: a point of the turned page
/// back on the original page).
fn source(x: f32, y: f32, phi: f32, w: u32, h: u32) -> (f32, f32) {
    let (s, c) = phi.to_radians().sin_cos();
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    (cx + (x - cx) * c - (y - cy) * s, cy + (x - cx) * s + (y - cy) * c)
}

/// The page turned by `phi` degrees counter-clockwise about its centre
/// (bilinear, white outside), same size.
pub fn rotate(img: &RgbImage, phi: f32) -> RgbImage {
    use rayon::prelude::*;
    let (w, h) = img.dimensions();
    let mut out = vec![255u8; w as usize * h as usize * 3];
    out.par_chunks_mut(w as usize * 3).enumerate().for_each(|(y, row)| {
        for x in 0..w as usize {
            let (sx, sy) = source(x as f32 + 0.5, y as f32 + 0.5, phi, w, h);
            let (fx, fy) = (sx - 0.5, sy - 0.5);
            let (x0, y0) = (fx.floor(), fy.floor());
            let (tx, ty) = (fx - x0, fy - y0);
            let px = |xx: f32, yy: f32| -> [f32; 3] {
                if xx < 0.0 || yy < 0.0 || xx >= w as f32 || yy >= h as f32 {
                    [255.0; 3]
                } else {
                    let Rgb(p) = *img.get_pixel(xx as u32, yy as u32);
                    [p[0] as f32, p[1] as f32, p[2] as f32]
                }
            };
            let (a, b, c, d) = (px(x0, y0), px(x0 + 1.0, y0), px(x0, y0 + 1.0), px(x0 + 1.0, y0 + 1.0));
            for ch in 0..3 {
                let top = a[ch] + (b[ch] - a[ch]) * tx;
                let bottom = c[ch] + (d[ch] - c[ch]) * tx;
                row[x * 3 + ch] = (top + (bottom - top) * ty).round().clamp(0.0, 255.0) as u8;
            }
        }
    });
    RgbImage::from_raw(w, h, out).expect("buffer size")
}

/// A box of the page turned by `phi` (see [`rotate`]) on the original
/// page: same size, centred on its turned centre, clamped to the page. Not
/// the bounds of the turned corners: a long line would grow taller and
/// look set in a bigger font.
pub fn unrotate_bounds(b: &Bounds, phi: f32, w: u32, h: u32) -> Bounds {
    let (cx, cy) = source(b.cx(), b.cy(), phi, w, h);
    let x = (cx - b.w / 2.0).clamp(0.0, (w as f32 - b.w).max(0.0));
    let y = (cy - b.h / 2.0).clamp(0.0, (h as f32 - b.h).max(0.0));
    Bounds { x, y, w: b.w.min(w as f32), h: b.h.min(h as f32) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page of dark text-like bars.
    fn page() -> RgbImage {
        let mut img = RgbImage::from_pixel(1200, 1600, Rgb([250, 250, 250]));
        for line in 0..30 {
            let y0 = 100 + line * 45;
            for y in y0..y0 + 18 {
                for x in 100..1100 {
                    // words: gaps every 80 px
                    if x % 80 < 64 && (x / 7 + y) % 3 != 0 {
                        img.put_pixel(x, y, Rgb([20, 20, 20]));
                    }
                }
            }
        }
        img
    }

    #[test]
    fn straight_page_is_left_alone() {
        assert_eq!(estimate_skew(&page()), None);
    }

    #[test]
    fn turned_page_is_measured_and_turned_back() {
        let turned = rotate(&page(), 1.5);
        let a = estimate_skew(&turned).expect("skew");
        assert!((a - 1.5).abs() < 0.1, "{a}");
        let back = rotate(&turned, -a);
        assert_eq!(estimate_skew(&back), None);
        // a box of the straightened page lands back on the turned one
        let b = Bounds { x: 100.0, y: 100.0, w: 1000.0, h: 18.0 };
        let u = unrotate_bounds(&b, -a, 1200, 1600);
        assert_eq!((u.w, u.h), (1000.0, 18.0));
        // its centre is where the turned page has it
        let (cx, cy) = source(b.cx(), b.cy(), -a, 1200, 1600);
        assert!((u.cx() - cx).abs() < 0.01 && (u.cy() - cy).abs() < 0.01);
    }
}
