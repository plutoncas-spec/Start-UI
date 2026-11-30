/// Packed `0x00RRGGBB` color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Color(pub u32);

/// Sombra interior opaca de 1 px sobre figuras blancas: gris frío `#B4B4BE`.
/// Se usa en el texto con foco y en el círculo de los medallones.
pub const INNER_SHADOW: Color = Color(0xB4B4BE);

impl Color {
    pub const BLACK: Color = Color(0x000000);
    pub const WHITE: Color = Color(0xF2F2F2);
    pub const FG: Color = Color(0xE6E6E6);
    pub const MUTED: Color = Color(0x8C8C8C);
    pub const DIM: Color = Color(0x5A5A5A);
    pub const FAINT: Color = Color(0x333333);
    pub const ACCENT: Color = Color(0x7DD3FC);
    pub const ACCENT_DIM: Color = Color(0x2B4B5C);
    pub const HIGHLIGHT: Color = Color(0x1C1C1C);
    pub const HIGHLIGHT_IDLE: Color = Color(0x111111);
    pub const BORDER: Color = Color(0x2A2A2A);
    pub const PANEL_BG: Color = Color(0x080808);
    pub const TOAST_BG: Color = Color(0x161616);
    pub const OK: Color = Color(0x86EFAC);
    pub const WARN: Color = Color(0xFCA5A5);
    pub const CHARGE: Color = Color(0xFDE68A);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color(((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
    }

    /// Color descriptor with an explicit alpha channel. The alpha lives in the
    /// unused high byte of `Color`; it is never written straight to the
    /// framebuffer. `draw_icon_24` uses it to blend the outline only.
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Color(
            ((a as u32) << 24)
                | ((r as u32) << 16)
                | ((g as u32) << 8)
                | (b as u32),
        )
    }

    pub const fn a(self) -> u8 {
        ((self.0 >> 24) & 0xFF) as u8
    }

    /// `(r, g, b, a)` with alpha `0` for plain `rgb` colors.
    pub const fn rgba_channels(self) -> (u8, u8, u8, u8) {
        (self.r(), self.g(), self.b(), self.a())
    }

    pub const fn r(self) -> u8 {
        ((self.0 >> 16) & 0xFF) as u8
    }

    pub const fn g(self) -> u8 {
        ((self.0 >> 8) & 0xFF) as u8
    }

    pub const fn b(self) -> u8 {
        (self.0 & 0xFF) as u8
    }

    /// Linear blend towards `dst` with `alpha` in `0..=255`.
    pub fn blend(self, dst: Color, alpha: u8) -> Color {
        if alpha == 0 {
            return dst;
        }
        if alpha == 255 {
            return self;
        }
        let a = alpha as u32;
        let inv = 255 - a;
        let r = (self.r() as u32 * a + dst.r() as u32 * inv + 127) / 255;
        let g = (self.g() as u32 * a + dst.g() as u32 * inv + 127) / 255;
        let b = (self.b() as u32 * a + dst.b() as u32 * inv + 127) / 255;
        Color::rgb(r as u8, g as u8, b as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_round_trip() {
        let c = Color::rgb(0x12, 0x34, 0x56);
        assert_eq!(c.0, 0x123456);
        assert_eq!((c.r(), c.g(), c.b()), (0x12, 0x34, 0x56));
    }

    #[test]
    fn blend_endpoints_are_exact() {
        let a = Color::rgb(255, 0, 0);
        let b = Color::rgb(0, 0, 255);
        assert_eq!(a.blend(b, 0), b);
        assert_eq!(a.blend(b, 255), a);
        assert_eq!(a.blend(b, 128).r(), 128);
    }

    #[test]
    fn rgba_keeps_rgb_channels_separate_from_alpha() {
        let outline = Color::rgba(0, 0, 0, 128);
        assert_eq!(outline.rgba_channels(), (0, 0, 0, 128));
        assert_eq!(Color::rgb(0x12, 0x34, 0x56).rgba_channels(), (0x12, 0x34, 0x56, 0));
    }
}
