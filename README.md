# 🩻 PDF X-Ray - Structure & Layout Analyzer

![Tauri](https://img.shields.io/badge/Tauri-2.0-FFC131?logo=tauri&logoColor=white)
![Vite](https://img.shields.io/badge/Vite-6.0-646CFF?logo=vite&logoColor=white)
![JavaScript](https://img.shields.io/badge/JavaScript-Vanilla-F7DF1E?logo=javascript&logoColor=black)

An advanced desktop application built on **Tauri v2** and **Vanilla Web Technologies** designed to parse PDF documents, extract hierarchical bookmarks, inspect logical structure tags (Tagged PDF), and perform real-time **Recursive XY-CUT** layout decomposition. Scanned pages and comics are read with an offline OCR, and the logical paragraphs can be translated over the original page.

**Current version: 0.3.0** — see [`RELEASE.md`](RELEASE.md) for what is new.

The app's interface is in Italian: buttons and settings are quoted below by their Italian label, with the English meaning in brackets.

---

## 🚀 Key Features

1. **PDF, CBZ and page images**: besides PDFs, the app opens comic book archives (`.cbz` / `.zip`), folders of page images (*Cartella* (folder), or drop the folder) and one or more image files. Image documents bypass pdf.js: pages are read and decoded only when shown or recognised, then OCR'd and laid out as comics; `ComicInfo.xml` declaring a right-to-left manga sets the reading direction.

2. **Document Navigation & Bookmarks (Outline)**:
   - Extracts document bookmarks hierarchically.
   - Provides an interactive, collapsible sidebar.
   - Clicking an item jumps instantly to the respective page.

3. **Tagged PDF logical Structure Viewer**:
   - Queries the PDF's `StructTree` logical node tree.
   - Tells you immediately if the PDF is tagged or untagged via a status badge.
   - Visualizes document tags (like `<Document>`, `<Section>`, `<H1>`, `<P>`, `<Table>`) with role-based semantic colors.

4. **Layout Analysis (Rust engine)**:
   - Text runs are rebuilt into lines (gap-aware word joining, drop caps), then segmented with a **recursive XY-Cut** that never loses text (conservation invariant, centred titles across gutters, figures and boxes as obstacles).
   - Parameters: automatic thresholds (4 strategies) or manual **Row Gap ($T_y$)**, **Column Gap ($T_x$)**, **Min Block Width/Height** in points, plus **Priority** (rows first, columns first, largest gap).
   - Bordered boxes and ruled tables are detected from the vector graphics (CTM-aware, pdf.js 6 path format).
   - Live overlays: text runs, blocks coloured by role, projection histograms and gaps.

5. **Roles & Reading Flow**:
   - Every block gets a role: `body`, `heading`, `header`, `footer`, `page-number`, `caption`, `footnote`, `sidebar`, `table`, `figure-text`, `decoration` (ornamental glyphs, not translated). Running heads and folios are confirmed by their repetition across pages.
   - Reading order is a topological sort (Breuel) that is robust to figures and full-width elements; Tagged PDFs use their structure tree and `/Artifact` marks.
   - Blocks are split into paragraphs (leading, indents, hanging indents, short last lines, bullets, size/weight changes) and paragraphs interrupted by **column, page, box or figure breaks are stitched** back together, with de-hyphenation.
   - The **Paragrafi** (paragraphs) tab lists the logical paragraphs; the **Flow** overlay shows reading-order badges and continuation arrows (`↪ p.N` / `↩ p.N`).

6. **Translation Overlay**:
   - Each logical paragraph is a translation unit (export: *Unità di traduzione · JSON* (translation units); import the same file with the `translation` fields filled, or `{ "par12": "…" }`).
   - **Traduci** (translate) translates with Google Translate in the free mode of GianoReader (same endpoint, limits and batching; the paragraph text is sent to Google, the request runs in the Rust backend): first the current page, then every page you open. Pick the target language next to the button. Translations are kept by paragraph text, so they survive the re-analyses of the background OCR.
   - The translated text is re-distributed over the original pieces of the paragraph (proportional to their length, cut at sentence/word boundaries) and fitted into each box. **Pseudo** generates a +30 % pseudo-translation to test the layout without a translation engine.
   - The font of the translation follows the original (serif / sans / mono, a comic face on comics), or the one picked next to the language: a narrow face such as **Arial Narrow** fits longer translations without shrinking them; *Altro carattere…* (other font) takes the name of any installed font (fonts that are not installed are marked and replaced by a fallback). The choice is remembered and saved in the snapshots. Contents entries keep the page number at the right edge, the dots filling the space in between. Rotated text (vertical captions, margin credits) is translated in its own direction, the box turned like the original.

7. **OCR for scanned pages**:
   - Pages without a text layer (scans, image-only pages) are detected automatically and recognised with **PaddleOCR PP-OCRv5** running in Rust on `rten`, entirely offline. The recognised lines feed the same layout pipeline as a text layer. Scans that already carry a Tesseract text layer (often poor) are detected too: the app asks whether to recognise them again with PaddleOCR or keep the layer.
   - **Lingua OCR** (OCR language): Latin script (accents included), Japanese (vertical columns, furigana removed), Chinese (simplified and traditional) or Korean. *Automatica* (automatic) takes it from ComicInfo.xml, the PDF metadata or the script of the title / file name; Japanese also sets right-to-left reading. Each language downloads its model once, after confirmation.
   - Override per document or per page (*Automatico* (automatic) / *Strato di testo* (text layer) / *OCR*); uncertain words are highlighted in the **Words** overlay. The current page is recognised first and can be read at once; the rest of the document is recognised in the background, following the page you are reading.
   - The models (about 13 MB for Latin, 21 MB for Japanese / Chinese, 18 MB for Korean) are downloaded once per language, on first use and only after confirmation, then verified by SHA-256.
   - OCR snapshots save the image given to the engine and a reference transcription; `cli_analyze --eval-ocr` measures CER / WER of the current engine on them.
   - **Comics**: on scanned comic pages the panels and the text containers (speech balloons, narration boxes, free text, sound effects) are detected on the page image; each container becomes one translation unit, in comic reading order (left to right, or right to left for manga-style books). Detected automatically, or forced per document / page (*Fumetto*, comic); `cli_analyze --eval-comic` scores comic snapshots.
   - The translation of a balloon replaces its lettering: the inside of the balloon is painted with its colour and the text is wrapped inside the balloon shape, shrinking when needed. The shape and colour of each balloon are exported with the segments (document JSON) for GianoReader.

8. **Bi-directional Synced Interlock & Inspector**:
   - Hovering/clicking a block on the canvas highlights it in the layout DOM tree and vice versa; the inspector shows role, reading order, font, alignment, the block text and the logical paragraphs it belongs to (full stitched text and translation).

9. **Snapshots for heuristic tuning**:
   - **📸 Snapshot** saves the page data, the settings, the results with the current and with the automatic thresholds (including per-node diagnostics: thresholds, largest gaps, decisions), the translation of the page, a note and two PNGs (the view with the blocks, and the page with the translation over it) to `Documents/PDF-X-Ray/snapshots`.
   - `cli_analyze --eval <folder>` scores the automatic settings against the validated segmentations, so heuristic changes can be measured across all annotated pages.

10. **Export**:
   - Page layout tree as **JSON**, **XML** or **HTML**; whole document result as JSON; logical paragraphs as text; translation units as JSON.

---

## 📐 How the Pipeline Works

```
runs ─► lines ─► XY-Cut blocks ─► roles ─► reading order ─► paragraphs ─► stitching ─► translation units
```

1. **Extraction** (`src/extract.js`, pdf.js): run boxes in PDF points (rotation-aware), real font names, Tagged-PDF marked content and structure roles, vector rectangles and images.
2. **Lines** (`lines.rs`): runs swept left→right into lines; wide gaps split columns; drop caps merged.
3. **XY-Cut** (`xycut.rs`): recursive cuts over lines, every line assigned to exactly one leaf.
4. **Roles** (`roles.rs`): tags/artifacts, margins, page-number and caption patterns, image adjacency, footnote markers, repetition across pages.
5. **Reading order** (`order.rs`): Breuel topological order, XY-Cut order as tie-break.
6. **Paragraphs & stitching** (`flow.rs`): paragraph split inside blocks, continuation across blocks/pages, de-hyphenation.
7. **Re-flow** (`reflow.rs`): translated text distributed over the paragraph's segments.

Scanned pages first go through the OCR (`ocr/`): classification, 300 DPI rasterisation with pdf.js, PaddleOCR detection + recognition, recognised lines → text runs. Comic pages (`comic/`) are then laid out from their panels and balloons instead of XY-Cut.

Full details: [`docs/layout-pipeline.md`](docs/layout-pipeline.md).

---

## 🛠️ Installation & Getting Started

### Prerequisites
- [Node.js](https://nodejs.org/) (v22.13.0 or higher recommended)
- [Rust & Cargo](https://www.rust-lang.org/) (for compiling the Tauri desktop wrapper)

### Setup Instructions
1. Clone or open the repository folder.
2. Install Node dependencies:
   ```powershell
   npm.cmd install
   ```
   This also copies pdf.js (library, worker, WebAssembly image decoders) from `node_modules/pdfjs-dist` into `src/assets/pdfjs/` (`tools/vendor_pdfjs.mjs`; it runs again before `tauri dev` / `tauri build`, and with `npm run vendor:pdfjs`).

---

## 💻 Development & Build Workflows

### Run in Desktop Development Mode
Start the application in interactive development mode. This compiles the Rust backend, opens the desktop window, and hooks live reloads:
```powershell
npm.cmd run tauri dev
```

### Production Build
Compile the application into an optimized, self-contained standalone desktop executable (`.exe` for Windows) and its installers (MSI / NSIS):
```powershell
npm.cmd run tauri build
```
The executable is written to `src-tauri/target/release/` and the installers to `src-tauri/target/release/bundle/`. The OCR models are not bundled: they are downloaded on first use.

---

## 🔧 Developer Tools

The `tools/` directory and the Rust `src-tauri/src/bin/` directory contain helper utilities for offline development and debugging of the layout pipeline without launching the full desktop app.

### `tools/extract_page.js` — PDF Extractor (Node.js)

Uses the **same extractor as the desktop app** (`src/extract.js`, pdf.js 6), so the output is identical to what the app analyses, Tagged-PDF information and graphics included.

```powershell
node tools/extract_page.js "C:/path/to/document.pdf" 6      > page6.json   # one page
node tools/extract_page.js "C:/path/to/document.pdf" all    > doc.json     # whole document
node tools/extract_page.js "C:/path/to/document.pdf" 10-14  > range.json   # page range
```

### `tools/extract_page_py.py` — Legacy Page Extractor (Python)

PyMuPDF-based extractor kept for the existing fixtures (no tags, no graphics). `pip install pymupdf`.

```powershell
python tools/extract_page_py.py "C:/path/to/document.pdf" <pageNum> > page.json
```

---

### `src-tauri/examples/cli_analyze.rs` — Headless Analyzer (Rust)

Runs the same pipeline as the app on a page or a whole document.

```powershell
cd src-tauri
cargo build --example cli_analyze

# logical paragraphs in reading order, with roles and joins
target/debug/examples/cli_analyze --text ../doc.json

# full JSON result, columns first
target/debug/examples/cli_analyze --priority X ../doc.json > result.json
```

See [`docs/cli-analyze.md`](docs/cli-analyze.md) for flags and the input/output schema.

---

### Tests

```powershell
npm test        # = cargo test --manifest-path src-tauri/Cargo.toml
```

Regression fixtures live in `src-tauri/tests/fixtures/`; `src-tauri/tests/pipeline.rs` checks text conservation for every strategy/priority, drop caps, run-in heads, hanging indents, hyphenation, stitching across columns and pages, running heads and the Tagged-PDF path.

---

### `tools/generate_xray_icons.py` — App Icon Generator (Python)

Generates the full set of application icons (`32x32.png`, `128x128.png`, `256x256.png`, `512x512.png`, `icon.png`, `icon.ico`, `icon.icns`) from scratch using procedural drawing. Run this to regenerate all icons after a visual style change.

**Requirements:** `pip install pillow`

```powershell
# Run from the repository root
python tools/generate_xray_icons.py
```

Output files are written directly to `src-tauri/icons/`.

---

### `tools/regenerate_xray_icons.py` — Icon Resizer (Python)

Lightweight utility that derives the `128x128@2x.png` and `32x32.png` variants by downscaling the existing `256x256.png` with Lanczos resampling. Use this instead of `generate_xray_icons.py` when you only want to refresh the derivative sizes without redrawing the base artwork.

**Requirements:** `pip install pillow`

```powershell
# Run from the repository root
python tools/regenerate_xray_icons.py
```

---

## ⚖️ License
This project is licensed under a custom license. See the [LICENSE](LICENSE) file for details.
