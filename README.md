# Pano360

Lettore video **360° / VR180** nativo per **macOS** e **Windows**, pensato per file 8K (7680×3840 e oltre).

- **Decodifica**: libmpv (FFmpeg) con decodifica hardware — VideoToolbox (macOS), NVDEC / D3D11VA (Windows). Se l'hardware non basta, il decoder software usa tutti i core.
- **Rendering**: nessuna copia sulla CPU. mpv scrive il fotogramma decodificato direttamente in una texture GPU a risoluzione nativa, poi uno shader proprio lo proietta sullo schermo (mipmap/trilineare quando il video è più grande della finestra).
- **A riposo non consuma**: il ridisegno avviene solo per un nuovo fotogramma, un movimento della vista o l'interfaccia. In pausa, CPU ≈ 0.
- Un solo eseguibile (~10 MB) + libmpv.

## Funzioni

| Area | Dettagli |
|---|---|
| Proiezioni | Equirettangolare 360°, **VR180**, **Cubemap 3×2**, **EAC** (Equi-Angular Cubemap di YouTube), Fisheye 180°, video piatto |
| 3D stereoscopico | Sopra/sotto, affiancato, scambio occhi; uscita: un occhio, anaglifo rosso/ciano, split affiancato (visori a lenti/cardboard) |
| Rilevamento automatico | Metadati MP4/MOV (Spherical Video V1/V2: `st3d`, `equi`, `cbmp`, Apple `prji`/`hequ`), nome file (`_360_TB`, `VR180_SBS`, `eac`…), proporzioni |
| Viste | Normale (fino a 140°), little planet (stereografica), fisheye; inerzia; trackpad, pinch, rotella, tastiera |
| Standard | HEVC, H.264, AV1, VP9, ProRes, MKV/MP4/MOV/WebM, HLS/DASH, URL e pagine yt-dlp, sottotitoli (SRT/ASS/VTT, anche sidecar), tracce audio multiple |
| HDR | HDR10/HLG → tone mapping dinamico verso SDR |
| Audio | Ambisonico primo ordine (AmbiX, 4 canali) decodificato in stereo e **ruotato seguendo lo sguardo** in tempo reale |
| Altro | Playlist, ripresa dall'ultimo punto, velocità 0.25–4×, frame-step, loop, schermo intero |

## Uso

```
pano360 [file|URL ...]
```
Trascina un file sulla finestra, `O` per aprire, `Ctrl/Cmd+V` per incollare un URL, `H` per la guida completa dei tasti.
Spazio pausa · ← → ±5 s · F schermo intero · P proiezione · 3 stereo · X scambia occhi · V vista · G uscita 3D · R reset vista · I info decodifica.

Opzioni utili: `--projection equirect|vr180|cube|eac|fisheye|flat`, `--stereo mono|tb|sbs`, `--hwdec videotoolbox|nvdec|d3d11va|auto-safe|no`, `--fullscreen`.

## Compilare

Serve Rust stabile (≥ 1.85) e libmpv.

**macOS**
```bash
brew install mpv dylibbundler
export LIBRARY_PATH="$(brew --prefix)/lib"
cargo build --release
scripts/bundle-macos.sh          # → dist/Pano360.app (libmpv e dipendenze incluse, firma ad-hoc)
```
Senza Developer ID/notarizzazione, al primo avvio: tasto destro → Apri.

**Windows (MSVC)**: scarica `mpv-dev-x86_64-*.7z` da https://github.com/shinchiro/mpv-winbuild-cmake/releases, genera l'import library e compila:
```
lib /def:mpv.def /name:libmpv-2.dll /out:mpv.lib /MACHINE:X64
set RUSTFLAGS=-L C:\percorso\della\cartella\con\mpv.lib
cargo build --release
```
Copia `libmpv-2.dll` accanto a `pano360.exe`. Il workflow `.github/workflows/build.yml` fa tutto questo in CI per macOS (arm64 e Intel) e Windows e produce gli artefatti pronti.

**Linux** (solo sviluppo/test): `apt install libmpv-dev` e `cargo build --release`.

## Prestazioni 8K — cosa aspettarsi

La decodifica è il collo di bottiglia, non la proiezione (lo shader è una sola passata a schermo intero; il costo va misurato sulla tua GPU).

| Piattaforma | Percorso | Note |
|---|---|---|
| macOS (Apple Silicon) | VideoToolbox → texture IOSurface, **zero-copy** | HEVC è la scelta più sicura (controlla il limite di risoluzione del tuo chip); AV1 hardware solo da M3 |
| Windows + NVIDIA | NVDEC → CUDA/OpenGL, **zero-copy** | AV1 hardware solo sulle GPU recenti |
| Windows + AMD/Intel | D3D11VA con copia (`d3d11va-copy`) | A 8K60 la copia pesa; 8K30 di norma ok |
| Fallback | Decodifica software multi-thread | 8K H.264/HEVC in software richiede CPU molto potenti |

Il pannello **Info** (`I`) mostra decoder in uso, frame persi e cache. Se leggi "SOFTWARE (CPU)" su un 8K, l'hardware non sta decodificando quel codec/profilo (es. HEVC 4:2:2 10 bit o H.264 8K non sono supportati dalla maggior parte delle GPU): ricodifica in HEVC 4:2:0 10 bit.
Su portatili con due GPU l'app richiede la scheda dedicata (Optimus/PowerXpress).

## Come è stato verificato

`scripts/visual-test.sh` genera un equirettangolare di prova, lo converte in cubemap/EAC/VR180 con il filtro `v360` di FFmpeg, e confronta i render dello shader con la vista di riferimento di FFmpeg (7 orientamenti, poli e retro inclusi). Lo scarto è lo stesso per equirect, cubemap ed EAC (ricampionamento e compressione), quindi la geometria coincide. Provato anche: 8K software, 3D, anaglifo, split, fisheye, little planet, sottotitoli, trascinamento/zoom/seek con input simulati, consumo a riposo, `cargo test` (rilevamento metadati, tabelle EAC).

Non verificato in questo ambiente (non c'erano macOS, Windows né GPU): decodifica hardware reale, prestazioni su GPU, build su macOS/Windows. Il codice è lo stesso, ma la prima build va controllata.

## Limiti noti / prossimi passi

- **Visori VR (OpenXR/WebXR): non implementato.** Lo shader accetta già orientamento arbitrario e un occhio per volta; mancano sessione OpenXR, swapchain e frustum asimmetrico. Su macOS non esiste OpenXR; su Windows andrebbe aggiunto il backend `openxr` (OpenGL). La modalità "split" copre i visori a lenti/cardboard senza testa tracciata.
- **HDR in uscita**: il video HDR è convertito in SDR (tone mapping), non inviato al display come HDR.
- **Audio spaziale**: solo primo ordine, decodifica con due microfoni virtuali cardioidi (non HRTF binaurale), e inclinazione del capo (roll) ignorata. Si attiva con audio a 4 canali in un video sferico.
- **macOS**: "Apri con…" e trascinamento sull'icona del Dock non passano il file (winit 0.30 non espone l'evento Apple); usa `O`, trascina nella finestra o la riga di comando.
- Sottotitoli: solo testuali (i bitmap PGS/DVB non vengono mostrati perché i sottotitoli sono disegnati in coordinate schermo, non sulla sfera).
- Cubemap diverse da 3×2 (o ordini di facce non standard) non hanno ancora un menu; l'ordine/rotazioni sono parametrizzati in `gfx.rs` (`cube_order`, `cube_rot`, come `in_forder`/`in_frot` di v360).


## Pano360 Convert (convertitore)

Programma separato (`convert/`, binario `pano360-convert`) che ricodifica i video 360° alla **massima definizione che la tua scheda video decodifica in hardware a fotogramma pieno**, così il player non scatta.

- Rileva la GPU e propone un profilo: *GPU senza HEVC* (es. GTX 970: H.264 fino a 4096 px, livello 5.2), *GPU con HEVC 8K* (RTX, GTX 10/16, RX 5000+, Apple M), *compatibilità* (H.264 3840 px).
- Mantiene i fps originali (o, a scelta, la risoluzione dimezzando i fps); dimensioni multiple di 16; keyframe ogni 2 s; audio copiato se possibile; il nome del file mantiene eventuali suffissi `_TB`/`_SBS`.
- Encoder: CPU (x264/x265, qualità migliore) oppure NVENC / VideoToolbox / AMF / Quick Sync se presenti; se falliscono ritenta senza decodifica hardware e poi con la CPU.
- Interfaccia grafica con trascinamento, coda di più file, avanzamento e annulla. Modalità riga di comando: `pano360-convert --cli --profile h264 --dry-run video.mp4` (vedi `--help`).
- Richiede ffmpeg/ffprobe: su Windows il pacchetto di CI li include; su macOS `brew install ffmpeg`.

Esempio (file 7200x3600 @ 59,94 HEVC → profilo GTX 970): 4096x2048 @ 59,94 H.264 High L5.2.
