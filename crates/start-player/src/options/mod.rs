//! Modelos y estado del menú `Options` del player.
//!
//! Todo es Rust nativo: los archivos de configuración son TOML propio, los
//! shaders y cheats se modelan como datos puros y la navegación vive en la
//! sesión in-game. No se lanza ningún binario ni script de NextUI.

pub mod cht;
pub mod config;
pub mod core_options;
pub mod navigation;
pub mod overlay;
pub mod shader_preset;

pub use cht::{legacy_codes, Cheat, CheatFile, CheatState, CHEAT_TYPE_SET_TO_VALUE};
pub use config::{ConfigSource, OptionsConfig, SaveChangesState, CONSOLE_FILE, OPTIONS_DIR};
pub use core_options::{
    next_value, row_detail, seed_defaults, visible_rows, CoreCategory, CoreOption, CoreOptionTable,
    OptionRow, OptionRowKind,
};
pub use navigation::{
    frontend_visible_items, is_handheld_system, is_portable_tag, FrontendValues,
    InGameOptionsState, OptionsScreen, SaveChangesAction, FRONTEND_ITEMS, FRONTEND_LABELS,
    SAVE_CHANGES_ITEMS,
};
pub use overlay::{
    discover_overlay_entries_in, load_bezel, overlay_dir_for_rom, overlay_label, resolve_bezel,
    BezelImage, BEZEL_HEIGHT, BEZEL_WIDTH,
};
pub use shader_preset::{
    discover as discover_shaders, display_value, load as load_shader, shader_roots, ShaderEntry,
    ShaderFilter, ShaderPreset, ShaderState, MAX_SHADER_PASSES,
};
