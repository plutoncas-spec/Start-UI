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
