//! 24×24 pixel-art icons for the OSD and the status cluster.
//!
//! The bitmaps are fixed Rust constants derived from the `pixelarticons`
//! source artwork. No SVG, PNG or runtime asset loader is involved: bit 23 of
//! each row is the leftmost pixel and bit 0 is the rightmost one.

use crate::{
    text::{TEXT_OUTLINE_ALPHA, TEXT_OUTLINE_COLOR, TEXT_OUTLINE_PX, TEXT_SELECTED_SHADOW},
    Color, Framebuffer,
};

/// Altura nativa de los mapas de bits; coincide con `line_height(Title)` de
/// `Press Start 2P.ttf` y de `Start.ttf` (24 px).
pub const ICON_NATIVE_HEIGHT: i32 = 24;

pub const ICON_BRIGHTNESS_24: [u32; 24] = [
    0b0000_0000_0000_0000_0000_0000, // y=0
    0b0000_0000_0000_0000_0000_0000, // y=1
    0b0000_0000_0001_1000_0000_0000, // y=2
    0b0000_0000_0001_1000_0000_0000, // y=3
    0b0000_0000_0001_1000_0000_0000, // y=4
    0b0000_0110_0000_0000_0110_0000, // y=5
    0b0000_0110_0000_0000_0110_0000, // y=6
    0b0000_0000_0111_1110_0000_0000, // y=7
    0b0000_0000_0111_1110_0000_0000, // y=8
    0b0000_0001_1000_0001_1000_0000, // y=9
    0b0000_0001_1000_0001_1000_0000, // y=10
    0b0011_1001_1000_0001_1001_1100, // y=11
    0b0011_1001_1000_0001_1001_1100, // y=12
    0b0000_0001_1000_0001_1000_0000, // y=13
    0b0000_0001_1000_0001_1000_0000, // y=14
    0b0000_0000_0111_1110_0000_0000, // y=15
    0b0000_0000_0111_1110_0000_0000, // y=16
    0b0000_0110_0000_0000_0110_0000, // y=17
    0b0000_0110_0000_0000_0110_0000, // y=18
    0b0000_0000_0001_1000_0000_0000, // y=19
    0b0000_0000_0001_1000_0000_0000, // y=20
    0b0000_0000_0001_1000_0000_0000, // y=21
    0b0000_0000_0000_0000_0000_0000, // y=22
    0b0000_0000_0000_0000_0000_0000, // y=23
];

/// Bluetooth (SVG exacto 24x24)
pub const ICON_BLUETOOTH_24: [u32; 24] = [
    0b0000_0000_0000_0000_0000_0000, // y=0
    0b0000_0000_0000_0000_0000_0000, // y=1
    0b0000_0000_0011_0000_0000_0000, // y=2
    0b0000_0000_0011_0000_0000_0000, // y=3
    0b0000_0000_0011_1100_0000_0000, // y=4
    0b0000_0000_0011_1100_0000_0000, // y=5
    0b0000_1100_0011_0011_0000_0000, // y=6
    0b0000_1100_0011_0011_0000_0000, // y=7
    0b0000_0011_0011_0011_0000_0000, // y=8
    0b0000_0011_0011_0011_0000_0000, // y=9
    0b0000_0000_1111_1100_0000_0000, // y=10
    0b0000_0000_1111_1100_0000_0000, // y=11
    0b0000_0000_1111_1100_0000_0000, // y=12
    0b0000_0000_1111_1100_0000_0000, // y=13
    0b0000_0011_0011_0011_0000_0000, // y=14
    0b0000_0011_0011_0011_0000_0000, // y=15
    0b0000_1100_0011_0011_0000_0000, // y=16
    0b0000_1100_0011_0011_0000_0000, // y=17
    0b0000_0000_0011_1100_0000_0000, // y=18
    0b0000_0000_0011_1100_0000_0000, // y=19
    0b0000_0000_0011_0000_0000_0000, // y=20
    0b0000_0000_0011_0000_0000_0000, // y=21
    0b0000_0000_0000_0000_0000_0000, // y=22
    0b0000_0000_0000_0000_0000_0000, // y=23
];

/// Wi-Fi / Señal inalámbrica (SVG exacto 24x24)
pub const ICON_WIFI_24: [u32; 24] = [
    0b0000_0000_0000_0000_0000_0000, // y=0
    0b0000_0000_0000_0000_0000_0000, // y=1
    0b0000_0000_0000_0000_0000_0000, // y=2
    0b0000_0000_0000_0000_0000_0000, // y=3
    0b0000_1111_1100_0000_0000_0000, // y=4
    0b0000_1111_1100_0000_0000_0000, // y=5
    0b0000_0000_0011_1100_0000_0000, // y=6
    0b0000_0000_0011_1100_0000_0000, // y=7
    0b0000_0000_0000_0011_0000_0000, // y=8
    0b0000_0000_0000_0011_0000_0000, // y=9
    0b0000_1111_1100_0000_1100_0000, // y=10
    0b0000_1111_1100_0000_1100_0000, // y=11
    0b0000_0000_0011_0000_1100_0000, // y=12
    0b0000_0000_0011_0000_1100_0000, // y=13
    0b0000_0000_0000_1100_0011_0000, // y=14
    0b0000_0000_0000_1100_0011_0000, // y=15
    0b0000_1111_0000_1100_0011_0000, // y=16
    0b0000_1111_0000_1100_0011_0000, // y=17
    0b0000_1111_0000_1100_0011_0000, // y=18
    0b0000_1111_0000_1100_0011_0000, // y=19
    0b0000_0000_0000_0000_0000_0000, // y=20
    0b0000_0000_0000_0000_0000_0000, // y=21
    0b0000_0000_0000_0000_0000_0000, // y=22
    0b0000_0000_0000_0000_0000_0000, // y=23
];

pub const ICON_VOLUME_24: [u32; 24] = [
    0b0000_0000_0000_0000_0000_0000, // y=0
    0b0000_0000_0000_0000_0000_0000, // y=1
    0b0000_0000_0001_1000_0000_0000, // y=2
    0b0000_0000_0001_1000_0000_0000, // y=3
    0b0000_0000_0111_1000_0000_0000, // y=4
    0b0000_0000_0111_1000_0000_0000, // y=5
    0b0000_0001_1001_1001_1110_0000, // y=6
    0b0000_0001_1001_1001_1110_0000, // y=7
    0b0001_1110_0001_1000_0001_1000, // y=8
    0b0001_1110_0001_1000_0001_1000, // y=9
    0b0001_1000_0001_1001_1001_1000, // y=10
    0b0001_1000_0001_1001_1001_1000, // y=11
    0b0001_1000_0001_1001_1001_1000, // y=12
    0b0001_1000_0001_1001_1001_1000, // y=13
    0b0001_1110_0001_1000_0001_1000, // y=14
    0b0001_1110_0001_1000_0001_1000, // y=15
    0b0000_0001_1001_1001_1110_0000, // y=16
    0b0000_0001_1001_1001_1110_0000, // y=17
    0b0000_0000_0111_1000_0000_0000, // y=18
    0b0000_0000_0111_1000_0000_0000, // y=19
    0b0000_0000_0001_1000_0000_0000, // y=20
    0b0000_0000_0001_1000_0000_0000, // y=21
    0b0000_0000_0000_0000_0000_0000, // y=22
    0b0000_0000_0000_0000_0000_0000, // y=23
];

pub const ICON_COLOR_TEMP_24: [u32; 24] = [
    0b0000_0000_0000_0000_0000_0000, // y=0
    0b0000_0000_0000_0000_0000_0000, // y=1
    0b0000_0000_0111_1110_0000_0000, // y=2
    0b0000_0000_0111_1110_0000_0000, // y=3
    0b0000_0001_1000_0001_1000_0000, // y=4
    0b0000_0001_1000_0001_1000_0000, // y=5
    0b0000_0111_1000_0001_1000_0000, // y=6
    0b0000_0111_1000_0001_1000_0000, // y=7
    0b0000_0001_1000_0001_1000_0000, // y=8
    0b0000_0001_1000_0001_1000_0000, // y=9
    0b0000_0001_1000_0001_1000_0000, // y=10
    0b0000_0111_1000_0001_1000_0000, // y=11
    0b0000_0111_1000_0001_1000_0000, // y=12
    0b0000_0001_1000_0001_1000_0000, // y=13
    0b0000_0001_1000_0001_1000_0000, // y=14
    0b0000_0001_1000_0001_1000_0000, // y=15
    0b0000_0111_1001_1001_1000_0000, // y=16
    0b0000_0111_1001_1001_1000_0000, // y=17
    0b0000_0001_1000_0001_1000_0000, // y=18
    0b0000_0001_1000_0001_1000_0000, // y=19
    0b0000_0000_0111_1110_0000_0000, // y=20
    0b0000_0000_0111_1110_0000_0000, // y=21
    0b0000_0000_0000_0000_0000_0000, // y=22
    0b0000_0000_0000_0000_0000_0000, // y=23
];

/// Candado para redes Wi-Fi protegidas, con el mismo origen de bits que el
/// resto de glifos (bit 23 = columna 0, bit 0 = columna 23).
pub const ICON_LOCK_24: [u32; 24] = [
    0b0000_0000_0000_0000_0000_0000, // y=0
    0b0000_0000_0000_0000_0000_0000, // y=1
    0b0000_0000_0111_1110_0000_0000, // y=2
    0b0000_0000_0111_1110_0000_0000, // y=3
    0b0000_0001_1000_0001_1000_0000, // y=4
    0b0000_0001_1000_0001_1000_0000, // y=5
    0b0000_0001_1000_0001_1000_0000, // y=6
    0b0000_0001_1000_0001_1000_0000, // y=7
    0b0000_0111_1111_1111_1110_0000, // y=8
    0b0000_0111_1111_1111_1110_0000, // y=9
    0b0001_1000_0000_0000_0001_1000, // y=10
    0b0001_1000_0000_0000_0001_1000, // y=11
    0b0001_1000_0000_0000_0001_1000, // y=12
    0b0001_1000_0000_0000_0001_1000, // y=13
    0b0001_1000_0000_0000_0001_1000, // y=14
    0b0001_1000_0000_0000_0001_1000, // y=15
    0b0001_1000_0000_0000_0001_1000, // y=16
    0b0001_1000_0000_0000_0001_1000, // y=17
    0b0001_1000_0000_0000_0001_1000, // y=18
    0b0001_1000_0000_0000_0001_1000, // y=19
    0b0000_0111_1111_1111_1110_0000, // y=20
    0b0000_0111_1111_1111_1110_0000, // y=21
    0b0000_0000_0000_0000_0000_0000, // y=22
    0b0000_0000_0000_0000_0000_0000, // y=23
];

const OUTLINE: Color = Color::rgba(
    TEXT_OUTLINE_COLOR.r(),
    TEXT_OUTLINE_COLOR.g(),
    TEXT_OUTLINE_COLOR.b(),
    TEXT_OUTLINE_ALPHA,
);

/// Entero, mínimo 1. El contexto de 24 px (`Title`/`List`, tanto en
/// `Press Start 2P.ttf` como en `Start.ttf`) da exactamente `scale = 1`.
pub fn icon_scale_for_text_height(text_height: i32) -> u32 {
    (text_height / ICON_NATIVE_HEIGHT).max(1) as u32
}

/// Caja de píxeles encendidos de un bitmap 24×24, en coordenadas relativas al
/// origen de dibujo. A diferencia de la caja de 24 px, sólo mide la tinta real:
/// los iconos tienen márgenes transparentes distintos (Wi‑Fi 4..19, BT 2..15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconInk {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl IconInk {
    pub fn width(self) -> i32 {
        self.right - self.left + 1
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top + 1
    }

    pub fn is_empty(self) -> bool {
        self.right < self.left || self.bottom < self.top
    }
}

/// Límites inclusivos de los bits encendidos. Incluye columnas que luego se
/// cubren con sombra interior; por eso es la caja de la silueta, no la del blanco.
pub fn icon_ink(bitmap: &[u32; 24]) -> IconInk {
    icon_bounds(|col, row| icon_pixel(bitmap, col, row))
}

/// Límites inclusivos de los píxeles que quedan blancos tras aplicar la sombra
/// interior (`inner_shadow`). Es la tinta realmente visible sobre la cabecera
/// negra y la referencia correcta para medir huecos.
pub fn icon_fill_ink(bitmap: &[u32; 24]) -> IconInk {
    icon_bounds(|col, row| {
        icon_pixel(bitmap, col, row) && !inner_shadow(bitmap, col, row)
    })
}

fn icon_bounds(keep: impl Fn(usize, usize) -> bool) -> IconInk {
    let mut ink = IconInk {
        left: 24,
        top: 24,
        right: -1,
        bottom: -1,
    };
    for row in 0..24usize {
        for col in 0..24usize {
            if !keep(col, row) {
                continue;
            }
            ink.top = ink.top.min(row as i32);
            ink.bottom = row as i32;
            ink.left = ink.left.min(col as i32);
            ink.right = ink.right.max(col as i32);
        }
    }
    ink
}

/// True when the source bitmap has an active pixel at logical `(col, row)`.
fn icon_pixel(bitmap: &[u32; 24], col: usize, row: usize) -> bool {
    bitmap[row] & (1u32 << (23 - col)) != 0
}

fn inner_shadow(bitmap: &[u32; 24], col: usize, row: usize) -> bool {
    let has_left = col > 0 && icon_pixel(bitmap, col - 1, row);
    let has_down = row + 1 < bitmap.len() && icon_pixel(bitmap, col, row + 1);
    !has_left || !has_down
}

/// True for a scaled destination pixel inside the icon silhouette.
fn scaled_pixel(bitmap: &[u32; 24], local_x: i32, local_y: i32, scale: i32) -> bool {
    if local_x < 0 || local_y < 0 {
        return false;
    }
    let size = ICON_NATIVE_HEIGHT * scale;
    if local_x >= size || local_y >= size {
        return false;
    }
    icon_pixel(
        bitmap,
        (local_x / scale) as usize,
        (local_y / scale) as usize,
    )
}

/// Sólido equivalente a la silueta de 2 px del texto seleccionado: cualquier
/// píxel de destino dentro de la distancia de contorno de un bit encendido.
fn touches_icon(
    bitmap: &[u32; 24],
    local_x: i32,
    local_y: i32,
    scale: i32,
    radius: i32,
) -> bool {
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if scaled_pixel(bitmap, local_x - dx, local_y - dy, scale) {
                return true;
            }
        }
    }
    false
}

fn write_block(fb: &mut Framebuffer, x: i32, y: i32, scale: i32, color: Color) {
    let fb_width = fb.width() as i32;
    let fb_height = fb.height() as i32;
    for sub_y in 0..scale {
        let dest_y = y + sub_y;
        if dest_y < 0 || dest_y >= fb_height {
            continue;
        }
        for sub_x in 0..scale {
            let dest_x = x + sub_x;
            if dest_x < 0 || dest_x >= fb_width {
                continue;
            }
            let index = dest_y as usize * fb_width as usize + dest_x as usize;
            fb.pixels_mut()[index] = color.0;
        }
    }
}

/// Dibuja un icono de 24×24 con el mismo trato que el texto seleccionado:
/// silueta negra al 50 % de `TEXT_OUTLINE_PX`, relleno opaco y sombra interior
/// de 1 px en `TEXT_SELECTED_SHADOW`. Todo se escala por un entero, sin AA.
pub fn draw_icon_24(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    bitmap: &[u32; 24],
    color: Color,
    scale: u32,
) {
    draw_icon_24_styled(fb, x, y, bitmap, color, scale, true);
}

/// Igual que `draw_icon_24`, pero permite omitir la sombra interior para que
/// el glifo adopte exactamente el tratamiento del texto sin foco de una fila.
pub fn draw_icon_24_styled(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    bitmap: &[u32; 24],
    color: Color,
    scale: u32,
    shadow: bool,
) {
    let scale = scale.max(1) as i32;
    let size = ICON_NATIVE_HEIGHT * scale;
    let radius = TEXT_OUTLINE_PX * scale;
    let fill = Color::rgb(color.r(), color.g(), color.b());
    let fb_width = fb.width() as i32;
    let fb_height = fb.height() as i32;

    // 1. Contorno: se mezcla una sola vez por píxel de destino.
    for local_y in -radius..size + radius {
        for local_x in -radius..size + radius {
            if scaled_pixel(bitmap, local_x, local_y, scale)
                || !touches_icon(bitmap, local_x, local_y, scale, radius)
            {
                continue;
            }
            let dest_x = x + local_x;
            let dest_y = y + local_y;
            if dest_x < 0 || dest_y < 0 || dest_x >= fb_width || dest_y >= fb_height {
                continue;
            }
            let index = dest_y as usize * fb_width as usize + dest_x as usize;
            let dst = Color(fb.pixels()[index]);
            fb.pixels_mut()[index] = OUTLINE.blend(dst, OUTLINE.a()).0;
        }
    }

    // 2. Relleno nítido, sin alpha y sin interpolación.
    for row in 0..24usize {
        for col in 0..24usize {
            if icon_pixel(bitmap, col, row) {
                write_block(fb, x + col as i32 * scale, y + row as i32 * scale, scale, fill);
            }
        }
    }

    // 3. Sombra interior, igual regla que el renderizador de texto con foco.
    if !shadow {
        return;
    }
    for row in 0..24usize {
        for col in 0..24usize {
            if icon_pixel(bitmap, col, row) && inner_shadow(bitmap, col, row) {
                write_block(
                    fb,
                    x + col as i32 * scale,
                    y + row as i32 * scale,
                    scale,
                    TEXT_SELECTED_SHADOW,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(fb: &Framebuffer, x: i32, y: i32) -> Color {
        Color(fb.pixels()[y as usize * fb.width() as usize + x as usize])
    }

    #[test]
    fn icon_ink_measures_the_tight_bitmap_bounds() {
        assert_eq!(
            icon_ink(&ICON_WIFI_24),
            IconInk { left: 4, top: 4, right: 19, bottom: 19 }
        );
        assert_eq!(
            icon_ink(&ICON_BLUETOOTH_24),
            IconInk { left: 4, top: 2, right: 15, bottom: 21 }
        );
        assert_eq!(
            icon_fill_ink(&ICON_WIFI_24),
            IconInk { left: 5, top: 4, right: 19, bottom: 18 }
        );
        assert_eq!(
            icon_fill_ink(&ICON_BLUETOOTH_24),
            IconInk { left: 5, top: 2, right: 15, bottom: 20 }
        );
        assert_eq!(
            icon_ink(&[0; 24]),
            IconInk { left: 24, top: 24, right: -1, bottom: -1 }
        );
        assert!(icon_ink(&[0; 24]).is_empty());
    }

    #[test]
    fn bitmaps_are_exactly_24_rows_of_24_pixels() {
        for bitmap in [
            &ICON_BRIGHTNESS_24,
            &ICON_WIFI_24,
            &ICON_BLUETOOTH_24,
            &ICON_VOLUME_24,
            &ICON_COLOR_TEMP_24,
            &ICON_LOCK_24,
        ] {
            assert_eq!(bitmap.len(), 24);
            for row in bitmap {
                assert_eq!(row >> 24, 0, "a row must not use more than 24 bits");
            }
        }
    }

    #[test]
    fn known_pixels_match_the_pixelart_sources() {
        // Brightness: hollow sun centre, upper ray and diagonal ray.
        assert!(icon_pixel(&ICON_BRIGHTNESS_24, 8, 11));
        assert!(!icon_pixel(&ICON_BRIGHTNESS_24, 11, 11));
        assert!(icon_pixel(&ICON_BRIGHTNESS_24, 12, 2));
        // Wi-Fi: top arc, lower arc and empty margin.
        assert!(icon_pixel(&ICON_WIFI_24, 8, 4));
        assert!(icon_pixel(&ICON_WIFI_24, 12, 14));
        assert!(!icon_pixel(&ICON_WIFI_24, 0, 4));
        // Bluetooth: centre cross, upper diagonal and empty margin.
        assert!(icon_pixel(&ICON_BLUETOOTH_24, 11, 9));
        assert!(icon_pixel(&ICON_BLUETOOTH_24, 11, 2));
        assert!(!icon_pixel(&ICON_BLUETOOTH_24, 0, 2));
        // Volume: left speaker edge and right sound wave.
        assert!(icon_pixel(&ICON_VOLUME_24, 4, 10));
        assert!(icon_pixel(&ICON_VOLUME_24, 20, 10));
        assert!(!icon_pixel(&ICON_VOLUME_24, 0, 10));
        // Colour temperature: bulb and right heat waves.
        assert!(icon_pixel(&ICON_COLOR_TEMP_24, 10, 20));
        assert!(icon_pixel(&ICON_COLOR_TEMP_24, 10, 3));
        assert!(!icon_pixel(&ICON_COLOR_TEMP_24, 20, 3));
        // Lock: shackle, body edge and empty margin.
        assert!(icon_pixel(&ICON_LOCK_24, 10, 2));
        assert!(icon_pixel(&ICON_LOCK_24, 4, 10));
        assert!(!icon_pixel(&ICON_LOCK_24, 0, 10));
    }

    #[test]
    fn icon_scale_comes_from_the_24px_text_line_and_is_always_integer() {
        assert_eq!(ICON_NATIVE_HEIGHT, 24);
        assert_eq!(icon_scale_for_text_height(24), 1);
        assert_eq!(icon_scale_for_text_height(48), 2);
        assert_eq!(icon_scale_for_text_height(16), 1, "minimum scale is 1");
    }

    #[test]
    fn draw_icon_24_outlines_then_fills_without_antialiasing() {
        let bg = Color::rgb(10, 20, 30);
        let fill = Color::rgb(125, 211, 252);
        let mut fb = Framebuffer::new(28, 28);
        fb.clear(bg);

        draw_icon_24(&mut fb, 1, 1, &ICON_BRIGHTNESS_24, fill, 1);

        assert_eq!(pixel(&fb, 9, 12), fill, "sun ray is crisp fill");
        assert_eq!(
            pixel(&fb, 3, 12),
            TEXT_SELECTED_SHADOW,
            "left icon edge gets the selected-text inner shadow"
        );
        assert_eq!(pixel(&fb, 0, 0), bg, "empty corners stay untouched");
        let expected_outline = OUTLINE.blend(bg, OUTLINE.a());
        assert_eq!(
            pixel(&fb, 12, 2),
            expected_outline,
            "upper ray gets the 50 % black text silhouette"
        );
        assert!(
            fb.pixels().iter().all(|px| px >> 24 == 0),
            "no alpha byte may leak into the framebuffer"
        );
    }

    #[test]
    fn draw_icon_24_styled_can_skip_the_inner_shadow() {
        let bg = Color::rgb(10, 20, 30);
        let fill = Color::rgb(200, 200, 200);
        let mut plain = Framebuffer::new(28, 28);
        plain.clear(bg);
        let mut shaded = Framebuffer::new(28, 28);
        shaded.clear(bg);

        draw_icon_24_styled(&mut plain, 1, 1, &ICON_BRIGHTNESS_24, fill, 1, false);
        draw_icon_24(&mut shaded, 1, 1, &ICON_BRIGHTNESS_24, fill, 1);

        // Brightness left edge (col 2, row 11) gets the selected shadow only
        // when the caller asks for the focused-text treatment.
        assert_eq!(pixel(&plain, 3, 12), fill);
        assert_eq!(pixel(&shaded, 3, 12), TEXT_SELECTED_SHADOW);
    }

    #[test]
    fn draw_icon_24_scale_expands_each_source_pixel_and_clips() {
        let bg = Color::rgb(40, 40, 40);
        let fill = Color::rgb(230, 230, 230);
        let mut fb = Framebuffer::new(60, 60);
        fb.clear(bg);

        draw_icon_24(&mut fb, 2, 2, &ICON_VOLUME_24, fill, 2);

        // Source pixel (col 4, row 10) is interior speaker ink, so it keeps
        // the plain fill instead of the selected-text inner shadow.
        for dy in 0..2 {
            for dx in 0..2 {
                assert_eq!(pixel(&fb, 10 + dx, 22 + dy), fill);
            }
        }
        assert_ne!(pixel(&fb, 3, 22), fill, "source gaps stay non-fill");

        // Drawing partly outside the framebuffer must not panic or wrap.
        let mut clipped = Framebuffer::new(8, 8);
        clipped.clear(bg);
        draw_icon_24(&mut clipped, -5, -5, &ICON_COLOR_TEMP_24, fill, 2);
        let outline = OUTLINE.blend(bg, OUTLINE.a()).0;
        assert!(
            clipped
                .pixels()
                .iter()
                .all(|px| {
                    *px == bg.0
                        || *px == fill.0
                        || *px == outline
                        || *px == TEXT_SELECTED_SHADOW.0
                }),
            "only background, fill, selected-text shadow and blended outline are valid"
        );
    }
}
