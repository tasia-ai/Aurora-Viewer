#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "Usage: $0 <packaged-viewer-directory> <output.AppImage> <source-commit>" >&2
  exit 2
fi

package_dir=$(realpath "$1")
output=$(realpath -m "$2")
source_commit=$3
appimagetool=${APPIMAGETOOL:-}
runtime_file=${APPIMAGE_RUNTIME_FILE:-}

if [[ ! -x "$appimagetool" ]]; then
  echo 'Set APPIMAGETOOL to the verified appimagetool AppImage.' >&2
  exit 1
fi
if [[ ! -f "$runtime_file" ]]; then
  echo 'Set APPIMAGE_RUNTIME_FILE to the verified x86_64 AppImage runtime.' >&2
  exit 1
fi
if [[ ! "$source_commit" =~ ^[0-9a-f]{40}$ ]]; then
  echo 'Source commit must be a full 40-character lowercase Git SHA.' >&2
  exit 1
fi
for file in tasia-viewer tasia-viewer.desktop tasia-viewer.png LICENSE NOTICE.md README.md version.json; do
  [[ -f "$package_dir/$file" ]] || { echo "Package is missing $file" >&2; exit 1; }
done
if [[ $(file -b "$package_dir/tasia-viewer") != *'ELF 64-bit LSB pie executable, x86-64'* ]]; then
  echo 'Viewer binary is not an x86_64 ELF executable.' >&2
  exit 1
fi
if ! "$package_dir/tasia-viewer" --version >/dev/null; then
  echo 'Viewer --version check failed.' >&2
  exit 1
fi

mkdir -p "$(dirname "$output")"
appdir=$(mktemp -d "$(dirname "$output")/.tasia-appdir.XXXXXX")
trap 'rm -rf "$appdir"' EXIT
cp -a "$package_dir/." "$appdir/"
mkdir -p "$appdir/usr/share/doc/tasia-viewer"
printf '%s\n' "$source_commit" > "$appdir/usr/share/doc/tasia-viewer/source-commit"
cat > "$appdir/AppRun" <<'APPRUN'
#!/bin/sh
HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
exec "$HERE/tasia-viewer" "$@"
APPRUN
chmod 755 "$appdir/AppRun"
ln -sfn tasia-viewer.png "$appdir/.DirIcon"

commit_epoch=$(git show -s --format=%ct "$source_commit")
SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$commit_epoch} APPIMAGE_EXTRACT_AND_RUN=1 \
  "$appimagetool" --runtime-file "$runtime_file" "$appdir" "$output"
chmod 755 "$output"
hash=$(sha256sum "$output" | cut -d' ' -f1)
printf '%s  %s\n' "$hash" "$(basename "$output")" > "$output.sha256"
echo "Created $output"
cat "$output.sha256"
