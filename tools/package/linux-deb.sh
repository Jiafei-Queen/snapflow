#!/usr/bin/env bash
# Build a SnapFlow Debian package from the release binary and desktop assets.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

PACKAGE_NAME="snapflow"
BIN_NAME="snapflow"
SUMMARY="Screenshot OCR and translation tool"
DESCRIPTION="SnapFlow captures a screen region, runs local OCR, copies recognized text to the clipboard, and translates selected text in a result window."
MAINTAINER="${SNAPFLOW_DEB_MAINTAINER:-Jiafei <cxkctrl1303@hotmail.com>}"
OUT_DIR="$REPO_ROOT/dist"
BUILD=1
VERSION=""
ARCH=""

usage() {
  cat <<'EOF'
Usage: linux-deb.sh [--no-build] [--out DIR] [--version VERSION]

Options:
  --no-build            Use the existing target/release/snapflow binary
  --out DIR             Output directory for the .deb (default: dist/)
  --version VERSION     Override package version (default: Cargo.toml version)
  -h, --help            Show this help

Environment:
  SNAPFLOW_DEB_MAINTAINER  Maintainer field for the package control file

Outputs:
  <out>/snapflow_<version>_<arch>.deb
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --no-build)
      BUILD=0
      shift
      ;;
    --out)
      [[ $# -ge 2 ]] || { echo "error: --out requires a directory" >&2; exit 2; }
      OUT_DIR="$2"
      shift 2
      ;;
    --version)
      [[ $# -ge 2 ]] || { echo "error: --version requires a value" >&2; exit 2; }
      VERSION="$2"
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

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "error: Debian packages can only be assembled on Linux" >&2
  exit 1
fi

for cmd in dpkg-deb dpkg-shlibdeps; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "error: '$cmd' not found" >&2
    exit 1
  fi
done

if [[ -z "$VERSION" ]]; then
  VERSION="$(awk -F'"' '
    /^\[package\]/ { in_pkg = 1; next }
    /^\[/ { in_pkg = 0 }
    in_pkg && /^version[[:space:]]*=/ { print $2; exit }
  ' "$REPO_ROOT/Cargo.toml")"
fi
if [[ -z "$VERSION" ]]; then
  echo "error: failed to determine package version" >&2
  exit 1
fi
if [[ ! "$VERSION" =~ ^[0-9][A-Za-z0-9.+:~-]*$ ]]; then
  echo "error: invalid Debian version: $VERSION" >&2
  exit 1
fi
if [[ -z "$ARCH" ]]; then
  ARCH="$(dpkg --print-architecture)"
fi

if [[ "$BUILD" -eq 1 ]]; then
  (cd "$REPO_ROOT" && cargo build --release)
fi

BIN="$REPO_ROOT/target/release/$BIN_NAME"
[[ -x "$BIN" ]] || { echo "error: release binary not found: $BIN (run without --no-build)" >&2; exit 1; }
for asset in \
  "$REPO_ROOT/assets/linux/snapflow.desktop" \
  "$REPO_ROOT/assets/icons/src/snapflow-light.svg" \
  "$REPO_ROOT/assets/icons/src/snapflow-tray-template.svg" \
  "$REPO_ROOT/README.md"; do
  [[ -f "$asset" ]] || { echo "error: required asset not found: $asset" >&2; exit 1; }
done
for size in 16 24 32 48 64 128 256 512; do
  asset="$REPO_ROOT/assets/icons/app/linux/${size}.png"
  [[ -f "$asset" ]] || { echo "error: required icon not found: $asset" >&2; exit 1; }
done

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/snapflow-deb.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT
PKG_ROOT="$WORK_DIR/root"
SHLIB_WORK="$WORK_DIR/shlibdeps"

umask 022
install -D -m 0755 "$BIN" "$PKG_ROOT/usr/bin/$BIN_NAME"
install -D -m 0644 \
  "$REPO_ROOT/assets/linux/snapflow.desktop" \
  "$PKG_ROOT/usr/share/applications/snapflow.desktop"
if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$PKG_ROOT/usr/share/applications/snapflow.desktop"
fi
for size in 16 24 32 48 64 128 256 512; do
  install -D -m 0644 \
    "$REPO_ROOT/assets/icons/app/linux/${size}.png" \
    "$PKG_ROOT/usr/share/icons/hicolor/${size}x${size}/apps/snapflow.png"
done
install -D -m 0644 \
  "$REPO_ROOT/assets/icons/src/snapflow-light.svg" \
  "$PKG_ROOT/usr/share/icons/hicolor/scalable/apps/snapflow.svg"
install -D -m 0644 \
  "$REPO_ROOT/assets/icons/src/snapflow-tray-template.svg" \
  "$PKG_ROOT/usr/share/icons/hicolor/symbolic/apps/snapflow-symbolic.svg"
install -D -m 0644 \
  "$REPO_ROOT/README.md" \
  "$PKG_ROOT/usr/share/doc/snapflow/README.md"

mkdir -p "$SHLIB_WORK/debian/$PACKAGE_NAME/usr/bin"
cp "$BIN" "$SHLIB_WORK/debian/$PACKAGE_NAME/usr/bin/$BIN_NAME"
cat > "$SHLIB_WORK/debian/control" <<EOF
Source: $PACKAGE_NAME
Section: utils
Priority: optional
Maintainer: $MAINTAINER

Package: $PACKAGE_NAME
Architecture: $ARCH
Description: $SUMMARY
 $DESCRIPTION
EOF
if ! SHLIB_OUTPUT="$(cd "$SHLIB_WORK" && dpkg-shlibdeps -O "debian/$PACKAGE_NAME/usr/bin/$BIN_NAME" 2>"$SHLIB_WORK/shlibdeps.err")"; then
  cat "$SHLIB_WORK/shlibdeps.err" >&2
  exit 1
fi
SHLIB_DEPS="$(printf '%s\n' "$SHLIB_OUTPUT" | sed -n 's/^shlibs:Depends=//p')"
if [[ -z "$SHLIB_DEPS" ]]; then
  echo "error: failed to determine shared library dependencies" >&2
  cat "$SHLIB_WORK/shlibdeps.err" >&2
  exit 1
fi

mkdir -p "$PKG_ROOT/DEBIAN"
INSTALLED_SIZE="$(du -sk "$PKG_ROOT/usr" | awk '{ print $1 }')"
cat > "$PKG_ROOT/DEBIAN/control" <<EOF
Package: $PACKAGE_NAME
Version: $VERSION
Section: utils
Priority: optional
Architecture: $ARCH
Maintainer: $MAINTAINER
Installed-Size: $INSTALLED_SIZE
Depends: $SHLIB_DEPS
Recommends: xdg-desktop-portal, xdg-desktop-portal-kde
Description: $SUMMARY
 $DESCRIPTION
EOF

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
DEB_PATH="$OUT_DIR/${PACKAGE_NAME}_${VERSION}_${ARCH}.deb"
dpkg-deb --root-owner-group -Zxz --build "$PKG_ROOT" "$DEB_PATH" >/dev/null

echo "built $DEB_PATH ($PACKAGE_NAME $VERSION $ARCH)"
