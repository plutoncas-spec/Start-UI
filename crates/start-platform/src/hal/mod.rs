pub mod audio_ctl;
pub mod bluez;
pub mod clock;
#[cfg(feature = "device")]
pub mod linux;
pub mod mock;
pub mod netlink;
pub mod rfkill;
pub mod wpa_ctrl;

use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use start_core::{ClockSettings, PlatformSnapshot, Timezone, WifiRadioState};

pub use mock::MockHal;

pub use audio_ctl::{set_system_volume, system_volume};

#[cfg(feature = "device")]
pub use linux::LinuxHal;

/// Latest Wi-Fi state published by the native monitor/worker. `snapshot()` is
/// an atomic load, so the 1 Hz UI refresh never probes rfkill, netlink or the
/// supplicant on the rendering thread.
static WIFI_RADIO_STATE: AtomicU8 = AtomicU8::new(WifiRadioState::Disabled as u8);

pub fn publish_wifi_radio_state(state: WifiRadioState) {
    WIFI_RADIO_STATE.store(state as u8, Ordering::Release);
}

/// Último epoch UTC confirmado por una sincronización SNTP en el worker
/// (0 = ninguno esta sesión). La Session lo consume en su tick de 1 Hz
/// para persistir `last_known_utc` y refrescar la cabecera al instante.
static NETWORK_SYNCED_UTC: AtomicI64 = AtomicI64::new(0);

pub fn publish_network_synced_utc(epoch: i64) {
    NETWORK_SYNCED_UTC.fetch_max(epoch, Ordering::AcqRel);
}

pub fn network_synced_utc() -> i64 {
    NETWORK_SYNCED_UTC.load(Ordering::Acquire)
}

pub fn wifi_radio_state() -> WifiRadioState {
    match WIFI_RADIO_STATE.load(Ordering::Acquire) {
        1 => WifiRadioState::Enabled,
        2 => WifiRadioState::Associated,
        3 => WifiRadioState::Configured,
        _ => WifiRadioState::Disabled,
    }
}

/// A `Send` handle the UI worker uses to toggle Wi-Fi. It owns nothing tied to
/// the frame loop: only a config path on device or a shared mock cell on the
/// desktop. No shell scripts and no borrowed `Hal` cross the thread boundary.
#[derive(Debug, Clone)]
pub struct WifiControl(WifiControlInner);

#[derive(Debug, Clone)]
enum WifiControlInner {
    #[cfg(feature = "device")]
    Device {
        config: PathBuf,
    },
    Mock {
        wifi: Arc<Mutex<Option<bool>>>,
    },
}

impl WifiControl {
    #[cfg(feature = "device")]
    pub(crate) fn device(config: PathBuf) -> Self {
        Self(WifiControlInner::Device { config })
    }

    pub(crate) fn mock(wifi: Arc<Mutex<Option<bool>>>) -> Self {
        Self(WifiControlInner::Mock { wifi })
    }

    /// Apply the requested state. Blocking calls live here, in the worker.
    pub fn apply(&self, on: bool) -> Result<(), HalError> {
        match &self.0 {
            #[cfg(feature = "device")]
            WifiControlInner::Device { config } => linux::apply_wifi(on, config),
            WifiControlInner::Mock { wifi } => {
                let mut guard = wifi
                    .lock()
                    .map_err(|_| HalError::Device("mock Wi-Fi lock poisoned".into()))?;
                *guard = Some(on);
                Ok(())
            }
        }
    }
}

/// Small, synchronous hardware abstraction. Refreshed at most once per second.
pub trait Hal {
    fn snapshot(&mut self) -> PlatformSnapshot;
    /// Handle for asynchronous Wi-Fi toggles in the UI worker thread.
    fn wifi_control(&self) -> WifiControl;
    fn set_brightness(&mut self, level: u8) -> Result<(), HalError>;
    fn set_volume(&mut self, level: u8) -> Result<(), HalError>;
    fn set_wifi(&mut self, on: bool) -> Result<(), HalError>;
    fn set_bluetooth(&mut self, on: bool) -> Result<(), HalError>;
    /// Apply an IANA zone without changing the wall clock (used at startup).
    fn set_timezone(&mut self, zone: Timezone) -> Result<(), HalError>;
    fn set_clock(&mut self, clock: ClockSettings) -> Result<(), HalError>;
    /// Enable/disable network time sync. Implementations must not block
    /// the caller on network I/O (the Linux HAL spawns its own thread).
    fn set_network_time(&mut self, on: bool) -> Result<(), HalError>;
}

#[derive(Debug, thiserror::Error)]
pub enum HalError {
    #[error("unsupported operation: {0}")]
    Unsupported(&'static str),
    #[error("cannot access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("device call failed: {0}")]
    Device(String),
}
