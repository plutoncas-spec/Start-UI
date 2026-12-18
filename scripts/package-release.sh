#!/bin/sh
# Generador oficial de releases de Start-UI para Anbernic RG34XX (BaseOS 1.4.0).
#
# Produce en dist/:
#   StartUI.zip                     paquete de instalación/actualización con
#                                   .system/h700/{bin/start-ui, cores/, lib/,
#                                   shaders/, res/, userdata/,
#                                   paks/MinUI.pak/launch.sh}, bootlogo.bmp
#                                   y version.txt. Lo consume el propio
#                                   launcher: si existe StartUI.zip en la
#                                   raíz de la SD, executa
#                                   `start-ui --install StartUI.zip`.
#   StartUI-v<version>-base.zip
#                                   instalación inicial para BaseOS 1.4.0:
#                                   bootstrap mínimo (.system/h700/
#                                   paks/MinUI.pak/launch.sh +
#                                   .system/h700/bin/start-ui), StartUI.zip,
#                                   carpetas vacías de usuario y README.
#                                   Solo hay que descomprimirlo en la raíz de
#                                   la microSD con BaseOS 1.4.0 y encender.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
DIST="$ROOT/dist"
TARGET=aarch64-unknown-linux-gnu
VERSION=${VERSION:-$(sed -n 's/^version = "\([^"]*\)".*/\1/p' "$ROOT/Cargo.toml" | head -n 1)}
[ -n "$VERSION" ] || VERSION=dev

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

# zip sin depender del comando `zip` del host: python3 (zipfile), con
# entradas de directorio explícitas para preservar carpetas vacías.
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

# --- 2. StartUI.zip (paquete instalable en la raíz de la microSD) -----------
echo "==> generando dist/StartUI.zip"
STAGE="$WORK/stage"
mkdir -p "$STAGE"
cp -rL "$CARD_TREE/.system" "$STAGE/.system"
# Bezels por sistema (Roms/<Sistema>/Overlays/), sin ROMs de usuario.
# Las entradas se acumulan en "$@" entrecomilladas: las rutas llevan
# espacios (`Nintendo (NES)`) y el word-splitting las rompería.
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
# Pack curado de shaders de usuario (Shaders/glsl, 16 optimizados RG34XX):
# package-sdcard.sh lo preserva desde el árbol previo en dist/sdcard.
if [ -d "$CARD_TREE/Shaders" ]; then
    cp -rL "$CARD_TREE/Shaders" "$STAGE/Shaders"
    set -- "$@" Shaders
fi
install -m 0644 "$ROOT/assets/Bootlogo/bootlogo.bmp" "$STAGE/bootlogo.bmp"
printf '%s\n%s\n' "$VERSION" "$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo dev)" > "$STAGE/version.txt"
zip_entries "$DIST/StartUI.zip" "$STAGE" "$@" bootlogo.bmp version.txt

# --- 3. Release de instalación inicial para BaseOS 1.4.0 --------------------
echo "==> generando dist/StartUI-v$VERSION-base.zip"
REL="$WORK/release"
mkdir -p "$REL/.system/h700/bin" "$REL/.system/h700/paks/MinUI.pak"
# Bootstrap mínimo: el launcher de BaseOS ejecuta launch.sh, que detecta
# StartUI.zip y se auto-instala con el binario ya presente.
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
# Carpeta visible de portadas por sistema (la visible `Covers/` tiene
# prioridad de lectura sobre la legacy `.media/`).
for folder in \
    "Roms/Game Boy Advance (GBA)" "Roms/Game Boy Color (GBC)" "Roms/Game Boy (GB)" \
    "Roms/Nintendo (NES)" "Roms/Super Nintendo (SNES)" "Roms/Play Station (PS)" \
    "Roms/Sega Genesis (SG)"; do
    mkdir -p "$REL/$folder/Covers"
done
# Fondos extra del repo (p. ej. bg2.png) en la carpeta de fondos del
# paquete. `bg.png` NO se copia: es el Default embebido en el binario
# (slot 0 de la lista), copiarlo duplicaría el conteo en Customize.
for f in "$ROOT"/assets/images/bg/*.png "$ROOT"/assets/images/bg/*.jpg "$ROOT"/assets/images/bg/*.jpeg; do
    [ -f "$f" ] || continue
    [ "$(basename "$f")" = "bg.png" ] && continue
    install -m 0644 "$f" "$REL/Wallpapers/$(basename "$f")"
done
# Bezels del repo dentro de cada carpeta de sistema del paquete inicial.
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
Start-UI para Anbernic RG34XX (BaseOS 1.4.0) — pantalla 720×480 (3:2)
======================================================================

Dispositivo compatible actualmente: únicamente la Anbernic RG34XX
(pantalla 720×480, aspecto 3:2). El soporte para consolas 4:3
(640×480) llegará en una actualización futura.

Firmware base requerido: BaseOS 1.4.0. Es necesario flashear primero
BaseOS 1.4.0 en la microSD y encender la consola una vez para expandir
las particiones antes de copiar Start-UI.

Esta es la v0.2.1 (hecha en Rust): Bluetooth completo y endurecido
(conexión rápida estilo NextUI, limpieza de dispositivos rotados RPA e
iconos dinámicos de cabecera), persistencia RTC por juego, vibración con
paridad NextUI y reloj de arranque corregido. Puede contener fallos
menores que se irán corrigiendo con el feedback de la comunidad en
GitHub Issues (adjunta /mnt/sdcard/logs/start-ui.log).

Instalación inicial:
1. Descomprime este paquete en la raíz de la microSD que ya contiene
   BaseOS 1.4.0, dejando el `StartUI.zip` interior intacto en la raíz
   (conserva las carpetas Roms/, Saves/… que ya tengas).
2. Enciende la consola. Verás la pantalla de instalación con el logo
   START-UI y la barra de progreso real; al terminar, el zip se borra
   solo y Start-UI arranca directamente.

Actualización:
1. Copia el nuevo `StartUI.zip` sin descomprimir en la raíz de la
   microSD y reinicia. El launcher detecta el paquete, lo instala
   conservando intactos tus juegos, partidas y ajustes, y arranca la
   versión nueva.

Dónde va cada cosa:
- ROMs: Roms/<Sistema (TAG)>/ (p. ej. Roms/Nintendo (NES)/)
- Portadas: Roms/<Sistema (TAG)>/Covers/ (una imagen por ROM)
- BIOS: Bios/
- Partidas (SRAM): Saves/
- Estados (save states): States/

El bootlogo de arranque se instala automáticamente en la partición
boot-resource (el original se respalda como bootlogo.baseos.bmp).
Para usar tu propio logo, déjalo en Config/bootlogo.bmp en la raíz
de la microSD.

Si algo falla:
Reporta el fallo en GitHub (Issues) adjuntando el registro
/mnt/sdcard/logs/start-ui.log (cópialo desde la microSD en un PC o
extráelo con `adb pull /mnt/sdcard/logs/start-ui.log`). No adjuntes
wpa_supplicant.conf ni contraseñas Wi-Fi.
EOF_README
zip_entries "$DIST/StartUI-v$VERSION-base.zip" "$REL" .

echo "==> hecho:"
ls -lh "$DIST/StartUI.zip" "$DIST/StartUI-v$VERSION-base.zip"
echo "    descomprime StartUI-v$VERSION-base.zip en la raíz de la microSD con BaseOS 1.4.0 y enciende la consola"
