#!/usr/bin/env bash
set -euo pipefail

bundle_dir="${1:-src-tauri/target/debug/bundle}"
deb_file="$(find "$bundle_dir/deb" -maxdepth 1 -type f -name '*.deb' -print -quit)"
if [[ -z "$deb_file" ]]; then
  echo "No deb bundle found in $bundle_dir/deb" >&2
  exit 1
fi

work_dir="$(mktemp -d)"
trap 'rm -rf "$work_dir"' EXIT
mkdir -p "$work_dir/control" "$work_dir/data"
ar x "$deb_file" --output "$work_dir"
bsdtar -xf "$work_dir/data.tar.gz" -C "$work_dir/data"
desktop_file="$(find "$work_dir/data" -type f -name '*.desktop' -print -quit)"
if [[ -z "$desktop_file" ]]; then
  echo "No desktop entry found in $deb_file" >&2
  exit 1
fi

desktop-file-validate "$desktop_file"
grep -q '^Categories=Game;' "$desktop_file"
grep -q '^MimeType=.*x-scheme-handler/fitlauncher' "$desktop_file"
icon_file="$(find "$work_dir/data/usr/share/icons" -type f \( -name '*.png' -o -name '*.svg' \) -print -quit 2>/dev/null || true)"
if [[ -z "$icon_file" ]]; then
  echo "No packaged Linux icon found in $deb_file" >&2
  exit 1
fi
if command -v dpkg-deb >/dev/null 2>&1; then
  [[ "$(dpkg-deb --field "$deb_file" Architecture)" == "amd64" ]]
fi

rpm_file="$(find "$bundle_dir/rpm" -maxdepth 1 -type f -name '*.rpm' -print -quit)"
if [[ -n "$rpm_file" ]] && command -v rpm >/dev/null 2>&1; then
  [[ "$(rpm --queryformat '%{ARCH}' -qp "$rpm_file")" == "x86_64" ]]
fi

appimage_file="$(find "$bundle_dir/appimage" -maxdepth 1 -type f -name '*.AppImage' -print -quit)"
if [[ -n "$appimage_file" ]]; then
  [[ -x "$appimage_file" ]]
  file "$appimage_file" | grep -q 'AppImage\|ELF'
fi
echo "Validated $desktop_file"
