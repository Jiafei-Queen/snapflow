#!/usr/bin/env bash
# Regenerate platform icon assets from the SVG masters in assets/icons/src.
#
# Outputs are committed to the repository; running this script is only needed
# when a master changes. Requires rsvg-convert, ImageMagick, and (for .icns)
# macOS iconutil.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
SRC_DIR="$REPO_ROOT/assets/icons/src"
OUT_DIR="$REPO_ROOT/assets/icons"

usage() {
  cat <<'EOF'
Usage: generate-icons.sh [--out DIR]

Regenerates app and tray icons from assets/icons/src:
  app/macos     light + dark .icns
  app/windows   light + dark .ico
  app/linux     light PNG ladder for hicolor themes
  tray/macos    black template PNGs (@1x/@2x)
  tray/windows  light/dark .ico
  tray/linux    light/dark/symbolic PNGs

Options:
  --out DIR    Output root (default: assets/icons)
  -h, --help   Show this help
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out)
      [[ $# -ge 2 ]] || { echo "error: --out requires a directory" >&2; exit 2; }
      OUT_DIR="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

for cmd in rsvg-convert magick; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "error: '$cmd' not found" >&2
    exit 1
  fi
done
if ! command -v iconutil >/dev/null 2>&1; then
  echo "error: 'iconutil' not found; .icns generation requires macOS" >&2
  exit 1
fi
MAGICK="magick"

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/snapflow-icons.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT

render() {
  local svg="$1" size="$2" dest="$3"
  rsvg-convert -w "$size" -h "$size" "$svg" -o "$dest"
}

# Build a multi-resolution .ico from a square SVG.
build_ico() {
  local svg="$1" dest="$2"
  shift 2
  local inputs=()
  local size file
  for size in "$@"; do
    file="$TMP_DIR/ico-$size.png"
    render "$svg" "$size" "$file"
    inputs+=("$file")
  done
  "$MAGICK" "${inputs[@]}" +set date:create +set date:modify "$dest"
}

build_linux_app_pngs() {
  local dir="$OUT_DIR/app/linux"
  mkdir -p "$dir"
  local size
  for size in 16 24 32 48 64 128 256 512; do
    render "$SRC_DIR/snapflow-light.svg" "$size" "$dir/$size.png"
  done
}

build_macos_app_icns() {
  local variant="$1"
  local dir="$OUT_DIR/app/macos"
  local iconset="$TMP_DIR/$variant.iconset"
  mkdir -p "$dir" "$iconset"

  # iconutil requires these exact iconset filenames.
  local specs=(
    "16:icon_16x16.png"
    "32:icon_16x16@2x.png"
    "32:icon_32x32.png"
    "64:icon_32x32@2x.png"
    "128:icon_128x128.png"
    "256:icon_128x128@2x.png"
    "256:icon_256x256.png"
    "512:icon_256x256@2x.png"
    "512:icon_512x512.png"
    "1024:icon_512x512@2x.png"
  )
  local spec
  for spec in "${specs[@]}"; do
    render "$SRC_DIR/snapflow-$variant.svg" "${spec%%:*}" "$iconset/${spec#*:}"
  done
  local name="SnapFlow.icns"
  if [[ "$variant" == "dark" ]]; then
    name="SnapFlow-dark.icns"
  fi
  iconutil -c icns "$iconset" -o "$dir/$name"
}

build_windows_app_ico() {
  local variant="$1"
  local dir="$OUT_DIR/app/windows"
  mkdir -p "$dir"
  local name="snapflow.ico"
  if [[ "$variant" == "dark" ]]; then
    name="snapflow-dark.ico"
  fi
  build_ico "$SRC_DIR/snapflow-$variant.svg" "$dir/$name" 16 24 32 48 64 128 256
}

build_macos_tray() {
  local dir="$OUT_DIR/tray/macos"
  mkdir -p "$dir"
  # 18 pt @1x and @2x template images; AppKit tints them for the menu bar.
  render "$SRC_DIR/snapflow-tray-template.svg" 18 "$dir/tray-template.png"
  render "$SRC_DIR/snapflow-tray-template.svg" 36 "$dir/tray-template@2x.png"
}

build_windows_tray() {
  local dir="$OUT_DIR/tray/windows"
  mkdir -p "$dir"
  # tray-light is the porcelain mark for dark taskbars; tray-dark is the indigo mark for light taskbars.
  build_ico "$SRC_DIR/snapflow-tray-light.svg" "$dir/tray-light.ico" 16 20 24 32 48 64
  build_ico "$SRC_DIR/snapflow-tray-dark.svg" "$dir/tray-dark.ico" 16 20 24 32 48 64
}

build_linux_tray() {
  local variant master dir size
  for variant in light dark symbolic; do
    case "$variant" in
      light) master="$SRC_DIR/snapflow-tray-light.svg" ;;
      dark) master="$SRC_DIR/snapflow-tray-dark.svg" ;;
      symbolic) master="$SRC_DIR/snapflow-tray-template.svg" ;;
    esac
    dir="$OUT_DIR/tray/linux/$variant"
    mkdir -p "$dir"
    for size in 16 22 24 32 48 64; do
      render "$master" "$size" "$dir/$size.png"
    done
  done
}

build_macos_app_icns light
build_macos_app_icns dark
build_windows_app_ico light
build_windows_app_ico dark
build_linux_app_pngs
build_macos_tray
build_windows_tray
build_linux_tray

echo "icons written to $OUT_DIR"
