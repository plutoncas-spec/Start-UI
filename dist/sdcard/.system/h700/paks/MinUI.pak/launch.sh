#!/bin/sh
# Minimal BaseOS 1.4.0 handoff: one exec into the native Rust launcher.
set -u

SD=/mnt/sdcard
SYS=$SD/.system/h700
COMPAT=/mnt/SDCARD

mkdir -p "$SD"
if [ -L "$COMPAT" ] && [ ! -d "$COMPAT" ]; then
    rm -f "$COMPAT"
fi
if [ ! -e "$COMPAT" ]; then
    ln -s "$SD" "$COMPAT" 2>/dev/null || :
fi
mkdir -p "$COMPAT"

mkdir -p "$SYS/userdata" "$SD/Bios" "$SD/Roms" "$SD/Saves" "$SD/States" "$SD/logs"
for system in \
    "Game Boy Advance (GBA)" \
    "Game Boy Color (GBC)" \
    "Game Boy (GB)" \
    "Nintendo (NES)" \
    "Super Nintendo (SNES)" \
    "Play Station (PS)" \
    "Sega Genesis (SG)"; do
    mkdir -p "$SD/Roms/$system"
    mkdir -p "$SD/Roms/$system/Covers"
done
# Legacy leftovers: empty short folders from earlier installs.
# rmdir only removes completely empty directories (never ROMs).
for tag in GB GBC GBA NES SNES MD PS; do
    rmdir "$SD/Roms/$tag" 2>/dev/null || true
done

export SYSTEM_PATH=$SYS
export USERDATA_PATH=$SYS/userdata
export LD_LIBRARY_PATH=$SYS/lib:/usr/lib:/usr/lib/aarch64-linux-gnu:/lib/aarch64-linux-gnu:${LD_LIBRARY_PATH:-}

# Install/update: if a package sits at the root, install it and
# re-exec this same launch.sh now without the zip (Start-UI --device).
if [ -f "$SD/StartUI.zip" ]; then
    exec "$SYSTEM_PATH/bin/start-ui" --install "$SD/StartUI.zip"
fi

exec "$SYSTEM_PATH/bin/start-ui" --device >>"$SD/logs/start-ui.log" 2>&1
