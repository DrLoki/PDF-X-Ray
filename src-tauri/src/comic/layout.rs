//! Page layout of a comic page, built from its [`ComicLayout`] instead of
//! XY-Cut.
//!
//! Text runs are first split by container (among those holding the run's
//! centre, the one covering most of the run, else the smallest) and lines
//! are built inside each container separately, so two balloons side by
//! side never share a line. Each container becomes
//! one leaf (one translation unit); the tree is root → panel → balloon /
//! narration box → leaf, with free text and sound effects directly in the
//! panel. Runs outside every container become one leaf per line.

use super::order::{assign_panels, balloon_order, panel_order};
use super::{ComicBalloon, ComicLayout, KIND_BALLOON, KIND_NARRATION, KIND_SFX, KIND_TEXT};
use crate::lines::{build_lines, group_rows, to_frame, Line, PageLines};
use crate::model::{Bounds, LayoutNode, PageInput, Projections, TextElement};
use crate::xycut::{leaf_formatting, Leaf, PageLayout};
use std::collections::HashMap;

pub struct ComicPagePlan {
    pub lines: PageLines,
    pub layout: PageLayout,
    /// Role of each leaf of `layout.leaves` (the container kind).
    pub roles: Vec<&'static str>,
    /// Container of each leaf (by leaf id): copied into the segments, so
    /// the translation can be drawn inside the balloon.
    pub containers: HashMap<String, ComicBalloon>,
}

fn role_of(kind: &str) -> &'static str {
    match kind {
        KIND_BALLOON => KIND_BALLOON,
        KIND_NARRATION => KIND_NARRATION,
        KIND_SFX => KIND_SFX,
        _ => KIND_TEXT,
    }
}

struct Container {
    bounds: Bounds,
    kind: &'static str,
    /// Index in `comic.balloons` (None for runs outside every container).
    src: Option<usize>,
    /// Line indices (into the page lines).
    lines: Vec<usize>,
}

fn node(id: String, node_type: &str, bounds: Bounds, depth: usize) -> LayoutNode {
    LayoutNode {
        id,
        node_type: node_type.into(),
        bounds,
        depth,
        cut_direction: None,
        is_bordered_box: None,
        is_table: None,
        text: None,
        formatting: None,
        role: None,
        reading_order: None,
        paragraph_ids: None,
        children: None,
        diag: None,
        container_kind: None,
    }
}

pub fn plan_comic_page(page: &PageInput, comic: &ComicLayout, rtl: bool) -> ComicPagePlan {
    let grow = |b: &Bounds| Bounds { x: b.x - 1.5, y: b.y - 1.5, w: b.w + 3.0, h: b.h + 3.0 };
    // ---- runs → containers
    let mut buckets: Vec<Vec<TextElement>> = vec![Vec::new(); comic.balloons.len()];
    let mut orphans: Vec<TextElement> = Vec::new();
    for it in &page.items {
        let (cx, cy) = (it.x + it.width * 0.5, it.y + it.height * 0.5);
        // the container covering most of the run (a run on the edge of a
        // balloon and inside a bigger box goes to the box), the smallest
        // one when they cover it alike
        let rb = Bounds { x: it.x, y: it.y, w: it.width, h: it.height };
        let cover = |b: &Bounds| b.h_overlap(&rb).max(0.0) * b.v_overlap(&rb).max(0.0) / rb.area().max(1e-3);
        let owner = comic
            .balloons
            .iter()
            .enumerate()
            .filter(|(_, b)| grow(&b.bounds).contains_point(cx, cy))
            .min_by(|a, b| {
                let (ca, cb) = (cover(&grow(&a.1.bounds)), cover(&grow(&b.1.bounds)));
                if (ca - cb).abs() > 0.1 {
                    cb.total_cmp(&ca)
                } else {
                    a.1.bounds.area().total_cmp(&b.1.bounds.area())
                }
            })
            .map(|(k, _)| k);
        match owner {
            Some(k) => buckets[k].push(it.clone()),
            None => orphans.push(it.clone()),
        }
    }
    // ---- lines, built per container
    let mut lines: Vec<Line> = Vec::new();
    let mut containers: Vec<Container> = Vec::new();
    for (k, items) in buckets.iter().enumerate() {
        if items.is_empty() {
            continue;
        }
        // lines are built per text group, so two merged balloons never
        // share a line
        let start = lines.len();
        for g in text_groups(items) {
            lines.extend(build_lines(&g.into_iter().map(|i| items[i].clone()).collect::<Vec<_>>()).lines);
        }
        let b = &comic.balloons[k];
        containers.push(Container { bounds: b.bounds, kind: role_of(&b.kind), src: Some(k), lines: (start..lines.len()).collect() });
    }
    if !orphans.is_empty() {
        // stray marks read as text outside every container are dropped
        // (the detection drops them too: see `balloons`)
        for l in build_lines(&orphans).lines.into_iter().filter(|l| crate::text::text_weight(&l.text) >= 2) {
            containers.push(Container { bounds: l.b, kind: KIND_TEXT, src: None, lines: vec![lines.len()] });
            lines.push(l);
        }
    }

    // ---- order: panels (and containers outside every panel) as slots
    let cbounds: Vec<Bounds> = containers.iter().map(|c| c.bounds).collect();
    let owner = assign_panels(&comic.panels, &cbounds);
    #[derive(Clone, Copy)]
    enum Slot {
        Panel(usize),
        Loose(usize),
    }
    let mut slots: Vec<Slot> = (0..comic.panels.len()).map(Slot::Panel).collect();
    slots.extend((0..containers.len()).filter(|&c| owner[c].is_none()).map(Slot::Loose));
    let slot_bounds: Vec<Bounds> = slots
        .iter()
        .map(|s| match *s {
            Slot::Panel(p) => comic.panels[p],
            Slot::Loose(c) => containers[c].bounds,
        })
        .collect();
    let tol = page.page_bounds.h * 0.01;
    let slot_order = panel_order(&slot_bounds, rtl, tol);

    // ---- tree
    let pn = page.page_num;
    let mut leaves: Vec<Leaf> = Vec::new();
    let mut roles: Vec<&'static str> = Vec::new();
    let mut leaf_containers: HashMap<String, ComicBalloon> = HashMap::new();
    let mut counter = 0usize;
    let mut make_leaf = |c: &Container, depth: usize, leaves: &mut Vec<Leaf>, roles: &mut Vec<&'static str>| -> LayoutNode {
        counter += 1;
        let id = format!("p{pn}-b{counter}");
        let rows = group_rows(&lines, &c.lines);
        let ordered: Vec<usize> = rows.iter().flatten().copied().collect();
        let tb = Bounds::union_all(c.lines.iter().map(|&i| &lines[i].b)).unwrap_or(c.bounds);
        let text = rows.iter().map(|r| crate::text::join_words(r.iter().map(|&i| lines[i].text.as_str()))).collect::<Vec<_>>().join("\n");
        let formatting = leaf_formatting(&lines, &rows, &tb);
        leaves.push(Leaf { id: id.clone(), lines: ordered, bounds: tb, box_kind: None, box_id: None });
        roles.push(c.kind);
        let container = match c.src {
            Some(k) => ComicBalloon { lines: Vec::new(), ..comic.balloons[k].clone() },
            None => ComicBalloon { bounds: c.bounds, kind: c.kind.to_string(), ..Default::default() },
        };
        leaf_containers.insert(id.clone(), container);
        LayoutNode { text: Some(text), formatting: Some(formatting), ..node(id, "leaf", tb, depth) }
    };
    let wrap = |c: &Container, depth: usize, leaf: LayoutNode, idx: usize| -> LayoutNode {
        if c.kind == KIND_BALLOON || c.kind == KIND_NARRATION {
            LayoutNode {
                is_bordered_box: Some(true),
                children: Some(vec![LayoutNode { depth: depth + 1, ..leaf }]),
                container_kind: Some(c.kind.to_string()),
                ..node(format!("p{pn}-c{idx}"), "container", c.bounds, depth)
            }
        } else {
            leaf
        }
    };
    let mut root_children: Vec<LayoutNode> = Vec::new();
    for &s in &slot_order {
        match slots[s] {
            Slot::Panel(p) => {
                let members: Vec<usize> = (0..containers.len()).filter(|&c| owner[c] == Some(p)).collect();
                let order = balloon_order(&members, &cbounds, rtl);
                let mut kids = Vec::new();
                for c in order {
                    let boxed = containers[c].kind == KIND_BALLOON || containers[c].kind == KIND_NARRATION;
                    let leaf = make_leaf(&containers[c], if boxed { 3 } else { 2 }, &mut leaves, &mut roles);
                    kids.push(wrap(&containers[c], 2, leaf, c + 1));
                }
                root_children.push(LayoutNode {
                    children: Some(kids),
                    container_kind: Some("panel".into()),
                    ..node(format!("p{pn}-panel{}", p + 1), "container", comic.panels[p], 1)
                });
            }
            Slot::Loose(c) => {
                let boxed = containers[c].kind == KIND_BALLOON || containers[c].kind == KIND_NARRATION;
                let leaf = make_leaf(&containers[c], if boxed { 2 } else { 1 }, &mut leaves, &mut roles);
                root_children.push(wrap(&containers[c], 1, leaf, c + 1));
            }
        }
    }
    let root = LayoutNode {
        children: Some(root_children),
        container_kind: Some("comic".into()),
        ..node(format!("p{pn}-root"), "root", page.page_bounds, 0)
    };
    let projections = Projections { x_gaps: Vec::new(), y_gaps: Vec::new(), page_bounds: page.page_bounds };
    ComicPagePlan { lines: PageLines { lines, drop_caps: Vec::new() }, layout: PageLayout { root, leaves, projections }, roles, containers: leaf_containers }
}

/// Text runs of one container split into groups of text that touch, in
/// reading order. In the runs' reading frame (text along +x, lines along
/// +y), two runs belong together when they overlap along the reading
/// direction and are within about one line thickness of each other across
/// it: words of a line, neighbouring lines or columns of one block. Two
/// balloons merged into one container, one above the other, then keep their
/// text apart instead of a column of each being read as one line. Groups
/// are read along the reading direction when they do not overlap on it (top
/// to bottom for vertical columns), else line after line.
fn text_groups(items: &[TextElement]) -> Vec<Vec<usize>> {
    let n = items.len();
    let rot = |it: &TextElement| it.rot.map(|r| r.rem_euclid(360.0).round() as u16).filter(|r| matches!(r, 90 | 180 | 270)).unwrap_or(0);
    let fb: Vec<Bounds> = items.iter().map(|it| to_frame(&Bounds { x: it.x, y: it.y, w: it.width, h: it.height }, rot(it))).collect();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], i: usize) -> usize {
        let mut r = i;
        while p[r] != r {
            r = p[r];
        }
        p[i] = r;
        r
    }
    let gap = |a0: f32, a1: f32, b0: f32, b1: f32| (a0.max(b0) - a1.min(b1)).max(0.0);
    for i in 0..n {
        for j in i + 1..n {
            if rot(&items[i]) != rot(&items[j]) {
                continue;
            }
            let (a, b) = (&fb[i], &fb[j]);
            let t = a.h.min(b.h) * 1.2;
            // words of one line: side by side, gap up to the line height
            let same_line = a.v_overlap(b) > 0.5 * a.h.min(b.h) && gap(a.x, a.x1(), b.x, b.x1()) <= a.h.max(b.h);
            let next_line = a.h_overlap(b) > 0.0 && gap(a.y, a.y1(), b.y, b.y1()) <= t;
            if same_line || next_line {
                let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                parent[ri] = rj;
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut root_of: HashMap<usize, usize> = HashMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        let g = *root_of.entry(r).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[g].push(i);
    }
    if groups.len() > 1 {
        let gbox = |g: &Vec<usize>| Bounds::union_all(g.iter().map(|&i| &fb[i])).unwrap_or_default();
        groups.sort_by(|a, b| {
            let (ba, bb) = (gbox(a), gbox(b));
            if ba.h_overlap(&bb) <= 0.0 {
                ba.x.total_cmp(&bb.x)
            } else {
                ba.y.total_cmp(&bb.y)
            }
        });
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comic::ComicBalloon;

    fn run(text: &str, x: f32, y: f32, w: f32) -> TextElement {
        TextElement { text: text.into(), x, y, width: w, height: 10.0, font_size: 8.0, font_name: Some("OCR".into()), ..Default::default() }
    }
    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds {
        Bounds { x, y, w, h }
    }

    #[test]
    fn merged_vertical_balloons_keep_their_columns_apart() {
        // two balloons one above the other in one container, two columns
        // each, read right to left: "ああ" + "なるほど" above,
        // "そういうこと" + "だったのですね" below; "ああ" and "だったのですね"
        // share their x span
        let col = |t: &str, x: f32, y: f32, h: f32| TextElement { text: t.into(), x, y, width: 12.0, height: h, font_size: 10.0, rot: Some(90.0), ..Default::default() };
        let items = vec![col("なるほど", 100.0, 300.0, 40.0), col("ああ", 113.0, 300.0, 20.0), col("だったのですね", 112.0, 350.0, 70.0), col("そういうこと", 125.0, 350.0, 60.0)];
        let mut lines: Vec<Line> = Vec::new();
        for g in text_groups(&items) {
            lines.extend(build_lines(&g.iter().map(|&i| items[i].clone()).collect::<Vec<_>>()).lines);
        }
        let idxs: Vec<usize> = (0..lines.len()).collect();
        let rows: Vec<String> = group_rows(&lines, &idxs).iter().map(|r| r.iter().map(|&i| lines[i].text.clone()).collect::<Vec<_>>().join("|")).collect();
        assert_eq!(rows, vec!["ああ", "なるほど", "そういうこと", "だったのですね"]);
    }

    #[test]
    fn one_leaf_per_container_in_comic_order() {
        // two panels side by side; in the left one two balloons whose lines
        // sit on the same rows (they must not merge), in the right one a
        // narration box
        let page = PageInput {
            page_num: 3,
            page_bounds: b(0.0, 0.0, 400.0, 300.0),
            items: vec![
                run("LEFT ONE", 20.0, 20.0, 60.0),
                run("SPEAKS", 22.0, 31.0, 50.0),
                run("RIGHT", 100.0, 20.0, 40.0),
                run("ANSWERS", 98.0, 31.0, 50.0),
                run("MEANWHILE...", 220.0, 20.0, 90.0),
                run("17", 380.0, 285.0, 10.0),
            ],
            bordered_boxes: vec![],
            images: vec![],
            comic: None,
        };
        let comic = ComicLayout {
            panels: vec![b(10.0, 10.0, 180.0, 260.0), b(200.0, 10.0, 180.0, 260.0)],
            balloons: vec![
                ComicBalloon { bounds: b(95.0, 15.0, 60.0, 30.0), kind: KIND_BALLOON.into(), ..Default::default() },
                ComicBalloon { bounds: b(15.0, 15.0, 70.0, 30.0), kind: KIND_BALLOON.into(), ..Default::default() },
                ComicBalloon { bounds: b(210.0, 15.0, 110.0, 20.0), kind: KIND_NARRATION.into(), ..Default::default() },
            ],
            is_comic: true,
        };
        let plan = plan_comic_page(&page, &comic, false);
        let texts: Vec<String> = plan.layout.leaves.iter().map(|l| l.lines.iter().map(|&i| plan.lines.lines[i].text.clone()).collect::<Vec<_>>().join(" ")).collect();
        assert_eq!(texts, vec!["LEFT ONE SPEAKS", "RIGHT ANSWERS", "MEANWHILE...", "17"]);
        assert_eq!(plan.roles, vec![KIND_BALLOON, KIND_BALLOON, KIND_NARRATION, KIND_TEXT]);
        // every leaf knows its container (the segments carry it to the translation overlay)
        let kinds: Vec<&str> = plan.layout.leaves.iter().map(|l| plan.containers[&l.id].kind.as_str()).collect();
        assert_eq!(kinds, vec![KIND_BALLOON, KIND_BALLOON, KIND_NARRATION, KIND_TEXT]);
        assert_eq!(plan.containers[&plan.layout.leaves[0].id].bounds, b(15.0, 15.0, 70.0, 30.0));
        let rtl = plan_comic_page(&page, &comic, true);
        let first = &rtl.layout.leaves[0];
        assert_eq!(rtl.lines.lines[first.lines[0]].text, "MEANWHILE...");
    }
}
