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
    bluez, netlink, network_synced_utc, rfkill, set_system_volume, system_volume, wpa_ctrl, Hal,
    HalError, MockHal, WifiControl,
};

#[cfg(feature = "device")]
pub use hal::linux::read_rtc1_utc;
#[cfg(feature = "device")]
pub use hal::{apply_brightness_now, LinuxHal};
/// Sin feature `device` no hay `/dev/rtc1` accesible: sin testigo.
#[cfg(not(feature = "device"))]
pub fn read_rtc1_utc() -> Option<u64> {
    None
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
