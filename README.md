<p align="center"><img src="assets/Bootlogo/start-brand.png" alt="Start-UI Logo" width="280" /></p>

# Start-UI

![Rust](https://img.shields.io/badge/rust-1.85%2B-dea584?logo=rust&logoColor=white)
![Target](https://img.shields.io/badge/target-aarch64--unknown--linux--gnu-blue)
![Platform](https://img.shields.io/badge/platform-Allwinner%20H700-lightgrey)

A minimalist Rust launcher and native Libretro frontend designed for retro
handheld consoles based on the **Allwinner H700** (such as the **Anbernic
RG34XX / RG35XX**) running BaseOS on **fbdev + EGL/GLES2**.

Start-UI boots straight into a fast, game-focused interface and runs games
in-process through a native Rust Libretro player. There is no `minarch.elf`,
no shell handoff, and no NextUI runtime on the card: BaseOS executes
`.system/h700/paks/MinUI.pak/launch.sh`, which `exec`s the single
`start-ui --device` binary.

## Features

- **Native Rust launcher (`start-launcher` / `start-ui`)** — a fluid 60 FPS
  interface with frosted-glass blur effects, wallpaper/theme support, and
  favorites, recents and collections management.
- **Integrated Libretro player (`start-player`)** — native OpenGL ES 2.0 /
  fbdev player with handheld LCD screen effects (`Grid`, `LCD3x`, `Dot`),
  GLSL shader support, and scaling modes (`Aspect`, `Original`,
  `Fullscreen`, `Cropped`).
- **Exact PAL (50 Hz) & NTSC (60 Hz) pacing** — dynamic clock sync and 48 kHz
  audio DRC keep European PAL and NTSC games in sync, with no crackling or
  A/V drift.
- **Curated core options** — clean, safe, preconfigured emulator menus for
  **GB/GBC (`gambatte`)**, **GBA (`mgba`)**, **NES (`fceumm`)**,
  **SNES (`snes9x`)**, **PlayStation 1 (`pcsx_rearmed`)** and
  **Sega Genesis / SMS / GG / Sega CD (`picodrive`**). Risky or confusing
  options are hidden or forced to safe values underneath.
- **Instant auto-resume & power management** — the game state is saved
  automatically on power-off, and boot resumes directly into the game
  (no launcher detour, and no dependence on an RTC battery, which the
  H700 lacks). Includes clean suspend and power-off flows.

## Screenshots

<p align="center">
<table align="center">
<tr>
<td align="center"><img src="assets/screenshots/main-menu.png" alt="Main Menu" width="360"><br><em>Main Menu</em></td>
<td align="center"><img src="assets/screenshots/game-detail.png" alt="Game Detail" width="360"><br><em>Game Detail</em></td>
</tr>
<tr>
<td align="center"><img src="assets/screenshots/launcher.png" alt="Systems Selector" width="360"><br><em>Systems Selector</em></td>
<td align="center"><img src="assets/screenshots/games-list.png" alt="Game Library &amp; Cover Art" width="360"><br><em>Game Library &amp; Cover Art</em></td>
</tr>
</table>
</p>

## Workspace structure

| Crate | Responsibility |
| --- | --- |
| `start-app` | Binary entry point, shared session, desktop and device backends. |
| `start-ui` | Launcher layout and rendering (720×480), splash, menus and OSD. |
| `start-player` | Native in-process Libretro frontend: core/ROM loading, savestates, pacing, audio, GPU presentation and the in-game menu. |
| `start-launcher` | ROM scanning and launch-plan resolution (`player`, `pak`, `mock`, `command`). |
| `start-core` | Configuration, path resolution, catalog, AppState and systems/core mapping. |
| `start-gfx` | CPU framebuffer, blitting, text rendering and embedded icons/fonts. |
| `start-platform` | Linux HAL: fbdev, evdev, CPU/GPU governor, ALSA, suspend/power, and native Wi-Fi/Bluetooth (`wpa_ctrl`, `rfkill`, netlink, D-Bus/BlueZ). |
| `start-plugins` | Plugin registry and settings screen. |

See `ARCHITECTURE.md` for the full design notes (boot flow, core resolution
and the generated SD layout).

## Build & deploy

### Prerequisites

- Rust stable (the workspace declares `rust-version = "1.85"`, edition 2021).
- For the device build: a cross toolchain for
  `aarch64-unknown-linux-gnu` (the documented command below uses
  `cargo-zigbuild` with `zig cc`).
- For packaging only: a NextUI build tree (cores, shaders and resources are
  reused at packaging time; the installed system itself needs no NextUI
  runtime). Point `NEXTUI=/path/to/NextUI` if it is not at `../NextUI`.

### Desktop

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Device (cross-compile for RG34XX / H700)

```sh
PATH="$HOME/.cargo/bin:$PATH" cargo zigbuild \
  --profile device \
  --target aarch64-unknown-linux-gnu \
  -p start-app --no-default-features --features device
```

The binary is produced at
`target/aarch64-unknown-linux-gnu/device/start-ui`.

### Package a release

```sh
./scripts/package-release.sh
```

This builds the SD tree via `scripts/package-sdcard.sh` (installing only the
six supported cores — `gambatte`, `fceumm`, `mgba`, `pcsx_rearmed`,
`picodrive`, `snes9x` — plus the libraries the binary and cores actually
link against) and writes the installable packages to `dist/`:

- `dist/StartUI.zip` — install/update package: `.system/h700/` payload,
  `bootlogo.bmp` and `version.txt`. When present at the SD root,
  `launch.sh` runs `start-ui --install "$SD/StartUI.zip"` automatically.
- `dist/StartUI-<version>-baseos-h700.zip` — first-install package for a
  BaseOS 1.4.0 card: minimal bootstrap plus `StartUI.zip`, empty user
  folders and a `README.txt`.

### Deploy via ADB

Push the install package to the SD root and reboot; the launcher installs
it on the next boot, preserving games, saves and settings:

```sh
adb push dist/StartUI.zip /mnt/sdcard/StartUI.zip
adb reboot
```

Or deploy a freshly built binary directly:

```sh
adb push target/aarch64-unknown-linux-gnu/device/start-ui \
  /mnt/sdcard/.system/h700/bin/start-ui
adb shell 'chmod 755 /mnt/sdcard/.system/h700/bin/start-ui'
```

On-device logs (also useful for diagnosing auto-resume):

```sh
adb shell 'tail -80 /mnt/sdcard/logs/start-ui.log'
```

## SD card layout (generated)

```text
/mnt/sdcard/
├── Bios/
├── Roms/
├── Saves/
├── States/
├── Wallpapers/
├── logs/
└── .system/
    ├── res/
    └── h700/
        ├── bin/
        │   ├── start-ui            # AArch64 ELF (dynamic glibc)
        │   └── config.toml
        ├── cores/*_libretro.so     # the six supported cores
        ├── lib/                    # only libraries actually linked
        ├── shaders/*.glsl
        ├── userdata/
        └── paks/MinUI.pak/launch.sh
```

## Configuration

Copy `config.example.toml` to `.system/h700/bin/config.toml` and edit it.
The most important section is `[cores]`, which maps each ROM folder tag to
its core `.so`. Resolution order is: `[cores]` entry → global
`launcher.core` → `<tag>_libretro.so`. User settings (brightness, volume,
favorites, per-core options…) persist under `.system/h700/userdata/`.
