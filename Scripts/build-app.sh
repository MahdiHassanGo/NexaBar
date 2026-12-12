#!/bin/bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

VERSION="${VERSION:-5.3.0}"
BUILD_NUMBER="${BUILD_NUMBER:-15}"
APP_DIR="$ROOT/dist/NexaBar.app"

printf "\n▸ Building NexaBar %s (Rust)\n" "$VERSION"

if [[ "${UNIVERSAL_BUILD:-0}" == "1" ]] && command -v rustup >/dev/null 2>&1; then
  rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null 2>&1 || true
  cargo build --release --target aarch64-apple-darwin
  cargo build --release --target x86_64-apple-darwin
  mkdir -p "$ROOT/target/universal-release"
  lipo -create \
    "$ROOT/target/aarch64-apple-darwin/release/NexaBar" \
    "$ROOT/target/x86_64-apple-darwin/release/NexaBar" \
    -output "$ROOT/target/universal-release/NexaBar"
  BIN_PATH="$ROOT/target/universal-release/NexaBar"
else
  cargo build --release
  BIN_PATH="$ROOT/target/release/NexaBar"
fi

rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$BIN_PATH" "$APP_DIR/Contents/MacOS/NexaBar"
cp "$ROOT/Resources/Info.plist" "$APP_DIR/Contents/Info.plist"

if [[ -f "$ROOT/AppIcon.icns" ]]; then
  cp "$ROOT/AppIcon.icns" "$APP_DIR/Contents/Resources/AppIcon.icns"
fi
if [[ -f "$ROOT/Resources/AppIcon.png" ]]; then
  cp "$ROOT/Resources/AppIcon.png" "$APP_DIR/Contents/Resources/AppIcon.png"
fi
if [[ -f "$ROOT/Resources/nexabarlogo.png" ]]; then
  cp "$ROOT/Resources/nexabarlogo.png" "$APP_DIR/Contents/Resources/nexabarlogo.png"
fi

if [[ ! -f "$APP_DIR/Contents/Resources/AppIcon.icns" && -f "$ROOT/Resources/AppIcon.png" ]]; then
  ICONSET="$ROOT/dist/NexaBar.iconset"
  mkdir -p "$ICONSET"
  for SIZE in 16 32 128 256 512; do
    sips -z "$SIZE" "$SIZE" "$ROOT/Resources/AppIcon.png" --out "$ICONSET/icon_${SIZE}x${SIZE}.png" >/dev/null
    RETINA=$((SIZE * 2))
    sips -z "$RETINA" "$RETINA" "$ROOT/Resources/AppIcon.png" --out "$ICONSET/icon_${SIZE}x${SIZE}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$APP_DIR/Contents/Resources/AppIcon.icns"
  rm -rf "$ICONSET"
fi

/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP_DIR/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $BUILD_NUMBER" "$APP_DIR/Contents/Info.plist"

if [[ -n "${SIGNING_IDENTITY:-}" ]]; then
  printf "▸ Signing with Developer ID: %s\n" "$SIGNING_IDENTITY"
  codesign --force --deep --options runtime --timestamp --sign "$SIGNING_IDENTITY" "$APP_DIR"
else
  printf "▸ Applying ad-hoc signature for local testing\n"
  codesign --force --deep --sign - "$APP_DIR"
fi

printf "✓ App created: %s\n" "$APP_DIR"
printf "  Run it with: open \"%s\"\n\n" "$APP_DIR"
