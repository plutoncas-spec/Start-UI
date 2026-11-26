//! Domain types for Start-UI: configuration, catalog, navigation and status.
//!
//! This crate has no dependency on graphics, hardware or processes, which
//! keeps it cheap to test and easy to reuse from the UI and the launcher.

pub mod catalog;
pub mod config;
pub mod input;
pub mod settings;
pub mod state;
pub mod status;
pub mod systems;
pub mod timezone;

pub use catalog::{Catalog, Game, System};
pub use config::{Config, ConfigError, LaunchMode, ResolvedPaths};
pub use input::{Action, Button, Repeat};
pub use settings::{
    clock_with_timezone, days_in_month, leap_year, local_parts, posix_tz, utc_minutes,
    ClockSettings, UserSettings, BRIGHTNESS_MAX, TZ_MAX, TZ_MIN, VOLUME_MAX,
};
pub use state::{AppState, Effect, Navigation, Overlay, Route, Toast, MENU_ITEMS};
pub use status::PlatformSnapshot;
pub use timezone::{
    set_process_timezone, step_timezone, timezone_by_index, timezone_by_name, timezone_by_offset,
    timezone_label, timezone_offset_at, with_timezone_lock, Timezone, TIMEZONES,
};
