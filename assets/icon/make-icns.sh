#!/bin/sh
# Regenerates AppIcon.icns from rightmand.svg.
#
# Uses only tools that ship with macOS: `sips` rasterises the SVG and
# `iconutil` packs the iconset. The result is committed, so building
# RightMand never requires running this script; run it after editing the SVG.
#
#   ./assets/icon/make-icns.sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
svg="$here/rightmand.svg"
out="$here/AppIcon.icns"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
iconset="$work/AppIcon.iconset"
mkdir "$iconset"

# One master render, then exact downscales: small sizes stay crisp and every
# size comes from identical artwork.
master="$work/master.png"
sips -s format png "$svg" --out "$master" >/dev/null
if [ "$(sips -g pixelWidth "$master" | awk '/pixelWidth/ {print $2}')" != "1024" ]; then
    echo "error: sips did not render $svg at 1024 px" >&2
    exit 1
fi

for size in 16 32 128 256 512; do
    double=$((size * 2))
    sips -z "$size" "$size" "$master" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    sips -z "$double" "$double" "$master" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done

iconutil --convert icns --output "$out" "$iconset"
echo "wrote $out"
