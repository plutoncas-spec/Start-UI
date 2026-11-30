//! Escalado y dibujo nativo de los iconos del OSD y de la cabecera.
//!
//! La altura se toma de `Start.ttf` (`TextStyle::Title`, 24 px) y se aplica
//! como factor entero a los mapas de bits de `start-gfx`. El OSD conserva su
//! geometría histórica cuando ese factor es 1.

use std::sync::OnceLock;

use start_core::OsdKind;
use start_gfx::{
    draw_icon_24, icon_scale_for_text_height, Color, Framebuffer, Rect, TextRenderer, TextStyle,
    ICON_BRIGHTNESS_24, ICON_COLOR_TEMP_24, ICON_NATIVE_HEIGHT, ICON_VOLUME_24, TEXT_OUTLINE_PX,
};

use crate::{
    render::{
        battery_bottom_y, draw_chamfered_panel, GAMES_BADGE_BLOCK, HEADER_SIDE_MARGIN,
        IN_GAME_BAR_BG_ALPHA,
    },
    theme,
};

/// Hueco histórico del icono. Se mantiene para que la barra no se mueva.
pub(crate) const OSD_ICON_SLOT: i32 = 36;
/// Caja visible del glifo a escala 1.
pub(crate) const OSD_ICON_BOX: i32 = ICON_NATIVE_HEIGHT;
pub(crate) const OSD_GAP: i32 = 8;
pub(crate) const OSD_PAD: i32 = 6;
pub(crate) const OSD_BAR_WIDTH: i32 = 72;
pub(crate) const OSD_BAR_HEIGHT: i32 = 24;
/// Hueco exacto entre el borde inferior de la batería y el panel del OSD.
pub(crate) const OSD_BATTERY_GAP: i32 = 20;

/// Factor entero compartido por OSD, Wi-Fi y Bluetooth. Se calcula una sola
/// vez desde la métrica real del TTF; nunca hay escalado fraccionario.
pub(crate) fn icon_scale() -> u32 {
    static SCALE: OnceLock<u32> = OnceLock::new();
    *SCALE.get_or_init(|| {
        let text = TextRenderer::start_font().expect("embedded Start.ttf must load");
        icon_scale_for_text_height(text.line_height(TextStyle::Title))
    })
}

/// Alto en pantalla de un icono, igual al de la línea `Title` de `Start.ttf`.
pub(crate) fn icon_box() -> i32 {
    OSD_ICON_BOX * icon_scale() as i32
}

/// Grosor del contorno de texto seleccionado, escalado por el mismo factor.
pub(crate) fn icon_outline() -> i32 {
    TEXT_OUTLINE_PX * icon_scale() as i32
}

/// Dibuja cualquier icono nativo con el estilo del texto seleccionado.
pub(crate) fn draw_icon(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    bitmap: &[u32; 24],
    color: Color,
) {
    draw_icon_24(fb, x, y, bitmap, color, icon_scale());
}

/// Barra con el diseño del cuerpo de la batería (chaflán + contorno al 50 %),
/// sin terminal derecho. El relleno es continuo y proporcional a 0..100 %.
fn draw_osd_bar(fb: &mut Framebuffer, x: i32, y: i32, w: i32, h: i32, percent: u8) {
    let block = GAMES_BADGE_BLOCK;
    let cols = w / block;
    let rows = h / block;
    let body_filled = |row: i32, col: i32| {
        (0..rows).contains(&row)
            && (0..cols).contains(&col)
            && !((row == 0 || row == rows - 1) && (col == 0 || col == cols - 1))
    };
    let cell = |row: i32, col: i32| Rect::new(x + col * block, y + row * block, block, block);

    // Mismo contorno de 2 px al 50 % que el cuerpo de la batería.
    for row in -1..=rows {
        for col in -1..=cols {
            if body_filled(row, col) {
                continue;
            }
            let touches = (-1..=1).any(|dr| (-1..=1).any(|dc| body_filled(row + dr, col + dc)));
            if touches {
                fb.fill_rect_alpha(cell(row, col), Color::BLACK, 128);
            }
        }
    }

    // Carcasa blanca, separación negra y pozo gris: calcado de la batería.
    for row in 0..rows {
        for col in 0..cols {
            if body_filled(row, col) {
                fb.fill_rect(cell(row, col), theme::SELECTED);
            }
        }
    }
    let frame = |row: i32, col: i32| {
        body_filled(row, col)
            && (!body_filled(row - 1, col)
                || !body_filled(row + 1, col)
                || !body_filled(row, col - 1)
                || !body_filled(row, col + 1))
    };
    let gap = |row: i32, col: i32| {
        body_filled(row, col)
            && !frame(row, col)
            && (frame(row - 1, col)
                || frame(row + 1, col)
                || frame(row, col - 1)
                || frame(row, col + 1))
    };
    let well = |row: i32, col: i32| body_filled(row, col) && !frame(row, col) && !gap(row, col);

    for row in 0..rows {
        for col in 0..cols {
            if gap(row, col) {
                fb.fill_rect(cell(row, col), Color::BLACK);
            }
        }
    }

    let mut cells = 0;
    for row in 0..rows {
        for col in 0..cols {
            if well(row, col) {
                cells += 1;
            }
        }
    }
    let filled = (percent.min(100) as i32 * cells + 50) / 100;
    let mut seen = 0;
    for col in 0..cols {
        for row in 0..rows {
            if !well(row, col) {
                continue;
            }
            let color = if seen < filled {
                theme::SELECTED
            } else {
                theme::DIM
            };
            fb.fill_rect(cell(row, col), color);
            seen += 1;
        }
    }
}

/// Borde superior del panel: 20 px por debajo de la silueta de la batería.
fn osd_top() -> i32 {
    static TOP: OnceLock<i32> = OnceLock::new();
    *TOP.get_or_init(|| {
        let text = TextRenderer::start_font().expect("embedded Start.ttf must load");
        battery_bottom_y(&text) + OSD_BATTERY_GAP
    })
}

/// Rectángulo del OSD: conserva su ancho histórico, alinea su borde derecho
/// con el margen derecho de la batería y cuelga 20 px por debajo de ella.
pub(crate) fn osd_rect(layout: &crate::layout::Layout) -> Rect {
    let slot = OSD_ICON_SLOT.max(icon_box());
    let rect_w = OSD_PAD + slot + OSD_GAP + OSD_BAR_WIDTH + OSD_PAD;
    let rect_h = OSD_PAD + slot + OSD_PAD;
    Rect::new(
        layout.width - HEADER_SIDE_MARGIN - rect_w,
        osd_top(),
        rect_w,
        rect_h,
    )
}

/// OSD temporal flotante bajo la cabecera: rectángulo del numerador, icono en
/// caja fija y barra de nivel. Ni el marco ni la barra se mueven al cambiar de modo.
pub fn draw_osd(fb: &mut Framebuffer, layout: &crate::layout::Layout, kind: OsdKind, value: u8) {
    let rect = osd_rect(layout);
    let box_size = icon_box();
    let slot = OSD_ICON_SLOT.max(box_size);
    let rect_w = rect.w;
    let rect_h = rect.h;
    let x = rect.x;
    let y = rect.y;

    // Mismo RGBA que el fondo de la barra de medallones del Menú In-Game.
    draw_chamfered_panel(fb, x, y, rect_w, rect_h, IN_GAME_BAR_BG_ALPHA);

    let icon_x = x + OSD_PAD;
    let bar_x = icon_x + slot + OSD_GAP;
    let bar_y = y + (rect_h - OSD_BAR_HEIGHT) / 2;
    let icon_y = y + (rect_h - box_size) / 2;
    let icon: &[u32; 24] = match kind {
        OsdKind::Volume => &ICON_VOLUME_24,
        OsdKind::Brightness => &ICON_BRIGHTNESS_24,
        OsdKind::ColorTemperature => &ICON_COLOR_TEMP_24,
    };
    draw_icon(fb, icon_x, icon_y, icon, theme::SELECTED);

    draw_osd_bar(fb, bar_x, bar_y, OSD_BAR_WIDTH, OSD_BAR_HEIGHT, value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_scale_tracks_the_start_ttf_title_line() {
        let text = TextRenderer::start_font().unwrap();
        assert_eq!(text.line_height(TextStyle::Title), ICON_NATIVE_HEIGHT);
        assert_eq!(icon_scale(), 1);
        assert_eq!(icon_box(), 24);
        assert_eq!(icon_outline(), TEXT_OUTLINE_PX);
    }

    #[test]
    fn every_osd_bitmap_uses_the_shared_scale() {
        for bitmap in [
            &ICON_BRIGHTNESS_24,
            &ICON_VOLUME_24,
            &ICON_COLOR_TEMP_24,
            &start_gfx::ICON_WIFI_24,
            &start_gfx::ICON_BLUETOOTH_24,
        ] {
            let mut fb = Framebuffer::new(32, 32);
            fb.clear(Color::BLACK);
            draw_icon(&mut fb, 4, 4, bitmap, theme::SELECTED);
            assert!(
                fb.pixels().contains(&theme::SELECTED.0),
                "every icon must be drawn with the selected-text fill"
            );
        }
    }
}
