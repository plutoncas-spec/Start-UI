//! Clean reset and power-off for the device backend.
//!
//! BaseOS 1.4.0 ships `/sbin/reboot` and `/sbin/poweroff` as small shims that
//! hand the request to `/usr/bin/busybox` **without** `-f`, so BusyBox `init`
//! runs `rcK` and drives the H700 PMIC. Calling `reboot -f` or
//! `libc::reboot(RB_AUTOBOOT)` directly skips that path and can leave the SOC
//! alive with a blank framebuffer, so the forced syscall is only a last
//! resort when the standard binary is absent or fails.

use std::io;
use std::path::Path;
use std::process::Command;

#[cfg(feature = "device")]
use std::ffi::CString;
#[cfg(feature = "device")]
use std::fs;
#[cfg(feature = "device")]
use std::path::PathBuf;
#[cfg(feature = "device")]
use std::time::Instant;

#[cfg(feature = "device")]
use start_core::UserSettings;

#[cfg(feature = "device")]
use crate::hal::{Hal, LinuxHal};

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

/// Alarma RTC del kernel para despertar de Sleep (`/sys/class/rtc/rtc0/wakealarm`).
pub const WAKEALARM_PATH: &str = "/sys/class/rtc/rtc0/wakealarm";
pub const RTC_SINCE_EPOCH_PATH: &str = "/sys/class/rtc/rtc0/since_epoch";
/// Margen al comparar el despertar contra la alarma programada: despertar
/// dentro de los 3 s previos al plazo cuenta como vencimiento.
pub const AUTO_POWER_OFF_MARGIN_SECS: i64 = 3;

/// Epoch al que debe sonar la alarma de Auto Power Off.
pub fn auto_power_deadline(now_secs: i64, mins: u16) -> i64 {
    now_secs + i64::from(mins) * 60
}

/// ¿El despertar fue por vencimiento del Auto Power Off (con margen ±3 s)
/// y no una pulsación manual anterior al plazo?
pub fn auto_power_off_expired(alarm_secs: i64, now_secs: i64) -> bool {
    now_secs >= alarm_secs.saturating_sub(AUTO_POWER_OFF_MARGIN_SECS)
}

pub fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Segundos desde epoch según el RTC del kernel, si está expuesto.
pub fn rtc_since_epoch() -> Option<i64> {
    std::fs::read_to_string(RTC_SINCE_EPOCH_PATH)
        .ok()
        .and_then(|text| text.trim().parse().ok())
}

/// Programa el despertar por Auto Power Off: devuelve el epoch de la
/// alarma (para comparar al reanudar) o `None` si está en Off. En device
/// escribe el RTC (`"0"` primero para limpiar alarmas previas); en
/// escritorio solo calcula, sin tocar hardware.
#[cfg(feature = "device")]
pub fn program_auto_power_off(mins: u16) -> Option<i64> {
    if mins == 0 {
        cancel_wakealarm();
        return None;
    }
    let now = rtc_since_epoch().unwrap_or_else(now_epoch);
    let alarm = auto_power_deadline(now, mins);
    let _ = fs::write(WAKEALARM_PATH, "0");
    if let Err(error) = fs::write(WAKEALARM_PATH, alarm.to_string()) {
        log::warn!("cannot program RTC wakealarm: {error}");
    }
    Some(alarm)
}

#[cfg(not(feature = "device"))]
pub fn program_auto_power_off(mins: u16) -> Option<i64> {
    if mins == 0 {
        None
    } else {
        Some(auto_power_deadline(now_epoch(), mins))
    }
}

/// Cancela cualquier alarma RTC pendiente (despertar manual antes de tiempo).
#[cfg(feature = "device")]
pub fn cancel_wakealarm() {
    let _ = fs::write(WAKEALARM_PATH, "0");
}

#[cfg(not(feature = "device"))]
pub fn cancel_wakealarm() {}

/// Kernel entry point used for suspend (`echo mem > /sys/power/state`).
pub const SUSPEND_STATE_PATH: &str = "/sys/power/state";
pub const SUSPEND_STATE: &str = "mem";

/// H700 hardware nodes mirrored from the stock suspend path. Every write is
/// optional: a missing node (desktop preview, non-RGB board, non-SP kernel)
/// must never make the UI panic.
pub const FB_BLANK_PATH: &str = "/sys/class/graphics/fb0/blank";
pub const WORK_LED_PATH: &str = "/sys/class/power_supply/axp2202-battery/work_led";
pub const MCU_PWR_PATH: &str = "/sys/class/power_supply/axp2202-battery/mcu_pwr";
pub const OS_SLEEP_PATH: &str = "/sys/class/power_supply/axp2202-battery/os_sleep";

#[cfg(feature = "device")]
const DISP_DEVICE: &str = "/dev/disp";
#[cfg(feature = "device")]
const DISP_LCD_SET_BRIGHTNESS: libc::Ioctl = 0x102;
#[cfg(feature = "device")]
const SUSPEND_RETRIES: u8 = 5;
#[cfg(feature = "device")]
const SUSPEND_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
#[cfg(feature = "device")]
const SUSPEND_FALSE_NEGATIVE: std::time::Duration = std::time::Duration::from_secs(5);

/// Suspend to RAM and restore the H700 display/LED/radio state before returning.
///
/// On the device build this is a native implementation: no external suspend
/// script is invoked. The RAII guard restores hardware even if a write fails
/// or the kernel reports a false-negative wake. The desktop build keeps the
/// same signature but performs no hardware access.
#[cfg(feature = "device")]
pub fn suspend(brightness: u8) -> io::Result<()> {
    // Armed before the first write so an error during preparation still
    // restores blank, LEDs, brightness and radios.
    let _restore = SuspendGuard::new(brightness);

    set_raw_brightness(0);
    write_optional(FB_BLANK_PATH, "1");
    write_optional(WORK_LED_PATH, "0");
    write_optional(MCU_PWR_PATH, "0");
    // Super Standby. Non-SP kernels do not expose the attribute and already
    // suspend the USB controller fully, so this write is best-effort.
    write_optional(OS_SLEEP_PATH, "16");

    sync_storage();
    write_suspend_state()?;

    log::info!("H700 suspend: awake, restoring display and radios");
    Ok(())
}

#[cfg(not(feature = "device"))]
pub fn suspend(brightness: u8) -> io::Result<()> {
    log::warn!(
        "system::suspend is a desktop no-op (brightness={brightness}); no hardware was touched"
    );
    Ok(())
}

#[cfg(feature = "device")]
struct SuspendGuard {
    brightness: u8,
    armed: bool,
}

#[cfg(feature = "device")]
impl SuspendGuard {
    fn new(brightness: u8) -> Self {
        Self {
            brightness,
            armed: true,
        }
    }
}

#[cfg(feature = "device")]
impl Drop for SuspendGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;

        write_optional(MCU_PWR_PATH, "1");
        write_optional(WORK_LED_PATH, "1");
        write_optional(FB_BLANK_PATH, "0");

        if let Err(error) = restore_brightness(self.brightness) {
            log::warn!("cannot restore brightness after suspend: {error}");
        }
        restore_radios();
    }
}

#[cfg(feature = "device")]
fn write_optional(path: &str, value: &str) {
    match fs::write(path, value.as_bytes()) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            log::debug!("suspend: {path} is absent, skipping");
        }
        Err(error) => log::warn!("suspend: cannot write {value} to {path}: {error}"),
    }
}

#[cfg(feature = "device")]
fn set_raw_brightness(raw: u32) {
    let Ok(path) = CString::new(DISP_DEVICE) else {
        return;
    };
    // SAFETY: `path` is NUL-terminated and the fd is always closed below.
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
        if fd < 0 {
            log::debug!("suspend: {DISP_DEVICE} is absent, skipping raw brightness off");
            return;
        }
        let mut param: [libc::c_ulong; 4] = [0, raw as libc::c_ulong, 0, 0];
        let result = libc::ioctl(fd, DISP_LCD_SET_BRIGHTNESS, param.as_mut_ptr());
        libc::close(fd);
        if result < 0 {
            log::warn!(
                "suspend: DISP_LCD_SET_BRIGHTNESS failed: {}",
                io::Error::last_os_error()
            );
        }
    }
}

#[cfg(feature = "device")]
fn restore_brightness(level: u8) -> io::Result<()> {
    let mut hal = LinuxHal::new();
    hal.set_brightness(level)
        .map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(feature = "device")]
fn userdata_dir() -> PathBuf {
    std::env::var_os("USERDATA_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/.system/h700/userdata"))
}

#[cfg(feature = "device")]
fn restore_radios() {
    let Some(settings) = UserSettings::load(&userdata_dir()) else {
        log::debug!("suspend: no Start-UI settings found; radios left as the kernel restored them");
        return;
    };
    let mut hal = LinuxHal::new();
    // Both setters now delegate exclusively to the native controllers:
    // rfkill + netlink + wpa_ctrl for Wi-Fi, rfkill + D-Bus/BlueZ for
    // Bluetooth. No wifi_init.sh, wpa_cli, rfkill CLI or bluetoothctl is used.
    if let Err(error) = hal.set_wifi(settings.wifi) {
        log::warn!("cannot restore Wi-Fi after suspend: {error}");
    }
    if let Err(error) = hal.set_bluetooth(settings.bluetooth) {
        log::warn!("cannot restore Bluetooth after suspend: {error}");
    }
}

#[cfg(feature = "device")]
fn sync_storage() {
    // SAFETY: libc::sync is a synchronous flush with no arguments. Native
    // call only: no `sync` subprocess is spawned before suspend.
    unsafe {
        libc::sync();
    }
}

#[cfg(feature = "device")]
fn write_suspend_state() -> io::Result<()> {
    if let Ok(state) = fs::read_to_string(SUSPEND_STATE_PATH) {
        log::info!("H700 power states: {}", state.trim());
    }

    let mut last_error = None;
    for attempt in 1..=SUSPEND_RETRIES {
        let started = Instant::now();
        match fs::write(SUSPEND_STATE_PATH, SUSPEND_STATE.as_bytes()) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let elapsed = started.elapsed();
                let message = error.to_string();
                last_error = Some(error);
                // The kernel may sleep correctly but still report an error on
                // resume. Only a quick failure is worth retrying.
                if elapsed >= SUSPEND_FALSE_NEGATIVE {
                    log::warn!(
                        "suspend returned after {elapsed:?}; treating it as a false negative"
                    );
                    return Ok(());
                }
                log::warn!(
                    "suspend attempt {attempt}/{SUSPEND_RETRIES} failed after {elapsed:?}: {message}"
                );
                if attempt < SUSPEND_RETRIES {
                    std::thread::sleep(SUSPEND_RETRY_DELAY);
                }
            }
        }
    }

    Err(last_error.unwrap_or_else(|| io::Error::other("suspend state write failed")))
}

/// The only user-space entry points allowed: no `-f`, so `init` keeps control.
pub fn power_command(action: PowerAction) -> &'static str {
    match action {
        PowerAction::Reset => "/sbin/reboot",
        PowerAction::PowerOff => "/sbin/poweroff",
    }
}

/// Flush storage, then ask `init` to reboot or power off directly.
/// If the standard binary is absent or fails, falls back to the forced
/// `libc::reboot` syscall (after another `sync`) so the hardware action
/// still happens. Minimal `launch.sh` only execs the UI, so no `/tmp`
/// sentinel is involved.
pub fn perform(action: PowerAction) -> io::Result<()> {
    // Native flush: the old `sync` subprocess added a fork on every power action.
    #[cfg(unix)]
    unsafe {
        libc::sync();
    }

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
                log::warn!("{program} returned {status}; falling back to the forced reboot");
            }
            Err(error) => {
                log::warn!("cannot run {program}: {error}; falling back to the forced reboot");
            }
        }
    } else {
        log::warn!("{program} is missing; falling back to the forced reboot");
    }

    #[cfg(target_os = "linux")]
    {
        let how: libc::c_int = match action {
            PowerAction::Reset => libc::RB_AUTOBOOT as libc::c_int,
            PowerAction::PowerOff => libc::RB_POWER_OFF as libc::c_int,
        };
        // Último recurso: el reinicio/apagado forzado del kernel tras otro
        // `sync`. No depende de cerrar fds de video/audio desde el espacio
        // de usuario (los datos ya están volcados), y solo se alcanza si la
        // vía estándar vía `init` no estaba o falló.
        unsafe {
            libc::sync();
            libc::reboot(how);
        }
        Err(io::Error::last_os_error())
    }

    #[cfg(not(target_os = "linux"))]
    {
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
    fn power_actions_use_absolute_init_binaries_without_a_tmp_handoff() {
        // Minimal launch.sh execs the UI once; power actions must be direct.
        for action in [PowerAction::Reset, PowerAction::PowerOff] {
            let program = power_command(action);
            assert!(program.starts_with("/sbin/"));
            assert!(!program.contains(' '));
        }
    }

    #[test]
    fn auto_power_off_deadline_and_expiry_margin() {
        assert_eq!(auto_power_deadline(1_700_000_000, 5), 1_700_000_300);
        assert_eq!(auto_power_deadline(1_700_000_000, 0), 1_700_000_000);
        let alarm = 1_700_000_300;
        assert!(
            !auto_power_off_expired(alarm, alarm - 10),
            "manual antes de tiempo"
        );
        assert!(!auto_power_off_expired(alarm, alarm - 4));
        assert!(
            auto_power_off_expired(alarm, alarm - 3),
            "dentro del margen: vencido"
        );
        assert!(auto_power_off_expired(alarm, alarm));
        assert!(auto_power_off_expired(alarm, alarm + 600));
        assert_eq!(program_auto_power_off(0), None);
        let programmed = program_auto_power_off(2).expect("deadline calculado");
        assert!(programmed >= now_epoch() + 119 && programmed <= now_epoch() + 120);
    }

    #[test]
    fn suspend_uses_the_kernel_mem_state() {
        assert_eq!(SUSPEND_STATE_PATH, "/sys/power/state");
        assert_eq!(SUSPEND_STATE, "mem");
        assert_eq!(FB_BLANK_PATH, "/sys/class/graphics/fb0/blank");
        assert_eq!(
            WORK_LED_PATH,
            "/sys/class/power_supply/axp2202-battery/work_led"
        );
        assert_eq!(
            MCU_PWR_PATH,
            "/sys/class/power_supply/axp2202-battery/mcu_pwr"
        );
        assert_eq!(
            OS_SLEEP_PATH,
            "/sys/class/power_supply/axp2202-battery/os_sleep"
        );
    }
}
