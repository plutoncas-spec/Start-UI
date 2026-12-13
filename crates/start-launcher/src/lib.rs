//! ROM discovery and emulator process launching.
//!
//! The default contract is self-contained: `Roms/<Name (TAG)>/file.ext`,
//! a `[cores]` tag mapping and the in-process native `start-player` frontend.
//! Pak launching remains available for compatible SD cards, but is not required.

pub mod demo;
pub mod names;
pub mod plan;
pub mod process;
pub mod scan;

pub use plan::{resolve, LaunchError, LaunchPlan};
pub use scan::{rescan_system_dirs, scan, RomTreeChanges, RomTreeSignature, ScanOptions};
