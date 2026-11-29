# Arquitectura

## Principios

- **Independencia**: la SD no necesita NextUI. Sólo se reutilizan cores,
  fuentes y shaders de su árbol de build durante el empaquetado.
- **100 % Rust en dispositivo**: `start-ui`, `start-player` y la HAL son Rust
  nativo. No se lanza `minarch.elf`, `governor.sh`, `amixer`, `timedatectl` ni
  el binario `sync`.
- **Sin handoff por shell**: `launch.sh` hace una sola transferencia con
  `exec "$SYSTEM_PATH/bin/start-ui" --device`. No hay bucle, `eval "$CMD"`,
  `/tmp/next` ni centinelas `/tmp/start-ui-power-action`, `/tmp/poweroff` o
  `/tmp/reboot`.
- **Redes nativas**: `wpa_ctrl` habla con el datagrama Unix de
  `wpa_supplicant`; `rfkill` lee/escribe `/dev/rfkill`; `netlink` usa
  RTM_NEWLINK/GETLINK/GETADDR/GETROUTE; `bluez` usa D-Bus directo. No hay
  `wpa_cli`, `rfkill`, `ifconfig`, `bluetoothctl` ni `wifi_init.sh`.
- **Sin dependencias gráficas en Rust**: el render es un framebuffer CPU
  `0x00RRGGBB`. En escritorio se presenta con `winit + softbuffer`; en
  dispositivo con `/dev/fb0` y entrada `evdev` mediante `libc`.

## Crates

| Crate | Responsabilidad |
| --- | --- |
| `start-core` | `Config`, resolución de rutas, estado del menú, catálogo y eventos. |
| `start-gfx` | Framebuffer, blitting, texto y color. |
| `start-ui` | Layout y dibujo de la pantalla de 720x480. |
| `start-platform` | HAL Linux, `/dev/fb0`, `evdev`, gobernador CPU/GPU, ALSA nativo, zona horaria, suspensión/apagado y control nativo de Wi-Fi/Bluetooth (`wpa_ctrl`, `rfkill`, `netlink`, `bluez`). |
| `start-launcher` | Escaneo de ROMs y resolución de planes: `player`, `pak`, `mock`, `command`. |
| `start-player` | Frontend libretro nativo; corre en proceso, sin subprocess. |
| `start-plugins` | Registro y pantalla de ajustes. |
| `start-app` | `main`, sesión común y backends desktop/device. |

## Flujo de arranque en RG34XX

1. BaseOS monta la SD en `/mnt/sdcard` y ejecuta
   `.system/h700/paks/MinUI.pak/launch.sh`.
2. El script crea `/mnt/SDCARD` si falta (compatibilidad con rutas absolutas
   heredadas) y las carpetas base (`userdata`, `Bios`, `Roms`, `Saves`, logs).
3. Exporta sólo `SYSTEM_PATH`, `USERDATA_PATH` y `LD_LIBRARY_PATH`.
4. Hace `exec "$SYSTEM_PATH/bin/start-ui" --device`. `start-ui` encuentra
   `config.toml` en `$SYSTEM_PATH/bin` aunque no se pase `--config`.
5. Al elegir un juego, `device::run()` llama a `start_player::run` en el mismo
   proceso. Si falla, registra el error y vuelve al menú; no termina ni escribe
   un fichero de handoff.
6. `Power Off`/`Reset` ejecutan `/sbin/poweroff`/`/sbin/reboot` directamente
   (sin `-f`, para que `init` controle el PMIC), con `libc::reboot` como último
   recurso.

## Resolución del core

`LaunchPlan::Player` se construye en `start-launcher::plan`:

```text
core = paths.cores / <nombre resuelto>
rom  = game.path
```

El nombre se resuelve así:

1. `[cores]["GBA"]` (case-insensitive).
2. `launcher.core` como fallback global.
3. `<tag>_libretro.so` derivado del folder (`GBA` → `gba_libretro.so`).

Si el valor ya termina en `.so` se usa tal cual; si no, se añade
`_libretro.so`. `mode = "minarch"` de configuraciones antiguas es un alias de
`player`. Los planes `pak`, `mock` y `command` siguen disponibles para el
preview de escritorio; el backend de dispositivo acepta sólo el plan nativo y
muestra un error en el log para cualquier otro.

## Empaquetado y dependencias

`scripts/package-sdcard.sh` compila para `aarch64-unknown-linux-gnu` con
`--profile device --features device --no-default-features`. Después usa
`readelf -d` sobre `start-ui` y los seis núcleos `*_libretro.so` para:

- copiar a `.system/h700/lib` únicamente las bibliotecas enlazadas;
- descartar el runtime exclusivo de NextUI/minarch (`SDL2*`, `libmsettings`,
  `libbatmondb`, `libgametimedb`, etc.);
- verificar que cada `NEEDED` resuelve en esa carpeta o en la rootfs BaseOS
  (`libc`, `libm`, `libpthread`, `libdl`, `libstdc++`, `libgcc_s`, `libz`).

No se empaquetan `minarch.elf`, `governor.sh` ni `system.cfg`.

## Nota histórica

El antiguo frontend `minarch.elf` necesitaba los `.glsl` de NextUI: sin
`default.glsl`, `GFX_initShaders()` llamaba a `extractPragmaParameters(NULL, …)`
y terminaba enseguida de imprimir `Supported texture formats:`. El paquete
sigue incluyendo esos shaders por compatibilidad, pero el frontend nativo ya no
depende de ese camino.

## Verificación

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
./scripts/package-sdcard.sh
sh -n dist/sdcard/.system/h700/paks/MinUI.pak/launch.sh
readelf -d dist/sdcard/.system/h700/bin/start-ui
readelf -d dist/sdcard/.system/h700/cores/*_libretro.so
cargo build -p start-app --features desktop --no-default-features
```
