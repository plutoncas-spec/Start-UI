//! User-adjustable settings persisted under the resolved userdata directory.
//!
//! Values are intentionally small integers so the UI can edit them with the
//! D-pad and the device HAL can persist them without a configuration crate.

use std::io;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::state::Route;
use crate::status::PlatformSnapshot;
use crate::timezone::{timezone_by_name, timezone_by_offset, timezone_offset_at, Timezone};

pub const BRIGHTNESS_MAX: u8 = 10;
pub const VOLUME_MAX: u8 = 20;
/// Soft colour grade: 0 = warm, 50 = neutral, 100 = cool.
pub const COLOR_TEMPERATURE_MAX: u8 = 100;
pub const COLOR_TEMPERATURE_NEUTRAL: u8 = 50;
/// Saturation/contrast steps: 0 = Off (neutral), 9 = maximum boost,
/// mirroring the slot global screen settings.
pub const SATURATION_MAX: u8 = 9;
pub const CONTRAST_MAX: u8 = 9;
pub const TZ_MIN: i8 = -12;
pub const TZ_MAX: i8 = 14;

/// Visibilidad del porcentaje numérico junto al icono de la batería.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BatteryPercentage {
    /// Sólo el icono, sin hueco reservado a su derecha.
    #[default]
    Hidden,
    Shown,
}

impl BatteryPercentage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hidden => "Hidden",
            Self::Shown => "Shown",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Hidden => Self::Shown,
            Self::Shown => Self::Hidden,
        }
    }
}

/// Visibilidad del reloj en la barra de estado superior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClockVisibility {
    #[default]
    Shown,
    Hidden,
}

impl ClockVisibility {
    pub fn label(self) -> &'static str {
        match self {
            Self::Shown => "Shown",
            Self::Hidden => "Hidden",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Shown => Self::Hidden,
            Self::Hidden => Self::Shown,
        }
    }
}

/// Inactividad tras la que se suspende la consola, elegida en `Customize`.
/// Se guarda como número de minutos (`1`, `2`, `5` o `10`) en `settings.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScreenTimeout {
    #[default]
    OneMin,
    TwoMin,
    FiveMin,
    TenMin,
}

impl ScreenTimeout {
    pub const ALL: [Self; 4] = [Self::OneMin, Self::TwoMin, Self::FiveMin, Self::TenMin];

    pub fn minutes(self) -> u8 {
        match self {
            Self::OneMin => 1,
            Self::TwoMin => 2,
            Self::FiveMin => 5,
            Self::TenMin => 10,
        }
    }

    /// Any value outside the four options falls back to the default `1 min`.
    pub fn from_minutes(minutes: u8) -> Self {
        Self::ALL
            .into_iter()
            .find(|value| value.minutes() == minutes)
            .unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OneMin => "1 min",
            Self::TwoMin => "2 min",
            Self::FiveMin => "5 min",
            Self::TenMin => "10 min",
        }
    }

    /// `Izquierda` / `Derecha` cycle through the four approved options.
    pub fn step(self, direction: i32) -> Self {
        let index = Self::ALL
            .iter()
            .position(|value| *value == self)
            .unwrap_or(0) as i32;
        let count = Self::ALL.len() as i32;
        Self::ALL[(index + direction).rem_euclid(count) as usize]
    }

    pub fn duration(self) -> std::time::Duration {
        std::time::Duration::from_secs(u64::from(self.minutes()) * 60)
    }
}

impl Serialize for ScreenTimeout {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.minutes())
    }
}

impl<'de> Deserialize<'de> for ScreenTimeout {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_minutes(u8::deserialize(deserializer)?))
    }
}

/// Values that must survive a reboot. Time itself is stored in the system RTC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    pub wifi: bool,
    pub bluetooth: bool,
    pub brightness: u8,
    pub volume: u8,
    /// Colour-temperature grade applied by the renderer, not by the panel HAL.
    pub color_temperature: u8,
    pub tz_offset: i8,
    /// IANA zone selected in CLOCK. Older files only have `tz_offset`, so the
    /// field stays optional until `clamped()` resolves a representative zone.
    #[serde(default)]
    pub timezone: Option<String>,
    /// Mostrar u ocultar el porcentaje de batería; ausente en archivos antiguos.
    #[serde(default)]
    pub battery_percentage: BatteryPercentage,
    /// Mostrar u ocultar el reloj; ausente en archivos antiguos.
    #[serde(default)]
    pub clock: ClockVisibility,
    /// Minutos de inactividad antes de suspender; ausente en archivos antiguos.
    #[serde(default)]
    pub screen_timeout: ScreenTimeout,
    /// Nombre de archivo del fondo elegido en `Customize`; ausente en archivos
    /// antiguos y `None` = fondo por defecto. Guardado en `settings.toml`.
    #[serde(default)]
    pub wallpaper: Option<String>,
    /// Mostrar la pantalla inicial `Splash` al arrancar en frío. Ausente en
    /// archivos antiguos: por defecto `true` (ver [`default_boot_splash`]).
    #[serde(default = "default_boot_splash")]
    pub boot_splash: bool,
    /// Pantalla fijada con `Select + Y` (`Pin`); ausente/`None` en archivos
    /// antiguos = ninguna pantalla fijada. Se guarda al instante al
    /// fijar/desfijar para que nunca se pierda al apagar o reiniciar.
    #[serde(default)]
    pub pinned_screen: Option<Route>,
    /// Saturation step: 0 = Off (neutral), 9 = maximum boost.
    #[serde(default)]
    pub saturation: u8,
    /// Contrast step: 0 = Off (neutral), 9 = maximum boost.
    #[serde(default)]
    pub contrast: u8,
}

/// Defecto de `boot_splash` para archivos `settings.toml` anteriores a la opción.
fn default_boot_splash() -> bool {
    true
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            wifi: false,
            bluetooth: false,
            brightness: 7,
            volume: 12,
            color_temperature: COLOR_TEMPERATURE_NEUTRAL,
            tz_offset: 0,
            timezone: None,
            battery_percentage: BatteryPercentage::Hidden,
            clock: ClockVisibility::Shown,
            screen_timeout: ScreenTimeout::OneMin,
            wallpaper: None,
            boot_splash: true,
            pinned_screen: None,
            saturation: 0,
            contrast: 0,
        }
    }
}

impl UserSettings {
    pub const FILE: &'static str = "settings.toml";

    pub fn load(dir: &Path) -> Option<Self> {
        let path = dir.join(Self::FILE);
        let text = crate::persist::read_toml_with_backup(&path)?;
        match toml::from_str::<Self>(&text) {
            Ok(settings) => Some(settings.clamped()),
            Err(error) => {
                eprintln!(
                    "start-core: invalid settings TOML {}: {error}",
                    path.display()
                );
                None
            }
        }
    }

    /// The IANA zone to restore at boot, falling back to the legacy offset.
    pub fn timezone(&self) -> &'static Timezone {
        self.timezone
            .as_deref()
            .and_then(timezone_by_name)
            .unwrap_or_else(|| timezone_by_offset(self.tz_offset))
    }

    /// One-time migration from the H700 `msettings.bin` / `minuisettings.txt`
    /// files. Start-UI never depends on them after its own file exists.
    pub fn from_nextui(dir: &Path) -> Option<Self> {
        let bytes = std::fs::read(dir.join("msettings.bin")).ok()?;
        if bytes.len() < 16 * 4 {
            return None;
        }
        let int = |index: usize| -> i32 {
            let start = index * 4;
            i32::from_le_bytes(bytes[start..start + 4].try_into().unwrap())
        };
        if int(0) != 1 {
            return None;
        }
        let jack = int(10);
        let audiosink = int(11);
        let volume = if jack != 0 || audiosink != 0 {
            int(3) // headphones
        } else {
            int(4) // speaker
        };
        let wifi = std::fs::read_to_string(dir.join("shared/minuisettings.txt"))
            .ok()
            .and_then(|text| numeric_setting(&text, "wifi"))
            .map(|value| value != 0)
            .unwrap_or(false);
        Some(
            Self {
                wifi,
                bluetooth: false,
                brightness: int(1).clamp(0, BRIGHTNESS_MAX as i32) as u8,
                volume: volume.clamp(0, VOLUME_MAX as i32) as u8,
                color_temperature: COLOR_TEMPERATURE_NEUTRAL,
                tz_offset: 0,
                timezone: None,
                battery_percentage: BatteryPercentage::Hidden,
                clock: ClockVisibility::Shown,
                screen_timeout: ScreenTimeout::OneMin,
                wallpaper: None,
                boot_splash: true,
                pinned_screen: None,
                saturation: 0,
                contrast: 0,
            }
            .clamped(),
        )
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let text = toml::to_string(&self.clone().clamped())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        crate::persist::atomic_write_toml(&dir.join(Self::FILE), &text)
    }

    pub fn clamped(mut self) -> Self {
        self.brightness = self.brightness.min(BRIGHTNESS_MAX);
        self.volume = self.volume.min(VOLUME_MAX);
        self.color_temperature = self.color_temperature.min(COLOR_TEMPERATURE_MAX);
        self.saturation = self.saturation.min(SATURATION_MAX);
        self.contrast = self.contrast.min(CONTRAST_MAX);
        self.tz_offset = self.tz_offset.clamp(TZ_MIN, TZ_MAX);
        self.screen_timeout = ScreenTimeout::from_minutes(self.screen_timeout.minutes());
        // Solo las pantallas del carrusel pueden fijarse con `Pin`.
        self.pinned_screen = self.pinned_screen.filter(|route| {
            matches!(
                route,
                Route::Systems
                    | Route::Games
                    | Route::AllGames
                    | Route::Favorites
                    | Route::RecentGames
            )
        });
        let zone = self.timezone();
        self.timezone = Some(zone.id.to_string());
        self
    }
}

/// Complete wall-clock configuration applied by the device HAL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockSettings {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    /// Offset actually in force for `zone` at the edited instant.
    pub tz_offset: i8,
    pub zone: &'static str,
}

impl Default for ClockSettings {
    fn default() -> Self {
        Self {
            year: 2026,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            tz_offset: 0,
            zone: "Etc/UTC",
        }
    }
}

impl ClockSettings {
    /// Seed the editor from the current platform snapshot.
    pub fn from_status(status: &PlatformSnapshot) -> Self {
        let zone = timezone_by_name(status.timezone)
            .unwrap_or_else(|| timezone_by_offset(status.tz_offset));
        Self {
            year: status.year,
            month: status.month,
            day: status.day,
            hour: status.hour,
            minute: status.minute,
            tz_offset: status.tz_offset,
            zone: zone.id,
        }
    }

    pub fn valid(&self) -> bool {
        (1970..=2100).contains(&self.year)
            && (1..=12).contains(&self.month)
            && self.day >= 1
            && self.day <= days_in_month(self.year, self.month)
            && self.hour < 24
            && self.minute < 60
            && self.tz_offset >= TZ_MIN
            && self.tz_offset <= TZ_MAX
            && timezone_by_name(self.zone).is_some()
    }
}

pub fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap_year(year) => 29,
        2 => 28,
        _ => 31,
    }
}

pub fn leap_year(year: u16) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Minutes since 1970-01-01 00:00 UTC represented by a local wall clock.
pub fn utc_minutes(year: u16, month: u8, day: u8, hour: u8, minute: u8, offset: i8) -> i64 {
    days_from_civil(year, month, day) * 1440 + hour as i64 * 60 + minute as i64 - offset as i64 * 60
}

/// Local wall clock for a UTC instant, clamped to the editor's 1970..2100 range.
pub fn local_parts(utc_minutes: i64, offset: i8) -> (u16, u8, u8, u8, u8) {
    let total = utc_minutes + offset as i64 * 60;
    let days = total
        .div_euclid(1440)
        .clamp(days_from_civil(1970, 1, 1), days_from_civil(2100, 12, 31));
    let minutes = total.rem_euclid(1440);
    let (year, month, day) = civil_from_days(days);
    (year, month, day, (minutes / 60) as u8, (minutes % 60) as u8)
}

/// Reinterpret the same UTC instant in another IANA zone.
///
/// The local date/time fields move by the difference between the old and new
/// offsets, so midnight and month/year boundaries are handled for free. This
/// is what NextUI gets from redrawing `localtime()` after changing the zone.
pub fn clock_with_timezone(clock: ClockSettings, zone: &'static Timezone) -> ClockSettings {
    let utc = utc_minutes(
        clock.year,
        clock.month,
        clock.day,
        clock.hour,
        clock.minute,
        clock.tz_offset,
    );
    let offset = timezone_offset_at(zone.id, utc).unwrap_or(zone.offset);
    let (year, month, day, hour, minute) = local_parts(utc, offset);
    ClockSettings {
        year,
        month,
        day,
        hour,
        minute,
        tz_offset: offset,
        zone: zone.id,
    }
}

/// Days since the Unix epoch (Howard Hinnant's civil-date algorithm).
fn days_from_civil(year: u16, month: u8, day: u8) -> i64 {
    let year = year as i64 - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = month as i64 + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (u16, u8, u8) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    let year = year + i64::from(month <= 2);
    (year as u16, month as u8, day as u8)
}

/// POSIX `TZ` string: the sign is the inverse of the UTC offset.
pub fn posix_tz(offset: i8) -> String {
    let offset = offset.clamp(TZ_MIN, TZ_MAX);
    if offset == 0 {
        "UTC0".to_string()
    } else if offset > 0 {
        format!("UTC-{}", offset)
    } else {
        format!("UTC+{}", -offset)
    }
}

fn numeric_setting(text: &str, key: &str) -> Option<i32> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
        .and_then(|value| value.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_clamp() {
        let dir = tempfile::tempdir().unwrap();
        let settings = UserSettings {
            wifi: true,
            bluetooth: true,
            brightness: 9,
            volume: 3,
            color_temperature: 80,
            tz_offset: -5,
            timezone: None,
            battery_percentage: BatteryPercentage::Shown,
            clock: ClockVisibility::Hidden,
            screen_timeout: ScreenTimeout::TenMin,
            wallpaper: None,
            boot_splash: false,
            pinned_screen: Some(Route::RecentGames),
            saturation: 4,
            contrast: 7,
        }
        .clamped();
        settings.save(dir.path()).unwrap();
        assert_eq!(UserSettings::load(dir.path()), Some(settings.clone()));
        assert_eq!(
            UserSettings::load(dir.path()).unwrap().pinned_screen,
            Some(Route::RecentGames),
            "the pinned screen must survive a save/load cycle"
        );
        let raw = std::fs::read_to_string(dir.path().join(UserSettings::FILE)).unwrap();
        assert!(raw.contains("pinned_screen = \"recentgames\""), "{raw}");
        assert!(raw.contains("saturation = 4"), "{raw}");
        assert!(raw.contains("contrast = 7"), "{raw}");
        assert_eq!(
            UserSettings::load(dir.path()).unwrap().saturation,
            4,
            "saturation must survive a save/load cycle"
        );
        assert_eq!(
            UserSettings::load(dir.path()).unwrap().contrast,
            7,
            "contrast must survive a save/load cycle"
        );
        assert_eq!(
            UserSettings::load(dir.path()).unwrap().battery_percentage,
            BatteryPercentage::Shown
        );
        assert_eq!(
            UserSettings::load(dir.path()).unwrap().clock,
            ClockVisibility::Hidden
        );
        assert!(UserSettings::load(dir.path()).unwrap().bluetooth);
        assert_eq!(settings.timezone(), timezone_by_offset(-5));

        let corrupt = UserSettings {
            brightness: 99,
            volume: 99,
            color_temperature: 250,
            saturation: 250,
            contrast: 250,
            tz_offset: 99,
            ..settings
        }
        .clamped();
        assert_eq!(corrupt.brightness, BRIGHTNESS_MAX);
        assert_eq!(corrupt.volume, VOLUME_MAX);
        assert_eq!(corrupt.color_temperature, COLOR_TEMPERATURE_MAX);
        assert_eq!(corrupt.saturation, SATURATION_MAX);
        assert_eq!(corrupt.contrast, CONTRAST_MAX);
        assert_eq!(corrupt.tz_offset, TZ_MAX);
        assert_eq!(UserSettings::load(&dir.path().join("missing")), None);
    }

    #[test]
    fn legacy_settings_default_the_battery_percentage_to_hidden() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(UserSettings::FILE),
            "brightness = 7\nvolume = 12\nstartup_screen = \"recent\"\n",
        )
        .unwrap();
        let loaded = UserSettings::load(dir.path()).unwrap();
        assert_eq!(loaded.battery_percentage, BatteryPercentage::Hidden);
        assert_eq!(loaded.clock, ClockVisibility::Shown);
        assert_eq!(loaded.pinned_screen, None);
        assert_eq!((loaded.saturation, loaded.contrast), (0, 0));
    }

    #[test]
    fn screen_timeout_defaults_to_one_minute_and_persists_every_option() {
        assert_eq!(ScreenTimeout::default(), ScreenTimeout::OneMin);
        assert_eq!(ScreenTimeout::OneMin.label(), "1 min");
        assert_eq!(ScreenTimeout::TwoMin.label(), "2 min");
        assert_eq!(ScreenTimeout::FiveMin.label(), "5 min");
        assert_eq!(ScreenTimeout::TenMin.label(), "10 min");
        assert_eq!(ScreenTimeout::from_minutes(3), ScreenTimeout::OneMin);

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(UserSettings::FILE),
            "brightness = 7\nvolume = 12\nstartup_screen = \"recent\"\n",
        )
        .unwrap();
        assert_eq!(
            UserSettings::load(dir.path()).unwrap().screen_timeout,
            ScreenTimeout::OneMin,
            "older settings files must default to 1 min"
        );
        assert!(
            UserSettings::load(dir.path()).unwrap().boot_splash,
            "older settings files must default to boot_splash = true"
        );

        for value in ScreenTimeout::ALL {
            let settings = UserSettings {
                screen_timeout: value,
                ..UserSettings::default()
            };
            settings.save(dir.path()).unwrap();
            let raw = std::fs::read_to_string(dir.path().join(UserSettings::FILE)).unwrap();
            assert!(
                raw.contains(&format!("screen_timeout = {}", value.minutes())),
                "{raw}"
            );
            assert_eq!(
                UserSettings::load(dir.path()).unwrap().screen_timeout,
                value
            );
        }
    }

    #[test]
    fn migrates_the_h700_settings_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut words = [0i32; 16];
        words[0] = 1;
        words[1] = 4; // brightness
        words[3] = 4; // headphones
        words[4] = 8; // speaker
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        std::fs::write(dir.path().join("msettings.bin"), bytes).unwrap();
        std::fs::create_dir_all(dir.path().join("shared")).unwrap();
        std::fs::write(
            dir.path().join("shared/minuisettings.txt"),
            "wifi=1\ncurrentTimezone=320\n",
        )
        .unwrap();

        let migrated = UserSettings::from_nextui(dir.path()).unwrap();
        assert_eq!(migrated.brightness, 4);
        assert_eq!(migrated.volume, 8);
        assert!(migrated.wifi);
        assert_eq!(migrated.tz_offset, 0);
        assert_eq!(migrated.timezone(), timezone_by_offset(0));
    }

    #[test]
    fn calendar_and_timezone_steps_are_bounded() {
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2026, 4), 30);
        let first = crate::timezone::TIMEZONES[0].id;
        let last = crate::timezone::TIMEZONES.last().unwrap().id;
        assert_eq!(crate::timezone::step_timezone(first, -1), last);
        assert_eq!(crate::timezone::step_timezone(last, 1), first);
        assert_eq!(posix_tz(-5), "UTC+5");
        assert_eq!(posix_tz(0), "UTC0");
        assert_eq!(posix_tz(14), "UTC-14");
    }

    #[test]
    fn clock_settings_validate_the_whole_date() {
        let settings = ClockSettings {
            year: 2026,
            month: 2,
            day: 28,
            hour: 23,
            minute: 59,
            tz_offset: -5,
            zone: "America/Bogota",
        };
        assert!(settings.valid());
        assert!(!ClockSettings {
            day: 29,
            ..settings
        }
        .valid());
        assert!(!ClockSettings {
            hour: 24,
            ..settings
        }
        .valid());
        assert!(!ClockSettings {
            tz_offset: -13,
            ..settings
        }
        .valid());
        assert!(!ClockSettings {
            zone: "Nowhere/Invalid",
            ..settings
        }
        .valid());
    }

    #[test]
    fn changing_timezone_preserves_the_utc_instant_across_midnight() {
        let bogota = timezone_by_name("America/Bogota").unwrap();
        let clock = ClockSettings {
            year: 2026,
            month: 1,
            day: 1,
            hour: 0,
            minute: 30,
            tz_offset: 0,
            zone: "Etc/UTC",
        };
        let shifted = clock_with_timezone(clock, bogota);
        assert_eq!(shifted.tz_offset, -5);
        assert_eq!(shifted.zone, "America/Bogota");
        assert_eq!(
            (
                shifted.year,
                shifted.month,
                shifted.day,
                shifted.hour,
                shifted.minute
            ),
            (2025, 12, 31, 19, 30)
        );
        assert_eq!(
            utc_minutes(
                shifted.year,
                shifted.month,
                shifted.day,
                shifted.hour,
                shifted.minute,
                shifted.tz_offset,
            ),
            utc_minutes(2026, 1, 1, 0, 30, 0)
        );
    }

    #[test]
    fn changing_timezone_forward_rolls_the_year() {
        let tokyo = timezone_by_name("Asia/Tokyo").unwrap();
        let clock = ClockSettings {
            year: 2026,
            month: 12,
            day: 31,
            hour: 23,
            minute: 30,
            tz_offset: 0,
            zone: "Etc/UTC",
        };
        let shifted = clock_with_timezone(clock, tokyo);
        assert_eq!(shifted.tz_offset, 9);
        assert_eq!(
            (
                shifted.year,
                shifted.month,
                shifted.day,
                shifted.hour,
                shifted.minute
            ),
            (2027, 1, 1, 8, 30)
        );
    }
}
