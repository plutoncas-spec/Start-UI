//! Escalado y dibujo nativo de los iconos del OSD y de la cabecera.
//!
//! La altura se toma de `Start.ttf` (`TextStyle::Title`, 24 px) y se aplica
//! como factor entero a los mapas de bits de `start-gfx`. El OSD conserva su
//! geometría histórica cuando ese factor es 1.

use std::sync::OnceLock;

use start_core::OsdKind;
use start_gfx::{
    draw_icon_24, icon_ink, icon_scale_for_text_height, Color, Framebuffer, IconInk, Rect,
    TextRenderer, TextStyle, ICON_BRIGHTNESS_24, ICON_COLOR_TEMP_24, ICON_NATIVE_HEIGHT,
    ICON_VOLUME_24, TEXT_OUTLINE_PX,
};

use crate::{
    render::{
        battery_bottom_y, draw_battery_body, draw_chamfered_panel, BatteryFill, BatteryOutline,
        HEADER_SIDE_MARGIN, IN_GAME_BAR_BG_ALPHA,
    },
    theme,
};

/// Caja visible del glifo a escala 1, compartida con la cabecera.
pub(crate) const OSD_ICON_BOX: i32 = ICON_NATIVE_HEIGHT;
/// El OSD usa el doble de la matriz nativa; los iconos de estado siguen en ×1.
pub(crate) const OSD_ICON_SCALE: u32 = 2;
pub(crate) const OSD_GAP: i32 = 5;
/// Relleno horizontal del panel, medido desde las siluetas con contorno.
pub(crate) const OSD_PAD_X: i32 = 5;
/// Relleno vertical del panel, medido desde las siluetas con contorno.
pub(crate) const OSD_PAD_Y: i32 = 2;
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

/// Caja del icono del OSD a ×2.
pub(crate) fn osd_icon_box() -> i32 {
    OSD_ICON_BOX * OSD_ICON_SCALE as i32
}

/// Contorno del icono del OSD a ×2.
pub(crate) fn osd_icon_outline() -> i32 {
    TEXT_OUTLINE_PX * OSD_ICON_SCALE as i32
}

/// Silueta real de un icono del OSD a ×2, en coordenadas relativas al origen
/// de su caja de 48 px. Incluye el contorno de 4 px de `draw_icon_24`, por eso
/// puede ser más estrecha que la caja: brillo la llena, temperatura mide 32 px.
pub(crate) fn osd_icon_silhouette(bitmap: &[u32; 24]) -> IconInk {
    let ink = icon_ink(bitmap);
    let scale = OSD_ICON_SCALE as i32;
    let radius = osd_icon_outline();
    IconInk {
        left: ink.left * scale - radius,
        top: ink.top * scale - radius,
        right: (ink.right + 1) * scale - 1 + radius,
        bottom: (ink.bottom + 1) * scale - 1 + radius,
    }
}

/// El icono más ancho (brillo) manda el hueco horizontal; el de temperatura
/// manda la altura del contenido del panel.
pub(crate) fn osd_widest_icon_silhouette() -> IconInk {
    osd_icon_silhouette(&ICON_BRIGHTNESS_24)
}

pub(crate) fn osd_reference_icon_silhouette() -> IconInk {
    osd_icon_silhouette(&ICON_COLOR_TEMP_24)
}

/// Ancho reservado de la barra para el layout: el cuerpo más los 2 px de
/// contorno con que se calibró el panel. El contorno dibujado es de 4 px y se
/// extiende 2 px hacia los márgenes sin mover el relleno.
pub(crate) fn osd_bar_silhouette_width() -> i32 {
    OSD_BAR_WIDTH + 2 * TEXT_OUTLINE_PX
}

/// Alto reservado de la barra para centrarla, con el mismo contorno de 2 px.
pub(crate) fn osd_bar_silhouette_height() -> i32 {
    OSD_BAR_HEIGHT + 2 * TEXT_OUTLINE_PX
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

/// Icono del OSD, con el doble de tamaño que el de la cabecera.
fn draw_osd_icon(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    bitmap: &[u32; 24],
    color: Color,
) {
    draw_icon_24(fb, x, y, bitmap, color, OSD_ICON_SCALE);
}

/// Barra con la geometría del cuerpo de la batería, pero con el contorno de los
/// iconos a ×2. Pozo y columnas siguen intactos; el nivel avanza de izquierda a
/// derecha, como en el OSD histórico.
fn draw_osd_bar(fb: &mut Framebuffer, x: i32, y: i32, w: i32, h: i32, percent: u8) {
    draw_battery_body(
        fb,
        x,
        y,
        w,
        h,
        0,
        0,
        Some(percent.min(100)),
        theme::SELECTED,
        theme::DIM,
        BatteryFill::LeftToRight,
        BatteryOutline::IconLike,
    );
}

/// Borde superior del panel: 20 px por debajo de la silueta de la batería.
fn osd_top() -> i32 {
    static TOP: OnceLock<i32> = OnceLock::new();
    *TOP.get_or_init(|| {
        let text = TextRenderer::start_font().expect("embedded Start.ttf must load");
        battery_bottom_y(&text) + OSD_BATTERY_GAP
    })
}

/// Rectángulo del OSD: 5 px de relleno a los lados y 2 px arriba y abajo,
/// medidos desde la silueta real del icono más ancho (brillo) y desde la del
/// icono de temperatura. El
/// borde derecho sigue a 16 px de la pantalla y el superior a 20 px de la
/// batería.
pub(crate) fn osd_rect(layout: &crate::layout::Layout) -> Rect {
    let wide = osd_widest_icon_silhouette();
    let tall = osd_reference_icon_silhouette();
    debug_assert_eq!(
        wide.width(),
        osd_icon_box(),
        "the brightest icon must fill the native OSD box"
    );
    let rect_w = OSD_PAD_X + wide.width() + OSD_GAP + osd_bar_silhouette_width() + OSD_PAD_X;
    let rect_h = OSD_PAD_Y + tall.height() + OSD_PAD_Y;
    Rect::new(
        layout.width - HEADER_SIDE_MARGIN - rect_w,
        osd_top(),
        rect_w,
        rect_h,
    )
}

/// OSD temporal flotante bajo la cabecera: el panel enmarca el icono a ×2, el
/// hueco y la barra con 5 px a los lados y 2 px arriba y abajo. El hueco lo manda la
/// silueta de brillo, la más ancha; la altura y el margen inferior, la de
/// temperatura. Ni el marco ni la barra se mueven al cambiar de modo.
pub fn draw_osd(fb: &mut Framebuffer, layout: &crate::layout::Layout, kind: OsdKind, value: u8) {
    let rect = osd_rect(layout);
    let wide = osd_widest_icon_silhouette();
    let tall = osd_reference_icon_silhouette();

    // La caja se sitúa para que la silueta de brillo arranque a 5 px del borde
    // izquierdo y la de temperatura a 2 px del borde superior.
    let icon_x = rect.x + OSD_PAD_X - wide.left;
    let icon_y = rect.y + OSD_PAD_Y - tall.top;

    // Hueco de 5 px desde el bucle derecho de la silueta más ancha. El cuerpo
    // de la barra se centra dentro de la franja vertical de temperatura.
    let bar_silhouette_x = icon_x + wide.right + 1 + OSD_GAP;
    let bar_silhouette_y = icon_y + tall.top + (tall.height() - osd_bar_silhouette_height()) / 2;
    let bar_x = bar_silhouette_x + TEXT_OUTLINE_PX;
    let bar_y = bar_silhouette_y + TEXT_OUTLINE_PX;

    // Mismo RGBA que el fondo de la barra de medallones del Menú In-Game.
    draw_chamfered_panel(fb, rect.x, rect.y, rect.w, rect.h, IN_GAME_BAR_BG_ALPHA);

    let icon: &[u32; 24] = match kind {
        OsdKind::Volume => &ICON_VOLUME_24,
        OsdKind::Brightness => &ICON_BRIGHTNESS_24,
        OsdKind::ColorTemperature => &ICON_COLOR_TEMP_24,
    };
    draw_osd_icon(fb, icon_x, icon_y, icon, theme::SELECTED);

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
