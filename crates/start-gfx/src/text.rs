use fontdue::{Font, FontSettings};

use crate::color::Color;
use crate::framebuffer::Framebuffer;

/// Sombra interior opaca del texto con foco: equivalente a
/// `rgba(0x8C, 0x8C, 0x8C, 0xFF)` en un framebuffer `0x00RRGGBB`.
/// Los iconos bitmap reutilizan exactamente este color para heredar el
/// tratamiento del texto seleccionado.
pub const TEXT_SELECTED_SHADOW: Color = Color::rgb(0x8C, 0x8C, 0x8C);

const ATLAS_WIDTH: usize = 512;
const FIRST_CHAR: usize = 0x20;
const LAST_CHAR: usize = 0xFF;
const GLYPH_COUNT: usize = LAST_CHAR - FIRST_CHAR + 1;
const FALLBACK: usize = '?' as usize - FIRST_CHAR;

/// Anything at or above this coverage becomes fully opaque, anything below
/// becomes fully transparent. Glyphs are stored as a strict 1-bit mask, so no
/// antialiasing or blending ever reaches the framebuffer.
const COVERAGE_THRESHOLD: u8 = 128;

/// Every UI glyph gets a 1 px silhouette before its own colour is drawn.
/// The expanded masks are baked into a second atlas at startup, so a frame only
/// needs one extra mask blit per glyph and never allocates.
const OUTLINE_PX: usize = 1;
pub const TEXT_OUTLINE_PX: i32 = OUTLINE_PX as i32;
/// Contorno de texto: gris medio neutro opaco `rgb(84, 84, 88)` (el
/// mismo gris que el trazo de medallón en `Default`).
pub const TEXT_OUTLINE_COLOR: Color = Color::rgb(84, 84, 88);
pub const TEXT_OUTLINE_ALPHA: u8 = 255;

/// Contorno según el color del texto: el gris apagado sin foco
/// (`MUTED`/`DIM` neutros oscuros) lleva contorno negro puro para
/// maximizar la legibilidad; el resto (blanco, cabecera, etiquetas y
/// colores de acento) lleva el gris medio neutro `TEXT_OUTLINE_COLOR`.
fn outline_color_for(text_color: Color) -> Color {
    if text_color.r() == text_color.g() && text_color.g() == text_color.b() && text_color.r() < 160
    {
        Color::BLACK
    } else {
        TEXT_OUTLINE_COLOR
    }
}
/// The eight pixel-art neighbours used for the silhouette: the eight 1 px
/// neighbours (±1, ±1), (±1, 0) and (0, ±1). No intermediate coverage values
/// are ever generated.
pub const TEXT_OUTLINE_OFFSETS: [(i32, i32); 8] = [
    (-1, -1),
    (-1, 0),
    (-1, 1),
    (0, -1),
    (0, 1),
    (1, -1),
    (1, 0),
    (1, 1),
];

/// Integer sizes keep every glyph pixel aligned to the 720x480 grid.
/// Counter: numerador de juegos, no afecta medallones.
/// Badge: estilo dedicado para letras de medallones.
/// List: listas generales; Body intacto para OSK/Wi-Fi.
/// MenuList: menús; Title intacto para cabeceras.
const SIZES: [(f32, f32); 10] = [
    (8.0, 1.0),
    (16.0, 1.0),
    (24.0, 1.0),
    (32.0, 1.0),
    (10.0, 1.0),
    (23.0, 1.0),
    (24.0, 1.0),
    (32.0, 1.0),
    (32.0, 1.0),
    (20.0, 1.0),
];

/// Text size buckets. Glyphs are rasterized once at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextStyle {
    Small,
    Body,
    Title,
    Display,
    /// Uso exclusivo: numerador de juegos en pantalla Games (1px más que Small).
    Counter,
    /// Uso exclusivo: letra dentro de medallones (1px menos que Title).
    Badge,
    /// +1px sobre Body para listas generales; Body se conserva para OSK y lista Wi-Fi.
    List,
    /// +1px sobre Title para ítems del menú principal; Title se conserva para cabeceras.
    MenuList,
    /// Uso exclusivo: Power Screen a 4x (32 px, `(32.0, 1.0)`). No afecta a otras pantallas.
    Power,
    /// Uso exclusivo: etiquetas de la tarjeta de metadatos de juegos (20 px).
    Metadata,
}

impl TextStyle {
    fn index(self) -> usize {
        match self {
            TextStyle::Small => 0,
            TextStyle::Body => 1,
            TextStyle::Title => 2,
            TextStyle::Display => 3,
            TextStyle::Counter => 4,
            TextStyle::Badge => 5,
            TextStyle::List => 6,
            TextStyle::MenuList => 7,
            TextStyle::Power => 8,
            TextStyle::Metadata => 9,
        }
    }

    fn from_index(index: usize) -> Self {
        match index {
            0 => TextStyle::Small,
            1 => TextStyle::Body,
            2 => TextStyle::Title,
            3 => TextStyle::Display,
            4 => TextStyle::Counter,
            5 => TextStyle::Badge,
            6 => TextStyle::List,
            7 => TextStyle::MenuList,
            8 => TextStyle::Power,
            _ => TextStyle::Metadata,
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
    /// Cobertura 8-bit original; solo se conserva para Badge (subpixel fino).
    gray_pixels: Option<Vec<u8>>,
    outline_pixels: Vec<u8>,
    glyphs: [Glyph; GLYPH_COUNT],
    ascent: i32,
    line_height: i32,
}

/// Union of the eight 1 px-shifted copies of a glyph. The result is a strict
/// 1-bit mask, exactly like the glyph itself, and is packed into its own atlas
/// beside the original so drawing stays a pair of `draw_mask` calls.
fn outline_bitmap(src: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let ow = w + 2 * OUTLINE_PX;
    let oh = h + 2 * OUTLINE_PX;
    let mut out = vec![0u8; ow * oh];
    for &(dx, dy) in &TEXT_OUTLINE_OFFSETS {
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

/// Downscale por promedio de área de un glifo rasterizado a 32 px al tamaño
/// destino, con curva de nitidez: la cobertura media se reremapea con una
/// rampa estrecha (64..192) para que las astas queden uniformes y nítidas.
fn downscale_crisp(src: &[u8], src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Vec<u8> {
    let mut out = vec![0u8; dst_w * dst_h];
    for ty in 0..dst_h {
        let y0 = ty as f32 * src_h as f32 / dst_h as f32;
        let y1 = (ty + 1) as f32 * src_h as f32 / dst_h as f32;
        for tx in 0..dst_w {
            let x0 = tx as f32 * src_w as f32 / dst_w as f32;
            let x1 = (tx + 1) as f32 * src_w as f32 / dst_w as f32;
            let mut sum = 0.0f32;
            let mut area = 0.0f32;
            for sy in y0.floor() as i32..y1.ceil() as i32 {
                if sy < 0 || sy >= src_h as i32 {
                    continue;
                }
                let wy = y1.min(sy as f32 + 1.0) - y0.max(sy as f32);
                if wy <= 0.0 {
                    continue;
                }
                for sx in x0.floor() as i32..x1.ceil() as i32 {
                    if sx < 0 || sx >= src_w as i32 {
                        continue;
                    }
                    let wx = x1.min(sx as f32 + 1.0) - x0.max(sx as f32);
                    if wx <= 0.0 {
                        continue;
                    }
                    let weight = wx * wy;
                    sum += f32::from(src[sy as usize * src_w + sx as usize]) * weight;
                    area += weight;
                }
            }
            let coverage = if area > 0.0 { sum / area } else { 0.0 };
            out[ty * dst_w + tx] = if coverage <= 64.0 {
                0
            } else if coverage >= 192.0 {
                255
            } else {
                ((coverage - 64.0) * 255.0 / 128.0).round() as u8
            };
        }
    }
    out
}

impl Atlas {
    /// Atlas vacío para estilos no construidos por
    /// [`TextRenderer::from_bytes_styles`]: sin glifos (medida 0) pero con
    /// la altura de línea nominal del estilo.
    fn empty(px: f32) -> Self {
        Self {
            pixels: Vec::new(),
            gray_pixels: None,
            outline_pixels: Vec::new(),
            glyphs: [Glyph::default(); GLYPH_COUNT],
            ascent: (px * 0.8) as i32,
            line_height: px as i32,
        }
    }

    fn build(font: &Font, px: f32, spacing: f32, keep_gray: bool, crisp20: bool) -> Self {
        let line = font.horizontal_line_metrics(px);
        let ascent = line
            .map(|l| l.ascent.round() as i32)
            .unwrap_or((px * 0.8) as i32);
        let line_height = line
            .map(|l| l.new_line_size.round() as i32)
            .unwrap_or((px * spacing) as i32)
            .max(px as i32);

        let mut glyphs = [Glyph::default(); GLYPH_COUNT];
        #[allow(clippy::type_complexity)]
        let mut rows: Vec<(usize, usize, usize, usize, Vec<u8>, Option<Vec<u8>>)> =
            Vec::with_capacity(GLYPH_COUNT);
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
            // 20 px no es múltiplo entero de la rejilla nativa de 8 px (2.5×):
            // se rasteriza a 32 px (4× entero) y se reduce con promedio de
            // área + curva crisp, para no deformar las astas 2-3-2-3.
            let (glyph_w, glyph_h, glyph_left, glyph_top, advance, bitmap, gray) = if crisp20 {
                let (metrics, hi) = font.rasterize(ch, 32.0);
                let scale = px / 32.0;
                let adv = (metrics.advance_width * scale).round() as i16;
                if metrics.width == 0 || metrics.height == 0 {
                    (0, 0, 0, 0, adv, Vec::new(), None)
                } else {
                    let tw = ((metrics.width as f32 * scale).round() as usize).max(1);
                    let th = ((metrics.height as f32 * scale).round() as usize).max(1);
                    let bmp = downscale_crisp(&hi, metrics.width, metrics.height, tw, th);
                    let left = (metrics.xmin as f32 * scale).round() as i16;
                    let scaled_ymin = (metrics.ymin as f32 * scale).round() as i32;
                    (
                        tw,
                        th,
                        left,
                        -(scaled_ymin + th as i32) as i16,
                        adv,
                        bmp,
                        None,
                    )
                }
            } else {
                let (metrics, raw) = font.rasterize(ch, px);
                let gray = if keep_gray { Some(raw.clone()) } else { None };
                let mut bitmap = raw;
                for coverage in &mut bitmap {
                    *coverage = if *coverage >= COVERAGE_THRESHOLD {
                        255
                    } else {
                        0
                    };
                }
                (
                    metrics.width,
                    metrics.height,
                    metrics.xmin as i16,
                    -(metrics.ymin + metrics.height as i32) as i16,
                    metrics.advance_width.round() as i16,
                    bitmap,
                    gray,
                )
            };

            // Único punto de verdad del avance visible: el espacio (`' '`,
            // sin bitmap) guarda la mitad del avance crudo de la fuente
            // más 2 px exactos, con mínimo de 1 px antes del +2. El valor
            // almacenado en `Glyph` es el efectivo, así que `measure`,
            // todos los recorridos de pluma (draw/clipped/selected/badge)
            // y el truncado consumen exactamente el mismo número sin
            // definiciones duplicadas.
            let advance = if ch == ' ' {
                (advance / 2).max(1) + 2
            } else {
                advance
            };

            if glyph_w == 0 || glyph_h == 0 {
                glyphs[code - FIRST_CHAR] = Glyph {
                    advance,
                    ..Glyph::default()
                };
                continue;
            }

            let (outline, outline_w, outline_h) = outline_bitmap(&bitmap, glyph_w, glyph_h);

            if pen_x + glyph_w > ATLAS_WIDTH {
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
                w: glyph_w as u16,
                h: glyph_h as u16,
                left: glyph_left,
                top: glyph_top,
                advance,
                outline_x: outline_pen_x as u16,
                outline_y: outline_pen_y as u16,
            };
            rows.push((pen_x, pen_y, glyph_w, glyph_h, bitmap, gray));
            outline_rows.push((outline_pen_x, outline_pen_y, outline_w, outline_h, outline));
            pen_x += glyph_w + 1;
            row_height = row_height.max(glyph_h);
            outline_pen_x += outline_w + 1;
            outline_row_height = outline_row_height.max(outline_h);
        }

        let height = (pen_y + row_height).max(1).next_power_of_two();
        let outline_height = (outline_pen_y + outline_row_height)
            .max(1)
            .next_power_of_two();
        let mut pixels = vec![0u8; ATLAS_WIDTH * height];
        let mut gray_pixels = if keep_gray {
            Some(vec![0u8; ATLAS_WIDTH * height])
        } else {
            None
        };
        let mut outline_pixels = vec![0u8; ATLAS_WIDTH * outline_height];
        for (x, y, w, h, bitmap, gray) in rows {
            for row in 0..h {
                let src = &bitmap[row * w..][..w];
                let dst = (y + row) * ATLAS_WIDTH + x;
                pixels[dst..dst + w].copy_from_slice(src);
                if let (Some(gp), Some(gray)) = (gray_pixels.as_mut(), gray.as_ref()) {
                    let src = &gray[row * w..][..w];
                    gp[dst..dst + w].copy_from_slice(src);
                }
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
            gray_pixels,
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

#[derive(Clone)]
struct BadgeMask {
    mask: Vec<u8>,
    w: usize,
    h: usize,
    ink: GlyphInk,
    left: i32,
    top: i32,
    advance: i32,
}

/// Rasterizer plus prebaked glyph atlas for every style.
pub struct TextRenderer {
    atlases: [Atlas; 10],
    badge_masks: Vec<BadgeMask>, // 5 keys * 5 q, index = key_idx*5 + q_idx
}

impl TextRenderer {
    pub fn from_bytes(data: &[u8]) -> Result<Self, TextError> {
        Self::from_bytes_styles(
            data,
            &[
                TextStyle::Small,
                TextStyle::Body,
                TextStyle::Title,
                TextStyle::Display,
                TextStyle::Counter,
                TextStyle::Badge,
                TextStyle::List,
                TextStyle::MenuList,
                TextStyle::Power,
                TextStyle::Metadata,
            ],
        )
    }

    /// Como [`Self::from_bytes`] pero rasterizando **solo** los estilos
    /// indicados: el resto queda como atlas vacío (medida 0) y no se
    /// construyen las máscaras Badge salvo que `Badge` esté incluido.
    /// Pensado para el splash, que solo usa Small/Body/Title: ahorra
    /// ~70 % del tiempo de rasterización sin alterar sus píxeles.
    pub fn from_bytes_styles(data: &[u8], styles: &[TextStyle]) -> Result<Self, TextError> {
        let font = Font::from_bytes(data, FontSettings::default()).map_err(TextError::Font)?;
        let atlases = std::array::from_fn(|index| {
            let style = TextStyle::from_index(index);
            if !styles.contains(&style) {
                return Atlas::empty(SIZES[index].0);
            }
            let keep_gray = style == TextStyle::Badge; // Badge: gray subpixel
            let crisp20 = style == TextStyle::Metadata; // Metadata: crisp 20 px
            Atlas::build(&font, SIZES[index].0, SIZES[index].1, keep_gray, crisp20)
        });
        let mut r = Self {
            atlases,
            badge_masks: Vec::new(),
        };
        if styles.contains(&TextStyle::Badge) {
            r.build_badge_masks();
        }
        Ok(r)
    }

    fn build_badge_masks(&mut self) {
        let keys = ['A', 'B', 'X', 'Y', 'M'];
        let mut masks = Vec::with_capacity(keys.len() * 5);
        for ch in keys {
            for q in -2..=2 {
                let atlas = &self.atlases[TextStyle::Badge.index()];
                let glyph = *atlas.glyph(ch);
                let (mask, w, h, ink) =
                    self.compute_badge_subpixel_mask(ch, q).unwrap_or_else(|| {
                        (
                            Vec::new(),
                            0,
                            0,
                            GlyphInk {
                                offset_x: 0,
                                offset_y: 0,
                                width: 0,
                                height: 0,
                            },
                        )
                    });
                masks.push(BadgeMask {
                    mask,
                    w,
                    h,
                    ink,
                    left: glyph.left as i32 - 1,
                    top: glyph.top as i32,
                    advance: glyph.advance as i32,
                });
            }
        }
        self.badge_masks = masks;
    }

    /// Press Start 2P embedded at compile time, rasterized as a 1-bit font.
    pub fn embedded() -> Result<Self, TextError> {
        Self::from_bytes(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/Press Start 2P.ttf"
        )))
    }

    /// Fuente TTF `Start.ttf` del UI. Se usa sólo donde la especificación lo
    /// pide (puntos del visor de estados) para no alterar el resto de pantallas.
    pub fn start_font() -> Result<Self, TextError> {
        Self::from_bytes(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/Start.ttf"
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

    fn compute_badge_subpixel_mask(
        &self,
        ch: char,
        sub_x_q: i32,
    ) -> Option<(Vec<u8>, usize, usize, GlyphInk)> {
        let atlas = &self.atlases[TextStyle::Badge.index()];
        let gray = atlas.gray_pixels.as_ref()?;
        let glyph = *atlas.glyph(ch);
        if glyph.w == 0 || glyph.h == 0 {
            return None;
        }
        let w = glyph.w as usize;
        let h = glyph.h as usize;
        let out_w = w + 2;
        let mut out = vec![0u8; out_w * h];
        let shift = sub_x_q.clamp(-2, 2) as f32 / 4.0;
        for row in 0..h {
            let base = (glyph.y as usize + row) * ATLAS_WIDTH + glyph.x as usize;
            for col in 0..out_w {
                let src_x = col as f32 - 1.0 - shift;
                let coverage = if src_x < 0.0 || src_x > (w as f32 - 1.0) {
                    0.0
                } else {
                    let x0 = src_x.floor() as usize;
                    let x1 = (x0 + 1).min(w - 1);
                    let t = src_x - x0 as f32;
                    let c0 = gray[base + x0] as f32;
                    let c1 = gray[base + x1] as f32;
                    c0 + (c1 - c0) * t
                };
                out[row * out_w + col] = if coverage >= COVERAGE_THRESHOLD as f32 {
                    255
                } else {
                    0
                };
            }
        }

        let mut min_x = out_w as i32;
        let mut min_y = h as i32;
        let mut max_x = -1i32;
        let mut max_y = -1i32;
        for row in 0..h {
            for col in 0..out_w {
                if out[row * out_w + col] != 0 {
                    min_x = min_x.min(col as i32);
                    max_x = max_x.max(col as i32);
                    min_y = min_y.min(row as i32);
                    max_y = max_y.max(row as i32);
                }
            }
        }
        if max_x < 0 {
            return Some((
                out,
                out_w,
                h,
                GlyphInk {
                    offset_x: 0,
                    offset_y: 0,
                    width: 0,
                    height: 0,
                },
            ));
        }
        let ink = GlyphInk {
            offset_x: glyph.left as i32 + min_x - 1,
            offset_y: atlas.ascent + glyph.top as i32 + min_y,
            width: max_x - min_x + 1,
            height: max_y - min_y + 1,
        };
        Some((out, out_w, h, ink))
    }

    fn badge_mask_index(ch: char, sub_x_q: i32) -> Option<usize> {
        let key_idx = match ch {
            'A' => 0,
            'B' => 1,
            'X' => 2,
            'Y' => 3,
            'M' => 4,
            _ => return None,
        };
        let q = sub_x_q.clamp(-2, 2);
        let q_idx = (q + 2) as usize;
        Some(key_idx * 5 + q_idx)
    }

    pub fn badge_glyph_ink(&self, ch: char, sub_x_q: i32) -> GlyphInk {
        if let Some(idx) = Self::badge_mask_index(ch, sub_x_q) {
            if let Some(m) = self.badge_masks.get(idx) {
                return m.ink;
            }
        }
        self.compute_badge_subpixel_mask(ch, sub_x_q)
            .map(|(_, _, _, ink)| ink)
            .unwrap_or(GlyphInk {
                offset_x: 0,
                offset_y: 0,
                width: 0,
                height: 0,
            })
    }

    pub fn draw_badge_plain(
        &self,
        fb: &mut Framebuffer,
        x: i32,
        y: i32,
        key: &str,
        color: Color,
        sub_x_q: i32,
    ) -> i32 {
        let atlas = &self.atlases[TextStyle::Badge.index()];
        let baseline = y + atlas.ascent;
        let mut pen = x;
        for ch in key.chars() {
            if let Some(idx) = Self::badge_mask_index(ch, sub_x_q) {
                if let Some(m) = self.badge_masks.get(idx) {
                    if m.w > 0 && m.h > 0 {
                        fb.draw_mask(
                            pen + m.left,
                            baseline + m.top,
                            m.w as i32,
                            m.h as i32,
                            &m.mask,
                            m.w,
                            color,
                        );
                    }
                    pen += m.advance;
                    continue;
                }
            }
            let Some((mask, w, h, _)) = self.compute_badge_subpixel_mask(ch, sub_x_q) else {
                pen += atlas.glyph(ch).advance as i32;
                continue;
            };
            let glyph = atlas.glyph(ch);
            if glyph.w == 0 || h == 0 {
                pen += glyph.advance as i32;
                continue;
            }
            fb.draw_mask(
                pen + glyph.left as i32 - 1,
                baseline + glyph.top as i32,
                w as i32,
                h as i32,
                &mask,
                w,
                color,
            );
            pen += glyph.advance as i32;
        }
        pen
    }

    /// Draw at `(x, y)` where `y` is the top of the line, with the
    /// `TEXT_OUTLINE_PX` medium-gray opaque silhouette behind every glyph.
    /// Returns the pen x.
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
            let outline_color = outline_color_for(color);
            // First pass: every silhouette. Drawing them before any main glyph
            // keeps the outline of one character from covering its neighbour.
            let mut pen = x;
            for ch in text.chars() {
                let glyph = atlas.glyph(ch);
                if glyph.w > 0 {
                    let start = glyph.outline_y as usize * ATLAS_WIDTH + glyph.outline_x as usize;
                    fb.draw_mask_alpha(
                        pen + glyph.left as i32 - TEXT_OUTLINE_PX,
                        baseline + glyph.top as i32 - TEXT_OUTLINE_PX,
                        glyph.w as i32 + 2 * TEXT_OUTLINE_PX,
                        glyph.h as i32 + 2 * TEXT_OUTLINE_PX,
                        &atlas.outline_pixels[start..],
                        ATLAS_WIDTH,
                        outline_color,
                        TEXT_OUTLINE_ALPHA,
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

    pub fn draw_centered_plain(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        center_x: i32,
        y: i32,
        text: &str,
        color: Color,
    ) {
        let x = center_x - self.measure(style, text) / 2;
        self.draw_plain(fb, style, x, y, text, color);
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

    /// Dibuja texto con clip horizontal estricto [clip_x, clip_x+clip_w).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_clipped(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        x: i32,
        y: i32,
        clip_x: i32,
        clip_w: i32,
        text: &str,
        color: Color,
    ) -> i32 {
        let atlas = &self.atlases[style.index()];
        let baseline = y + atlas.ascent;
        let clip_h = fb.height() as i32;
        let outline_color = outline_color_for(color);

        let mut pen = x;
        for ch in text.chars() {
            let glyph = atlas.glyph(ch);
            if glyph.w > 0 {
                let start = glyph.outline_y as usize * ATLAS_WIDTH + glyph.outline_x as usize;
                fb.draw_mask_alpha_clipped(
                    pen + glyph.left as i32 - TEXT_OUTLINE_PX,
                    baseline + glyph.top as i32 - TEXT_OUTLINE_PX,
                    glyph.w as i32 + 2 * TEXT_OUTLINE_PX,
                    glyph.h as i32 + 2 * TEXT_OUTLINE_PX,
                    &atlas.outline_pixels[start..],
                    ATLAS_WIDTH,
                    outline_color,
                    TEXT_OUTLINE_ALPHA,
                    clip_x,
                    0,
                    clip_w,
                    clip_h,
                );
            }
            pen += glyph.advance as i32;
        }

        let mut pen = x;
        for ch in text.chars() {
            let glyph = atlas.glyph(ch);
            if glyph.w > 0 {
                let start = glyph.y as usize * ATLAS_WIDTH + glyph.x as usize;
                fb.draw_mask_alpha_clipped(
                    pen + glyph.left as i32,
                    baseline + glyph.top as i32,
                    glyph.w as i32,
                    glyph.h as i32,
                    &atlas.pixels[start..],
                    ATLAS_WIDTH,
                    color,
                    255,
                    clip_x,
                    0,
                    clip_w,
                    clip_h,
                );
            }
            pen += glyph.advance as i32;
        }
        pen
    }

    /// Igual que `draw`, pero con la sombra interior de 1 px del texto con foco.
    pub fn draw_selected(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        x: i32,
        y: i32,
        text: &str,
        color: Color,
    ) -> i32 {
        self.draw_selected_impl(fb, style, x, y, 0, fb.width() as i32, text, color)
    }

    /// Igual que `draw_centered`, pero con sombra interior (fila seleccionada).
    pub fn draw_centered_selected(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        center_x: i32,
        y: i32,
        text: &str,
        color: Color,
    ) {
        let x = center_x - self.measure(style, text) / 2;
        self.draw_selected(fb, style, x, y, text, color);
    }

    /// Igual que `draw_clipped`, pero con sombra interior para el marquee activo.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_clipped_selected(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        x: i32,
        y: i32,
        clip_x: i32,
        clip_w: i32,
        text: &str,
        color: Color,
    ) -> i32 {
        self.draw_selected_impl(fb, style, x, y, clip_x, clip_w, text, color)
    }

    /// Contorno exterior, relleno y sombra interior, en ese orden. La sombra es
    /// un subconjunto del relleno, así que nunca toca el contorno exterior.
    #[allow(clippy::too_many_arguments)]
    fn draw_selected_impl(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        x: i32,
        y: i32,
        clip_x: i32,
        clip_w: i32,
        text: &str,
        color: Color,
    ) -> i32 {
        let atlas = &self.atlases[style.index()];
        let baseline = y + atlas.ascent;
        let clip_h = fb.height() as i32;

        // 1. Silueta de contorno (negro en apagado, gris en activo),
        // igual que en `draw`/`draw_clipped`.
        let outline_color = outline_color_for(color);
        let mut pen = x;
        for ch in text.chars() {
            let glyph = atlas.glyph(ch);
            if glyph.w > 0 {
                let start = glyph.outline_y as usize * ATLAS_WIDTH + glyph.outline_x as usize;
                fb.draw_mask_alpha_clipped(
                    pen + glyph.left as i32 - TEXT_OUTLINE_PX,
                    baseline + glyph.top as i32 - TEXT_OUTLINE_PX,
                    glyph.w as i32 + 2 * TEXT_OUTLINE_PX,
                    glyph.h as i32 + 2 * TEXT_OUTLINE_PX,
                    &atlas.outline_pixels[start..],
                    ATLAS_WIDTH,
                    outline_color,
                    TEXT_OUTLINE_ALPHA,
                    clip_x,
                    0,
                    clip_w,
                    clip_h,
                );
            }
            pen += glyph.advance as i32;
        }

        // 2. Relleno del glifo en el color solicitado (blanco puro con el foco).
        let mut pen = x;
        for ch in text.chars() {
            let glyph = atlas.glyph(ch);
            if glyph.w > 0 {
                let start = glyph.y as usize * ATLAS_WIDTH + glyph.x as usize;
                fb.draw_mask_alpha_clipped(
                    pen + glyph.left as i32,
                    baseline + glyph.top as i32,
                    glyph.w as i32,
                    glyph.h as i32,
                    &atlas.pixels[start..],
                    ATLAS_WIDTH,
                    color,
                    255,
                    clip_x,
                    0,
                    clip_w,
                    clip_h,
                );
            }
            pen += glyph.advance as i32;
        }

        pen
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
        let prefix = self.truncated_prefix(style, max_width, text);
        if prefix.is_empty() {
            return x;
        }
        let pen = self.draw(fb, style, x, y, prefix, color);
        if prefix.len() == text.len() {
            pen
        } else {
            self.draw(fb, style, pen, y, "...", color)
        }
    }

    /// Igual que `draw_truncated`, pero con sombra interior para la fila con foco.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_truncated_selected(
        &self,
        fb: &mut Framebuffer,
        style: TextStyle,
        x: i32,
        y: i32,
        max_width: i32,
        text: &str,
        color: Color,
    ) -> i32 {
        let prefix = self.truncated_prefix(style, max_width, text);
        if prefix.is_empty() {
            return x;
        }
        let pen = self.draw_selected(fb, style, x, y, prefix, color);
        if prefix.len() == text.len() {
            pen
        } else {
            self.draw_selected(fb, style, pen, y, "...", color)
        }
    }

    /// Prefijo que cabe en `max_width` reservando sitio para los tres puntos.
    fn truncated_prefix<'a>(&self, style: TextStyle, max_width: i32, text: &'a str) -> &'a str {
        if self.measure(style, text) <= max_width {
            return text;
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
        &text[..cut]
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
    fn from_bytes_styles_only_builds_requested_styles() {
        let text = TextRenderer::from_bytes_styles(
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/fonts/Press Start 2P.ttf"
            )),
            &[TextStyle::Small, TextStyle::Body, TextStyle::Title],
        )
        .unwrap();
        // Estilos construidos: métricas reales.
        assert_eq!(text.line_height(TextStyle::Small), 8);
        assert_eq!(text.line_height(TextStyle::Body), 16);
        assert!(text.measure(TextStyle::Title, "M") > 0);
        assert!(text.badge_masks.is_empty(), "sin Badge no hay máscaras");
        // Estilos no construidos: atlas vacío (medida 0).
        assert_eq!(text.measure(TextStyle::Display, "M"), 0);
        assert_eq!(text.measure(TextStyle::Power, "M"), 0);
        assert_eq!(text.measure(TextStyle::Metadata, "M"), 0);
    }

    #[test]
    fn start_font_loads_for_the_state_view_dots() {
        let text = TextRenderer::start_font().unwrap();
        assert!(text.glyph_ink(TextStyle::Body, '.').width > 0);
        assert!(text.glyph_ink(TextStyle::List, '.').width > 0);
        assert_eq!(text.line_height(TextStyle::Body), 16);
        assert_eq!(text.line_height(TextStyle::List), 24);
    }

    #[test]
    fn power_style_is_exactly_thirty_two_pixels() {
        let text = TextRenderer::embedded().unwrap();
        assert_eq!(SIZES[TextStyle::Power.index()], (32.0, 1.0));
        assert_eq!(text.measure(TextStyle::Power, "M"), 32);
        assert!(text.line_height(TextStyle::Power) >= 32);
    }

    #[test]
    fn metadata_20px_keeps_even_stems() {
        let text = TextRenderer::embedded().unwrap();
        assert_eq!(SIZES[TextStyle::Metadata.index()], (20.0, 1.0));
        assert_eq!(text.line_height(TextStyle::Metadata), 20);
        assert_eq!(text.measure(TextStyle::Metadata, "M"), 20);

        // Las dos astas de la `H` (sin contorno) miden lo mismo cerca del
        // borde superior: el supersampling crisp no las deforma a 2/3 px.
        let mut fb = Framebuffer::new(64, 32);
        fb.clear(Color::BLACK);
        text.draw_plain(&mut fb, TextStyle::Metadata, 0, 0, "H", Color::WHITE);
        let ink_row = (0..32)
            .find(|&y| (0..64).any(|x| fb.pixels()[y * 64 + x] != 0))
            .unwrap();
        let mut runs: Vec<usize> = Vec::new();
        let mut run = 0usize;
        for x in 0..64 {
            if fb.pixels()[(ink_row + 1) * 64 + x] != 0 {
                run += 1;
            } else if run > 0 {
                runs.push(run);
                run = 0;
            }
        }
        if run > 0 {
            runs.push(run);
        }
        assert_eq!(runs.len(), 2, "H stems at row parametrization: {runs:?}");
        assert_eq!(runs[0], runs[1], "H stems must be equally thick: {runs:?}");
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
        for (index, atlas) in text.atlases.iter().enumerate() {
            // Metadata conserva la alfa intermedia de su curva crisp
            // (supersampling 32→20); el resto de estilos son binarios.
            if index == TextStyle::Metadata.index() {
                continue;
            }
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

        let expected_outline = TEXT_OUTLINE_COLOR.blend(background, TEXT_OUTLINE_ALPHA).0;
        assert_eq!(px(left - TEXT_OUTLINE_PX, edge_row), expected_outline);
        assert_eq!(px(edge_col, top - TEXT_OUTLINE_PX), expected_outline);
        assert_eq!(
            px(left - TEXT_OUTLINE_PX - 1, edge_row),
            background.0,
            "the silhouette stops after exactly TEXT_OUTLINE_PX (1 px)"
        );
        assert_eq!(px(edge_col, top - TEXT_OUTLINE_PX - 1), background.0);
    }

    #[test]
    fn dim_gray_text_gets_black_outline_bright_text_gets_gray_outline() {
        let text = TextRenderer::embedded().unwrap();
        let background = Color::rgb(40, 40, 40);
        let ink = text.glyph_ink(TextStyle::Body, 'A');
        let outline_px = |color: Color| {
            let mut fb = Framebuffer::new(120, 40);
            fb.clear(background);
            text.draw(&mut fb, TextStyle::Body, 20, 8, "A", color);
            let px = |x: i32, y: i32| fb.pixels()[(y * 120 + x) as usize];
            let left = 20 + ink.offset_x;
            let top = 8 + ink.offset_y;
            let edge_row = (top..top + ink.height)
                .find(|&py| px(left, py) == color.0)
                .expect("glyph ink edge");
            px(left - TEXT_OUTLINE_PX, edge_row)
        };
        assert_eq!(
            outline_px(Color::rgb(114, 114, 114)),
            Color::BLACK.0,
            "dim gray text keeps the pure-black outline"
        );
        assert_eq!(
            outline_px(Color::WHITE),
            TEXT_OUTLINE_COLOR.0,
            "bright text uses the medium gray outline"
        );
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
            fb.pixels().iter().all(|px| *px == Color::BLACK.0
                || *px == Color::WHITE.0
                || *px == TEXT_OUTLINE_COLOR.0),
            "only background, requested color and outline pixels are allowed"
        );
    }

    #[test]
    fn selected_text_has_no_inner_shadow_and_matches_unselected() {
        let text = TextRenderer::embedded().unwrap();
        let background = Color::rgb(40, 40, 40);
        let mut plain = Framebuffer::new(160, 48);
        plain.clear(background);
        text.draw(&mut plain, TextStyle::Body, 20, 8, "A", Color::WHITE);
        let mut focused = Framebuffer::new(160, 48);
        focused.clear(background);
        text.draw_selected(&mut focused, TextStyle::Body, 20, 8, "A", Color::WHITE);

        // `draw_selected` mantiene contorno externo + relleno puro, sin sombra interior.
        assert_eq!(
            plain.pixels(),
            focused.pixels(),
            "selected text must not add inner shadow"
        );
        assert!(focused.pixels().contains(&Color::WHITE.0));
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

    #[test]
    fn space_advance_is_half_plus_two_of_a_full_glyph_advance() {
        let text = TextRenderer::embedded().unwrap();
        // (estilo, avance crudo uniforme de la fuente, avance efectivo
        // del espacio = (crudo / 2).max(1) + 2). Los crudos son los
        // tamaños px de `SIZES` (8/16/24/32/10/23/24/32/32/20), iguales
        // para todo glifo no-espacio de Press Start 2P; el test los
        // verifica contra `measure` antes de fijar el espacio.
        let cases = [
            (TextStyle::Small, 8, 6),
            (TextStyle::Body, 16, 10),
            (TextStyle::Title, 24, 14),
            (TextStyle::Display, 32, 18),
            (TextStyle::Counter, 10, 7),
            (TextStyle::Badge, 23, 13),
            (TextStyle::List, 24, 14),
            (TextStyle::MenuList, 32, 18),
            (TextStyle::Power, 32, 18),
            (TextStyle::Metadata, 20, 12),
        ];
        for (style, expected_full, expected_space) in cases {
            let full = text.measure(style, "A");
            assert_eq!(full, expected_full, "{style:?}: avance crudo uniforme");
            assert!(full > 1, "{style:?}: el glifo lleno debe medir más de 1 px");
            // La fuente embebida es de avance uniforme entre glifos
            // no-espacio representativos: el espacio crudo (ya no
            // almacenado) medía lo mismo que `full`.
            for ch in ["B", "M", "a", "b", "i", "."] {
                assert_eq!(text.measure(style, ch), full, "{style:?}: {ch}");
            }
            let space = text.measure(style, " ");
            assert_eq!(
                space,
                (full / 2).max(1) + 2,
                "{style:?}: avance del espacio (mitad + 2)"
            );
            assert_eq!(
                space, expected_space,
                "{style:?}: avance exacto del espacio"
            );
            assert_eq!(
                text.measure(style, "a b"),
                text.measure(style, "a") + space + text.measure(style, "b"),
                "{style:?}: medida de «a b»"
            );
        }
        // Valor numérico exacto de la fuente embebida en Body (16 px):
        // glifo lleno 16, espacio efectivo 10, «a b» = 16 + 10 + 16.
        assert_eq!(text.measure(TextStyle::Body, " "), 10);
        assert_eq!(text.measure(TextStyle::Body, "a b"), 42);
    }

    #[test]
    fn drawing_pen_advances_by_measure_including_the_reduced_space() {
        let text = TextRenderer::embedded().unwrap();
        let mut fb = Framebuffer::new(220, 48);
        fb.clear(Color::BLACK);
        let (x, y) = (10, 8);
        let expected = x + text.measure(TextStyle::Body, "a b");
        assert_eq!(
            text.draw(&mut fb, TextStyle::Body, x, y, "a b", Color::WHITE),
            expected
        );
        assert_eq!(
            text.draw_plain(&mut fb, TextStyle::Body, x, y, "a b", Color::WHITE),
            expected
        );
        assert_eq!(
            text.draw_clipped(&mut fb, TextStyle::Body, x, y, x, 200, "a b", Color::WHITE),
            expected
        );
        assert_eq!(
            text.draw_selected(&mut fb, TextStyle::Body, x, y, "a b", Color::WHITE),
            expected
        );
        assert_eq!(
            text.draw_clipped_selected(&mut fb, TextStyle::Body, x, y, x, 200, "a b", Color::WHITE),
            expected
        );
        // La ruta Badge copia el avance del atlas; con claves «A B» el
        // espacio cae en el fallback y debe avanzar lo mismo que mide.
        let badge_expected = x + text.measure(TextStyle::Badge, "A B");
        assert_eq!(
            text.draw_badge_plain(&mut fb, x, y, "A B", Color::WHITE, 0),
            badge_expected
        );
    }

    #[test]
    fn start_font_space_advance_is_also_half_plus_two() {
        let text = TextRenderer::start_font().unwrap();
        // (estilo, avance lleno, avance efectivo del espacio). Start.ttf
        // no mide igual que Press Start 2P: su avance redondeado en
        // `Atlas::build` es 17 en Body (16 px) y 25 en List (24 px), así
        // que el espacio es (17 / 2) + 2 = 10 y (25 / 2) + 2 = 14.
        for (style, expected_full, expected_space) in
            [(TextStyle::Body, 17, 10), (TextStyle::List, 25, 14)]
        {
            let full = text.measure(style, "A");
            assert_eq!(full, expected_full, "{style:?}: avance lleno de Start.ttf");
            assert!(full > 1, "{style:?}: el glifo lleno debe medir más de 1 px");
            assert_eq!(text.measure(style, "B"), full, "{style:?}: avance uniforme");
            assert_eq!(
                text.measure(style, " "),
                (full / 2).max(1) + 2,
                "{style:?}: avance del espacio (mitad + 2)"
            );
            assert_eq!(
                text.measure(style, " "),
                expected_space,
                "{style:?}: avance exacto del espacio en Start.ttf"
            );
        }
    }
}
