# BondLang on Windows

Windows 10 or 11, 64-bit. The installer is built on GitHub; you also need **VB-CABLE** for the virtual
microphone and speaker.

## 1. Download the installer from GitHub Actions

1. In the repository, open the **Actions** tab → the latest green run of «Build installers».
2. At the bottom, under **Artifacts**, download `BondLang-windows-x64` and unzip it.
3. Run `BondLang_…_x64-setup.exe`. The app isn't code-signed, so SmartScreen may warn you:
   click **More info → Run anyway**. The installer also installs WebView2 if Windows doesn't have it.

## 2. Install the virtual audio cables (once)

Windows doesn't let apps create audio devices, so BondLang uses VB-Audio's virtual cables
(<https://vb-audio.com/Cable/>). It needs **two** cables:

- **VB-CABLE A+B** (recommended): one package with both cables. Or
- the free **VB-CABLE** plus a second cable (**Hi-Fi Cable** or **VB-CABLE C+D**).

Install them (run the setup as administrator) and **restart Windows**. In BondLang, «Preparar» → «2» →
«Comprobar VB-CABLE» should show «VB-CABLE listo ✓».

How BondLang uses them (each cable has a playback side «… Input» and a recording side «… Output»):

| Cable | In Meet / Zoom choose | BondLang uses |
|---|---|---|
| Call (CABLE-A, or Hi-Fi Cable) | **Speaker**: `CABLE-A Input` | listens to `CABLE-A Output` and translates it into your headphones |
| Microphone (CABLE-B, or the plain VB-CABLE) | **Microphone**: `CABLE-B Output` | plays your translated voice into `CABLE-B Input` |

«Preparar» → «3» shows the exact names to choose on your machine. Windows can't move another app's
sound from BondLang, so pick the speaker inside Meet or Zoom.

## 3. Models and voices

In «Preparar» → «1 · Motor de voz» press «Descargar lo que falta» (download what's missing). Models go to
`%LOCALAPPDATA%\BondLang\models` and your voices to `%LOCALAPPDATA%\BondLang\voices`.
To skip the download, copy the `models` folder from the USB export (`datos/models`) there.

Clone your voice in «Voces», or import one you already have in VoiceStudio («Importar una voz de VoiceStudio»).

## Differences from Linux

- The virtual devices are installed once (VB-CABLE) instead of being created and removed by BondLang.
- «Ver apps con sonido» (moving an app's sound) isn't available: choose the speaker in Meet/Zoom.
- Transcripts are saved in `Documents\BondLang`.

## Building it yourself on Windows

The GitHub workflow is the reference (`.github/workflows/build.yml`, job «Windows x64»). You need
Visual Studio Build Tools (C++), CMake, Rust and Node.js. Then, from Git Bash:

```bash
npm ci
cargo build --release -p bondlang-local --lib
mkdir -p src-tauri/dlls && cp target/release/*.dll src-tauri/dlls/
```

Create `src-tauri/tauri.windows.conf.json` with
`{ "bundle": { "targets": ["nsis"], "resources": { "dlls/*.dll": "" } } }` and run `npx tauri build --bundles nsis`.
Building from WSL produces a Linux app, not a Windows one.
