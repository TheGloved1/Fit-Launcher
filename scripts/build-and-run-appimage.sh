#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

bun run build:appimage

appimage="$(find src-tauri/target/release/bundle/appimage -maxdepth 1 -type f -name '*.AppImage' -printf '%T@ %p\n' \
  | sort -nr \
  | head -n 1 \
  | cut -d' ' -f2-)"

if [[ -z "$appimage" ]]; then
  echo "No AppImage was produced." >&2
  exit 1
fi

chmod +x "$appimage"
echo "Launching $appimage"

# Avoid the bundled ATK accessibility bridge crash seen on some Linux hosts.
exec env NO_AT_BRIDGE=1 "$appimage"
