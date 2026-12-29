#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "Checking required Linux build dependencies..."
MISSING=()
for pkg in alsa fontconfig freetype2; do
    if ! pkg-config --exists "$pkg" 2>/dev/null; then
        MISSING+=("$pkg")
    fi
done

if (( ${#MISSING[@]} > 0 )); then
    echo "Missing pkg-config libraries: ${MISSING[*]}"
    echo "On Ubuntu/Debian, install them with:"
    echo "  sudo apt update && sudo apt install -y pkg-config build-essential libasound2-dev libfontconfig1-dev libfreetype-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libxcb1-dev libxcb-xkb-dev"
    exit 1
fi

PROFILE="${1:-dist}"
echo "Building Nimbus for Linux (profile: $PROFILE)..."
cargo build --profile "$PROFILE" -p rc-app --bin nimbus

BIN_PATH="target/$PROFILE/nimbus"
OUT_DIR="dist/linux"
rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR/bin" "$OUT_DIR/share/applications" "$OUT_DIR/share/icons/hicolor/512x512/apps"

cp "$BIN_PATH" "$OUT_DIR/bin/nimbus"
chmod +x "$OUT_DIR/bin/nimbus"
cp "packaging/linux/nimbus.desktop" "$OUT_DIR/share/applications/nimbus.desktop"
if [[ -f "crates/rc-app/assets/logo_hd.png" ]]; then
    cp "crates/rc-app/assets/logo_hd.png" "$OUT_DIR/share/icons/hicolor/512x512/apps/nimbus.png"
fi

echo "Done! Output staged in $OUT_DIR"
