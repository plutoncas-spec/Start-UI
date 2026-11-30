pub mod console;
pub mod evdev;
pub mod fbdev;

pub use console::Console;
pub use evdev::{EvdevInput, HardwareCaps};
pub use fbdev::FbdevPresenter;

/// The request argument of `libc::ioctl` is `c_ulong` on glibc but `c_int` on
/// musl (and Android). Deriving every ioctl constant from `libc::Ioctl` keeps
/// both targets source-compatible without a target-specific `cfg`.
pub(crate) type IoctlRequest = libc::Ioctl;
