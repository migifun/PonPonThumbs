#!/bin/sh
# Rebuilds every app icon from the two SVGs in src-tauri/icons/source/ (macOS only:
# needs iconutil). Run from the repository root: sh scripts/make-icons.sh
#
# icon.svg       - the main design on Apple's 1024 grid (824 body, shadow, edge line)
# icon-small.svg - the same design filling the square with a firmer edge, for
#                  Windows (.ico, tiles) and the 16/32 px Mac sizes, where the
#                  Mac margins would leave the P too small to read.
set -eu
src=src-tauri/icons/source
out=src-tauri/icons
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# (with -p, `tauri icon` writes only those PNG sizes)
npx tauri icon "$src/icon.svg" -o "$tmp/main" >/dev/null 2>&1
npx tauri icon "$src/icon-small.svg" -o "$tmp/small" >/dev/null 2>&1
npx tauri icon "$src/icon-small.svg" -o "$tmp/smallpng" -p 16 -p 32 -p 64 >/dev/null 2>&1

# PNGs (Linux, window icon) from the main design; Windows files from the small one.
for f in 32x32.png 128x128.png 128x128@2x.png icon.png; do cp "$tmp/main/$f" "$out/$f"; done
cp "$tmp/small/icon.ico" "$out/icon.ico"
for f in "$tmp"/small/Square*Logo.png "$tmp/small/StoreLogo.png"; do cp "$f" "$out/"; done

# .icns: Apple's grid from 128 px up, the small design below that.
set_dir="$tmp/icon.iconset"
mkdir "$set_dir"
cp "$tmp/smallpng/16x16.png" "$set_dir/icon_16x16.png"
cp "$tmp/smallpng/32x32.png" "$set_dir/icon_16x16@2x.png"
cp "$tmp/smallpng/32x32.png" "$set_dir/icon_32x32.png"
cp "$tmp/smallpng/64x64.png" "$set_dir/icon_32x32@2x.png"
npx tauri icon "$src/icon.svg" -o "$tmp/big" -p 128 -p 256 -p 512 -p 1024 >/dev/null 2>&1
cp "$tmp/big/128x128.png" "$set_dir/icon_128x128.png"
cp "$tmp/big/256x256.png" "$set_dir/icon_128x128@2x.png"
cp "$tmp/big/256x256.png" "$set_dir/icon_256x256.png"
cp "$tmp/big/512x512.png" "$set_dir/icon_256x256@2x.png"
cp "$tmp/big/512x512.png" "$set_dir/icon_512x512.png"
cp "$tmp/big/1024x1024.png" "$set_dir/icon_512x512@2x.png"
iconutil -c icns "$set_dir" -o "$out/icon.icns"
echo "icons written to $out"
