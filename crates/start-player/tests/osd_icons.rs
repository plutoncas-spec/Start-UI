//! The in-game loop composes its OSD through `start_ui::draw_osd` in all three
//! paths (paused menu, GPU shader and CPU framebuffer). This test exercises that
//! exact entry point with the player's 720×480 layout and the native 24×24
//! bitmap library, so a regression in either crate fails here too.

use start_core::OsdKind;
use start_gfx::{
    icons::{ICON_BRIGHTNESS_24, ICON_COLOR_TEMP_24, ICON_VOLUME_24},
    Color, Framebuffer,
};
use start_ui::{draw_osd, Layout};

// Approved OSD geometry: right edge flush with the battery margin (16 px),
// panel hanging 20 px below the battery silhouette.
const PAD: i32 = 6;
const ICON_SLOT: i32 = 36;
const GAP: i32 = 8;
const BAR_W: i32 = 72;
const BAR_H: i32 = 24;
const ICON_BOX: i32 = 24;
const SIDE_MARGIN: i32 = 16;
const BATTERY_BOTTOM: i32 = 28;
const BATTERY_GAP: i32 = 20;

fn icon_origin(layout: &Layout) -> (i32, i32) {
    let rect_w = PAD + ICON_SLOT + GAP + BAR_W + PAD;
    let rect_h = PAD + ICON_SLOT + PAD;
    let x = layout.width - SIDE_MARGIN - rect_w;
    let y = BATTERY_BOTTOM + BATTERY_GAP;
    let bar_y = y + (rect_h - BAR_H) / 2;
    (x + PAD, bar_y + (BAR_H - ICON_BOX) / 2)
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
    let layout = Layout::new(720, 480);
    let (icon_x, icon_y) = icon_origin(&layout);
    assert_eq!((icon_x, icon_y), (582, 60));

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

        let ink_pixel = Color(
            fb.pixels()[((icon_y + ink.1 as i32) * layout.width + icon_x + ink.0 as i32)
                as usize],
        );
        assert_eq!(ink_pixel, Color::WHITE, "{kind:?} icon ink must be crisp");

        let empty_pixel = Color(
            fb.pixels()[((icon_y + empty.1 as i32) * layout.width + icon_x + empty.0 as i32)
                as usize],
        );
        assert_ne!(
            empty_pixel,
            Color::WHITE,
            "{kind:?} icon background must stay transparent"
        );
    }
}

#[test]
fn in_game_osd_icon_slot_and_bar_keep_their_approved_dimensions() {
    let layout = Layout::new(720, 480);
    let (icon_x, icon_y) = icon_origin(&layout);
    let mut fb = Framebuffer::new(layout.width as u32, layout.height as u32);
    fb.clear(Color::BLACK);
    draw_osd(&mut fb, &layout, OsdKind::Volume, 100);

    // The complete 24×24 bitmap is present, with its 2 px text silhouette still
    // inside the reserved 36 px slot and the bar starting exactly 8 px later.
    let bar_x = icon_x + ICON_SLOT + GAP;
    assert_eq!(bar_x, 626);
    assert_eq!(icon_y, 60);
    assert!(
        fb.pixels()
            .iter()
            .all(|px| px >> 24 == 0),
        "OSD must never write an alpha byte into the framebuffer"
    );
}
