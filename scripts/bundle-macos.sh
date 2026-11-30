#!/usr/bin/env bash
# Crea Pano360.app autosufficiente (libmpv + dipendenze incluse). Uso: scripts/bundle-macos.sh [target-dir]
# Prerequisiti: brew install mpv dylibbundler ; cargo build --release
set -euo pipefail
cd "$(dirname "$0")/.."
BIN="${1:-target/release}/pano360"
APP="dist/Pano360.app"
rm -rf "$APP"; mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/pano360"
cp packaging/Info.plist "$APP/Contents/Info.plist"
# copia libmpv e tutte le sue dipendenze dentro l'app e riscrive i percorsi
dylibbundler -od -b -x "$APP/Contents/MacOS/pano360" -d "$APP/Contents/Frameworks" -p @executable_path/../Frameworks/
# firma ad-hoc (per distribuire senza avviso serve un Developer ID + notarizzazione)
codesign --force --deep --sign - "$APP"
echo "Creato $APP"
