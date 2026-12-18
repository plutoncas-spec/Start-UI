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
MENU_FONT="$ROOT/assets/fonts/Press Start 2P.ttf"
# The only cores shipped are these six. Any other *_libretro.so or README in
# the NextUI build tree or in a previous package is deliberately discarded.
ALLOWED_CORES="gambatte_libretro.so fceumm_libretro.so mgba_libretro.so pcsx_rearmed_libretro.so picodrive_libretro.so snes9x_libretro.so"
SYSTEM_FOLDERS="Game Boy Advance (GBA)|Game Boy Color (GBC)|Game Boy (GB)|Nintendo (NES)|Super Nintendo (SNES)|Play Station (PS)|Sega Genesis (SG)"
# Sin carpetas cortas Roms/<TAG>: solo las largas NextUI de arriba.

for required in "$NEXTUI_SYSTEM/lib" \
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
        "Shaders:Shaders" \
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
# minarch.elf and governor.sh are gone: the Rust binary owns both jobs.

# Extra wallpapers from the repo (e.g. bg2.png) into Wallpapers/, only if
# absent. `bg.png` is NOT copied: it is the embedded Default in the binary
# (slot 0 of the unified list), copying it would duplicate the counter.
for f in "$ROOT"/assets/images/bg/*.png "$ROOT"/assets/images/bg/*.jpg "$ROOT"/assets/images/bg/*.jpeg; do
    [ -f "$f" ] || continue
    [ "$(basename "$f")" = "bg.png" ] && continue
    dest="$DIST/Wallpapers/$(basename "$f")"
    [ -e "$dest" ] || install -m 0644 "$f" "$dest"
done

# Bezels shipped with the package (720x480 PNGs from the repo) live
# inside each (long-named) system folder: Roms/<Sistema (TAG)>/Overlays/,
# which is the only place the player searches (<rom_dir>/Overlays/).
# The editable .psd sources are not shipped.
for pair in \
    "NES|Nintendo (NES)" \
    "SNES|Super Nintendo (SNES)" \
    "SG|Sega Genesis (SG)" \
    "PS|Play Station (PS)" \
    "GBA|Game Boy Advance (GBA)" \
    "GB|Game Boy (GB)" \
    "GBC|Game Boy Color (GBC)"; do
    tag=${pair%%|*}
    long=${pair#*|}
    src="$ROOT/assets/overlays/$tag"
    dest="$DIST/Roms/$long/Overlays"
    mkdir -p "$dest"
    [ -d "$src" ] || continue
    for f in "$src"/*.png; do
        [ -f "$f" ] || continue
        install -m 0644 "$f" "$dest/$(basename "$f")"
    done
done

# FAT32-safe copies: no symlinks from the NextUI build tree. lib/ is filled
# below only with libraries that start-ui or the six cores actually link.
cp -rL "$NEXTUI_SYSTEM/shaders/." "$DIST/.system/h700/shaders/"
# Curated RG34XX shader pack: drop the heavy Mali-G31 shaders if a previous
# tree left them in dist (they stay out of the shipped SD card).
rm -f "$DIST/Shaders/glsl/aa-shader-4.0.glsl" \
      "$DIST/Shaders/glsl/bicubic.glsl" \
      "$DIST/Shaders/glsl/waterpaint.glsl"
cp -rL "$NEXTUI_RES/." "$DIST/.system/res/"
# Keep both the explicit font name and the legacy font1.ttf path used by
# existing SD trees; the Rust UI itself renders with its embedded font.
install -m 0644 "$MENU_FONT" "$DIST/.system/res/PressStart2P-Regular.ttf"
install -m 0644 "$MENU_FONT" "$DIST/.system/res/font1.ttf"
# system.cfg was exclusive to minarch.elf and is deliberately not shipped.
# Restore ROMs, BIOSes, saves and userdata from the previous package. Cores
# are intentionally not restored: only the six allowed files are installed.
for pair in \
    "Roms:Roms" \
    "media:.media" \
    "Wallpapers:Wallpapers" \
    "Bios:Bios" \
    "Saves:Saves" \
    "States:States" \
    "Shaders:Shaders" \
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

# Ship only libraries that start-ui or one of the six native cores links.
# SDL2, libmsettings, libbatmondb, libgametimedb and friends were exclusive to
# minarch.elf; nothing in this package links them, so they are discarded.
READELF=${READELF:-readelf}
NEEDED_LIST=$(mktemp "${TMPDIR:-/tmp}/start-ui-needed.XXXXXX")
trap 'rm -f "$NEEDED_LIST"' EXIT INT TERM
needed_of() {
    "$READELF" -d "$1" 2>/dev/null \
        | sed -n 's/^[[:space:]]*0x[0-9a-fA-F]* (NEEDED).*Shared library: \[\([^]]*\)\].*$/\1/p'
}
soname_of() {
    "$READELF" -d "$1" 2>/dev/null \
        | sed -n 's/^[[:space:]]*0x[0-9a-fA-F]* (SONAME).*Library soname: \[\([^]]*\)\].*$/\1/p' \
        | head -n 1
}
: > "$NEEDED_LIST"
needed_of "$BIN" >> "$NEEDED_LIST"
for core in $ALLOWED_CORES; do
    needed_of "$NEXTUI_SYSTEM/cores/$core" >> "$NEEDED_LIST"
done
sort -u "$NEEDED_LIST" -o "$NEEDED_LIST"
for lib in "$NEXTUI_SYSTEM"/lib/*; do
    [ -e "$lib" ] || continue
    [ -d "$lib" ] && continue
    name=$(basename "$lib")
    soname=$(soname_of "$lib")
    if grep -qx "$soname" "$NEEDED_LIST" || grep -qx "$name" "$NEEDED_LIST"; then
        install -m 0755 "$lib" "$DIST/.system/h700/lib/$name"
    fi
done
# Everything else must be provided by the BaseOS rootfs. Fail the package
# instead of shipping a binary with an unresolved dependency.
BASEOS_LIBS="ld-linux-aarch64.so.1 libc.so.6 libm.so.6 libpthread.so.0 libdl.so.2 libstdc++.so.6 libgcc_s.so.1 libz.so.1"
for needed in $(cat "$NEEDED_LIST"); do
    if [ -e "$DIST/.system/h700/lib/$needed" ]; then
        continue
    fi
    case " $BASEOS_LIBS " in
        *" $needed "*) continue ;;
    esac
    echo "error: unresolved dynamic dependency: $needed" >&2
    exit 1
done
echo "==> readelf: $(wc -l < "$NEEDED_LIST" | tr -d ' ') dynamic dependencies resolved"

# Limpieza de vestigios del árbol previo: carpetas cortas Roms/<TAG>
# restauradas desde paquetes anteriores solo se retiran si no contienen
# nada salvo una subcarpeta Overlays/ (nunca ROMs del usuario).
for tag in GB GBC GBA NES SNES MD PS; do
    d="$DIST/Roms/$tag"
    [ -d "$d" ] || continue
    if [ -z "$(find "$d" -type f ! -path '*/Overlays/*' ! -path '*/overlays/*' -print -quit)" ]; then
        rm -rf "$d/Overlays" "$d/overlays"
        rmdir "$d" 2>/dev/null || true
    fi
done

# Create the seven supported ROM folders even when the package starts empty.
old_ifs=$IFS
IFS='|'
for folder in $SYSTEM_FOLDERS; do
    IFS=$old_ifs
    mkdir -p "$DIST/Roms/$folder"
    mkdir -p "$DIST/Roms/$folder/Covers"
    IFS='|'
done
IFS=$old_ifs

cat > "$DIST/.system/h700/paks/MinUI.pak/launch.sh" <<'EOF'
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
# Vestigios legacy: carpetas cortas vacías de instalaciones anteriores.
# rmdir solo retira directorios completamente vacíos (nunca con ROMs).
for tag in GB GBC GBA NES SNES MD PS; do
    rmdir "$SD/Roms/$tag" 2>/dev/null || true
done

export SYSTEM_PATH=$SYS
export USERDATA_PATH=$SYS/userdata
export LD_LIBRARY_PATH=$SYS/lib:/usr/lib:/usr/lib/aarch64-linux-gnu:/lib/aarch64-linux-gnu:${LD_LIBRARY_PATH:-}

# Instalación/actualización: si hay un paquete en la raíz, instálalo y
# vuelve a ejecutar este mismo launch.sh ya sin zip (Start-UI --device).
if [ -f "$SD/StartUI.zip" ]; then
    exec "$SYSTEM_PATH/bin/start-ui" --install "$SD/StartUI.zip"
fi

exec "$SYSTEM_PATH/bin/start-ui" --device >>"$SD/logs/start-ui.log" 2>&1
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
