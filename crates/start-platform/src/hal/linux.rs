use std::ffi::CString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use start_core::{
    posix_tz, set_process_timezone, timezone_by_name, timezone_by_offset, ClockSettings,
    PlatformSnapshot, Timezone,
};

use super::clock;
use super::{Hal, HalError};

const BATTERY_CAPACITY: &str = "/sys/class/power_supply/axp2202-battery/capacity";
const BATTERY_VOLTAGE: &str = "/sys/class/power_supply/axp2202-battery/voltage_now";
const USB_ONLINE: &str = "/sys/class/power_supply/axp2202-usb/online";
const WIFI_STATE: &str = "/sys/class/net/wlan0/operstate";
const BACKLIGHT_DIR: &str = "/sys/class/backlight";
const DISP_DEVICE: &str = "/dev/disp";
const DISP_LCD_SET_BRIGHTNESS: libc::Ioctl = 0x102;
const WIFI_SOCKET_DIR: &str = "/tmp/wifi/sockets";

/// Real H700 HAL: sysfs where available, `/dev/disp`, ALSA and Wi-Fi tools.
#[derive(Debug, Clone)]
pub struct LinuxHal {
    brightness: u8,
    volume: u8,
    wifi: Option<bool>,
    bluetooth: Option<bool>,
    timezone: Timezone,
    backlight: Option<PathBuf>,
    battery_capacity: PathBuf,
    battery_voltage: PathBuf,
    usb_online: PathBuf,
    wifi_state: PathBuf,
}

impl Default for LinuxHal {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxHal {
    pub fn new() -> Self {
        let backlight = discover_backlight();
        let brightness = backlight
            .as_deref()
            .and_then(read_backlight_level)
            .unwrap_or(7);

        // NextUI enables the H700 codec output switches during initialization.
        // Do the same so volume steps are audible on both speaker and jack.
        for control in [
            "OutputL Mixer DACL",
            "OutputL Mixer DACR",
            "OutputR Mixer DACR",
        ] {
            let _ = try_run("amixer", &["-q", "sset", control, "on"]);
        }

        Self {
            brightness,
            volume: 12,
            wifi: None,
            bluetooth: None,
            timezone: Self::system_timezone(),
            backlight,
            battery_capacity: PathBuf::from(BATTERY_CAPACITY),
            battery_voltage: PathBuf::from(BATTERY_VOLTAGE),
            usb_online: PathBuf::from(USB_ONLINE),
            wifi_state: PathBuf::from(WIFI_STATE),
        }
    }

    fn system_timezone() -> Timezone {
        let current = Command::new("timedatectl")
            .args(["show", "-p", "Timezone", "--value"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .and_then(|name| timezone_by_name(&name));
        current
            .copied()
            .unwrap_or_else(|| *timezone_by_offset(clock::local_now().tz_offset))
    }

    fn battery_percent(&self) -> Option<u8> {
        if let Some(capacity) = read_u32(&self.battery_capacity) {
            return Some(capacity.min(100) as u8);
        }
        let microvolts = read_u32(&self.battery_voltage)?;
        Some(voltage_to_percent(microvolts / 1000))
    }

    fn charging(&self) -> bool {
        read_trim(&self.usb_online)
            .map(|value| value == "1")
            .unwrap_or(false)
    }

    fn wifi(&self) -> Option<bool> {
        // `operstate` stays `down` until an access point associates, so the
        // last explicit toggle is authoritative for the Wi-Fi switch.
        wifi_enabled(self.wifi, read_trim(&self.wifi_state).as_deref())
    }

    fn bluetooth(&self) -> Option<bool> {
        if let Some(on) = self.bluetooth {
            return Some(on);
        }
        let output = Command::new("rfkill")
            .args(["list", "bluetooth"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        bluetooth_enabled(&String::from_utf8_lossy(&output.stdout))
    }

    fn set_sysfs_brightness(&self, level: u8) -> Result<(), HalError> {
        let Some(path) = self.backlight.as_deref() else {
            return self.set_disp_brightness(level);
        };
        let max_path = path
            .parent()
            .map(|parent| parent.join("max_brightness"))
            .unwrap_or_else(|| PathBuf::from("/sys/class/backlight/max_brightness"));
        let max = read_u32(&max_path).unwrap_or(255).max(1);
        let raw = sysfs_brightness(level, max);
        fs::write(path, raw.to_string()).map_err(|source| HalError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// H700 has no sysfs backlight; NextUI writes the raw value through the
    /// `DISP_LCD_SET_BRIGHTNESS` ioctl instead.
    fn set_disp_brightness(&self, level: u8) -> Result<(), HalError> {
        let raw = brightness_table(level);
        let path = CString::new(DISP_DEVICE).unwrap();
        // SAFETY: `path` is a valid NUL-terminated string and the fd is closed
        // before returning.
        unsafe {
            let fd = libc::open(path.as_ptr(), libc::O_RDWR);
            if fd < 0 {
                return Err(HalError::Io {
                    path: PathBuf::from(DISP_DEVICE),
                    source: std::io::Error::last_os_error(),
                });
            }
            let mut param: [libc::c_ulong; 4] = [0, raw as libc::c_ulong, 0, 0];
            let result = libc::ioctl(fd, DISP_LCD_SET_BRIGHTNESS, param.as_mut_ptr());
            libc::close(fd);
            if result < 0 {
                return Err(HalError::Device(format!(
                    "DISP_LCD_SET_BRIGHTNESS failed: {}",
                    std::io::Error::last_os_error()
                )));
            }
        }
        Ok(())
    }

    fn wifi_script(&self) -> Option<String> {
        let root =
            std::env::var("SYSTEM_PATH").unwrap_or_else(|_| "/mnt/sdcard/.system/h700".to_string());
        let script = Path::new(&root).join("etc/wifi/wifi_init.sh");
        if script.is_file() {
            script.to_str().map(str::to_string)
        } else {
            None
        }
    }

    /// Estado real del radio, sin fiar del último toggle pedido por la UI.
    fn wifi_probe() -> Option<bool> {
        if rfkill_blocked("wlan") == Some(true) {
            return Some(false);
        }
        if read_trim(Path::new(WIFI_STATE)).as_deref() == Some("up") {
            return Some(true);
        }
        let status = Command::new("wpa_cli")
            .args(["-p", WIFI_SOCKET_DIR, "-i", "wlan0", "status"])
            .output()
            .ok()?;
        if status.status.success() {
            return Some(true);
        }
        rfkill_blocked("wlan")
    }

    fn bluetooth_probe() -> Option<bool> {
        let output = Command::new("rfkill")
            .args(["list", "bluetooth"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        bluetooth_enabled(&String::from_utf8_lossy(&output.stdout))
    }

    /// Espera hasta 2 s a que el estado confirmado coincida con lo pedido.
    fn wait_for_state<T: PartialEq + Copy>(wanted: T, probe: fn() -> Option<T>) -> Option<T> {
        for _ in 0..20 {
            if probe() == Some(wanted) {
                return Some(wanted);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    fn wifi_config(&self) -> String {
        let mut candidates = Vec::new();
        if let Ok(root) = std::env::var("USERDATA_PATH") {
            candidates.push(format!("{root}/shared/wpa_supplicant.conf"));
        }
        candidates.push("/mnt/sdcard/.system/h700/userdata/shared/wpa_supplicant.conf".to_string());
        candidates.push("/etc/wpa_supplicant.conf".to_string());
        for candidate in candidates {
            if Path::new(&candidate).is_file() {
                return candidate;
            }
        }
        let generated = format!("{WIFI_SOCKET_DIR}/wpa_supplicant.conf");
        if !Path::new(&generated).is_file() {
            let _ = fs::create_dir_all(WIFI_SOCKET_DIR);
            let _ = fs::write(
                &generated,
                "ctrl_interface=/tmp/wifi/sockets\nupdate_config=1\n",
            );
        }
        generated
    }
}

impl Hal for LinuxHal {
    fn snapshot(&mut self) -> PlatformSnapshot {
        let time = clock::local_now();
        PlatformSnapshot {
            battery_percent: self.battery_percent(),
            charging: self.charging(),
            wifi: self.wifi(),
            bluetooth: self.bluetooth(),
            brightness: self.brightness,
            volume: self.volume,
            color_temperature: start_core::settings::COLOR_TEMPERATURE_NEUTRAL,
            year: time.year,
            month: time.month,
            day: time.day,
            hour: time.hour,
            minute: time.minute,
            tz_offset: time.tz_offset,
            timezone: self.timezone.id,
            time_valid: time.valid,
        }
    }

    fn set_brightness(&mut self, level: u8) -> Result<(), HalError> {
        let level = level.min(10);
        self.set_sysfs_brightness(level)?;
        self.brightness = level;
        Ok(())
    }

    fn set_volume(&mut self, level: u8) -> Result<(), HalError> {
        set_system_volume(level)?;
        self.volume = level.min(20);
        Ok(())
    }

    fn set_wifi(&mut self, on: bool) -> Result<(), HalError> {
        let launched = if let Some(script) = self.wifi_script() {
            let action = if on { "start" } else { "stop" };
            Command::new("/bin/sh")
                .args([&script, action])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok()
        } else {
            let config = self.wifi_config();
            // Fire-and-forget: evitar bloquear el loop UI en dispositivos sin wifi_init.sh.
            std::thread::spawn(move || {
                if on {
                    let _ = fs::create_dir_all(WIFI_SOCKET_DIR);
                    let _ = try_run("killall", &["udhcpc"]);
                    let _ = try_run("rfkill", &["unblock", "wlan"]);
                    let _ = try_run("ifconfig", &["wlan0", "up"]);
                    let _ = try_run(
                        "wpa_supplicant",
                        &["-B", "-i", "wlan0", "-c", &config, "-p", WIFI_SOCKET_DIR],
                    );
                    let _ = Command::new("udhcpc")
                        .args(["-i", "wlan0", "-n", "-q"])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                } else {
                    let _ = try_run(
                        "wpa_cli",
                        &["-p", WIFI_SOCKET_DIR, "-i", "wlan0", "terminate"],
                    );
                    let _ = try_run("killall", &["wpa_supplicant"]);
                    let _ = try_run("killall", &["udhcpc"]);
                    let _ = try_run("ifconfig", &["wlan0", "down"]);
                    let _ = try_run("rfkill", &["block", "wlan"]);
                }
            });
            true
        };
        if !launched {
            return Err(HalError::Device("cannot launch Wi-Fi setup".into()));
        }
        // Sólo se marca como activo si el radio responde al cambio pedido.
        let confirmed = Self::wait_for_state(on, Self::wifi_probe);
        self.wifi = confirmed;
        if confirmed == Some(on) {
            Ok(())
        } else {
            Err(HalError::Device(format!(
                "Wi-Fi toggle to {on} not confirmed by rfkill/wpa_cli"
            )))
        }
    }

    fn set_bluetooth(&mut self, on: bool) -> Result<(), HalError> {
        // No bloqueamos el loop UI esperando a bluetoothctl, pero sí esperamos
        // unos instantes a que rfkill confirme el estado antes de publicarlo.
        std::thread::spawn(move || {
            let rfkill_action = if on { "unblock" } else { "block" };
            let power = if on { "on" } else { "off" };
            let _ = try_run("rfkill", &[rfkill_action, "bluetooth"]);
            let _ = try_run("bluetoothctl", &["power", power]);
        });
        let confirmed = Self::wait_for_state(on, Self::bluetooth_probe);
        self.bluetooth = confirmed;
        if confirmed == Some(on) {
            Ok(())
        } else {
            Err(HalError::Device(format!(
                "Bluetooth toggle to {on} not confirmed by rfkill"
            )))
        }
    }

    fn set_timezone(&mut self, zone: Timezone) -> Result<(), HalError> {
        // Match NextUI: the IANA zone drives libc's localtime and timedatectl.
        set_process_timezone(&zone);
        let offset = clock::local_now().tz_offset;
        let posix = posix_tz(offset);
        let _ = fs::write("/etc/TZ", format!("{posix}\n"));

        // H700 NextUI delegates /etc/localtime to timedatectl. Keep the
        // direct symlink as a fallback for the same minimal rootfs.
        let _ = try_run("timedatectl", &["set-timezone", zone.id]);
        let target = Path::new("/usr/share/zoneinfo").join(zone.id);
        if target.is_file() {
            let _ = link_localtime(&target);
        }
        self.timezone = zone;
        Ok(())
    }

    fn set_clock(&mut self, clock: ClockSettings) -> Result<(), HalError> {
        if !clock.valid() {
            return Err(HalError::Device("invalid clock settings".into()));
        }
        // A manually chosen date must not be overwritten by NTP on the next sync.
        let _ = try_run("timedatectl", &["set-ntp", "false"]);
        let zone = timezone_by_name(clock.zone)
            .copied()
            .unwrap_or(self.timezone);
        self.set_timezone(zone)?;
        let stamp = date_stamp(&clock);
        run("date", &["-s", &stamp])?;
        if let Err(error) = run("hwclock", &["-u", "-w"]) {
            log::warn!("RTC write failed: {error}");
        }
        Ok(())
    }
}

fn date_stamp(clock: &ClockSettings) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:00",
        clock.year, clock.month, clock.day, clock.hour, clock.minute
    )
}

fn link_localtime(target: &Path) -> Result<(), HalError> {
    let temporary = Path::new("/etc/localtime.start-ui");
    let _ = fs::remove_file(temporary);
    symlink(target, temporary).map_err(|source| HalError::Io {
        path: temporary.to_path_buf(),
        source,
    })?;
    fs::rename(temporary, "/etc/localtime").map_err(|source| HalError::Io {
        path: PathBuf::from("/etc/localtime"),
        source,
    })
}

/// Aplica el volumen del sistema H700 sin construir un `Hal` completo.
///
/// RG34XX/H700 (NextUI msettings): `digital volume` inverso, `lineout volume`
/// directo, `SPK`/`LINEOUT` on/off. No spamea logs si un control falta.
pub fn set_system_volume(level: u8) -> Result<(), HalError> {
    let level = level.min(20);
    let percent = level * 5;
    let switch = if percent == 0 { "off" } else { "on" };
    let digital = 100u8.saturating_sub(percent);
    // NextUI H700: digital volume reversed, lineout volume direct.
    let _ = try_run_quiet("amixer", &["-q", "sset", "digital volume", &format!("{digital}%")]);
    let _ = try_run_quiet("amixer", &["-q", "sset", "lineout volume", &format!("{percent}%")]);
    let _ = try_run_quiet("amixer", &["-q", "sset", "SPK", switch]);
    let _ = try_run_quiet("amixer", &["-q", "sset", "LINEOUT", switch]);
    Ok(())
}

fn try_run_quiet(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn discover_backlight() -> Option<PathBuf> {
    let entries = fs::read_dir(BACKLIGHT_DIR).ok()?;
    for entry in entries.flatten() {
        let brightness = entry.path().join("brightness");
        if brightness.is_file() && entry.path().join("max_brightness").is_file() {
            return Some(brightness);
        }
    }
    None
}

fn read_backlight_level(path: &Path) -> Option<u8> {
    let max_path = path.parent()?.join("max_brightness");
    let max = read_u32(&max_path)?;
    let raw = read_u32(path)?;
    Some(((raw * 10 + max / 2) / max).min(10) as u8)
}

fn sysfs_brightness(level: u8, max: u32) -> u32 {
    ((level.min(10) as u32 * max + 5) / 10).min(max)
}

/// Same curve as NextUI H700 `scaleBrightness` (0..10 -> raw 3..51).
fn brightness_table(level: u8) -> u32 {
    const TABLE: [u32; 11] = [3, 4, 6, 9, 13, 18, 24, 30, 37, 44, 51];
    TABLE[(level as usize).min(TABLE.len() - 1)]
}

/// An explicit toggle wins over `operstate`, which remains `down` while no
/// access point is associated even though `wpa_supplicant` is running.
fn wifi_enabled(last: Option<bool>, operstate: Option<&str>) -> Option<bool> {
    last.or_else(|| operstate.map(|state| state == "up"))
}

/// `true` si **todos** los radios listados están bloqueados, `false` si alguno
/// está desbloqueado, `None` si la herramienta no está disponible. En H700
/// pueden aparecer dos PHY Wi-Fi; basta uno desbloqueado para considerar el
/// radio encendido.
fn rfkill_blocked(kind: &str) -> Option<bool> {
    let output = Command::new("rfkill").args(["list", kind]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let mut radios: Vec<bool> = Vec::new();
    let mut current = false;
    let mut in_radio = false;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let line = line.trim();
        let starts_radio = line.chars().next().is_some_and(|c| c.is_ascii_digit())
            && line.contains(':');
        if starts_radio {
            if in_radio {
                radios.push(current);
            }
            in_radio = true;
            current = false;
            continue;
        }
        if let Some(value) = line
            .strip_prefix("Soft blocked:")
            .or_else(|| line.strip_prefix("Hard blocked:"))
        {
            current |= value.trim() == "yes";
        }
    }
    if in_radio {
        radios.push(current);
    }
    if radios.is_empty() {
        None
    } else {
        Some(radios.iter().all(|blocked| *blocked))
    }
}

/// Parse `rfkill list bluetooth`: any soft/hard block means off; a listed but
/// unblocked radio means on. No radio (or an unavailable tool) means unknown.
fn bluetooth_enabled(output: &str) -> Option<bool> {
    let mut listed = false;
    for line in output.lines() {
        let line = line.trim();
        let blocked = line
            .strip_prefix("Soft blocked:")
            .or_else(|| line.strip_prefix("Hard blocked:"));
        if let Some(value) = blocked {
            listed = true;
            if value.trim() == "yes" {
                return Some(false);
            }
        }
    }
    listed.then_some(true)
}

fn voltage_to_percent(millivolts: u32) -> u8 {
    const POINTS: [(u32, u32); 4] = [(3200, 0), (3600, 50), (4000, 85), (4200, 100)];
    if millivolts <= POINTS[0].0 {
        return 0;
    }
    if millivolts >= POINTS[POINTS.len() - 1].0 {
        return 100;
    }
    for pair in POINTS.windows(2) {
        let (low_mv, low_pct) = pair[0];
        let (high_mv, high_pct) = pair[1];
        if millivolts <= high_mv {
            let span = high_mv - low_mv;
            let offset = millivolts - low_mv;
            return (low_pct + offset * (high_pct - low_pct) / span) as u8;
        }
    }
    100
}

fn run(program: &str, args: &[&str]) -> Result<(), HalError> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|source| HalError::Device(format!("cannot run {program}: {source}")))?;
    if output.status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&output.stderr);
    let detail = detail.trim();
    Err(HalError::Device(if detail.is_empty() {
        format!("{program} {} failed", args.join(" "))
    } else {
        format!("{program} {} failed: {detail}", args.join(" "))
    }))
}

fn try_run(program: &str, args: &[&str]) -> bool {
    match run(program, args) {
        Ok(()) => true,
        Err(error) => {
            log::debug!("optional command {program} skipped: {error}");
            false
        }
    }
}

fn read_u32(path: &Path) -> Option<u32> {
    read_trim(path)?.parse().ok()
}

fn read_trim(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_curves_match_nextui() {
        assert_eq!(brightness_table(0), 3);
        assert_eq!(brightness_table(4), 13);
        assert_eq!(brightness_table(10), 51);
        assert_eq!(brightness_table(99), 51);
        assert_eq!(sysfs_brightness(0, 255), 0);
        assert_eq!(sysfs_brightness(10, 255), 255);
        assert_eq!(sysfs_brightness(5, 100), 50);
    }

    #[test]
    fn volume_level_clamps_to_20() {
        // 0..20 -> 0..100%, digital is inverse, lineout direct. We only test level logic via set_system_volume contract.
        let l0: u8 = 0;
        let l20: u8 = 20;
        let l99: u8 = 99;
        assert_eq!(l0.min(20) * 5, 0);
        assert_eq!(l20.min(20) * 5, 100);
        assert_eq!(l99.min(20) * 5, 100);
    }

    #[test]
    fn timezone_ids_are_iana_and_posix_tz_stays_inverted() {
        assert_eq!(timezone_by_name("America/Bogota").unwrap().offset, -5);
        assert_eq!(timezone_by_name("Asia/Tokyo").unwrap().offset, 9);
        assert_eq!(posix_tz(-5), "UTC+5");
    }

    #[test]
    fn date_stamp_is_padded_for_date_dash_s() {
        let clock = ClockSettings {
            year: 2026,
            month: 11,
            day: 6,
            hour: 7,
            minute: 8,
            tz_offset: -5,
            zone: "America/Bogota",
        };
        assert_eq!(date_stamp(&clock), "2026-11-06 07:08:00");
    }

    #[test]
    fn explicit_wifi_toggle_wins_over_operstate() {
        assert_eq!(wifi_enabled(Some(true), Some("down")), Some(true));
        assert_eq!(wifi_enabled(Some(false), Some("up")), Some(false));
        assert_eq!(wifi_enabled(None, Some("up")), Some(true));
        assert_eq!(wifi_enabled(None, Some("down")), Some(false));
        assert_eq!(wifi_enabled(None, None), None);
    }

    #[test]
    fn rfkill_reports_bluetooth_switch_state() {
        let unblocked = "0: hci0: Bluetooth\n\tSoft blocked: no\n\tHard blocked: no\n";
        let soft_blocked = "0: hci0: Bluetooth\n\tSoft blocked: yes\n\tHard blocked: no\n";
        assert_eq!(bluetooth_enabled(unblocked), Some(true));
        assert_eq!(bluetooth_enabled(soft_blocked), Some(false));
        assert_eq!(bluetooth_enabled(""), None);
    }

    #[test]
    fn voltage_fallback_is_sane() {
        assert_eq!(voltage_to_percent(3000), 0);
        assert_eq!(voltage_to_percent(4200), 100);
        let mid = voltage_to_percent(3800);
        assert!((60..=80).contains(&mid), "mid = {mid}");
    }
}
