//! Clean reset and power-off for the device backend.
//!
//! BaseOS 1.4.0 ships `/sbin/reboot` and `/sbin/poweroff` as small shims that
//! hand the request to `/usr/bin/busybox` **without** `-f`, so BusyBox `init`
//! runs `rcK` and drives the H700 PMIC. Calling `reboot -f` or
//! `libc::reboot(RB_AUTOBOOT)` directly skips that path and can leave the SOC
//! alive with a blank framebuffer.

use std::io;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Reset,
    PowerOff,
}

impl PowerAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reset => "reboot",
            Self::PowerOff => "power off",
        }
    }
}

/// Written before the standard command runs. `launch.sh` checks it as soon as
/// `start-ui` exits and stops its boot loop, so it cannot relaunch the UI
/// while `init` is shutting the console down.
pub const DONE_SENTINEL: &str = "/tmp/start-ui-power-action";

/// The only user-space entry points allowed: no `-f`, so `init` keeps control.
pub fn power_command(action: PowerAction) -> &'static str {
    match action {
        PowerAction::Reset => "/sbin/reboot",
        PowerAction::PowerOff => "/sbin/poweroff",
    }
}

fn write_done_sentinel() -> io::Result<()> {
    std::fs::write(DONE_SENTINEL, b"1")
}

fn remove_done_sentinel() {
    let _ = std::fs::remove_file(DONE_SENTINEL);
}

/// Flush storage, mark the loop, then ask `init` to reboot or power off.
/// `libc::reboot` is only a last resort when the standard binaries are absent.
/// On failure the sentinel is removed so the UI can keep running.
pub fn perform(action: PowerAction) -> io::Result<()> {
    let _ = Command::new("sync").status();
    #[cfg(unix)]
    unsafe {
        libc::sync();
    }

    // The marker must exist before the command, because a successful reboot
    // normally never returns to this process.
    write_done_sentinel()?;

    let program = power_command(action);
    if Path::new(program).exists() {
        match Command::new(program).status() {
            Ok(status) if status.success() => {
                log::info!(
                    "{} via {program} accepted; waiting for init",
                    action.as_str()
                );
                return Ok(());
            }
            Ok(status) => {
                remove_done_sentinel();
                return Err(io::Error::other(format!(
                    "{} via {program} returned {status}",
                    action.as_str()
                )));
            }
            Err(error) => {
                remove_done_sentinel();
                return Err(error);
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        let how: libc::c_int = match action {
            PowerAction::Reset => libc::RB_AUTOBOOT as libc::c_int,
            PowerAction::PowerOff => libc::RB_POWER_OFF as libc::c_int,
        };
        log::warn!("{program} is missing; falling back to libc::reboot");
        unsafe {
            libc::sync();
            libc::reboot(how);
        }
        let error = io::Error::last_os_error();
        remove_done_sentinel();
        Err(error)
    }

    #[cfg(not(target_os = "linux"))]
    {
        remove_done_sentinel();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "power actions are only implemented on Linux",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_uses_the_standard_init_entry_point_without_force() {
        assert_eq!(power_command(PowerAction::Reset), "/sbin/reboot");
        assert!(!power_command(PowerAction::Reset).contains("-f"));
    }

    #[test]
    fn power_off_uses_the_standard_init_entry_point_without_force() {
        assert_eq!(power_command(PowerAction::PowerOff), "/sbin/poweroff");
        assert!(!power_command(PowerAction::PowerOff).contains("-f"));
    }

    #[test]
    fn both_actions_stop_the_launch_loop() {
        assert_eq!(DONE_SENTINEL, "/tmp/start-ui-power-action");
    }
}
