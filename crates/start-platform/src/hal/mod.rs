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

use start_core::{ClockSettings, PlatformSnapshot, Timezone};

pub use mock::MockHal;

pub use audio_ctl::{set_system_volume, system_volume};

#[cfg(feature = "device")]
pub use linux::LinuxHal;

/// Small, synchronous hardware abstraction. Refreshed at most once per second.
pub trait Hal {
    fn snapshot(&mut self) -> PlatformSnapshot;
    fn set_brightness(&mut self, level: u8) -> Result<(), HalError>;
    fn set_volume(&mut self, level: u8) -> Result<(), HalError>;
    fn set_wifi(&mut self, on: bool) -> Result<(), HalError>;
    fn set_bluetooth(&mut self, on: bool) -> Result<(), HalError>;
    /// Apply an IANA zone without changing the wall clock (used at startup).
    fn set_timezone(&mut self, zone: Timezone) -> Result<(), HalError>;
    fn set_clock(&mut self, clock: ClockSettings) -> Result<(), HalError>;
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
