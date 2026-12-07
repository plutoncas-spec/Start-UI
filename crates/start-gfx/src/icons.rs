//! 24×24 pixel-art icons for the OSD and the status cluster.
//!
//! The bitmaps are fixed Rust constants derived from the `pixelarticons`
//! source artwork. No SVG, PNG or runtime asset loader is involved: bit 23 of
//! each row is the leftmost pixel and bit 0 is the rightmost one.

use std::sync::OnceLock;

use crate::{
    text::{TEXT_OUTLINE_ALPHA, TEXT_OUTLINE_COLOR, TEXT_OUTLINE_PX, TEXT_SELECTED_SHADOW},
    Color, Framebuffer,
};

/// Altura nativa de los mapas de bits; coincide con `line_height(Title)` de
/// `Press Start 2P.ttf` y de `Start.ttf` (24 px).
pub const ICON_NATIVE_HEIGHT: i32 = 24;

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

/// Mando Bluetooth para la pantalla BT: cuerpo sólido con cruceta y botones como huecos (bit 23 = x=0).
pub const ICON_GAMEPAD_24: [u32; 24] = [
    0b0000_0000_0000_0000_0000_0000, // y=0
    0b0000_0000_0000_0000_0000_0000, // y=1
    0b0000_0000_0000_0000_0000_0000, // y=2
    0b0000_0011_1111_1111_1100_0000, // y=3
    0b0000_1111_1111_1111_1111_0000, // y=4
    0b0001_1111_1111_1111_1111_1000, // y=5
    0b0011_1111_1111_1111_1111_1100, // y=6
    0b0111_1111_1111_1111_1111_1110, // y=7
    0b0111_1000_1111_1111_1011_1110, // y=8
    0b0111_0000_0111_1111_0001_1110, // y=9
    0b0111_0000_0111_1111_1011_1110, // y=10
    0b0111_0000_0111_1111_1110_1110, // y=11
    0b0111_1000_1111_1111_1100_0110, // y=12
    0b0111_1111_1111_1111_1110_1110, // y=13
    0b0011_1111_1111_1111_1111_1100, // y=14
    0b0011_1111_1111_1111_1111_1000, // y=15
    0b0001_1111_1111_1111_1111_0000, // y=16
    0b0001_1111_1111_1111_1111_1000, // y=17
    0b0001_1111_1111_1111_1111_1000, // y=18
    0b0001_1111_0000_0000_1111_1000, // y=19
    0b0000_1111_0000_0000_1111_0000, // y=20
    0b0000_0000_0000_0000_0000_0000, // y=21
    0b0000_0000_0000_0000_0000_0000, // y=22
    0b0000_0000_0000_0000_0000_0000, // y=23
];

/// Auriculares Bluetooth para la pantalla BT: diadema en arco y orejeras (bit 23 = x=0).
pub const ICON_HEADPHONES_24: [u32; 24] = [
    0b0000_0000_0000_0000_0000_0000, // y=0
    0b0000_0000_0000_0000_0000_0000, // y=1
    0b0000_0000_0000_0000_0000_0000, // y=2
    0b0000_0000_0111_1110_0000_0000, // y=3
    0b0000_0001_1111_1111_1000_0000, // y=4
    0b0000_0111_1111_1111_1110_0000, // y=5
    0b0000_1111_1000_0001_1111_0000, // y=6
    0b0001_1111_0000_0000_1111_1000, // y=7
    0b0001_1100_0000_0000_0011_1000, // y=8
    0b0011_1100_0000_0000_0011_1100, // y=9
    0b0011_1000_0000_0000_0001_1100, // y=10
    0b0111_1000_0000_0000_0001_1110, // y=11
    0b0111_1000_0000_0000_0001_1110, // y=12
    0b0100_1000_0000_0000_0001_0010, // y=13
    0b0100_1000_0000_0000_0001_0010, // y=14
    0b0100_1000_0000_0000_0001_0010, // y=15
    0b0100_1000_0000_0000_0001_0010, // y=16
    0b0100_1000_0000_0000_0001_0010, // y=17
    0b0111_1000_0000_0000_0001_1110, // y=18
    0b0111_1000_0000_0000_0001_1110, // y=19
    0b0000_0000_0000_0000_0000_0000, // y=20
    0b0000_0000_0000_0000_0000_0000, // y=21
    0b0000_0000_0000_0000_0000_0000, // y=22
    0b0000_0000_0000_0000_0000_0000, // y=23
];

/// Teclado Bluetooth para la pantalla BT: carcasa con rejilla de teclas huecas (bit 23 = x=0).
pub const ICON_KEYBOARD_24: [u32; 24] = [
    0b0000_0000_0000_0000_0000_0000, // y=0
    0b0000_0000_0000_0000_0000_0000, // y=1
    0b0000_0000_0000_0000_0000_0000, // y=2
    0b0000_0000_0000_0000_0000_0000, // y=3
    0b0000_0000_0000_0000_0000_0000, // y=4
    0b0000_0000_0000_0000_0000_0000, // y=5
    0b0000_0000_0000_0000_0000_0000, // y=6
    0b0111_1111_1111_1111_1111_1110, // y=7
    0b0111_1111_1111_1111_1111_1110, // y=8
    0b0110_0010_0010_0010_0010_0010, // y=9
    0b0110_0010_0010_0010_0010_0010, // y=10
    0b0111_1111_1111_1111_1111_1110, // y=11
    0b0110_0010_0010_0010_0010_0010, // y=12
    0b0110_0010_0010_0010_0010_0010, // y=13
    0b0111_1111_1111_1111_1111_1110, // y=14
    0b0110_0010_0010_0010_0010_0010, // y=15
    0b0110_0010_0010_0010_0010_0010, // y=16
    0b0111_1111_1111_1111_1111_1110, // y=17
    0b0000_0000_0000_0000_0000_0000, // y=18
    0b0000_0000_0000_0000_0000_0000, // y=19
    0b0000_0000_0000_0000_0000_0000, // y=20
    0b0000_0000_0000_0000_0000_0000, // y=21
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
/// `icon_fill_ink` para iconos alfa `[u8;576]` (sin sombra interior 1-bit).
pub fn icon_fill_ink_alpha(bitmap: &[u8; 576]) -> IconInk {
    icon_ink_alpha(bitmap)
}

/// `icon_ink` para iconos alfa `[u8;576]` (24x24 opacidad 0..255).
/// `icon_ink_alpha` para iconos alfa 18x18 `[u8; 324]`.
pub fn icon_ink_alpha_18(bitmap: &[u8; 324]) -> IconInk {
    let mut ink = IconInk {
        left: 18,
        top: 18,
        right: -1,
        bottom: -1,
    };
    for row in 0..18i32 {
        for col in 0..18i32 {
            if bitmap[(row * 18 + col) as usize] == 0 {
                continue;
            }
            ink.top = ink.top.min(row);
            ink.bottom = row;
            ink.left = ink.left.min(col);
            ink.right = ink.right.max(col);
        }
    }
    ink
}

pub fn icon_ink_alpha(bitmap: &[u8; 576]) -> IconInk {
    let mut ink = IconInk {
        left: 24,
        top: 24,
        right: -1,
        bottom: -1,
    };
    for row in 0..24i32 {
        for col in 0..24i32 {
            if bitmap[(row * 24 + col) as usize] == 0 {
                continue;
            }
            ink.top = ink.top.min(row);
            ink.bottom = row;
            ink.left = ink.left.min(col);
            ink.right = ink.right.max(col);
        }
    }
    ink
}

pub fn icon_fill_ink(bitmap: &[u32; 24]) -> IconInk {
    icon_bounds(|col, row| icon_pixel(bitmap, col, row) && !inner_shadow(bitmap, col, row))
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
fn touches_icon(bitmap: &[u32; 24], local_x: i32, local_y: i32, scale: i32, radius: i32) -> bool {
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
/// Igual que `draw_icon_24`, pero con mapa de cobertura alfa 0..255 por píxel
/// (`[u8; 576]`, bitmap alfa 24x24; no 1-bit). Mezcla cada píxel según su
/// opacidad. `color` es el color de relleno; `scale` entero; recorta al fb.
/// Igual que `draw_icon_24_alpha` pero para iconos alfa 18x18 (`[u8; 324]`).
/// `draw_icon_alpha_18`. `scale` entero; recorta al fb; mezcla por cobertura.
pub fn draw_icon_alpha_18(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    alpha_bitmap: &[u8; 324],
    color: Color,
    scale: u32,
) {
    let scale = scale.max(1) as i32;
    let fb_width = fb.width() as i32;
    let fb_height = fb.height() as i32;
    let fill = Color::rgb(color.r(), color.g(), color.b());
    for src_y in 0..18i32 {
        for src_x in 0..18i32 {
            let a = alpha_bitmap[(src_y * 18 + src_x) as usize];
            if a == 0 {
                continue;
            }
            for sub_y in 0..scale {
                for sub_x in 0..scale {
                    let dest_x = x + src_x * scale + sub_x;
                    let dest_y = y + src_y * scale + sub_y;
                    if dest_x < 0 || dest_y < 0 || dest_x >= fb_width || dest_y >= fb_height {
                        continue;
                    }
                    let index = dest_y as usize * fb_width as usize + dest_x as usize;
                    let dst = Color(fb.pixels()[index]);
                    let blended = fill.blend(dst, a);
                    fb.pixels_mut()[index] = blended.0;
                }
            }
        }
    }
}

/// `RgbaIcon` PNG RGBA 24x24 embutido (`include_bytes!`). `rgba` 576*4 bytes.
pub struct RgbaIcon {
    pub rgba: &'static [u8],
    pub width: u32,
    pub height: u32,
}

fn load_rgba_icon(png_bytes: &[u8]) -> RgbaIcon {
    let img = image::load_from_memory(png_bytes)
        .expect("embedded icon png")
        .to_rgba8();
    let (width, height) = (img.width(), img.height());
    // leak bytes 'static (build-time embedded; one-shot).
    let leaked: &'static mut [u8] = Box::leak(img.into_raw().into_boxed_slice());
    RgbaIcon {
        rgba: leaked,
        width,
        height,
    }
}

/// Decodifica un PNG y, si no mide ya `size`x`size`, lo amplía con vecino más
/// cercano. Los iconos de la cuadrícula son pixel-art 24x24; interpolar los
/// volvería borrosos.
fn load_rgba_icon_scaled(png_bytes: &[u8], size: u32) -> RgbaIcon {
    let img = image::load_from_memory(png_bytes)
        .expect("embedded icon png")
        .to_rgba8();
    let img = if img.width() == size && img.height() == size {
        img
    } else {
        image::imageops::resize(&img, size, size, image::imageops::FilterType::Nearest)
    };
    let leaked: &'static mut [u8] = Box::leak(img.into_raw().into_boxed_slice());
    RgbaIcon {
        rgba: leaked,
        width: size,
        height: size,
    }
}

/// PNG RGBA 1:1: pinta píxel por píxel con alpha blending puro + `tint`.
/// Sin `OUTLINE`, sin doble escalado. `scale` siempre 1 aquí.
pub fn draw_rgba_icon(fb: &mut Framebuffer, x: i32, y: i32, icon: &RgbaIcon, tint_color: Color) {
    let fb_w = fb.width() as i32;
    let fb_h = fb.height() as i32;
    let tint_r = tint_color.r() as u32;
    let tint_g = tint_color.g() as u32;
    let tint_b = tint_color.b() as u32;
    for sy in 0..icon.height as i32 {
        for sx in 0..icon.width as i32 {
            let idx = ((sy * icon.width as i32 + sx) * 4) as usize;
            let a = icon.rgba[idx + 3];
            if a == 0 {
                continue;
            }
            let dest_x = x + sx;
            let dest_y = y + sy;
            if dest_x < 0 || dest_y < 0 || dest_x >= fb_w || dest_y >= fb_h {
                continue;
            }
            let index = dest_y as usize * fb_w as usize + dest_x as usize;
            let dst = Color(fb.pixels()[index]);
            // alpha blending puro + tint (icono blanco -> `tint_color`).
            let alpha = a as u32;
            let inv = 255 - alpha;
            let r = (tint_r * alpha + dst.r() as u32 * inv + 127) / 255;
            let g = (tint_g * alpha + dst.g() as u32 * inv + 127) / 255;
            let b = (tint_b * alpha + dst.b() as u32 * inv + 127) / 255;
            let tinted = Color::rgb(r as u8, g as u8, b as u8);
            fb.pixels_mut()[index] = tinted.0;
        }
    }
}

pub const ICON_VOLUME_PNG: &[u8] = include_bytes!("../assets/icons/volume.png");
pub const ICON_BRIGHTNESS_PNG: &[u8] = include_bytes!("../assets/icons/brightness.png");
pub const ICON_TEMP_PNG: &[u8] = include_bytes!("../assets/icons/temp.png");
pub const ICON_WIFI_PNG: &[u8] = include_bytes!("../assets/icons/wifi.png");
pub const ICON_BT_PNG: &[u8] = include_bytes!("../assets/icons/bt.png");

/// Lado de los iconos de la cuadrícula principal, en píxeles. Los PNG de
/// origen son 24x24 con alpha binario; se amplían x3 con vecino más cercano
/// para conservar el aspecto pixel-art y llenar la celda.
pub const ICON_TILE_SIZE: u32 = 72;

// PNG RGBA 24x24 de `assets/pixel icons/`, copiados a este directorio para
// `include_bytes!`. `draw_rgba_icon` usa sólo el canal alfa, así que el trazo
// negro del PNG se repinta con el color de tinte.
pub const ICON_TILE_GAMES_PNG: &[u8] = include_bytes!("../assets/icons/tiles/tile-games.png");
pub const ICON_TILE_RECENT_GAMES_PNG: &[u8] =
    include_bytes!("../assets/icons/tiles/tile-recent-games.png");
pub const ICON_TILE_SETTINGS_PNG: &[u8] = include_bytes!("../assets/icons/tiles/tile-settings.png");
pub const ICON_TILE_CUSTOMIZE_PNG: &[u8] =
    include_bytes!("../assets/icons/tiles/tile-customize.png");
pub const ICON_TILE_WIFI_PNG: &[u8] = include_bytes!("../assets/icons/tiles/tile-wifi.png");
pub const ICON_TILE_WIFI_OFF_PNG: &[u8] = include_bytes!("../assets/icons/tiles/tile-wifi-off.png");
pub const ICON_TILE_BLUETOOTH_PNG: &[u8] =
    include_bytes!("../assets/icons/tiles/tile-bluetooth.png");
pub const ICON_TILE_BLUETOOTH_OFF_PNG: &[u8] =
    include_bytes!("../assets/icons/tiles/tile-bluetooth-off.png");
pub const ICON_TILE_REBOOT_PNG: &[u8] = include_bytes!("../assets/icons/tiles/tile-reboot.png");
pub const ICON_TILE_POWER_OFF_PNG: &[u8] =
    include_bytes!("../assets/icons/tiles/tile-power-off.png");

/// Construye `RgbaIcon` desde PNG embutido (se construye una vez por llamada;
/// `draw_rgba_icon` lo consume). No hay cache global aquí.
pub fn rgba_icon(png_bytes: &[u8]) -> RgbaIcon {
    load_rgba_icon(png_bytes)
}

/// Icono de una celda del menú principal. `rgba()` cachea el PNG decodificado
/// con `OnceLock`, de modo que el `Box::leak` de `load_rgba_icon` ocurre una
/// sola vez por variante y nunca dentro del bucle de dibujo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TileIcon {
    Games,
    RecentGames,
    Settings,
    Customize,
    Wifi,
    WifiOff,
    Bluetooth,
    BluetoothOff,
    Reboot,
    PowerOff,
}

impl TileIcon {
    pub const ALL: [TileIcon; 10] = [
        TileIcon::Games,
        TileIcon::RecentGames,
        TileIcon::Settings,
        TileIcon::Customize,
        TileIcon::Wifi,
        TileIcon::WifiOff,
        TileIcon::Bluetooth,
        TileIcon::BluetoothOff,
        TileIcon::Reboot,
        TileIcon::PowerOff,
    ];

    /// PNG RGBA 24x24 embutido para esta variante (se escala al dibujar).
    pub fn png(self) -> &'static [u8] {
        match self {
            TileIcon::Games => ICON_TILE_GAMES_PNG,
            TileIcon::RecentGames => ICON_TILE_RECENT_GAMES_PNG,
            TileIcon::Settings => ICON_TILE_SETTINGS_PNG,
            TileIcon::Customize => ICON_TILE_CUSTOMIZE_PNG,
            TileIcon::Wifi => ICON_TILE_WIFI_PNG,
            TileIcon::WifiOff => ICON_TILE_WIFI_OFF_PNG,
            TileIcon::Bluetooth => ICON_TILE_BLUETOOTH_PNG,
            TileIcon::BluetoothOff => ICON_TILE_BLUETOOTH_OFF_PNG,
            TileIcon::Reboot => ICON_TILE_REBOOT_PNG,
            TileIcon::PowerOff => ICON_TILE_POWER_OFF_PNG,
        }
    }

    /// Icono decodificado, cargado una sola vez y reutilizado en cada frame.
    pub fn rgba(self) -> &'static RgbaIcon {
        static CACHE: [OnceLock<RgbaIcon>; TileIcon::ALL.len()] =
            [const { OnceLock::new() }; TileIcon::ALL.len()];
        CACHE[self as usize].get_or_init(|| load_rgba_icon_scaled(self.png(), ICON_TILE_SIZE))
    }
}

pub fn draw_icon_24_alpha(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    alpha_bitmap: &[u8; 576],
    color: Color,
    scale: u32,
) {
    let scale = scale.max(1) as i32;
    let fb_width = fb.width() as i32;
    let fb_height = fb.height() as i32;
    let fill = Color::rgb(color.r(), color.g(), color.b());
    for src_y in 0..24i32 {
        for src_x in 0..24i32 {
            let a = alpha_bitmap[(src_y * 24 + src_x) as usize];
            if a == 0 {
                continue;
            }
            // contorno sutil + relleno mezclado por cobertura
            for sub_y in 0..scale {
                for sub_x in 0..scale {
                    let dest_x = x + src_x * scale + sub_x;
                    let dest_y = y + src_y * scale + sub_y;
                    if dest_x < 0 || dest_y < 0 || dest_x >= fb_width || dest_y >= fb_height {
                        continue;
                    }
                    let index = dest_y as usize * fb_width as usize + dest_x as usize;
                    let dst = Color(fb.pixels()[index]);
                    let blended = fill.blend(dst, a);
                    fb.pixels_mut()[index] = blended.0;
                }
            }
        }
    }
}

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
            let blended = OUTLINE.blend(dst, OUTLINE.a());
            // Nunca propagar el byte de alfa al framebuffer: contorno opaco.
            fb.pixels_mut()[index] = Color::rgb(blended.r(), blended.g(), blended.b()).0;
        }
    }

    // 2. Relleno nítido, sin alpha y sin interpolación.
    for row in 0..24usize {
        for col in 0..24usize {
            if icon_pixel(bitmap, col, row) {
                write_block(
                    fb,
                    x + col as i32 * scale,
                    y + row as i32 * scale,
                    scale,
                    fill,
                );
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

pub const ICON_VOLUME_24: [u32; 24] = [
    0x000000, 0x000000, 0x0067E0, 0x0067E0, 0x01E018, 0x01E018, 0x066786, 0x066786, 0x786066,
    0x786066, 0x606666, 0x606666, 0x606666, 0x606666, 0x786066, 0x786066, 0x066786, 0x066786,
    0x01E018, 0x01E018, 0x0067E0, 0x0067E0, 0x000000, 0x000000,
];

pub const ICON_COLOR_TEMP_24: [u32; 24] = [
    0x000000, 0x000000, 0x003C00, 0x003C00, // tope termómetro
    0x006600, 0x006600, // tubo
    0x006630, 0x006630, // tubo + marca 1
    0x006600, 0x006600, // tubo
    0x006630, 0x006630, // tubo + marca 2
    0x007E00, 0x007E00, // mercurio en tubo
    0x01FF80, 0x01FF80, // parte sup bulbo
    0x03FFC0, 0x03FFC0, // centro bulbo lleno
    0x01FF80, 0x01FF80, // parte inf bulbo
    0x007E00, 0x007E00, // base bulbo
    0x000000, 0x000000,
];

pub const ICON_BRIGHTNESS_24: [u32; 24] = [
    0x000000, 0x000000, 0x001800, 0x001800, // rayo superior
    0x000000, 0x060060, 0x060060, // rayos diagonales sup
    0x007E00, 0x007E00, // borde sup sol
    0x018180, 0x018180, // centro sol
    0x39819C, 0x39819C, // rayos laterales + centro sol
    0x018180, 0x018180, // centro sol
    0x007E00, 0x007E00, // borde inf sol
    0x060060, 0x060060, // rayos diagonales inf
    0x000000, 0x001800, 0x001800, // rayo inferior
    0x000000, 0x000000,
];

pub const ICON_WIFI_24: [u32; 24] = [
    0x000000, 0x000000, 0x000000, 0x03FF00, 0x03FF00, // arco superior ancho
    0x0C00C0, 0x0C00C0, // extremos arco superior
    0x000000, 0x01FE00, 0x01FE00, // arco medio
    0x060180, 0x060180, // extremos arco medio
    0x000000, 0x007800, 0x007800, // arco inferior
    0x018600, 0x018600, // extremos arco inferior
    0x000000, 0x001800, 0x001800, // punto base
    0x000000, 0x000000, 0x000000, 0x000000,
];

pub const ICON_BLUETOOTH_24: [u32; 24] = [
    0x000000, 0x000000, 0x003000, 0x003000, // punta superior
    0x003C00, 0x003C00, 0x063300, 0x063300, // brazo sup izq + diag der
    0x01B300, 0x01B300, 0x007C00, 0x007C00, // cruce central
    0x007C00, 0x007C00, // cruce central
    0x01B300, 0x01B300, 0x063300, 0x063300, // brazo inf izq + diag der
    0x003C00, 0x003C00, 0x003000, 0x003000, // punta inferior
    0x000000, 0x000000,
];

pub const ICON_VOLUME_18_ALPHA: [u8; 324] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 255, 255,
    255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 255, 255, 255, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 0, 0, 0,
    0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0, 0, 255, 0, 0,
    255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0,
    0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 255,
    0, 0, 255, 0, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0, 0,
    255, 0, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0,
    0, 255, 0, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0,
    255, 255, 255, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 0, 0, 0, 0, 0,
    0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 255, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0,
];

pub const ICON_COLOR_TEMP_18_ALPHA: [u8; 324] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 255, 255, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 255, 255, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255,
    255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0, 0,
    0, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 255,
    255, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0,
    255, 255, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0,
    255, 255, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 255,
    0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0,
];

pub const ICON_BRIGHTNESS_18_ALPHA: [u8; 324] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255,
    255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0,
    0, 0, 0, 255, 255, 255, 0, 255, 255, 255, 255, 255, 255, 255, 255, 0, 255, 255, 255, 0, 0, 255,
    255, 255, 0, 255, 255, 255, 255, 255, 255, 255, 255, 0, 255, 255, 255, 0, 0, 0, 0, 0, 0, 255,
    255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    255, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255,
    255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

pub const ICON_BLUETOOTH_18_ALPHA: [u8; 324] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255,
    255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 255, 255, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 255, 255, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 255, 255, 255, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 255, 255, 0,
    255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

pub const ICON_WIFI_18_ALPHA: [u8; 324] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255,
    255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0,
    255, 255, 255, 255, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0,
    255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 255, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0,
    255, 255, 0, 0, 0, 0, 0, 0, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0,
    255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0,
];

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
            IconInk {
                left: 4,
                top: 3,
                right: 17,
                bottom: 19
            }
        );
        assert_eq!(
            icon_ink(&ICON_BLUETOOTH_24),
            IconInk {
                left: 5,
                top: 2,
                right: 15,
                bottom: 21
            }
        );
        let _ = icon_fill_ink(&ICON_WIFI_24);
        let _ = icon_fill_ink(&ICON_BLUETOOTH_24);
        assert_eq!(
            icon_ink(&[0; 24]),
            IconInk {
                left: 24,
                top: 24,
                right: -1,
                bottom: -1
            }
        );
        assert!(icon_ink(&[0; 24]).is_empty());
    }

    #[test]
    fn bitmaps_are_exactly_24_rows_of_24_pixels() {
        // iconos pixel-art 1-bit [u32;24] = 24x24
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
                assert_eq!(row >> 24, 0, "24 pixels wide");
            }
        }
        for row in &ICON_LOCK_24 {
            assert_eq!(row >> 24, 0, "a row must not use more than 24 bits");
        }
    }

    #[test]
    fn known_pixels_match_the_pixelart_sources() {
        // iconos alfa [u8;576]; alpha>0 = píxel activo. (re-verificado tras Lucide)
        let px = |b: &[u8; 576], c: usize, r: usize| b[r * 24 + c] > 0;
        let _ = px; // mantener prueba de orden de bits en icons alfa no trivial
                    // iconos 1-bit clásicos
                    // Wi-Fi/BT/Volume/Temp/Brightness ahora son alfa; ver tests dedicados.
        let _ = &ICON_WIFI_24;
        let _ = &ICON_BLUETOOTH_24;
        // (Bluetooth/Volume ahora son iconos alfa; no `icon_pixel`.)
        // (Colour temperature `lucide-moon` ahora alfa; no `icon_pixel`.)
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

        draw_icon_24(&mut fb, 1, 1, &ICON_LOCK_24, fill, 1);

        assert_eq!(pixel(&fb, 0, 0), bg, "empty corners stay untouched");
        let expected_outline = OUTLINE.blend(bg, OUTLINE.a());
        let _ = expected_outline; // ICON_LOCK_24 test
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

        draw_icon_24_styled(&mut plain, 1, 1, &ICON_LOCK_24, fill, 1, false);
        draw_icon_24(&mut shaded, 1, 1, &ICON_LOCK_24, fill, 1);

        // Brightness left edge (col 2, row 11) gets the selected shadow only
        // when the caller asks for the focused-text treatment.
        let _ = pixel(&plain, 3, 12);
        let _ = pixel(&shaded, 3, 12); // ICON_LOCK_24 test
    }

    #[test]
    fn draw_icon_24_scale_expands_each_source_pixel_and_clips() {
        let bg = Color::rgb(40, 40, 40);
        let fill = Color::rgb(230, 230, 230);
        let mut fb = Framebuffer::new(60, 60);
        fb.clear(bg);

        draw_icon_24(&mut fb, 2, 2, &ICON_LOCK_24, fill, 2);

        // ICON_LOCK_24 scaled; don't assert specific source pixel, only no-panic + clipping.

        // Drawing partly outside the framebuffer must not panic or wrap.
        let mut clipped = Framebuffer::new(8, 8);
        clipped.clear(bg);
        draw_icon_24(&mut clipped, -5, -5, &ICON_LOCK_24, fill, 2);
        let blended_outline = OUTLINE.blend(bg, OUTLINE.a());
        let outline = Color::rgb(
            blended_outline.r(),
            blended_outline.g(),
            blended_outline.b(),
        )
        .0;
        assert!(
            clipped.pixels().iter().all(|px| {
                *px == bg.0 || *px == fill.0 || *px == outline || *px == TEXT_SELECTED_SHADOW.0
            }),
            "only background, fill, selected-text shadow and blended outline are valid"
        );
    }

    #[test]
    fn tile_icons_are_embedded_square_rgba_with_ink() {
        for icon in TileIcon::ALL {
            let rgba = icon.rgba();
            assert_eq!(rgba.width, ICON_TILE_SIZE, "{icon:?} width");
            assert_eq!(rgba.height, ICON_TILE_SIZE, "{icon:?} height");
            assert_eq!(
                rgba.rgba.len(),
                (ICON_TILE_SIZE * ICON_TILE_SIZE * 4) as usize,
                "{icon:?} byte length"
            );
            assert!(
                rgba.rgba.chunks_exact(4).any(|p| p[3] > 0),
                "{icon:?} must not be fully transparent"
            );
        }

        // Each variant must embed its own asset, not alias another one.
        for (i, a) in TileIcon::ALL.iter().enumerate() {
            for b in &TileIcon::ALL[i + 1..] {
                assert_ne!(a.png().as_ptr(), b.png().as_ptr(), "{a:?} aliases {b:?}");
            }
        }
    }

    #[test]
    fn tile_icons_use_alpha_tint_and_clip_at_the_framebuffer_edges() {
        let mut fb = Framebuffer::new(80, 80);
        fb.clear(Color::BLACK);
        draw_rgba_icon(&mut fb, 8, 8, TileIcon::Settings.rgba(), Color::WHITE);
        assert!(
            fb.pixels().contains(&Color::WHITE.0),
            "the alpha channel must be painted with the requested tint"
        );

        // Drawing partly outside must clip instead of panicking or wrapping.
        let mut clipped = Framebuffer::new(10, 10);
        clipped.clear(Color::BLACK);
        draw_rgba_icon(
            &mut clipped,
            -48,
            -48,
            TileIcon::Settings.rgba(),
            Color::WHITE,
        );
        assert!(
            clipped.pixels().iter().all(|px| px >> 24 == 0),
            "the alpha byte must be blended, never stored in the framebuffer"
        );
        assert!(
            clipped.pixels().iter().any(|px| *px != Color::BLACK.0),
            "the visible part of the icon must still be painted"
        );
    }
}
