#!/bin/sh
# Install the 24x24 pixel-art PNGs used by the main menu.
#
# The launcher never decodes the source files at runtime: these PNGs are
# embedded with include_bytes! and `TileIcon::rgba` upscales them x3 with
# nearest-neighbour filtering, so the pixel-art edges stay crisp. Re-run this
# script whenever the assets in `assets/pixel icons/` change.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
SRC="$ROOT/assets/pixel icons"
OUT="$ROOT/crates/start-gfx/assets/icons/tiles"

mkdir -p "$OUT"

install_icon() {
    src=$1
    dst=$2
    if [ ! -f "$SRC/$src" ]; then
        echo "error: missing PNG: $SRC/$src" >&2
        exit 1
    fi
    cp "$SRC/$src" "$OUT/$dst"
    printf '  %s\n' "$dst"
}

echo "==> installing main-menu pixel icons"
install_icon "Games.png"         tile-games.png
install_icon "Resent Games.png"  tile-recent-games.png
install_icon "Settings.png"      tile-settings.png
install_icon "Customize.png"     tile-customize.png
install_icon "wifi.png"          tile-wifi.png
install_icon "wifi-off.png"      tile-wifi-off.png
install_icon "bluetooth.png"     tile-bluetooth.png
install_icon "bluetooth-off.png" tile-bluetooth-off.png
install_icon "Reset.png"         tile-reboot.png
install_icon "Power off.png"     tile-power-off.png
echo "==> done: $OUT"
