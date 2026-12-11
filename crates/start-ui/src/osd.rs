//! Escalado y dibujo nativo de los iconos del OSD y de la cabecera.
//!
//! La altura se toma de `Start.ttf` (`TextStyle::Title`, 24 px) y se aplica
//! como factor entero a los mapas de bits de `start-gfx`. El OSD conserva su
//! geometría histórica cuando ese factor es 1.

use std::sync::OnceLock;

use start_core::OsdKind;
use start_gfx::{
    draw_rgba_icon, icon_ink, icon_scale_for_text_height, rgba_icon, Framebuffer, IconInk, Rect,
    RgbaIcon, TextRenderer, TextStyle, ICON_BRIGHTNESS_24, ICON_COLOR_TEMP_24, ICON_NATIVE_HEIGHT,
    TEXT_OUTLINE_PX,
};

use crate::{
    backdrop::CoverImage,
    render::{
        draw_frosted_card_bg, draw_frosted_card_bg_in_game, draw_icon_drop_shadow,
        shadow_texture_from_mask,
    },
    theme,
};

/// Caja visible del glifo a escala 1, compartida con la cabecera.
pub(crate) const OSD_ICON_BOX: i32 = ICON_NATIVE_HEIGHT;
/// El OSD usa la matriz nativa sin reescalar (`24×24`, ×1), como la cabecera.
pub(crate) const OSD_ICON_SCALE: u32 = 1; // 1:1 24x24 nativo
pub(crate) const OSD_GAP: i32 = 8;
/// Relleno horizontal base del panel, medido desde las siluetas con contorno.
pub(crate) const OSD_PAD_X: i32 = 8;
/// Relleno vertical base del panel, medido desde las siluetas con contorno.
pub(crate) const OSD_PAD_Y: i32 = 4;
/// Ampliación extra del panel respecto a la caja mínima, repartida al centrar.
pub(crate) const OSD_EXTRA_W_PX: i32 = 5;
/// Ampliación extra del panel respecto a la caja mínima, repartida al centrar.
pub(crate) const OSD_EXTRA_H_PX: i32 = 5;

/// Relleno horizontal efectivo con el contenido ya centrado en la tarjeta.
pub(crate) fn osd_content_pad_x() -> i32 {
    OSD_PAD_X + OSD_EXTRA_W_PX / 2
}

/// Relleno vertical efectivo con el contenido ya centrado en la tarjeta.
pub(crate) fn osd_content_pad_y() -> i32 {
    OSD_PAD_Y + OSD_EXTRA_H_PX / 2
}
/// Bajada vertical del OSD respecto a su posición centrada en la cabecera.
pub(crate) const OSD_Y_OFFSET_PX: i32 = 10;
/// Barra más larga para aprovechar la zona superior derecha.
pub(crate) const OSD_BAR_WIDTH: i32 = 144;
/// Marco de 1 px + relleno de 6 px + marco de 1 px.
pub(crate) const OSD_BAR_HEIGHT: i32 = OSD_BAR_FRAME + OSD_BAR_FILL_HEIGHT + OSD_BAR_FRAME;
/// Grosor exacto del marco / track exterior de la barra.
pub(crate) const OSD_BAR_FRAME: i32 = 1;
/// Altura exacta del relleno interior de la barra.
pub(crate) const OSD_BAR_FILL_HEIGHT: i32 = 6;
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

/// Caja del icono del OSD a escala nativa 1:1.
#[cfg(test)]
pub(crate) fn osd_icon_box() -> i32 {
    OSD_ICON_BOX * OSD_ICON_SCALE as i32
}

/// Contorno del icono del OSD: `1 px` `Color::BLACK`, `alpha=255`.
pub(crate) fn osd_icon_outline() -> i32 {
    TEXT_OUTLINE_PX
}

/// Silueta real de un icono del OSD a ×1, en coordenadas relativas al origen
/// de su caja de 24 px. Incluye el contorno de 1 px del dibujo escalado.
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

/// Barra del OSD: marco exterior de 1 px y relleno interior de `OSD_BAR_FILL_HEIGHT` px.
/// El pozo vacío usa `theme::DIM`; el nivel avanza de izquierda a derecha.
/// Sombra difuminada de la barra de progreso precalculada una sola vez
/// desde su silueta rectangular, con los mismos parámetros que la portada.
fn osd_bar_shadow_texture() -> &'static CoverImage {
    static TEXTURE: OnceLock<CoverImage> = OnceLock::new();
    TEXTURE.get_or_init(|| {
        let margin = 8usize;
        let width = OSD_BAR_WIDTH as usize + 2 * margin;
        let height = OSD_BAR_HEIGHT as usize + 2 * margin;
        let mut mask = vec![0u8; width * height];
        for y in 0..OSD_BAR_HEIGHT as usize {
            for x in 0..OSD_BAR_WIDTH as usize {
                mask[(y + margin) * width + x + margin] = 255;
            }
        }
        shadow_texture_from_mask(&mask, width, height)
    })
}

fn draw_osd_bar(fb: &mut Framebuffer, x: i32, y: i32, w: i32, h: i32, percent: u8) {
    if w <= 0 || h <= 0 {
        return;
    }
    debug_assert_eq!((w, h), (OSD_BAR_WIDTH, OSD_BAR_HEIGHT));
    let shadow = osd_bar_shadow_texture();
    fb.blit_rgba(x - 8, y - 8 + 2, shadow.width, shadow.height, &shadow.rgba);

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

/// Rectángulo del OSD: caja mínima (rellenos de 8 px a los lados y 4 px
/// arriba/abajo desde las siluetas reales) ampliada en +5 px de ancho y
/// +5 px de alto, con el contenido centrado en la tarjeta resultante. El
/// conjunto se centra horizontalmente en la pantalla y verticalmente en la
/// cabecera (con `OSD_Y_OFFSET_PX` hacia abajo para no tocar el borde
/// superior); si el panel es más alto que la cabecera, el borde superior se
/// fija a la cabecera antes de aplicar esa bajada.
pub fn osd_rect(layout: &crate::layout::Layout) -> Rect {
    let wide = osd_widest_icon_silhouette();
    let tall = osd_reference_icon_silhouette();
    let rect_w = OSD_PAD_X
        + wide.width()
        + OSD_GAP
        + osd_bar_silhouette_width()
        + OSD_PAD_X
        + OSD_EXTRA_W_PX;
    let rect_h = OSD_PAD_Y + tall.height() + OSD_PAD_Y + OSD_EXTRA_H_PX;
    let x = (layout.width - rect_w) / 2;
    let y =
        (layout.header.y + (layout.header.h - rect_h) / 2).max(layout.header.y) + OSD_Y_OFFSET_PX;
    Rect::new(x, y, rect_w, rect_h)
}

/// OSD temporal flotante bajo la cabecera: el panel enmarca el icono 24×24, el
/// hueco y la barra, con el contenido centrado. El hueco lo manda la silueta
/// de brillo, la más ancha; la altura, la de temperatura. Ni el marco ni la
/// barra se mueven al cambiar de modo.
pub fn draw_osd(fb: &mut Framebuffer, layout: &crate::layout::Layout, kind: OsdKind, value: u8) {
    let rect = osd_rect(layout);
    // Mismo fondo cristalino que las tarjetas de juegos y de menú, con el
    // anillo exterior traslúcido exacto de la portada (3 px, alfa 62).
    draw_frosted_card_bg(fb, rect);
    draw_osd_content_at(fb, rect, kind, value);
}

/// Variante in-game del OSD para la extracción cacheada de
/// `start-player`: fondo oscurecido (tinte alfa 170, velo 20) **sin
/// sombra exterior** —fuera del anillo el alfa es 0— pero con las
/// sombras internas del icono y de la barra intactas. El `draw_osd`
/// del launcher y del fallback CPU no cambia.
pub fn draw_osd_in_game(
    fb: &mut Framebuffer,
    layout: &crate::layout::Layout,
    kind: OsdKind,
    value: u8,
) {
    let rect = osd_rect(layout);
    draw_frosted_card_bg_in_game(fb, rect);
    draw_osd_content_at(fb, rect, kind, value);
}

/// Rectángulo de la píldora inferior de notificación (captura de
/// pantalla): mismo alto y estilo que el OSD superior, ancho según el
/// texto, centrada en horizontal y con el margen inferior igual al
/// margen superior de la píldora superior (`osd_rect().y`).
pub fn screenshot_pill_rect(
    layout: &crate::layout::Layout,
    text: &TextRenderer,
    msg: &str,
) -> Rect {
    let top = osd_rect(layout);
    // Texto a 16 px (Body): la píldora se ajusta a ese ancho medido.
    let tw = text.measure(TextStyle::Body, msg);
    let w = tw + 2 * (osd_content_pad_x() + TEXT_OUTLINE_PX);
    let h = top.h;
    let x = (layout.width - w) / 2;
    let y = layout.height - top.y - h;
    Rect::new(x, y, w, h)
}

/// Píldora inferior in-game (variante oscurecida sin sombra exterior,
/// mismo fondo que `draw_osd_in_game`) con el mensaje centrado.
pub fn draw_screenshot_pill_in_game(
    fb: &mut Framebuffer,
    layout: &crate::layout::Layout,
    text: &TextRenderer,
    msg: &str,
) {
    let rect = screenshot_pill_rect(layout, text, msg);
    draw_frosted_card_bg_in_game(fb, rect);
    // Mensaje a 16 px (Body), centrado en la píldora.
    let ty = rect.y + (rect.h - text.line_height(TextStyle::Body)) / 2;
    text.draw_centered(
        fb,
        TextStyle::Body,
        layout.width / 2,
        ty,
        msg,
        theme::SELECTED,
    );
}

/// Icono (con su sombra interna) y barra (con la suya) centrados en
/// `rect`; el fondo lo pone quien llama.
fn draw_osd_content_at(fb: &mut Framebuffer, rect: Rect, kind: OsdKind, value: u8) {
    let wide = osd_widest_icon_silhouette();
    let tall = osd_reference_icon_silhouette();

    // Contenido centrado: la silueta de brillo arranca al relleno efectivo
    // y la de temperatura al relleno vertical efectivo.
    let icon_x = rect.x + osd_content_pad_x() - wide.left;
    let icon_y = rect.y + osd_content_pad_y() - tall.top;

    // Hueco de 8 px desde el bucle derecho de la silueta más ancha. La barra
    // fina se centra verticalmente respecto a la caja 24×24 del icono.
    let bar_silhouette_x = icon_x + wide.right + 1 + OSD_GAP;
    let icon_size = OSD_ICON_BOX * OSD_ICON_SCALE as i32;
    let bar_x = bar_silhouette_x + TEXT_OUTLINE_PX;
    // Centro vertical exacto con el icono: mismo eje horizontal central.
    let bar_y = icon_y + (icon_size - OSD_BAR_HEIGHT) / 2;

    // PNG RGBA nativo 24×24 limpio a escala 1:1, sin contorno de 1 px;
    // `osd_icon_silhouette` conserva la geometría reservada del layout.
    // El decodificado vive en caché: sin esto cada frame filtraría 2 KB por
    // icono por el `Box::leak` de `load_rgba_icon`.
    draw_icon_drop_shadow(fb, icon_x, icon_y, osd_icon(kind), 0);
    draw_rgba_icon(fb, icon_x, icon_y, osd_icon(kind), theme::SELECTED);

    draw_osd_bar(fb, bar_x, bar_y, OSD_BAR_WIDTH, OSD_BAR_HEIGHT, value);
}

/// Icono PNG del OSD, decodificado una sola vez por variante.
fn osd_icon(kind: OsdKind) -> &'static RgbaIcon {
    static VOLUME: OnceLock<RgbaIcon> = OnceLock::new();
    static BRIGHTNESS: OnceLock<RgbaIcon> = OnceLock::new();
    static TEMP: OnceLock<RgbaIcon> = OnceLock::new();
    match kind {
        OsdKind::Volume => VOLUME
            .get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/volume.png"))),
        // Brillo usa su icono real (`brillo.png`); temperatura comparte el
        // icono de pantalla disponible en la ruta unificada (`moon.png`).
        OsdKind::Brightness => BRIGHTNESS
            .get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/brillo.png"))),
        OsdKind::ColorTemperature => {
            TEMP.get_or_init(|| rgba_icon(include_bytes!("../../../assets/pixel icons/moon.png")))
        }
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
    fn screenshot_pill_mirrors_top_osd_margin_and_centers() {
        let text = TextRenderer::embedded().unwrap();
        let layout = crate::layout::Layout::new(720, 480);
        let top = osd_rect(&layout);
        let rect = screenshot_pill_rect(&layout, &text, "Screenshot saved");
        // Margen inferior idéntico al superior de la píldora OSD.
        assert_eq!(layout.height - rect.bottom(), top.y);
        assert_eq!(rect.h, top.h, "misma altura que el OSD superior");
        // Centrada en horizontal sobre 720 px.
        assert!((rect.x + rect.w / 2 - layout.width / 2).abs() <= 1);
        assert!(rect.x >= 0 && rect.right() <= layout.width);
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
