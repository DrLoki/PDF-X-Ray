# Release Notes — v0.3.0

## Overview

This release takes the analysis beyond PDFs with a text layer. Scanned pages are recognised with an **offline OCR** (PaddleOCR PP-OCRv5, in Rust) for Latin script, Japanese, Chinese and Korean. **Comics and manga** are split into panels and balloons and read in their own order. Besides PDFs, the app now opens **CBZ** archives, image folders and single images.

Translation is now complete: the **Traduci** (Translate) button uses Google Translate in GianoReader's free mode. On comics the translation replaces the lettering inside the balloon shape, and the font of the translation can be chosen, for example Arial Narrow for long texts.

The layout engine now recognises tables, lists, contents pages with dot leaders, rotated text, ornamental glyphs and decorative background images.

The app's interface is in Italian: buttons and settings are quoted below by their Italian label, with the English meaning in brackets the first time.

---

## New Features and Improvements

### 1. OCR for scanned pages
- Pages without a text layer (scans, image-only pages) are detected automatically, from the characters on the page and the share covered by images. The choice can be forced per document or per page: *Automatico* (automatic), *Strato di testo* (text layer) or *OCR*.
- Recognition uses **PaddleOCR PP-OCRv5** (*mobile* detection plus a per-language recognition model) on `rten`, in pure Rust, on the CPU and offline. The recognised lines become text runs and go through the same layout pipeline as a text layer.
- **Languages**: Latin script (accents included), Japanese (vertical columns, furigana removed), Simplified and Traditional Chinese, Korean. In *Automatica* (automatic) mode the language is taken from `ComicInfo.xml`, the PDF metadata or the script of the title or file name. Japanese also sets right-to-left reading.
- **Models**: each language downloads its models once, on first use and after confirmation (about 13 MB for Latin, 21 MB for Japanese and Chinese, 18 MB for Korean). They are downloaded from the GitHub release `models-v1`, with Hugging Face as a fallback, and verified by SHA-256.
- **Deskew**: pages skewed between −4° and 4° are straightened before recognition.
- **Background queue**: the current page is recognised first and can be read at once. The rest of the document follows the page being read; on CPUs with 8 cores or more, two pages are recognised at a time.
- **Tesseract layers**: scans that already carry a Tesseract text layer (often poor) are detected; the app asks whether to recognise them again with PaddleOCR or keep the existing layer.
- Uncertain words are highlighted in the **Words** overlay.
- **Recognised contents pages**: on contents pages, a title, its leader dots and its page number recognised as separate pieces are joined into one entry (`Title .......... 14`).
- Black-and-white CCITT/JBIG2 pages and JPEG 2000 images are now displayed: pdf.js 6's WebAssembly decoders ship with the app. Before, these pages rendered blank and the OCR found nothing.

### 2. Comics and manga
- On comic pages the **panels** and the **text containers** are detected: speech balloons, narration boxes, free text, sound effects. Each container is one translation unit.
- Comic reading order: panels in tiers, then columns, left to right or right to left (*Lettura fumetti*, comic reading), and containers from the top left.
- Detection is automatic, and can be forced per document or per page (*Fumetto*, comic).
- The inner shape and background colour of each balloon are exported with the segments (document JSON) for GianoReader.

### 3. Image documents
- Besides PDFs, the app opens **`.cbz` / `.zip`** archives, **image folders** (the *Cartella* (folder) button, or drop the folder) and one or more image files.
- Pages are read and decoded only when needed, then recognised and laid out as comics. A `ComicInfo.xml` declaring a right-to-left manga sets the reading direction.

### 4. Translation
- **Traduci** translates with Google Translate in GianoReader's free mode, with the same endpoint, limits and request batching. The request runs in the Rust backend and the paragraph text is sent to Google. The current page is translated first, then every page you open. The target language is chosen next to the button.
- Translations are keyed by paragraph text, so they survive the re-analyses of the background OCR.
- **Balloons**: the translation replaces the lettering. The inside of the balloon is painted with its colour and the text wraps inside the shape, shrinking when needed. Narration is left-aligned; free text and sound effects keep their rectangle.
- **Translation font**: by default it follows the original (serif, sans or mono; the comic face on comics). Presets such as **Arial Narrow** fit long translations without shrinking them, and *Altro carattere…* (other font) takes any installed font. Fonts that are not installed are flagged and replaced by a fallback. The choice is remembered and saved in the snapshots.
- **One-line boxes**: a table cell or a one-line entry grows to the right into the free space, up to the next block, before its text shrinks.
- **Contents pages**: in entries with dot leaders the page number stays at the right edge and the dots fill the space in between, as in print.
- **Rotated text**: vertical captions and margin credits are translated in their own direction. The box is laid out in the reading direction and turned like the original.
- The translated text sits on the page's own background, with the same X-ray filter.

### 5. Layout engine
- **Tables and lists**: cells, list items and contents entries are separate units and are never stitched across rows. A table that spans the columns is no longer taken for a gutter.
- **Contents and index pages**: blocks with dot leaders (`. . . . 47`, `....12, 31`) are body text, not captions or footnotes. Every row with a leader is an entry, also in one- and two-row blocks.
- **Rotated text** (90°, 180°, 270°): lines are rebuilt in their own reading frame, so vertical captions and credits read in the right order. Every segment carries its reading direction (`rot`).
- **`decoration` role**: ornamental glyphs (symbol fonts, stacked runs of 1–2 characters) are recognised and not translated.
- **Background images**: artwork that text flows around, or that bleeds off the page, is decoration and not an obstacle for the cuts.
- **Boxes**: rounded rectangles are recognised too. Rectangles that bleed off the page or whose edges run through the text are dropped.
- Large headings no longer stretch across the gutter. A lone short line in capitals becomes a heading.

### 6. Interface
- The window now has four columns: document, page, **Layout Engine** in its own column, and the DOM tree. The columns resize independently.
- New controls: *Testo del documento* (document text) and *Questa pagina* (this page), each choosing text layer, OCR or comic; *Lingua OCR* (OCR language); *Lettura fumetti*; translation language and font.
- OCR progress bar with the pages still queued and the estimated time.

### 7. Snapshots and tools
- Snapshots (version 2) hold only a note, with no verdict or reference. They also save the page's translation and two PNGs: the view with the blocks, and the page with the translation over it.
- OCR snapshots save the image given to the engine and a reference transcription; `cli_analyze --eval-ocr` measures CER and WER.
- Comic snapshots are scored with `cli_analyze --eval-comic`, which measures grouping (F1) and order agreement.
- New `cli_analyze` options:

| Option | Effect |
|---|---|
| `--ocr IMAGE` | recognise an image and print the lines |
| `--ref FILE` | with `--ocr`: compare with a transcription and print CER / WER |
| `--dpi N` | with `--ocr`: feed the lines to the layout pipeline |
| `--comic` / `--rtl` | with `--ocr`: lay the page out as a comic |
| `--eval-ocr` | score the OCR snapshots |
| `--eval-comic` | score the comic snapshots |

- `tools/vendor_pdfjs.mjs` copies pdf.js (library, worker, WebAssembly decoders, CMYK profile) from `node_modules` into `src/assets/pdfjs/` on every `npm install` and before `tauri dev` / `tauri build`. The copies are no longer versioned.

---

## Breaking Changes

- **Data model**: segments gain `rot` (reading direction) and, on comic pages, `balloon` (kind, bounds, shape, colour). Units gain `item` for table cells and list entries.
- **Snapshot format**: version 2 replaces the verdict and reference with a note only; `cli_analyze --eval` skips snapshots without a reference.
- **pdf.js**: the files in `src/assets/pdfjs/` are generated by `npm install` and are no longer in the repository.
- **Window**: default size 1680 × 940 (was 1350 × 880).

---

## Privacy

- The OCR runs entirely on the computer: page images never leave the machine. The network is used only to download the models the first time, after confirmation.
- **Traduci** sends the text of the translated paragraphs to Google. **Pseudo** and **Importa** (import) work offline.

---

## Known Limitations

- The OCR can misread contents entries set in decorative type (for example a title and its page number run together with no dots).
- Balloon detection struggles on very dense pages or with lettering inside the artwork.
- Borderless tables are split into cells by their gaps, without recognising rows and columns.
- Google's free translation is rate-limited: when Google answers "too many requests" (HTTP 429) the translation stops and has to be resumed a few minutes later.

---

## Build Instructions

To build and package the application for production:

```powershell
# Frontend dependencies (also copies pdf.js into src/assets/pdfjs)
npm install

# Layout engine tests
npm test

# Desktop package (MSI / NSIS)
npm run tauri build
```

The packages are written to `src-tauri/target/release/bundle/`.

The OCR models are not included in the package: they are downloaded on first use.
