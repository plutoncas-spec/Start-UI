/// A cheap, `Copy` snapshot of the platform state.
///
/// The UI only ever reads this value; all I/O happens in the platform layer
/// at most once per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformSnapshot {
    pub battery_percent: Option<u8>,
    pub charging: bool,
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    pub brightness: u8,
    pub volume: u8,
    /// Current software colour grade; owned by settings, echoed here for the UI.
    pub color_temperature: u8,
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    /// Hours east of UTC, from -12 to +14.
    pub tz_offset: i8,
    /// Active IANA zone, used to seed the CLOCK editor.
    pub timezone: &'static str,
    pub time_valid: bool,
}

impl Default for PlatformSnapshot {
    fn default() -> Self {
        Self {
            battery_percent: None,
            charging: false,
            wifi: None,
            bluetooth: None,
            brightness: 0,
            volume: 0,
            color_temperature: crate::settings::COLOR_TEMPERATURE_NEUTRAL,
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            tz_offset: 0,
            timezone: "Etc/UTC",
            time_valid: false,
        }
    }
}

impl PlatformSnapshot {
    /// Mock used by the desktop build and by `--screenshot`.
    pub fn mock() -> Self {
        Self {
            battery_percent: Some(87),
            charging: false,
            wifi: Some(true),
            bluetooth: Some(false),
            brightness: 7,
            volume: 12,
            color_temperature: crate::settings::COLOR_TEMPERATURE_NEUTRAL,
            year: 2026,
            month: 11,
            day: 26,
            hour: 12,
            minute: 0,
            tz_offset: 0,
            timezone: "Etc/UTC",
            time_valid: true,
        }
    }

    pub fn battery_text(&self) -> &'static str {
        match self.battery_percent {
            Some(p) if p >= 80 => "FULL",
            Some(p) if p >= 40 => "OK",
            Some(_) => "LOW",
            None => "--",
        }
    }
}
