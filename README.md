# Start-UI

Launcher 100 % Rust nativo para la Anbernic RG34XX con BaseOS 1.4.0. No
necesita `nextui.elf`, `minarch.elf`, los `.pak` de NextUI ni `.userdata`:
BaseOS ejecuta `/mnt/sdcard/.system/h700/paks/MinUI.pak/launch.sh`, que hace
`exec` directo a `start-ui --device`.

## Resultado verificado

- Binario `aarch64-unknown-linux-gnu` compilado con `--profile device`.
- Los juegos los ejecuta `start-player` (frontend libretro en Rust) **en el
  mismo proceso**; no hay `minarch.elf` ni handoff por `/tmp/next`.
- CPU/GPU, volumen ALSA, zona horaria y suspensión H700 se controlan desde
  Rust: no quedan `governor.sh`, `amixer`, `timedatectl` ni `Command::new("sync")`.
- Wi-Fi y Bluetooth son 100 % nativos: `wpa_ctrl` por datagrama Unix,
  `/dev/rfkill`, Netlink RTM y D-Bus/BlueZ. No se invocan `wpa_cli`, `rfkill`,
  `ifconfig`, `bluetoothctl`, `wifi_init.sh` ni `ip ... | awk`.
- `launch.sh` sólo prepara `SYSTEM_PATH`, `USERDATA_PATH`, `LD_LIBRARY_PATH` y
  cede el control con `exec`; no hay bucle de arranque, `eval`, centinelas
  `/tmp/*` ni variables `SDL_*` heredadas de minarch.

## Estructura de la SD generada

```text
/mnt/sdcard/
├── Bios/
├── Roms/
│   └── Game Boy Advance (GBA)/Super Mario World.gba
├── Saves/
├── logs/
├── .system/
│   ├── res/                       # fuentes/imagenes compartidas
│   └── h700/
│       ├── bin/
│       │   ├── start-ui           # ELF AArch64 (glibc dinámica)
│       │   └── config.toml
│       ├── cores/*_libretro.so    # los seis cores soportados
│       ├── lib/                   # sólo librerías realmente enlazadas
│       ├── shaders/*.glsl
│       ├── userdata/
│       └── paks/MinUI.pak/launch.sh
```

Si ningún binario enlaza librerías del `lib/` de NextUI (SDL2, `libmsettings`,
`libbatmondb`, `libgametimedb`, ...), el directorio queda vacío: ese runtime
pertenecía a `minarch.elf` y se descarta.

## Compilar y empaquetar

Requiere el toolchain `aarch64-unknown-linux-gnu`. El script usa
`CC_aarch64_unknown_linux_gnu` / `CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER`
(con un wrapper `aarch64-linux-gnu-zigcc` por defecto) y `lld`:

```sh
./scripts/package-sdcard.sh
```

El script:

1. Compila con `--profile device --target aarch64-unknown-linux-gnu
   --no-default-features --features device`.
2. Regenera `dist/sdcard/` limpio y conserva ROMs, BIOS, saves y userdata.
3. Instala `start-ui` y los seis cores permitidos (`gambatte`, `fceumm`, `mgba`,
   `pcsx_rearmed`, `picodrive`, `snes9x`). No copia `minarch.elf` ni
   `system.cfg`.
4. Usa `readelf -d` sobre `start-ui` y los seis cores para copiar únicamente
   las librerías `.so` enlazadas y verifica que cada dependencia dinámica
   existe en `lib/` o en la rootfs BaseOS. Una dependencia sin resolver aborta
   el empaquetado.
5. Genera un `launch.sh` mínimo con `exec "$SYSTEM_PATH/bin/start-ui" --device`
   y valida su sintaxis con `sh -n`.

Por defecto busca NextUI en `../NextUI` para reutilizar cores, shaders y
fuentes durante el empaquetado:

```sh
NEXTUI=/ruta/a/NextUI ./scripts/package-sdcard.sh
```

## Instalar en la consola

El empaquetado no despliega por ADB. Copia el contenido de `dist/sdcard` a la
tarjeta por el método que prefieras y reinicia la consola. Para diagnosticar:

```sh
adb shell 'tail -80 /mnt/sdcard/logs/start-ui.log'
```

## Configuración

Copia `config.example.toml` a `.system/h700/bin/config.toml` y edítalo. El
campo más importante es `[cores]`, que asocia el tag de la carpeta de ROM con
el archivo `.so`. La precedencia es `[cores]` → `launcher.core` →
`<tag>_libretro.so`.

Modos de `launcher.mode`:

- `player`: ejecuta siempre `start-player` en proceso (recomendado).
- `auto`: usa un `.pak` compatible si existe; si no, el reproductor nativo.
- `pak`: exige `<TAG>.pak/launch.sh`.
- `command`: comando arbitrario con placeholders `{rom}`, `{system}`,
  `{core}`, `{sdcard}` y `{name}`.
- `mock`: útil en escritorio.

Los archivos `config.toml` antiguos con `mode = "minarch"` y
`launcher.minarch = "..."` siguen siendo válidos: se interpretan como
`mode = "player"` y la clave obsoleta se ignora.

## Redes inalámbricas

El escaneo espera `CTRL-EVENT-SCAN-RESULTS` y la conexión
`CTRL-EVENT-CONNECTED` directamente del socket de control de `wpa_supplicant`.
Al guardar una red se eliminan sólo las entradas con el mismo SSID; el resto de
credenciales se conserva. La IP, MAC y el gateway de la pantalla de información
se leen con `RTM_GETADDR`, `RTM_GETLINK` y `RTM_GETROUTE`. `udhcpc` se mantiene
únicamente para obtener la concesión DHCP. Bluetooth usa la propiedad
`org.bluez.Adapter1.Powered` vía el bus del sistema; ambos radios se
desbloquean escribiendo eventos en `/dev/rfkill`.

## Lanzamiento y apagado

`start-player` corre dentro de `start-ui`: si el core falla, el error se escribe
en el log y la UI vuelve al menú sin salir del proceso. No se escribe
`/tmp/next` ni se invoca `minarch.elf`. `Power Off` y `Reset` llaman directamente
a `/sbin/poweroff` y `/sbin/reboot` (con respaldo `libc::reboot`), sin ficheros
centinela.

## Desarrollo en escritorio

```sh
cargo fmt --all -- --check
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p start-app --features desktop --no-default-features
./window
```

Detalles de diseño en `ARCHITECTURE.md`.
