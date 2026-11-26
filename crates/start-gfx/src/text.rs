use fontdue::{Font, FontSettings};

use crate::color::Color;
use crate::framebuffer::Framebuffer;

const ATLAS_WIDTH: usize = 512;
const FIRST_CHAR: usize = 0x20;
const LAST_CHAR: usize = 0xFF;
const GLYPH_COUNT: usize = LAST_CHAR - FIRST_CHAR + 1;
const FALLBACK: usize = '?' as usize - FIRST_CHAR;

/// Anything at or above this coverage becomes fully opaque, anything below
/// becomes fully transparent. Glyphs are stored as a strict 1-bit mask, so no
/// antialiasing or blending ever reaches the framebuffer.
const COVERAGE_THRESHOLD: u8 = 128;

/// Every UI glyph gets a pure-black 2 px silhouette before its own colour is
/// drawn. The expanded masks are baked into a second atlas at startup, so a
/// frame only needs one extra mask blit per glyph and never allocates.
const OUTLINE_PX: usize = 2;
pub const TEXT_OUTLINE_PX: i32 = OUTLINE_PX as i32;
/// The eight pixel-art neighbours used for the silhouette: (±2, ±2), (±2, 0)
/// and (0, ±2). No intermediate coverage values are ever generated.
const OUTLINE_OFFSETS: [(i32, i32); 8] = [
    (-2, -2),
    (-2, 0),
    (-2, 2),
    (0, -2),
    (0, 2),
    (2, -2),
    (2, 0),
    (2, 2),
];

/// Integer sizes keep every glyph pixel aligned to the 720x480 grid.
const SIZES: [(f32, f32); 4] = [(8.0, 1.0), (16.0, 1.0), (24.0, 1.0), (32.0, 1.0)];

/// Text size buckets. Glyphs are rasterized once at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextStyle {
    Small,
    Body,
    Title,
    Display,
}

impl TextStyle {
    fn index(self) -> usize {
        match self {
            TextStyle::Small => 0,
            TextStyle::Body => 1,
            TextStyle::Title => 2,
            TextStyle::Display => 3,
        }
    }
}

/// Bounding box of the visible pixels of one glyph, relative to the `(x, y)`
/// origin passed to [`TextRenderer::draw`]. Side bearings and empty rows are
/// excluded so a glyph can be centred by its real ink instead of its advance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlyphInk {
    /// Offset from the draw origin to the first inked pixel.
    pub offset_x: i32,
    /// Offset from the draw origin to the first inked pixel.
    pub offset_y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Glyph {
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    left: i16,
    top: i16,
    advance: i16,
    /// Position of the pre-expanded black silhouette in `outline_pixels`.
    /// Its size is always `(w + 2 * OUTLINE_PX, h + 2 * OUTLINE_PX)`.
    outline_x: u16,
    outline_y: u16,
}

struct Atlas {
    pixels: Vec<u8>,
    outline_pixels: Vec<u8>,
    glyphs: [Glyph; GLYPH_COUNT],
    ascent: i32,
    line_height: i32,
}

/// Union of the eight 2 px-shifted copies of a glyph. The result is a strict
/// 1-bit mask, exactly like the glyph itself, and is packed into its own atlas
/// beside the original so drawing stays a pair of `draw_mask` calls.
fn outline_bitmap(src: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let ow = w + 2 * OUTLINE_PX;
    let oh = h + 2 * OUTLINE_PX;
    let mut out = vec![0u8; ow * oh];
    for &(dx, dy) in &OUTLINE_OFFSETS {
        for row in 0..h {
            for col in 0..w {
                if src[row * w + col] == 0 {
                    continue;
                }
                let x = col as i32 + OUTLINE_PX as i32 + dx;
                let y = row as i32 + OUTLINE_PX as i32 + dy;
                if (0..ow as i32).contains(&x) && (0..oh as i32).contains(&y) {
                    out[y as usize * ow + x as usize] = 255;
                }
            }
        }
    }
    (out, ow, oh)
}

impl Atlas {
    fn build(font: &Font, px: f32, spacing: f32) -> Self {
        let line = font.horizontal_line_metrics(px);
        let ascent = line
            .map(|l| l.ascent.round() as i32)
            .unwrap_or((px * 0.8) as i32);
        let line_height = line
            .map(|l| l.new_line_size.round() as i32)
            .unwrap_or((px * spacing) as i32)
            .max(px as i32);

        let mut glyphs = [Glyph::default(); GLYPH_COUNT];
        let mut rows: Vec<(usize, usize, usize, usize, Vec<u8>)> = Vec::with_capacity(GLYPH_COUNT);
        let mut outline_rows: Vec<(usize, usize, usize, usize, Vec<u8>)> =
            Vec::with_capacity(GLYPH_COUNT);
        let mut pen_x = 0usize;
        let mut pen_y = 0usize;
        let mut row_height = 0usize;
        let mut outline_pen_x = 0usize;
        let mut outline_pen_y = 0usize;
        let mut outline_row_height = 0usize;

        for code in FIRST_CHAR..=LAST_CHAR {
            let ch = char::from_u32(code as u32).unwrap_or('?');
            let (metrics, mut bitmap) = font.rasterize(ch, px);
            for coverage in &mut bitmap {
                *coverage = if *coverage >= COVERAGE_THRESHOLD {
                    255
                } else {
                    0
                };
            }
            let advance = metrics.advance_width.round() as i16;

            if metrics.width == 0 || metrics.height == 0 {
                glyphs[code - FIRST_CHAR] = Glyph {
                    advance,
                    ..Glyph::default()
                };
                continue;
            }

            let (outline, outline_w, outline_h) =
                outline_bitmap(&bitmap, metrics.width, metrics.height);

            if pen_x + metrics.width > ATLAS_WIDTH {
                pen_x = 0;
                pen_y += row_height + 1;
                row_height = 0;
            }
            if outline_pen_x + outline_w > ATLAS_WIDTH {
                outline_pen_x = 0;
                outline_pen_y += outline_row_height + 1;
                outline_row_height = 0;
            }

            glyphs[code - FIRST_CHAR] = Glyph {
                x: pen_x as u16,
                y: pen_y as u16,
                w: metrics.width as u16,
                h: metrics.height as u16,
                left: metrics.xmin as i16,
                top: -(metrics.ymin + metrics.height as i32) as i16,
                advance,
                outline_x: outline_pen_x as u16,
                outline_y: outline_pen_y as u16,
            };
            rows.push((pen_x, pen_y, metrics.width, metrics.height, bitmap));
            outline_rows.push((outline_pen_x, outline_pen_y, outline_w, outline_h, outline));
            pen_x += metrics.width + 1;
            row_height = row_height.max(metrics.height);
            outline_pen_x += outline_w + 1;
            outline_row_height = outline_row_height.max(outline_h);
        }

        let height = (pen_y + row_height).max(1).next_power_of_two();
        let outline_height = (outline_pen_y + outline_row_height)
            .max(1)
            .next_power_of_two();
        let mut pixels = vec![0u8; ATLAS_WIDTH * height];
        let mut outline_pixels = vec![0u8; ATLAS_WIDTH * outline_height];
        for (x, y, w, h, bitmap) in rows {
            for row in 0..h {
                let src = &bitmap[row * w..][..w];
                let dst = (y + row) * ATLAS_WIDTH + x;
                pixels[dst..dst + w].copy_from_slice(src);
            }
        }
        for (x, y, w, h, bitmap) in outline_rows {
            for row in 0..h {
                let src = &bitmap[row * w..][..w];
                let dst = (y + row) * ATLAS_WIDTH + x;
                outline_pixels[dst..dst + w].copy_from_slice(src);
            }
        }

        Self {
            pixels,
            outline_pixels,
            glyphs,
            ascent,
            line_height,
        }
    }

    fn glyph(&self, ch: char) -> &Glyph {
        let code = ch as usize;
        let index = if (FIRST_CHAR..=LAST_CHAR).contains(&code) {
            code - FIRST_CHAR
        } else {
            FALLBACK
        };
        &self.glyphs[index]
    }
}

/// Rasterizer plus prebaked glyph atlas for every style.
pub struct TextRenderer {
    atlases: [Atlas; 4],
}

impl TextRenderer {
    pub fn from_bytes(data: &[u8]) -> Result<Self, TextError> {
        let font = Font::from_bytes(data, FontSettings::default()).map_err(TextError::Font)?;
        let atlases = [
            Atlas::build(&font, SIZES[0].0, SIZES[0].1),
            Atlas::build(&font, SIZES[1].0, SIZES[1].1),
            Atlas::build(&font, SIZES[2].0, SIZES[2].1),
            Atlas::build(&font, SIZES[3].0, SIZES[3].1),
        ];
        Ok(Self { atlases })
    }

    /// Press Start 2P embedded at compile time, rasterized as a 1-bit font.
    pub fn embedded() -> Result<Self, TextError> {
        Self::from_bytes(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/Press Start 2P.ttf"
        )))
    }

    pub fn line_height(&self, style: TextStyle) -> i32 {
        self.atlases[style.index()].line_height
    }

    pub fn ascent(&self, style: TextStyle) -> i32 {
        self.atlases[style.index()].ascent
    }

    pub fn measure(&self, style: TextStyle, text: &str) -> i32 {
        let atlas = &self.atlases[style.index()];
        text.chars().map(|ch| atlas.glyph(ch).advance as i32).sum()
    }

    /// Visible-pixel box of a single glyph, in the coordinate space used by
    /// `draw`. Unlike `measure`, this ignores the font's built-in empty space
    /// on the right/bottom of Press Start 2P glyphs.
    pub fn glyph_ink(&self, style: TextStyle, ch: char) -> GlyphInk {
        let atlas = &self.atlases[style.index()];
        let glyph = atlas.glyph(ch);
        if glyph.w == 0 || glyph.h == 0 {
            return GlyphInk {
                offset_x: 0,
                offset_y: 0,
                width: 0,
                height: 0,
            };
        }

        let mut min_x = glyph.w as i32;
        let mut min_y = glyph.h as i32;
        let mut max_x = -1;
        let mut max_y = -1;
        for row in 0..glyph.h as usize {
            let base = (glyph.y as usize + row) * ATLAS_WIDTH + glyph.x as usize;
            for col in 0..glyph.w as usize {
                if atlas.pixels[base + col] != 0 {
                    min_x = min_x.min(col as i32);
                    max_x = max_x.max(col as i32);
                    min_y = min_y.min(row as i32);
                    max_y = max_y.max(row as i32);
                }
            }
        }
        if max_x < 0 {
            return GlyphInk {
                offset_x: 0,
                offset_y: 0,
                width: 0,
                height: 0,
            };
        }

        GlyphInk {
            offset_x: glyph.left as i32 + min_x,
            offset_y: atlas.ascent + glyph.top as i32 + min_y,
            width: max_x - min_x + 1,
            height: max_y - min_y + 1,
        }
    }

    /// Draw at `(x, y)` where `y` is the top of the line, with the 2 px pure
    /// black silhouette behind every glyph. Returns the pen x.
    pub fn draw(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        x: i32,
        y: i32,
        text: &str,
        color: Color,
    ) -> i32 {
        self.draw_impl(fb, style, x, y, text, color, true)
    }

    /// Draw the same 1-bit glyphs without a silhouette. Used only where text
    /// is already black on a white pixel-art shape, so an outline would be a
    /// redundant inner border.
    pub fn draw_plain(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        x: i32,
        y: i32,
        text: &str,
        color: Color,
    ) -> i32 {
        self.draw_impl(fb, style, x, y, text, color, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_impl(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        x: i32,
        y: i32,
        text: &str,
        color: Color,
        outlined: bool,
    ) -> i32 {
        let atlas = &self.atlases[style.index()];
        let baseline = y + atlas.ascent;

        if outlined {
            // First pass: every silhouette. Drawing them before any main glyph
            // keeps the outline of one character from covering its neighbour.
            let mut pen = x;
            for ch in text.chars() {
                let glyph = atlas.glyph(ch);
                if glyph.w > 0 {
                    let start = glyph.outline_y as usize * ATLAS_WIDTH + glyph.outline_x as usize;
                    fb.draw_mask(
                        pen + glyph.left as i32 - TEXT_OUTLINE_PX,
                        baseline + glyph.top as i32 - TEXT_OUTLINE_PX,
                        glyph.w as i32 + 2 * TEXT_OUTLINE_PX,
                        glyph.h as i32 + 2 * TEXT_OUTLINE_PX,
                        &atlas.outline_pixels[start..],
                        ATLAS_WIDTH,
                        Color::BLACK,
                    );
                }
                pen += glyph.advance as i32;
            }
        }

        let mut pen = x;
        for ch in text.chars() {
            let glyph = atlas.glyph(ch);
            if glyph.w > 0 {
                let start = glyph.y as usize * ATLAS_WIDTH + glyph.x as usize;
                fb.draw_mask(
                    pen + glyph.left as i32,
                    baseline + glyph.top as i32,
                    glyph.w as i32,
                    glyph.h as i32,
                    &atlas.pixels[start..],
                    ATLAS_WIDTH,
                    color,
                );
            }
            pen += glyph.advance as i32;
        }
        pen
    }

    pub fn draw_centered(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        center_x: i32,
        y: i32,
        text: &str,
        color: Color,
    ) {
        let x = center_x - self.measure(style, text) / 2;
        self.draw(fb, style, x, y, text, color);
    }

    pub fn draw_right(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        right: i32,
        y: i32,
        text: &str,
        color: Color,
    ) {
        let x = right - self.measure(style, text);
        self.draw(fb, style, x, y, text, color);
    }

    /// Draw text clipped to `max_width`, appending `...` when it does not fit.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_truncated(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        x: i32,
        y: i32,
        max_width: i32,
        text: &str,
        color: Color,
    ) -> i32 {
        let full = self.measure(style, text);
        if full <= max_width {
            return self.draw(fb, style, x, y, text, color);
        }

        let atlas = &self.atlases[style.index()];
        let ellipsis: i32 = "...".chars().map(|ch| atlas.glyph(ch).advance as i32).sum();
        let budget = (max_width - ellipsis).max(0);

        let mut width = 0;
        let mut cut = 0;
        for (index, ch) in text.char_indices() {
            let advance = atlas.glyph(ch).advance as i32;
            if width + advance > budget {
                break;
            }
            width += advance;
            cut = index + ch.len_utf8();
        }

        if cut == 0 {
            return x;
        }
        let pen = self.draw(fb, style, x, y, &text[..cut], color);
        self.draw(fb, style, pen, y, "...", color)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TextError {
    #[error("cannot parse font: {0}")]
    Font(&'static str),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_font_loads_and_measures() {
        let text = TextRenderer::embedded().unwrap();
        assert!(text.measure(TextStyle::Body, "Start-UI") > 20);
        assert!(text.line_height(TextStyle::Title) >= 20);
        assert_eq!(text.measure(TextStyle::Body, ""), 0);
    }

    #[test]
    fn draws_pixels_for_text() {
        let text = TextRenderer::embedded().unwrap();
        let mut fb = Framebuffer::new(200, 40);
        fb.clear(Color::BLACK);
        text.draw(&mut fb, TextStyle::Title, 4, 4, "ABC", Color::WHITE);
        assert!(fb.pixels().iter().any(|p| *p != 0));
    }

    #[test]
    fn truncation_never_overflows() {
        let text = TextRenderer::embedded().unwrap();
        let mut fb = Framebuffer::new(100, 40);
        let end = text.draw_truncated(
            &mut fb,
            TextStyle::Body,
            0,
            0,
            60,
            "A very long game title",
            Color::WHITE,
        );
        assert!(end <= 60 + 8);
    }

    #[test]
    fn every_glyph_is_a_binary_mask() {
        let text = TextRenderer::embedded().unwrap();
        for atlas in &text.atlases {
            for (name, pixels) in [("glyph", &atlas.pixels), ("outline", &atlas.outline_pixels)] {
                assert!(
                    pixels
                        .iter()
                        .all(|coverage| *coverage == 0 || *coverage == 255),
                    "{name} atlas must contain only fully transparent or opaque pixels"
                );
            }
        }
    }

    #[test]
    fn draw_adds_a_two_pixel_pure_black_outline() {
        let text = TextRenderer::embedded().unwrap();
        let background = Color::rgb(40, 40, 40);
        let mut fb = Framebuffer::new(120, 40);
        fb.clear(background);
        let ink = text.glyph_ink(TextStyle::Body, 'A');
        text.draw(&mut fb, TextStyle::Body, 20, 8, "A", Color::WHITE);
        let px = |x: i32, y: i32| fb.pixels()[(y * 120 + x) as usize];
        let left = 20 + ink.offset_x;
        let top = 8 + ink.offset_y;

        // The bounding box is not inked on every row/column, so find one real
        // glyph pixel on each edge instead of assuming the corner is filled.
        let edge_row = (top..top + ink.height)
            .find(|&py| px(left, py) == Color::WHITE.0)
            .expect("the left edge of A must contain glyph ink");
        let edge_col = (left..left + ink.width)
            .find(|&px_x| px(px_x, top) == Color::WHITE.0)
            .expect("the top edge of A must contain glyph ink");

        assert_eq!(px(left - TEXT_OUTLINE_PX, edge_row), Color::BLACK.0);
        assert_eq!(px(edge_col, top - TEXT_OUTLINE_PX), Color::BLACK.0);
        assert_eq!(
            px(left - TEXT_OUTLINE_PX - 1, edge_row),
            background.0,
            "the silhouette stops after exactly 2 px"
        );
        assert_eq!(px(edge_col, top - TEXT_OUTLINE_PX - 1), background.0);
    }

    #[test]
    fn draw_plain_skips_the_silhouette() {
        let text = TextRenderer::embedded().unwrap();
        let background = Color::rgb(40, 40, 40);
        let mut fb = Framebuffer::new(120, 40);
        fb.clear(background);
        let ink = text.glyph_ink(TextStyle::Body, 'A');
        text.draw_plain(&mut fb, TextStyle::Body, 20, 8, "A", Color::BLACK);
        let px = |x: i32, y: i32| fb.pixels()[(y * 120 + x) as usize];
        let left = 20 + ink.offset_x;
        let top = 8 + ink.offset_y;

        assert_eq!(px(left - TEXT_OUTLINE_PX, top), background.0);
        assert_eq!(px(left, top - TEXT_OUTLINE_PX), background.0);
    }

    #[test]
    fn text_uses_only_the_requested_color() {
        let text = TextRenderer::embedded().unwrap();
        let mut fb = Framebuffer::new(120, 32);
        fb.clear(Color::BLACK);
        text.draw(
            &mut fb,
            TextStyle::Body,
            2,
            2,
            "CRISP 1-BIT TEXT",
            Color::WHITE,
        );
        assert!(
            fb.pixels()
                .iter()
                .all(|px| *px == Color::BLACK.0 || *px == Color::WHITE.0),
            "no partially blended pixels are allowed"
        );
    }

    #[test]
    fn glyph_ink_excludes_the_font_side_bearings() {
        let text = TextRenderer::embedded().unwrap();
        for ch in ['A', 'B'] {
            let ink = text.glyph_ink(TextStyle::Title, ch);
            assert_eq!((ink.width, ink.height), (21, 21));
        }
    }

    #[test]
    fn sizes_land_on_the_eight_pixel_grid() {
        let text = TextRenderer::embedded().unwrap();
        assert_eq!(text.measure(TextStyle::Small, "M"), 8);
        assert_eq!(text.measure(TextStyle::Body, "M"), 16);
        assert_eq!(text.measure(TextStyle::Title, "M"), 24);
        assert_eq!(text.measure(TextStyle::Display, "M"), 32);
        assert_eq!(text.line_height(TextStyle::Body), 16);
    }
}
