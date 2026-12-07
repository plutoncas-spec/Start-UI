#!/bin/sh
# Generador oficial de releases de Start-UI para Anbernic RG34XX (BaseOS).
#
# Produce en dist/:
#   dmenu.bin                    bootstrap autoextraíble para la partición
#                                ROMS de la TF1 stock (copiar a su raíz).
#   StartUI.zip                  payload instalable en la raíz de la TF2:
#                                .system/h700/... + bootlogo.bmp + dmenu.bin
#                                + version.txt (lo consume start-ui --install).
#   StartUI-<version>-h700.zip   release para distribuir: dmenu.bin,
#                                StartUI.zip, carpetas vacías de usuario y
#                                README con las instrucciones.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
DIST="$ROOT/dist"
TARGET=aarch64-unknown-linux-gnu
VERSION=${VERSION:-$(sed -n 's/^version = "\([^"]*\)".*/\1/p' "$ROOT/Cargo.toml" | head -n 1)}
[ -n "$VERSION" ] || VERSION=dev
NEXTUI=${NEXTUI:-$(CDPATH= cd -- "$ROOT/../NextUI" 2>/dev/null && pwd || printf '%s' "$ROOT/../NextUI")}

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT INT TERM

# --- 1. Árbol de tarjeta (binario device + cores/librerías) -----------------
# package-sdcard.sh compila con CC/linker zigcc; si no existe el wrapper
# habitual en /tmp/opencode, se crea uno efímero con `zig cc`.
if [ ! -x /tmp/opencode/aarch64-linux-gnu-zigcc ] && command -v zig >/dev/null 2>&1; then
    # zig cc no acepta --fix-cortex-a53-843419 (lo inyecta rustc para
    # cortex-a53): el wrapper lo filtra antes de delegar.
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
echo "==> ensamblando árbol de tarjeta (package-sdcard.sh)"
sh "$ROOT/scripts/package-sdcard.sh"
CARD_TREE="$DIST/sdcard"
BIN="$ROOT/target/$TARGET/device/start-ui"
[ -x "$BIN" ] || { echo "error: no se generó el binario $BIN" >&2; exit 1; }

# zip sin depender del comando `zip` del host: python3 (zipfile).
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

# --- 2. dmenu.bin autoextraíble para la TF1 stock ---------------------------
echo "==> generando dmenu.bin (bootstrap)"
BOOT_PAYLOAD="$WORK/boot-payload"
mkdir -p "$BOOT_PAYLOAD"
cp "$BIN" "$BOOT_PAYLOAD/start-ui"
chmod +x "$BOOT_PAYLOAD/start-ui"
# unzip aarch64 opcional del árbol de NextUI (el instalador nativo no lo
# necesita; se incluye como herramienta de respaldo si está disponible).
for cand in "$NEXTUI/build/BOOT/common/h700/unzip" "$NEXTUI/build/SYSTEM/h700/bin/unzip"; do
    if [ -x "$cand" ] && file "$cand" 2>/dev/null | grep -qi "aarch64"; then
        cp "$cand" "$BOOT_PAYLOAD/unzip"
        echo "    unzip aarch64 incluido desde $cand"
        break
    fi
done
tar -czf "$WORK/boot-payload.tar.gz" -C "$BOOT_PAYLOAD" .

cat > "$WORK/boot_header.sh" <<'EOF_BOOT'
#!/bin/sh
# Start-UI bootstrap (dmenu.bin): payload tar.gz tras la línea BINARY.
TF2=/mnt/sdcard
SYS=$TF2/.system/h700
trap '' USR1

extract_payload() {
    if [ -x /tmp/startui-boot/start-ui ]; then
        return 0
    fi
    LINE=$(($(grep -na '^BINARY' "$0" | cut -d ':' -f 1 | head -1) + 1))
    tail -n +"$LINE" "$0" > /tmp/startui-boot.tar.gz
    mkdir -p /tmp/startui-boot
    tar -xzf /tmp/startui-boot.tar.gz -C /tmp/startui-boot || return 1
    chmod +x /tmp/startui-boot/start-ui 2>/dev/null || true
}

extract_payload || true

if [ ! -d "$SYS" ] && [ ! -f "$TF2/StartUI.zip" ]; then
    mount /dev/mmcblk1p1 "$TF2" 2>/dev/null || mount /dev/mmcblk0p1 "$TF2" 2>/dev/null || true
fi

if [ -f "$TF2/StartUI.zip" ] && [ -x /tmp/startui-boot/start-ui ]; then
    /tmp/startui-boot/start-ui --install "$TF2/StartUI.zip"
fi

if [ -x "$SYS/paks/MinUI.pak/launch.sh" ]; then
    exec /bin/sh "$SYS/paks/MinUI.pak/launch.sh"
fi

if [ -x /mnt/vendor/bin/dmenu.bin ]; then
    exec /mnt/vendor/bin/dmenu.bin
fi

if [ -x /tmp/startui-boot/start-ui ]; then
    exec /tmp/startui-boot/start-ui --splash-text "START-UI MISSING"
fi
exit 1
EOF_BOOT

{
    cat "$WORK/boot_header.sh"
    echo BINARY
    cat "$WORK/boot-payload.tar.gz"
} > "$DIST/dmenu.bin"
chmod +x "$DIST/dmenu.bin"
PAYLOAD_LINE=$(($(grep -na '^BINARY' "$DIST/dmenu.bin" | cut -d ':' -f 1 | head -1) + 1))
tail -n +"$PAYLOAD_LINE" "$DIST/dmenu.bin" | gzip -t
echo "    dmenu.bin verificado (payload gzip válido)"

# --- 3. StartUI.zip (payload instalable en la raíz de la TF2) ---------------
echo "==> generando dist/StartUI.zip"
STAGE="$WORK/stage"
mkdir -p "$STAGE"
cp -rL "$CARD_TREE/.system" "$STAGE/.system"
install -m 0644 "$ROOT/assets/Bootlogo/bootlogo.bmp" "$STAGE/bootlogo.bmp"
install -m 0755 "$DIST/dmenu.bin" "$STAGE/dmenu.bin"
printf '%s\n%s\n' "$VERSION" "$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo dev)" > "$STAGE/version.txt"
zip_entries "$DIST/StartUI.zip" "$STAGE" .system bootlogo.bmp dmenu.bin version.txt

# --- 4. Release completa para distribuir ------------------------------------
echo "==> generando dist/StartUI-$VERSION-h700.zip"
REL="$WORK/release"
mkdir -p "$REL"
install -m 0755 "$DIST/dmenu.bin" "$REL/dmenu.bin"
install -m 0644 "$DIST/StartUI.zip" "$REL/StartUI.zip"
for folder in \
    "Roms/Game Boy Advance (GBA)" "Roms/Game Boy Color (GBC)" "Roms/Game Boy (GB)" \
    "Roms/Nintendo (NES)" "Roms/Super Nintendo (SNES)" "Roms/Play Station (PS)" \
    "Roms/Sega Genesis (SG)" \
    "Saves" "States" "Bios" "Cheats" "Wallpapers" "logs"; do
    mkdir -p "$REL/$folder"
done
cat > "$REL/README.txt" <<'EOF_README'
Start-UI para Anbernic RG34XX (BaseOS / H700)
=============================================

Instalación (primera vez):
1. Copia `dmenu.bin` a la raíz de la partición ROMS de tu tarjeta del
   sistema stock (TF1). Es el bootstrap que arranca Start-UI; borrarlo
   después desinstala y vuelve al menú stock.
2. Copia `StartUI.zip` (sin descomprimir) a la raíz de la microSD de
   juegos (TF2) y ponla en la consola.
3. Enciende la consola: verás la pantalla de instalación con el logo
   START-UI y la barra de progreso real. Al terminar, Start-UI arranca
   solo y el zip se borra automáticamente.

Actualización:
1. Copia el nuevo `StartUI.zip` a la raíz de la TF2 (y el nuevo
   `dmenu.bin` a TF1 si ha cambiado) y reinicia. El instalador detecta
   el zip, muestra el progreso y conserva intactos Roms/, Saves/,
   States/, Bios/, Cheats/, Wallpapers/ y tus ajustes.

El bootlogo de arranque se instala automáticamente en la partición
boot-resource (el original se respalda como bootlogo.baseos.bmp).
Para usar tu propio logo, déjalo en Config/bootlogo.bmp en la TF2.
EOF_README
zip_entries "$DIST/StartUI-$VERSION-h700.zip" "$REL" .

echo "==> hecho:"
ls -lh "$DIST/dmenu.bin" "$DIST/StartUI.zip" "$DIST/StartUI-$VERSION-h700.zip"
echo "    dmenu.bin -> raíz de la partición ROMS (TF1 stock)"
echo "    StartUI.zip -> raíz de la microSD de juegos (TF2)"
