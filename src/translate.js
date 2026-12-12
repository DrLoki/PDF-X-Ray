/**
 * Translation layer: pseudo-translation for layout testing and rendering of
 * translated paragraph pieces over the original text blocks.
 */

const ACCENTS = {
  a: 'á', e: 'é', i: 'í', o: 'ö', u: 'ü', c: 'ç', n: 'ñ', y: 'ý', s: 'š', z: 'ž',
  A: 'Á', E: 'É', I: 'Í', O: 'Ö', U: 'Ü', C: 'Ç', N: 'Ñ', Y: 'Ý', S: 'Š', Z: 'Ž',
};

/**
 * Pseudo-localisation: accented letters plus ~30% expansion (typical of
 * EN→IT/DE/FR), so that re-flow and fit-to-box can be tested without a
 * translation engine. Paragraph boundaries are visible as ⟦ … ⟧.
 */
export function pseudoTranslate(text) {
  let vowelCount = 0;
  const body = text.replace(/[A-Za-z]/g, ch => {
    const acc = ACCENTS[ch] || ch;
    if ('aeiouAEIOU'.includes(ch) && (++vowelCount % 3 === 0)) return acc + acc.toLowerCase();
    return acc;
  });
  return `⟦${body}⟧`;
}

function genericFamily(fontName) {
  const n = (fontName || '').toLowerCase();
  if (/mono|courier|consol|code/.test(n)) return 'ui-monospace, "JetBrains Mono", monospace';
  if (/sans|arial|helvetica|inter|roboto|verdana|segoe|gothic|grotesk|futura|myriad|frutiger|laski/.test(n)) return 'Inter, Arial, sans-serif';
  return 'Georgia, "Times New Roman", serif';
}

// ---------------------------------------------------------------------------
// Font of the translation: as in the original, or one the user picks (a
// narrow face such as Arial Narrow fits longer translations)
// ---------------------------------------------------------------------------

/** Preset fonts: CSS family list and width (`font-stretch`). */
export const TRANSLATION_FONTS = {
  'narrow-sans': { label: 'Arial Narrow (stretto)', probe: 'Arial Narrow', family: '"Arial Narrow", "Liberation Sans Narrow", "Roboto Condensed", "Bahnschrift", Arial, sans-serif', stretch: 'condensed' },
  'narrow-serif': { label: 'Times New Roman (stretto, con grazie)', probe: 'Times New Roman', family: '"Times New Roman", Times, "Liberation Serif", serif', stretch: '' },
  sans: { label: 'Arial', probe: 'Arial', family: 'Arial, "Liberation Sans", Inter, sans-serif', stretch: '' },
  serif: { label: 'Georgia', probe: 'Georgia', family: 'Georgia, serif', stretch: '' },
};

/** null: as in the original (serif / sans / mono, comic face on comics). */
let fontChoice = null;

/** Use `choice` ({family, stretch}) for every translation box, or null for the original's. */
export function setTranslationFont(choice) {
  fontChoice = choice && choice.family ? choice : null;
}

/** The font of the translation, as chosen: { family, stretch } or null. */
export function translationFont() {
  return fontChoice;
}

/** CSS family list for a font name typed by the user. */
export function customFontFamily(name) {
  const n = name.trim().replace(/["\\;{}]/g, '');
  return n ? `"${n}", sans-serif` : '';
}

/** Whether a font is installed: its text is wider or narrower than the fallback's. */
export function fontInstalled(name) {
  const ctx = document.createElement('canvas').getContext('2d');
  const sample = 'mmmmmmmmmmlliWWwwAa0123';
  return ['monospace', 'serif', 'sans-serif'].some(base => {
    ctx.font = `72px ${base}`;
    const w0 = ctx.measureText(sample).width;
    ctx.font = `72px "${name.replace(/"/g, '')}", ${base}`;
    return Math.abs(ctx.measureText(sample).width - w0) > 0.5;
  });
}

/** Shrink the font until the text fits in its box (min 45% of the original). */
function fitText(el, startPx) {
  let fs = startPx;
  const min = startPx * 0.45;
  el.style.fontSize = fs + 'px';
  let guard = 0;
  while ((el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1) && fs > min && guard++ < 40) {
    fs *= 0.93;
    el.style.fontSize = fs + 'px';
  }
  el.dataset.scale = (fs / startPx).toFixed(2);
  if (el.scrollHeight > el.clientHeight + 1) el.classList.add('overflow');
  return fs;
}

// ---------------------------------------------------------------------------
// Comic balloons: the translation replaces the lettering inside the shape
// ---------------------------------------------------------------------------

const COMIC_FONT = '"Comic Sans MS", "Comic Neue", "Segoe UI", sans-serif';
const COMIC_WEIGHT = 600;
const BALLOON_LINE_HEIGHT = 1.12; // lettering is tightly leaded
const BALLOON_PAD = 0.12;         // inner margin, in ems
const MIN_SCALE = 0.45;           // smallest font, relative to the original lettering
const COMIC_ROLES = new Set(['balloon', 'narration', 'comic-text', 'sfx']);

let measureCtx = null;
function measure(text, fs, font) {
  if (!measureCtx) measureCtx = document.createElement('canvas').getContext('2d');
  measureCtx.font = `${COMIC_WEIGHT} ${fs}px ${font}`;
  measureCtx.fontStretch = fontChoice?.stretch || 'normal';
  return measureCtx.measureText(text).width;
}

/** Horizontal extent [x0, x1] of the shape at `y`, interpolated between rows; null outside. */
export function spanAt(shape, y) {
  if (!shape.length || y < shape[0][0] || y > shape[shape.length - 1][0]) return null;
  if (shape.length === 1) return [shape[0][1], shape[0][2]];
  for (let i = 0; i + 1 < shape.length; i++) {
    const a = shape[i], b = shape[i + 1];
    if (y >= a[0] && y <= b[0]) {
      const t = b[0] === a[0] ? 0 : (y - a[0]) / (b[0] - a[0]);
      return [a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
    }
  }
  return null;
}

/** Usable extent of a line between `top` and `bottom`: the narrowest of its top, middle and bottom. */
function lineSpan(shape, top, bottom, pad) {
  const spans = [spanAt(shape, top), spanAt(shape, (top + bottom) / 2), spanAt(shape, bottom)];
  if (spans.some(s => !s)) return null;
  const x0 = Math.max(...spans.map(s => s[0])) + pad;
  const x1 = Math.min(...spans.map(s => s[1])) - pad;
  return x1 > x0 ? [x0, x1] : null;
}

/**
 * Wrap `words` inside `shape` at font size `fs` (points): n lines centred
 * on `anchorY`, each as wide as the shape allows at its height; the fewest
 * lines that hold every word. Returns the lines, or null when they do not fit.
 */
export function wrapInShape(words, shape, anchorY, fs, font, measureFn = measure) {
  const lh = fs * BALLOON_LINE_HEIGHT;
  const pad = fs * BALLOON_PAD;
  const top = shape[0][0] + pad * 0.5;
  const bottom = shape[shape.length - 1][0] - pad * 0.5;
  for (let n = 1; n * lh <= bottom - top; n++) {
    const y0 = Math.max(top, Math.min(anchorY - (n * lh) / 2, bottom - n * lh));
    const lines = [];
    let wi = 0;
    for (let i = 0; i < n && wi < words.length; i++) {
      const yt = y0 + i * lh;
      // the letters sit in the middle of the line box
      const span = lineSpan(shape, yt + lh * 0.12, yt + lh * 0.88, pad);
      if (!span) continue;
      const width = span[1] - span[0];
      const cur = [];
      while (wi < words.length && measureFn([...cur, words[wi]].join(' '), fs, font) <= width) cur.push(words[wi++]);
      if (cur.length) lines.push({ text: cur.join(' '), y: yt, x0: span[0], x1: span[1] });
    }
    if (wi >= words.length) return { lines, fs, lh };
  }
  return null;
}

/** Shrink the font until the words fit the shape (down to MIN_SCALE of the lettering). */
export function fitInShape(text, shape, anchorY, startFs, font, measureFn = measure) {
  const words = text.split(/\s+/).filter(Boolean);
  if (!words.length || shape.length < 2) return null;
  for (let fs = startFs; fs >= startFs * MIN_SCALE; fs *= 0.93) {
    const r = wrapInShape(words, shape, anchorY, fs, font, measureFn);
    if (r) return r;
  }
  return null;
}

function inkFor(fill) {
  const m = /^#?([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(fill || '');
  if (!m) return '#111';
  const [r, g, b] = m.slice(1).map(h => parseInt(h, 16));
  return 0.3 * r + 0.59 * g + 0.11 * b > 140 ? '#111' : '#fafafa';
}

/**
 * Draw a translated balloon: the inside of the shape is painted with the
 * balloon colour (hiding the original lettering) and the translation is
 * wrapped inside it. Returns the font size used, or null when the text does
 * not fit (the caller falls back to the rectangle of the segment).
 */
function renderBalloon(layer, seg, text, zoom, paraId, selected, title) {
  const bl = seg.balloon;
  const font = fontChoice?.family || COMIC_FONT;
  const fit = fitInShape(text, bl.shape, seg.bounds.y + seg.bounds.h / 2, seg.fontSize, font);
  if (!fit) return null;
  const b = bl.bounds;
  const wrap = document.createElement('div');
  wrap.className = 'tr-balloon';
  if (selected) wrap.classList.add('selected');
  wrap.dataset.paraId = paraId;
  wrap.title = title;
  wrap.style.left = b.x * zoom + 'px';
  wrap.style.top = b.y * zoom + 'px';
  wrap.style.width = b.w * zoom + 'px';
  wrap.style.height = b.h * zoom + 'px';
  // cover: the shape as a polygon (left edges down, right edges up), a hair wider
  const cover = document.createElement('div');
  cover.className = 'tr-balloon-cover';
  const e = 0.6;
  const pts = [
    ...bl.shape.map(r => [r[1] - e, r[0]]),
    ...bl.shape.slice().reverse().map(r => [r[2] + e, r[0]]),
  ].map(([x, y]) => `${((x - b.x) * zoom).toFixed(1)}px ${((y - b.y) * zoom).toFixed(1)}px`);
  cover.style.clipPath = `polygon(${pts.join(', ')})`;
  cover.style.background = bl.fill || '#fff';
  wrap.appendChild(cover);
  const ink = inkFor(bl.fill);
  for (const l of fit.lines) {
    const d = document.createElement('div');
    d.className = 'tr-balloon-line';
    d.style.left = (l.x0 - b.x) * zoom + 'px';
    d.style.width = (l.x1 - l.x0) * zoom + 'px';
    d.style.top = (l.y - b.y) * zoom + 'px';
    d.style.height = fit.lh * zoom + 'px';
    d.style.lineHeight = fit.lh * zoom + 'px';
    d.style.fontSize = fit.fs * zoom + 'px';
    d.style.fontFamily = font;
    d.style.fontStretch = fontChoice?.stretch || '';
    d.style.fontWeight = String(COMIC_WEIGHT);
    d.style.textAlign = bl.kind === 'narration' ? 'left' : 'center';
    d.style.color = ink;
    d.textContent = l.text;
    wrap.appendChild(d);
  }
  layer.appendChild(wrap);
  return fit.fs;
}

/**
 * Background colour behind the text in `box` (page points) on the rendered
 * page `canvas`: the most frequent colour (quantised, then averaged) among
 * the lighter half of the pixels, so the letters are left out. Light text
 * on a dark box is not handled. Null without a readable canvas.
 */
export function pageBackground(canvas, box, zoom) {
  if (!canvas || !canvas.width) return null;
  try {
    const k = (canvas.width / (parseFloat(canvas.style.width) || canvas.width)) * zoom;
    const x0 = Math.max(0, Math.floor(box.x * k)), y0 = Math.max(0, Math.floor(box.y * k));
    const x1 = Math.min(canvas.width, Math.ceil((box.x + box.w) * k)), y1 = Math.min(canvas.height, Math.ceil((box.y + box.h) * k));
    if (x1 - x0 < 2 || y1 - y0 < 2) return null;
    const data = canvas.getContext('2d', { willReadFrequently: true }).getImageData(x0, y0, x1 - x0, y1 - y0).data;
    // at most ~40k samples
    const step = Math.max(1, Math.floor(Math.sqrt(((x1 - x0) * (y1 - y0)) / 40000)));
    const px = [];
    for (let y = 0; y < y1 - y0; y += step) {
      for (let x = 0; x < x1 - x0; x += step) {
        const i = (y * (x1 - x0) + x) * 4;
        px.push([data[i], data[i + 1], data[i + 2]]);
      }
    }
    const lum = c => 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    px.sort((a, b) => lum(b) - lum(a));
    const light = px.slice(0, Math.max(1, Math.ceil(px.length / 2)));
    const bins = new Map();
    for (const c of light) {
      const key = c.map(v => v >> 4).join(',');
      const e = bins.get(key) || { n: 0, sum: [0, 0, 0] };
      e.n++;
      c.forEach((v, j) => { e.sum[j] += v; });
      bins.set(key, e);
    }
    let best = null;
    for (const e of bins.values()) if (!best || e.n > best.n) best = e;
    return '#' + best.sum.map(v => Math.round(v / best.n).toString(16).padStart(2, '0')).join('');
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------------------
// Contents and index entries: "entry ........ 12"
// ---------------------------------------------------------------------------

const PAGE_REF = String.raw`(?:\d+(?:\s*[-–]\s*\d+)?|[ivxlc]+)`;
const LEADER_ROW = new RegExp(String.raw`^(.*?\S)\s*(?:[.…·•]\s?){4,}\s*(${PAGE_REF}(?:\s*,\s*${PAGE_REF})*[\])⟧]?)\s*$`, 'i');

/** Reading direction of a segment (0, 90, 180 or 270), from the layout engine. */
export function segmentRotation(seg) {
  const r = Number(seg?.rot);
  return r === 90 || r === 180 || r === 270 ? r : 0;
}

/** An entry with a dot leader and its page reference(s), or null. */
export function leaderParts(text) {
  const m = LEADER_ROW.exec(text.trim());
  return m ? { title: m[1], ref: m[2] } : null;
}

/**
 * Lay a contents entry out as in print: the entry at the left, the page
 * number at the right edge of the box and the dots filling the space in
 * between. The dots are real characters (the snapshot image draws them).
 */
function fillLeader(el, { title, ref }) {
  el.textContent = '';
  el.classList.add('tr-leader-row');
  const span = (cls, text) => {
    const s = document.createElement('span');
    s.className = cls;
    s.textContent = text;
    return s;
  };
  const dots = span('tr-lead-dots', '');
  el.append(span('tr-lead-title', title), dots, span('tr-lead-ref', ref));
  dots.style.flex = 'none';
  dots.textContent = '.'.repeat(20);
  const dot = dots.getBoundingClientRect().width / 20;
  dots.textContent = '';
  dots.style.flex = '';
  const room = dots.getBoundingClientRect().width;
  dots.textContent = dot > 0 ? '.'.repeat(Math.max(0, Math.floor(room / dot))) : '';
}

/**
 * Render the translated pieces that fall on `pageNum` into `layer`.
 * `pieces` maps paragraph id → array of strings (one per segment).
 * `canvas` (the rendered page) gives the background of the boxes that are
 * not drawn inside a balloon shape.
 */
/** Right edge a one-line box `b` may grow to: the nearest box starting to
 * its right on the same row (2 pt before it), else the right edge of the
 * page's text. */
export function roomRight(b, boxes, textRight) {
  let limit = textRight;
  for (const o of boxes) {
    if (o === b || o.x < b.x + b.w - 1) continue;
    const overlap = Math.min(b.y + b.h, o.y + o.h) - Math.max(b.y, o.y);
    if (overlap > 0.5 * Math.min(b.h, o.h)) limit = Math.min(limit, o.x - 2);
  }
  return Math.max(limit, b.x + b.w);
}

export function renderTranslationLayer(layer, doc, pieces, pageNum, zoom, selectedParaId, canvas = null) {
  layer.innerHTML = '';
  if (!doc || !pieces || pieces.size === 0) return { rendered: 0, shrunk: 0, overflow: 0 };
  let rendered = 0, shrunk = 0, overflow = 0;
  // every text box of the page: the room a one-line translation may take
  const boxes = doc.paragraphs.flatMap((p) => p.segments.filter((s) => s.pageNum === pageNum).map((s) => s.bounds));
  const textRight = boxes.reduce((m, b) => Math.max(m, b.x + b.w), 0);
  for (const p of doc.paragraphs) {
    const parts = pieces.get(p.id);
    if (!parts) continue;
    p.segments.forEach((seg, k) => {
      if (seg.pageNum !== pageNum) return;
      const text = parts[k] || '';
      const title = `${p.id} · ${p.role}${p.segments.length > 1 ? ` · parte ${k + 1}/${p.segments.length}` : ''}`;
      // comic balloons and narration boxes: inside their shape
      const kind = seg.balloon?.kind;
      if ((kind === 'balloon' || kind === 'narration') && seg.balloon.shape?.length >= 2) {
        const fs = renderBalloon(layer, seg, text, zoom, p.id, p.id === selectedParaId, title);
        if (fs !== null) {
          rendered++;
          if (fs < seg.fontSize * 0.98) shrunk++;
          return;
        }
      }
      const b = seg.bounds;
      const el = document.createElement('div');
      el.className = 'tr-seg';
      if (p.id === selectedParaId) el.classList.add('selected');
      // on the page's own background (a balloon whose shape cannot hold the
      // text keeps its colour), through the same X-ray filter as the page
      const bg = seg.balloon?.fill || pageBackground(canvas, seg.bounds, zoom);
      if (bg) {
        el.classList.add('on-page');
        el.style.background = bg;
        el.style.color = inkFor(bg);
      }
      el.dataset.paraId = p.id;
      el.title = title;
      const pad = 1;
      // rotated text (photo captions, spine labels): laid out in its reading
      // direction (width and height swapped at 90°/270°), centred on the
      // original and turned: at 90° it reads top to bottom with the first
      // line at the right, at 270° bottom to top with the first line at the left
      const rot = segmentRotation(seg);
      const sideways = rot === 90 || rot === 270;
      const pw = (b.w + 2 * pad) * zoom, ph = (b.h + 2 * pad) * zoom;
      const [bw, bh] = sideways ? [ph, pw] : [pw, ph];
      el.style.left = (b.x + b.w / 2) * zoom - bw / 2 + 'px';
      el.style.top = (b.y + b.h / 2) * zoom - bh / 2 + 'px';
      el.style.width = bw + 'px';
      el.style.height = bh + 'px';
      if (rot) {
        el.style.transform = `rotate(${rot}deg)`;
        el.dataset.rot = String(rot);
      }
      // comic pages: the comic face everywhere, as in the balloons
      const comic = !!seg.balloon || COMIC_ROLES.has(p.role);
      el.style.fontFamily = fontChoice?.family || (comic ? COMIC_FONT : genericFamily(seg.fontName));
      el.style.fontStretch = fontChoice?.stretch || '';
      el.style.fontWeight = comic ? String(COMIC_WEIGHT) : seg.bold ? '700' : '400';
      el.style.fontStyle = seg.italic ? 'italic' : 'normal';
      el.style.textAlign = seg.alignment === 'justify' ? 'justify' : seg.alignment;
      // keep the original leading when we can measure it
      let lh = 1.18;
      if (seg.lines.length >= 2) {
        // in text turned by 90°/270° the lines follow each other along x
        const at = sideways ? (r) => r.x : (r) => r.y;
        const step = Math.abs(at(seg.lines[seg.lines.length - 1]) - at(seg.lines[0])) / (seg.lines.length - 1);
        if (step > 0) lh = Math.min(1.6, Math.max(1.0, step / seg.fontSize));
      }
      el.style.lineHeight = String(lh);
      // a contents entry: sized with a short leader, laid out after the fit
      const leader = seg.lines.length === 1 && !rot ? leaderParts(text) : null;
      el.textContent = leader ? `${leader.title} ... ${leader.ref}` : text;
      layer.appendChild(el);
      // a one-line cell or entry (tables, indexes) grows to the right into
      // the free space, up to the next box on its row, before it shrinks;
      // a contents entry already spans its row up to the page number
      if (!leader && !rot && seg.lines.length === 1 && (seg.alignment === 'left' || seg.alignment === 'justify')) {
        el.style.fontSize = seg.fontSize * zoom + 'px';
        el.style.whiteSpace = 'nowrap';
        // scrollWidth is rounded: a pixel more, or a text that just fits wraps
        const need = (el.scrollWidth + 1) / zoom;
        el.style.whiteSpace = '';
        const room = roomRight(b, boxes, textRight);
        if (need > b.w + 2 * pad) el.style.width = Math.min(need, room - b.x + pad) * zoom + 'px';
      }
      const fs = fitText(el, seg.fontSize * zoom);
      if (leader && !el.classList.contains('overflow')) fillLeader(el, leader);
      rendered++;
      if (fs < seg.fontSize * zoom * 0.98) shrunk++;
      if (el.classList.contains('overflow')) overflow++;
    });
  }
  return { rendered, shrunk, overflow };
}
