//! The in-game loop composes its OSD through `start_ui::draw_osd` in all three
//! paths (paused menu, GPU shader and CPU framebuffer). This test exercises that
//! exact entry point with the player's 720×480 layout and the native 24×24
//! bitmap library, so a regression in either crate fails here too.

use start_core::OsdKind;
use start_gfx::{
    icon_ink,
    icons::{ICON_BRIGHTNESS_24, ICON_COLOR_TEMP_24, ICON_VOLUME_24},
    Color, Framebuffer, TEXT_SELECTED_SHADOW,
};
use start_ui::{draw_osd, Layout};

// Approved OSD geometry: right edge flush with the battery margin (16 px),
// panel hanging 20 px below the battery silhouette. The horizontal gap is
// measured from the brightest icon, the vertical margins from the temperature
// icon; both silhouettes include the scaled text outline.
const PAD_X: i32 = 5;
const PAD_Y: i32 = 2;
const GAP: i32 = 5;
const BAR_W: i32 = 72;
const BAR_H: i32 = 24;
/// Contorno reservado en el cálculo de posiciones; el dibujado es el de los
/// iconos a ×2 y se come 2 px de cada margen sin mover el relleno.
const BAR_OUTLINE: i32 = 2;
const DRAWN_BAR_OUTLINE: i32 = ICON_OUTLINE;
const BAR_SILHOUETTE_W: i32 = BAR_W + 2 * BAR_OUTLINE;
const BAR_SILHOUETTE_H: i32 = BAR_H + 2 * BAR_OUTLINE;
const ICON_SCALE: i32 = 2;
const ICON_OUTLINE: i32 = 2 * ICON_SCALE;
const SIDE_MARGIN: i32 = 16;
const BATTERY_BOTTOM: i32 = 28;
const BATTERY_GAP: i32 = 20;

/// Silueta real de un icono en coordenadas relativas a la caja de 48 px.
fn silhouette(bitmap: &[u32; 24]) -> (i32, i32, i32, i32) {
    let ink = icon_ink(bitmap);
    (
        ink.left * ICON_SCALE - ICON_OUTLINE,
        ink.top * ICON_SCALE - ICON_OUTLINE,
        (ink.right + 1) * ICON_SCALE - 1 + ICON_OUTLINE,
        (ink.bottom + 1) * ICON_SCALE - 1 + ICON_OUTLINE,
    )
}

fn widest() -> (i32, i32, i32, i32) {
    silhouette(&ICON_BRIGHTNESS_24)
}

fn reference() -> (i32, i32, i32, i32) {
    silhouette(&ICON_COLOR_TEMP_24)
}

fn panel(layout: &Layout) -> (i32, i32, i32, i32, i32, i32) {
    let (b_left, _, b_right, _) = widest();
    let (_, t_top, _, t_bottom) = reference();
    let bright_w = b_right - b_left + 1;
    let temp_h = t_bottom - t_top + 1;
    let rect_w = PAD_X + bright_w + GAP + BAR_SILHOUETTE_W + PAD_X;
    let rect_h = PAD_Y + temp_h + PAD_Y;
    let x = layout.width - SIDE_MARGIN - rect_w;
    let y = BATTERY_BOTTOM + BATTERY_GAP;
    let bar_silhouette_x = x + PAD_X + bright_w + GAP;
    let bar_silhouette_y = y + PAD_Y + (temp_h - BAR_SILHOUETTE_H) / 2;
    let bar_x = bar_silhouette_x + BAR_OUTLINE;
    let bar_y = bar_silhouette_y + BAR_OUTLINE;
    (x, y, rect_w, rect_h, bar_x, bar_y)
}

fn icon_origin(layout: &Layout) -> (i32, i32) {
    let (x, y, _, _, _, _) = panel(layout);
    let (b_left, _, _, _) = widest();
    let (_, t_top, _, _) = reference();
    (x + PAD_X - b_left, y + PAD_Y - t_top)
}

fn active(bitmap: &[u32; 24], col: usize, row: usize) -> bool {
    bitmap[row] & (1u32 << (23 - col)) != 0
}

struct Case {
    kind: OsdKind,
    bitmap: &'static [u32; 24],
    ink: (usize, usize),
    empty: (usize, usize),
}

#[test]
fn in_game_osd_draws_the_native_24x24_pixel_icons() {
    assert_eq!(widest(), (0, 0, 47, 47));
    assert_eq!(reference(), (6, 0, 37, 47));

    let layout = Layout::new(720, 480);
    let (icon_x, icon_y) = icon_origin(&layout);
    assert_eq!((icon_x, icon_y), (570, 50));

    let cases = [
        Case {
            kind: OsdKind::Brightness,
            bitmap: &ICON_BRIGHTNESS_24,
            ink: (8, 11),
            empty: (11, 11),
        },
        Case {
            kind: OsdKind::Volume,
            bitmap: &ICON_VOLUME_24,
            ink: (4, 10),
            empty: (0, 10),
        },
        Case {
            kind: OsdKind::ColorTemperature,
            bitmap: &ICON_COLOR_TEMP_24,
            ink: (10, 20),
            empty: (20, 3),
        },
    ];

    for Case {
        kind,
        bitmap,
        ink,
        empty,
    } in cases
    {
        assert!(active(bitmap, ink.0, ink.1), "bad ink sample for {kind:?}");
        assert!(
            !active(bitmap, empty.0, empty.1),
            "bad empty sample for {kind:?}"
        );

        let mut fb = Framebuffer::new(layout.width as u32, layout.height as u32);
        fb.clear(Color::BLACK);
        draw_osd(&mut fb, &layout, kind, 75);

        let sample = |col: usize, row: usize| {
            Color(
                fb.pixels()[((icon_y + row as i32 * ICON_SCALE) * layout.width
                    + icon_x
                    + col as i32 * ICON_SCALE) as usize],
            )
        };
        assert_eq!(
            sample(ink.0, ink.1),
            Color::WHITE,
            "{kind:?} icon ink must be crisp"
        );
        assert_ne!(
            sample(empty.0, empty.1),
            Color::WHITE,
            "{kind:?} icon background must stay transparent"
        );
    }
}

#[test]
fn in_game_osd_icon_and_bar_keep_their_approved_dimensions() {
    let layout = Layout::new(720, 480);
    let (x, y, rect_w, rect_h, bar_x, bar_y) = panel(&layout);
    let (icon_x, icon_y) = icon_origin(&layout);
    assert_eq!((x, y, rect_w, rect_h), (565, 48, 139, 52));
    assert_eq!((bar_x, bar_y), (625, 62));
    assert_eq!((icon_x, icon_y), (570, 50));

    let (b_left, _, b_right, _) = widest();
    let (t_left, t_top, t_right, t_bottom) = reference();
    let bright_right = icon_x + b_right;
    let temp_left = icon_x + t_left;
    let temp_right = icon_x + t_right;
    let temp_top = icon_y + t_top;
    let temp_bottom = icon_y + t_bottom;
    let bar_silhouette_x = bar_x - BAR_OUTLINE;
    let bar_silhouette_y = bar_y - BAR_OUTLINE;
    let bar_silhouette_right = bar_x + BAR_W - 1 + BAR_OUTLINE;
    assert_eq!(icon_x + b_left, x + PAD_X);
    assert_eq!(temp_top, y + PAD_Y);
    assert_eq!(temp_bottom, y + rect_h - PAD_Y - 1);
    assert_eq!(temp_right - temp_left + 1, 32);
    assert_eq!(bar_silhouette_x - bright_right - 1, GAP);
    assert_eq!(
        bar_silhouette_y,
        temp_top + (temp_bottom - temp_top + 1 - BAR_SILHOUETTE_H) / 2
    );
    assert_eq!(x + rect_w - 1 - bar_silhouette_right, PAD_X);

    let drawn_x = bar_x - DRAWN_BAR_OUTLINE;
    let drawn_right = bar_x + BAR_W - 1 + DRAWN_BAR_OUTLINE;
    let grown = DRAWN_BAR_OUTLINE - BAR_OUTLINE;
    assert_eq!(DRAWN_BAR_OUTLINE, 4);
    assert_eq!(drawn_x - bright_right - 1, GAP - grown);
    assert_eq!(x + rect_w - 1 - drawn_right, PAD_X - grown);

    let mut fb = Framebuffer::new(layout.width as u32, layout.height as u32);
    fb.clear(Color::BLACK);
    draw_osd(&mut fb, &layout, OsdKind::Volume, 100);
    assert!(
        fb.pixels().iter().all(|px| px >> 24 == 0),
        "OSD must never write an alpha byte into the framebuffer"
    );
}

#[test]
fn in_game_osd_bar_frame_uses_the_icon_inner_shadow() {
    let layout = Layout::new(720, 480);
    let (_, _, _, _, bar_x, bar_y) = panel(&layout);
    let mut fb = Framebuffer::new(layout.width as u32, layout.height as u32);
    fb.clear(Color::BLACK);
    draw_osd(&mut fb, &layout, OsdKind::Volume, 100);

    let at = |px: i32, py: i32| Color(fb.pixels()[(py * layout.width + px) as usize]);
    let mid_x = bar_x + 10 * 2 + 1;
    let mid_y = bar_y + 5 * 2 + 1;
    assert_eq!(
        at(bar_x + 1, mid_y),
        TEXT_SELECTED_SHADOW,
        "left frame edge"
    );
    assert_eq!(
        at(bar_x + 2 + 1, mid_y),
        Color::WHITE,
        "inner frame stays 4 px"
    );
    assert_eq!(
        at(mid_x, bar_y + 23),
        TEXT_SELECTED_SHADOW,
        "bottom frame edge"
    );
    assert_eq!(at(mid_x, bar_y + 1), Color::WHITE, "top frame stays white");
    assert_eq!(
        at(bar_x + 34 * 2 + 1, mid_y),
        Color::WHITE,
        "right frame stays white"
    );
    assert_eq!(at(mid_x, bar_y + 4 + 1), Color::BLACK, "well unchanged");
    assert_eq!(at(mid_x, mid_y), Color::WHITE, "level unchanged");
}

#[test]
fn in_game_osd_level_grows_from_the_left() {
    let layout = Layout::new(720, 480);
    let (_, _, _, _, bar_x, bar_y) = panel(&layout);
    let mut fb = Framebuffer::new(layout.width as u32, layout.height as u32);
    fb.clear(Color::BLACK);
    draw_osd(&mut fb, &layout, OsdKind::Volume, 25);

    let sample_y = bar_y + 5 * 2 + 1;
    let at = |col: i32| Color(fb.pixels()[(sample_y * layout.width + col) as usize]);
    assert_eq!(at(bar_x + 3 * 2 + 1), Color::WHITE);
    assert_ne!(at(bar_x + 32 * 2 + 1), Color::WHITE);
}
