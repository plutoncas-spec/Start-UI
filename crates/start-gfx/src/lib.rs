//! Small, allocation-free drawing primitives on a 32-bit CPU framebuffer.
//!
//! Pixels use `0x00RRGGBB`, which is exactly the layout expected by
//! `softbuffer` and by a 32-bit XRGB Linux framebuffer. `Color::rgba` stores a
//! descriptor-only alpha in the unused high byte; it is blended before a pixel
//! is written and never leaks into the framebuffer.

pub mod color;
pub mod framebuffer;
pub mod icons;
pub mod rect;
pub mod text;

pub use color::{Color, INNER_SHADOW};
pub use framebuffer::Framebuffer;
pub use icons::{
    draw_icon_24, draw_icon_24_styled, icon_fill_ink, icon_ink, icon_scale_for_text_height, IconInk,
    ICON_BLUETOOTH_24, ICON_BRIGHTNESS_24, ICON_COLOR_TEMP_24, ICON_LOCK_24, ICON_VOLUME_24,
    ICON_WIFI_24, ICON_NATIVE_HEIGHT,
};
pub use rect::Rect;
pub use text::{
    GlyphInk, TextError, TextRenderer, TextStyle, TEXT_OUTLINE_ALPHA, TEXT_OUTLINE_COLOR,
    TEXT_OUTLINE_OFFSETS, TEXT_OUTLINE_PX, TEXT_SELECTED_SHADOW,
};
