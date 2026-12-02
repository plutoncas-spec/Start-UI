#!/bin/sh
# Rasterize the 24x24 Lucide SVGs used by the main menu into 64x64 RGBA PNGs.
#
# The launcher never parses SVG at runtime: these PNGs are embedded with
# include_bytes! and tinted from their alpha channel by `draw_rgba_icon`.
# Re-run this script whenever the source SVGs change.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
SRC=${SRC:-"$ROOT/assets/icons"}
OUT="$ROOT/crates/start-gfx/assets/icons/tiles"
SIZE=${SIZE:-64}

if ! command -v rsvg-convert >/dev/null 2>&1; then
    echo "error: rsvg-convert is required (install librsvg2-bin)" >&2
    exit 1
fi

mkdir -p "$OUT"

render() {
    src=$1
    dst=$2
    if [ ! -f "$SRC/$src" ]; then
        echo "error: missing SVG: $SRC/$src" >&2
        exit 1
    fi
    # Lucide uses stroke="currentColor"; librsvg defaults it to black. Only the
    # alpha channel matters because the renderer recolours every pixel.
    rsvg-convert -w "$SIZE" -h "$SIZE" -o "$OUT/$dst" "$SRC/$src"
    printf '  %s\n' "$dst"
}

echo "==> rasterizing main-menu icons (${SIZE}x${SIZE})"
render "Games.svg"         tile-games.png
render "Resent Games.svg"  tile-recent-games.png
render "Settings.svg"      tile-settings.png
render "Customize.svg"     tile-customize.png
render "wifi.svg"          tile-wifi.png
render "wifi-off.svg"      tile-wifi-off.png
render "bluetooth.svg"     tile-bluetooth.png
render "bluetooth-off.svg" tile-bluetooth-off.png
render "Reset.svg"         tile-reboot.png
render "Power off.svg"     tile-power-off.png
echo "==> done: $OUT"
