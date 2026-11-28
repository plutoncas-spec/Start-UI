//! Layout and drawing for the 720x480 launcher.
//!
//! Drawing is allocation-free and only borrows the state it needs. Image
//! decoding and filesystem access happen once in `backdrop`, before drawing.

pub mod backdrop;
pub mod layout;
pub mod render;
pub mod theme;

pub use backdrop::{Backdrops, CoverCache, CoverImage, find_cover};
pub use layout::Layout;
pub use render::{
    draw_osd, render, render_in_game, render_overlays, render_power_screen, render_shell,
    InGameMenu, IN_GAME_ITEMS, POWER_ITEMS,
};
