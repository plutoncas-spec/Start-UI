# Arquitectura

## Principios

- **Independencia**: la SD no necesita NextUI. Solo se reutilizan bins,
  librerías, fuentes y shaders de su árbol de build durante el empaquetado.
- **Sin dependencias gráficas en Rust**: el render es un framebuffer CPU
  `0x00RRGGBB`. En escritorio se presenta con `winit + softbuffer`; en
  dispositivo con `/dev/fb0` y entrada `evdev` mediante `libc`.
- **Handoff limpio**: Start-UI muere antes de lanzar el core. El boot script es
  el único dueño del ciclo de vida y ejecuta el comando desde `/tmp/next`.

## Crates

| Crate | Responsabilidad |
| --- | --- |
| `start-core` | `Config`, resolución de rutas, estado del menú, catálogo y eventos de entrada. |
| `start-gfx` | Framebuffer, blitting, texto con fuente embebida y color. |
| `start-ui` | Layout y dibujo de la pantalla de 720x480. |
| `start-platform` | HAL (mock/Linux), `/dev/fb0`, `evdev`, batería/hora/volumen. |
| `start-launcher` | Escaneo de ROMs, resolución del plan de lanzamiento, `command_line()` y `/tmp/next`. |
| `start-plugins` | Registro y pantalla de ajustes. |
| `start-app` | `main`, sesión común y backends desktop/device. |

## Flujo de arranque en RG34XX

1. BaseOS monta la SD en `/mnt/sdcard` y ejecuta
   `.system/h700/paks/MinUI.pak/launch.sh`.
2. El script crea `/mnt/SDCARD` si hace falta. Es imprescindible: `minarch.elf`
   tiene `SDCARD_PATH="/mnt/SDCARD"` compilado y busca los shaders en
   `/mnt/SDCARD/.system/h700/shaders`, aunque `SDCARD_PATH` en el entorno valga
   `/mnt/sdcard`.
3. Exporta el entorno probado en BaseOS 1.4.0:

   ```sh
   PLATFORM=h700 DEVICE=rg34xx RGXX_MODEL=RG34xx
   LD_LIBRARY_PATH=<sys>/lib:/usr/lib:/usr/lib/aarch64-linux-gnu:/lib/aarch64-linux-gnu
   SDL_VIDEODRIVER=mali SDL_AUDIODRIVER=alsa
   SDL_JOYSTICK_DISABLE_UDEV=1 SDL_HIDAPI_JOYSTICK_DISABLE_UDEV=1
   SDL_VIDEO_EGL_DRIVER=<primer libEGL encontrado>
   SDL_VIDEO_GL_DRIVER=<primer libGLESv2 encontrado>
   ```

4. Lanza `start-ui --device --config ...`, redirigiendo su salida a
   `logs/start-ui.log`.
5. Al elegir un juego, `device::run()` dibuja el último frame, escribe
   `/tmp/next` y cierra framebuffer/entrada antes de retornar.
6. El script lee `/tmp/next`, aplica `governor.sh performance`, ejecuta el
   comando con `eval >> logs/launch.log` y restaura `governor.sh auto` al volver.
7. El bucle reinicia Start-UI. `/tmp/poweroff` y `/tmp/reboot` se comprueban en
   cada iteración.

## Resolución del core

`LaunchPlan::Minarch` se construye en `start-launcher::plan`:

```text
minarch = config.launcher.minarch (o "minarch.elf")
core    = paths.cores / <nombre resuelto>
rom     = game.path
```

El nombre se resuelve así:

1. `[cores]["GBA"]` (case-insensitive).
2. `launcher.core` como fallback global.
3. `<tag>_libretro.so` derivado del folder (`GBA` → `gba_libretro.so`).

Si el valor ya termina en `.so` se usa tal cual; si no, se añade
`_libretro.so`.

## Por qué el segfault ocurría después de `Supported texture formats:`

`PLAT_initVideo()` crea el renderer OpenGL ES, imprime los formatos y después
`GFX_initShaders()` carga:

- `.system/h700/shaders/default.glsl`
- `.system/h700/shaders/overlay.glsl`
- `.system/h700/shaders/noshader.glsl`

Sin esos archivos, `load_shader_source()` devuelve `NULL` y
`loadShaderPragmas()` llama a `extractPragmaParameters(NULL, ...)`, que
desreferencia el puntero. El paquete incluye los cinco `.glsl` de NextUI y la
ruta uppercase, por lo que la secuencia observada en consola es:

```text
Supported texture formats:
...
default shaders loaded, 3
total startup time 923ms
```

## Compilación musl

`.cargo/config.toml` usa `lld` con `-Wl,-m,aarch64linux`. `start-platform` define
`IoctlRequest = libc::Ioctl` para que los ioctls compilen igual con glibc
(desarrollo) y musl (dispositivo). El binario resultante es AArch64 estático y
stripped; no depende del toolchain ni de bibliotecas de Rust en la consola.

## Verificación

```sh
sh -n dist/sdcard/.system/h700/paks/MinUI.pak/launch.sh
find dist/sdcard -type l                  # debe estar vacío
file dist/sdcard/.system/h700/bin/start-ui
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
