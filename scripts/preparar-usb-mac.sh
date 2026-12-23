#!/usr/bin/env bash
# Copies to a USB drive (or any folder) everything needed to build BondLang on a Mac:
#   <dest>/BondLang-Mac/BondLang/      the code (without target/ or node_modules/)
#   <dest>/BondLang-Mac/datos/models   the speech models (~1.2 GB, so the Mac doesn't download them)
#   <dest>/BondLang-Mac/datos/voices   your cloned voices
#   <dest>/BondLang-Mac/README-MAC.md  the steps on the Mac
# Your settings are not copied (they contain your Claude API key).
# Usage:  bash scripts/preparar-usb-mac.sh /media/$USER/MY-USB [--sin-modelos]
set -euo pipefail

DEST="${1:-}"
[ -n "$DEST" ] && [ -d "$DEST" ] || { echo "Uso: $0 <carpeta destino, p. ej. /media/$USER/MI-USB> [--sin-modelos]" >&2; exit 1; }
CON_MODELOS=1
[ "${2:-}" = "--sin-modelos" ] && CON_MODELOS=0

cd "$(dirname "$0")/.."
OUT="$DEST/BondLang-Mac"
mkdir -p "$OUT/BondLang"

echo "==> Código → $OUT/BondLang"
rm -rf "$OUT/BondLang" && mkdir -p "$OUT/BondLang"
# -h: copy what links point to (exFAT/FAT USB drives can't store links).
tar -ch --exclude=./target --exclude=./node_modules --exclude=./.git \
  --exclude=./src-tauri/gen --exclude=./src-tauri/tauri.macos.conf.json -f - . \
  | tar -x --no-same-owner --no-same-permissions -C "$OUT/BondLang" -f -
cp docs/MAC.md "$OUT/README-MAC.md"

if [ "$CON_MODELOS" = 1 ]; then
  DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
  MODELS="$DATA/bondlang/models"
  HF="$HOME/.cache/huggingface/hub/models--csukuangfj--sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/snapshots"
  ARGOS="$DATA/argos-translate/packages"
  mkdir -p "$OUT/datos/models/argos"

  # copia <relative dest> <file proving it's complete> <candidate folders…>
  copia() {
    local rel="$1" check="$2"; shift 2
    local src
    for src in "$@"; do
      if [ -e "$src/$check" ]; then
        echo "==> Modelo $rel ($(du -shL "$src" | cut -f1))"
        rm -rf "$OUT/datos/models/$rel" && mkdir -p "$OUT/datos/models/$rel"
        cp -rL "$src/." "$OUT/datos/models/$rel/"
        rm -rf "$OUT/datos/models/$rel/test_wavs" "$OUT/datos/models/$rel/.gitattributes"
        return
      fi
    done
    echo "   (no tengo $rel: la Mac lo descargará desde la app)"
  }
  copia sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8 encoder.int8.onnx \
    "$MODELS/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8" "$HF"/*
  copia argos/en_es model/model.bin "$MODELS/argos/en_es" "$ARGOS/en_es"
  copia argos/es_en model/model.bin "$MODELS/argos/es_en" "$ARGOS/es_en"
  copia sherpa-onnx-supertonic-3-tts-int8-2026-05-11 tts.json "$MODELS/sherpa-onnx-supertonic-3-tts-int8-2026-05-11"
  copia sherpa-onnx-pocket-tts-int8-2026-01-26 lm_main.int8.onnx "$MODELS/sherpa-onnx-pocket-tts-int8-2026-01-26"

  if [ -d "$DATA/bondlang/voices" ]; then
    echo "==> Voces clonadas"
    mkdir -p "$OUT/datos/voices" && cp -rL "$DATA/bondlang/voices/." "$OUT/datos/voices/"
  fi
fi

sync
echo
echo "Listo: $OUT ($(du -sh "$OUT" | cut -f1))"
echo "En la Mac: copia la carpeta BondLang-Mac a Documentos y sigue README-MAC.md (en inglés)"
