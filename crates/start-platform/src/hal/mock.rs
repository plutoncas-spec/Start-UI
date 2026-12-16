use std::sync::{Arc, Mutex};

use start_core::{
    timezone_by_offset, BtDevice, BtDeviceKind, ClockSettings, PlatformSnapshot, Timezone,
    WifiRadioState,
};

use super::clock;
use super::{BluetoothControl, Hal, HalError, WifiControl};

/// Deterministic HAL used on the desktop, for screenshots and for tests.
#[derive(Debug, Clone)]
pub struct MockHal {
    pub battery: Option<u8>,
    pub charging: bool,
    /// Shared with the UI worker so an async toggle is visible to `snapshot`.
    pub wifi: Arc<Mutex<Option<bool>>>,
    /// Detailed state override for tests, mirroring Linux: when set, it is
    /// authoritative for both `wifi_state` and the derived `wifi` on/off
    /// bit (so `Enabled`/`Associated` are reachable in desktop tests).
    /// `None` keeps the legacy bool derivation (`Configured`/`Disabled`).
    pub wifi_state: Option<WifiRadioState>,
    pub bluetooth: Option<bool>,
    /// Override para tests; `None` deriva de `bt_devices` (any connected).
    pub bluetooth_connected: Option<bool>,
    /// Override para tests; `None` = sin auriculares cableados.
    pub headphones_wired: Option<bool>,
    /// Override para tests; `None` deriva de `bt_devices` (audio conectado).
    pub bluetooth_audio_connected: Option<bool>,
    /// Dispositivos BT del mock, compartidos con `BluetoothControl` para
    /// que los tests siembren y observen la lista tras boxing.
    pub bt_devices: Arc<Mutex<Vec<BtDevice>>>,
    pub bt_powered: Arc<Mutex<Option<bool>>>,
    pub brightness: u8,
    pub volume: u8,
    pub clock: Option<ClockSettings>,
    pub tz_offset: Option<i16>,
    /// Shared so tests can observe `set_network_time` after boxing.
    pub network_time: Arc<Mutex<Option<bool>>>,
    pub timezone: Option<Timezone>,
}

impl Default for MockHal {
    fn default() -> Self {
        Self {
            battery: Some(85),
            charging: false,
            wifi: Arc::new(Mutex::new(Some(true))),
            wifi_state: None,
            bluetooth: Some(false),
            bluetooth_connected: None,
            headphones_wired: None,
            bluetooth_audio_connected: None,
            bt_devices: Arc::new(Mutex::new(Vec::new())),
            bt_powered: Arc::new(Mutex::new(None)),
            brightness: 7,
            volume: 12,
            clock: None,
            tz_offset: None,
            network_time: Arc::new(Mutex::new(None)),
            timezone: None,
        }
    }
}

impl MockHal {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Hal for MockHal {
    fn snapshot(&mut self) -> PlatformSnapshot {
        let zone = self
            .timezone
            .unwrap_or_else(|| *start_core::timezone_by_name("Etc/UTC").unwrap());
        let now = clock::local_now_in(&zone);
        let (year, month, day, hour, minute, tz_offset, time_valid) = match self.clock {
            Some(clock) => (
                clock.year,
                clock.month,
                clock.day,
                clock.hour,
                clock.minute,
                clock.tz_offset,
                clock.valid(),
            ),
            None => (
                now.year,
                now.month,
                now.day,
                now.hour,
                now.minute,
                self.tz_offset.unwrap_or(now.tz_offset),
                now.valid,
            ),
        };
        let zone = self
            .timezone
            .or_else(|| {
                self.clock
                    .and_then(|clock| start_core::timezone_by_name(clock.zone))
                    .copied()
            })
            .unwrap_or_else(|| *timezone_by_offset(tz_offset));
        let wifi = self.wifi.lock().map(|guard| *guard).unwrap_or(None);
        // Like Linux: the detailed state is authoritative when present
        // and the on/off bit derives from it (`is_on` for every state
        // except `Disabled`). Without an override, the legacy bool
        // derivation below keeps desktop behavior unchanged.
        let wifi_state = self.wifi_state.unwrap_or_else(|| {
            if wifi == Some(true) {
                WifiRadioState::Configured
            } else {
                WifiRadioState::Disabled
            }
        });
        let wifi = if self.wifi_state.is_some() {
            Some(wifi_state.is_on())
        } else {
            wifi
        };
        let (any_connected, any_audio_connected) = self
            .bt_devices
            .lock()
            .map(|devices| {
                (
                    devices.iter().any(|d| d.connected),
                    devices
                        .iter()
                        .any(|d| d.connected && d.kind == BtDeviceKind::Audio),
                )
            })
            .unwrap_or((false, false));
        PlatformSnapshot {
            battery_percent: self.battery,
            charging: self.charging,
            wifi,
            wifi_state,
            bluetooth: self.bluetooth,
            bluetooth_connected: self.bluetooth_connected.unwrap_or(any_connected),
            headphones_wired: self.headphones_wired.unwrap_or(false),
            bluetooth_audio_connected: self
                .bluetooth_audio_connected
                .unwrap_or(any_audio_connected),
            brightness: self.brightness,
            volume: self.volume,
            color_temperature: start_core::settings::COLOR_TEMPERATURE_NEUTRAL,
            year,
            month,
            day,
            hour,
            minute,
            tz_offset,
            clock_24h: true,
            timezone: zone.id,
            time_valid,
        }
    }

    fn set_brightness(&mut self, level: u8) -> Result<(), HalError> {
        self.brightness = level.min(10);
        Ok(())
    }

    fn set_volume(&mut self, level: u8) -> Result<(), HalError> {
        self.volume = level.min(20);
        Ok(())
    }

    fn wifi_control(&self) -> WifiControl {
        WifiControl::mock(Arc::clone(&self.wifi))
    }

    fn set_wifi(&mut self, on: bool) -> Result<(), HalError> {
        self.wifi_control().apply(on)
    }

    fn set_bluetooth(&mut self, on: bool) -> Result<(), HalError> {
        self.bluetooth = Some(on);
        if let Ok(mut guard) = self.bt_powered.lock() {
            *guard = Some(on);
        }
        Ok(())
    }

    fn bluetooth_control(&self) -> BluetoothControl {
        BluetoothControl::mock(self.bt_devices.clone())
    }

    fn set_timezone(&mut self, zone: Timezone) -> Result<(), HalError> {
        self.timezone = Some(zone);
        self.tz_offset = Some(zone.offset as i16 * 60);
        Ok(())
    }

    fn set_clock(&mut self, clock: ClockSettings) -> Result<(), HalError> {
        if !clock.valid() {
            return Err(HalError::Device("invalid clock settings".into()));
        }
        self.timezone = start_core::timezone_by_name(clock.zone).copied();
        self.clock = Some(clock);
        Ok(())
    }

    fn set_network_time(&mut self, on: bool) -> Result<(), HalError> {
        if let Ok(mut guard) = self.network_time.lock() {
            *guard = Some(on);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_reports_bt_connected_and_headphones_overrides() {
        let mut hal = MockHal::new();
        assert!(!hal.snapshot().bluetooth_connected);
        assert!(!hal.snapshot().headphones_wired);
        assert!(!hal.snapshot().bluetooth_audio_connected);

        // Derivados de la lista compartida de dispositivos.
        hal.bt_devices.lock().unwrap().push(BtDevice {
            address: "00:11:22:33:44:55".into(),
            name: "Pad".into(),
            connected: true,
            kind: BtDeviceKind::Gamepad,
            ..Default::default()
        });
        assert!(hal.snapshot().bluetooth_connected, "cualquier conectado");
        assert!(
            !hal.snapshot().bluetooth_audio_connected,
            "un gamepad no es audio"
        );
        hal.bt_devices.lock().unwrap().push(BtDevice {
            address: "00:11:22:33:44:66".into(),
            name: "WH-1000XM5".into(),
            connected: true,
            kind: BtDeviceKind::Audio,
            ..Default::default()
        });
        assert!(
            hal.snapshot().bluetooth_audio_connected,
            "audio conectado deriva a true"
        );

        // Overrides explícitos para tests de render.
        hal.bluetooth_connected = Some(false);
        hal.bluetooth_audio_connected = Some(false);
        hal.headphones_wired = Some(true);
        let snapshot = hal.snapshot();
        assert!(!snapshot.bluetooth_connected);
        assert!(!snapshot.bluetooth_audio_connected);
        assert!(snapshot.headphones_wired);
    }

    #[test]
    fn snapshot_reports_mock_values_and_real_clock() {
        let mut hal = MockHal::new();
        let snapshot = hal.snapshot();
        assert_eq!(snapshot.battery_percent, Some(85));
        assert!(snapshot.time_valid);
    }

    #[test]
    fn setters_are_clamped() {
        let mut hal = MockHal::new();
        hal.set_brightness(200).unwrap();
        hal.set_volume(200).unwrap();
        assert_eq!(hal.brightness, 10);
        assert_eq!(hal.volume, 20);
    }

    #[test]
    fn wifi_and_clock_are_applied_to_the_snapshot() {
        let mut hal = MockHal::new();
        hal.set_wifi(false).unwrap();
        hal.set_bluetooth(true).unwrap();
        let clock = ClockSettings {
            year: 2026,
            month: 11,
            day: 26,
            hour: 6,
            minute: 30,
            tz_offset: -300,
            zone: "America/Bogota",
        };
        hal.set_clock(clock).unwrap();
        let snapshot = hal.snapshot();
        assert_eq!(snapshot.wifi, Some(false));
        assert_eq!(snapshot.bluetooth, Some(true));
        assert_eq!(
            (snapshot.year, snapshot.month, snapshot.day),
            (2026, 11, 26)
        );
        assert_eq!((snapshot.hour, snapshot.minute), (6, 30));
        assert_eq!(snapshot.tz_offset, -300);
    }

    #[test]
    fn snapshot_derives_wifi_like_linux_from_detailed_state_override() {
        // Sin override: derivación legada bool -> Configured/Disabled.
        let mut hal = MockHal::new();
        assert_eq!(hal.snapshot().wifi_state, WifiRadioState::Configured);
        hal.set_wifi(false).unwrap();
        assert_eq!(hal.snapshot().wifi_state, WifiRadioState::Disabled);
        assert_eq!(hal.snapshot().wifi, Some(false));

        // Con override manda el estado detallado, como en Linux: el bit
        // on/off se deriva con `is_on()` aunque el bool comparta diga otra cosa.
        hal.wifi_state = Some(WifiRadioState::Enabled);
        let snapshot = hal.snapshot();
        assert_eq!(snapshot.wifi_state, WifiRadioState::Enabled);
        assert_eq!(snapshot.wifi, Some(true), "Enabled cuenta como encendido");
        hal.wifi_state = Some(WifiRadioState::Associated);
        let snapshot = hal.snapshot();
        assert_eq!(snapshot.wifi_state, WifiRadioState::Associated);
        assert_eq!(snapshot.wifi, Some(true));
        hal.wifi_state = Some(WifiRadioState::Disabled);
        let snapshot = hal.snapshot();
        assert_eq!(snapshot.wifi_state, WifiRadioState::Disabled);
        assert_eq!(snapshot.wifi, Some(false));
    }
}
