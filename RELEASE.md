# Release Notes — v0.3.0

## Overview

Questa release porta l'analisi oltre i PDF con strato di testo. Le pagine scansionate vengono riconosciute con un **OCR offline** (PaddleOCR PP-OCRv5, in Rust), in alfabeto latino, giapponese, cinese e coreano. I **fumetti e i manga** vengono scomposti in vignette e balloon e letti nel loro ordine. Oltre ai PDF si possono aprire archivi **CBZ**, cartelle di immagini e singole immagini.

La traduzione diventa completa: il pulsante **Traduci** usa Google Translate (modalità gratuita di GianoReader). Nei fumetti la traduzione prende il posto del lettering dentro la forma del balloon, e il carattere della traduzione si può scegliere, per esempio Arial Narrow per i testi lunghi.

Il motore di layout riconosce ora tabelle, elenchi, indici con puntini di guida, testo ruotato, glifi ornamentali e immagini di sfondo decorative.

---

## Novità e Miglioramenti

### 1. OCR delle pagine scansionate
- Le pagine senza strato di testo (scansioni, pagine fatte solo di immagini) vengono riconosciute in automatico, in base ai caratteri presenti e alla copertura delle immagini. Si può forzare la scelta per documento o per pagina: *Automatico*, *Strato di testo* o *OCR*.
- Il riconoscimento usa **PaddleOCR PP-OCRv5** (rilevamento *mobile* più riconoscimento per lingua) su `rten`, in Rust puro, sulla CPU e senza connessione. Le righe riconosciute diventano frammenti di testo e passano per la stessa pipeline di layout dello strato di testo.
- **Lingue**: alfabeto latino (accenti compresi), giapponese (colonne verticali, furigana rimossi), cinese semplificato e tradizionale, coreano. In modalità *Automatica* la lingua si ricava da `ComicInfo.xml`, dai metadati del PDF o dalla scrittura del titolo o del nome del file. Il giapponese imposta anche la lettura da destra a sinistra.
- **Modelli**: ogni lingua scarica i suoi modelli una sola volta, al primo uso e dopo conferma (circa 13 MB per il latino, 21 MB per giapponese e cinese, 18 MB per il coreano). Vengono scaricati dalla release GitHub `models-v1`, con Hugging Face come alternativa, e verificati con SHA-256.
- **Raddrizzamento**: le pagine storte tra −4° e 4° vengono raddrizzate prima del riconoscimento.
- **Coda in background**: la pagina corrente viene riconosciuta per prima ed è subito leggibile. Il resto del documento segue la pagina che si sta leggendo; su CPU con almeno 8 core si riconoscono due pagine alla volta.
- **Strati Tesseract**: le scansioni che hanno già uno strato di testo Tesseract (spesso scadente) vengono riconosciute; l'app chiede se rifare il riconoscimento con PaddleOCR o tenere lo strato esistente.
- Le parole incerte vengono evidenziate nell'overlay **Words**.
- **Indici riconosciuti**: sulle pagine dei contenuti, titolo, puntini e numero di pagina riconosciuti come pezzi separati vengono riuniti in una voce sola (`Titolo .......... 14`).
- Le pagine in bianco e nero CCITT/JBIG2 e le immagini JPEG 2000 vengono ora visualizzate: i decoder WebAssembly di pdf.js 6 vengono distribuiti con l'app. Prima queste pagine risultavano bianche e l'OCR non trovava nulla.

### 2. Fumetti e manga
- Sulle pagine a fumetti vengono rilevate le **vignette** e i **contenitori di testo**: balloon, didascalie, testo libero, onomatopee. Ogni contenitore è un'unità di traduzione.
- Ordine di lettura del fumetto: vignette per fasce e poi per colonne, da sinistra a destra o da destra a sinistra (*Lettura fumetti*), e contenitori dall'alto a sinistra.
- Il rilevamento è automatico, ma si può forzare per documento o per pagina (*Fumetto*).
- La forma interna e il colore di fondo di ogni balloon vengono esportati con i segmenti (JSON del documento) per GianoReader.

### 3. Documenti fatti di immagini
- Oltre ai PDF si aprono archivi **`.cbz` / `.zip`**, **cartelle di immagini** (pulsante *Cartella* o trascinamento della cartella) e uno o più file immagine.
- Le pagine vengono lette e decodificate solo quando servono, poi riconosciute e impaginate come fumetti. Un `ComicInfo.xml` che dichiara un manga da destra a sinistra imposta la direzione di lettura.

### 4. Traduzione
- **Traduci** traduce con Google Translate nella modalità gratuita di GianoReader, con lo stesso endpoint, gli stessi limiti e lo stesso raggruppamento delle richieste. La richiesta parte dal backend Rust e il testo dei paragrafi viene inviato a Google. Si traduce prima la pagina corrente, poi ogni pagina che si apre. La lingua di destinazione si sceglie accanto al pulsante.
- Le traduzioni sono legate al testo del paragrafo, quindi restano valide quando l'OCR in background rifà l'analisi.
- **Balloon**: la traduzione sostituisce il lettering. L'interno del balloon viene dipinto con il suo colore e il testo va a capo dentro la forma, rimpicciolendosi se serve. Le didascalie sono allineate a sinistra; testo libero e onomatopee restano nel loro rettangolo.
- **Carattere della traduzione**: per default segue l'originale (serif, sans o mono; il carattere da fumetto sui fumetti). Si può scegliere tra preset come **Arial Narrow**, che fa stare le traduzioni lunghe senza rimpicciolirle, oppure qualsiasi carattere installato (*Altro carattere…*). I caratteri non installati vengono segnalati e sostituiti. La scelta viene ricordata e salvata negli snapshot.
- **Righe singole**: una cella o una voce di una riga si allarga verso destra nello spazio libero, fino al blocco successivo, prima di rimpicciolire il testo.
- **Indici**: nelle voci con puntini di guida il numero di pagina resta sul bordo destro e i puntini riempiono lo spazio in mezzo, come nella stampa.
- **Testo ruotato**: didascalie verticali e crediti a margine vengono tradotti nel loro verso. Il riquadro viene impaginato nella direzione di lettura e ruotato come l'originale.
- Il testo tradotto sta sullo sfondo della pagina, con lo stesso filtro X-ray.

### 5. Motore di layout
- **Tabelle ed elenchi**: celle, voci di elenco e voci d'indice sono unità separate e non vengono mai cucite tra righe diverse. Una tabella che attraversa le colonne non viene più scambiata per un gutter.
- **Indici e sommari**: i blocchi con puntini di guida (`. . . . 47`, `....12, 31`) sono testo e non vengono scambiati per didascalie o note. Ogni riga con puntini è una voce, anche nei blocchi di una o due righe.
- **Testo ruotato** (90°, 180°, 270°): le righe vengono ricostruite nel loro sistema di riferimento, così didascalie e crediti verticali si leggono nell'ordine giusto. Ogni segmento ha la sua direzione di lettura (`rot`).
- **Ruolo `decoration`**: glifi ornamentali (font di simboli, frammenti di 1–2 caratteri impilati) vengono riconosciuti e non tradotti.
- **Immagini di sfondo**: un'illustrazione attorno a cui scorre il testo, o che esce dalla pagina, è decorazione e non un ostacolo per i tagli.
- **Box**: riconosciuti anche i rettangoli con angoli arrotondati. Vengono scartati i rettangoli che escono dalla pagina o i cui bordi attraversano il testo.
- I titoli grandi non vengono più stirati attraverso il gutter. Una riga corta isolata tutta in maiuscolo diventa un titolo.

### 6. Interfaccia
- La finestra passa a quattro colonne: documento, pagina, **Layout Engine** in una colonna dedicata e albero DOM. Le colonne si ridimensionano in modo indipendente.
- Nuovi controlli: *Testo del documento* e *Questa pagina* (testo, OCR, fumetto), *Lingua OCR*, *Lettura fumetti*, lingua e carattere della traduzione.
- Barra di avanzamento dell'OCR con le pagine in coda e il tempo stimato.

### 7. Snapshot e strumenti
- Gli snapshot (versione 2) hanno solo la nota, senza giudizio né riferimento. Salvano anche la traduzione della pagina e due PNG: la vista con i blocchi e la pagina con la traduzione sovrapposta.
- Gli snapshot OCR salvano l'immagine passata al motore e una trascrizione di riferimento. `cli_analyze --eval-ocr` misura CER e WER.
- Gli snapshot di fumetti vengono valutati con `cli_analyze --eval-comic`, che misura il raggruppamento (F1) e la concordanza dell'ordine.
- Nuove opzioni di `cli_analyze`:

| Opzione | Effetto |
|---|---|
| `--ocr IMAGE` | riconosce un'immagine e stampa le righe |
| `--ref FILE` | con `--ocr`: confronta con una trascrizione e stampa CER / WER |
| `--dpi N` | con `--ocr`: passa le righe alla pipeline di layout |
| `--comic` / `--rtl` | con `--ocr`: impagina la pagina come fumetto |
| `--eval-ocr` | valuta gli snapshot OCR |
| `--eval-comic` | valuta gli snapshot di fumetti |

- `tools/vendor_pdfjs.mjs` copia pdf.js (libreria, worker, decoder WebAssembly, profilo CMYK) da `node_modules` in `src/assets/pdfjs/` a ogni `npm install` e prima di `tauri dev` / `tauri build`. Le copie non sono più versionate.

---

## Modifiche incompatibili

- **Modello dati**: i segmenti hanno in più `rot` (direzione di lettura) e, sulle pagine a fumetti, `balloon` (tipo, riquadro, forma, colore). Le unità hanno in più `item` per celle e voci di elenco.
- **Formato snapshot**: la versione 2 sostituisce giudizio e riferimento con la sola nota; `cli_analyze --eval` salta gli snapshot senza riferimento.
- **pdf.js**: i file in `src/assets/pdfjs/` vengono generati da `npm install` e non sono più nel repository.
- **Finestra**: dimensione predefinita 1680 × 940 (era 1350 × 880).

---

## Privacy

- L'OCR gira interamente sul computer: le immagini delle pagine non lasciano la macchina. La rete serve solo a scaricare i modelli la prima volta, dopo conferma.
- **Traduci** invia a Google il testo dei paragrafi tradotti. **Pseudo** e **Importa** funzionano senza rete.

---

## Limiti noti

- L'OCR può sbagliare sulle voci d'indice con caratteri decorativi (per esempio un titolo e il numero attaccati senza puntini).
- Il riconoscimento dei balloon fatica sulle pagine molto dense o con lettering dentro il disegno.
- Le tabelle senza bordi vengono divise in celle in base agli spazi, ma senza riconoscere righe e colonne.
- La traduzione gratuita di Google ha limiti di frequenza: se Google risponde "troppe richieste" (HTTP 429) la traduzione si ferma e va ripresa dopo qualche minuto.

---

## Istruzioni di Build

Per compilare ed effettuare il packaging dell'applicazione in modalità di produzione:

```powershell
# Dipendenze frontend (copia anche pdf.js in src/assets/pdfjs)
npm install

# Test del motore di analisi
npm test

# Pacchetto desktop (MSI / NSIS)
npm run tauri build
```

I pacchetti vengono generati nella cartella `src-tauri/target/release/bundle/`.

I modelli OCR non sono inclusi nel pacchetto: vengono scaricati al primo uso.
