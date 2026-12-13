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
/// Brillo inicial equilibrado para instalaciones nuevas (sin archivo de
/// configuración): nivel 5 (`55/200` en `/dev/disp`), cómodo a la vista
/// en el primer arranque sin deslumbrar.
pub const DEFAULT_BRIGHTNESS: u8 = 5;
pub const VOLUME_MAX: u8 = 20;
/// Soft colour grade: 0 = warm, 50 = neutral, 100 = cool.
pub const COLOR_TEMPERATURE_MAX: u8 = 100;
pub const COLOR_TEMPERATURE_NEUTRAL: u8 = 50;
/// Saturation/contrast steps: 0 = Off (neutral), 9 = maximum boost,
/// mirroring the slot global screen settings.
pub const SATURATION_MAX: u8 = 9;
pub const CONTRAST_MAX: u8 = 9;
/// UTC offsets are stored in MINUTES east of UTC (range UTC-12..UTC+14),
/// so half/quarter-hour zones such as St. John's (-03:30) or Kathmandu
/// (+05:45) survive a round-trip instead of being truncated to hours.
pub const TZ_MIN: i16 = -720;
pub const TZ_MAX: i16 = 840;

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

/// Color de acento elegido en `Customize`: tiñe por mezcla desde blanco
/// puro tres grupos de elementos (sutil 24 %, medio 48 % y fuerte 68 %; ver
/// `start_ui::theme::accent_tints`). `Default` es blanco puro: identidad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccentColor {
    #[default]
    Default,
    Coral,
    Amber,
    Emerald,
    Cyan,
    Cobalt,
    Violet,
    Rose,
}

impl AccentColor {
    pub const ALL: [Self; 8] = [
        Self::Default,
        Self::Coral,
        Self::Amber,
        Self::Emerald,
        Self::Cyan,
        Self::Cobalt,
        Self::Violet,
        Self::Rose,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Coral => "Coral",
            Self::Amber => "Amber",
            Self::Emerald => "Emerald",
            Self::Cyan => "Cyan",
            Self::Cobalt => "Cobalt",
            Self::Violet => "Violet",
            Self::Rose => "Rose",
        }
    }

    /// RGB base del acento (la paleta curada; `Default` = blanco puro).
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Self::Default => [255, 255, 255],
            Self::Coral => [255, 127, 80],
            Self::Amber => [245, 158, 11],
            Self::Emerald => [16, 185, 129],
            Self::Cyan => [6, 182, 212],
            Self::Cobalt => [0, 71, 171],
            Self::Violet => [139, 92, 246],
            Self::Rose => [244, 63, 94],
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Default => 0,
            Self::Coral => 1,
            Self::Amber => 2,
            Self::Emerald => 3,
            Self::Cyan => 4,
            Self::Cobalt => 5,
            Self::Violet => 6,
            Self::Rose => 7,
        }
    }

    /// Cicla la paleta con wrap (`direction` −1/otro sentido, como
    /// `ScreenTimeout::step`).
    pub fn step(self, direction: i32) -> Self {
        let len = Self::ALL.len() as i32;
        Self::ALL[(self.index() as i32 + direction).rem_euclid(len) as usize]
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

/// Pasos de Auto Power Off (minutos en Sleep; 0 = Off).
pub const AUTO_POWER_OFF_STEPS: [u16; 5] = [0, 1, 2, 5, 10];

/// Siguiente paso de Auto Power Off ciclando en `AUTO_POWER_OFF_STEPS`.
pub fn auto_power_off_step(mins: u16, direction: i32) -> u16 {
    let index = AUTO_POWER_OFF_STEPS
        .iter()
        .position(|step| *step == mins)
        .unwrap_or(0) as i32;
    let count = AUTO_POWER_OFF_STEPS.len() as i32;
    AUTO_POWER_OFF_STEPS[(index + direction).rem_euclid(count) as usize]
}

pub fn auto_power_off_label(mins: u16) -> &'static str {
    match mins {
        1 => "1 min",
        2 => "2 min",
        5 => "5 min",
        10 => "10 min",
        _ => "Off",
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
    /// Minutes east of UTC for `timezone` (see `TZ_MIN`/`TZ_MAX`).
    pub tz_offset: i16,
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
    /// LED de estado encendido durante las partidas. Ausente en archivos
    /// antiguos: por defecto `true` (ver [`default_game_led`]).
    #[serde(default = "default_game_led")]
    pub game_led: bool,
    /// Pantalla fijada con `Select + Y` (`Pin`); ausente/`None` en archivos
    /// antiguos = ninguna pantalla fijada. Se guarda al instante al
    /// fijar/desfijar para que nunca se pierda al apagar o reiniciar.
    #[serde(default)]
    pub pinned_screen: Option<Route>,
    /// Apagado automático tras dormir (minutos en Sleep): 0 = Off; solo
    /// corre tras entrar en Sleep, nunca despierto. Ver `AUTO_POWER_OFF_STEPS`.
    #[serde(default)]
    pub auto_power_off_mins: u16,
    /// Saturation step: 0 = Off (neutral), 9 = maximum boost.
    #[serde(default)]
    pub saturation: u8,
    /// Contrast step: 0 = Off (neutral), 9 = maximum boost.
    #[serde(default)]
    pub contrast: u8,
    /// Formato de la hora de cabecera y del editor: 24 h (defecto) o 12 h.
    #[serde(default = "default_clock_24h")]
    pub clock_24h: bool,
    /// Sincronizar por red (SNTP/timedatectl) en vez de ajuste manual.
    #[serde(default)]
    pub network_time: bool,
    /// El usuario ya confirmó un ajuste de reloj alguna vez; si es `false`
    /// y el año del sistema es < 2020 se abre `Route::Clock` al arrancar.
    #[serde(default)]
    pub clock_set: bool,
    /// Último instante UTC (epoch s) conocido bueno; al arrancar, si el
    /// reloj del sistema va por detrás, se adelanta hasta aquí para no
    /// amanecer en 1970 en un H700 sin batería de RTC.
    #[serde(default)]
    pub last_known_utc: Option<i64>,
    /// Color de acento de la UI; ausente en archivos antiguos = `Default`
    /// (blanco puro histórico).
    #[serde(default)]
    pub accent_color: AccentColor,
}

/// Defecto de `clock_24h`: 24 horas, el formato histórico de la cabecera.
fn default_clock_24h() -> bool {
    true
}

/// Defecto de `boot_splash` para archivos `settings.toml` anteriores a la opción.
fn default_boot_splash() -> bool {
    true
}

/// Defecto de `game_led` para archivos `settings.toml` anteriores a la opción.
fn default_game_led() -> bool {
    true
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            wifi: false,
            bluetooth: false,
            brightness: DEFAULT_BRIGHTNESS,
            volume: 12,
            color_temperature: COLOR_TEMPERATURE_NEUTRAL,
            tz_offset: 0,
            timezone: None,
            battery_percentage: BatteryPercentage::Hidden,
            clock: ClockVisibility::Shown,
            screen_timeout: ScreenTimeout::OneMin,
            wallpaper: None,
            boot_splash: true,
            game_led: true,
            pinned_screen: None,
            auto_power_off_mins: 0,
            saturation: 0,
            contrast: 0,
            clock_24h: true,
            network_time: false,
            clock_set: false,
            last_known_utc: None,
            accent_color: AccentColor::Default,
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
                game_led: true,
                pinned_screen: None,
                auto_power_off_mins: 0,
                saturation: 0,
                contrast: 0,
                clock_24h: true,
                network_time: false,
                clock_set: false,
                last_known_utc: None,
                accent_color: AccentColor::Default,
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
        // Migración única: los archivos anteriores guardaban `tz_offset` en
        // HORAS y sin `timezone`. Un valor en -12..=14 sin zona no puede ser
        // un offset real en minutos (salvo 0), así que se escala a minutos.
        // Los archivos actuales siempre llevan `timezone`, no se tocan.
        if self.timezone.is_none() && (-12..=14).contains(&self.tz_offset) {
            self.tz_offset *= 60;
        }
        self.brightness = self.brightness.min(BRIGHTNESS_MAX);
        self.volume = self.volume.min(VOLUME_MAX);
        self.color_temperature = self.color_temperature.min(COLOR_TEMPERATURE_MAX);
        self.saturation = self.saturation.min(SATURATION_MAX);
        self.contrast = self.contrast.min(CONTRAST_MAX);
        self.tz_offset = self.tz_offset.clamp(TZ_MIN, TZ_MAX);
        self.screen_timeout = ScreenTimeout::from_minutes(self.screen_timeout.minutes());
        if !AUTO_POWER_OFF_STEPS.contains(&self.auto_power_off_mins) {
            self.auto_power_off_mins = 0;
        }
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
    /// Offset actually in force for `zone` at the edited instant, in minutes.
    pub tz_offset: i16,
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

    /// Local wall clock for a UTC epoch instant in `zone` (seconds are
    /// dropped: the editor works at minute resolution, like slot).
    pub fn from_utc_secs(utc_secs: i64, zone: &'static Timezone) -> Self {
        let utc_min = utc_secs.div_euclid(60);
        let offset =
            timezone_offset_at(zone.id, utc_min).unwrap_or_else(|| zone.offset as i16 * 60);
        let (year, month, day, hour, minute) = local_parts(utc_min, offset);
        Self {
            year,
            month,
            day,
            hour,
            minute,
            tz_offset: offset,
            zone: zone.id,
        }
    }

    /// UTC epoch seconds (minute-aligned) represented by these local fields.
    pub fn utc_secs(&self) -> i64 {
        utc_minutes(
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.tz_offset,
        ) * 60
    }

    pub fn valid(&self) -> bool {
        (1970..=2100).contains(&self.year)
            && (1..=12).contains(&self.month)
            && self.day >= 1
            && self.day <= days_in_month(self.year, self.month)
            && self.hour < 24
            && self.minute < 60
            && (TZ_MIN..=TZ_MAX).contains(&self.tz_offset)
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
pub fn utc_minutes(year: u16, month: u8, day: u8, hour: u8, minute: u8, offset_min: i16) -> i64 {
    days_from_civil(year, month, day) * 1440 + hour as i64 * 60 + minute as i64 - offset_min as i64
}

/// Local wall clock for a UTC instant, clamped to the editor's 1970..2100 range.
pub fn local_parts(utc_minutes: i64, offset_min: i16) -> (u16, u8, u8, u8, u8) {
    let total = utc_minutes + offset_min as i64;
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
    let offset = timezone_offset_at(zone.id, utc).unwrap_or_else(|| zone.offset as i16 * 60);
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
pub(crate) fn days_from_civil(year: u16, month: u8, day: u8) -> i64 {
    let year = year as i64 - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = month as i64 + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub(crate) fn civil_from_days(days: i64) -> (u16, u8, u8) {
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

/// POSIX `TZ` string for a fixed offset in MINUTES: the sign is the
/// inverse of the UTC offset, and `:MM` appears for non-hour offsets.
pub fn posix_tz(offset_min: i16) -> String {
    let offset = offset_min.clamp(TZ_MIN, TZ_MAX);
    if offset == 0 {
        return "UTC0".to_string();
    }
    let (sign, abs) = if offset > 0 {
        ("-", offset)
    } else {
        ("+", -offset)
    };
    if abs % 60 == 0 {
        format!("UTC{sign}{}", abs / 60)
    } else {
        format!("UTC{sign}{}:{:02}", abs / 60, abs % 60)
    }
}

/// Nueva confirmación del editor Date & Time: reloj a aplicar (ya con el
/// delta de slot aplicado), formato elegido y preferencia de hora de red
/// (`None` = la pantalla no la ofrecía, se conserva la guardada).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockAdjustment {
    pub clock: ClockSettings,
    pub clock_24h: bool,
    pub network_time: Option<bool>,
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
    fn default_brightness_is_balanced_level_5() {
        assert_eq!(DEFAULT_BRIGHTNESS, 5);
        assert_eq!(UserSettings::default().brightness, DEFAULT_BRIGHTNESS);
    }

    #[test]
    fn settings_round_trip_and_clamp() {
        let dir = tempfile::tempdir().unwrap();
        let settings = UserSettings {
            wifi: true,
            bluetooth: true,
            brightness: 9,
            volume: 3,
            color_temperature: 80,
            tz_offset: -300,
            timezone: None,
            battery_percentage: BatteryPercentage::Shown,
            clock: ClockVisibility::Hidden,
            screen_timeout: ScreenTimeout::TenMin,
            wallpaper: None,
            boot_splash: false,
            game_led: false,
            pinned_screen: Some(Route::RecentGames),
            auto_power_off_mins: 5,
            saturation: 4,
            contrast: 7,
            clock_24h: false,
            network_time: true,
            clock_set: true,
            last_known_utc: Some(1_700_000_000),
            accent_color: AccentColor::Rose,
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
        assert!(raw.contains("auto_power_off_mins = 5"), "{raw}");
        assert!(raw.contains("accent_color = \"rose\""), "{raw}");
        assert_eq!(
            UserSettings::load(dir.path()).unwrap().auto_power_off_mins,
            5,
            "auto_power_off_mins must survive a save/load cycle"
        );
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
        let loaded_clock = UserSettings::load(dir.path()).unwrap();
        assert!(!loaded_clock.clock_24h, "12-hour format must persist");
        assert!(loaded_clock.network_time, "network_time must persist");
        assert!(loaded_clock.clock_set, "clock_set must persist");
        assert_eq!(
            loaded_clock.last_known_utc,
            Some(1_700_000_000),
            "last_known_utc must persist"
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
        assert_eq!(settings.timezone(), timezone_by_offset(-300));

        let corrupt = UserSettings {
            brightness: 99,
            volume: 99,
            color_temperature: 250,
            saturation: 250,
            contrast: 250,
            tz_offset: 9999,
            auto_power_off_mins: 7,
            ..settings
        }
        .clamped();
        assert_eq!(corrupt.brightness, BRIGHTNESS_MAX);
        assert_eq!(corrupt.volume, VOLUME_MAX);
        assert_eq!(corrupt.color_temperature, COLOR_TEMPERATURE_MAX);
        assert_eq!(corrupt.saturation, SATURATION_MAX);
        assert_eq!(corrupt.contrast, CONTRAST_MAX);
        assert_eq!(corrupt.tz_offset, TZ_MAX);
        assert_eq!(
            corrupt.auto_power_off_mins, 0,
            "7 no es un paso válido: Off"
        );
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
        assert!(
            loaded.clock_24h,
            "archivos antiguos: formato 24 h por defecto"
        );
        assert!(!loaded.network_time && !loaded.clock_set && loaded.last_known_utc.is_none());
        assert_eq!(
            loaded.auto_power_off_mins, 0,
            "archivos antiguos: Auto Power Off en Off"
        );
    }

    #[test]
    fn legacy_hour_offsets_migrate_to_minutes() {
        // Archivo anterior a los minutos: tz_offset en HORAS y sin timezone.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(UserSettings::FILE),
            "brightness = 7\nvolume = 12\ntz_offset = -5\n",
        )
        .unwrap();
        let loaded = UserSettings::load(dir.path()).unwrap();
        assert_eq!(
            loaded.tz_offset, -300,
            "las -5 horas antiguas pasan a minutos"
        );
        assert_eq!(loaded.timezone().id, "America/Bogota");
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
        assert!(
            UserSettings::load(dir.path()).unwrap().game_led,
            "older settings files must default to game_led = true"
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
    fn accent_color_persists_every_option_and_defaults_for_older_files() {
        assert_eq!(AccentColor::default(), AccentColor::Default);
        assert_eq!(AccentColor::Default.rgb(), [255, 255, 255]);
        assert_eq!(AccentColor::Coral.label(), "Coral");

        // Ciclo con wrap en ambos sentidos.
        assert_eq!(AccentColor::Default.step(1), AccentColor::Coral);
        assert_eq!(AccentColor::Default.step(-1), AccentColor::Rose);
        assert_eq!(AccentColor::Rose.step(1), AccentColor::Default);
        assert_eq!(AccentColor::Cyan.index(), 4);

        let dir = tempfile::tempdir().unwrap();
        // Archivo anterior sin el campo: cae a Default (blanco puro).
        std::fs::write(
            dir.path().join(UserSettings::FILE),
            "brightness = 7\nvolume = 12\n",
        )
        .unwrap();
        assert_eq!(
            UserSettings::load(dir.path()).unwrap().accent_color,
            AccentColor::Default,
            "older settings files must default to the white accent"
        );

        for value in AccentColor::ALL {
            let settings = UserSettings {
                accent_color: value,
                ..UserSettings::default()
            };
            settings.save(dir.path()).unwrap();
            let raw = std::fs::read_to_string(dir.path().join(UserSettings::FILE)).unwrap();
            assert!(
                raw.contains(&format!(
                    "accent_color = \"{}\"",
                    value.label().to_lowercase()
                )),
                "{raw}"
            );
            assert_eq!(UserSettings::load(dir.path()).unwrap().accent_color, value);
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
        assert_eq!(posix_tz(-300), "UTC+5");
        assert_eq!(posix_tz(0), "UTC0");
        assert_eq!(posix_tz(840), "UTC-14");
        assert_eq!(posix_tz(345), "UTC-5:45");
        assert_eq!(posix_tz(-210), "UTC+3:30");
    }

    #[test]
    fn clock_settings_validate_the_whole_date() {
        let settings = ClockSettings {
            year: 2026,
            month: 2,
            day: 28,
            hour: 23,
            minute: 59,
            tz_offset: -300,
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
            tz_offset: -780,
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
        assert_eq!(shifted.tz_offset, -300);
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
        assert_eq!(shifted.tz_offset, 540);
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
