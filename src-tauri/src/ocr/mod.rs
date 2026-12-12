//! OCR for pages without a usable text layer (scans, image-only pages).
//!
//! The page is rasterised by the frontend (pdf.js) and recognised here; the
//! recognised lines become ordinary [`TextElement`]s in PDF points, so the
//! rest of the pipeline (lines → XY-Cut → roles → paragraphs) is unchanged.
//!
//! - [`classify`]: decides which pages need OCR (`text` / `scan`).
//! - [`paddle`]: the PaddleOCR PP-OCRv5 engine (DBNet detection + Latin CTC
//!   recognition) running on `rten`, a pure-Rust ONNX runtime.
//! - [`models`]: the model files, their download (on first use, after the
//!   user's confirmation) and verification. Recognition itself is offline.
//! - [`metrics`]: character / word error rates used by the OCR snapshots.

pub mod classify;
pub mod deskew;
pub mod metrics;
pub mod models;
pub mod paddle;

use crate::model::{Bounds, TextElement};
use image::RgbImage;
use serde::{Deserialize, Serialize};

/// One word inside a recognised line, in image pixels.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrWord {
    pub text: String,
    pub bounds: Bounds,
}

/// A recognised text line, in image pixels (origin top-left).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrLine {
    pub bounds: Bounds,
    pub text: String,
    /// Mean probability of the recognised characters (0–1).
    pub conf: f32,
    /// Mean text probability of the detected region (0–1).
    pub det_score: f32,
    /// Reading direction, degrees clockwise (0, 90, 270), as in `TextElement::rot`.
    pub rot: u16,
    /// Word boxes (horizontal lines only; estimated from the CTC time steps).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<OcrWord>,
}

/// Result of recognising one page image.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrPage {
    /// Engine and model set, e.g. `paddleocr-v5-latin`.
    pub engine: String,
    pub width: u32,
    pub height: u32,
    pub lines: Vec<OcrLine>,
    pub detect_ms: u64,
    pub recognize_ms: u64,
}

/// An OCR engine: image in, text lines out.
pub trait OcrEngine: Send + Sync {
    fn id(&self) -> String;
    fn recognize(&self, img: &RgbImage) -> Result<OcrPage, String>;
}

/// Load the engine of a model set from its folder (see [`models`]).
pub fn load_engine(dir: &std::path::Path, set: &models::ModelSet) -> Result<paddle::PaddleOcr, String> {
    let st = models::status(dir, set);
    if !st.installed {
        return Err(format!("modelli OCR ({}) non installati in {}", set.label, st.dir));
    }
    paddle::PaddleOcr::load(set.id, &models::det_path(dir, set), &models::rec_path(dir, set), &models::dict_path(dir, set))
}

/// Lines whose recognition confidence is below this are dropped.
pub const MIN_LINE_CONF: f32 = 0.5;

/// Ratio between the height of a detected line box and the font size.
/// The DBNet box spans ascenders to descenders plus a little padding;
/// calibrated against the text layer of digital pages (see tests).
pub const BOX_HEIGHT_PER_EM: f32 = 1.3;

/// A run is at most this many times the distance to the nearest line above
/// or below (two runs of thickness `t` whose centres are `d` apart overlap by
/// `t - d`: below half of `t` when `t < 2d`).
const MAX_THICKNESS_PER_PITCH: f32 = 1.6;

/// Convert recognised lines into text runs in PDF points.
///
/// `scale` is image pixels per PDF point (DPI / 72). A horizontal line is
/// split into several runs where the gap between two words is wider than
/// the line height, so a line box that crosses a column gutter does not glue
/// the two columns together (the layout engine cuts between runs).
///
/// The height of a detected box depends on the letters of the line (a line
/// without ascenders or descenders gets a lower box), which would look like
/// changes of type size and of leading to the paragraph heuristics. Lines of
/// similar thickness are therefore grouped (within 25% of the group's
/// thinnest line) and get the group's median thickness, centred on the
/// line: one size per group, as in a text layer.
pub fn to_text_elements(page: &OcrPage, scale: f32) -> Vec<TextElement> {
    let lines = join_contents_rows(&page.lines);
    let s = if scale > 0.0 { 1.0 / scale } else { 1.0 };
    let pt = |b: &Bounds| Bounds { x: b.x * s, y: b.y * s, w: b.w * s, h: b.h * s };
    let thickness: Vec<f32> = lines.iter().map(|l| if l.rot == 0 { l.bounds.h } else { l.bounds.w }).collect();
    let weights: Vec<usize> = lines.iter().map(|l| l.text.chars().count()).collect();
    let norm = size_groups(&thickness, &weights);
    // distance to the nearest neighbouring line: above / below for
    // horizontal lines, left / right for vertical columns (Japanese)
    let pitch: Vec<f32> = lines
        .iter()
        .map(|a| {
            lines
                .iter()
                .filter(|b| !std::ptr::eq(*b, a) && (a.rot == 0) == (b.rot == 0))
                .filter(|b| if a.rot == 0 { a.bounds.h_overlap(&b.bounds) > 0.0 } else { a.bounds.v_overlap(&b.bounds) > 0.0 })
                .map(|b| if a.rot == 0 { (a.bounds.cy() - b.bounds.cy()).abs() } else { (a.bounds.cx() - b.bounds.cx()).abs() })
                .filter(|d| *d > 0.0)
                .fold(f32::INFINITY, f32::min)
        })
        .collect();
    let mut out = Vec::new();
    for (li, line) in lines.iter().enumerate() {
        let fs = norm[li] * s / BOX_HEIGHT_PER_EM;
        // tightly leaded lettering (comics): detected boxes are taller than
        // the line pitch; keep neighbouring lines apart (less than half
        // overlapping), or they would be read as one row
        let thick = norm[li].min(pitch[li] * MAX_THICKNESS_PER_PITCH);
        let mut push = |text: String, b: Bounds| {
            // the normalised thickness, centred on the detected box
            let b = if line.rot == 0 {
                Bounds { y: b.cy() - thick * 0.5, h: thick, ..b }
            } else {
                Bounds { x: b.cx() - thick * 0.5, w: thick, ..b }
            };
            let b = pt(&b);
            out.push(TextElement {
                text,
                x: b.x,
                y: b.y,
                width: b.w,
                height: b.h,
                font_size: fs,
                font_name: Some("OCR".into()),
                rot: Some(line.rot as f32),
                source: Some("ocr".into()),
                conf: Some(line.conf),
                ..Default::default()
            });
        };
        if line.rot != 0 || line.words.len() < 2 {
            push(line.text.clone(), line.bounds);
            continue;
        }
        // split at gutter-wide gaps
        let mut start = 0;
        for i in 1..=line.words.len() {
            let split = i == line.words.len() || line.words[i].bounds.x - line.words[i - 1].bounds.x1() > line.bounds.h;
            if split {
                let ws = &line.words[start..i];
                let text = ws.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
                let x0 = ws[0].bounds.x.max(line.bounds.x);
                let x1 = ws[ws.len() - 1].bounds.x1().min(line.bounds.x1());
                push(text, Bounds { x: x0, y: line.bounds.y, w: (x1 - x0).max(1.0), h: line.bounds.h });
                start = i;
            }
        }
    }
    out
}

/// Leader put between an entry and its page number when a contents row is
/// rebuilt (see [`join_contents_rows`]); [`crate::text::has_leader`] sees it.
const CONTENTS_LEADER: &str = "..........";

/// Rows rebuilt with an explicit leader needed before a page is taken for a
/// contents page.
const MIN_CONTENTS_ROWS: usize = 3;

/// Characters a dot leader is read as.
fn is_leader_char(c: char) -> bool {
    matches!(c, '.' | '…' | '•' | '·' | ':' | '‥')
}

/// A page reference: "12", "6-7", "24-30", "6, 9, 15", "xii".
fn is_page_ref(t: &str) -> bool {
    let t = t.trim();
    if t.is_empty() || t.chars().count() > 24 {
        return false;
    }
    t.split([',', ' ']).filter(|w| !w.is_empty()).all(|w| {
        let digits = w.split(['-', '–']).all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        let roman = w.len() <= 5 && w.chars().all(|c| matches!(c, 'i' | 'v' | 'x'));
        digits || roman
    })
}

/// A piece that is only a page reference, maybe after (part of) its leader:
/// ".107", "..16", "…. 129", "108". Returns the leader characters and the
/// reference.
fn split_ref(t: &str) -> Option<(usize, &str)> {
    let t = t.trim();
    let r = t.trim_start_matches(|c: char| is_leader_char(c) || c.is_whitespace());
    let lead = t[..t.len() - r.len()].chars().filter(|&c| is_leader_char(c)).count();
    is_page_ref(r).then_some((lead, r))
}

/// An entry, its leader and its page number recognised as one line:
/// "Climate (box) . .……….. 26". Returns the entry and the reference.
fn split_entry(t: &str) -> Option<(&str, &str)> {
    let t = t.trim();
    let k = t.rfind(is_leader_char)?;
    let r = t[k..].trim_start_matches(is_leader_char).trim();
    if !is_page_ref(r) {
        return None;
    }
    let title = t[..k].trim_end_matches(|c: char| is_leader_char(c) || c.is_whitespace());
    let kend = k + t[k..].chars().next().map_or(1, char::len_utf8);
    let lead = t[title.len()..kend].chars().filter(|&c| is_leader_char(c)).count();
    (lead >= 2 && title.chars().any(char::is_alphabetic)).then_some((title, r))
}

/// Leader dots the detector boxed apart, or noise of the same size.
fn is_fragment(l: &OcrLine, row_h: f32) -> bool {
    l.bounds.h < 0.5 * row_h || l.text.chars().all(|c| is_leader_char(c) || c.is_whitespace())
}

/// Contents pages: the detector finds the entry, the page number and (some
/// of) the dots of the leader as separate lines, often with a wide gap
/// between them, so the layout would set the page numbers apart as a column
/// of their own. On a page with at least [`MIN_CONTENTS_ROWS`] rows whose
/// number keeps a piece of its leader (".107", "…. 22", or the whole entry
/// in one line), each page number is joined to the nearest entry at its left
/// on the same row, with a regular leader ([`CONTENTS_LEADER`]) in place of
/// what was recognised of it; the leader fragments in between are dropped.
/// Other pages are left alone.
fn join_contents_rows(lines: &[OcrLine]) -> Vec<OcrLine> {
    let same_row = |a: &Bounds, b: &Bounds| a.v_overlap(b) >= 0.5 * a.h.min(b.h);
    let refs: Vec<Option<(usize, &str)>> =
        lines.iter().map(|l| if l.rot == 0 && l.text.chars().any(|c| c.is_ascii_digit() || c.is_alphabetic()) { split_ref(&l.text) } else { None }).collect();
    // (entry, page number), number by number from the left
    let mut order: Vec<usize> = (0..lines.len()).filter(|&i| refs[i].is_some()).collect();
    order.sort_by(|&a, &b| lines[a].bounds.x.total_cmp(&lines[b].bounds.x));
    let mut entry_of = vec![None; lines.len()];
    let mut taken = vec![false; lines.len()];
    let mut explicit = 0;
    for &r in &order {
        let rb = &lines[r].bounds;
        let left = (0..lines.len())
            .filter(|&j| j != r && lines[j].rot == 0 && !taken[j])
            .filter(|&j| lines[j].bounds.x1() <= rb.x + 0.5 * rb.h && lines[j].bounds.x < rb.x)
            .filter(|&j| same_row(&lines[j].bounds, rb) && !is_fragment(&lines[j], rb.h))
            .max_by(|&a, &b| lines[a].bounds.x1().total_cmp(&lines[b].bounds.x1()));
        let Some(e) = left else { continue };
        if refs[e].is_some() || !lines[e].text.chars().any(char::is_alphabetic) {
            continue;
        }
        // the gap crosses another column (a running footer and the folio)
        let eb = &lines[e].bounds;
        let crosses = lines.iter().enumerate().any(|(f, l)| {
            f != e && f != r && refs[f].is_none() && !is_fragment(l, rb.h) && !same_row(&l.bounds, rb)
                && l.bounds.x >= eb.x1() && l.bounds.x1() <= rb.x && (l.bounds.cy() - rb.cy()).abs() < 3.0 * rb.h
        });
        if crosses {
            continue;
        }
        let trail = lines[e].text.trim_end().chars().rev().take_while(|&c| is_leader_char(c) || c == ' ').filter(|&c| is_leader_char(c)).count();
        if refs[r].unwrap().0 + trail > 0 {
            explicit += 1;
        }
        taken[e] = true;
        entry_of[r] = Some(e);
    }
    let whole: Vec<Option<(&str, &str)>> = lines.iter().map(|l| if l.rot == 0 { split_entry(&l.text) } else { None }).collect();
    explicit += whole.iter().filter(|w| w.is_some()).count();
    if explicit < MIN_CONTENTS_ROWS {
        return lines.to_vec();
    }
    let mut drop = vec![false; lines.len()];
    let mut out: Vec<Option<OcrLine>> = lines.iter().cloned().map(Some).collect();
    for r in 0..lines.len() {
        let Some(e) = entry_of[r] else { continue };
        let (eb, rb) = (&lines[e].bounds, &lines[r].bounds);
        let title = lines[e].text.trim_end_matches(|c: char| is_leader_char(c) || c.is_whitespace());
        let bounds = eb.union(rb);
        for (f, l) in lines.iter().enumerate() {
            let fb = &l.bounds;
            if f != e && f != r && l.rot == 0 && refs[f].is_none() && is_fragment(l, eb.h.min(rb.h))
                && fb.cy() >= bounds.y && fb.cy() <= bounds.y1() && fb.x >= eb.x1() - 0.5 * eb.h && fb.x1() <= rb.x + 0.5 * rb.h
            {
                drop[f] = true;
            }
        }
        out[e] = Some(OcrLine {
            bounds,
            text: format!("{title} {CONTENTS_LEADER} {}", refs[r].unwrap().1),
            conf: lines[e].conf.min(lines[r].conf),
            det_score: lines[e].det_score.min(lines[r].det_score),
            rot: 0,
            words: Vec::new(),
        });
        drop[r] = true;
    }
    for (i, w) in whole.iter().enumerate() {
        if let (Some((title, r)), Some(l)) = (w, out[i].as_mut()) {
            if entry_of.iter().all(|&e| e != Some(i)) {
                l.text = format!("{title} {CONTENTS_LEADER} {r}");
                l.words.clear();
            }
        }
    }
    out.into_iter().enumerate().filter(|(i, _)| !drop[*i]).filter_map(|(_, l)| l).collect()
}

/// Thickness of the size group of each line. Groups are found around modes:
/// the value whose ±`SIZE_TOLERANCE` window holds the most weight (characters)
/// among the lines not yet grouped seeds a group with every line in that
/// window; repeat. Each line gets its group's weighted median.
fn size_groups(values: &[f32], weights: &[usize]) -> Vec<f32> {
    const SIZE_TOLERANCE: f32 = 1.2;
    let n = values.len();
    let mut out = vec![0.0; n];
    let mut free: Vec<usize> = (0..n).collect();
    while !free.is_empty() {
        let in_window = |c: f32, v: f32| v >= c / SIZE_TOLERANCE && v <= c * SIZE_TOLERANCE;
        let centre = free
            .iter()
            .map(|&i| values[i])
            .max_by(|&a, &b| {
                let w = |c: f32| free.iter().filter(|&&j| in_window(c, values[j])).map(|&j| weights[j].max(1)).sum::<usize>();
                w(a).cmp(&w(b)).then(b.total_cmp(&a))
            })
            .unwrap();
        let (mut group, rest): (Vec<usize>, Vec<usize>) = free.iter().partition(|&&i| in_window(centre, values[i]));
        group.sort_by(|&a, &b| values[a].total_cmp(&values[b]));
        let total: usize = group.iter().map(|&i| weights[i].max(1)).sum();
        let mut acc = 0;
        let mut median = values[group[0]];
        for &i in &group {
            acc += weights[i].max(1);
            if acc * 2 >= total {
                median = values[i];
                break;
            }
        }
        for &i in &group {
            out[i] = median;
        }
        free = rest;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_groups_snap_similar_lines() {
        // the body (45–56, many characters) stays one group even though
        // 56 > 1.25 × 45; the headings and the folio get their own
        let g = size_groups(&[45.0, 50.0, 56.0, 49.0, 120.0, 110.0, 20.0], &[60, 60, 60, 60, 10, 10, 2]);
        assert_eq!(g, vec![49.0, 49.0, 49.0, 49.0, 110.0, 110.0, 20.0]);
    }

    fn word(text: &str, x: f32, w: f32) -> OcrWord {
        OcrWord { text: text.into(), bounds: Bounds { x, y: 100.0, w, h: 40.0 } }
    }

    #[test]
    fn tight_lines_stay_apart() {
        // comic lettering: boxes 20 px tall, 10 px apart
        let mk = |y: f32, t: &str| OcrLine { bounds: Bounds { x: 0.0, y, w: 100.0, h: 20.0 }, text: t.into(), conf: 1.0, det_score: 1.0, rot: 0, words: vec![] };
        let page = OcrPage { engine: "t".into(), width: 200, height: 200, lines: vec![mk(0.0, "THE WAY IS"), mk(10.0, "DIFFICULT!")], detect_ms: 0, recognize_ms: 0 };
        let el = to_text_elements(&page, 1.0);
        assert!(el[0].height <= 16.0 + 1e-3 && el[1].height <= 16.0 + 1e-3, "{el:?}");
        let overlap = el[0].y + el[0].height - el[1].y;
        assert!(overlap < 0.5 * el[0].height);
        let pl = crate::lines::build_lines(&el);
        assert_eq!(crate::lines::group_rows(&pl.lines, &[0, 1]).len(), 2);
    }

    #[test]
    fn splits_lines_at_gutter_gaps() {
        let page = OcrPage {
            engine: "t".into(),
            width: 1000,
            height: 1000,
            lines: vec![OcrLine {
                bounds: Bounds { x: 0.0, y: 100.0, w: 900.0, h: 40.0 },
                text: "left side right".into(),
                conf: 0.9,
                det_score: 0.9,
                rot: 0,
                words: vec![word("left", 0.0, 80.0), word("side", 95.0, 80.0), word("right", 400.0, 100.0)],
            }],
            detect_ms: 0,
            recognize_ms: 0,
        };
        let els = to_text_elements(&page, 2.0);
        assert_eq!(els.len(), 2);
        assert_eq!(els[0].text, "left side");
        assert_eq!(els[1].text, "right");
        assert!((els[1].x - 200.0).abs() < 0.01);
        assert!((els[0].font_size - 40.0 / 2.0 / BOX_HEIGHT_PER_EM).abs() < 0.01);
        assert_eq!(els[0].source.as_deref(), Some("ocr"));
    }

    fn line(text: &str, x: f32, y: f32, w: f32, h: f32) -> OcrLine {
        OcrLine { bounds: Bounds { x, y, w, h }, text: text.into(), conf: 0.95, det_score: 0.9, rot: 0, words: vec![] }
    }

    #[test]
    fn contents_rows_join_entry_and_page_number() {
        let lines = vec![
            line("Timeline (box)", 100.0, 635.0, 179.0, 38.0),
            line(".14", 645.0, 639.0, 46.0, 36.0),
            line("Transport..", 99.0, 712.0, 145.0, 34.0),
            line("..16", 623.0, 713.0, 69.0, 34.0),
            line("Political and Social Life", 100.0, 857.0, 277.0, 35.0),
            line("....", 547.0, 871.0, 57.0, 18.0),
            line("...22", 621.0, 857.0, 70.0, 37.0),
            line("1920's Occupations (box) . .……….. 26", 97.0, 923.0, 600.0, 49.0),
            line("Santa Monica", 768.0, 599.0, 168.0, 37.0),
            line("111", 1299.0, 603.0, 50.0, 32.0),
            // running footer and folio: the gap crosses the right column
            line("Tijuana", 767.0, 1960.0, 101.0, 39.0),
            line("CONTENTS", 54.0, 2002.0, 164.0, 52.0),
            line("3", 1325.0, 1989.0, 33.0, 47.0),
        ];
        let out: Vec<String> = join_contents_rows(&lines).into_iter().map(|l| l.text).collect();
        for want in [
            "Timeline (box) .......... 14",
            "Transport .......... 16",
            "Political and Social Life .......... 22",
            "1920's Occupations (box) .......... 26",
            "Santa Monica .......... 111",
            "CONTENTS",
            "3",
        ] {
            assert!(out.iter().any(|t| t == want), "{want:?} not in {out:?}");
        }
        assert!(!out.iter().any(|t| t == "...."), "{out:?}");
        assert!(out.iter().all(|t| !t.contains("...........")));
        assert!(out.iter().filter(|t| crate::text::has_leader(t)).count() == 5);
    }

    #[test]
    fn numbers_beside_text_are_left_alone_off_contents_pages() {
        // a table row and a caption with a figure: no leaders anywhere
        let lines = vec![line("STR", 100.0, 100.0, 60.0, 30.0), line("65", 400.0, 100.0, 40.0, 30.0), line("Figure", 100.0, 200.0, 90.0, 30.0), line("12", 400.0, 200.0, 30.0, 30.0)];
        let out = join_contents_rows(&lines);
        assert_eq!(out.len(), 4);
    }
}
