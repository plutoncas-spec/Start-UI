# Start-UI

Launcher independiente para la Anbernic RG34XX con BaseOS 1.4.0. No necesita
`nextui.elf`, los `.pak` de NextUI ni `.userdata` en la tarjeta: BaseOS ejecuta
directamente `/mnt/sdcard/.system/h700/paks/MinUI.pak/launch.sh`.

## Resultado verificado

Con `mode = "minarch"` y `GBA = "mgba_libretro.so"`, `minarch.elf` arranca el
juego sin `Segmentation fault`:

```text
[INFO] Current render driver: opengles2
[INFO] Supported texture formats:
...
[INFO] default shaders loaded, 3
[INFO] total startup time 923ms
```

La causa del crash anterior era la ausencia de
`/mnt/SDCARD/.system/h700/shaders/default.glsl`: `init_shader_program()` pasaba
`NULL` a `extractPragmaParameters()` y moría justo después de imprimir
`Supported texture formats:`. El paquete generado incluye esos shaders y crea
el symlink `/mnt/SDCARD` porque el código de H700 usa esa ruta en tiempo de
compilación, no el valor de `SDCARD_PATH`.

## Estructura de la SD generada

```text
/mnt/sdcard/
├── Bios/
├── Roms/
│   └── Game Boy Advance (GBA)/Super Mario World.gba
├── Saves/
├── logs/
│   ├── launch.log
│   └── start-ui.log
└── .system/
    ├── res/                       # fuentes/imagenes que usa minarch.elf
    └── h700/
        ├── bin/
        │   ├── start-ui           # ELF AArch64 estático
        │   ├── config.toml
        │   ├── minarch.elf
        │   └── governor.sh
        ├── cores/*_libretro.so
        ├── lib/                   # SDL2 parcheado y dependencias, sin symlinks
        ├── shaders/*.glsl
        ├── system.cfg
        ├── userdata/
        └── paks/MinUI.pak/launch.sh
```

## Compilar y empaquetar

Requiere el toolchain `aarch64-unknown-linux-musl` configurado en
`.cargo/config.toml`.

```sh
./scripts/package-sdcard.sh
```

El script:

1. Compila con `--profile device --target aarch64-unknown-linux-musl
   --no-default-features --features device`.
2. Regenera `dist/sdcard/` limpio.
3. Conserva ROMs, BIOS, saves, cores y userdata del paquete anterior.
4. Copia desde NextUI solo el runtime de minarch (`minarch.elf`, `lib/`,
   `shaders/`, `system.cfg`, `res/` y `governor.sh`), nunca `nextui.elf` ni los
   `.pak` de la UI. Usa `cp -rL` para que FAT32 no reciba symlinks.
5. Valida la sintaxis del `launch.sh` generado.

Por defecto busca NextUI en `../NextUI`. Para usar otra ubicación:

```sh
NEXTUI=/ruta/a/NextUI ./scripts/package-sdcard.sh
```

Para añadir cores propios sin modificar el script:

```sh
CORES_SRC=/ruta/a/cores:/otra/ruta ./scripts/package-sdcard.sh
```

## Instalar en la consola

Con `adb` conectado:

```sh
cd dist/sdcard
adb push .system /mnt/sdcard/
adb push Roms /mnt/sdcard/
adb push Bios /mnt/sdcard/
adb push Saves /mnt/sdcard/
```

Reinicia la consola o relanza:

```sh
adb shell '/mnt/sdcard/.system/h700/paks/MinUI.pak/launch.sh &'
```

Comprueba el resultado:

```sh
adb shell 'tail -80 /mnt/sdcard/logs/launch.log'
adb shell 'grep -c "Segmentation fault" /mnt/sdcard/logs/launch.log'
```

## Configuración

Copia `config.example.toml` a `.system/h700/bin/config.toml` y edítalo. El
campo más importante es `[cores]`: asocia el tag del folder de ROM con el
archivo `.so` correspondiente. La precedencia es `[cores]` →
`launcher.core` → `<tag>_libretro.so`.

Modos de `launcher.mode`:

- `minarch`: ejecuta `minarch.elf <core> <rom>` (recomendado en dispositivo).
- `auto`: usa un `.pak` si existe, si no `minarch`, si no un comando simulado.
- `pak`: exige `<TAG>.pak/launch.sh`.
- `command`: comando arbitrario con placeholders `{rom}`, `{system}`,
  `{core}`, `{sdcard}` y `{name}`.
- `mock`: útil en escritorio.

## Handoff

Start-UI escribe el comando completo en `/tmp/next`, cierra el framebuffer y
evdev, y termina. El boot script hace `eval` de ese archivo, ejecuta minarch con
el entorno SDL de BaseOS y vuelve a iniciar Start-UI al salir. No hay un
proceso de UI residente durante el juego.

## Desarrollo en escritorio

```sh
cargo fmt --all
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -- --demo
```

Detalles de diseño en `ARCHITECTURE.md`.
