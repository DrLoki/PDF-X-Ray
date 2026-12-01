//! PaddleOCR PP-OCRv5 on `rten`.
//!
//! - Detection (`PP-OCRv5_mobile_det`, DBNet): the image is resized so its
//!   longer side is at most `det_max_side` (multiple of 32), normalised with
//!   the ImageNet mean/std in BGR order; the output is a text-probability
//!   map. Pixels above `DB_THRESH` form connected regions; a region is kept
//!   when its mean probability reaches `DB_BOX_THRESH`, and its box is grown
//!   back by the DB "unclip" distance (area × ratio / perimeter), since the
//!   model is trained on shrunk text regions.
//! - Recognition (`latin_PP-OCRv5_mobile_rec`, CTC): each box is cropped from
//!   the full-resolution image, resized to height 48, normalised to [-1, 1]
//!   (BGR) and decoded greedily. Index 0 is the CTC blank, then the
//!   characters of the dictionary, then the space. Tall boxes are also tried
//!   rotated by ±90° and the most confident reading wins (vertical credits).
//!
//! The parameters follow the `inference.yml` shipped with the models.
//!
//! Japanese (the `paddleocr-v5-cjk` set): vertical columns are read with the
//! same rotation (PaddleOCR turns tall crops counter-clockwise); the
//! furigana (ruby: small kana beside a column, above a horizontal line) is
//! removed — blanked inside the crop of the main text ([`strip_ruby`]), and
//! dropped when it was detected as a thin line of its own
//! ([`drop_ruby_lines`]).

use super::{OcrEngine, OcrLine, OcrPage, OcrWord, MIN_LINE_CONF};
use crate::model::Bounds;
use image::{imageops, imageops::FilterType, RgbImage};
use rten::Model;
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, Tensor};
use std::path::Path;
use std::time::Instant;


const DB_THRESH: f32 = 0.3;
const DB_BOX_THRESH: f32 = 0.6;
const DB_UNCLIP: f32 = 1.5;
const DET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const DET_STD: [f32; 3] = [0.229, 0.224, 0.225];
const REC_HEIGHT: u32 = 48;
const REC_MAX_WIDTH: u32 = 3200;
const REC_BATCH: usize = 8;
/// A box this much taller than wide is also tried as vertical text.
const VERTICAL_RATIO: f32 = 1.5;

#[derive(Debug, Clone)]
pub struct PaddleParams {
    /// Longer side of the detection input, in pixels.
    pub det_max_side: u32,
}

impl Default for PaddleParams {
    fn default() -> Self {
        PaddleParams { det_max_side: 1600 }
    }
}

pub struct PaddleOcr {
    /// Model set id (`paddleocr-v5-latin`, `paddleocr-v5-cjk`).
    id: String,
    /// Japanese / Chinese set: furigana handling.
    cjk: bool,
    det: Model,
    rec: Model,
    dict: Vec<String>,
    pub params: PaddleParams,
}

/// Read the character list (`PostProcess.character_dict`) from the
/// recognition model's `inference.yml`. Only the subset of YAML used there
/// is understood: a block sequence of plain, single- or double-quoted scalars.
pub fn parse_dict(yml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut indent: Option<usize> = None;
    let mut on = false;
    for l in yml.lines() {
        let t = l.trim_start();
        if !on {
            if t.starts_with("character_dict:") {
                on = true;
            }
            continue;
        }
        if t.is_empty() {
            continue;
        }
        let ind = l.len() - t.len();
        if !t.starts_with("- ") && t != "-" {
            break;
        }
        match indent {
            None => indent = Some(ind),
            Some(i) if i != ind => break,
            _ => {}
        }
        let v = t.strip_prefix('-').unwrap_or("").strip_prefix(' ').unwrap_or("");
        out.push(unquote(v));
    }
    out
}

fn unquote(v: &str) -> String {
    let n = v.chars().count();
    if n >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        return v[1..v.len() - 1].replace("''", "'");
    }
    if n >= 2 && v.starts_with('"') && v.ends_with('"') {
        let inner = &v[1..v.len() - 1];
        let mut s = String::new();
        let mut it = inner.chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                s.push(c);
                continue;
            }
            match it.next() {
                Some('n') => s.push('\n'),
                Some('t') => s.push('\t'),
                Some('u') => {
                    let hex: String = it.by_ref().take(4).collect();
                    if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        s.push(ch);
                    }
                }
                Some(o) => s.push(o),
                None => {}
            }
        }
        return s;
    }
    v.to_string()
}

impl PaddleOcr {
    pub fn load(id: &str, det: &Path, rec: &Path, dict_yml: &Path) -> Result<PaddleOcr, String> {
        let det = Model::load_file(det).map_err(|e| format!("{}: {e}", det.display()))?;
        let rec = Model::load_file(rec).map_err(|e| format!("{}: {e}", rec.display()))?;
        let yml = std::fs::read_to_string(dict_yml).map_err(|e| format!("{}: {e}", dict_yml.display()))?;
        let dict = parse_dict(&yml);
        if dict.len() < 50 {
            return Err(format!("{}: character dictionary not found", dict_yml.display()));
        }
        Ok(PaddleOcr { id: id.to_string(), cjk: id.contains("cjk"), det, rec, dict, params: PaddleParams::default() })
    }

    /// Detected text boxes in image pixels, with their mean probability.
    fn detect(&self, img: &RgbImage) -> Result<Vec<(Bounds, f32)>, String> {
        let (w, h) = img.dimensions();
        let s = (self.params.det_max_side as f32 / w.max(h) as f32).min(1.0);
        let rw = (((w as f32 * s) / 32.0).round() as u32 * 32).max(32);
        let rh = (((h as f32 * s) / 32.0).round() as u32 * 32).max(32);
        let r = imageops::resize(img, rw, rh, FilterType::Triangle);
        let mut t = NdTensor::<f32, 4>::zeros([1, 3, rh as usize, rw as usize]);
        for (x, y, p) in r.enumerate_pixels() {
            let bgr = [p[2], p[1], p[0]];
            for c in 0..3 {
                t[[0, c, y as usize, x as usize]] = (bgr[c] as f32 / 255.0 - DET_MEAN[c]) / DET_STD[c];
            }
        }
        let out: Tensor<f32> = self
            .det
            .run_one(t.view().into(), None)
            .map_err(|e| format!("detection: {e}"))?
            .try_into()
            .map_err(|e| format!("detection output: {e:?}"))?;
        let sh = out.shape();
        if sh.len() != 4 {
            return Err(format!("detection output shape {:?}", sh));
        }
        let (oh, ow) = (sh[2], sh[3]);
        let prob = out.reshaped([oh, ow]).to_tensor();
        let sx = w as f32 / ow as f32;
        let sy = h as f32 / oh as f32;

        // connected regions of the thresholded map (4-connectivity)
        let mut seen = vec![false; oh * ow];
        let mut stack = Vec::new();
        let mut boxes = Vec::new();
        for y0 in 0..oh {
            for x0 in 0..ow {
                if seen[y0 * ow + x0] || prob[[y0, x0]] <= DB_THRESH {
                    continue;
                }
                seen[y0 * ow + x0] = true;
                stack.push((x0, y0));
                let (mut bx0, mut by0, mut bx1, mut by1) = (x0, y0, x0, y0);
                let (mut sum, mut n) = (0f32, 0usize);
                while let Some((x, y)) = stack.pop() {
                    bx0 = bx0.min(x);
                    by0 = by0.min(y);
                    bx1 = bx1.max(x);
                    by1 = by1.max(y);
                    sum += prob[[y, x]];
                    n += 1;
                    let nb = [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)];
                    for (nx, ny) in nb {
                        if nx < ow && ny < oh && !seen[ny * ow + nx] && prob[[ny, nx]] > DB_THRESH {
                            seen[ny * ow + nx] = true;
                            stack.push((nx, ny));
                        }
                    }
                }
                let (bw, bh) = ((bx1 - bx0 + 1) as f32, (by1 - by0 + 1) as f32);
                if bw.min(bh) < 3.0 {
                    continue;
                }
                let score = sum / n as f32;
                if score < DB_BOX_THRESH {
                    continue;
                }
                let d = bw * bh * DB_UNCLIP / (2.0 * (bw + bh));
                let x = ((bx0 as f32 - d) * sx).max(0.0);
                let y = ((by0 as f32 - d) * sy).max(0.0);
                let x1 = ((bx1 as f32 + 1.0 + d) * sx).min(w as f32);
                let y1 = ((by1 as f32 + 1.0 + d) * sy).min(h as f32);
                if x1 - x >= 2.0 && y1 - y >= 2.0 {
                    boxes.push((Bounds { x, y, w: x1 - x, h: y1 - y }, score));
                }
            }
        }
        Ok(boxes)
    }

    /// Read a squarish box split at its empty columns (vertical columns,
    /// read top to bottom) or at its empty rows (lines), and keep the
    /// reading with the best mean confidence, `line` (the box read whole)
    /// included. Rows or columns inked across ≥ 85 % of the box are a frame
    /// and count as empty.
    fn read_split(&self, img: &RgbImage, b: &Bounds, score: f32, line: Option<OcrLine>) -> Result<Vec<OcrLine>, String> {
        let c = crop(img, b);
        let (w, h) = c.dimensions();
        let dark = dark_of(&c);
        let col: Vec<u32> = (0..w).map(|x| (0..h).filter(|&y| dark[(y * w + x) as usize]).count() as u32).collect();
        let row: Vec<u32> = (0..h).map(|y| (0..w).filter(|&x| dark[(y * w + x) as usize]).count() as u32).collect();
        let mut best: (f32, Vec<OcrLine>) = match line {
            Some(l) => (l.conf, vec![l]),
            None => (0.0, Vec::new()),
        };
        for vertical in [true, false] {
            let (profile, across) = if vertical { (&col, h) } else { (&row, w) };
            let spans = ink_spans(profile, across);
            if spans.len() < 2 {
                continue;
            }
            // each span trimmed to its ink across the split
            let mut boxes = Vec::new();
            let mut crops = Vec::new();
            for &(a, z) in &spans {
                let inked = |t: u32| (a..z).any(|s| if vertical { dark[(t * w + s) as usize] } else { dark[(s * w + t) as usize] });
                let ts: Vec<u32> = (0..across).filter(|&t| inked(t) && not_frame(if vertical { &row } else { &col }, t, if vertical { w } else { h })).collect();
                let (Some(&t0), Some(&t1)) = (ts.first(), ts.last()) else { continue };
                let pad = (z - a) / 8;
                let sb = if vertical {
                    Bounds { x: b.x + a.saturating_sub(pad) as f32, y: b.y + t0.saturating_sub(pad) as f32, w: (z - a + 2 * pad) as f32, h: (t1 + 1 - t0 + 2 * pad) as f32 }
                } else {
                    Bounds { x: b.x + t0.saturating_sub(pad) as f32, y: b.y + a.saturating_sub(pad) as f32, w: (t1 + 1 - t0 + 2 * pad) as f32, h: (z - a + 2 * pad) as f32 }
                };
                let sc = crop(img, &sb);
                if vertical {
                    crops.push(imageops::rotate270(&sc));
                    crops.push(upright_cells(&sc).map(|(g, _)| g).unwrap_or_else(|| imageops::rotate270(&sc)));
                } else {
                    crops.push(sc.clone());
                    crops.push(sc);
                }
                boxes.push(sb);
            }
            if boxes.len() < 2 {
                continue;
            }
            let decoded = self.recognize_crops(&crops)?;
            let mut out = Vec::new();
            for (k, sb) in boxes.iter().enumerate() {
                let d = [&decoded[2 * k], &decoded[2 * k + 1]].into_iter().max_by(|p, q| p.conf.total_cmp(&q.conf)).unwrap();
                let text = d.text();
                if text.is_empty() {
                    continue;
                }
                let words = if vertical { Vec::new() } else { words_of(d, sb) };
                out.push(OcrLine { bounds: *sb, text, conf: d.conf, det_score: score, rot: if vertical { 90 } else { 0 }, words });
            }
            if out.len() < boxes.len() || out.iter().any(|l| l.conf < MIN_LINE_CONF) {
                continue;
            }
            let mean = out.iter().map(|l| l.conf).sum::<f32>() / out.len() as f32;
            if mean >= SPLIT_CONF && mean > best.0 {
                best = (mean, out);
            }
        }
        Ok(best.1)
    }

    /// Recognise a list of crops (already upright). Returns, per crop, the
    /// text, its confidence and the time-step span of every character in
    /// crop pixels.
    fn recognize_crops(&self, crops: &[RgbImage]) -> Result<Vec<Decoded>, String> {
        let mut order: Vec<usize> = (0..crops.len()).collect();
        let ratio = |c: &RgbImage| c.width() as f32 / c.height().max(1) as f32;
        order.sort_by(|&a, &b| ratio(&crops[a]).total_cmp(&ratio(&crops[b])));
        // batches run in parallel (the model's own ops use few threads on
        // such small inputs)
        use rayon::prelude::*;
        let batches: Vec<Vec<(usize, Decoded)>> = order.par_chunks(REC_BATCH).map(|chunk| self.recognize_batch(crops, chunk)).collect::<Result<_, String>>()?;
        let mut res: Vec<Decoded> = vec![Decoded::default(); crops.len()];
        for (i, d) in batches.into_iter().flatten() {
            res[i] = d;
        }
        Ok(res)
    }

    /// Recognise one batch of crops (indices into `crops`, similar ratios).
    fn recognize_batch(&self, crops: &[RgbImage], chunk: &[usize]) -> Result<Vec<(usize, Decoded)>, String> {
        let ratio = |c: &RgbImage| c.width() as f32 / c.height().max(1) as f32;
        let mut res = Vec::with_capacity(chunk.len());
        {
            let widths: Vec<u32> = chunk
                .iter()
                .map(|&i| ((REC_HEIGHT as f32 * ratio(&crops[i])).ceil() as u32).clamp(8, REC_MAX_WIDTH))
                .collect();
            let maxw = (*widths.iter().max().unwrap_or(&8)).max(REC_HEIGHT) as usize;
            let mut t = NdTensor::<f32, 4>::zeros([chunk.len(), 3, REC_HEIGHT as usize, maxw]);
            for (k, &i) in chunk.iter().enumerate() {
                let r = imageops::resize(&crops[i], widths[k], REC_HEIGHT, FilterType::Triangle);
                for (x, y, p) in r.enumerate_pixels() {
                    let bgr = [p[2], p[1], p[0]];
                    for c in 0..3 {
                        t[[k, c, y as usize, x as usize]] = (bgr[c] as f32 / 255.0 - 0.5) / 0.5;
                    }
                }
            }
            let out: Tensor<f32> = self
                .rec
                .run_one(t.view().into(), None)
                .map_err(|e| format!("recognition: {e}"))?
                .try_into()
                .map_err(|e| format!("recognition output: {e:?}"))?;
            let sh = out.shape();
            if sh.len() != 3 {
                return Err(format!("recognition output shape {:?}", sh));
            }
            let (steps, classes) = (sh[1], sh[2]);
            // input pixels per time step, mapped back to crop pixels
            let step_px = maxw as f32 / steps as f32;
            for (k, &i) in chunk.iter().enumerate() {
                let to_crop = crops[i].width() as f32 / widths[k] as f32;
                let mut d = Decoded::default();
                let (mut conf, mut prev) = (0f32, 0usize);
                for ti in 0..steps {
                    let (mut best, mut bp) = (0usize, f32::MIN);
                    for c in 0..classes {
                        let v = out[[k, ti, c]];
                        if v > bp {
                            bp = v;
                            best = c;
                        }
                    }
                    if best != 0 && best != prev {
                        let ch = if best <= self.dict.len() { self.dict[best - 1].as_str() } else { " " };
                        let x0 = ti as f32 * step_px * to_crop;
                        d.chars.push((ch.to_string(), x0, x0 + step_px * to_crop));
                        conf += bp;
                    } else if best != 0 && best == prev {
                        if let Some(last) = d.chars.last_mut() {
                            last.2 = (ti + 1) as f32 * step_px * to_crop;
                        }
                    }
                    prev = best;
                }
                d.conf = if d.chars.is_empty() { 0.0 } else { conf / d.chars.len() as f32 };
                res.push((i, d));
            }
        }
        Ok(res)
    }
}

#[derive(Debug, Clone, Default)]
struct Decoded {
    /// (character, x0, x1) in crop pixels
    chars: Vec<(String, f32, f32)>,
    conf: f32,
}

impl Decoded {
    fn text(&self) -> String {
        self.chars.iter().map(|c| c.0.as_str()).collect::<String>().trim().to_string()
    }
}

fn crop(img: &RgbImage, b: &Bounds) -> RgbImage {
    let x = b.x.floor().max(0.0) as u32;
    let y = b.y.floor().max(0.0) as u32;
    let w = (b.x1().ceil() as u32).min(img.width()).saturating_sub(x).max(1);
    let h = (b.y1().ceil() as u32).min(img.height()).saturating_sub(y).max(1);
    imageops::crop_imm(img, x, y, w, h).to_image()
}

/// Blank the furigana inside the crop of a line of Japanese text.
///
/// The ink profile across the line (columns of a vertical crop, rows of a
/// horizontal one) shows the main text as the band with the most ink; the
/// ruby is a separate, much thinner band beside it (right of a column, above
/// a line), parted by at least one empty step. Such bands are painted with
/// the crop's background. Dark text on a light background is assumed.
pub fn strip_ruby(c: &mut RgbImage, vertical: bool) {
    let (w, h) = c.dimensions();
    let (n, m) = if vertical { (w, h) } else { (h, w) };
    if n < 6 {
        return;
    }
    let lum = |p: &image::Rgb<u8>| (p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10;
    let dark = |a: u32, b: u32| {
        let p = if vertical { c.get_pixel(a, b) } else { c.get_pixel(b, a) };
        lum(p) < 128
    };
    let profile: Vec<u32> = (0..n).map(|a| (0..m).filter(|&b| dark(a, b)).count() as u32).collect();
    let min_ink = ((m as f32) * 0.02).max(1.0) as u32;
    // bands of inked steps
    let mut bands: Vec<(u32, u32, u32)> = Vec::new(); // (start, end, ink)
    let mut a = 0;
    while a < n {
        if profile[a as usize] >= min_ink {
            let s = a;
            let mut ink = 0;
            while a < n && profile[a as usize] >= min_ink {
                ink += profile[a as usize];
                a += 1;
            }
            bands.push((s, a, ink));
        } else {
            a += 1;
        }
    }
    if bands.len() < 2 {
        return;
    }
    // bands one step apart belong together (strokes of the same glyphs)
    let mut merged: Vec<(u32, u32, u32)> = Vec::new();
    for b in bands {
        match merged.last_mut() {
            Some(l) if b.0 <= l.1 + 1 => {
                l.1 = b.1;
                l.2 += b.2;
            }
            _ => merged.push(b),
        }
    }
    let Some(&main) = merged.iter().max_by_key(|b| b.2) else { return };
    let main_w = main.1 - main.0;
    // background: the most common light value of the crop is close to white
    // in balloons; use the lightest pixel to repaint
    let bg = c.pixels().max_by_key(|p| lum(p)).copied().unwrap_or(image::Rgb([255, 255, 255]));
    for b in merged {
        if b == main {
            continue;
        }
        // furigana: right of a column / above a line, thin
        let beside = if vertical { b.0 >= main.1 } else { b.1 <= main.0 };
        if !beside || (b.1 - b.0) as f32 > main_w as f32 * 0.6 {
            continue;
        }
        for s in b.0..b.1 {
            for t in 0..m {
                if vertical {
                    c.put_pixel(s, t, bg);
                } else {
                    c.put_pixel(t, s, bg);
                }
            }
        }
    }
}

/// Confidence the upright-cells reading of a Japanese column may lose
/// against the rotated column and still be preferred.
const CELLS_CONF_MARGIN: f32 = 0.15;
/// A squarish CJK box read whole with less confidence than this is also
/// read split into columns or lines (see `read_split`).
const SPLIT_CONF: f32 = 0.8;

/// Spans of a projection profile (ink per column or row of a box, `across`
/// pixels long each) parted by empty gaps of at least 1/40 of the profile
/// and 3 px. Steps with little ink (≤ 12 % of the most inked one: speed
/// lines, screentone) or inked across ≥ 85 % (a frame) count as empty;
/// spans much narrower than the widest (a frame line, a stray mark) are
/// dropped.
fn ink_spans(profile: &[u32], across: u32) -> Vec<(u32, u32)> {
    let n = profile.len() as u32;
    let full = |v: u32| v as f32 >= across as f32 * 0.85;
    let peak = profile.iter().copied().filter(|&v| !full(v)).max().unwrap_or(0);
    let ink = |i: u32| {
        let v = profile[i as usize];
        v as f32 > peak as f32 * 0.12 && !full(v)
    };
    let min_gap = (n / 40).max(3);
    let mut spans: Vec<(u32, u32)> = Vec::new();
    let mut i = 0;
    while i < n {
        if !ink(i) {
            i += 1;
            continue;
        }
        let a = i;
        while i < n && ink(i) {
            i += 1;
        }
        match spans.last_mut() {
            Some(last) if a - last.1 < min_gap => last.1 = i,
            _ => spans.push((a, i)),
        }
    }
    let widest = spans.iter().map(|&(a, z)| z - a).max().unwrap_or(0);
    spans.retain(|&(a, z)| (z - a) as f32 >= widest as f32 * 0.4);
    spans
}

/// Whether step `t` of a profile (ink per row or column over `full`
/// pixels) is not a frame line, inked across ≥ 85 %.
fn not_frame(profile: &[u32], t: u32, full: u32) -> bool {
    (profile[t as usize] as f32) < full as f32 * 0.85
}

/// A vertical Japanese column re-laid as a horizontal line of upright
/// glyphs, read by the recognition model like horizontal text.
///
/// The column's main band (the widest run of inked x, furigana excluded) is
/// cut into glyph cells at the empty rows; pieces of one glyph (kanji with
/// separate parts, the dots of …) are merged while the union stays within
/// about one glyph (the band width). Vertical-only forms that are tall and
/// thin (ー, 〜 and the dots of ︙) are turned to their horizontal form. The
/// cells are pasted side by side, centred, on the background. Also returns
/// the x spans of the cells turned from a straight vertical stroke (ー or ―,
/// which the model reads as 一, see [`fix_turned_strokes`]). `None` when the
/// column has no clear band or a single glyph.
pub fn upright_cells(c: &RgbImage) -> Option<(RgbImage, Vec<(f32, f32)>)> {
    let (w, h) = c.dimensions();
    if w < 6 || h < 6 {
        return None;
    }
    let lum = |p: &image::Rgb<u8>| (p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10;
    let dark = |x: u32, y: u32| lum(c.get_pixel(x, y)) < 128;
    let col: Vec<u32> = (0..w).map(|x| (0..h).filter(|&y| dark(x, y)).count() as u32).collect();
    let min_ink = ((h as f32) * 0.02).max(1.0) as u32;
    // main band: the run of inked x with the most ink (gaps of 1 px bridged)
    let mut best: Option<(u32, u32, u32)> = None;
    let mut x = 0;
    while x < w {
        if col[x as usize] < min_ink {
            x += 1;
            continue;
        }
        let s = x;
        let mut ink = 0;
        while x < w && (col[x as usize] >= min_ink || (x + 1 < w && col[x as usize + 1] >= min_ink)) {
            ink += col[x as usize];
            x += 1;
        }
        if best.is_none_or(|b| ink > b.2) {
            best = Some((s, x, ink));
        }
    }
    let (x0, x1, _) = best?;
    let cw = x1 - x0;
    if cw < 4 {
        return None;
    }
    // inked rows of the band → glyph cells; a row dark across nearly the
    // whole crop (padding included) is a panel border or a balloon edge
    // caught by the detection box, not a glyph
    let border = |y: u32| (0..w).filter(|&x| dark(x, y)).count() as f32 >= w as f32 * 0.85;
    let row_ink = |y: u32| !border(y) && (x0..x1).any(|x| dark(x, y));
    let mut cells: Vec<(u32, u32)> = Vec::new();
    let mut y = 0;
    while y < h {
        if !row_ink(y) {
            y += 1;
            continue;
        }
        let s = y;
        while y < h && row_ink(y) {
            y += 1;
        }
        match cells.last_mut() {
            Some(last) if (y - last.0) as f32 <= cw as f32 * 1.08 => last.1 = y,
            _ => cells.push((s, y)),
        }
    }
    if cells.len() < 2 {
        return None;
    }
    let bg = c.pixels().max_by_key(|p| lum(p)).copied().unwrap_or(image::Rgb([255, 255, 255]));
    // glyph pitch and line height as in a horizontal line the model reads
    // well: text about 60 % of the height
    let side = (cw as f32 * 1.25).round() as u32;
    let line_h = (cw as f32 * 1.7).round() as u32;
    let mut out = RgbImage::from_pixel(side * (cells.len() as u32 + 1), line_h, bg);
    let mut strokes = Vec::new();
    for (k, &(a, b)) in cells.iter().enumerate() {
        let mut g = imageops::crop_imm(c, x0, a, cw, b - a).to_image();
        let d = dark_of(&g);
        let form = is_vertical_form(&g, &d);
        if form || is_vertical_bracket(&g, &d) {
            // turned counter-clockwise: ﹁ → 「, ﹂ → 」, ︙ → …
            g = imageops::rotate270(&g);
            if form && is_one_stroke(&g) {
                let x = (side / 2 + k as u32 * side) as f32;
                strokes.push((x, x + side as f32));
            }
        }
        let (gw, gh) = g.dimensions();
        let gx = side / 2 + k as u32 * side + side.saturating_sub(gw) / 2;
        let gy = line_h.saturating_sub(gh) / 2;
        for (px, py, p) in g.enumerate_pixels() {
            if gx + px < out.width() && gy + py < line_h && lum(p) < lum(&bg) {
                out.put_pixel(gx + px, gy + py, *p);
            }
        }
    }
    Some((out, strokes))
}

/// One unbroken run of inked columns (a turned stroke, not turned dots).
fn is_one_stroke(g: &RgbImage) -> bool {
    let d = dark_of(g);
    let (w, h) = g.dimensions();
    let inked: Vec<bool> = (0..w).map(|x| (0..h).any(|y| d[(y * w + x) as usize])).collect();
    inked.windows(2).filter(|p| p[0] != p[1]).count() <= 2
}

/// Text of a cells reading where every 一 decoded over a turned straight
/// stroke becomes ー after kana (long vowel mark) and ― elsewhere (dash).
fn fix_turned_strokes(d: &Decoded, strokes: &[(f32, f32)]) -> String {
    let is_kana = |c: char| matches!(c as u32, 0x3041..=0x30FF);
    let mut out = String::new();
    for (ch, x0, x1) in &d.chars {
        let cx = (x0 + x1) / 2.0;
        if ch == "一" && strokes.iter().any(|&(a, b)| cx >= a && cx < b) {
            let after_kana = out.chars().last().is_some_and(is_kana);
            out.push(if after_kana { 'ー' } else { '―' });
        } else {
            out.push_str(ch);
        }
    }
    out.trim().to_string()
}

fn dark_of(g: &RgbImage) -> Vec<bool> {
    g.pixels().map(|p| (p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10 < 128).collect()
}

/// A glyph cell holding a vertical-only form: tall and thin ink that is one
/// unbroken stroke (ー, 〜) or three or more dots in a row (︙).
fn is_vertical_form(g: &RgbImage, dark: &[bool]) -> bool {
    let (w, h) = g.dimensions();
    let xs: Vec<u32> = (0..w).filter(|&x| (0..h).any(|y| dark[(y * w + x) as usize])).collect();
    let (Some(&ix0), Some(&ix1)) = (xs.first(), xs.last()) else { return false };
    let ink_w = ix1 + 1 - ix0;
    if (ink_w as f32) > (w.max(h) as f32) * 0.35 || h < ink_w * 2 {
        return false;
    }
    // runs of inked rows
    let mut runs = 0;
    let mut longest = 0;
    let mut y = 0;
    while y < h {
        if !(0..w).any(|x| dark[(y * w + x) as usize]) {
            y += 1;
            continue;
        }
        let s = y;
        while y < h && (0..w).any(|x| dark[(y * w + x) as usize]) {
            y += 1;
        }
        runs += 1;
        longest = longest.max(y - s);
    }
    // one straight stroke: the ink centre of every row stays put (く, し and
    // other one-stroke kana bend)
    let centres: Vec<f32> = (0..h)
        .filter_map(|y| {
            let xs: Vec<u32> = (0..w).filter(|&x| dark[(y * w + x) as usize]).collect();
            (!xs.is_empty()).then(|| (xs[0] + xs[xs.len() - 1]) as f32 / 2.0)
        })
        .collect();
    let drift = centres.iter().cloned().fold(f32::MIN, f32::max) - centres.iter().cloned().fold(f32::MAX, f32::min);
    let straight = drift <= (ink_w as f32 * 0.5).max(2.0);
    (runs == 1 && straight && longest as f32 >= h as f32 * 0.9) || (runs >= 3 && longest < h / 3)
}

/// A glyph cell holding a vertical corner bracket (﹁ ﹂, the vertical
/// forms of 「 」): a wide, short stroke with a hook at one end only. 一
/// (a stroke alone) and shapes hooked at both ends are not.
fn is_vertical_bracket(g: &RgbImage, dark: &[bool]) -> bool {
    let (w, h) = g.dimensions();
    let height = |x: u32| {
        let ys: Vec<u32> = (0..h).filter(|&y| dark[(y * w + x) as usize]).collect();
        ys.last().map_or(0, |&b| b + 1 - ys[0])
    };
    let xs: Vec<u32> = (0..w).filter(|&x| height(x) > 0).collect();
    let (Some(&x0), Some(&x1)) = (xs.first(), xs.last()) else { return false };
    let ink_w = x1 + 1 - x0;
    let ys: Vec<u32> = (0..h).filter(|&y| (0..w).any(|x| dark[(y * w + x) as usize])).collect();
    let ink_h = ys.last().map_or(0, |&b| b + 1 - ys[0]);
    if (ink_w as f32) < w as f32 * 0.5 || (ink_h as f32) > ink_w as f32 * 0.75 {
        return false;
    }
    // stroke thickness in the middle, hook height at each end
    let mid: Vec<u32> = (x0 + ink_w / 3..x1 + 1 - ink_w / 3).map(height).filter(|&v| v > 0).collect();
    let Some(&stroke) = mid.iter().min() else { return false };
    let k = (ink_w / 6).max(1);
    let end = |r: std::ops::Range<u32>| r.map(height).max().unwrap_or(0);
    let (left, right) = (end(x0..x0 + k), end(x1 + 1 - k..x1 + 1));
    let hook = |v: u32| v as f32 >= stroke as f32 * 2.5;
    let flat = |v: u32| v as f32 <= stroke as f32 * 1.6;
    mid.iter().all(|&v| flat(v)) && ((hook(left) && flat(right)) || (hook(right) && flat(left)))
}

/// Drop furigana detected as lines of their own: a thin vertical line just
/// right of a column at least 1.6× thicker that spans it, or a thin
/// horizontal line just above a thicker line.
pub fn drop_ruby_lines(lines: Vec<OcrLine>) -> Vec<OcrLine> {
    let thick = |l: &OcrLine| if l.rot == 90 || l.rot == 270 { l.bounds.w } else { l.bounds.h };
    let keep: Vec<bool> = lines
        .iter()
        .map(|a| {
            !lines.iter().any(|b| {
                if std::ptr::eq(a, b) || (a.rot != 0) != (b.rot != 0) || thick(b) < thick(a) * 1.6 {
                    return false;
                }
                let (ta, tb) = (thick(a), thick(b));
                let (ab, bb) = (&a.bounds, &b.bounds);
                if a.rot != 0 {
                    // ruby right of the column, within its height (detection
                    // boxes are padded: the ruby box may overlap the column's)
                    let gap = ab.x - bb.x1();
                    gap > -ta && gap < tb * 0.4 && ab.cx() > bb.cx() + tb * 0.25 && ab.y >= bb.y - tb && ab.y1() <= bb.y1() + tb
                } else {
                    // ruby above the line, within its width
                    let gap = bb.y - ab.y1();
                    gap > -ta && gap < tb * 0.4 && ab.cy() < bb.cy() - tb * 0.25 && ab.x >= bb.x - tb && ab.x1() <= bb.x1() + tb
                }
            })
        })
        .collect();
    lines.into_iter().zip(keep).filter(|(_, k)| *k).map(|(l, _)| l).collect()
}

/// Word boxes of a horizontal line from the decoded character spans.
fn words_of(d: &Decoded, line: &Bounds) -> Vec<OcrWord> {
    let mut out = Vec::new();
    let mut cur: Option<(String, f32, f32)> = None;
    for (ch, x0, x1) in &d.chars {
        if ch.trim().is_empty() {
            if let Some(w) = cur.take() {
                out.push(w);
            }
            continue;
        }
        match cur.as_mut() {
            Some(w) => {
                w.0.push_str(ch);
                w.2 = *x1;
            }
            None => cur = Some((ch.clone(), *x0, *x1)),
        }
    }
    if let Some(w) = cur {
        out.push(w);
    }
    out.into_iter()
        .map(|(text, x0, x1)| OcrWord { text, bounds: Bounds { x: line.x + x0, y: line.y, w: (x1 - x0).max(1.0), h: line.h } })
        .collect()
}

impl OcrEngine for PaddleOcr {
    fn id(&self) -> String {
        self.id.clone()
    }

    /// Recognise a page, turned straight first when it is skewed (see
    /// `deskew`); the boxes are given on the page as it is.
    fn recognize(&self, img: &RgbImage) -> Result<OcrPage, String> {
        let skew = if std::env::var_os("PDFXRAY_NO_DESKEW").is_some() { None } else { super::deskew::estimate_skew(img) };
        let Some(skew) = skew else { return self.recognize_upright(img) };
        let phi = -skew;
        let mut page = self.recognize_upright(&super::deskew::rotate(img, phi))?;
        let (w, h) = img.dimensions();
        for l in &mut page.lines {
            l.bounds = super::deskew::unrotate_bounds(&l.bounds, phi, w, h);
            for wd in &mut l.words {
                wd.bounds = super::deskew::unrotate_bounds(&wd.bounds, phi, w, h);
            }
        }
        Ok(page)
    }
}

impl PaddleOcr {
    fn recognize_upright(&self, img: &RgbImage) -> Result<OcrPage, String> {
        let t0 = Instant::now();
        let boxes = self.detect(img)?;
        let detect_ms = t0.elapsed().as_millis() as u64;
        let t1 = Instant::now();

        // upright crops first; tall boxes also as ±90° rotations
        let mut crops: Vec<RgbImage> = Vec::with_capacity(boxes.len());
        let mut variants: Vec<Vec<(usize, u16, bool)>> = Vec::with_capacity(boxes.len());
        // x spans of the turned strokes of each box's cells reading
        let mut strokes: Vec<Vec<(f32, f32)>> = Vec::with_capacity(boxes.len());
        for (b, _) in &boxes {
            let mut c = crop(img, b);
            let vertical = b.h > b.w * VERTICAL_RATIO;
            if self.cjk {
                strip_ruby(&mut c, vertical);
            }
            let mut v = vec![(crops.len(), 0u16, false)];
            if vertical {
                // reading top→bottom (rot 90): turn the crop counter-clockwise
                v.push((crops.len() + 1, 90, false));
                v.push((crops.len() + 2, 270, false));
                let cells = if self.cjk { upright_cells(&c) } else { None };
                crops.push(c.clone());
                crops.push(imageops::rotate270(&c));
                crops.push(imageops::rotate90(&c));
                if let Some((cells, st)) = cells {
                    v.push((crops.len(), 90, true));
                    crops.push(cells);
                    strokes.push(st);
                } else {
                    strokes.push(Vec::new());
                }
            } else {
                crops.push(c);
                strokes.push(Vec::new());
            }
            variants.push(v);
        }
        let decoded = self.recognize_crops(&crops)?;

        let mut lines = Vec::new();
        for (((b, score), v), st) in boxes.iter().zip(&variants).zip(&strokes) {
            let mut text = None;
            let (mut best, mut rot) = v
                .iter()
                .filter(|&&(_, _, cells)| !cells)
                .map(|&(i, r, _)| (&decoded[i], r))
                .max_by(|a, b| {
                    // prefer the reading with more characters when the confidence is equal
                    (a.0.conf * (a.0.chars.len().min(3) as f32)).total_cmp(&(b.0.conf * (b.0.chars.len().min(3) as f32)))
                })
                .unwrap();
            // Japanese column re-laid as upright glyphs: the model reads
            // horizontal Japanese better (small kana, dense kanji), so it wins
            // unless clearly less confident than the rotated column
            if let Some(&(i, _, _)) = v.iter().find(|&&(_, _, cells)| cells) {
                let c = &decoded[i];
                if !c.text().is_empty() && c.conf >= best.conf - CELLS_CONF_MARGIN {
                    best = c;
                    rot = 90;
                    text = Some(fix_turned_strokes(c, st));
                }
            }
            let text = text.unwrap_or_else(|| best.text());
            let line = (!text.is_empty() && best.conf >= MIN_LINE_CONF).then(|| {
                let words = if rot == 0 { words_of(best, b) } else { Vec::new() };
                OcrLine { bounds: *b, text, conf: best.conf, det_score: *score, rot, words }
            });
            // a squarish box read with little confidence may hold a block of
            // short columns or lines (a 2×2 caption): read again split
            if self.cjk && rot == 0 && b.w < b.h * VERTICAL_RATIO && best.conf < SPLIT_CONF {
                lines.extend(self.read_split(img, b, *score, line)?);
            } else {
                lines.extend(line);
            }
        }
        if self.cjk {
            lines = drop_ruby_lines(lines);
        }
        lines.sort_by(|a, b| a.bounds.y.total_cmp(&b.bounds.y).then(a.bounds.x.total_cmp(&b.bounds.x)));
        Ok(OcrPage {
            engine: self.id.clone(),
            width: img.width(),
            height: img.height(),
            lines,
            detect_ms,
            recognize_ms: t1.elapsed().as_millis() as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_yaml_dictionary() {
        let yml = "PostProcess:\n  name: CTCLabelDecode\n  character_dict:\n  - '0'\n  - A\n  - à\n  - ''''\n  - '\"'\n  - \"\\\\\"\n  - '-'\n  - ':'\nOther: 1\n";
        assert_eq!(parse_dict(yml), vec!["0", "A", "à", "'", "\"", "\\", "-", ":"]);
    }

    #[test]
    fn words_follow_spaces() {
        let d = Decoded {
            chars: vec![("a".into(), 0.0, 5.0), ("b".into(), 5.0, 10.0), (" ".into(), 10.0, 15.0), ("c".into(), 20.0, 25.0)],
            conf: 0.9,
        };
        let w = words_of(&d, &Bounds { x: 100.0, y: 10.0, w: 30.0, h: 10.0 });
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].text, "ab");
        assert_eq!(w[1].bounds.x, 120.0);
        assert_eq!(d.text(), "ab c");
    }

    fn column_with_ruby() -> RgbImage {
        // a 40 px wide column of "glyphs" (x 0..40) and a 12 px ruby strip
        // (x 46..58), 200 px tall
        let mut img = RgbImage::from_pixel(60, 200, image::Rgb([255, 255, 255]));
        for y in (10..190).step_by(30) {
            for yy in y..y + 20 {
                for x in 4..36 {
                    img.put_pixel(x, yy, image::Rgb([0, 0, 0]));
                }
            }
        }
        for y in (20..80).step_by(12) {
            for yy in y..y + 8 {
                for x in 47..57 {
                    img.put_pixel(x, yy, image::Rgb([0, 0, 0]));
                }
            }
        }
        img
    }

    #[test]
    fn ruby_strip_is_blanked() {
        let mut img = column_with_ruby();
        strip_ruby(&mut img, true);
        assert!((0..200).all(|y| (46..60).all(|x| img.get_pixel(x, y)[0] == 255)), "ruby left");
        assert_eq!(img.get_pixel(10, 15)[0], 0, "main column erased");
        // horizontal text: the same picture transposed, ruby above
        let v = column_with_ruby();
        let mut hz = RgbImage::new(200, 60);
        for (x, y, p) in v.enumerate_pixels() {
            hz.put_pixel(y, 59 - x, *p);
        }
        strip_ruby(&mut hz, false);
        assert!((0..200).all(|x| (0..14).all(|y| hz.get_pixel(x, y)[0] == 255)), "ruby above left");
    }

    #[test]
    fn ruby_lines_are_dropped() {
        let l = |x: f32, y: f32, w: f32, h: f32, rot: u16, t: &str| OcrLine {
            bounds: Bounds { x, y, w, h },
            text: t.into(),
            conf: 1.0,
            det_score: 1.0,
            rot,
            words: vec![],
        };
        let lines = vec![
            l(100.0, 100.0, 40.0, 300.0, 90, "column"),
            l(142.0, 150.0, 14.0, 40.0, 90, "ruby"),
            l(40.0, 100.0, 40.0, 300.0, 90, "next column"),
            l(300.0, 100.0, 14.0, 60.0, 90, "small but alone"),
            // padded detection boxes: the ruby box overlaps the column's
            l(500.0, 100.0, 60.0, 300.0, 90, "padded column"),
            l(535.0, 120.0, 30.0, 80.0, 90, "overlapping ruby"),
        ];
        let kept: Vec<String> = drop_ruby_lines(lines).into_iter().map(|l| l.text).collect();
        assert_eq!(kept, vec!["column", "next column", "small but alone", "padded column"]);
    }

    #[test]
    fn column_is_relaid_as_upright_cells() {
        // 6 glyphs of 32×20 px in a 40 px band, ruby beside: cells side by side
        let img = column_with_ruby();
        let (out, strokes) = upright_cells(&img).expect("cells");
        assert!(strokes.is_empty());
        let side = (32.0f32 * 1.25).round() as u32;
        assert_eq!(out.height(), (32.0f32 * 1.7).round() as u32);
        assert_eq!(out.width(), side * 7);
    }

    #[test]
    fn vertical_long_vowel_mark_is_turned() {
        // a 4 px wide, 30 px tall stroke in a 32 px cell
        let mut g = RgbImage::from_pixel(32, 32, image::Rgb([255, 255, 255]));
        for y in 1..31 {
            for x in 14..18 {
                g.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        assert!(is_vertical_form(&g, &dark_of(&g)));
        // く (a bent stroke) stays upright
        let mut ku = RgbImage::from_pixel(32, 32, image::Rgb([255, 255, 255]));
        for y in 1..31u32 {
            let x = 8 + (15 - (y as i32 - 16).abs()) as u32 / 2;
            for dx in 0..4 {
                ku.put_pixel(x + dx, y, image::Rgb([0, 0, 0]));
            }
        }
        assert!(!is_vertical_form(&ku, &dark_of(&ku)));
        // "!" (stroke and dot) stays upright
        for x in 14..18 {
            g.put_pixel(x, 24, image::Rgb([255, 255, 255]));
            g.put_pixel(x, 25, image::Rgb([255, 255, 255]));
        }
        assert!(!is_vertical_form(&g, &dark_of(&g)));
    }

    #[test]
    fn caption_block_splits_into_columns() {
        // two glyph columns 40 px wide, a frame line at the left, light
        // speed lines everywhere
        let mut p = vec![3u32; 140];
        for v in &mut p[2..5] {
            *v = 190;
        }
        for i in (20..60).chain(80..120) {
            p[i] = 60;
        }
        p[38] = 4; // a gap inside a glyph, too thin to split it
        assert_eq!(ink_spans(&p, 200), vec![(20, 60), (80, 120)]);
        // one glyph only: no split
        assert_eq!(ink_spans(&p[..70], 200).len(), 1);
    }

    #[test]
    fn turned_strokes_become_dashes() {
        let d = Decoded {
            chars: vec![("ス".into(), 0.0, 10.0), ("一".into(), 12.0, 18.0), ("先".into(), 20.0, 30.0), ("一".into(), 32.0, 38.0), ("一".into(), 50.0, 56.0)],
            conf: 0.9,
        };
        // strokes at the 2nd and 4th cell; the last 一 is a real kanji
        assert_eq!(fix_turned_strokes(&d, &[(10.0, 20.0), (30.0, 40.0)]), "スー先―一");
    }

    #[test]
    fn vertical_corner_bracket_is_recognised() {
        // a 28 px stroke: 一, not a bracket
        let mut g = RgbImage::from_pixel(32, 32, image::Rgb([255, 255, 255]));
        let black = image::Rgb([0, 0, 0]);
        for x in 2..30 {
            for y in 8..11 {
                g.put_pixel(x, y, black);
            }
        }
        assert!(!is_vertical_bracket(&g, &dark_of(&g)), "一 is not a bracket");
        // ﹁: hook down at the right end
        for y in 8..20 {
            for x in 27..30 {
                g.put_pixel(x, y, black);
            }
        }
        assert!(is_vertical_bracket(&g, &dark_of(&g)));
        // turned counter-clockwise it is 「: left stroke, hook on top
        let r = imageops::rotate270(&g);
        assert_eq!(r.get_pixel(9, 20)[0], 0, "left stroke");
        assert_eq!(r.get_pixel(15, 3)[0], 0, "top hook");
        // hooks at both ends (コ-like) are not a bracket
        for y in 8..20 {
            for x in 2..5 {
                g.put_pixel(x, y, black);
            }
        }
        assert!(!is_vertical_bracket(&g, &dark_of(&g)));
    }
}
