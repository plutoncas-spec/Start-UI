#!/bin/sh
# Official Start-UI release generator for Anbernic RG34XX (BaseOS 1.4.0).
#
# Produces in dist/:
#   StartUI.zip                     install/update package with
#                                   .system/h700/{bin/start-ui, cores/, lib/,
#                                   shaders/, res/, userdata/,
#                                   paks/MinUI.pak/launch.sh}, bootlogo.bmp
#                                   and version.txt. Consumed by the
#                                   launcher itself: when StartUI.zip exists
#                                   at the SD root, it executes
#                                   `start-ui --install StartUI.zip`.
#   StartUI-v<version>-base.zip
#                                   initial install for BaseOS 1.4.0:
#                                   minimal bootstrap (.system/h700/
#                                   paks/MinUI.pak/launch.sh +
#                                   .system/h700/bin/start-ui), StartUI.zip,
#                                   empty user folders and README.
#                                   Just unzip it at the root of the
#                                   BaseOS 1.4.0 microSD and power on.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
DIST="$ROOT/dist"
TARGET=aarch64-unknown-linux-gnu
VERSION=${VERSION:-$(sed -n 's/^version = "\([^"]*\)".*/\1/p' "$ROOT/Cargo.toml" | head -n 1)}
[ -n "$VERSION" ] || VERSION=dev

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT INT TERM

# --- 1. SD card tree (device binary + cores/libraries) ----------------------
# package-sdcard.sh builds with the zigcc CC/linker; when the usual
# wrapper in /tmp/opencode is missing, an ephemeral one is created via `zig cc`.
if [ ! -x /tmp/opencode/aarch64-linux-gnu-zigcc ] && command -v zig >/dev/null 2>&1; then
    # zig cc does not accept --fix-cortex-a53-843419 (injected by rustc for
    # cortex-a53): the wrapper filters it out before delegating.
    cat > "$WORK/aarch64-linux-gnu-zigcc" <<'EOF_SHIM'
#!/bin/sh
_args=""
for _a in "$@"; do
    case "$_a" in
        *--fix-cortex-a53-843419*) ;;
        *) _args="$_args
$_a" ;;
    esac
done
_ifs=$IFS; IFS='
'; set -- $_args; IFS=$_ifs
exec zig cc -target aarch64-linux-gnu "$@"
EOF_SHIM
    chmod +x "$WORK/aarch64-linux-gnu-zigcc"
    export CC_aarch64_unknown_linux_gnu="$WORK/aarch64-linux-gnu-zigcc"
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="$WORK/aarch64-linux-gnu-zigcc"
fi
echo "==> assembling SD card tree (package-sdcard.sh)"
sh "$ROOT/scripts/package-sdcard.sh"
CARD_TREE="$DIST/sdcard"
BIN="$ROOT/target/$TARGET/device/start-ui"
[ -x "$BIN" ] || { echo "error: binary was not generated: $BIN" >&2; exit 1; }

# zip without depending on the host `zip` command: python3 (zipfile),
# with explicit directory entries to preserve empty folders.
zip_entries() {
    _dest=$1; _base=$2; shift 2
    python3 - "$_dest" "$_base" "$@" <<'PYEOF'
import os, sys, zipfile
dest, base, entries = sys.argv[1], sys.argv[2], sys.argv[3:]
with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED) as z:
    for entry in entries:
        path = os.path.join(base, entry)
        if os.path.isdir(path):
            z.writestr(entry.rstrip("/") + "/", "")
            for root, dirs, files in os.walk(path):
                for d in dirs:
                    z.writestr(os.path.relpath(os.path.join(root, d), base) + "/", "")
                for name in sorted(files):
                    full = os.path.join(root, name)
                    z.write(full, os.path.relpath(full, base))
        elif os.path.exists(path):
            z.write(path, entry)
        else:
            raise SystemExit(f"missing entry: {path}")
PYEOF
}

# --- 2. StartUI.zip (installable package for the microSD root) --------------
echo "==> generating dist/StartUI.zip"
STAGE="$WORK/stage"
mkdir -p "$STAGE"
cp -rL "$CARD_TREE/.system" "$STAGE/.system"
# Per-system bezels (Roms/<Sistema>/Overlays/), no user ROMs.
# Entries accumulate in "$@" quoted: paths contain spaces
# (`Nintendo (NES)`) and word-splitting would break them.
set -- .system
for d in \
    "Roms/Nintendo (NES)/Overlays" \
    "Roms/Super Nintendo (SNES)/Overlays" \
    "Roms/Sega Genesis (SG)/Overlays" \
    "Roms/Play Station (PS)/Overlays" \
    "Roms/Game Boy Advance (GBA)/Overlays" \
    "Roms/Game Boy (GB)/Overlays" \
    "Roms/Game Boy Color (GBC)/Overlays"; do
    if [ -d "$CARD_TREE/$d" ]; then
        mkdir -p "$STAGE/$(dirname "$d")"
        cp -rL "$CARD_TREE/$d" "$STAGE/$d"
        set -- "$@" "$d"
    fi
done
# Curated user shader pack (Shaders/glsl, 16 optimized for RG34XX):
# package-sdcard.sh preserves it from the previous tree in dist/sdcard.
if [ -d "$CARD_TREE/Shaders" ]; then
    cp -rL "$CARD_TREE/Shaders" "$STAGE/Shaders"
    set -- "$@" Shaders
fi
install -m 0644 "$ROOT/assets/Bootlogo/bootlogo.bmp" "$STAGE/bootlogo.bmp"
printf '%s\n%s\n' "$VERSION" "$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo dev)" > "$STAGE/version.txt"
zip_entries "$DIST/StartUI.zip" "$STAGE" "$@" bootlogo.bmp version.txt

# --- 3. Initial-install release for BaseOS 1.4.0 ----------------------------
echo "==> generating dist/StartUI-v$VERSION-base.zip"
REL="$WORK/release"
mkdir -p "$REL/.system/h700/bin" "$REL/.system/h700/paks/MinUI.pak"
# Minimal bootstrap: the BaseOS launcher runs launch.sh, which detects
# StartUI.zip and auto-installs itself with the bundled binary.
install -m 0755 "$CARD_TREE/.system/h700/bin/start-ui" "$REL/.system/h700/bin/start-ui"
install -m 0755 "$CARD_TREE/.system/h700/paks/MinUI.pak/launch.sh" "$REL/.system/h700/paks/MinUI.pak/launch.sh"
install -m 0644 "$DIST/StartUI.zip" "$REL/StartUI.zip"
for folder in \
    "Roms/Game Boy Advance (GBA)" "Roms/Game Boy Color (GBC)" "Roms/Game Boy (GB)" \
    "Roms/Nintendo (NES)" "Roms/Super Nintendo (SNES)" "Roms/Play Station (PS)" \
    "Roms/Sega Genesis (SG)" \
    "Saves" "States" "Bios" "Cheats" "Wallpapers" "logs"; do
    mkdir -p "$REL/$folder"
done
# Visible per-system covers folder (the visible `Covers/` takes
# read priority over the legacy `.media/`).
for folder in \
    "Roms/Game Boy Advance (GBA)" "Roms/Game Boy Color (GBC)" "Roms/Game Boy (GB)" \
    "Roms/Nintendo (NES)" "Roms/Super Nintendo (SNES)" "Roms/Play Station (PS)" \
    "Roms/Sega Genesis (SG)"; do
    mkdir -p "$REL/$folder/Covers"
done
# Extra repo wallpapers (e.g. bg2.png) into the package wallpaper
# folder. `bg.png` is NOT copied: it is the binary-embedded Default
# (slot 0 of the list); copying it would duplicate the Customize count.
for f in "$ROOT"/assets/images/bg/*.png "$ROOT"/assets/images/bg/*.jpg "$ROOT"/assets/images/bg/*.jpeg; do
    [ -f "$f" ] || continue
    [ "$(basename "$f")" = "bg.png" ] && continue
    install -m 0644 "$f" "$REL/Wallpapers/$(basename "$f")"
done
# Repo bezels inside each system folder of the initial package.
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
    [ -d "$src" ] || continue
    dest="$REL/Roms/$long/Overlays"
    mkdir -p "$dest"
    for f in "$src"/*.png; do
        [ -f "$f" ] || continue
        install -m 0644 "$f" "$dest/$(basename "$f")"
    done
done
cat > "$REL/README.txt" <<'EOF_README'
Start-UI for Anbernic RG34XX (BaseOS 1.4.0) — 720×480 screen (3:2)
======================================================================

Currently supported device: the Anbernic RG34XX only
(720×480 screen, 3:2 aspect). Support for 4:3 consoles
(640×480) will arrive in a future update.

Base firmware required: BaseOS 1.4.0. First flash
BaseOS 1.4.0 onto the microSD and power the console on once to expand
the partitions before copying Start-UI.

This is v0.2.1 (written in Rust): complete, hardened Bluetooth
(fast NextUI-style connection, rotated RPA device cleanup and
dynamic header icons), per-game RTC persistence, vibration with
NextUI parity and a corrected boot clock. It may contain minor bugs
that will be fixed with community feedback on
GitHub Issues (adjunta /mnt/sdcard/logs/start-ui.log).

Initial installation:
1. Unzip this package at the root of the microSD that already contains
   BaseOS 1.4.0, leaving the inner `StartUI.zip` intact at the root
   (your existing Roms/, Saves/… folders are preserved).
2. Power on the console. You will see the install screen with the
   START-UI logo and real progress bar; when done, the zip deletes
   itself and Start-UI boots directly.

Updating:
1. Copy the new `StartUI.zip` (still zipped) to the microSD root
   and reboot. The launcher detects the package, installs it
   keeping your games, saves and settings intact, and boots the
   new version.

Where everything goes:
- ROMs: Roms/<Sistema (TAG)>/ (e.g. Roms/Nintendo (NES)/)
- Covers: Roms/<Sistema (TAG)>/Covers/ (one image per ROM)
- BIOS: Bios/
- Partidas (SRAM): Saves/
- Estados (save states): States/

The boot logo is installed automatically into the boot-resource
partition (the original is backed up as bootlogo.baseos.bmp).
To use your own logo, place it at Config/bootlogo.bmp in the root
of the microSD.

If something goes wrong:
Report the issue on GitHub (Issues) attaching the log file
/mnt/sdcard/logs/start-ui.log (copy it from the microSD on a PC or
extract it with `adb pull /mnt/sdcard/logs/start-ui.log`). Do not attach
wpa_supplicant.conf or Wi-Fi passwords.
EOF_README
zip_entries "$DIST/StartUI-v$VERSION-base.zip" "$REL" .

echo "==> done:"
ls -lh "$DIST/StartUI.zip" "$DIST/StartUI-v$VERSION-base.zip"
echo "    unzip StartUI-v$VERSION-base.zip at the root of the BaseOS 1.4.0 microSD and power on"
