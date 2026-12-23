# BondLang on a Mac

There are two ways to get the Mac app:

- **A. Download it already built from GitHub Actions.** The easiest.
- **B. Build it yourself on the Mac** with the included script.

Either way, you also need to install **BlackHole** (step 3).

## A. From GitHub Actions

1. In the repository, open the **Actions** tab → the latest green run of «Build installers».
2. At the bottom, under **Artifacts**, download:
   - `BondLang-mac-arm64` if your Mac has an Apple chip (M1, M2, M3…);
   - `BondLang-mac-x86_64` if it has an Intel processor.
   (Apple menu  → About This Mac → «Chip» or «Processor».)
3. Unzip it, open the `.dmg` and drag **BondLang** to Applications.
4. The app isn't signed with an Apple developer account, so macOS blocks it the first time.
   Open it with **right-click → Open → Open**. If it still refuses, run in Terminal:
   `xattr -dr com.apple.quarantine /Applications/BondLang.app`
5. Continue with step 3 (BlackHole) and step 4 (models).

## B. Build it on the Mac

### 1. Copy the folder

Copy **BondLang-Mac** from the USB drive to your Mac (for example to Documents). Building from the USB is slow and can fail.

### 2. Install the tools (once)

Open the **Terminal** app and paste, one at a time:

```bash
xcode-select --install
```

```bash
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
```

```bash
brew install cmake node
```

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Close Terminal and open a new one (so it finds Rust). Then build:

```bash
cd ~/Documents/BondLang-Mac/BondLang && bash scripts/compilar-mac.sh
```

The first build takes 10–20 minutes. At the end it asks whether to copy the speech models
from the USB folder (press Enter = yes) and tells you where `BondLang.app` is. To install it:

```bash
cp -R ~/Documents/BondLang-Mac/BondLang/target/release/bundle/macos/BondLang.app /Applications/
```

## 3. BlackHole: virtual audio for Meet and Zoom

macOS doesn't let an app create microphones or speakers, so BondLang uses **BlackHole**
(free). Install it once and **restart the Mac**:

```bash
brew install blackhole-2ch blackhole-16ch
```

In Meet or Zoom choose:

| In Meet/Zoom | Choose             | What happens |
|--------------|--------------------|--------------|
| Microphone   | **BlackHole 2ch**  | Others hear your voice translated into English |
| Speaker      | **BlackHole 16ch** | BondLang listens to the call and translates it for you |

In BondLang, under «Preparar» → «Tu headset», choose your headset's microphone and earphones
(BlackHole is intentionally not listed there).

The first time you start translating, macOS asks for permission to use the microphone: allow it.
If it doesn't ask, or you denied it: System Settings → Privacy & Security → Microphone → turn on BondLang.

## 4. Speech models

The app looks for them in `~/.local/share/bondlang/models`.

- If you built with the script and accepted copying them from the USB, they're already there.
- If you downloaded the app from GitHub, you can copy them from the USB:
  `mkdir -p ~/.local/share/bondlang && cp -R /Volumes/<your USB>/BondLang-Mac/datos/* ~/.local/share/bondlang/`
- Or let the app download them: «Preparar» → «Descargar lo que falta» (~1 GB).

Your cloned voices are in `datos/voices` and are copied along with the models.
Your settings (including the Claude API key) are **not** on the USB: enter them again in the app.

## Differences from Linux

- The virtual devices are BlackHole's (BondLang doesn't create them).
- There is no «Ver apps con sonido» list to move an app's audio: you choose the speaker inside Meet or Zoom.
