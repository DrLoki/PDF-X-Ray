# Layout & Reading-Flow Pipeline — Technical Reference

The goal of the engine is to turn a PDF into **logical paragraphs**: units of
text that can be translated as a whole even when the typesetter split them
across columns, pages, figures or boxes, and that know exactly where each of
their pieces sits on the page so the translation can be laid back on top.

All the analysis runs in Rust (`src-tauri/src/`), on the whole document at
once, in **PDF points** (pdf.js viewport at scale 1, origin top-left). Zoom
only affects drawing.

```
runs ─► lines ─► XY-Cut blocks ─► roles ─► reading order ─► units ─► stitching ─► logical paragraphs
(extract.js) (lines.rs) (xycut.rs)  (roles.rs)  (order.rs)     (flow.rs)  (flow.rs)    (pipeline.rs)
                                                                                          │
                                         translated text ─► reflow.rs ─► overlay (translate.js)
```

| Module | Responsibility |
|---|---|
| `src/extract.js` | pdf.js extraction: run boxes (rotation-aware), real font names, Tagged-PDF info (MCID, `/Artifact`, structure element + role), CTM-aware vector rectangles and images |
| `model.rs` | Input (`PageInput`, `TextElement`, `AnalysisOptions`) and output (`DocumentResult`, `PageResult`, `LayoutNode`, `LogicalParagraph`, `Segment`, `Join`) |
| `text.rs` | Normalisation (ligatures, soft hyphens), gap-based run joining, de-hyphenation, lexical heuristics (terminal punctuation, page numbers, caption prefixes, bullets, repetition keys) |
| `lines.rs` | Runs → lines, drop caps |
| `xycut.rs` | Recursive XY-Cut over lines with a conservation invariant; bordered boxes and tables |
| `roles.rs` | Block roles (page level + running heads across pages) |
| `order.rs` | Reading order (Breuel topological sort) |
| `flow.rs` | Paragraph split inside blocks, Tagged-PDF units, stitching |
| `reflow.rs` | Distribution of a translated paragraph over its segments |
| `pipeline.rs` | Orchestration, statistics |
| `ocr/` | Pages without a text layer: classification, PaddleOCR engine on `rten`, model download, OCR metrics (see [OCR](#ocr-ocr-srcocrjs)) |
| `comic/` | Comic pages: panels, balloons / narration boxes / free text / sound effects, comic reading order (see [Comics](#comics-comic)) |

---

## 1. Extraction (`src/extract.js`)

**Documents of page images** (`src/imagedoc.js`): CBZ / zip, a folder of
images (the *Cartella* button or a dropped folder), several image files.
They do not go through pdf.js: `ImageDocument` provides the few calls the
app makes on a pdf.js document (`numPages`, `getPage`, `getViewport`,
`render`, no outline or structure tree), and `extractPage` returns the page
input directly (no text, one image covering the page, so the page is
classified as a scan and OCR'd). Nothing is converted: opening reads the
list of pages (for a zip its central directory, read by ranges from the end
of the file, never the whole archive) and the size of each image from its
header; a page is read and decoded only when it is shown or recognised, and
the last four decoded pages are kept. Pages are the image entries in natural
order of their paths ("page2" before "page10"), `__MACOSX` and hidden files
skipped. The longer side of every page is 792 pt (11 in), so the 300 DPI OCR
raster is close to the native resolution of good scans. `<Manga>YesAndRightToLeft</Manga>`
in `ComicInfo.xml` sets the comic reading direction to right-to-left. A new
format only needs a *source* (`{ name, pages: [{ name, blob() }], info }`);
CBR (RAR) has none yet.

* **Boxes.** Each run's four corners are computed from its text matrix and the
  font ascent/descent, then mapped through the viewport: rotated and vertical
  text get a correct axis-aligned box. Font size is `|(c, d)|` of the text
  matrix (not `transform[3]`, which is wrong for rotated text).
* **Fonts.** The real PDF font name (`ABCDEF+Garamond-Bold`) is read from
  `page.commonObjs`; bold/italic flags are appended when the name hides them.
* **Tagged PDF.** `getTextContent({includeMarkedContent: true})` returns
  begin/end marked-content markers; a stack gives each run its innermost MCID
  and whether it is inside `/Artifact`. `page.getStructTree()` is walked to map
  every MCID to its *block-level* structure element (`P`, `H1…H6`, `Caption`,
  `Note`, `LI`, `TD`…). Inside list items, table cells, captions and notes the
  outermost element owns the content, so a list item is one unit.
* **Graphics.** The operator list is replayed with a CTM stack (`save`,
  `restore`, `transform`, form XObjects). pdf.js ≥ 5 encodes paths as
  `constructPath [paintOp, [Float32Array], minMax]` with `DrawOPS`; closed
  axis-aligned quadrilaterals that are stroked or filled become rectangles,
  and so do rounded rectangles (axis-aligned sides joined by corner curves,
  the sides covering ≥ 70 % of the perimeter, no oblique segment);
  `paintImageXObject` & co. become image boxes (the unit square under the CTM).

## 2. Lines (`lines.rs`)

Runs are swept **left → right**. A run joins the line whose right end is
horizontally adjacent (gap ≤ 1 em of the *smaller* of the two fonts, so a
display heading cannot stretch a body line across a gutter) and whose core overlaps it vertically by at
least half the smaller height; otherwise it starts a new line. Consequences:

* column gutters and table gaps always split lines;
* a tall run in one column can never bridge two lines of another column;
* superscripts stay on their line.

Text inside a line is joined by **geometric gap**: a space is inserted only
when the gap exceeds 0.15 em, so words split into several runs (kerning, font
changes) are rebuilt (`tra` + `duzione` → `traduzione`).

**Drop caps**: a 1–2 letter run ≥ 2.5× the body size with smaller text to its
right is merged into the first line it introduces (`T` + `he Cosmere` →
`The Cosmere`); its box is remembered so the indented lines beside it are not
taken for new paragraphs.

**Rotated text**: runs are grouped by reading direction (0°, 90°, 180°,
270°) and swept into lines in their own frame, where the text is horizontal:
text rotated 90° reads top→bottom with its lines from right to left, 270°
bottom→top with lines from left to right. Each line keeps its frame bounds
(`fb`); row grouping and indentation use them, so a rotated caption reads in
order and small-caps runs of a credit join up (`GORDON M` + `C` + `ALPIN`).

**Decorative glyphs**: a font used on the page only for stacked 1–2 character
runs of letters/digits at ≥ body size, at least four times (an ornament column
drawn with a symbol font), is a *glyph font*. Its runs are never drop caps,
never join lines of other fonts, and lines made only of them are flagged
`decor`: XY-Cut leaves them out of the cuts (one separate leaf) and they get
the `decoration` role (not translatable). Bullets (not alphanumeric),
superscripts (smaller than body text) and drop caps (isolated) don't qualify.

## 3. XY-Cut (`xycut.rs`)

Classic recursive XY-Cut, but over *lines*, with three changes:

1. **Conservation invariant.** A cut is a set of split coordinates (gap
   mid-points); every line is assigned by its centre, so nothing can fall
   into a gap. Groups thinner than `min_width` / `min_height` are merged with
   the nearest neighbour instead of being skipped. The old engine silently
   dropped text there (e.g. the centred title and the footer of `page5`).
2. **Per-row column fallback.** When a centred title spans the gutter the
   global X projection has no gap. Rows vote for a consistent split line; the
   lines crossing it are isolated with horizontal cuts first.
3. **Obstacles.** Images and boxes take part in the projections, so a cut
   cannot run "through" a figure.

Thresholds (`AnalysisOptions.strategy`, overridden by `manual`):

| Strategy | `T_x` | `T_y` |
|---|---|---|
| `combined` (default) | max(delta-x valley, 1 em) | leading-relative (below) |
| `delta-x` | valley between word-spacing and gutter peaks of the run-gap histogram | leading-relative (below) |
| `zero-run` | 10 pt | 5 pt |
| `dominant-font` | 1 em | 1 em |

**Leading-relative `T_y`**: 3.5 × the median gap between consecutive lines of
the block, clamped to [max(4 pt, ½ em), 1 em] (1 em when the block has fewer
than 5 line gaps). Section spacing and the space above headings is usually
2–4× the normal line gap but often below 1 em (e.g. 7–9 pt with 9.5 pt type).

`priority` (`Y` rows first, `X` columns first, `max-gap`) decides which
direction is tried first. When the global X gaps only isolate thin groups (a
vertical credit in the margin, a folio) and collapse on partition, the
per-row column vote is tried as well.

**Background images.** An image is decorative artwork, not an obstacle, when
at least 3 lines are printed over it covering ≥ 10 % of its area, when its
edge runs through ≥ 2 lines (text flows around figures, never across them),
or when it bleeds off the page with text on it (an ornamental page edge).
Inside a block, an obstacle with one of the block's own lines printed on it
is ignored as well. Background images are not reading-order separators and
don't make captions.

**Boxes.** Rectangles are cleaned (page frames, rules, duplicates removed);
groups of ≥ 3 touching rectangles become one **table**. A rectangle that
bleeds off the page or whose edge runs through ≥ 2 lines is decoration and is
dropped. Each line goes to the smallest box containing its centre; a box gets
its own sub-tree. A shading behind a single row (highlighted heading, shaded
table row) is not a box: its lines go to the next enclosing box, or to the
body. For the body cuts a box is an obstacle by its *text extent* (the frame's
padding and the ornaments inside it must not narrow a neighbouring gutter).

**Per-row column vote.** When the lines crossing the voted split cannot be
isolated with horizontal cuts and they outnumber the voting rows, the votes
are word spaces of loosely justified lines: no split. When they can be
isolated but that takes more than 2 × votes + 2 cuts, the "column" is a local
feature (OCR drop-cap debris, a short indented run) and isolating would
shatter running text into single lines: no split either.

The most voted split is not always the page's: the inner gaps of a table
standing above a two-column passage can outvote the gutter, and isolating
the lines crossing them would cut the column of running text beside them
between two of its lines (a sentence running on into a lower-case line).
When that happens and those lines outnumber the votes by more than a
quarter, the next voted split is tried. If it holds with only a few more
crossing lines than votes (the table's first column hanging over the
gutter), it cuts anyway (`per-row-side`): a crossing line, or one reaching
into the gutter, goes to the side its row points to — with neighbours on
one side only it begins (or ends) the row and goes to the other side; with
neighbours on both sides it opens a column of its own when a gutter-wide
gap parts it from its left neighbours. Otherwise the first split is used as
before.

**Rotated lines** are kept out of the body cuts and subdivided on their own,
per direction; their blocks get the `figure-text` role (also when a Tagged
PDF marks them as artifacts).

## 4. Roles (`roles.rs`)

Per block, in this order:

1. **Tagged PDF**: ≥ 80 % `/Artifact` → `header` / `footer` / `page-number`;
   structure roles map to `heading`, `caption`, `footnote`, `table`, `figure-text`.
2. **Decorative glyphs** (see Lines) → `decoration`.
3. **Boxes**: `table`, `sidebar` (or `caption` if it starts with "Figure…").
4. **Rotated or vertical text** (credits, margin labels) → `figure-text`.
5. **Margins**: page-number patterns (`12`, `xii`, `Page 3`, `3 / 120`,
   `Pag. 7 di 30`) in the outer 12 % → `page-number`; ≤ 2 rows in the outer
   7 % → `header` / `footer`.
6. **Contents / index**: a block with a dot leader (see Units) is `body`,
   whatever its size or place (a contents page set small under a picture
   is neither caption nor footnotes).
7. **Captions**: caption prefix (`Fig.`, `Figure`, `Tabella`, `Abb.`, `Source:`…)
   and/or adjacency to an image, with smaller or italic type; a single line
   in capitals next to an image is a title, not a caption.
8. **Footnotes**: lower part of the page, type ≤ 90 % of the body size,
   starting with a marker (digit, `*`, `†`, superscript).
9. Otherwise `body` (later split into `heading` / `body` per paragraph).

**Running heads across pages**: blocks in the outer 12 % bands with ≤ 2 rows
whose *repetition key* (lower-case, digits → `#`, roman folios folded) recurs
at the same height within ±4 pages become `header` / `footer` / `page-number`.

## 5. Reading order (`order.rs`)

XY-Cut order depends on which cut is tried first: with rows-first a
horizontal gap between a figure and its caption can make the right column be
read before the left one. The order is therefore recomputed as a
**topological sort of Breuel's relations**:

1. `a` before `b` if they overlap horizontally and `a` is above `b` — a
   block under a quarter of the height of `b` lying within its height is
   beside it, not above (a table cell next to the narrow top of an
   L-shaped column that widens below the table);
2. `a` before `b` if `a` is entirely left of `b` and no block or figure
   lying vertically between them overlaps both.

Ties follow the XY-Cut order. Headers come first; footnotes, figure text,
footers and folios last.

## 6. Units (`flow.rs`)

**Untagged pages.** Each block is split into paragraphs between rows `p`, `c` when:

| Signal | Rule |
|---|---|
| size change | font size differs by > 15 % (> 30 % when `p` does not end a sentence and `c` starts in lower case: OCR text layers size every line by its box) |
| bullet | `c` starts with `•`, `–`, `1.`, `a)`… |
| extra leading | line step > 1.4 × median leading |
| short last line | justified: `p` ends ≥ 2 em before the right edge and ends a sentence or `c` starts upper-case; ragged: `p` ends ≥ 25 % short and ends a sentence |
| indent / hanging indent | `c` indented (or outdented w.r.t. `p`) and `p` ends a sentence |
| weight change | whole-row bold ↔ regular and `p` ends a sentence or is short |
| grid row | `p` or `c` is a row of a grid (see below) |
| label | `c` opens with up to three capitalised words and a colon (`Skills:`, `Damage Bonus:`) and `p` ends a sentence or is short |
| entry with figures | ragged text: `p` ≥ 25 % short, `c` starts with a capital or a digit, both contain digits (`Kick 30%, damage 1D6`) |

**Stat blocks.** A row of a block of running text with at least three cells
≥ 1.5 em apart, next to another such row with two cells starting at the same
places (the characteristics `STR 13  CON 14  SIZ 13 …`; word spaces of
narrow justified lines do not line up from row to row), is a *grid row*: one
item per cell. With the label and entry rules above, a stat block is
translated entry by entry instead of as one paragraph.

A unit of ≤ 3 rows in a larger size (≥ 1.15× body), or entirely bold and not
ending with a full stop, is a `heading`. Bold *run-in* heads ("**Chapter 1.**
This walks you…") stay in their paragraph because a row is bold only when
≥ 95 % of its characters are.

**Tables and lists** (`list_items`). Rows that are not lines of a paragraph
become one unit each (an *item*: translated on its own, never stitched), so
the translation keeps the grid:

- *table*: ≥ 3 rows, at least half split into cells by gaps ≥ 1 em, the
  cells short against the block (median < 45 % of its width: two columns of
  prose are not a table) → one unit per cell, row by row. A cell alone in
  its row under a cell of the same column continues it when it starts in
  lower case (or the cell above ends with a hyphen): wrapped cell text. A
  block of one or two rows (a row cut apart from its table by XY-Cut) is
  split into cells when they are ≥ 2 em apart in every row;
- *contents page / index*: a row with a dot leader near its end
  (≥ 6 dots, `. . . . . . 47`, `......12, 31`, or ending the row when the
  number is a line of its own; an ellipsis, even spaced, has fewer) → one
  unit per row; a row in lower case
  under a row without a leader continues it. This also holds for a block of
  one or two rows (the last entry cut apart with the folio under it);
- *list of short entries* (a table column cut apart, labels): most rows
  end ≥ 25 % before the right edge and without punctuation, the median
  row < 60 % of the longest, and fewer than 30 % of the rows run on (≥ 3
  words, no punctuation, next row in lower case: prose wrapped around a
  picture) → one unit per row, except a full row of words followed by a
  row in lower case (a paragraph after the list).

A paragraph with at most two letters of an alphabet (a cell "é", "ou", a
number) is not translatable: a translator reads the letters as words.

**Tagged pages** (≥ 70 % of the non-artifact text has an MCID): one unit per
structure element in structure order; a `P` that continues in another column
is a single unit with two segments.

**De-hyphenation.** A line-final soft hyphen (U+00AD) is always removed. A
line-final `-` before a lower-case word is removed (`tradu-` + `zione`) —
unless the document uses soft hyphens for discretionary breaks, in which case
`-` is a real compound and is kept (`storm-` + `blasted` → `storm-blasted`).

## 7. Stitching (`flow.rs`)

Units are walked in document order. Body text forms the `main` thread, each
box its own thread; captions, footnotes, headers… never join a thread but do
not break it either (they are recorded as an *interruption*). A heading closes
the main thread. The last unit of a thread is continued by the next unit of
the same thread when:

* the first is the last unit of its block and the second the first of its block;
* the first does not end a sentence (or ends with a hyphen);
* font sizes match within 12 % and the second does not start with a bullet;
* and either the second starts in lower case, or the first ended with a hyphen,
  or (upper-case start) the first has ≥ 2 rows, a full last line, the second is
  not indented and the weights match;
* structure-tagged units are only stitched across pages (inside a page the
  structure tree already decided);
* a lone short line in capitals (one row, not full width) is a title and is
  never continued (OCR pages have no font to tell a heading from the body);
* two one-row units both without final punctuation are labels or cells cut
  apart, not pieces of a sentence; table and list items are never stitched.

Each `Join` records its kind (`column`, `page`, `box`), whether something was
interrupted, and whether a hyphenated word was rebuilt.

## 8. Translation overlay (`reflow.rs`, `src/translate.js`)

A translated paragraph is split over its segments proportionally to the
characters each segment held in the original, cutting at word boundaries and
preferring sentence boundaries within ±12 %. Each piece is drawn in an HTML
box over its segment, with the original leading, weight, style and alignment,
shrinking the font (down to 45 %) until it fits; boxes that still overflow
are outlined in amber. A one-line left-aligned segment (a table cell, an
index entry) first grows to the right into the free space, up to the next
box on its row or the right edge of the page's text (`roomRight`).
A one-line contents entry (`entry ........ 12`, `leaderParts`) keeps its box,
which already spans the row up to the page number: it is fitted with a short
leader, then laid out as in print, the entry at the left, the number at the
right edge and as many dots as fit in between (real characters, so the
snapshot image draws them too).

The font of the boxes follows the original (`genericFamily`: serif, sans or
mono from the font name; the comic face on comic pages) unless the user picks
one (`setTranslationFont`): presets such as Arial Narrow (`font-stretch:
condensed`, with condensed fallbacks) or any installed font by name. A font
is taken as installed when a sample text measures differently from the
generic fallbacks (`fontInstalled`). The snapshot records the font in its
`translation` section.

Each segment also carries its reading direction (`rot`: 0, 90, 180 or 270,
the prevailing direction of its lines). For rotated segments the alignment is
measured in the reading frame (`fb`), where the lines run horizontally.
The translation overlay (and GianoReader) uses `rot` to lay out the
translation box in the text direction (width and height swapped at 90°/270°,
leading measured along x), centred on the original and turned with a CSS
`rotate`: at 90° it reads top to bottom, at 270° bottom to top. Rotated boxes
neither grow to the right nor get a dot leader. The snapshot image measures
such a box upright and draws it turned about its centre.

**Machine translation** (`translate.rs`, command `translate_free`). The free
Google Translate endpoint, as in GianoReader's free mode: GET requests with
the text in the URL, at most 4 500 UTF-8 bytes each; paragraphs travel in
batches joined by blank lines and are split back on them — when the engine
merges lines the batch is re-sent one paragraph at a time; a longer
paragraph is cut after whitespace or punctuation. The requests run in Rust
(from the WebView a rate-limit 429 would look like a CORS error). The app
translates the paragraphs of the page shown, then of every page opened;
translations are cached by language and paragraph text, so a re-analysis
that renumbers the paragraphs keeps them.

**Comic balloons.** On comic pages each segment carries its container
(`balloon`: kind, bounds, `shape`, `fill`). `shape` is the inside of a
balloon or narration box as horizontal rows `[y, x0, x1]` (leftmost and
rightmost pixel of its background on rows about 4 px apart, letters
included); `fill` its background colour. The overlay paints the shape with
that colour (a polygon through the row ends, hiding the original lettering)
and wraps the translation inside it (`fitInShape` in `src/translate.js`): n
lines centred on the original text, each as wide as the shape at its height
(the narrowest of its top, middle and bottom), the fewest lines that hold
every word; the font shrinks by 7 % steps down to 45 % of the lettering.
Balloons are centred, narration boxes left-aligned; the ink is dark or light
against the fill. A translation that does not fit even at 45 %, free text and
sound effects fall back to the rectangle of the segment, painted with the
balloon's fill or else with the page's own background behind the text
(`pageBackground`: the most frequent colour of the lighter half of the
pixels of the rendered page). In the app balloons and these rectangles go
through the same X-ray filter as the page, to blend with it. Every comic role
(`balloon`, `narration`, `comic-text`, `sfx`) is drawn in the comic face
(Comic Sans MS) and weight, the rectangle fallback included, so a page uses
one typeface at different sizes.

## OCR (`ocr/`, `src/ocr.js`)

Pages whose text is only in the pixels (scans, image-only pages) go through
OCR; the recognised lines become ordinary `TextElement`s, so everything from
§2 on is unchanged.

```
extract.js ─► classify_pages ─► (scan) rasterise 300 DPI ─► ocr_page ─► TextElements ─► pipeline
                               (ocr-layer) ask: Tesseract layer as is, or OCR as a scan
                               (text) text layer as is
```

**Classification** (`ocr/classify.rs`). A page is a `scan` when its text layer
has fewer than 40 visible characters and images cover at least half of it
(union of the image boxes, sampled on a 48 × 48 grid, so image strips add
up). A scan whose text layer (≥ 80 % of its visible characters) is in
`GlyphLessFont`, the invisible font Tesseract writes its layer with
(`ocrmypdf` and most scanning software), is an `ocr-layer` page. That layer
is often poor (dot leaders read as letters, a font size per line taken from
its box), so on opening the document in *Automatico* the UI asks once
whether to recognise those pages again with PaddleOCR (they then go through
the OCR like scans) or keep the layer. Other scans that carry a text layer
keep it.
The UI can override per document (*Automatico* / *Strato di testo* / *OCR su
tutte le pagine*) and per page.

**Scheduling** (`src/main.js`). The current page is recognised first and the
document is analysed right away; the other pages go through a background
queue (two pages at a time on machines with ≥ 8 logical cores, one
otherwise; a page in flight is never taken twice): the page being read, the
following pages, then the preceding ones. The queue is re-read after every page, so moving to a page
not recognised yet makes it the next one, and a change of mode adds or
removes pages. The analysis (milliseconds per page) is re-run when a page
near the one being read is done, at least every 20 s, and once more at the
end; the latest result wins. Until then a paragraph running into a page not
recognised yet stays split. A page whose OCR fails is not retried.

**Skew** (`ocr/deskew.rs`). The detector boxes text with axis-aligned
rectangles, so on a scan turned by half a degree a long line drifts into the
next one and its box holds pieces of two lines. Before the OCR the angle
(−4°…4°, 0.2° then 0.02° steps, on a ~1000 px copy) that makes the row
profile of the dark pixels sharpest is measured; when it beats the page as
it is by ≥ 2 % and is ≥ 0.1°, the page is turned back, recognised, and each
box is mapped back by its centre (same size, so a long line does not look
set in a bigger font). Comics and drawings have no dominant direction and
are left alone. `PDFXRAY_NO_DESKEW` turns it off. Raising the contrast of
black-and-white scans (scanner shadows) was tried and gained little: the
lines lost were the skewed ones.

**Parallelism.** The recognition batches of a page run in parallel (rayon),
as do the comic background smoothing and the joined-balloon splitting; the
models (rten) already use several cores. A page at 300 DPI takes ~1.9 s in a
release build (detection + recognition + comics); `tauri dev` compiles the
app with little optimisation and is several times slower.

**Rasterisation** (`src/ocr.js`). pdf.js 6 decodes CCITT fax and JBIG2 images
(black-and-white scans) and JPEG 2000 with WebAssembly modules loaded through
`wasmUrl`: `tools/vendor_pdfjs.mjs` copies them (with the library, its
worker and the CMYK profile in `iccs/`) from `node_modules/pdfjs-dist` into
`src/assets/pdfjs/` on `npm install` and before `tauri dev` / `tauri build`,
so they always match the installed version (the copies are not versioned).
Their URLs are passed to `getDocument`; without them those pages render
blank and the OCR finds nothing. pdf.js renders the page on white at 300 DPI
(at most 5000 px on the longer side); the RGBA pixels go to Rust as a raw IPC
body (`ocr_page`, headers `x-width`, `x-height`, `x-scale` = pixels per point).

**Engine** (`ocr/paddle.rs`, PaddleOCR PP-OCRv5 on `rten`, pure Rust, CPU):

1. *Detection* (`PP-OCRv5_mobile_det`, DBNet): the image is resized to a longer
   side of 1600 px (multiple of 32), normalised with the ImageNet mean/std in
   BGR. The probability map is thresholded at 0.3; each connected region with
   mean probability ≥ 0.6 becomes a box, grown by the DB unclip distance
   (area × 1.5 / perimeter), since the model is trained on shrunk regions.
2. *Recognition* (`latin_PP-OCRv5_mobile_rec`, CTC, 836 characters including
   accented Latin letters): each box is cropped from the full-resolution image,
   resized to height 48, normalised to [−1, 1], batched by aspect ratio and
   decoded greedily (blank 0, dictionary, space). Boxes 1.5 × taller than wide
   are also read rotated by ±90°; the most confident reading wins and sets
   `rot` (vertical credits). Lines below 0.5 confidence are dropped.
3. *Word boxes* come from the CTC time steps of each character.

**To text runs** (`ocr::to_text_elements`). Box heights depend on the letters
of a line (no ascenders → lower box), which the paragraph heuristics would
read as size and leading changes. Lines are grouped around the modes of their
thickness (±20 %, weighted by characters) and every line gets its group's
median thickness, centred on the line; the font size is thickness / 1.3
(calibrated on the text layer of digital pages). A line is split into several
runs where two words are farther apart than the line height, so a box that
crosses a gutter does not glue two columns.

*Contents pages* (`join_contents_rows`). The detector boxes the entry, the
page number and some of the leader dots apart (`Timeline (box)` · `. .` ·
`.14`), often with a wide gap, so the layout would set the numbers apart as
a column of their own. On a page with ≥ 3 rows whose number keeps a piece
of its leader (`.107`, `…. 22`, or entry, leader and number recognised as
one line), each page number (digits, ranges, lists, small roman numerals)
is joined to the nearest entry at its left on the same row, with a regular
leader (`Timeline (box) .......... 14`) in place of what was recognised of
it; leader fragments and specks in between are dropped. A number is not
joined across another column (a running footer and the folio). Other pages
are left alone.

Runs carry `source: "ocr"` and
`conf`; the **Words** overlay shows them in violet, orange below 0.8.

**Models** (`ocr/models.rs`). Not in the installer: on first use the app
shows the files (12.3 MB), their source and the destination folder, and
downloads them only after confirmation (`ocr_download_models`, progress
events). Mirrors: the project's GitHub release `models-v1`, then the official
PaddlePaddle repositories on Hugging Face. Every file is checked against its
SHA-256 before it is renamed into place. Recognition never uses the network.
`$PDFXRAY_MODEL_DIR` overrides the folder (development, tests; a
`<set id>` subfolder is used when present).

**Languages** (model sets, one folder each, detection shared):

| UI choice | set (`engine`) | recognition model |
|---|---|---|
| Latin alphabet | `paddleocr-v5-latin` | `latin_PP-OCRv5_mobile_rec` (836 characters) |
| Japanese, Chinese (simplified and traditional) | `paddleocr-v5-cjk` | `PP-OCRv5_mobile_rec` (18 383 characters, English too) |
| Korean | `paddleocr-v5-korean` | `korean_PP-OCRv5_mobile_rec` (English too) |

"Lingua OCR" in the engine panel picks the set (`x-lang` header of
`ocr_page`, `lang` of `ocr_models_status` / `ocr_download_models`; `zh` is an
alias of `ja`). *Automatica* reads the language from ComicInfo.xml
`LanguageISO` or the PDF `Language`, otherwise from the script of the title
or the file name (kana → Japanese, hangul → Korean, only han → Chinese),
Latin when nothing says otherwise. Japanese also sets the comic reading
direction to right-to-left; changing language re-runs the OCR of the pages
read with another set. *Automatica* treats a title of han characters only
(e.g. `第007話`) as Japanese unless it holds simplified-only characters
(话, 说, 这…): the model is the same, only the reading direction changes.

With the CJK set:

- *Furigana* is removed: the thin ink band right of a column (above a
  line) is blanked in the crop, and ruby detected as a line of its own (a
  thin column overlapping the right edge of a thicker one) is dropped.
- A *squarish box* (not tall enough to be a column) read whole with
  confidence < 0.8 is read again split at its empty columns (as vertical
  columns) and at its empty rows (as lines), and the reading with the best
  mean confidence (≥ 0.8) wins (`read_split`): the detector boxes a 2×2
  caption (最后 / 做了) as one square. In the ink profiles, steps with
  ≤ 12 % of the peak ink (speed lines, screentone) or inked across ≥ 85 %
  (a frame) are empty, and spans much narrower than the widest are dropped.
- *Vertical columns* are also read as **upright cells**
  (`paddle::upright_cells`): the column's main band is cut into glyph cells
  at its empty rows (pieces of one glyph merged up to ~1 glyph height, rows
  dark across the whole crop skipped as panel borders), and the cells are
  pasted side by side, upright, into a horizontal line. The model reads
  horizontal Japanese much better than a column turned on its side: small
  kana (っ ゃ ょ), dense kanji and the last glyphs of a column were lost in
  the rotated reading. Vertical-only forms are turned to their horizontal
  form (﹁﹂ → 「」, ︙ → …, a straight stroke ー / ―); a turned stroke read
  as 一 becomes ー after kana and ― elsewhere. This reading wins unless it is
  more than 0.15 less confident than the rotated one.
- CJK text is joined without spaces (`text::join_words`); hangul keeps its
  spaces. In comics one kanji / kana / hangul counts as two letters
  (`text::text_weight`), so a balloon holding just "死…!?" is kept.
- *Merged balloons*: inside a container the text runs are first split into
  groups that touch (`comic::layout::text_groups`), and lines are built per
  group; `lines::group_rows` does the same for rotated lines, so two
  balloons one above the other read block after block instead of a column
  of each being glued into one line.

**Measuring the OCR**. OCR snapshots store the exact image given to the
engine and a reference transcription; `cli_analyze --eval-ocr` re-runs the
current engine and reports CER / WER (`ocr/metrics.rs`: lines paired by edit
distance regardless of order, typography normalised). See below and
[`cli-analyze.md`](cli-analyze.md#ocr---ocr---eval-ocr).

Measured on a 300 DPI rendering of a two-column RPG page (the text layer as
reference): CER 0.15 %, WER 1.1 %, 3.8 s per page in a release build
(detection 0.5 s, recognition 3.2 s); the layout from the OCR runs matches the
one from the text layer (same paragraphs, body size 9 pt).

## Comics (`comic/`)

Comic pages are scans (OCR) whose text lives in containers drawn on the
artwork. The detection runs on the same raster as the OCR, right after it
(`ocr_page`, about 0.3–0.5 s at 300 DPI), and returns a `ComicLayout` (panels
and containers, PDF points) that the frontend stores in `PageInput.comic`.
With a `comic` layout the pipeline skips XY-Cut and roles for that page
(`comic/layout.rs`): one leaf per container, one translation unit each, never
stitched.

**Panels** (`comic/panels.rs`, on a ~1000 px work grid):

1. background = median colour of the page border (white or yellowed paper);
2. recursive XY-cut: a row/column is a gutter when ≥ 88 % of it is background
   (a foot, a balloon or a title may cross it); a run of such rows is a cut if
   part of it is connected to the page border, or if it is thin (≤ 3.5 % of
   the page: pages framed as a whole) — a white sky inside a framed panel is
   neither. Rows first (tiers), then columns;
3. a cell that cannot be cut (round panels overlapping their neighbours,
   gutters that stop half way) is split into the regions of artwork separated
   by background, when there are several large ones;
4. cells smaller than 8 % × 5 % of the page are dropped.

**Containers** (`comic/balloons.rs`, full resolution, slightly blurred so
halftone dots do not stop a fill):

1. OCR lines are grouped into text blocks (stacked, small leading, similar
   height); boxes overlapping by ≥ 50 % of the smaller one with letters
   within 1.7× are one block too (slanted lettering, whose boxes overlap);
2. for each line, the background behind its letters (most frequent colour of
   the lighter half of the line box) is flood-filled from the line; the
   fill may cross the boxes of the block's lines on the same background
   (tight leading leaves no path between lines);
3. the fill *leaks* when it reaches the page edge, covers ≥ 60 % of its panel
   (the panel background: unless it fills ≥ 75 % of a panel where the padded
   text box takes ≥ 20 %, a light caption box on a dark page found as a
   panel of its own), or is more than 4× the padded text box (a
   spotlight, a wall): the line is free text. Otherwise it is a container —
   a **narration** box when the region fills ≥ 88 % of its box, a **balloon**
   otherwise;
4. lines whose fills cover the same region, or touch within one block on the
   same background, or lie inside another container (bold words whose
   background reads as ink), or belong to one block and nest in each other
   without touching (lettering with a light halo: one column's fill follows
   its halo, the other's reaches the box around them), or belong to one
   block and overlap on the same background while neither is more than
   1.5× the text box (columns each with its own halo) are one container.
   Two containers of different blocks sharing their area whose letters
   differ by more than 1.7× (`LETTER_RATIO`; letter size = line thickness,
   at most 1.6× the length per character, so two lines boxed as one do not
   count as big) are a balloon and lettering on the artwork around it (a
   title whose halo reaches the balloon): the bigger lettering becomes free
   text, provided the smaller letters are dialogue (≥ 75 % of the page's
   median letter size, ≥ 3 CJK characters or 6 letters), not furigana;
5. **joined balloons** (two balloons drawn so that their insides meet,
   common in manga) are split at the neck: in the container (letters
   filled) each line climbs the distance to the outline up to a peak; two
   peaks are one balloon when a path between them stays above 75 % of the
   lower peak (`NECK_RATIO`). A single balloon, even an irregular one, keeps
   a ridge near its peak between any two lines (~1.0), joined balloons
   narrow to ~0.55–0.6. The core of each balloon (above its neck level)
   then grows over the inside, so the cut falls at the neck. A part
   without text behind such a neck (the fill leaking through a gap in the
   outline into the white of a figure) is dropped from the container when
   its peak is ≥ 25 % of the text's lowest peak (`FOREIGN_MIN`; smaller
   bulges, such as a tail, stay). A container no bigger than its text plus
   half a line on each side (a halo hugging the letters) is neither split
   nor trimmed;
6. free text is grouped into blocks; blocks with letters ≥ 1.9× the dialogue
   are **sfx**, the others **comic-text**; text with fewer than two letters
   or digits is dropped (artwork read as text).

**Comic page or not** (automatic mode): balloons hold at least half of the
lines (≥ 2 balloons), or ≥ 2 panels covering 40 % of the page with at least one
balloon, or ≥ 2 such panels with ≥ 2 containers holding ≥ 75 % of the
lines (a page told by captions only). A prose page has no panels (the white leading cuts its lines apart)
and its fills leak into the margins.

**Reading order** (`comic/order.rs`, in the pipeline, so *Lettura fumetti*
re-orders without a new detection): panels by recursive cuts on their boxes —
tiers top to bottom, then columns left to right (right to left with
`rtl`); containers outside every panel take part as their own slots. Inside
a panel: the topmost container, unless a container on the reading side
starts above its middle ("top-left first").

**Layout tree**: root (`containerKind: "comic"`) → panels (`panel`) →
balloons / narration boxes (`balloon` / `narration`, bordered) → leaf; free
text and sound effects are leaves of the panel. Leaf roles: `balloon`,
`narration`, `comic-text`, `sfx` (all translatable). Text runs are split by
container before lines are built (a run belongs to the container that covers
most of it, the smallest when two cover it alike), so balloons side by side never share a
line. The segments of a comic page carry their container (with the shape of
balloons and narration boxes, see [Translation overlay](#8-translation-overlay-reflowrs-srctranslatejs)).

OCR boxes of comic lettering are taller than the line pitch: the runs are
thinned to 1.6× the distance to the neighbouring line, so consecutive lines
are not read as one row (prose is unaffected: its pitch is larger).

Measured on seven public-domain golden-age pages (Wikimedia Commons, ~140 DPI
scans): grid layouts give the right panels and order; diagonal gutters and
panels overlapping in a round frame give a single panel (the containers are
still read top-left first). Detection takes 30–80 ms per page at that size.

## Tuning with snapshots

Automatic thresholds are heuristics; the way to improve them is to collect
pages where manual settings do better and measure.

1. In the app, find settings that segment a page correctly (manual sliders or
   another strategy/priority), then press **📸 Snapshot** and describe the
   problem in the note. The JSON (plus a PNG of the view and, when the page
   is translated, a PNG with the translation over the page) is written to
   `Documents/PDF-X-Ray/snapshots`.
2. The snapshot contains the page input (with ±1 neighbour pages), the
   options, the results of the stored settings, of automatic thresholds with
   the same strategy/priority and of the default automatic settings — each
   with the full tree and its **diagnostics** (`diag` on every node:
   thresholds, largest gaps, plans tried, decision) — and the translation.
   Snapshots saved before version 2 also carry a verdict and a reference
   segmentation.
3. `cli_analyze --eval <folder>` scores every snapshot (pairwise F1 over
   lines against the reference) so a heuristic change can be measured on all
   annotated pages at once.
4. Copy representative snapshots to `src-tauri/tests/snapshots/`; adding
   `"minAutoScore": 0.95` to one turns it into a regression test
   (`tests/snapshots.rs`).
5. On OCR pages the dialog also asks for the **reference text**: correct the
   recognised lines in the text box, confirm them as correct, or (for a
   digital page forced to OCR from *Questa pagina*) use the PDF text layer —
   a free reference that makes any digital PDF a test set for the OCR. The
   image given to the OCR is saved as `<snapshot>_ocr.png`;
   `cli_analyze --eval-ocr` scores it, and `"maxOcrCer"` in the `ocr` section
   locks a page against regressions (copy the PNG along with the JSON).
6. On comic pages the reference blocks are the containers in their reading
   order. `cli_analyze --eval-comic` re-runs the panel/container detection on
   the saved image with the saved OCR lines (OCR changes do not interfere) and
   reports grouping F1 and order agreement for the stored and the current
   detection; `"minAutoScore"` locks the grouping.

## Tests

```powershell
cargo test --manifest-path src-tauri/Cargo.toml   # or: npm test
```

* unit tests in each module (joining, de-hyphenation, page numbers, captions,
  drop caps, reading order, reflow);
* `src-tauri/tests/pipeline.rs`: conservation on the fixtures for every
  strategy × priority, drop cap / title / footer on `page5`, run-in heads,
  hanging indent and hyphen policy on `page6`, a synthetic two-page document
  (column + page stitching, caption interruption, running heads, folios) and a
  Tagged-PDF page (structure order, artifacts, captions).

## Known limits

* Lists of "Label: value" lines without punctuation (credits pages) are kept
  as large units.
* Hard-hyphen removal without soft hyphens in the document is heuristic
  (no dictionary): a real compound split at a line end loses its hyphen.
* Tables are detected only from ruled grids; borderless tables are segmented
  as text blocks.
* Text drawn as vector outlines (no text layer, no image) is not detected as
  needing OCR: force OCR on those pages from the interface.
* OCR: Latin script, Japanese, Chinese and Korean only (no Cyrillic, Greek,
  Arabic…); no reading of text on curved baselines; a large
  drop cap is often not detected (the first letter of the paragraph is lost);
  font weight and style are not recognised (OCR runs are never bold/italic).
* OCR takes a few seconds per page (CPU, at most two pages at a time): a long scanned book
  is readable from the start, but complete only after several minutes; the
  results are not kept between sessions.
* Comics: diagonal gutters and overlapping panels are not separated (one
  panel); balloons with open outlines or touching artwork of the same colour
  become free text; light text on dark boxes is not handled; the reading
  direction is a document setting (set to right-to-left automatically only
  when the document is detected as Japanese); titles drawn
  as lettering are read as sound effects or balloons (and their artwork is
  painted over by the translation overlay); the translation font is a system
  comic face (Comic Sans MS), not the original lettering.
