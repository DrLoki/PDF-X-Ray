//! Balloon detection: from the OCR lines to the containers they sit in.
//!
//! 1. Lines are grouped into *text blocks*: stacked lines with small
//!    leading, overlapping horizontally, of similar height. Blocks set the
//!    size limits of the fills and group the free text.
//! 2. For each line the background colour behind the letters is estimated
//!    (most frequent colour inside the line box: letters cover less than
//!    half of it) and that colour is flood-filled starting from the line.
//!    The line box itself (shrunk a little) is passable, so the fill crosses
//!    the letters. Lines are filled one by one: a block of stacked lines
//!    may span a narration box and the balloons right below it.
//! 3. A fill that stays enclosed is the inside of a container: a speech
//!    balloon, or a narration box when it is almost rectangular. A fill
//!    that leaks (the text sits on the artwork or in the gutter) means the
//!    block has no container: free text, or a sound effect when its
//!    letters are much bigger than the dialogue. A fill leaks when it
//!    reaches the page edge, when it covers most of its panel (it is the
//!    panel's background), or, outside panels, when it is much larger than
//!    the text. An enclosed area whose box is much bigger than the text's
//!    box (a spotlight, a wall) is artwork, not a container.
//! 4. Lines whose fills cover the same area are one container. A fill that only grazes
//!    another container (a line box reaching over into a neighbouring
//!    balloon) does not merge them.
//! 5. A container whose inside narrows to a neck between its lines (two
//!    balloons drawn so that their insides meet, common in manga) is split
//!    at the neck: see [`split_joined`].
//! 6. Text with fewer than two letters or digits is dropped: it is artwork
//!    read as text (hatching, a star, a stray mark).

use super::panels::dist;
use super::{BalloonDraft, KIND_BALLOON, KIND_NARRATION, KIND_SFX, KIND_TEXT};
use crate::model::Bounds;
use crate::ocr::OcrLine;
use image::RgbImage;
use std::collections::{HashMap, VecDeque};

/// Colour distance (max over channels) within which a pixel belongs to the
/// container's background.
const FILL_TOL: i32 = 32;
/// Background colours this close fill the same pixels (see the shortcut
/// in `detect_balloons`).
const SAME_BG: i32 = 6;
/// Outside panels, a fill larger than this many times the text area has leaked.
const MAX_FILL_PER_TEXT: f32 = 25.0;
/// A fill larger than this share of the page has leaked.
const MAX_FILL_PAGE: f32 = 0.15;
/// A fill whose box covers this share of its panel is the panel background.
const MAX_PANEL_COVER: f32 = 0.6;
/// A fill covering at least this share of its panel, in a panel where the
/// (padded) text box takes at least `BOX_PANEL_TEXT` of it, is a caption box
/// found as a panel (a light box on a dark page), not a panel background.
const BOX_PANEL_FILL: f32 = 0.75;
const BOX_PANEL_TEXT: f32 = 0.2;
/// Two containers sharing their area whose letters (line thickness) differ
/// by more than this ratio are a balloon and lettering on the artwork
/// around it (a title whose halo reaches the balloon).
const LETTER_RATIO: f32 = 1.7;
/// A container's box is at most this many times the box of its text
/// (padded by one line height on each side): a bigger enclosed area (a
/// spotlight, a wall) is part of the artwork.
const MAX_BOX_PER_TEXT_BOX: f32 = 4.0;
/// A container this rectangular (fill area / bbox area) is a narration box.
const RECT_FILL: f32 = 0.88;
/// Pixels two fills of the same text block must share to be merged.
const MIN_TOUCH: usize = 16;
/// Free text with letters this many times taller than the dialogue is a
/// sound effect.
const SFX_HEIGHT: f32 = 1.9;

fn union_find_root(p: &mut [usize], mut i: usize) -> usize {
    while p[i] != i {
        p[i] = p[p[i]];
        i = p[i];
    }
    i
}

/// Group lines into text blocks (indices into `lines`, top to bottom).
pub(crate) fn text_blocks(lines: &[OcrLine]) -> Vec<Vec<usize>> {
    let n = lines.len();
    let mut parent: Vec<usize> = (0..n).collect();
    for i in 0..n {
        for j in i + 1..n {
            // vertical columns (rot 90/270) are compared in their own frame:
            // swap the axes so that columns side by side look like stacked lines
            if (lines[i].rot == 0) != (lines[j].rot == 0) {
                continue;
            }
            let frame = |b: &Bounds| if lines[i].rot == 0 { *b } else { Bounds { x: b.y, y: b.x, w: b.h, h: b.w } };
            let (a, b) = (&frame(&lines[i].bounds), &frame(&lines[j].bounds));
            // boxes mostly on each other, letters of a size: the lines of a
            // slanted text
            let (la, lb) = (letter_size(&lines[i]), letter_size(&lines[j]));
            if a.h_overlap(b).max(0.0) * a.v_overlap(b).max(0.0) >= a.area().min(b.area()) * 0.5 && la.max(lb) <= la.min(lb) * 1.7 {
                let (ri, rj) = (union_find_root(&mut parent, i), union_find_root(&mut parent, j));
                if ri != rj {
                    parent[ri] = rj;
                }
                continue;
            }
            let hmin = a.h.min(b.h);
            let hmax = a.h.max(b.h);
            if hmax > hmin * 1.7 {
                continue;
            }
            let (top, bottom) = if a.y <= b.y { (a, b) } else { (b, a) };
            let gap = bottom.y - top.y1();
            // stacked with small leading (a little overlap is fine)
            if gap > hmin * 0.9 || gap < -hmin * 0.6 {
                continue;
            }
            // horizontally overlapping, or centred on each other
            let overlap = a.h_overlap(b);
            let centred = (a.cx() - b.cx()).abs() < a.w.max(b.w) * 0.5;
            if overlap <= 0.0 && !centred {
                continue;
            }
            let (ri, rj) = (union_find_root(&mut parent, i), union_find_root(&mut parent, j));
            if ri != rj {
                parent[ri] = rj;
            }
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let r = union_find_root(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    let mut out: Vec<Vec<usize>> = groups.into_values().collect();
    for g in &mut out {
        g.sort_by(|&a, &b| lines[a].bounds.y.total_cmp(&lines[b].bounds.y));
    }
    out.sort_by(|a, b| {
        let (p, q) = (&lines[a[0]].bounds, &lines[b[0]].bounds);
        p.y.total_cmp(&q.y).then(p.x.total_cmp(&q.x))
    });
    out
}

/// Letter size of a line: its thickness, but at most 1.6× the length per
/// character (a box holding two lines read as one is thick, not big).
fn letter_size(l: &OcrLine) -> f32 {
    let (along, thick) = (l.bounds.w.max(l.bounds.h), l.bounds.w.min(l.bounds.h));
    let n = l.text.chars().filter(|c| !c.is_whitespace()).count().max(1);
    thick.min(along / n as f32 * 1.6)
}

/// Line box shrunk so that it does not reach across a tight balloon outline
/// (by a share of its thickness: the height of a line, the width of a column).
fn inner_box(b: &Bounds, img_w: u32, img_h: u32) -> (u32, u32, u32, u32) {
    let m = (b.h.min(b.w) * 0.18).max(1.0);
    let x0 = (b.x + m).max(0.0) as u32;
    let y0 = (b.y + m).max(0.0) as u32;
    let x1 = ((b.x1() - m).max(b.x + m + 1.0) as u32).min(img_w);
    let y1 = ((b.y1() - m).max(b.y + m + 1.0) as u32).min(img_h);
    (x0.min(img_w.saturating_sub(1)), y0.min(img_h.saturating_sub(1)), x1.max(x0 + 1), y1.max(y0 + 1))
}

/// Background colour behind the letters: the most frequent colour (quantised,
/// then averaged) among the lighter half of the pixels of the boxes. Bold
/// lettering can cover most of a tight line box, so the darker half (ink)
/// is left out. Light text on a dark box is not handled.
fn background_colour(img: &RgbImage, boxes: &[(u32, u32, u32, u32)]) -> [u8; 3] {
    let lum = |p: [u8; 3]| (p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10;
    let mut pix: Vec<[u8; 3]> = Vec::new();
    for &(x0, y0, x1, y1) in boxes {
        for y in y0..y1.min(img.height()) {
            for x in x0..x1.min(img.width()) {
                pix.push(img.get_pixel(x, y).0);
            }
        }
    }
    if pix.is_empty() {
        return [255, 255, 255];
    }
    let mut ls: Vec<u32> = pix.iter().map(|&p| lum(p)).collect();
    ls.sort_unstable();
    let median = ls[ls.len() / 2];
    let mut hist: HashMap<u32, (u32, [u64; 3])> = HashMap::new();
    for p in pix.into_iter().filter(|&p| lum(p) >= median) {
        let key = ((p[0] as u32 >> 5) << 6) | ((p[1] as u32 >> 5) << 3) | (p[2] as u32 >> 5);
        let e = hist.entry(key).or_insert((0, [0; 3]));
        e.0 += 1;
        for c in 0..3 {
            e.1[c] += p[c] as u64;
        }
    }
    match hist.values().max_by_key(|e| e.0) {
        Some((n, s)) if *n > 0 => [(s[0] / *n as u64) as u8, (s[1] / *n as u64) as u8, (s[2] / *n as u64) as u8],
        _ => [255, 255, 255],
    }
}

struct Fill {
    /// Pixel indices of the region (empty when it leaked).
    pixels: Vec<u32>,
    bounds: Bounds,
    leaked: bool,
}

/// Flood fill from the first box, crossing all the `boxes`; `label` marks pixels already taken by
/// other containers (their id + 1); `touched` counts the pixels of each.
/// `stamp` / `gen`: reusable visited marks (a pixel is visited when its
/// stamp equals `gen`).
#[allow(clippy::too_many_arguments)]
fn fill(img: &RgbImage, boxes: &[(u32, u32, u32, u32)], bg: [u8; 3], limit: usize, label: &[u32], touched: &mut HashMap<u32, usize>, stamp: &mut [u32], gen: u32) -> Fill {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let inside_box = |x: usize, y: usize| boxes.iter().any(|&(x0, y0, x1, y1)| x >= x0 as usize && x < x1 as usize && y >= y0 as usize && y < y1 as usize);
    let passable = |x: usize, y: usize| inside_box(x, y) || dist(img.get_pixel(x as u32, y as u32).0, bg) <= FILL_TOL;
    let mut q: VecDeque<(usize, usize)> = VecDeque::new();
    let mut pixels: Vec<u32> = Vec::new();
    // seeds: the first box; the others are only passable
    for &(x0, y0, x1, y1) in &boxes[..1] {
        for y in y0 as usize..(y1 as usize).min(h) {
            for x in x0 as usize..(x1 as usize).min(w) {
                let i = (y * w + x) as u32;
                if stamp[i as usize] != gen {
                    stamp[i as usize] = gen;
                    q.push_back((x, y));
                }
            }
        }
    }
    let (mut bx0, mut by0, mut bx1, mut by1) = (usize::MAX, usize::MAX, 0usize, 0usize);
    while let Some((x, y)) = q.pop_front() {
        let i = y * w + x;
        if label[i] != 0 {
            *touched.entry(label[i]).or_insert(0) += 1;
        }
        pixels.push(i as u32);
        bx0 = bx0.min(x);
        by0 = by0.min(y);
        bx1 = bx1.max(x + 1);
        by1 = by1.max(y + 1);
        if pixels.len() > limit || x == 0 || y == 0 || x + 1 == w || y + 1 == h {
            return Fill { pixels: Vec::new(), bounds: Bounds::default(), leaked: true };
        }
        for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
            let ni = (ny * w + nx) as u32;
            if stamp[ni as usize] != gen && passable(nx, ny) {
                stamp[ni as usize] = gen;
                q.push_back((nx, ny));
            }
        }
    }
    let bounds = Bounds { x: bx0 as f32, y: by0 as f32, w: (bx1 - bx0) as f32, h: (by1 - by0) as f32 };
    Fill { pixels, bounds, leaked: false }
}

/// Box blur (separable, radius `r`): halftone dots and paper grain inside a
/// balloon must not stop the fill; outlines stay dark enough to stop it.
fn smooth(img: &RgbImage, r: u32) -> RgbImage {
    use rayon::prelude::*;
    let (w, h) = (img.width() as usize, img.height() as usize);
    let r = r as usize;
    if w == 0 || h == 0 {
        return img.clone();
    }
    // mean over the window clamped to the image, rows in parallel
    let src = img.as_raw();
    let mut across = vec![0u8; w * h * 3];
    across.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        let line = &src[y * w * 3..(y + 1) * w * 3];
        for x in 0..w {
            let (a, b) = (x.saturating_sub(r), (x + r).min(w - 1));
            for c in 0..3 {
                let sum: u32 = (a..=b).map(|k| line[k * 3 + c] as u32).sum();
                row[x * 3 + c] = (sum / (b + 1 - a) as u32) as u8;
            }
        }
    });
    let mut out = vec![0u8; w * h * 3];
    out.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        let (a, b) = (y.saturating_sub(r), (y + r).min(h - 1));
        let n = (b + 1 - a) as u32;
        for (i, v) in row.iter_mut().enumerate() {
            let sum: u32 = (a..=b).map(|k| across[k * w * 3 + i] as u32).sum();
            *v = (sum / n) as u8;
        }
    });
    RgbImage::from_raw(w as u32, h as u32, out).expect("buffer size")
}

/// Containers of the text lines, in image pixels (unordered).
pub fn detect_balloons(img: &RgbImage, lines: &[OcrLine], panels: &[Bounds]) -> Vec<BalloonDraft> {
    let (w, h) = img.dimensions();
    // about 1 px at 150 dpi, 2 px at 300 dpi
    let img = &smooth(img, (w.max(h) as f32 / 1500.0).round().max(1.0) as u32);
    let page_area = (w as f32) * (h as f32);
    let blocks = text_blocks(lines);
    // median letter size of the page: the size of the dialogue
    let page_thick = {
        let mut t: Vec<f32> = lines.iter().map(letter_size).collect();
        t.sort_by(|a, b| a.total_cmp(b));
        t.get(t.len() / 2).copied().unwrap_or(0.0)
    };
    let mut label: Vec<u32> = vec![0; (w as usize) * (h as usize)];
    let mut stamp: Vec<u32> = vec![0; (w as usize) * (h as usize)];
    // container id → (lines, fill pixels count, bounds, text block, background)
    #[allow(clippy::type_complexity)]
    let mut containers: Vec<Option<(Vec<usize>, usize, Bounds, usize, [u8; 3])>> = Vec::new();
    let mut leaked: Vec<usize> = Vec::new();
    let mut gen = 0u32;
    for (bi, block) in blocks.iter().enumerate() {
        let text_area: f32 = block.iter().map(|&i| lines[i].bounds.area()).sum();
        let tb = Bounds::union_all(block.iter().map(|&i| &lines[i].bounds)).unwrap_or_default();
        let panel = super::order::assign_panels(panels, &[tb])[0].map(|k| panels[k]);
        let limit = match panel {
            Some(_) => page_area * MAX_FILL_PAGE,
            None => (text_area * MAX_FILL_PER_TEXT).min(page_area * MAX_FILL_PAGE),
        }
        .max(64.0) as usize;
        let pad = block.iter().map(|&i| letter_size(&lines[i])).fold(0.0f32, f32::max);
        // one fill per line: a block of stacked lines may span a narration
        // box and the balloons right below it. The fill may cross the
        // boxes of the block's lines on the same background (tight leading
        // leaves no clear path between the lines).
        let inner: Vec<(u32, u32, u32, u32)> = block.iter().map(|&i| inner_box(&lines[i].bounds, w, h)).collect();
        let bgs: Vec<[u8; 3]> = inner.iter().map(|b| background_colour(img, std::slice::from_ref(b))).collect();
        for (k, &li) in block.iter().enumerate() {
            let bg = bgs[k];
            // the box already inside the fill of a line of the same block on
            // the same background (nearly the same colour, so the fill would
            // cover the same pixels): the same container, no need to fill
            // again
            let (x0, y0, x1, y1) = inner[k];
            let mut counts: HashMap<u32, usize> = HashMap::new();
            for y in y0 as usize..(y1 as usize).min(h as usize) {
                for &l in &label[y * w as usize + x0 as usize..y * w as usize + (x1 as usize).min(w as usize)] {
                    *counts.entry(l).or_insert(0) += 1;
                }
            }
            let total: usize = counts.values().sum();
            if let Some((&t, &n)) = counts.iter().filter(|(&t, _)| t != 0).max_by_key(|(_, &n)| n) {
                if n * 10 >= total * 9 {
                    if let Some(c) = containers[(t - 1) as usize].as_mut() {
                        if c.3 == bi && dist(c.4, bg) <= SAME_BG {
                            c.0.push(li);
                            continue;
                        }
                    }
                }
            }
            let mut boxes = vec![inner[k]];
            boxes.extend((0..block.len()).filter(|&j| j != k && dist(bgs[j], bg) <= FILL_TOL).map(|j| inner[j]));
            let mut touched: HashMap<u32, usize> = HashMap::new();
            gen += 1;
            let f = fill(img, &boxes, bg, limit, &label, &mut touched, &mut stamp, gen);
            // a light box on a dark page is found as a panel of its own:
            // nearly all of it filled, with the text taking a good part of it
            let boxed_text = |p: &Bounds| f.pixels.len() as f32 >= p.area() * BOX_PANEL_FILL && (tb.w + 2.0 * pad) * (tb.h + 2.0 * pad) >= p.area() * BOX_PANEL_TEXT;
            let covers_panel = panel.is_some_and(|p| f.bounds.area() >= p.area() * MAX_PANEL_COVER && !boxed_text(&p));
            let loose = f.bounds.area() > (tb.w + 2.0 * pad) * (tb.h + 2.0 * pad) * MAX_BOX_PER_TEXT_BOX;
            if std::env::var_os("PDFXRAY_COMIC_DEBUG").is_some() {
                eprintln!(
                    "fill {:?} bg {:?} boxes {} leaked {} px {} box {:?} covers {} loose {} touched {:?} tb {:?} pad {} panel {:?}",
                    lines[li].text, bg, boxes.len(), f.leaked, f.pixels.len(), f.bounds, covers_panel, loose, touched, tb, pad, panel
                );
            }
            if f.leaked || covers_panel || loose {
                leaked.push(li);
                continue;
            }
            // merge with the container already filled at the same place
            let mut ls = vec![li];
            let mut bounds = f.bounds;
            let id = containers.len() as u32 + 1;
            let mut area = 0usize;
            // containers of the same block nested in each other or
            // overlapping without touching: lettering with a light halo,
            // where a fill follows the halo of one column while another
            // reaches the box around it, or each column has its own halo
            let shared = |a: &Bounds, b: &Bounds| a.h_overlap(b).max(0.0) * a.v_overlap(b).max(0.0);
            let mut cands: Vec<(u32, usize)> = touched.into_iter().collect();
            for (t, c) in containers.iter().enumerate() {
                let t = t as u32 + 1;
                if let Some((_, _, ob, oblock, obg)) = c {
                    if *oblock == bi && !cands.iter().any(|&(u, _)| u == t) && (shared(&f.bounds, ob) >= f.bounds.area().min(ob.area()) * 0.9 || (shared(&f.bounds, ob) > 0.0 && dist(*obg, bg) <= FILL_TOL && f.bounds.area().max(ob.area()) <= tb.area() * HALO_BOX)) {
                        cands.push((t, 0));
                    }
                }
            }
            // a fill covering a container whose letters are much smaller or
            // bigger: the bigger lettering (a title, a logo) is on the
            // artwork around the balloon (its halo reaches the balloon), and
            // becomes free text. Not when the smaller letters are smaller
            // than the dialogue (furigana in the halo of big lettering).
            let thick = |ls: &[usize]| {
                let mut t: Vec<f32> = ls.iter().map(|&i| letter_size(&lines[i])).collect();
                t.sort_by(|a, b| a.total_cmp(b));
                t[t.len() / 2]
            };
            let mine = thick(&[li]);
            let clash = |t: u32, n: usize| -> Option<bool> {
                let (ols, other, _, oblock, _) = containers[(t - 1) as usize].as_ref()?;
                let theirs = thick(ols);
                let weight = |ls: &[usize]| ls.iter().map(|&i| crate::text::text_weight(&lines[i].text)).sum::<usize>();
                // the side with the smaller letters: dialogue, not furigana
                let small_ok = mine.min(theirs) >= page_thick * 0.75 && (if mine < theirs { weight(&[li]) } else { weight(ols) }) >= 6;
                (*oblock != bi && n * 2 >= (*other).min(f.pixels.len()) && mine.max(theirs) > mine.min(theirs) * LETTER_RATIO && small_ok).then_some(mine > theirs)
            };
            let clashes: Vec<Option<bool>> = cands.iter().map(|&(t, n)| clash(t, n)).collect();
            if clashes.contains(&Some(true)) {
                leaked.push(li);
                continue;
            }
            for ((t, n), c) in cands.into_iter().zip(clashes) {
                if c == Some(false) {
                    if let Some((ols, ..)) = containers[(t - 1) as usize].take() {
                        leaked.extend(ols);
                        label.iter_mut().filter(|l| **l == t).for_each(|l| *l = 0);
                    }
                    continue;
                }
                let Some((_, other, ob, oblock, obg)) = containers[(t - 1) as usize].as_ref() else { continue };
                // or overlapping, on the same background: columns each in its
                // own halo inside one caption box
                let nested = *oblock == bi && (shared(&f.bounds, ob) >= f.bounds.area().min(ob.area()) * 0.9 || (shared(&f.bounds, ob) > 0.0 && dist(*obg, bg) <= FILL_TOL && f.bounds.area().max(ob.area()) <= tb.area() * HALO_BOX));
                // the same area (most of the smaller region is shared), or
                // two lines of one block on the same background whose fills
                // meet (tiny lettering nearly closing the way between lines)
                let same_area = n * 2 >= (*other).min(f.pixels.len());
                let same_block = *oblock == bi && dist(*obg, bg) <= FILL_TOL && n >= MIN_TOUCH;
                // a small fill inside another container (a bold word whose
                // background was misread as its ink)
                let inside = n >= MIN_TOUCH && shared(&f.bounds, ob) >= f.bounds.area() * 0.9;
                if !(same_area || same_block || inside || nested) {
                    continue;
                }
                if let Some((ols, _, ob, _, _)) = containers[(t - 1) as usize].take() {
                    ls.extend(ols);
                    bounds = bounds.union(&ob);
                    for l in label.iter_mut() {
                        if *l == t {
                            *l = id;
                            area += 1;
                        }
                    }
                }
            }
            // pixels of a grazed neighbour stay with it
            for &p in &f.pixels {
                if label[p as usize] == 0 {
                    label[p as usize] = id;
                    area += 1;
                }
            }
            containers.push(Some((ls, area, bounds, bi, bg)));
        }
    }
    // balloons joined by a neck (their insides meet) become one balloon each
    // each container reads only its own pixels: measured in parallel,
    // applied in order
    let splits: Vec<Option<Parts>> = {
        use rayon::prelude::*;
        let label = &label;
        containers
            .par_iter()
            .enumerate()
            .map(|(k, c)| c.as_ref().and_then(|(ls, _, bounds, _, _)| split_joined(label, w as usize, k as u32 + 1, bounds, lines, ls)))
            .collect()
    };
    for (k, parts) in splits.into_iter().enumerate() {
        let Some(parts) = parts else { continue };
        let Some((_, _, _, bi, bg)) = containers[k].take() else { continue };
        for (pls, px) in parts {
            let id = containers.len() as u32 + 1;
            let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
            for &p in &px {
                label[p as usize] = id;
                let (x, y) = (p % w, p / w);
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
            let b = Bounds { x: x0 as f32, y: y0 as f32, w: (x1 - x0) as f32, h: (y1 - y0) as f32 };
            containers.push(Some((pls, px.len(), b, bi, bg)));
        }
    }
    // free text: blocks of the lines without a container
    let sub: Vec<OcrLine> = leaked.iter().map(|&i| lines[i].clone()).collect();
    let free: Vec<Vec<usize>> = text_blocks(&sub).into_iter().map(|b| b.into_iter().map(|k| leaked[k]).collect()).collect();

    let mut out: Vec<BalloonDraft> = Vec::new();
    let alnum = |ls: &[usize]| -> usize { ls.iter().map(|&i| crate::text::text_weight(&lines[i].text)).sum() };
    for (k, c) in containers.into_iter().enumerate() {
        let Some((ls, area, bounds, _, bg)) = c else { continue };
        if alnum(&ls) < 2 {
            continue;
        }
        let rect = area as f32 / bounds.area().max(1.0);
        let kind = if rect >= RECT_FILL { KIND_NARRATION } else { KIND_BALLOON };
        let shape = shape_rows(&label, w as usize, k as u32 + 1, &bounds);
        out.push(BalloonDraft { bounds, kind, lines: sorted(lines, ls), shape, fill: Some(bg) });
    }
    // free text: sound effects are much bigger than the dialogue
    let mut dialogue_h: Vec<f32> = out.iter().flat_map(|b| b.lines.iter().map(|&i| letter_size(&lines[i]))).collect();
    if dialogue_h.is_empty() {
        dialogue_h = lines.iter().map(letter_size).collect();
    }
    dialogue_h.sort_by(|a, b| a.total_cmp(b));
    let ref_h = dialogue_h.get(dialogue_h.len() / 2).copied().unwrap_or(0.0);
    for ls in free {
        if alnum(&ls) < 2 {
            continue;
        }
        let bounds = Bounds::union_all(ls.iter().map(|&i| &lines[i].bounds)).unwrap_or_default();
        let mut hs: Vec<f32> = ls.iter().map(|&i| letter_size(&lines[i])).collect();
        hs.sort_by(|a, b| a.total_cmp(b));
        let bh = hs[hs.len() / 2];
        let kind = if ref_h > 0.0 && bh >= ref_h * SFX_HEIGHT { KIND_SFX } else { KIND_TEXT };
        out.push(BalloonDraft { bounds, kind, lines: sorted(lines, ls), shape: Vec::new(), fill: None });
    }
    out
}

/// Balloons of a split container: their lines and pixels (page indices).
type Parts = Vec<(Vec<usize>, Vec<u32>)>;

/// The inside of a container that narrows to a neck where the distance to
/// the outline drops below this share of its peak on either side is two
/// balloons joined into one (in manga a balloon often overlaps the next one
/// and their insides meet). A single balloon, even an irregular one, keeps
/// a ridge at about its peak distance between any two of its lines.
const NECK_RATIO: f32 = 0.75;
/// Fills whose box is at most this many times the box of their block's text
/// hug the letters (the halo of lettering on the artwork, one per column).
const HALO_BOX: f32 = 1.5;
/// A container no wider and no taller than its text plus this many line
/// thicknesses hugs the letters (the halo of lettering on the artwork,
/// which narrows between every column): it is not split. A balloon has a
/// margin around its text.
const HALO_MARGIN: f32 = 0.5;
/// A part without text behind a neck is dropped from its container when
/// its peak distance is at least this share of the text's lowest peak.
const FOREIGN_MIN: f32 = 0.25;

/// Split the container `id` (pixels of `label` inside `bounds`) into the
/// balloons joined by a neck: the letters' holes are filled, then each line
/// climbs the distance to the outline up to a peak, and two peaks belong to
/// one balloon when a path between them stays above `NECK_RATIO` of the
/// lower peak. Each balloon's core (above that level) then grows over the
/// inside, so the cut falls at the neck. Returns the lines and the pixels
/// (indices into the page) of each balloon; `None` for a single balloon.
fn split_joined(label: &[u32], w: usize, id: u32, bounds: &Bounds, lines: &[OcrLine], ls: &[usize]) -> Option<Parts> {
    let (bx, by) = (bounds.x.max(0.0) as usize, bounds.y.max(0.0) as usize);
    let (bw, bh) = (bounds.w as usize, bounds.h as usize);
    if bw < 3 || bh < 3 {
        return None;
    }
    let n = bw * bh;
    let at = |i: usize| (i % bw, i / bw);
    let page = |i: usize| ((by + i / bw) * w + bx + i % bw) as u32;
    let inside: Vec<bool> = (0..n).map(|i| label[page(i) as usize] == id).collect();
    let neighbours = |i: usize| {
        let (x, y) = at(i);
        [(x > 0).then(|| i - 1), (x + 1 < bw).then(|| i + 1), (y > 0).then(|| i - bw), (y + 1 < bh).then(|| i + bw)].into_iter().flatten()
    };
    // holes (the letters) filled: what the outside cannot reach
    let mut outside = vec![false; n];
    let mut q: VecDeque<usize> = (0..n).filter(|&i| {
        let (x, y) = at(i);
        !inside[i] && (x == 0 || y == 0 || x + 1 == bw || y + 1 == bh)
    }).collect();
    for &i in &q {
        outside[i] = true;
    }
    while let Some(i) = q.pop_front() {
        for j in neighbours(i) {
            if !outside[j] && !inside[j] {
                outside[j] = true;
                q.push_back(j);
            }
        }
    }
    // chamfer (3-4) distance to the outline; beyond the box is outside
    const FAR: u32 = u32::MAX / 2;
    let mut dt: Vec<u32> = outside.iter().map(|&o| if o { 0 } else { FAR }).collect();
    let get = |dt: &[u32], x: isize, y: isize| if x < 0 || y < 0 || x >= bw as isize || y >= bh as isize { 0 } else { dt[y as usize * bw + x as usize] };
    for y in 0..bh as isize {
        for x in 0..bw as isize {
            let i = y as usize * bw + x as usize;
            if dt[i] == 0 {
                continue;
            }
            let v = [get(&dt, x - 1, y) + 3, get(&dt, x, y - 1) + 3, get(&dt, x - 1, y - 1) + 4, get(&dt, x + 1, y - 1) + 4];
            dt[i] = dt[i].min(v.into_iter().min().unwrap());
        }
    }
    for y in (0..bh as isize).rev() {
        for x in (0..bw as isize).rev() {
            let i = y as usize * bw + x as usize;
            if dt[i] == 0 {
                continue;
            }
            let v = [get(&dt, x + 1, y) + 3, get(&dt, x, y + 1) + 3, get(&dt, x + 1, y + 1) + 4, get(&dt, x - 1, y + 1) + 4];
            dt[i] = dt[i].min(v.into_iter().min().unwrap());
        }
    }
    let level = |p: usize| (dt[p] as f32 * NECK_RATIO).ceil() as u32;
    // pixels connected to `from` through distances >= `min`
    let mut seen = vec![false; n];
    let mut reach = |from: usize, min: u32| {
        let mut out = vec![from];
        seen[from] = true;
        let mut k = 0;
        while k < out.len() {
            for j in neighbours(out[k]) {
                if !seen[j] && dt[j] >= min {
                    seen[j] = true;
                    out.push(j);
                }
            }
            k += 1;
        }
        for &i in &out {
            seen[i] = false;
        }
        out
    };
    // each line climbs to a peak
    let mut peaks: Vec<usize> = Vec::new();
    for &li in ls {
        let b = &lines[li].bounds;
        let cx = (b.cx() - bx as f32).clamp(0.0, bw as f32 - 1.0) as usize;
        let cy = (b.cy() - by as f32).clamp(0.0, bh as f32 - 1.0) as usize;
        let mut i = cy * bw + cx;
        if dt[i] == 0 {
            continue;
        }
        loop {
            let (x, y) = at(i);
            let mut best = i;
            for ny in y.saturating_sub(1)..(y + 2).min(bh) {
                for nx in x.saturating_sub(1)..(x + 2).min(bw) {
                    if dt[ny * bw + nx] > dt[best] {
                        best = ny * bw + nx;
                    }
                }
            }
            if best == i {
                break;
            }
            i = best;
        }
        // over the small dips of the chamfer distance along a ridge
        loop {
            let best = reach(i, (dt[i] as f32 * 0.95) as u32).into_iter().max_by_key(|&j| dt[j]).unwrap_or(i);
            if dt[best] <= dt[i] {
                break;
            }
            i = best;
        }
        if !peaks.contains(&i) {
            peaks.push(i);
        }
    }
    if peaks.is_empty() {
        return None;
    }
    // a region hugging the letters (the halo of lettering on the artwork)
    // narrows between every column: only a balloon, wider than its text,
    // is split. Chamfer distances are 3 per pixel.
    let mut thick: Vec<f32> = ls.iter().map(|&i| lines[i].bounds.w.min(lines[i].bounds.h)).collect();
    thick.sort_by(|a, b| a.total_cmp(b));
    let t = thick[thick.len() / 2];
    let tb = Bounds::union_all(ls.iter().map(|&i| &lines[i].bounds)).unwrap_or_default();
    let hugging = bounds.w <= tb.w + t * HALO_MARGIN && bounds.h <= tb.h + t * HALO_MARGIN;
    if std::env::var_os("PDFXRAY_COMIC_DEBUG").is_some() {
        eprintln!("peaks {id}: box {:.0}x{:.0} text {:.0}x{:.0} thick {t:.0} hugging {hugging}", bounds.w, bounds.h, tb.w, tb.h);
    }
    if hugging {
        return None;
    }
    // peaks joined above the neck level of the lower one; the core of each
    // balloon is what its lowest peak reaches above its own neck level
    let mut group: Vec<usize> = (0..peaks.len()).collect();
    for a in 0..peaks.len() {
        let seen = reach(peaks[a], level(peaks[a]));
        let seen: std::collections::HashSet<usize> = seen.into_iter().filter(|j| peaks.contains(j)).collect();
        for b in 0..peaks.len() {
            if dt[peaks[b]] >= dt[peaks[a]] && seen.contains(&peaks[b]) && group[a] != group[b] {
                let (from, to) = (group[b], group[a]);
                group.iter_mut().filter(|g| **g == from).for_each(|g| *g = to);
            }
        }
    }
    let mut ids: Vec<usize> = group.clone();
    ids.sort_unstable();
    ids.dedup();
    // the cores of the balloons
    const NONE: usize = usize::MAX;
    let mut part = vec![NONE; n];
    let mut q: VecDeque<usize> = VecDeque::new();
    for (k, &g) in ids.iter().enumerate() {
        let low = (0..peaks.len()).filter(|&p| group[p] == g).min_by_key(|&p| dt[peaks[p]]).unwrap();
        for i in reach(peaks[low], level(peaks[low])) {
            if part[i] == NONE {
                part[i] = k;
                q.push_back(i);
            }
        }
    }
    // parts without text behind a neck (the fill leaking through a gap in
    // the outline into the artwork, the white of a figure): cores of their
    // own, dropped from the container. Small bulges (a tail) are ignored.
    let min_peak = peaks.iter().map(|&p| dt[p]).min().unwrap_or(0);
    let mut seen = vec![false; n];
    let mut foreign = 0;
    for _ in 0..8 {
        let Some(m) = (0..n).filter(|&i| part[i] == NONE && !seen[i]).max_by_key(|&i| dt[i]) else { break };
        if (dt[m] as f32) < min_peak as f32 * FOREIGN_MIN {
            break;
        }
        let r = reach(m, level(m));
        if r.iter().any(|&i| part[i] != NONE) {
            // a lobe of a balloon with text
            r.into_iter().for_each(|i| seen[i] = true);
            continue;
        }
        for i in r {
            part[i] = ids.len() + foreign;
            q.push_back(i);
        }
        foreign += 1;
    }
    if ids.len() < 2 && foreign == 0 {
        return None;
    }
    // grow the cores over the filled inside
    while let Some(i) = q.pop_front() {
        for j in neighbours(i) {
            if part[j] == NONE && !outside[j] {
                part[j] = part[i];
                q.push_back(j);
            }
        }
    }
    let mut out: Vec<(Vec<usize>, Vec<u32>)> = vec![(Vec::new(), Vec::new()); ids.len() + foreign];
    for &li in ls {
        let b = &lines[li].bounds;
        let cx = (b.cx() - bx as f32).clamp(0.0, bw as f32 - 1.0) as usize;
        let cy = (b.cy() - by as f32).clamp(0.0, bh as f32 - 1.0) as usize;
        let k = part[cy * bw + cx];
        out[if k == NONE || k >= ids.len() { 0 } else { k }].0.push(li);
    }
    out.truncate(ids.len());
    for i in (0..n).filter(|&i| inside[i] && part[i] < ids.len()) {
        out[part[i]].1.push(page(i));
    }
    if out.iter().any(|(l, p)| l.is_empty() || p.is_empty()) {
        return None;
    }
    if std::env::var_os("PDFXRAY_COMIC_DEBUG").is_some() {
        eprintln!("split {id}: {} balloons {:?}", out.len(), out.iter().map(|(l, _)| l.iter().map(|&i| lines[i].text.as_str()).collect::<Vec<_>>()).collect::<Vec<_>>());
    }
    Some(out)
}

/// Rows `[y, x0, x1]` of the region labelled `id` inside `bounds`: the
/// leftmost and rightmost pixel of the region on evenly spaced rows (about
/// one every 4 px, 8 to 40 rows), so the letters (holes in the region) are
/// inside the extent.
fn shape_rows(label: &[u32], w: usize, id: u32, bounds: &Bounds) -> Vec<[f32; 3]> {
    let (x0, x1) = (bounds.x.max(0.0) as usize, (bounds.x1() as usize).min(w));
    let (y0, y1) = (bounds.y.max(0.0) as usize, bounds.y1() as usize);
    if y1 <= y0 || x1 <= x0 {
        return Vec::new();
    }
    let n = ((y1 - y0) / 4).clamp(8, 40).min(y1 - y0);
    let mut rows = Vec::with_capacity(n);
    for k in 0..n {
        let y = if n == 1 { y0 } else { y0 + k * (y1 - 1 - y0) / (n - 1) };
        let row = &label[y * w..y * w + w];
        let first = (x0..x1).find(|&x| row[x] == id);
        let last = (x0..x1).rev().find(|&x| row[x] == id);
        if let (Some(a), Some(b)) = (first, last) {
            rows.push([y as f32 + 0.5, a as f32, b as f32 + 1.0]);
        }
    }
    rows
}

fn sorted(lines: &[OcrLine], mut ls: Vec<usize>) -> Vec<usize> {
    ls.sort_by(|&a, &b| lines[a].bounds.y.total_cmp(&lines[b].bounds.y).then(lines[a].bounds.x.total_cmp(&lines[b].bounds.x)));
    ls.dedup();
    ls
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    pub(crate) fn line(x: f32, y: f32, w: f32, h: f32, text: &str) -> OcrLine {
        OcrLine { bounds: Bounds { x, y, w, h }, text: text.into(), conf: 0.99, det_score: 0.9, rot: 0, words: Vec::new() }
    }

    /// Draw an ellipse outline (balloon) and fake letters (black dashes).
    pub(crate) fn draw_balloon(img: &mut RgbImage, cx: f32, cy: f32, rx: f32, ry: f32) {
        for y in 0..img.height() {
            for x in 0..img.width() {
                let d = ((x as f32 - cx) / rx).powi(2) + ((y as f32 - cy) / ry).powi(2);
                if (0.92..=1.08).contains(&d) {
                    img.put_pixel(x, y, Rgb([0, 0, 0]));
                } else if d < 0.92 {
                    img.put_pixel(x, y, Rgb([255, 255, 255]));
                }
            }
        }
    }

    pub(crate) fn letters(img: &mut RgbImage, l: &OcrLine) {
        let b = l.bounds;
        let mut x = b.x + b.h * 0.3;
        while x + 6.0 < b.x1() - b.h * 0.3 {
            for yy in (b.y + b.h * 0.25) as u32..(b.y1() - b.h * 0.25) as u32 {
                for xx in x as u32..x as u32 + 5 {
                    img.put_pixel(xx, yy, Rgb([0, 0, 0]));
                }
            }
            x += 9.0;
        }
    }

    #[test]
    fn blocks_group_stacked_lines() {
        let ls = vec![line(100.0, 100.0, 120.0, 20.0, "A"), line(95.0, 122.0, 130.0, 20.0, "B"), line(400.0, 100.0, 80.0, 20.0, "C"), line(100.0, 300.0, 100.0, 20.0, "D")];
        let b = text_blocks(&ls);
        assert_eq!(b, vec![vec![0, 1], vec![2], vec![3]]);
    }

    #[test]
    fn balloon_vs_free_text_vs_sfx() {
        // artwork: a mid-grey page with a white balloon and free text on it
        let mut img = RgbImage::from_pixel(800, 600, Rgb([110, 150, 190]));
        draw_balloon(&mut img, 200.0, 150.0, 150.0, 80.0);
        let ls = vec![
            line(130.0, 115.0, 140.0, 22.0, "HELLO"),
            line(120.0, 140.0, 160.0, 22.0, "THERE"),
            line(500.0, 400.0, 220.0, 70.0, "BOOM"),
            line(520.0, 100.0, 120.0, 22.0, "SIGN"),
        ];
        for l in &ls {
            letters(&mut img, l);
        }
        let mut out = detect_balloons(&img, &ls, &[]);
        out.sort_by(|a, b| a.lines[0].cmp(&b.lines[0]));
        assert_eq!(out.len(), 3, "{out:?}");
        assert_eq!(out[0].kind, KIND_BALLOON);
        assert_eq!(out[0].lines, vec![0, 1]);
        assert!(out[0].bounds.w > 250.0 && out[0].bounds.w < 310.0, "{:?}", out[0].bounds);
        // the shape follows the ellipse: wide in the middle, narrow at the ends
        let shape = &out[0].shape;
        assert!(shape.len() >= 8, "{shape:?}");
        let width = |r: &[f32; 3]| r[2] - r[1];
        let mid = shape.iter().min_by(|a, b| (a[0] - 150.0).abs().total_cmp(&(b[0] - 150.0).abs())).unwrap();
        assert!(width(mid) > 260.0, "{mid:?}");
        assert!(width(&shape[0]) < width(mid) * 0.6 && width(shape.last().unwrap()) < width(mid) * 0.6);
        assert!(out[0].fill.is_some_and(|c| c.iter().all(|&v| v > 240)));
        assert!(out[1].shape.is_empty() && out[1].fill.is_none());
        assert_eq!(out[1].kind, KIND_SFX);
        assert_eq!(out[2].kind, KIND_TEXT);
    }

    #[test]
    fn joined_balloons_are_split_at_the_neck() {
        // two balloons whose insides meet: one outline around both
        let mut img = RgbImage::from_pixel(1000, 800, Rgb([110, 150, 190]));
        joined_ellipses(&mut img, (200.0, 140.0), (320.0, 260.0));
        let mut ls: Vec<OcrLine> = [95.0, 120.0, 145.0, 170.0].iter().map(|&y| line(125.0, y, 150.0, 22.0, "HELLO")).collect();
        ls.extend([215.0, 240.0, 265.0, 290.0].iter().map(|&y| line(245.0, y, 150.0, 22.0, "THERE")));
        for l in &ls {
            letters(&mut img, l);
        }
        let mut out = detect_balloons(&img, &ls, &[]);
        out.sort_by(|a, b| a.lines[0].cmp(&b.lines[0]));
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(out.iter().all(|b| b.kind == KIND_BALLOON), "{out:?}");
        assert_eq!(out[0].lines, vec![0, 1, 2, 3]);
        assert_eq!(out[1].lines, vec![4, 5, 6, 7]);
        assert!(out[0].bounds.y1() < 260.0 && out[1].bounds.y > 140.0, "{:?} {:?}", out[0].bounds, out[1].bounds);
    }

    /// Two white ellipses whose insides meet, one outline around both.
    fn joined_ellipses(img: &mut RgbImage, a: (f32, f32), b: (f32, f32)) {
        let e = |x: f32, y: f32, c: (f32, f32)| ((x - c.0) / 120.0).powi(2) + ((y - c.1) / 75.0).powi(2);
        for y in 0..img.height() {
            for x in 0..img.width() {
                let d = e(x as f32, y as f32, a).min(e(x as f32, y as f32, b));
                if d < 0.92 {
                    img.put_pixel(x, y, Rgb([255, 255, 255]));
                } else if d <= 1.08 {
                    img.put_pixel(x, y, Rgb([0, 0, 0]));
                }
            }
        }
    }

    #[test]
    fn textless_part_behind_a_neck_is_dropped() {
        // the balloon's inside leaks into a white area without text (the
        // white of a figure): the container keeps the balloon only
        let mut img = RgbImage::from_pixel(1000, 800, Rgb([110, 150, 190]));
        joined_ellipses(&mut img, (200.0, 140.0), (320.0, 260.0));
        let ls: Vec<OcrLine> = [95.0, 120.0, 145.0, 170.0].iter().map(|&y| line(125.0, y, 150.0, 22.0, "HELLO")).collect();
        for l in &ls {
            letters(&mut img, l);
        }
        let out = detect_balloons(&img, &ls, &[]);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].kind, KIND_BALLOON);
        assert!(out[0].bounds.y1() < 260.0, "{:?}", out[0].bounds);
    }

    #[test]
    fn big_lettering_around_a_balloon_is_free_text() {
        // a title in big letters whose white halo meets the balloon: both
        // fills cover the same area, the title is not part of the balloon
        let mut img = RgbImage::from_pixel(1000, 800, Rgb([110, 150, 190]));
        draw_balloon(&mut img, 200.0, 140.0, 120.0, 75.0);
        for y in 200..300 {
            for x in 150..450 {
                img.put_pixel(x, y, Rgb([255, 255, 255]));
            }
        }
        let ls = vec![
            line(125.0, 95.0, 150.0, 22.0, "HELLO THERE"),
            line(125.0, 120.0, 150.0, 22.0, "GENERAL KENOBI"),
            line(125.0, 145.0, 150.0, 22.0, "YOU ARE A BOLD ONE"),
            line(200.0, 225.0, 220.0, 50.0, "TITLE"),
        ];
        for l in &ls {
            letters(&mut img, l);
        }
        let mut out = detect_balloons(&img, &ls, &[]);
        out.sort_by(|a, b| a.lines[0].cmp(&b.lines[0]));
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out[0].lines, vec![0, 1, 2]);
        assert_eq!(out[0].kind, KIND_BALLOON);
        assert_eq!(out[1].lines, vec![3]);
        assert!(out[1].kind == KIND_TEXT || out[1].kind == KIND_SFX, "{out:?}");
    }

    #[test]
    fn rectangular_box_is_narration_and_split_text_merges() {
        let mut img = RgbImage::from_pixel(800, 600, Rgb([60, 60, 60]));
        // yellow caption box with a black frame
        for y in 40..160 {
            for x in 40..440 {
                let edge = !(43..437).contains(&x) || !(43..157).contains(&y);
                img.put_pixel(x, y, Rgb(if edge { [0, 0, 0] } else { [250, 230, 90] }));
            }
        }
        // two text blocks far apart inside the same box
        let ls = vec![line(60.0, 60.0, 150.0, 22.0, "MEANWHILE"), line(260.0, 110.0, 150.0, 22.0, "LATER")];
        for l in &ls {
            letters(&mut img, l);
        }
        let out = detect_balloons(&img, &ls, &[]);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].kind, KIND_NARRATION);
        assert_eq!(out[0].lines, vec![0, 1]);
    }
}
