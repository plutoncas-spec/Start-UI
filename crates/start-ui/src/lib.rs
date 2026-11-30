//! Layout and drawing for the 720x480 launcher.
//!
//! Drawing is allocation-free and only borrows the state it needs. Image
//! decoding and filesystem access happen once in `backdrop`, before drawing.

pub mod backdrop;
pub mod layout;
pub mod osd;
pub mod render;
pub mod theme;

pub use backdrop::{decode_scaled_png, Backdrops, CoverCache, CoverImage, find_cover};
pub use layout::Layout;
pub use render::{
    draw_adjustable_value, draw_list_cursor, draw_osd, render, render_in_game, render_overlays,
    render_power_screen, render_shell, InGameMenu, InGameOptionRowKind, InGameOptionsView,
    CHEATS_EMPTY_LABEL, IN_GAME_ITEMS, MENU_ITEM_LABELS, POWER_ITEMS, SETTINGS_ITEMS,
    SHADERS_EMPTY_LABEL, VALUE_OFF, VALUE_ON,
};
