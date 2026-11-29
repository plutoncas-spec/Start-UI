#!/bin/sh
# Build a self-contained BaseOS 1.4.0 SD card tree for the Anbernic RG34XX.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
DIST="$ROOT/dist/sdcard"
TARGET=aarch64-unknown-linux-gnu
BIN="$ROOT/target/$TARGET/device/start-ui"
NEXTUI=${NEXTUI:-$(CDPATH= cd -- "$ROOT/../NextUI" 2>/dev/null && pwd || printf '%s' "$ROOT/../NextUI")}
NEXTUI_SYSTEM="$NEXTUI/build/SYSTEM/h700"
NEXTUI_RES="$NEXTUI/build/SYSTEM/res"
MENU_FONT="$ROOT/assets/fonts/PressStart2P-Regular.ttf"
# The only cores shipped are these six. Any other *_libretro.so or README in
# the NextUI build tree or in a previous package is deliberately discarded.
ALLOWED_CORES="gambatte_libretro.so fceumm_libretro.so mgba_libretro.so pcsx_rearmed_libretro.so picodrive_libretro.so snes9x_libretro.so"
SYSTEM_FOLDERS="Game Boy Advance (GBA)|Game Boy Color (GBC)|Game Boy (GB)|Nintendo (NES)|Super Nintendo (SNES)|Play Station (PS)|Sega Genesis (SG)"

for required in "$NEXTUI_SYSTEM/bin/minarch.elf" "$NEXTUI_SYSTEM/lib" \
    "$NEXTUI_SYSTEM/shaders" "$NEXTUI_RES" "$MENU_FONT"; do
    if [ ! -e "$required" ]; then
        echo "error: missing NextUI runtime resource: $required" >&2
        echo "       set NEXTUI=/path/to/NextUI when running this script" >&2
        exit 1
    fi
done

echo "==> building start-ui ($TARGET, device profile)"
# lld prints non-actionable linker_messages for rustc's default -O1/-m args;
# silence only that lint so a clean cross build stays warning-free.
CC_aarch64_unknown_linux_gnu=${CC_aarch64_unknown_linux_gnu:-/tmp/opencode/aarch64-linux-gnu-zigcc} \
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER:-/tmp/opencode/aarch64-linux-gnu-zigcc} \
RUSTFLAGS="${RUSTFLAGS:-"-C target-cpu=cortex-a53 -C link-arg=-fuse-ld=lld -C link-arg=-Wl,-m,aarch64linux -A linker_messages"}" \
cargo build --manifest-path "$ROOT/Cargo.toml" \
    --profile device --target "$TARGET" \
    -p start-app --no-default-features --features device

# Preserve only user-owned content before replacing the generated tree. Keep
# the backup on failure so a failed rebuild never destroys ROMs or saves.
BACKUP="$ROOT/dist/.package-backup"
PREVIOUS="$ROOT/dist/.package-backup.previous"
rm -rf "$PREVIOUS"
if [ -d "$BACKUP" ]; then
    mv "$BACKUP" "$PREVIOUS"
fi
mkdir -p "$BACKUP"

copy_persisted() {
    from=$1
    for pair in \
        "Roms:Roms" \
        ".media:media" \
        "Wallpapers:Wallpapers" \
        "Bios:Bios" \
        "Saves:Saves" \
        "States:States" \
        ".system/h700/userdata:userdata"; do
        src=${pair%%:*}
        name=${pair#*:}
        if [ -d "$from/$src" ]; then
            mkdir -p "$BACKUP/$name"
            cp -rL "$from/$src/." "$BACKUP/$name/"
        fi
    done
}

copy_persisted "$PREVIOUS"
copy_persisted "$DIST"

echo "==> creating $DIST"
rm -rf "$DIST"
mkdir -p "$DIST/.system/h700/bin" \
    "$DIST/.system/h700/cores" \
    "$DIST/.system/h700/lib" \
    "$DIST/.system/h700/shaders" \
    "$DIST/.system/h700/userdata" \
    "$DIST/.system/h700/paks/MinUI.pak" \
    "$DIST/.system/h700/bios" \
    "$DIST/.system/res" \
    "$DIST/.media" "$DIST/Wallpapers" \
    "$DIST/Roms" "$DIST/Bios" "$DIST/Saves" "$DIST/States" "$DIST/logs"

install -m 0755 "$BIN" "$DIST/.system/h700/bin/start-ui"
install -m 0755 "$NEXTUI_SYSTEM/bin/minarch.elf" \
    "$DIST/.system/h700/bin/minarch.elf"
install -m 0755 "$NEXTUI_SYSTEM/bin/governor.sh" \
    "$DIST/.system/h700/bin/governor.sh"

# NextUI/MinUI general wallpaper. User-owned images are restored below, so a
# repackage never overwrites a custom wallpaper.
install -m 0644 "$ROOT/assets/images/bg.png" "$DIST/.media/bg.png"

# FAT32-safe copies: no symlinks from the NextUI build tree.
cp -rL "$NEXTUI_SYSTEM/lib/." "$DIST/.system/h700/lib/"
cp -rL "$NEXTUI_SYSTEM/shaders/." "$DIST/.system/h700/shaders/"
cp -rL "$NEXTUI_RES/." "$DIST/.system/res/"
# minarch opens RES_PATH "/font1.ttf" at startup; ship the pixel font there
# as well as under its explicit name so both the shared theme and the menu
# resolve to Press Start 2P.
install -m 0644 "$MENU_FONT" "$DIST/.system/res/PressStart2P-Regular.ttf"
install -m 0644 "$MENU_FONT" "$DIST/.system/res/font1.ttf"
if [ -f "$NEXTUI_SYSTEM/system.cfg" ]; then
    install -m 0644 "$NEXTUI_SYSTEM/system.cfg" \
        "$DIST/.system/h700/system.cfg"
fi
# Restore ROMs, BIOSes, saves and userdata from the previous package. Cores
# are intentionally not restored: only the six allowed files are installed.
for pair in \
    "Roms:Roms" \
    "media:.media" \
    "Wallpapers:Wallpapers" \
    "Bios:Bios" \
    "Saves:Saves" \
    "States:States" \
    "userdata:.system/h700/userdata"; do
    name=${pair%%:*}
    dst=${pair#*:}
    if [ -d "$BACKUP/$name" ]; then
        cp -rL "$BACKUP/$name/." "$DIST/$dst/"
    fi
done

# BIOS del repo: copiar siempre sobre dist para que la SD tenga los archivos
# requeridos por los cores (gba_bios.bin, psxonpsp660.bin, etc.).
if [ -d "$ROOT/assets/bios" ]; then
    for bios in "$ROOT"/assets/bios/*; do
        [ -f "$bios" ] || continue
        install -m 0644 "$bios" "$DIST/Bios/$(basename "$bios")"
        install -m 0644 "$bios" "$DIST/.system/h700/bios/$(basename "$bios")"
    done
fi

# Per-system art is no longer drawn. Drop any images restored from older
# packages so only the general .media/bg.png wallpaper remains.
for media_dir in "$DIST"/Roms/*/.media; do
    [ -d "$media_dir" ] || continue
    rm -f "$media_dir/bg.png" "$media_dir/icon.png" "$media_dir/"'('*').png'
    rmdir "$media_dir" 2>/dev/null || :
done
for art in "$DIST"/.media/'('*').png' "$DIST/.media/icon.png"; do
    [ -f "$art" ] || continue
    rm -f "$art"
done

# Install exactly the six allowed cores from the NextUI build tree. Nothing
# from a previous package, CORES_SRC or the rest of that folder is copied.
rm -rf "$DIST/.system/h700/cores"
mkdir -p "$DIST/.system/h700/cores"
for core in $ALLOWED_CORES; do
    src="$NEXTUI_SYSTEM/cores/$core"
    if [ ! -f "$src" ]; then
        echo "error: missing required core: $src" >&2
        exit 1
    fi
    install -m 0644 "$src" "$DIST/.system/h700/cores/$core"
done

# Create the seven supported ROM folders even when the package starts empty.
old_ifs=$IFS
IFS='|'
for folder in $SYSTEM_FOLDERS; do
    IFS=$old_ifs
    mkdir -p "$DIST/Roms/$folder"
    IFS='|'
done
IFS=$old_ifs

cat > "$DIST/.system/h700/paks/MinUI.pak/launch.sh" <<'EOF'
#!/bin/sh
# Self-contained Start-UI boot loop for BaseOS 1.4.0 (RG34XX).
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

export PLATFORM=h700
export DEVICE=rg34xx
export RGXX_MODEL=RG34xx
export SDCARD_PATH=$SD
export BIOS_PATH=$SD/Bios
export ROMS_PATH=$SD/Roms
export SAVES_PATH=$SD/Saves
export CHEATS_PATH=$SD/Saves/cheats
export SYSTEM_PATH=$SYS
export CORES_PATH=$SYS/cores
export USERDATA_PATH=$SYS/userdata
export SHARED_USERDATA_PATH=$SYS/userdata/shared
export LOGS_PATH=$SD/logs
export HOME=$SYS/userdata
export PATH=$SYS/bin:/usr/bin:/bin:/usr/sbin:/sbin:$PATH
export LD_LIBRARY_PATH=$SYS/lib:/usr/lib:/usr/lib/aarch64-linux-gnu:/lib/aarch64-linux-gnu:${LD_LIBRARY_PATH:-}

# Stock OS has no udev service and uses the Mali/ALSA backends explicitly.
export SDL_VIDEODRIVER=mali
export SDL_AUDIODRIVER=alsa
export SDL_JOYSTICK_DISABLE_UDEV=1
export SDL_HIDAPI_JOYSTICK_DISABLE_UDEV=1
export SDL_ROTATION=0

find_first() {
    for candidate do
        if [ -e "$candidate" ]; then
            printf '%s' "$candidate"
            return 0
        fi
    done
    return 1
}

egl=$(find_first \
    /usr/lib/libEGL.so \
    /usr/lib/libEGL.so.1 \
    /usr/lib/libEGL.so.1.4.0 \
    /usr/lib/aarch64-linux-gnu/libEGL.so \
    /usr/lib/aarch64-linux-gnu/libEGL.so.1 || :)
[ -n "$egl" ] && export SDL_VIDEO_EGL_DRIVER="$egl"

gles=$(find_first \
    /usr/lib/libGLESv2.so \
    /usr/lib/libGLESv2.so.2 \
    /usr/lib/libGLESv2.so.2.1.0 \
    /usr/lib/aarch64-linux-gnu/libGLESv2.so \
    /usr/lib/aarch64-linux-gnu/libGLESv2.so.2 || :)
[ -n "$gles" ] && export SDL_VIDEO_GL_DRIVER="$gles"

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
# Start-UI descansa la mayor parte del tiempo: arrancar en `auto` (schedutil)
# evita mantener 1,5 GHz con la CPU al 97% en reposo. start-player fija
# `performance` mientras el juego está activo y restaura `auto` al salir.
sh "$SYS/bin/governor.sh" auto >/dev/null 2>&1 || :
for backlight in /sys/class/backlight/*/brightness; do
    [ -w "$backlight" ] && echo 8 > "$backlight" 2>/dev/null || :
done

LOG=$SD/logs/launch.log
log() {
    printf 'launch: %s %s\n' "$1" "$(date)" >> "$LOG"
}

# BaseOS may keep a boot animation painting /dev/fb0 until the first key.
# Stop only well-known animation process names; never touch system services.
for logo in bootlogo boot-logo bootanim bootanimation; do
    if killall "$logo" 2>/dev/null; then
        log "stopped boot animation: $logo"
    fi
done

log "starting Start-UI (DEVICE=$DEVICE RGXX_MODEL=$RGXX_MODEL)"
while :; do
    (cd "$HOME" && "$SYS/bin/start-ui" --device --config "$SYS/bin/config.toml") \
        >> "$SD/logs/start-ui.log" 2>&1 || :

    # start-ui has already run sync and /sbin/reboot or /sbin/poweroff (without
    # -f, so init drives the H700 PMIC). Stop here: relaunching the UI while
    # init is shutting down leaves the console blank but still running.
    if [ -f /tmp/start-ui-power-action ]; then
        rm -f /tmp/start-ui-power-action
        break
    fi

    if [ -f /tmp/next ]; then
        CMD=$(cat /tmp/next 2>/dev/null || :)
        rm -f /tmp/next
        if [ -n "$CMD" ]; then
            log "launching: $CMD"
            sh "$SYS/bin/governor.sh" performance >/dev/null 2>&1 || :
            (cd "$HOME" && eval "$CMD") >> "$LOG" 2>&1 || :
            sh "$SYS/bin/governor.sh" auto >/dev/null 2>&1 || :
            log "launcher exited"
        fi
    fi

    if [ -f /tmp/poweroff ]; then
        rm -f /tmp/poweroff
        poweroff 2>/dev/null || :
        break
    fi
    if [ -f /tmp/reboot ]; then
        rm -f /tmp/reboot
        reboot 2>/dev/null || :
        break
    fi
    sleep 1
done
EOF
chmod 0755 "$DIST/.system/h700/paks/MinUI.pak/launch.sh"
sh -n "$DIST/.system/h700/paks/MinUI.pak/launch.sh"

cat > "$DIST/.system/h700/bin/config.toml" <<'EOF'
# Start-UI configuration for a clean BaseOS 1.4.0 SD card.

[paths]
sdcard = "/mnt/sdcard"
roms = "/mnt/sdcard/Roms"
cores = "/mnt/sdcard/.system/h700/cores"
userdata = "/mnt/sdcard/.system/h700/userdata"
logs = "/mnt/sdcard/logs"

[launcher]
mode = "player"
strict_systems = false
log = true
minarch = "/mnt/sdcard/.system/h700/bin/minarch.elf"

# Roms folder tag -> one of the six cores in ../cores/.
[cores]
GBA = "mgba_libretro.so"
GBC = "gambatte_libretro.so"
GB = "gambatte_libretro.so"
NES = "fceumm_libretro.so"
SNES = "snes9x_libretro.so"
PS = "pcsx_rearmed_libretro.so"
SG = "picodrive_libretro.so"
EOF

rm -rf "$BACKUP" "$PREVIOUS"

echo "==> contents of dist/sdcard"
(cd "$DIST" && find . -mindepth 1 | sort)
echo "==> done"
