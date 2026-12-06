//! Escalado y dibujo nativo de los iconos del OSD y de la cabecera.
//!
//! La altura se toma de `Start.ttf` (`TextStyle::Title`, 24 px) y se aplica
//! como factor entero a los mapas de bits de `start-gfx`. El OSD conserva su
//! geometría histórica cuando ese factor es 1.

use std::sync::OnceLock;

use start_core::OsdKind;
use start_gfx::{
    icon_ink, icon_scale_for_text_height, rgba_icon, Framebuffer, IconInk, Rect, RgbaIcon,
    TextRenderer, TextStyle, ICON_BRIGHTNESS_24, ICON_BRIGHTNESS_PNG, ICON_COLOR_TEMP_24,
    ICON_NATIVE_HEIGHT, ICON_TEMP_PNG, ICON_VOLUME_PNG, TEXT_OUTLINE_PX,
};

use crate::{
    render::{draw_chamfered_panel, draw_rgba_icon_outlined_scaled, IN_GAME_BAR_BG_ALPHA},
    theme,
};

/// Caja visible del glifo a escala 1, compartida con la cabecera.
pub(crate) const OSD_ICON_BOX: i32 = ICON_NATIVE_HEIGHT;
/// El OSD usa el doble de la matriz nativa (`48×48`); los iconos de estado siguen en ×1.
pub(crate) const OSD_ICON_SCALE: u32 = 2; // 2x 24x24 -> 48x48
pub(crate) const OSD_GAP: i32 = 8;
/// Relleno horizontal del panel, medido desde las siluetas con contorno.
pub(crate) const OSD_PAD_X: i32 = 8;
/// Relleno vertical del panel, medido desde las siluetas con contorno.
pub(crate) const OSD_PAD_Y: i32 = 4;
/// Bajada vertical del OSD respecto a su posición centrada en la cabecera.
pub(crate) const OSD_Y_OFFSET_PX: i32 = 10;
/// Barra más larga para aprovechar la zona superior derecha.
pub(crate) const OSD_BAR_WIDTH: i32 = 144;
/// Marco de 1 px + relleno de 4 px + marco de 1 px.
pub(crate) const OSD_BAR_HEIGHT: i32 = OSD_BAR_FRAME + OSD_BAR_FILL_HEIGHT + OSD_BAR_FRAME;
/// Grosor exacto del marco / track exterior de la barra.
pub(crate) const OSD_BAR_FRAME: i32 = 1;
/// Altura exacta del relleno interior de la barra.
pub(crate) const OSD_BAR_FILL_HEIGHT: i32 = 4;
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
#[cfg(test)]
pub(crate) fn osd_icon_box() -> i32 {
    OSD_ICON_BOX * OSD_ICON_SCALE as i32
}

/// Contorno del icono del OSD: `1 px` `Color::BLACK`, `alpha=255`.
pub(crate) fn osd_icon_outline() -> i32 {
    TEXT_OUTLINE_PX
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
/// margen con que se calibró el panel.
pub(crate) fn osd_bar_silhouette_width() -> i32 {
    OSD_BAR_WIDTH + 2 * TEXT_OUTLINE_PX
}

/// Franja vertical reservada de la barra: el cuerpo fino más los 2 px de
/// margen con que se centra respecto a la caja 24×24 del icono.
pub(crate) fn osd_bar_silhouette_height() -> i32 {
    OSD_BAR_HEIGHT + 2 * TEXT_OUTLINE_PX
}

/// Barra fina del OSD: marco exterior de 1 px y relleno interior de 2 px.
/// El pozo vacío usa `theme::DIM`; el nivel avanza de izquierda a derecha.
fn draw_osd_bar(fb: &mut Framebuffer, x: i32, y: i32, w: i32, h: i32, percent: u8) {
    if w <= 0 || h <= 0 {
        return;
    }

    // Marco exterior continuo de exactamente `OSD_BAR_FRAME` px.
    fb.fill_rect(Rect::new(x, y, w, h), theme::SELECTED);

    let inner_x = x + OSD_BAR_FRAME;
    let inner_y = y + OSD_BAR_FRAME;
    let inner_w = w - 2 * OSD_BAR_FRAME;
    let inner_h = h - 2 * OSD_BAR_FRAME;
    if inner_w <= 0 || inner_h <= 0 {
        return;
    }

    let mut filled = (percent.min(100) as i32 * inner_w + 50) / 100;
    if percent > 0 && filled == 0 {
        filled = 1;
    }
    filled = filled.clamp(0, inner_w);

    if filled > 0 {
        fb.fill_rect(
            Rect::new(inner_x, inner_y, filled, inner_h),
            theme::SELECTED,
        );
    }
    if filled < inner_w {
        fb.fill_rect(
            Rect::new(inner_x + filled, inner_y, inner_w - filled, inner_h),
            theme::DIM,
        );
    }
}

/// Rectángulo del OSD: 8 px de relleno a los lados y 4 px arriba y abajo,
/// medidos desde la silueta real del icono más ancho (brillo) y desde la del
/// icono de temperatura. El conjunto se centra horizontalmente en la pantalla
/// y verticalmente en la cabecera (con `OSD_Y_OFFSET_PX` hacia abajo para
/// no tocar el borde superior); si el panel es más alto que la cabecera, el
/// borde superior se fija a la cabecera antes de aplicar esa bajada.
/// El icono de 48 px (silueta de ~42 px) queda dentro de la franja superior
/// a la tira del título del juego.
pub fn osd_rect(layout: &crate::layout::Layout) -> Rect {
    let wide = osd_widest_icon_silhouette();
    let tall = osd_reference_icon_silhouette();
    // Lucide `lucide-sun` (stroke-width=2 alfa) no llena la caja 48 como el bitmap 1-bit.
    let rect_w = OSD_PAD_X + wide.width() + OSD_GAP + osd_bar_silhouette_width() + OSD_PAD_X;
    let rect_h = OSD_PAD_Y + tall.height() + OSD_PAD_Y;
    let x = (layout.width - rect_w) / 2;
    let y =
        (layout.header.y + (layout.header.h - rect_h) / 2).max(layout.header.y) + OSD_Y_OFFSET_PX;
    Rect::new(x, y, rect_w, rect_h)
}

/// OSD temporal flotante bajo la cabecera: el panel enmarca el icono 24×24, el
/// hueco y la barra con 8 px a los lados y 4 px arriba y abajo. El hueco lo manda
/// la silueta de brillo, la más ancha; la altura y el margen inferior, la de
/// temperatura. Ni el marco ni la barra se mueven al cambiar de modo.
pub fn draw_osd(fb: &mut Framebuffer, layout: &crate::layout::Layout, kind: OsdKind, value: u8) {
    let rect = osd_rect(layout);
    let wide = osd_widest_icon_silhouette();
    let tall = osd_reference_icon_silhouette();

    // La caja se sitúa para que la silueta de brillo arranque a 8 px del borde
    // izquierdo y la de temperatura a 4 px del borde superior.
    let icon_x = rect.x + OSD_PAD_X - wide.left;
    let icon_y = rect.y + OSD_PAD_Y - tall.top;

    // Hueco de 8 px desde el bucle derecho de la silueta más ancha. La barra
    // fina se centra verticalmente respecto a la caja 48×48 del icono.
    let bar_silhouette_x = icon_x + wide.right + 1 + OSD_GAP;
    let icon_size = OSD_ICON_BOX * OSD_ICON_SCALE as i32;
    let bar_silhouette_y = icon_y + (icon_size - osd_bar_silhouette_height()) / 2;
    let bar_x = bar_silhouette_x + TEXT_OUTLINE_PX;
    let bar_y = bar_silhouette_y + TEXT_OUTLINE_PX;

    // Mismo RGBA que el fondo de la barra de medallones del Menú In-Game.
    draw_chamfered_panel(fb, rect.x, rect.y, rect.w, rect.h, IN_GAME_BAR_BG_ALPHA);

    // PNG RGBA nativo 24×24 -> 48×48 nearest `2x`; `osd_icon_silhouette` conserva geometría.
    // El decodificado vive en caché: sin esto cada frame filtraría 2 KB por
    // icono por el `Box::leak` de `load_rgba_icon`.
    draw_rgba_icon_outlined_scaled(
        fb,
        icon_x,
        icon_y,
        osd_icon(kind),
        theme::SELECTED,
        icon_size,
        icon_size,
    );

    draw_osd_bar(fb, bar_x, bar_y, OSD_BAR_WIDTH, OSD_BAR_HEIGHT, value);
}

/// Icono PNG del OSD, decodificado una sola vez por variante.
fn osd_icon(kind: OsdKind) -> &'static RgbaIcon {
    static VOLUME: OnceLock<RgbaIcon> = OnceLock::new();
    static BRIGHTNESS: OnceLock<RgbaIcon> = OnceLock::new();
    static TEMP: OnceLock<RgbaIcon> = OnceLock::new();
    match kind {
        OsdKind::Volume => VOLUME.get_or_init(|| rgba_icon(ICON_VOLUME_PNG)),
        OsdKind::Brightness => BRIGHTNESS.get_or_init(|| rgba_icon(ICON_BRIGHTNESS_PNG)),
        OsdKind::ColorTemperature => TEMP.get_or_init(|| rgba_icon(ICON_TEMP_PNG)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_scale_tracks_the_start_ttf_title_line() {
        assert_eq!(start_gfx::ICON_NATIVE_HEIGHT, 24);
        assert_eq!(icon_scale(), 1);
        assert_eq!(icon_outline(), TEXT_OUTLINE_PX);
    }

    #[test]
    fn every_osd_bitmap_uses_the_shared_scale() {
        // wifi/bt 24x24 + OSD 24x24 1-bit.
        for bitmap in [
            &start_gfx::ICON_WIFI_24,
            &start_gfx::ICON_BLUETOOTH_24,
            &ICON_BRIGHTNESS_24,
            &start_gfx::ICON_VOLUME_24,
            &ICON_COLOR_TEMP_24,
        ] {
            let mut fb = Framebuffer::new(32, 32);
            fb.clear(start_gfx::Color::BLACK);
            start_gfx::draw_icon_24(&mut fb, 4, 4, bitmap, theme::SELECTED, 1);
            assert!(
                fb.pixels().contains(&theme::SELECTED.0),
                "every icon must be drawn with the selected-text fill"
            );
        }
    }
}
