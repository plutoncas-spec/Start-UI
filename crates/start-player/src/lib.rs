//! Player libretro nativo para Start-UI (RG34XX / H700).
//!
//! Fase 1: carga dinámica del core, callbacks FFI y composición software del
//! frame en el framebuffer `0x00RRGGBB` de `start-gfx`. El menú in-game se
//! dibujará encima con `start-ui::render`, sin una segunda tubería EGL.

pub mod audio;
pub mod autosave;
pub mod core;
pub mod emu;
pub mod error;
pub mod ffi;
pub mod gpu;
pub mod pacer;
pub mod host;
pub mod input;
pub mod persist;
pub mod session;
pub mod transition;
pub mod video;

pub use audio::{
    clamp_samples, drc_ratio, drc_target, resample_and_push, AudioError, Resampler, Ring, Sink,
    OUTPUT_HZ,
};
pub use core::{AvInfo, ButtonMask, CoreError, Geometry, PixelFormat, RetroCore};
pub use error::{PlayerError, PlayerResult};
pub use ffi::Api;
pub use host::{default_dirs, LibretroCore};
pub use input::{retro_mask, Hotkeys, Pad, PadButton};
pub use persist::{atomic_write, png_rgb, safe_name, Store, SAVE_EXT, THUMB_H, THUMB_W};
pub use session::{run, Launch};
// El menú in-game se compondrá sobre el frame del core con este renderizador.
pub use start_ui::{render_in_game, render_overlays, InGameMenu, IN_GAME_ITEMS};
pub use video::{blit_nearest, fit_rect, thumbnail_rgb, OUT_H, OUT_W};

pub use session::{clear_auto_resume, read_auto_resume, write_auto_resume};
