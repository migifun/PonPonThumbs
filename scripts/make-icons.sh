#!/bin/sh
# Rebuilds every app icon from the SVGs in src-tauri/icons/source/ (macOS only:
# needs iconutil and python3). Run from the repository root after `npm ci`:
#   sh scripts/make-icons.sh
#
# icon.svg       - the main design on Apple's 1024 grid (824 body, shadow, edge line)
# icon-small.svg - the same design filling the square with a firmer edge, for
#                  Windows (.ico, tiles) and the 32 px sizes, where the Mac margins
#                  would leave the P too small to read.
# icon-tiny.svg  - icon-small with a ~1 px dark edge at 16 px, for 16 and 24 px,
#                  so the white icon still has an outline on a white background.
set -eu
src=src-tauri/icons/source
out=src-tauri/icons
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# `--no-install`: use the project's @tauri-apps/cli, never fetch another package.
# Its progress and error messages both go to stderr and stay visible. With -p, only those PNG sizes are written.
icon() { npx --no-install tauri icon "$@" >/dev/null; }
icon "$src/icon.svg" -o "$tmp/main"
icon "$src/icon.svg" -o "$tmp/big" -p 128 -p 256 -p 512 -p 1024
icon "$src/icon-small.svg" -o "$tmp/small"
icon "$src/icon-small.svg" -o "$tmp/smallpng" -p 32 -p 48 -p 64 -p 256
icon "$src/icon-tiny.svg" -o "$tmp/tiny" -p 16 -p 24

# PNGs (Linux, window icon): the main design, except 32 px (small design).
for f in 128x128.png 128x128@2x.png icon.png; do cp "$tmp/main/$f" "$out/$f"; done
cp "$tmp/smallpng/32x32.png" "$out/32x32.png"
# Windows tiles (appx): the small design.
for f in "$tmp"/small/Square*Logo.png "$tmp/small/StoreLogo.png"; do cp "$f" "$out/"; done

# .ico with PNG entries: 16/24 tiny, 32-256 small.
python3 - "$out/icon.ico" "$tmp/tiny/16x16.png" "$tmp/tiny/24x24.png" \
  "$tmp/smallpng/32x32.png" "$tmp/smallpng/48x48.png" "$tmp/smallpng/64x64.png" "$tmp/smallpng/256x256.png" <<'EOF'
import struct, sys
dst, pngs = sys.argv[1], [open(p, 'rb').read() for p in sys.argv[2:]]
head = struct.pack('<HHH', 0, 1, len(pngs))
off = 6 + 16 * len(pngs)
dirs = b''
for d in pngs:
    w, h = struct.unpack('>II', d[16:24])  # PNG IHDR
    dirs += struct.pack('<BBBBHHII', w % 256, h % 256, 0, 0, 1, 32, len(d), off)
    off += len(d)
open(dst, 'wb').write(head + dirs + b''.join(pngs))
EOF

# .icns: Apple's grid from 128 px up, the small/tiny designs below that.
set_dir="$tmp/icon.iconset"
mkdir "$set_dir"
cp "$tmp/tiny/16x16.png" "$set_dir/icon_16x16.png"
cp "$tmp/smallpng/32x32.png" "$set_dir/icon_16x16@2x.png"
cp "$tmp/smallpng/32x32.png" "$set_dir/icon_32x32.png"
cp "$tmp/smallpng/64x64.png" "$set_dir/icon_32x32@2x.png"
cp "$tmp/big/128x128.png" "$set_dir/icon_128x128.png"
cp "$tmp/big/256x256.png" "$set_dir/icon_128x128@2x.png"
cp "$tmp/big/256x256.png" "$set_dir/icon_256x256.png"
cp "$tmp/big/512x512.png" "$set_dir/icon_256x256@2x.png"
cp "$tmp/big/512x512.png" "$set_dir/icon_512x512.png"
cp "$tmp/big/1024x1024.png" "$set_dir/icon_512x512@2x.png"
iconutil -c icns "$set_dir" -o "$out/icon.icns"
echo "icons written to $out"
