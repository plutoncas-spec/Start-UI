//! Player libretro nativo para Start-UI (RG34XX / H700).
//!
//! Fase 1: carga dinámica del core, callbacks FFI y composición software del
//! frame en el framebuffer `0x00RRGGBB` de `start-gfx`. El menú in-game se
//! dibujará encima con `start-ui::render`, sin una segunda tubería EGL.

pub mod audio;
pub mod combo;
pub mod core;
pub mod cpus;
pub mod drc;
pub mod emu;
pub mod error;
pub mod ffi;
pub mod gpu;
pub mod host;
pub mod input;
pub mod options;
pub mod pacer;
pub mod persist;
pub mod session;
pub mod transition;
pub mod video;

pub use audio::{
    clamp_samples, drc_ratio, drc_target, resample_and_push, AudioError, Resampler, Ring, Sink,
    OUTPUT_HZ,
};
pub use combo::{ComboEngine, ShortcutAction, ShortcutValues, SHORTCUT_ITEMS};
pub use core::{AvInfo, ButtonMask, CoreError, Geometry, PixelFormat, RetroCore};
pub use error::{PlayerError, PlayerResult};
pub use ffi::Api;
pub use host::{default_dirs, LibretroCore};
pub use input::{
    default_mappings, retro_mask, BindTarget, ControlValues, Hotkeys, Mapping, Pad, PadButton,
    DEFAULT_MAPPINGS, MAPPING_SLOTS,
};
pub use persist::{
    atomic_write, png_rgb, safe_name, Store, LEGACY_THUMB_H, LEGACY_THUMB_W, SAVE_EXT,
};
pub use session::{flush_pending_saves, run, Launch};

/// Comprueba `resume.state` (slot 0) usando la misma ruta canónica que el player.
/// `system` y `rom` deben ser los mismos valores usados por `Outcome::Launch`/`Launch`.
pub fn has_resume(system: &str, rom: &std::path::Path) -> bool {
    start_core::has_resume(system, rom)
}

/// Borra solo `resume.state` (slot 0) y su thumbnail. Conserva `.sav` y slots 1..=9.
/// `system` y `rom` deben ser los mismos valores usados por `Outcome::Launch`.
pub fn clear_resume(system: &str, rom: &std::path::Path) -> std::io::Result<()> {
    let root = std::env::var_os("START_SD")
        .or_else(|| std::env::var_os("SDCARD_PATH"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/mnt/sdcard"));
    Store::clear_resume_for(root, system, rom)
}
// El menú in-game se compondrá sobre el frame del core con este renderizador.
pub use start_ui::{render_in_game, render_overlays, InGameMenu, IN_GAME_ITEMS};
pub use video::{blit_nearest, fit_rect, thumbnail_rgb, OUT_H, OUT_W};

pub use session::{
    bump_auto_resume_attempts, clear_auto_resume, clear_auto_resume_attempts, read_auto_resume,
    read_auto_resume_attempts, validate_auto_resume, write_auto_resume, AUTO_RESUME_MAX_ATTEMPTS,
};
