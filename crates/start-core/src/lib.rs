//! Domain types for Start-UI: configuration, catalog, navigation and status.
//!
//! This crate has no dependency on graphics, hardware or processes, which
//! keeps it cheap to test and easy to reuse from the UI and the launcher.

pub mod catalog;
pub mod clock_picker;
pub mod config;
pub mod input;
pub mod osd;
pub mod persist;
pub mod power;
pub mod resume;
pub mod saves;
pub mod settings;
pub mod state;
pub mod status;
pub mod systems;
pub mod timezone;

pub use catalog::{clean_system_name, Catalog, Game, System};
pub use clock_picker::{utc_offset_text, ClockPicker, ClockRow, Part as ClockPart, CITY_PAGE};
pub use config::{Config, ConfigError, LaunchMode, ResolvedPaths};
pub use input::{Action, Button, Repeat};
pub use osd::{Osd, OsdKind, OSD_DURATION};
pub use power::{
    countdown_for, countdown_seconds, hold_reached, in_resume_guard, is_short_power_release,
    move_selection, PowerChoice, POWER_HOLD, POWER_OFF_COUNTDOWN_SECS, POWER_RELEASE_GUARD,
    START_HOLD,
};
pub use resume::{clear_resume, has_resume, resume_state_path};
pub use saves::game_has_saves;
pub use settings::{
    auto_power_off_label, auto_power_off_step, civil_from_days, clock_with_timezone,
    days_from_civil, days_in_month, leap_year, local_parts, posix_tz, utc_minutes,
    BatteryPercentage, ClockAdjustment, ClockSettings, ClockVisibility, ScreenTimeout,
    UserSettings, AUTO_POWER_OFF_STEPS, BRIGHTNESS_MAX, COLOR_TEMPERATURE_MAX,
    COLOR_TEMPERATURE_NEUTRAL, CONTRAST_MAX, DEFAULT_BRIGHTNESS, SATURATION_MAX, TZ_MAX, TZ_MIN,
    VOLUME_MAX,
};
pub use state::{
    bt_device_kind, clean_core_name, format_play_seconds, menu_cell_active, sort_bt_devices,
    wifi_osk_layout, AppState, BluetoothUiState, BtDevice, BtDeviceKind, BtJobState, Effect,
    Navigation, Overlay, Route, StatsPanel, StatsPhase, Toast, WifiJobState, WifiNetwork,
    WifiOskKey, WifiOskLayout, WifiUiState, CUSTOMIZE_ROWS, MAX_RECENT_GAMES, MENU_ABOUT,
    MENU_BLUETOOTH, MENU_CELLS, MENU_COLS, MENU_CUSTOMIZE, MENU_HELP, MENU_ITEMS, MENU_POWER_OFF,
    MENU_RESET, MENU_ROWS, MENU_SETTINGS, MENU_WIFI, SPLASH_BLINK_INTERVAL, SPLASH_FADE_DURATION,
    WIFI_OSK_COLS, WIFI_OSK_ROWS,
};
pub use status::{PlatformSnapshot, WifiRadioState};
pub use systems::{
    available_cores, by_tag, ensure_base_folders, state_thumb_size, state_view_aspect,
    state_view_inner_width, BASE_SD_FOLDERS, STATE_VIEW_BORDER, STATE_VIEW_BOTTOM_BORDER,
    STATE_VIEW_HEIGHT, STATE_VIEW_INNER_HEIGHT,
};
pub use timezone::{
    set_process_timezone, step_timezone, timezone_by_index, timezone_by_name, timezone_by_offset,
    timezone_label, timezone_offset_at, with_timezone_lock, Timezone, TIMEZONES,
};

/// Extensión canónica de la memoria interna del cartucho (SRAM):
/// `<NombreSinExtension>.sav`, sin duplicar la extensión de la ROM.
pub const SRAM_EXT: &str = "sav";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sram_extension_is_always_canonical_sav() {
        assert_eq!(SRAM_EXT, "sav");
    }
}
