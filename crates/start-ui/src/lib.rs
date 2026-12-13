//! Layout and drawing for the 720x480 launcher.
//!
//! Drawing is allocation-free and only borrows the state it needs. Image
//! decoding and filesystem access happen once in `backdrop`, before drawing.

pub mod anim;
pub mod backdrop;
pub mod i18n;
pub mod layout;
pub mod osd;
pub mod render;
pub mod theme;

pub use anim::{
    compose_tab_slide, compose_tab_slide_region, cubic_out, nudge_offset, tab_slide_offset,
    TAB_NUDGE_AMPLITUDE_PX, TAB_NUDGE_DURATION, TAB_SLIDE_DURATION,
};
pub use backdrop::{
    decode_scaled_png, find_cover, log_cover_present, log_cover_telemetry, Backdrops, CoverCache,
    CoverImage, CoverTelemetry,
};
pub use layout::{Layout, ListLayout, ListMetrics};
pub use render::{
    draw_adjustable_value, draw_install_screen, draw_list_cursor, draw_osd, draw_power_transition,
    draw_splash_screen, draw_splash_text_screen, render, render_in_game, render_install_screen,
    render_overlays, render_power_screen, render_shell, render_splash_base,
    render_with_content_nudge, splash_text_renderer, InGameMenu, InGameOptionRowKind,
    InGameOptionsView, PowerTransition, CHEATS_EMPTY_LABEL, IN_GAME_ITEMS, MENU_ITEM_LABELS,
    POWER_ITEMS, SETTINGS_ITEMS, SHADERS_EMPTY_LABEL, SPLASH_ACCENT_COLOR, SPLASH_LABEL_COLOR,
    VALUE_OFF, VALUE_ON,
};
