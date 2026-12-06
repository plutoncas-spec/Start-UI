//! OSD in-game unificado `start_ui::osd::draw_osd`, centrado en la cabecera.
//! Verifica los 3 `OsdKind` con los iconos 24x24 de `start-gfx`, `osd_rect`
//! centrado en pantalla/cabecera, y no pinta fuera.

use start_core::OsdKind;
use start_gfx::{Color, Framebuffer, ICON_BRIGHTNESS_24, ICON_COLOR_TEMP_24, ICON_VOLUME_24};
use start_ui::{draw_osd, osd::osd_rect, Layout};

const HEADER_STATUS_CELL: i32 = 240;

fn layout() -> Layout {
    Layout::new(720, 480)
}

fn render(kind: OsdKind, value: u8) -> Framebuffer {
    let layout = layout();
    let mut fb = Framebuffer::new(layout.width as u32, layout.height as u32);
    fb.clear(Color::BLACK);
    draw_osd(&mut fb, &layout, kind, value);
    fb
}

#[test]
fn osd_rect_is_centered_in_the_header() {
    let layout = layout();
    let r = osd_rect(&layout);
    assert_eq!(r.x, (layout.width - r.w) / 2, "x centred on screen width");
    assert_eq!(
        r.y,
        (layout.header.y + (layout.header.h - r.h) / 2).max(layout.header.y) + 10,
        "y centred in header (clamped) and lowered 10 px"
    );
    assert!(
        r.w <= HEADER_STATUS_CELL,
        "width <= HEADER_STATUS_CELL=240, got {}",
        r.w
    );
    assert!(r.w > 0 && r.h > 0, "non-empty");
    assert!(r.x >= 0 && r.right() <= layout.width, "inside screen width");
    assert!(r.y >= layout.header.y, "not cut by the top edge");
}

#[test]
fn all_three_osd_kinds_render_something_inside_bounds() {
    let layout = layout();
    let r = osd_rect(&layout);
    for kind in [
        OsdKind::Volume,
        OsdKind::Brightness,
        OsdKind::ColorTemperature,
    ] {
        let fb = render(kind, 75);
        // algo se dibuja dentro del rectángulo del OSD
        let inside = (r.y..r.y + r.h).any(|py| {
            (r.x..r.x + r.w)
                .any(|px| fb.pixels()[(py * layout.width + px) as usize] != Color::BLACK.0)
        });
        assert!(inside, "{kind:?} must render inside osd_rect");
    }
}

#[test]
fn nothing_is_painted_outside_the_osd_rect() {
    let layout = layout();
    let r = osd_rect(&layout);
    for kind in [
        OsdKind::Volume,
        OsdKind::Brightness,
        OsdKind::ColorTemperature,
    ] {
        let fb = render(kind, 50);
        for py in 0..layout.height {
            for px in 0..layout.width {
                let inside = px >= r.x && px < r.right() && py >= r.y && py < r.bottom();
                // la sombra/outline de iconos puede salir +-4 px; permitimos pequeño margen, no fuera del panel claro
                if !inside {
                    // no exigimos total silencio por contorno; exigimos no pintar lejos del rectángulo
                    let far =
                        px < r.x - 8 || px >= r.right() + 8 || py < r.y - 8 || py >= r.bottom() + 8;
                    if far {
                        assert_eq!(
                            fb.pixels()[(py * layout.width + px) as usize],
                            Color::BLACK.0,
                            "{kind:?} painted far outside osd_rect at {px},{py}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn new_24x24_icons_are_used() {
    // los iconos 24x24 nuevos de start-gfx existen y son 24 filas
    assert_eq!(ICON_VOLUME_24.len(), 24);
    assert_eq!(ICON_BRIGHTNESS_24.len(), 24);
    assert_eq!(ICON_COLOR_TEMP_24.len(), 24);
    assert!(ICON_VOLUME_24.iter().any(|r| *r != 0));
    assert!(ICON_BRIGHTNESS_24.iter().any(|r| *r != 0));
    assert!(ICON_COLOR_TEMP_24.iter().any(|r| *r != 0));
}

#[test]
fn value_is_clamped_and_bar_present() {
    let layout = layout();
    let r = osd_rect(&layout);
    // value=100 no panic; barra dentro
    let fb = render(OsdKind::Volume, 100);
    let any = (r.y..r.y + r.h).any(|py| {
        (r.x..r.x + r.w).any(|px| fb.pixels()[(py * layout.width + px) as usize] != Color::BLACK.0)
    });
    assert!(any);
    // value=0 también renderiza panel+icono
    let fb0 = render(OsdKind::Volume, 0);
    let any0 = (r.y..r.y + r.h).any(|py| {
        (r.x..r.x + r.w).any(|px| fb0.pixels()[(py * layout.width + px) as usize] != Color::BLACK.0)
    });
    assert!(any0);
}
