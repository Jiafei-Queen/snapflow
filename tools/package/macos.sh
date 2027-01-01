#!/usr/bin/env bash
# Assemble SnapFlow.app from the release binary and icon assets.
#
# Ad-hoc signing is used for local builds. Set SNAPFLOW_SIGN_IDENTITY (or pass
# --identity) to sign with a Developer ID certificate and hardened runtime.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

APP_NAME="SnapFlow"
BIN_NAME="snapflow"
BUNDLE_ID="org.jiafeiown.snapflow"
MIN_MACOS="14.0"
OUT_DIR="$REPO_ROOT/dist"
BUILD=1
SIGN_IDENTITY="${SNAPFLOW_SIGN_IDENTITY:-}"
BUILD_NUMBER="${SNAPFLOW_BUILD_NUMBER:-}"

usage() {
  cat <<'EOF'
Usage: macos.sh [--no-build] [--out DIR] [--identity IDENTITY]

Options:
  --no-build          Use the existing target/release/snapflow binary
  --out DIR           Output directory for SnapFlow.app (default: dist/)
  --identity IDENTITY Developer ID identity for codesign; implies hardened
                      runtime and timestamp (default: ad-hoc if unset)
  -h, --help          Show this help

Environment:
  SNAPFLOW_SIGN_IDENTITY  Default signing identity
  SNAPFLOW_BUILD_NUMBER   CFBundleVersion (default: package version)

Outputs:
  <out>/SnapFlow.app with Info.plist, target/release/snapflow, and AppIcon.icns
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
    --identity)
      [[ $# -ge 2 ]] || { echo "error: --identity requires a value" >&2; exit 2; }
      SIGN_IDENTITY="$2"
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

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: macOS app bundles can only be assembled on macOS" >&2
  exit 1
fi
for cmd in codesign plutil; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "error: '$cmd' not found" >&2
    exit 1
  fi
done

# Read the package version from the [package] section of Cargo.toml.
VERSION="$(awk -F'"' '
  /^\[package\]/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version[[:space:]]*=/ { print $2; exit }
' "$REPO_ROOT/Cargo.toml")"
if [[ -z "$VERSION" ]]; then
  echo "error: failed to read package version from Cargo.toml" >&2
  exit 1
fi
BUILD_NUMBER="${BUILD_NUMBER:-$VERSION}"

if [[ "$BUILD" -eq 1 ]]; then
  (cd "$REPO_ROOT" && cargo build --release)
fi

BIN="$REPO_ROOT/target/release/$BIN_NAME"
ICON="$REPO_ROOT/assets/icons/app/macos/SnapFlow.icns"
[[ -x "$BIN" ]] || { echo "error: release binary not found: $BIN (run without --no-build)" >&2; exit 1; }
[[ -f "$ICON" ]] || { echo "error: icon not found: $ICON" >&2; exit 1; }

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
APP="$OUT_DIR/$APP_NAME.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$BIN" "$APP/Contents/MacOS/$BIN_NAME"
cp "$ICON" "$APP/Contents/Resources/AppIcon.icns"

# LSUIElement keeps SnapFlow out of the Dock; the console is opened from the
# menu bar item, matching the runtime Accessory activation policy.
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>$APP_NAME</string>
  <key>CFBundleExecutable</key>
  <string>$BIN_NAME</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>$BUNDLE_ID</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>$APP_NAME</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>$VERSION</string>
  <key>CFBundleVersion</key>
  <string>$BUILD_NUMBER</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.productivity</string>
  <key>LSEnvironment</key>
  <dict>
    <key>SNAPFLOW_DESKTOP_LAUNCH</key>
    <string>1</string>
  </dict>
  <key>LSMinimumSystemVersion</key>
  <string>$MIN_MACOS</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist" >/dev/null

if [[ -n "$SIGN_IDENTITY" ]]; then
  codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$APP"
else
  codesign --force --sign - "$APP"
  echo "note: ad-hoc signed; macOS may reset screen recording permission after a rebuild"
fi
codesign --verify --strict "$APP"

echo "built $APP ($BUNDLE_ID $VERSION)"
