//! Platform abstraction: HAL, presenters and input backends.
//!
//! The desktop feature is only compiled for the host; the device feature only
//! depends on `libc` and is safe to cross-compile to aarch64.

pub mod governor;
pub mod hal;
pub mod system;

#[cfg(feature = "desktop")]
pub mod desktop;

#[cfg(feature = "device")]
pub mod device;

#[cfg(not(any(feature = "desktop", feature = "device")))]
compile_error!("enable the `desktop` or `device` feature of start-platform");

pub use hal::{
    bluez, netlink, network_synced_utc, publish_network_synced_utc, rfkill, set_system_volume,
    system_volume, wpa_ctrl, Hal, HalError, MockHal, WifiControl,
};

/// Refresco nominal del panel de la RG34XX (`720×480`, H700): `59,155 Hz`.
/// Única fuente de verdad para la sincronización de núcleo (`Core Sync`):
/// el periodo derivado es `1_000_000 / 59.155 ≈ 16.905 µs`.
pub const PANEL_REFRESH_HZ: f64 = 59.155;

/// Periodo del panel en microsegundos, derivado de [`PANEL_REFRESH_HZ`].
pub const PANEL_PERIOD_US: f64 = 1_000_000.0 / PANEL_REFRESH_HZ;

#[cfg(feature = "device")]
pub use hal::linux::{apply_epoch_exact, read_rtc1_utc};
#[cfg(feature = "device")]
pub use hal::{apply_brightness_now, LinuxHal};
/// Sin feature `device` no hay `/dev/rtc1` accesible: sin testigo.
#[cfg(not(feature = "device"))]
pub fn read_rtc1_utc() -> Option<u64> {
    None
}

/// Sin feature `device` no hay reloj de sistema que aplicar en serio.
#[cfg(not(feature = "device"))]
pub fn apply_epoch_exact(_epoch_secs: i64) -> Result<(), HalError> {
    Err(HalError::Device(
        "apply_epoch_exact needs the device feature".into(),
    ))
}

/// Errors from a window, framebuffer or input backend.
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("presenter: {0}")]
    Presenter(String),
    #[error("framebuffer: {0}")]
    Framebuffer(String),
    #[error("input: {0}")]
    Input(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
