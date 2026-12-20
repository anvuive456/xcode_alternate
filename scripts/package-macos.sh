#!/usr/bin/env bash
# Builds "Alternate Xcode.app" and a DMG in dist/.
#
#   scripts/package-macos.sh [--arch universal|arm64|x86_64] [--no-dmg]
#
# Signing and notarization are optional and read from the environment:
#   MACOS_SIGNING_IDENTITY   "Developer ID Application: …" (default: ad hoc "-")
#   NOTARY_KEYCHAIN_PROFILE  profile saved with `xcrun notarytool store-credentials`
#   APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD   instead of a keychain profile
#   BUNDLE_ID                default dev.alternatexcode.app
#   BUILD_NUMBER             default: number of commits
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

APP_NAME="Alternate Xcode"
EXECUTABLE="alternate_xcode"
BUNDLE_ID="${BUNDLE_ID:-dev.alternatexcode.app}"
MIN_MACOS="13.0"
ARCH="universal"
MAKE_DMG=1

while [[ $# -gt 0 ]]; do
    case "$1" in
        --arch) ARCH="$2"; shift 2 ;;
        --no-dmg) MAKE_DMG=0; shift ;;
        -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
        *) echo "Unknown option: $1" >&2; exit 2 ;;
    esac
done

case "$ARCH" in
    universal) TARGETS=(aarch64-apple-darwin x86_64-apple-darwin) ;;
    arm64) TARGETS=(aarch64-apple-darwin) ;;
    x86_64) TARGETS=(x86_64-apple-darwin) ;;
    *) echo "--arch must be universal, arm64 or x86_64" >&2; exit 2 ;;
esac

VERSION="$(awk -F'"' '/^version *=/ { print $2; exit }' Cargo.toml)"
BUILD_NUMBER="${BUILD_NUMBER:-$(git rev-list --count HEAD 2>/dev/null || echo 1)}"
IDENTITY="${MACOS_SIGNING_IDENTITY:--}"
DIST="$ROOT/dist"
WORK="$DIST/work"
APP="$DIST/$APP_NAME.app"

step() { printf '\n==> %s\n' "$*"; }

step "Checking tools"
for tool in cargo rustup xcrun codesign iconutil hdiutil lipo; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done
# GPUI compiles its Metal shaders at build time, which needs full Xcode.
xcrun --find metal >/dev/null 2>&1 || {
    echo "The Metal compiler was not found. Install Xcode and run: sudo xcode-select -s /Applications/Xcode.app" >&2
    exit 1
}

step "Building $APP_NAME $VERSION ($BUILD_NUMBER) for $ARCH"
export MACOSX_DEPLOYMENT_TARGET="$MIN_MACOS"
BINARIES=()
for target in "${TARGETS[@]}"; do
    rustup target list --installed | grep -qx "$target" || rustup target add "$target"
    cargo build --release --locked --target "$target"
    BINARIES+=("$ROOT/target/$target/release/$EXECUTABLE")
done

rm -rf "$WORK" "$APP"
mkdir -p "$WORK" "$APP/Contents/MacOS" "$APP/Contents/Resources"

if [[ ${#BINARIES[@]} -gt 1 ]]; then
    lipo -create -output "$APP/Contents/MacOS/$EXECUTABLE" "${BINARIES[@]}"
else
    cp "${BINARIES[0]}" "$APP/Contents/MacOS/$EXECUTABLE"
fi

sed -e "s/@BUNDLE_ID@/$BUNDLE_ID/" \
    -e "s/@VERSION@/$VERSION/" \
    -e "s/@BUILD@/$BUILD_NUMBER/" \
    -e "s/@MIN_MACOS@/$MIN_MACOS/" \
    packaging/macos/Info.plist > "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist" >/dev/null
printf 'APPL????' > "$APP/Contents/PkgInfo"

step "Drawing the app icon"
xcrun swift packaging/macos/make_icon.swift "$WORK/AppIcon.iconset"
iconutil -c icns "$WORK/AppIcon.iconset" -o "$APP/Contents/Resources/AppIcon.icns"

step "Signing with identity: $IDENTITY"
if [[ "$IDENTITY" == "-" ]]; then
    codesign --force --sign - --entitlements packaging/macos/entitlements.plist "$APP"
else
    codesign --force --options runtime --timestamp \
        --entitlements packaging/macos/entitlements.plist \
        --sign "$IDENTITY" "$APP"
fi
codesign --verify --strict --verbose=2 "$APP"

if [[ $MAKE_DMG -eq 0 ]]; then
    rm -rf "$WORK"
    step "Done: $APP"
    exit 0
fi

DMG="$DIST/Alternate-Xcode-$VERSION-$ARCH.dmg"
step "Creating $(basename "$DMG")"
STAGE="$WORK/dmg"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
rm -f "$DMG"
hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE" -fs HFS+ -format UDZO -ov "$DMG" >/dev/null
if [[ "$IDENTITY" != "-" ]]; then
    codesign --force --timestamp --sign "$IDENTITY" "$DMG"
fi

notarize() {
    if [[ -n "${NOTARY_KEYCHAIN_PROFILE:-}" ]]; then
        xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY_KEYCHAIN_PROFILE" --wait
    else
        xcrun notarytool submit "$DMG" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
            --password "$APPLE_APP_PASSWORD" --wait
    fi
    xcrun stapler staple "$DMG"
}

if [[ "$IDENTITY" != "-" ]] && [[ -n "${NOTARY_KEYCHAIN_PROFILE:-}" || ( -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ) ]]; then
    step "Notarizing"
    notarize
else
    echo "Skipping notarization (needs a Developer ID identity and notary credentials)."
fi

rm -rf "$WORK"
(cd "$DIST" && shasum -a 256 "$(basename "$DMG")" | tee "$(basename "$DMG").sha256")
step "Done: $DMG"
