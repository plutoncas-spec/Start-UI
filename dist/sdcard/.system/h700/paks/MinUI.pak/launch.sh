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

mkdir -p "$SYS/userdata" "$SD/Bios" "$SD/Roms" "$SD/Saves" "$SD/logs"
for system in \
    "Game Boy Advance (GBA)" \
    "Game Boy Color (GBC)" \
    "Game Boy (GB)" \
    "Nintendo (NES)" \
    "Super Nintendo (SNES)" \
    "Play Station (PS)" \
    "Sega Genesis (SG)"; do
    mkdir -p "$SD/Roms/$system"
done

export SYSTEM_PATH=$SYS
export USERDATA_PATH=$SYS/userdata
export LD_LIBRARY_PATH=$SYS/lib:/usr/lib:/usr/lib/aarch64-linux-gnu:/lib/aarch64-linux-gnu:${LD_LIBRARY_PATH:-}

exec "$SYSTEM_PATH/bin/start-ui" --device >>"$SD/logs/start-ui.log" 2>&1
