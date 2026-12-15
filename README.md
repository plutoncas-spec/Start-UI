<p align="center"><img src="assets/Bootlogo/start-brand.png" alt="Start-UI Logo" width="280" /></p>

# Start-UI

![Rust](https://img.shields.io/badge/rust-1.85%2B-dea584?logo=rust&logoColor=white)
![Target](https://img.shields.io/badge/target-aarch64--unknown--linux--gnu-blue)
![Platform](https://img.shields.io/badge/platform-Allwinner%20H700-lightgrey)

A minimalist Rust launcher and native Libretro frontend designed for retro
handheld consoles based on the **Allwinner H700** running BaseOS on
**fbdev + EGL/GLES2**.

> **Currently supported device: the Anbernic RG34XX only** — 720×480 panel,
> 3:2 aspect ratio. Support for 4:3 consoles (640×480) is planned for a
> future update.

**v0.1.0 is the first public release** (built in Rust). As an initial
release it may still contain minor bugs; these will be fixed with community
feedback — please report them on GitHub Issues and attach
`/mnt/sdcard/logs/start-ui.log`.

Start-UI boots straight into a fast, game-focused interface and runs games
in-process through a native Rust Libretro player. There is no `minarch.elf`,
no shell handoff, and no NextUI runtime on the card: BaseOS executes
`.system/h700/paks/MinUI.pak/launch.sh`, which `exec`s the single
`start-ui --device` binary.

## Installation

### First installation

1. Flash **BaseOS 1.4.0** to the microSD card first, and power the console
   on once so the partitions expand, before copying Start-UI.
2. Unzip **`StartUI-v0.1.0-base.zip`** at the root of the card, leaving the
   inner `StartUI.zip` intact at the root. **This base package is required
   for the first installation** — including if you are coming from
   NextUI/MinUI. (`StartUI.zip` alone is only for future updates once
   Start-UI is already installed.) Your existing `Roms/`, `Bios/`, `Saves/`
   and `States/` folders are preserved.
3. Power the console on. The in-device installer runs with a progress bar,
   deletes the zip when done, and Start-UI boots directly.

### Updating

Copy the new `StartUI.zip` (still zipped) to the microSD root and reboot.
**`StartUI.zip` is for updates only** — if Start-UI is not installed yet,
use `StartUI-v0.1.0-base.zip` from the first-installation steps above
instead. The launcher detects it, installs it preserving your games,
saves and settings, and boots the new version.

### Where to put your files

- **ROMs:** `Roms/<System (TAG)>/` — e.g. `Roms/Nintendo (NES)/`,
  `Roms/Game Boy Advance (GBA)/` (see the table under Features).
- **Cover art:** `Roms/<System (TAG)>/Covers/` — one image per game,
  named after the ROM file stem. The legacy `.media/` folder is still
  read as a fallback.
- **BIOS files:** `Bios/`.
- **Save files (SRAM):** `Saves/`.
- **Save states:** `States/`.

### Cover Art & Wallpapers

**Game covers**

- **Location:** `Roms/<System (TAG)>/Covers/<ROM stem>.png` — the image
  file must share the exact stem of its ROM (e.g. ROM `Mega Man 5.nes` →
  cover `Mega Man 5.png`). The legacy `<System (TAG)>/.media/` folder is
  still read as a fallback if no `Covers/` image exists.
- **Format:** PNG only (`.png`); JPG covers are not decoded.
- **Recommended size:** **300×300 px** (square). That is the cover frame
  size on the 720×480 screen. Any other size is automatically resized to
  300×300 — non-square artwork is stretched to fill the square, so use
  square images to avoid distortion.

**Wallpapers**

- **Location:** `Wallpapers/` at the SD root; pick one in
  `Settings → Customize → Background`. PNG and JPG/JPEG images are
  accepted.
- **Recommended size:** exactly **720×480** (the panel's native 3:2).
  Other sizes are stretched to fill the full screen.
- The name `bg.png` is reserved for the built-in default background
  (slot 0); a legacy `<sdcard>/.media/bg.png` is honored as that default.

## Features

- **Native Rust launcher (`start-launcher` / `start-ui`)** — a fluid 60 FPS
  interface, wallpaper/theme support, and
  favorites, recents and collections management.
- **Integrated Libretro player (`start-player`)** — native OpenGL ES 2.0 /
  fbdev player with handheld LCD screen effects (`Grid`, `LCD3x`, `Dot`),
  GLSL shader support, and scaling modes (`Aspect`, `Original`,
  `Fullscreen`, `Cropped`).
- **Exact PAL (50 Hz) & NTSC (60 Hz) pacing** — dynamic clock sync and 48 kHz
  audio DRC keep European PAL and NTSC games in sync, with no crackling or
  A/V drift.
- **Supported systems up to PlayStation 1** — the official catalogue is
  deliberately limited to classic 2D/32-bit systems (no N64, Dreamcast,
  PSP or NDS):

  | Folder under `Roms/` | Tag | Core |
  | --- | --- | --- |
  | `Game Boy (GB)` | `GB` | `gambatte` |
  | `Game Boy Color (GBC)` | `GBC` | `gambatte` |
  | `Game Boy Advance (GBA)` | `GBA` | `mgba` |
  | `Nintendo (NES)` | `NES` | `fceumm` |
  | `Super Nintendo (SNES)` | `SNES` | `snes9x` |
  | `Sega Genesis (SG)` | `SG` | `picodrive` (Genesis/Master System/Game Gear/Sega CD family, grouped under this single folder) |
  | `Play Station (PS)` | `PS` | `pcsx_rearmed` |

- **Curated core options** — clean, safe, preconfigured emulator menus for
  every system above. Risky or confusing options are hidden or forced to
  safe values underneath.
- **Stats-card contextual panel** — long-press `Start` (600 ms) on a
  selected game opens an in-place panel on its stats card, without
  leaving the list. From there you can add a favorite (immediate),
  remove a favorite or reset the play time (both ask for confirmation
  with a horizontal `Yes`/`No` selector, defaulting to `No`), and —
  when more than one core file is available for that system — choose an
  alternative core for the game. Reset is disabled while play time is 0.
- **Per-system overlays & bezels** — drop 720×480 PNG bezels into
  `Roms/<System (TAG)>/Overlays/` (for example
  `Roms/Nintendo (NES)/Overlays/`; a lowercase `overlays/` folder is
  also tolerated) and pick one in `Settings → Frontend → Overlay`.
  There is no global overlay folder: each bezel lives next to the ROMs
  of its own system, and release packages create that folder per system.
- **Screenshots with bottom OSD pill** — the `Screenshot` shortcut saves
  the current frame asynchronously (it never stalls the audio/video
  loop) to `Screenshots/<game>_<YYYYMMDD_HHMMSS>.png` in the SD root,
  creating the folder if needed. A bottom-centred OSD pill — mirroring
  the top pill's geometry and margin — confirms `Screenshot saved`
  (or the matching failure message) for about 1.8 seconds with a
  fade-out.
- **Flexible controls & Shortcuts (NextUI style)** — in
  `Settings → Controls`, remap buttons and toggle `Turbo A/B/X/Y`
  directly. In `Settings → Shortcuts`, press `A` for live capture
  (`Press button...`): a plain press binds the button directly, holding
  `M` while pressing binds `M + Button`, pressing `M` alone does
  nothing, `B` cancels the capture and `X` clears the binding
  (`X CLEAR`). Factory defaults are only seeded when no saved shortcut
  configuration exists.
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

- Runtime target: the **Anbernic RG34XX** (Allwinner H700, 720×480 3:2
  panel) running BaseOS over fbdev + EGL/GLES2; the installed system needs
  no NextUI runtime on the card (see Installation above).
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
- `dist/StartUI-v<version>-base.zip` — first-install package for a
  prepared BaseOS card: minimal bootstrap plus `StartUI.zip`, empty user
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
│   └── <System (TAG)>/            # e.g. Nintendo (NES), Play Station (PS)
│       ├── <roms…>
│       ├── Covers/                # optional cover art, one image per ROM stem
│       └── Overlays/              # optional 720×480 PNG bezels for this system
├── Saves/
├── Screenshots/                   # <game>_<YYYYMMDD_HHMMSS>.png (created on first capture)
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

System folders must use the long `Name (TAG)` form above — the scanner
does not recognize short `Roms/<TAG>` folders, and they are no longer
created.

## Configuration

Copy `config.example.toml` to `.system/h700/bin/config.toml` and edit it.
The most important section is `[cores]`, which maps each ROM folder tag to
its core `.so`. Resolution order is: `[cores]` entry → global
`launcher.core` → `<tag>_libretro.so`. User settings (brightness, volume,
favorites, per-core options…) persist under `.system/h700/userdata/`.

## Support

If Start-UI is useful to you, you can support its development on
[Ko-fi](https://ko-fi.com/danielcastro22359).
