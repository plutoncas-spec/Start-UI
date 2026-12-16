/// Authoritative Wi-Fi state published by the native HAL worker. The UI never
/// probes the radio itself: the 1 Hz snapshot only loads this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WifiRadioState {
    /// rfkill blocked or no WLAN link.
    #[default]
    Disabled,
    /// Link up and supplicant alive, but not associated.
    Enabled,
    /// Associated (`wpa_state=COMPLETED`) but without a usable IPv4 address.
    Associated,
    /// Associated with the DHCP hook already applied IP, route and DNS.
    Configured,
}

impl WifiRadioState {
    pub fn is_on(self) -> bool {
        !matches!(self, Self::Disabled)
    }
}

/// A cheap, `Copy` snapshot of the platform state.
///
/// The UI only ever reads this value; all I/O happens in the platform layer
/// at most once per second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformSnapshot {
    pub battery_percent: Option<u8>,
    pub charging: bool,
    pub wifi: Option<bool>,
    /// Detailed, non-blocking Wi-Fi state. `wifi` is the derived on/off bit.
    pub wifi_state: WifiRadioState,
    pub bluetooth: Option<bool>,
    /// Al menos un dispositivo Bluetooth conectado (publicado por el
    /// worker BT; el snapshot solo lee el atómico, nunca abre D-Bus).
    pub bluetooth_connected: bool,
    /// Auriculares cableados insertados (jack 3.5 mm vía GPIO
    /// «Headphone detection» en el debugfs de GPIOs).
    pub headphones_wired: bool,
    /// Auriculares Bluetooth conectados (audio A2DP/HFP conectado).
    pub bluetooth_audio_connected: bool,
    pub brightness: u8,
    pub volume: u8,
    /// Current software colour grade; owned by settings, echoed here for the UI.
    pub color_temperature: u8,
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    /// Minutes east of UTC (UTC-12..UTC+14), DST-aware via libc.
    pub tz_offset: i16,
    /// Cabecera en 24 h (`true`, defecto) o 12 h con AM/PM.
    pub clock_24h: bool,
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
            wifi_state: WifiRadioState::Disabled,
            bluetooth: None,
            bluetooth_connected: false,
            headphones_wired: false,
            bluetooth_audio_connected: false,
            brightness: 0,
            volume: 0,
            color_temperature: crate::settings::COLOR_TEMPERATURE_NEUTRAL,
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            tz_offset: 0,
            clock_24h: true,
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
            wifi_state: WifiRadioState::Configured,
            bluetooth: Some(false),
            bluetooth_connected: false,
            headphones_wired: false,
            bluetooth_audio_connected: false,
            brightness: 7,
            volume: 12,
            color_temperature: crate::settings::COLOR_TEMPERATURE_NEUTRAL,
            year: 2026,
            month: 11,
            day: 26,
            hour: 12,
            minute: 0,
            tz_offset: 0,
            clock_24h: true,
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
