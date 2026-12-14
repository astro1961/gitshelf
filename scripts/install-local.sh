#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "[gitshelf] Building release binary..."
cargo build --release

mkdir -p "$HOME/.local/bin" \
         "$HOME/.local/share/applications" \
         "$HOME/.local/share/icons/hicolor/scalable/apps"

install -m 0755 "$ROOT/target/release/gitshelf" "$HOME/.local/bin/gitshelf"
install -m 0644 "$ROOT/share/gitshelf.desktop" "$HOME/.local/share/applications/gitshelf.desktop"
install -m 0644 "$ROOT/assets/icons/gitshelf.svg" "$HOME/.local/share/icons/hicolor/scalable/apps/gitshelf.svg"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$HOME/.local/share/applications" >/dev/null 2>&1 || true
fi

echo "[gitshelf] Installed to ~/.local/bin/gitshelf and ~/.local/share/applications/gitshelf.desktop"
