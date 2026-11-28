//! Small, allocation-free drawing primitives on a 32-bit CPU framebuffer.
//!
//! Pixels use `0x00RRGGBB`, which is exactly the layout expected by
//! `softbuffer` and by a 32-bit XRGB Linux framebuffer.

pub mod color;
pub mod framebuffer;
pub mod rect;
pub mod text;

pub use color::{Color, INNER_SHADOW};
pub use framebuffer::Framebuffer;
pub use rect::Rect;
pub use text::{
    GlyphInk, TextError, TextRenderer, TextStyle, TEXT_OUTLINE_ALPHA, TEXT_OUTLINE_PX,
};
