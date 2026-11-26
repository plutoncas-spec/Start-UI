//! Layout and drawing for the 720x480 launcher.
//!
//! Drawing is allocation-free and only borrows the state it needs. Image
//! decoding and filesystem access happen once in `backdrop`, before drawing.

pub mod backdrop;
pub mod layout;
pub mod render;
pub mod theme;

pub use backdrop::Backdrops;
pub use layout::Layout;
pub use render::{render, render_in_game, render_overlays, render_shell, InGameMenu, IN_GAME_ITEMS};
