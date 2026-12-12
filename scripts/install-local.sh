#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "[omastore] Building release binary..."
cargo build --release

mkdir -p "$HOME/.local/bin" \
         "$HOME/.local/share/applications" \
         "$HOME/.local/share/icons/hicolor/scalable/apps"

install -m 0755 "$ROOT/target/release/omastore" "$HOME/.local/bin/omastore"
install -m 0644 "$ROOT/share/omastore.desktop" "$HOME/.local/share/applications/omastore.desktop"
install -m 0644 "$ROOT/assets/icons/omastore.svg" "$HOME/.local/share/icons/hicolor/scalable/apps/omastore.svg"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$HOME/.local/share/applications" >/dev/null 2>&1 || true
fi

echo "[omastore] Installed to ~/.local/bin/omastore and ~/.local/share/applications/omastore.desktop"
