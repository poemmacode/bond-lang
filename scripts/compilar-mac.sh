#!/usr/bin/env bash
# Builds BondLang on a Mac and produces BondLang.app (and a .dmg).
# Usage:  bash scripts/compilar-mac.sh
# Works with the bash 3.2 that ships with macOS. Messages are in Spanish, like the app.
set -euo pipefail

cd "$(dirname "$0")/.."
PROJ="$(pwd)"

paso() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }
falla() { printf '\n\033[31mERROR:\033[0m %s\n' "$*" >&2; exit 1; }
aviso() { printf '\033[33mAviso:\033[0m %s\n' "$*"; }

[ "$(uname -s)" = "Darwin" ] || falla "Este script es para macOS. En Linux usa: npm run build"

case "$PROJ" in
  /Volumes/*) aviso "Estás compilando desde la USB. Es mucho más rápido (y evita errores) copiar la carpeta a tu Mac primero, p. ej. a Documentos.";;
esac

paso "Revisando herramientas"
xcode-select -p >/dev/null 2>&1 || falla "Faltan las herramientas de Xcode. Instálalas con:  xcode-select --install  (y vuelve a correr este script)"
command -v cmake >/dev/null || falla "Falta cmake. Instálalo con:  brew install cmake"
if ! command -v cargo >/dev/null; then
  [ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
fi
command -v cargo >/dev/null || falla "Falta Rust. Instálalo con:  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   (luego abre otra Terminal)"
command -v npm >/dev/null || falla "Falta Node.js. Instálalo con:  brew install node"
echo "Mac: $(sw_vers -productVersion) ($(uname -m)) · $(cargo --version) · node $(node --version) · $(cmake --version | head -1)"

paso "Instalando dependencias de la interfaz (npm)"
npm install --no-audit --no-fund

paso "Compilando el motor de voz (la primera vez tarda 10-20 min: compila el traductor)"
# This also downloads sherpa-onnx for macOS and leaves its .dylib files in target/release.
cargo build --release -p bondlang-local --lib
LIBS=""
for f in target/release/*.dylib; do
  [ -e "$f" ] || continue
  LIBS="$LIBS ../$f"
done
[ -n "$LIBS" ] || falla "No encontré las librerías .dylib de sherpa-onnx en target/release"
echo "Librerías que irán dentro de la app:$LIBS"

# Mac-only config (Tauri merges it into tauri.conf.json).
{
  printf '{\n  "bundle": {\n    "targets": ["app"],\n    "macOS": {\n      "minimumSystemVersion": "11.0",\n      "signingIdentity": "-",\n      "frameworks": ['
  sep=""
  for l in $LIBS; do printf '%s"%s"' "$sep" "$l"; sep=", "; done
  printf ']\n    }\n  }\n}\n'
} > src-tauri/tauri.macos.conf.json

paso "Compilando y empaquetando BondLang.app"
npx tauri build --bundles app

APP="target/release/bundle/macos/BondLang.app"
[ -d "$APP" ] || falla "No se generó $APP"
BIN="$APP/Contents/MacOS/$(ls "$APP/Contents/MacOS" | head -1)"

paso "Comprobando que la app encuentre sus librerías"
ok=1
for lib in $(otool -L "$BIN" "$APP"/Contents/Frameworks/*.dylib | awk '/@rpath\//{print $1}' | sort -u); do
  name="${lib#@rpath/}"
  if [ -e "$APP/Contents/Frameworks/$name" ]; then
    echo "  ✓ $name"
  else
    echo "  ✗ falta $name en Contents/Frameworks"; ok=0
  fi
done
otool -l "$BIN" | grep -A2 LC_RPATH | grep -q "@executable_path/../Frameworks" || { echo "  ✗ el ejecutable no busca en Contents/Frameworks"; ok=0; }
[ "$ok" = 1 ] || falla "La app no quedó bien empaquetada (ver arriba)."

if ! codesign --verify --deep --strict "$APP" >/dev/null 2>&1; then
  echo "Firmando la app (firma local, sin cuenta de Apple)…"
  codesign --force --deep --sign - "$APP"
fi

paso "Creando el .dmg"
DMG="target/release/bundle/BondLang-mac-$(uname -m).dmg"
rm -f "$DMG"
hdiutil create -volname BondLang -srcfolder "$APP" -ov -format UDZO "$DMG" >/dev/null && echo "$PROJ/$DMG" || aviso "No pude crear el .dmg; usa el .app directamente."

# Models and voices copied from Linux (the «datos» folder next to the project, see README-MAC.md).
DATOS="$PROJ/../datos"
DEST="${XDG_DATA_HOME:-$HOME/.local/share}/bondlang"
if [ -d "$DATOS/models" ]; then
  paso "Modelos de voz"
  printf '¿Copio los modelos y voces de «%s» a %s? (así no se descargan otra vez) [S/n] ' "$DATOS" "$DEST"
  read -r r || r=""
  case "$r" in
    n|N) echo "Sin copiar: la app los descarga desde «Preparar → Descargar lo que falta».";;
    *) mkdir -p "$DEST"
       cp -Rn "$DATOS/models" "$DEST/" 2>/dev/null || cp -R "$DATOS/models" "$DEST/"
       [ -d "$DATOS/voices" ] && { cp -Rn "$DATOS/voices" "$DEST/" 2>/dev/null || cp -R "$DATOS/voices" "$DEST/"; }
       find "$DEST" -name '._*' -delete 2>/dev/null || true
       echo "Listo: $DEST";;
  esac
fi

paso "Audio virtual (BlackHole)"
if system_profiler SPAudioDataType 2>/dev/null | grep -q "BlackHole 16ch" && system_profiler SPAudioDataType 2>/dev/null | grep -q "BlackHole 2ch"; then
  echo "BlackHole 2ch y 16ch están instalados ✓"
else
  aviso "Falta BlackHole. Instálalo con:  brew install blackhole-2ch blackhole-16ch   y reinicia la Mac."
fi

paso "¡Listo!"
cat <<EOF
App:  $PROJ/$APP
Para instalarla:  cp -R "$PROJ/$APP" /Applications/
La primera vez macOS te pedirá permiso para usar el micrófono: acéptalo.
EOF
