#!/bin/sh
# Builds dist/RightMand.app: a release binary (universal by default), the
# Info.plist, the icon and a code signature.
#
#   scripts/bundle.sh            universal: arm64 + x86_64
#   scripts/bundle.sh --native   this Mac's architecture only (faster)
#
# Environment:
#   CODESIGN_IDENTITY   signing identity. Defaults to the "RightMand Local
#                       Signing" certificate made by scripts/make-signing-cert.sh
#                       when your keychain has it, otherwise to "-" (ad-hoc).
#
# An ad-hoc signature is tied to the exact binary, so macOS treats every
# rebuild as a new app: Accessibility has to be granted again after each one.
# A stable identity (the local certificate, or a Developer ID) keeps the
# grant across rebuilds.
set -eu

local_identity="RightMand Local Signing"

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

mode=universal
case "${1:-}" in
    "") ;;
    --native) mode=native ;;
    -h | --help)
        sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'
        exit 0
        ;;
    *)
        echo "error: unknown argument '$1' (try --help)" >&2
        exit 2
        ;;
esac

if [ "$(uname -s)" != "Darwin" ]; then
    echo "error: RightMand can only be built on macOS" >&2
    exit 1
fi

# Matches LSMinimumSystemVersion in assets/Info.plist.
export MACOSX_DEPLOYMENT_TARGET=13.0

version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml)
if [ -z "$version" ]; then
    echo "error: could not read the version from Cargo.toml" >&2
    exit 1
fi

app="dist/RightMand.app"
binary="$app/Contents/MacOS/rightmand"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

if [ "$mode" = universal ]; then
    for target in aarch64-apple-darwin x86_64-apple-darwin; do
        if ! rustup target list --installed 2>/dev/null | grep -qx "$target"; then
            echo "error: Rust target $target is not installed." >&2
            echo "       Run: rustup target add $target   (or use --native)" >&2
            exit 1
        fi
        cargo build --release --locked -p rightmand-app --target "$target"
    done
    lipo -create \
        target/aarch64-apple-darwin/release/rightmand \
        target/x86_64-apple-darwin/release/rightmand \
        -output "$binary"
else
    cargo build --release --locked -p rightmand-app
    cp target/release/rightmand "$binary"
fi

sed "s/__VERSION__/$version/g" assets/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist" >/dev/null
printf 'APPL????' > "$app/Contents/PkgInfo"

if [ ! -f assets/icon/AppIcon.icns ]; then
    assets/icon/make-icns.sh
fi
cp assets/icon/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"

identity="${CODESIGN_IDENTITY:-}"
if [ -z "$identity" ]; then
    if security find-certificate -c "$local_identity" >/dev/null 2>&1; then
        identity="$local_identity"
    else
        identity="-"
    fi
fi
codesign --force --sign "$identity" \
    --identifier dev.rightmand.RightMand "$app"
codesign --verify --strict "$app"

size=$(stat -f %z "$binary")
echo
echo "Built $app (version $version)"
echo "  architectures: $(lipo -archs "$binary")"
echo "  binary size:   $((size / 1024)) KiB"
if [ "$identity" = "-" ]; then
    echo "  signature:     ad-hoc (Accessibility must be re-granted after each build;"
    echo "                 run scripts/make-signing-cert.sh once to avoid that)"
else
    echo "  signature:     $identity"
fi
echo
echo "Install with:  cp -R $app /Applications/"
