#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if (( $# > 1 )) || [[ -n "${1:-}" && "$1" != "--link" ]]; then
    echo "Usage: $0 [--link]" >&2
    exit 2
fi

echo "[gitshelf] Building release binary..."
cargo build --release

mkdir -p "$HOME/.local/bin" \
         "$HOME/.local/share/applications" \
         "$HOME/.local/share/icons/hicolor/scalable/apps"

binary="$ROOT/target/release/gitshelf"
dest="$HOME/.local/bin/gitshelf"
test -x "$binary"
stage="$(mktemp -d "$HOME/.local/bin/.gitshelf.XXXXXXXX")"
trap 'rm -f "$stage/gitshelf"; rmdir "$stage"' EXIT
if [[ "${1:-}" == "--link" ]]; then
    if [[ -f "$dest" && ! -L "$dest" ]]; then
        backup="$(mktemp "$dest.backup.XXXXXXXX")"
        cp -p "$dest" "$backup"
        echo "[gitshelf] Backup: $backup"
    fi
    ln -s "$binary" "$stage/gitshelf"
else
    install -m 0755 "$binary" "$stage/gitshelf"
fi
mv -Tf "$stage/gitshelf" "$dest"
desktop="$HOME/.local/share/applications/gitshelf.desktop"
while IFS= read -r line || [[ -n "$line" ]]; do
    if [[ "$line" == Exec=* ]]; then
        printf 'Exec="%s"\n' "$dest"
    else
        printf '%s\n' "$line"
    fi
done < "$ROOT/share/gitshelf.desktop" > "$desktop"
chmod 0644 "$desktop"
install -m 0644 "$ROOT/assets/icons/gitshelf.svg" "$HOME/.local/share/icons/hicolor/scalable/apps/gitshelf.svg"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$HOME/.local/share/applications" >/dev/null 2>&1 || true
fi

echo "[gitshelf] Installed to ~/.local/bin/gitshelf and ~/.local/share/applications/gitshelf.desktop"
