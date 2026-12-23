# BondLang — real-time voice translation for Meet and Zoom

A desktop app (Tauri 2 + Rust) with its **own speech engine that runs on your computer**
(no server, no internet needed). Optionally it can use a **VoiceStudio** server (github.com/debpalash/VoiceStudio)
on another PC with a GPU.

- **What others say on the call (English)** → you hear it **in Spanish** in your headset, with the original voice quietly in the background.
- **What you say (Spanish)** → the call hears it **in English, in the voice you choose** (for example, your cloned voice).
  Your original voice is filtered out: only the translated version reaches the call.

```
           ┌──────────── Meet / Zoom ────────────┐
 speaker → │ BondLang-Llamada (virtual output)   │ ← microphone: BondLang-Microfono
           └───────────────┬─────────────────────┘              ▲
                           │ monitor                            │
                 ┌─────────▼─────────┐               ┌──────────┴─────────┐
                 │ voice detector    │               │ English TTS in your│
                 │ Parakeet (English?)│              │ voice (Pocket TTS) │
                 │ translate → es    │               │ translate → en     │
                 │ Spanish voice     │               │ Parakeet           │
                 └─────────┬─────────┘               │ voice detector     │
                           ▼                         └──────────▲─────────┘
                    headset earphones                   headset microphone
```

Each direction is a 3-stage pipeline running in parallel (capture → recognize/translate → synthesize/play):
while one sentence is playing, the next one is already being transcribed. Speech is generated sentence by
sentence and starts playing as soon as the first one is ready.

The app's interface is in Spanish; the names in «quotes» below are the labels you will see in it.

## Local engine (default)

| Part | Model | License |
|---|---|---|
| English/Spanish transcription | Parakeet TDT 0.6B v3 (sherpa-onnx, int8) | CC-BY-4.0 |
| en⇄es translation | Argos Translate (CTranslate2) | CC0 / MIT |
| Spanish voice (10 voices) | Supertonic 3 | see the model's LICENSE |
| Your cloned voice in English | Pocket TTS (from ~10 s of your voice) | CC-BY-4.0 |

They are downloaded once from **«Preparar» → «1 · Motor de voz» → «Descargar lo que falta»** (~860 MB) into
`~/.local/share/bondlang/models`. If you already have Parakeet (VoiceStudio's cache) or the Argos Translate packages,
they are used without downloading. They take ~1.2 GB of memory. Your cloned voices are stored in `~/.local/share/bondlang/voices`.

Measured per sentence on a 2015 laptop (i5-5257U, 2 cores, no GPU):

| Step | Local engine | VoiceStudio on the same CPU (before) |
|---|---|---|
| Transcribing a 5 s sentence | ~1 s | ~50 s |
| Translation | 0.3–0.8 s | ~0.25 s |
| First audio, Spanish (Supertonic, 4 steps) | ~1–2 s | 30–150 s |
| First audio, your cloned voice in English (Pocket TTS) | ~2.3 s | 30–150 s |
| **End of your sentence → the call hears you in English** | **≈ 3.5–4 s** | > 80 s |

When both directions speak at once they compete for the 2 cores and each takes a bit longer.
To reduce the delay: set «Silencio que cierra una frase» (silence that ends a sentence) to ~400 ms in «Avanzado»,
keep sentences short, and in «Avanzado» → «Motor local» set the Spanish voice quality to 3–4 steps.

**VoiceStudio with a GPU (optional):** in «Preparar» choose «Servidor VoiceStudio». On the GPU machine start VoiceStudio with
`OMNIVOICE_API_KEY=a-long-key OMNIVOICE_BIND_HOST=0.0.0.0 uv run uvicorn backend.main:app --host 0.0.0.0 --port 3900`
and in BondLang enter `http://THAT-PC-IP:3900` and the key. (Note: the Argos es→en package *bundled with VoiceStudio*
returned garbage text; BondLang detects it. The local engine uses its own models and translates correctly.)

## Install and build (Linux, Debian/Ubuntu)

You need Rust (stable), Node.js and Tauri's development libraries:

```bash
sudo apt install libwebkit2gtk-4.1-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev pkg-config build-essential cmake pulseaudio-utils
```

Then, in this folder:

```bash
npm install
npm run dev        # opens the app in development mode
npm run build      # builds the .deb and .AppImage in target/release/bundle/
```

## Mac

Works on macOS (Apple Silicon and Intel) using **BlackHole** as the virtual microphone and speaker.
Full steps in [docs/MAC.md](docs/MAC.md):

- On GitHub, every push to `main` builds the Linux, Mac and Windows installers (`.github/workflows/build.yml`);
  download them from the **Actions** tab.
- Or build it on the Mac: `bash scripts/compilar-mac.sh`.
- `bash scripts/preparar-usb-mac.sh /media/$USER/MY-USB` copies the code, the models and your voices to a USB drive.

## Windows

Works on Windows 10/11 (64-bit) using **VB-CABLE** (VB-Audio) as the virtual microphone and speaker.
Download `BondLang-windows-x64` from the **Actions** tab and install it. Full steps in [docs/WINDOWS.md](docs/WINDOWS.md).

## Using it on a call

1. **«Preparar» → «1 · Motor de voz»**: «Descargar lo que falta» (download what's missing) the first time, then «Probar motor» (test engine).
2. **«Preparar» → «2»**: «Crear dispositivos» (create devices). *BondLang-Llamada* (output) and *BondLang-Microfono* (input) appear.
3. **In Meet**: ⋮ → Settings → Audio → Microphone **BondLang-Microfono**, Speakers **BondLang-Llamada**.
   **In Zoom**: the small arrow next to the microphone → same pair.
   If the app doesn't let you choose the speaker, use «Ver apps con sonido» (apps playing sound) → «→ BondLang» while the call is playing.
4. **«Preparar» → «4»**: choose your **headset's** microphone and earphones (don't use speakers: the microphone
   would pick up the translation).
5. **«Voces» → «Clonar mi voz»** (clone my voice): read the text aloud (~12 s) and your voice is saved and selected
   as your English voice. «🔊 Probar» to hear it.
   Already have a voice in VoiceStudio? **«Importar una voz de VoiceStudio»** (import a voice) lists its profiles
   and copies the one you pick into the local engine (its reference recording: WAV, MP3, WebM/Opus…).
6. **«▶ Iniciar traducción»** (start translation). You'll see each sentence with its translation and how long each step took.

When you close the app the virtual devices are removed (Meet/Zoom go back to your normal devices).

**Transcript:** each time you press «▶ Iniciar», a file `~/Documents/BondLang/llamada-YYYY-MM-DD_HH-MM-SS.md` is created
with every sentence (time, who spoke, original and translation). It is written sentence by sentence, so nothing is lost if the app
closes suddenly. The «📄 Transcripción» button at the top opens it inside the app; folder and on/off switch in «Avanzado».

**Hear how others heard you:** the audio of each of your sentences is saved too — your original Spanish voice and the English
version the call heard — in `llamada-…/` next to the transcript (with an index `llamada-….json`). In the
«Llamadas» (calls) tab you pick a call and, with the **Español / English** switch, play each sentence (▶) or
«Reproducir todo» (play all). Also saving the other participants' voices is optional («Avanzado» → «Transcripción», off by default:
recording other people usually requires their consent). It takes about 2–5 MB per spoken minute.

**Ask Claude:** at the bottom of the «Llamadas» tab. Enter your Anthropic API key in «Conexión con Claude»
(create one at platform.claude.com → API keys; it's an API account, separate from a claude.ai subscription).
Choose the transcript (the call in progress or a previous one) and use the quick buttons (highlights,
my tasks, decisions and open items, "what did … say about …?") or type your question. The answer streams in live.
The conversation is kept for follow-up questions, and the transcript is reused from the prompt cache,
so follow-up questions are faster and cheaper. Default model: Claude Opus 5.5
(on the order of a few cents per question for a one-hour meeting); Sonnet 5.5 and Haiku 5.5 are cheaper.
Limitation: the transcript separates «Tú» (you) from «Ellos» (them), but not each person within «Ellos»; Claude attributes by the
names mentioned and says so when it can't tell.

**Ethics and consent:** only clone your own voice (the app declares it to VoiceStudio as `own_voice`) and tell
the other participants that you are using a translator with a synthetic voice.

## Command-line tool (testing without the UI)

```bash
cargo run -p bondlang-core --bin bondlang-cli -- health
cargo run -p bondlang-core --bin bondlang-cli -- devices
cargo run -p bondlang-core --bin bondlang-cli -- translate en es "Can you hear me?"
cargo run -p bondlang-core --bin bondlang-cli -- say default es "Hola, ¿me escuchas?"
cargo run -p bondlang-core --bin bondlang-cli -- transcribe-mic 4
cargo run -p bondlang-core --bin bondlang-cli -- run config.json     # Ctrl+C to stop
```

## Project layout

```
core/                 Rust engine without UI (builds and tests without webkit)
  src/backend.rs      common interface for speech engines (local or VoiceStudio)
  src/voicestudio.rs  VoiceStudio HTTP client (Whisper, /dub/translate, streaming TTS, cloning)
  src/assistant.rs    questions to Claude about the transcript (Messages API, streaming)
  src/audio/          system audio, same interface on every platform:
    pulse.rs          Linux: PipeWire/PulseAudio, virtual devices, capture (parec) and playback (pacat)
    coreaudio.rs      macOS and Windows (cpal): BlackHole / VB-CABLE
    resample.rs       sample-rate conversion
    decode.rs         decodes WAV/MP3/FLAC/OGG/WebM/M4A (for imported voices)
  src/vad.rs          voice detector with a noise-adaptive threshold
  src/pipeline.rs     the two pipelines (call → you, you → call)
  src/bin/bondlang-cli.rs
local/                local engine: sherpa-onnx (Parakeet, Supertonic, Pocket TTS) + CTranslate2 (Argos)
  src/models.rs       model catalog and downloads
  src/import.rs       imports a VoiceStudio voice as a local cloned voice
  src/bin/bench.rs    measures each part on your machine: cargo run --release -p bondlang-local --bin bondlang-bench -- engine
src-tauri/            Tauri 2 app: commands and events for the UI
ui/                   interface (plain HTML/CSS/JS, no framework)
scripts/              Mac build and USB export scripts
docs/MAC.md           macOS guide
docs/WINDOWS.md       Windows guide
```

Platforms: Linux with PipeWire or PulseAudio, macOS with BlackHole, and Windows with VB-CABLE.
