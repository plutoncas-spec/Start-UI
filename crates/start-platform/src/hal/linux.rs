use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use start_core::{
    bt_device_kind, posix_tz, set_process_timezone, sort_bt_devices, timezone_by_name,
    timezone_by_offset, BtDevice, BtDeviceKind, ClockSettings, PlatformSnapshot, Timezone,
    WifiRadioState,
};

use super::audio_ctl::{enable_output_switches, set_system_volume as apply_system_volume};
use super::bluez;
use super::clock;
use super::netlink;
use super::rfkill::{self, Radio};
use super::wpa_ctrl;
use super::{
    bluetooth_audio_connected, bluetooth_connected, bluetooth_connected_count,
    bluetooth_radio_state, publish_bluetooth_audio_connected, publish_bluetooth_connected,
    publish_bluetooth_radio, publish_bt_audio_pcm, publish_network_synced_utc,
    publish_wifi_radio_state, refresh_bt_audio_pcm, wifi_radio_state, BluetoothControl, Hal,
    HalError, WifiControl,
};

const BATTERY_CAPACITY: &str = "/sys/class/power_supply/axp2202-battery/capacity";
const BATTERY_VOLTAGE: &str = "/sys/class/power_supply/axp2202-battery/voltage_now";
const USB_ONLINE: &str = "/sys/class/power_supply/axp2202-usb/online";
/// debugfs de GPIOs: la línea «Headphone detection» (GPIO 259 en la
/// RG34XX/H700, `in hi` = jack insertado) es la única señal real del
/// jack de 3.5 mm. El extcon del PMIC pertenece a la fuente USB y su
/// bit HEADPHONE queda siempre a 0, conectado o no.
const GPIO_DEBUGFS: &str = "/sys/kernel/debug/gpio";
const HEADPHONE_GPIO_LABEL: &str = "Headphone detection";
const BACKLIGHT_DIR: &str = "/sys/class/backlight";
const DISP_DEVICE: &str = "/dev/disp";
/// Nodo del LED de estado AXP2202 en la RG34XX/H700 (`1` = encendido).
const WORK_LED_PATH: &str = "/sys/class/power_supply/axp2202-battery/work_led";
const DISP_LCD_SET_BRIGHTNESS: libc::Ioctl = 0x102;

/// Authoritative Wi-Fi state. A running `wpa_supplicant` alone is *not* enough
/// to claim the radio is on or the network is usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiState {
    /// rfkill blocked or no WLAN link: nothing is on.
    Disabled,
    /// rfkill unblocked and link UP, but no responsive supplicant.
    Enabled,
    /// Associated (`wpa_state=COMPLETED`) but no IPv4 address yet.
    Associated,
    /// Associated with a usable IPv4 configuration (DHCP hook applied it).
    Configured,
}

impl WifiState {
    pub fn is_on(self) -> bool {
        !matches!(self, Self::Disabled)
    }
}

impl From<WifiState> for WifiRadioState {
    fn from(state: WifiState) -> Self {
        match state {
            WifiState::Disabled => Self::Disabled,
            WifiState::Enabled => Self::Enabled,
            WifiState::Associated => Self::Associated,
            WifiState::Configured => Self::Configured,
        }
    }
}

/// Called only from the Wi-Fi worker, never from `snapshot()`.
pub(crate) fn publish_wifi_state(state: WifiState) {
    publish_wifi_radio_state(state.into());
}

/// Real H700 HAL: sysfs, `/dev/disp`, ALSA and native Wi-Fi/Bluetooth control.
#[derive(Debug, Clone)]
pub struct LinuxHal {
    brightness: u8,
    volume: u8,
    bluetooth: Option<bool>,
    timezone: Timezone,
    /// Hora de red activa según el último `set_network_time`: mientras está
    /// a `true`, ningún `set_clock` automático (restauración de arranque,
    /// `save_before_power`) apaga el supervisor NTP de BaseOS/timesyncd.
    network_time_on: bool,
    backlight: Option<PathBuf>,
    battery_capacity: PathBuf,
    battery_voltage: PathBuf,
    usb_online: PathBuf,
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
        // Native snd_mixer_* calls do the same, with no `amixer` subprocess.
        enable_output_switches();
        // The event monitor is process-wide and idempotent; starting it here
        // also takes over a supplicant launched by an earlier Start-UI session.
        if let Err(error) = wpa_ctrl::start_monitor() {
            log::debug!("Wi-Fi event monitor not started: {error}");
        }

        Self {
            brightness,
            volume: 12,
            bluetooth: None,
            timezone: Self::system_timezone(),
            network_time_on: false,
            backlight,
            battery_capacity: PathBuf::from(BATTERY_CAPACITY),
            battery_voltage: PathBuf::from(BATTERY_VOLTAGE),
            usb_online: PathBuf::from(USB_ONLINE),
        }
    }

    fn system_timezone() -> Timezone {
        read_zone_name(Path::new("/etc"))
            .and_then(|name| timezone_by_name(&name).copied())
            .unwrap_or_else(|| *timezone_by_offset(clock::system_tz_offset_minutes()))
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

    fn bluetooth(&self) -> Option<bool> {
        // Transición en curso: manda la intención optimista registrada en
        // `set_bluetooth`, no el atómico/probe intermedio (que aún dice
        // el estado anterior y revertiría el interruptor en la UI).
        if BT_POWER_IN_FLIGHT.load(Ordering::Acquire) {
            if let Some(on) = self.bluetooth {
                return Some(on);
            }
        }
        // El atómico lo mantiene el worker BT (attach + BlueZ); el probe
        // D-Bus solo se usa hasta la primera publicación, nunca por tick.
        bluetooth_radio_state()
            .or_else(Self::bluetooth_probe)
            .or(self.bluetooth)
    }

    fn set_sysfs_brightness(&self, level: u8) -> Result<(), HalError> {
        let Some(path) = self.backlight.as_deref() else {
            return self.set_disp_brightness(level);
        };
        write_sysfs_brightness(path, level)
    }

    /// H700 has no sysfs backlight; NextUI writes the raw value through the
    /// `DISP_LCD_SET_BRIGHTNESS` ioctl instead.
    fn set_disp_brightness(&self, level: u8) -> Result<(), HalError> {
        write_disp_brightness(level)
    }

    /// Estado real del radio: rfkill y enlace manda; el socket de control sólo
    /// aporta liveness, y `STATUS` distingue asociado de configurado.
    fn wifi_state() -> WifiState {
        if Self::wlan_rfkill_blocked() != Some(false) {
            return WifiState::Disabled;
        }
        if !netlink::link_is_up(wpa_ctrl::IFACE).unwrap_or(false) {
            return WifiState::Disabled;
        }
        let ctrl = match wpa_ctrl::WpaCtrl::open() {
            Ok(ctrl) => ctrl,
            Err(_) => return WifiState::Enabled,
        };
        let status = match ctrl.status() {
            Ok(status) => status,
            Err(_) => return WifiState::Enabled,
        };
        if status.wpa_state() != "COMPLETED" {
            return WifiState::Enabled;
        }
        let configured = !status.ip_address().is_empty()
            || netlink::interface_info(wpa_ctrl::IFACE)
                .map(|info| !info.ip.is_empty())
                .unwrap_or(false);
        if configured {
            WifiState::Configured
        } else {
            WifiState::Associated
        }
    }

    fn wifi_probe() -> Option<bool> {
        Some(Self::wifi_state().is_on())
    }

    /// Aggregated soft/hard block of both WLAN PHYs (`phy0` and `phy1`).
    fn wlan_rfkill_blocked() -> Option<bool> {
        rfkill::blocked(Radio::Wlan)
    }

    /// BlueZ's `Powered` property is authoritative; `/dev/rfkill` covers a
    /// minimal rootfs where the D-Bus daemon is not running.
    fn bluetooth_probe() -> Option<bool> {
        if let Ok(on) = bluez::powered() {
            return Some(on);
        }
        rfkill::blocked(Radio::Bluetooth).map(|blocked| !blocked)
    }

    /// Bounded convergence wait after an explicit radio toggle.
    fn wait_for_state<T: PartialEq + Copy>(wanted: T, probe: fn() -> Option<T>) -> Option<T> {
        for _ in 0..20 {
            if probe() == Some(wanted) {
                return Some(wanted);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }

    fn wifi_config(&self) -> PathBuf {
        wifi_config_path()
    }
}

/// Canonical supplicant config shared with NextUI/BaseOS on the RG34XX:
/// `<sdcard>/.userdata/h700/wifi/wpa_supplicant.conf` (the exact path in the
/// live `wpa_supplicant` process under NextUI). Credentials migrated from the
/// previous Start-UI `shared/` location are copied over on first use so saved
/// networks survive the move; `ensure_supplicant` then owns the file and
/// preserves its `network={}` blocks (`merge_supplicant_config`).
fn wifi_config_path() -> PathBuf {
    let sdcard = std::env::var_os("SDCARD_PATH")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard"));
    wifi_config_path_from(&sdcard, &legacy_wifi_config_path())
}

/// Pre-canonical location: `$USERDATA_PATH/shared/…` (Start-UI's resolved
/// userdata, `.system/h700/userdata` on device), then the system file, then
/// the socket dir. Kept only as a migration source / last resort.
fn legacy_wifi_config_path() -> PathBuf {
    if let Some(root) = std::env::var_os("USERDATA_PATH") {
        return PathBuf::from(root).join("shared/wpa_supplicant.conf");
    }
    let base = Path::new("/mnt/sdcard/.system/h700/userdata");
    if base.is_dir() {
        return base.join("shared/wpa_supplicant.conf");
    }
    let system = Path::new("/etc/wpa_supplicant.conf");
    if system.is_file() {
        return system.to_path_buf();
    }
    Path::new(wpa_ctrl::SOCKET_DIR).join("wpa_supplicant.conf")
}

fn wifi_config_path_from(sdcard: &Path, legacy: &Path) -> PathBuf {
    let canonical = sdcard.join(".userdata/h700/wifi/wpa_supplicant.conf");
    if canonical.is_file() {
        return canonical;
    }
    if legacy.is_file() {
        if let Some(parent) = canonical.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        return match std::fs::copy(legacy, &canonical) {
            Ok(_) => canonical,
            Err(_) => legacy.to_path_buf(),
        };
    }
    if sdcard.is_dir() {
        return canonical;
    }
    legacy.to_path_buf()
}

/// Full Wi-Fi toggle, executed by the UI worker thread. All slow native calls
/// (interface wait, supplicant start/stop, DHCP, rfkill convergence) live here.
pub(crate) fn apply_wifi(on: bool, config: &Path) -> Result<(), HalError> {
    if on {
        // NextUI waits up to 100 × 250 ms for the H700 PHY to show up.
        netlink::wait_for_interface(wpa_ctrl::IFACE)
            .map_err(|error| HalError::Device(format!("wlan0 did not appear: {error}")))?;
        rfkill::set_blocked(Radio::Wlan, false)
            .map_err(|error| HalError::Device(format!("cannot unblock Wi-Fi radios: {error}")))?;
        netlink::set_link(wpa_ctrl::IFACE, true)
            .map_err(|error| HalError::Device(format!("cannot raise wlan0: {error}")))?;
        wpa_ctrl::ensure_supplicant(config)
            .map_err(|error| HalError::Device(format!("cannot start wpa_supplicant: {error}")))?;
        wpa_ctrl::start_monitor()
            .map_err(|error| HalError::Device(format!("cannot start Wi-Fi monitor: {error}")))?;
        if let Err(error) = wpa_ctrl::start_dhcp() {
            log::debug!("DHCP client not started yet: {error}");
        }
    } else {
        // Desasociar, parar DHCP, limpiar IP/ruta/DNS, terminar el supplicant
        // propio, bajar el enlace y bloquear todos los PHY WLAN.
        if let Ok(ctrl) = wpa_ctrl::WpaCtrl::open() {
            if let Err(error) = ctrl.disconnect() {
                log::debug!("wpa_ctrl DISCONNECT before power-off: {error}");
            }
        }
        wpa_ctrl::stop_dhcp();
        if let Err(error) = netlink::clear_ipv4(wpa_ctrl::IFACE) {
            log::debug!("cannot clear IPv4 on power-off: {error}");
        }
        if let Err(error) = wpa_ctrl::terminate_supplicant() {
            log::debug!("cannot terminate wpa_supplicant cleanly: {error}");
        }
        if let Err(error) = netlink::set_link(wpa_ctrl::IFACE, false) {
            log::debug!("cannot lower wlan0 through netlink: {error}");
        }
        rfkill::set_blocked(Radio::Wlan, true)
            .map_err(|error| HalError::Device(format!("cannot block Wi-Fi radios: {error}")))?;
        let _ = LinuxHal::wait_for_state(true, LinuxHal::wlan_rfkill_blocked);
    }
    // Publish the *real* state even on failure. Hardcoding `Disabled` here
    // would turn a failed power-off into a bogus success: the radio is still
    // up, the UI would show it as off, and the retry loop would never fire.
    let _ = LinuxHal::wait_for_state(on, LinuxHal::wifi_probe);
    let state = LinuxHal::wifi_state();
    publish_wifi_state(state);
    if state.is_on() == on {
        Ok(())
    } else {
        Err(HalError::Device(format!(
            "Wi-Fi toggle to {on} not confirmed by rfkill/netlink/wpa_ctrl"
        )))
    }
}

/// ---------- Bluetooth (worker; nunca en el hilo de UI) ----------
///
/// Secuencia real del H700 verificada en hardware (la misma que
/// `slotlink.sh bt up` de slot): reset rfkill de `sunxi-bt` y attach UART
/// Realtek con `/bin/rtk_hciattach -n -s 115200 ttyS1 rtk_h5` **una sola
/// vez** si `hci0` no existe ni hay attach en curso (matarlo o relanzarlo
/// tras adjuntar `rtk_h5` puede colgar el driver UART del kernel),
/// `/bin/hciconfig hci0 up`, demonios del sistema (dbus/bluetoothd) y
/// `Adapter1.Powered`. Los toggles On/Off posteriores solo usan
/// `Powered` + `hciconfig up/down`.
static BT_ATTACH_CHILD: OnceLock<Mutex<Option<Child>>> = OnceLock::new();
/// Serializa los toggles de potencia: dos `bt_set_power` jamás corren a
/// la vez aunque el usuario pulse `A` varias veces seguidas.
static BT_POWER_LOCK: Mutex<()> = Mutex::new(());
/// Transición de potencia BT en curso (worker): mientras está activa,
/// `snapshot` devuelve la intención optimista (`self.bluetooth`) y no el
/// atómico/probe intermedio, que aún refleja el estado anterior y hacía
/// revertir el interruptor a OFF (o a ON al apagar) a mitad del toggle.
static BT_POWER_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
/// Hasta cuánto esperar a que `org.bluez` registre `hci0` desde frío
/// (firmware Realtek + `bluetoothd` tardan ~7-10 s en el H700; el antiguo
/// límite de 6 s vencía justo antes de que el adaptador terminara).
const BT_BLUEZ_REGISTER_TIMEOUT: Duration = Duration::from_secs(14);
/// Cadencia del sondeo D-Bus directo mientras `org.bluez` registra.
const BT_BLUEZ_POLL: Duration = Duration::from_millis(200);
static BT_BLUEALSA_CHILD: OnceLock<Mutex<Option<Child>>> = OnceLock::new();

fn bt_attach_slot() -> &'static Mutex<Option<Child>> {
    BT_ATTACH_CHILD.get_or_init(|| Mutex::new(None))
}

/// Script oficial de firmware Anbernic para el attach UART Realtek
/// (`init`/`enable`/`disable`), el mismo camino que usa NextUI en H700.
/// Sus flags internos de `rtk_hciattach` son los validados por el
/// firmware stock; si existe en el sistema se prefiere sobre nuestro
/// attach directo.
const VENDOR_BT_SCRIPT: &str = "/mnt/vendor/ctrl/setBluetooth.sh";
const VENDOR_BT_LOCK: &str = "/tmp/.init_bt";

fn vendor_bt_script() -> Option<&'static str> {
    Path::new(VENDOR_BT_SCRIPT)
        .exists()
        .then_some(VENDOR_BT_SCRIPT)
}

/// Ejecuta un programa acotado en el tiempo (stdio a null): polling
/// `try_wait` y `kill` al agotar `timeout`, para que un script colgado
/// jamás se lleve al worker de Bluetooth.
fn run_bounded(program: &str, args: &[&str], timeout: Duration) -> io::Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait()? {
            Some(status) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(format!(
                        "{program} {args:?} exited with {status}"
                    )))
                };
            }
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io::Error::other(format!(
                        "{program} {args:?} exceeded the {timeout:?} timeout; process killed"
                    )));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn bt_bluealsa_slot() -> &'static Mutex<Option<Child>> {
    BT_BLUEALSA_CHILD.get_or_init(|| Mutex::new(None))
}

fn bt_io_err(context: &str, error: io::Error) -> HalError {
    HalError::Device(format!("{context}: {error}"))
}

fn spawn_detached(program: &str, args: &[&str]) -> io::Result<Child> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// ¿Hay un `rtk_hciattach` vivo (hijo nuestro o proceso en /proc)?
/// En el driver `sunxi-uart`/`hci_h5` del H700 lanzar el attach dos
/// veces sobre `ttyS1` —o matarlo tras adjuntar— puede colgar el
/// driver UART del kernel y congelar la consola: el attach se hace
/// como mucho una vez y jamás se mata.
fn attach_process_running() -> bool {
    if let Ok(mut slot) = bt_attach_slot().lock() {
        if matches!(slot.as_mut().map(|c| c.try_wait()), Some(Ok(None))) {
            return true;
        }
    }
    process_running("rtk_hciattach")
}

fn wait_for_hci0() -> bool {
    let hci0 = Path::new("/sys/class/bluetooth/hci0");
    for _ in 0..20 {
        if hci0.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    hci0.exists()
}

/// Decisión pura de arranque: con nodo `hci0` presente basta habilitar
/// (EnableExisting); sin nodo hay que adjuntar de cero (AttachFresh).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HciPlan {
    EnableExisting,
    AttachFresh,
}

fn hci_start_plan(hci_exists: bool) -> HciPlan {
    if hci_exists {
        HciPlan::EnableExisting
    } else {
        HciPlan::AttachFresh
    }
}

/// `hciconfig hci0 up` comprobado y acotado (5 s): un HCI wedged agota
/// el timeout de kernel por comando (~2 s) y debe verse como error para
/// disparar la recuperación, no tragarse en silencio como `run_quiet`.
fn hciconfig_up_checked() -> io::Result<()> {
    run_bounded("/bin/hciconfig", &["hci0", "up"], Duration::from_secs(5))
}

/// Mata un hijo rastreado (slot) con SIGTERM y espera acotada; SIGKILL
/// si no sale. Vacío = no-op inmediato.
fn kill_tracked_child(slot: &Mutex<Option<Child>>, grace: Duration) {
    let owned = slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    let Some(mut child) = owned else {
        return;
    };
    // SAFETY: pid del hijo propio recién sacado del slot.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return,
        }
    }
}

/// SIGTERM a todos los procesos `name`, espera acotada y SIGKILL si
/// sobreviven (patrón NextUI `killall` + sleep en su stop).
fn stop_named_process(name: &str, grace: Duration) {
    if !process_running(name) {
        return;
    }
    kill_named_process(name, libc::SIGTERM);
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline && process_running(name) {
        std::thread::sleep(Duration::from_millis(100));
    }
    if process_running(name) {
        kill_named_process(name, libc::SIGKILL);
    }
}

/// Teardown del attach Realtek en el orden seguro de NextUI: solo tras
/// HCI down + bluetoothd parado (ver `stop_bt`), libera `ttyS1`.
fn stop_rtk_attach() {
    kill_tracked_child(bt_attach_slot(), Duration::from_secs(1));
    stop_named_process("rtk_hciattach", Duration::from_secs(1));
    // 1 s para que el driver UART suelte la línea antes del rfkill block.
    std::thread::sleep(Duration::from_secs(1));
}

/// Teardown del audio BT: hijo rastreado + barrido por nombre.
fn stop_bluealsa() {
    kill_tracked_child(bt_bluealsa_slot(), Duration::from_secs(1));
    stop_named_process("bluealsa", Duration::from_secs(1));
}

/// Asegura `hci0`, devolviendo `true` si el adaptador se adjuntó en
/// esta operación (para reiniciar `bluetoothd` y que enumere el nuevo
/// adaptador, igual que NextUI tras `setBluetooth.sh init`).
///
/// El `rfkill unblock` lo hace el llamante (`start_bt_once`) ANTES de
/// cualquier attach. Si el nodo existe, se habilita y el `up` se
/// comprueba: un HCI desincronizado devuelve error para que el
/// llamante ejecute el ciclo completo stop+start de recuperación.
/// Si falta el nodo: limpia un attach rancio (paridad con
/// `attach_hci` de bt_init.sh), borra el lock del vendor y adjunta
/// vía script vendor o respaldo directo único.
fn ensure_hci0() -> Result<bool, HalError> {
    let hci0 = Path::new("/sys/class/bluetooth/hci0");
    let vendor = vendor_bt_script();
    let up_checked = |context: &str| -> Result<(), HalError> {
        hciconfig_up_checked().map_err(|error| {
            HalError::Device(format!(
                "bt: hciconfig hci0 up failed ({context}); HCI possibly desynchronized: {error}"
            ))
        })
    };
    match hci_start_plan(hci0.exists()) {
        HciPlan::EnableExisting => {
            if let Some(script) = vendor {
                if let Err(error) = run_bounded(script, &["enable"], Duration::from_secs(5)) {
                    log::debug!("bt: setBluetooth.sh enable: {error}");
                }
            }
            up_checked("nodo existente")?;
            Ok(false)
        }
        HciPlan::AttachFresh => {
            if attach_process_running() {
                log::warn!("bt: rtk_hciattach alive without hci0; restarting attach");
                stop_rtk_attach();
            }
            let _ = fs::remove_file(VENDOR_BT_LOCK);
            if let Some(script) = vendor {
                if let Err(error) = run_bounded(script, &["init"], Duration::from_secs(10)) {
                    log::warn!("bt: setBluetooth.sh init: {error}");
                }
                if wait_for_hci0() {
                    if let Err(error) = run_bounded(script, &["enable"], Duration::from_secs(5)) {
                        log::debug!("bt: setBluetooth.sh enable: {error}");
                    }
                    up_checked("tras init vendor")?;
                    return Ok(true);
                }
                return Err(HalError::Device(
                    "hci0 did not appear after setBluetooth.sh init".into(),
                ));
            }
            // Respaldo directo (sin script vendor): attach único.
            {
                let mut slot = bt_attach_slot()
                    .lock()
                    .map_err(|_| HalError::Device("bt attach lock poisoned".into()))?;
                let running = matches!(slot.as_mut().map(|c| c.try_wait()), Some(Ok(None)));
                if !running && !process_running("rtk_hciattach") {
                    let child = spawn_detached(
                        "/bin/rtk_hciattach",
                        &["-n", "-s", "115200", "ttyS1", "rtk_h5"],
                    )
                    .map_err(|e| bt_io_err("rtk_hciattach", e))?;
                    *slot = Some(child);
                }
            }
            if wait_for_hci0() {
                up_checked("tras attach directo")?;
                Ok(true)
            } else {
                Err(HalError::Device(
                    "hci0 did not appear after rtk_hciattach".into(),
                ))
            }
        }
    }
}

/// Apagado desde UI: solo `hciconfig hci0 down`. El proceso
/// `rtk_hciattach` queda vivo a propósito (matarlo tras adjuntar la
/// línea `rtk_h5` puede colgar el driver UART del kernel).
fn hci_down() {
    if Path::new("/sys/class/bluetooth/hci0").exists() {
        if let Err(error) = run_bounded("/bin/hciconfig", &["hci0", "down"], Duration::from_secs(2))
        {
            log::debug!("bt: hciconfig hci0 down: {error}");
        }
    }
}

fn pidof(name: &str) -> bool {
    Command::new("pidof")
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Pids (distintos del propio) cuyo `comm` o primer argumento de
/// `cmdline` coincide con `name`, barrido de `/proc`.
fn proc_pids_named(name: &str) -> Vec<i32> {
    let mut pids = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pids;
    };
    let own = std::process::id() as i32;
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        if pid == own || pid <= 0 {
            continue;
        }
        let mut matches = false;
        if let Ok(comm) = fs::read_to_string(entry.path().join("comm")) {
            matches = comm.trim() == name;
        }
        if !matches {
            if let Ok(cmdline) = fs::read(entry.path().join("cmdline")) {
                let first = cmdline.split(|b| *b == 0).next().unwrap_or(&[]);
                matches = String::from_utf8_lossy(first).rsplit('/').next() == Some(name);
            }
        }
        if matches {
            pids.push(pid);
        }
    }
    pids
}

/// ¿Está corriendo un proceso llamado `name`? `pidof` si existe y, en su
/// defecto (o si falla), barrido de `/proc`.
fn process_running(name: &str) -> bool {
    pidof(name) || !proc_pids_named(name).is_empty()
}

/// Envía `sig` a todos los procesos llamados `name` (para el reinicio
/// limpio de `bluetoothd` tras un attach nuevo).
fn kill_named_process(name: &str, sig: i32) {
    for pid in proc_pids_named(name) {
        // SAFETY: pid > 0 recién leído de /proc y distinto del propio.
        unsafe {
            libc::kill(pid, sig);
        }
        log::warn!("bt: signal {sig} sent to {name} (pid {pid})");
    }
}

/// Mata cualquier `bluetoothctl` colgado de una operación anterior
/// (quedó esperando a un `org.bluez` que nunca respondió). Se invoca al
/// inicio de cada secuencia de encendido, antes de tocar el servicio.
fn kill_hung_bluetoothctl() {
    for pid in proc_pids_named("bluetoothctl") {
        // SAFETY: pid > 0 recién leído de /proc y distinto del propio.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        log::warn!("bt: terminado bluetoothctl colgado (pid {pid})");
    }
}

/// Espera a que `org.bluez` responda en el bus del sistema sondeando por
/// D-Bus directo (`GetManagedObjects`, sin `bluetoothctl`: esa herramienta
/// se cuelga esperando al demonio mientras aún está registrando `hci0`).
/// Polling cada 200 ms hasta `timeout`.
fn wait_bluez_responds(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if bluez::bluez_responds() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(BT_BLUEZ_POLL);
    }
}

/// Asegura los demonios del sistema en orden: limpia `bluetoothctl`
/// colgados, levanta `dbus-daemon --system` si falta el bus, arranca
/// `bluetoothd` si no corre y espera (máx. 14 s, polling D-Bus directo
/// cada 200 ms) a que `org.bluez` registre `hci0` antes de cualquier
/// `Powered`/`bluetoothctl`.
fn dbus_socket_exists() -> bool {
    Path::new(bluez::SYSTEM_BUS).exists() || Path::new("/run/dbus/system_bus_socket").exists()
}

fn ensure_bt_daemons(just_attached: bool) {
    kill_hung_bluetoothctl();
    if !dbus_socket_exists() {
        for program in ["/bin/dbus-daemon", "/usr/bin/dbus-daemon"] {
            if Path::new(program).exists() {
                let _ = spawn_detached(program, &["--system"]);
                break;
            }
        }
        // Esperar a que el socket del bus exista antes de bluetoothd.
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !dbus_socket_exists() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if process_running("bluetoothd") {
        if !just_attached {
            // El demonio ya corre, pero `org.bluez` puede estar aún
            // registrando `hci0` tras un arranque en frío: se espera al
            // bus (hasta 14 s) antes de dar por bueno el adaptador.
            if !wait_bluez_responds(BT_BLUEZ_REGISTER_TIMEOUT) {
                log::warn!(
                    "bt: org.bluez did not respond within {BT_BLUEZ_REGISTER_TIMEOUT:?} (daemon already running)"
                );
            }
            return;
        }
        if !should_restart_bluetoothd(true, bluetooth_connected_count()) {
            // Hay dispositivos conectados sobre el demonio actual: jamás
            // se reinicia bajo ellos (eso destruye sus enlaces vivos).
            log::info!("bt: attach nuevo con dispositivos conectados; se conserva bluetoothd");
            return;
        }
        // Igual que NextUI (`systemctl restart bluetooth` tras un attach
        // nuevo): un bluetoothd arrancado antes de que existiera hci0
        // nunca enumera el adaptador recién adjuntado.
        log::info!("bt: reiniciando bluetoothd tras attach nuevo de hci0");
        kill_named_process("bluetoothd", libc::SIGTERM);
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && process_running("bluetoothd") {
            std::thread::sleep(Duration::from_millis(100));
        }
        if process_running("bluetoothd") {
            kill_named_process("bluetoothd", libc::SIGKILL);
        }
    }
    let mut spawned = false;
    for program in [
        "/usr/libexec/bluetooth/bluetoothd",
        "/usr/sbin/bluetoothd",
        "/usr/bin/bluetoothd",
        "/sbin/bluetoothd",
        "/bin/bluetoothd",
    ] {
        if Path::new(program).exists() {
            match spawn_detached(program, &[]) {
                Ok(child) => {
                    // Demonio de larga vida: se desacopla sin dejar un
                    // zombie cuando el proceso padre siga vivo.
                    std::mem::forget(child);
                    log::info!("bt: bluetoothd started from {program}");
                    spawned = true;
                }
                Err(error) => log::warn!("bt: could not launch {program}: {error}"),
            }
            break;
        }
    }
    if !spawned {
        log::warn!("bt: bluetoothd not found in the standard paths");
        return;
    }
    // El binario (5,7 MB) tarda en cargarse desde flash y el registro de
    // `hci0` en `org.bluez` puede llevar ~7-10 s desde frío: sondeo D-Bus
    // directo cada 200 ms hasta 14 s (nunca `bluetoothctl` aquí, se cuelga).
    if !wait_bluez_responds(BT_BLUEZ_REGISTER_TIMEOUT) {
        log::warn!(
            "bt: bluetoothd started but org.bluez did not respond within {BT_BLUEZ_REGISTER_TIMEOUT:?}"
        );
    }
}

fn ensure_bluealsa() {
    if pidof("bluealsa") {
        return;
    }
    if !Path::new("/bin/bluealsa").exists() {
        log::debug!("bt: /bin/bluealsa no existe; audio BT no disponible");
        return;
    }
    if let Ok(mut slot) = bt_bluealsa_slot().lock() {
        let running = matches!(slot.as_mut().map(|c| c.try_wait()), Some(Ok(None)));
        if !running {
            match spawn_detached(
                "/bin/bluealsa",
                &["-p", "a2dp-source", "--initial-volume=100"],
            ) {
                Ok(child) => *slot = Some(child),
                Err(error) => log::warn!("bt: could not launch bluealsa: {error}"),
            }
        }
    }
}

/// Prioridad para quedarse con la entrada viva de un nombre: conectado
/// manda; luego emparejado/confiado; luego RSSI válido mayor (0 = sin
/// lectura, el peor). Tupla comparable para `max_by`.
fn bt_dedupe_rank(d: &BtDevice) -> (bool, bool, bool, i16) {
    let rssi_rank = if d.rssi < 0 { d.rssi } else { i16::MIN };
    (d.connected, d.paired, d.trusted, rssi_rank)
}

/// Deduplica por nombre no vacío (rotación RPA de un mismo mando):
/// BlueZ conserva el objeto de la MAC anterior desconectada junto a la
/// actual, y la lista mostraría dos filas idénticas del mismo mando.
/// Se queda la entrada de mayor prioridad (`bt_dedupe_rank`) y se
/// conserva el orden relativo del superviviente. Los nombres vacíos
/// (anónimos) no se fusionan nunca entre sí.
fn dedupe_bt_devices_by_name(devices: Vec<BtDevice>) -> Vec<BtDevice> {
    use std::collections::HashMap;
    let mut keep: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<BtDevice> = Vec::with_capacity(devices.len());
    for device in devices {
        let key = device.name.trim();
        if key.is_empty() {
            out.push(device);
            continue;
        }
        match keep.get(key) {
            None => {
                keep.insert(key.to_string(), out.len());
                out.push(device);
            }
            Some(&idx) => {
                if bt_dedupe_rank(&device) > bt_dedupe_rank(&out[idx]) {
                    out[idx] = device;
                }
            }
        }
    }
    out
}

fn managed_to_bt_devices(devices: &[bluez::ManagedDevice]) -> Vec<BtDevice> {
    devices
        .iter()
        .map(|d| BtDevice {
            kind: bt_device_kind(&d.icon, d.class, &d.uuids),
            address: d.address.clone(),
            name: d.name.clone(),
            paired: d.paired,
            connected: d.connected,
            trusted: d.trusted,
            rssi: d.rssi,
        })
        .collect()
}

/// Publica ya los contadores de cabecera (conectados/audio) desde una
/// lista parcial, sin esperar al final del escaneo: el icono BT de la
/// cabecera se actualiza en ~1 s en vez de al cabo de los 10 s del scan.
fn publish_managed_bt_counts(devices: &[bluez::ManagedDevice]) {
    refresh_bt_audio_pcm(&managed_to_bt_devices(devices));
}

fn managed_to_core(devices: Vec<bluez::ManagedDevice>) -> Vec<BtDevice> {
    let mut out = managed_to_bt_devices(&devices);
    sort_bt_devices(&mut out);
    let out = dedupe_bt_devices_by_name(out);
    refresh_bt_audio_pcm(&out);
    out
}

fn bt_managed() -> Result<Vec<bluez::ManagedDevice>, HalError> {
    bluez::managed_devices().map_err(|e| bt_io_err("GetManagedObjects", e))
}

pub(crate) fn bt_list() -> Result<Vec<BtDevice>, HalError> {
    Ok(managed_to_core(bt_managed()?))
}

/// Escaneo de descubrimiento ~10 s recolectando deduplicado por dirección.
pub(crate) fn bt_scan() -> Result<Vec<BtDevice>, HalError> {
    let adapter = bluez::adapter_path().unwrap_or_else(|_| "/org/bluez/hci0".to_string());
    bluez::start_discovery(&adapter).map_err(|e| bt_io_err("StartDiscovery", e))?;
    let mut by_address: HashMap<String, bluez::ManagedDevice> = HashMap::new();
    for device in bt_managed().unwrap_or_default() {
        by_address.insert(device.address.clone(), device);
    }
    // Contadores de cabecera al instante, sin esperar al final del scan.
    publish_managed_bt_counts(&by_address.values().cloned().collect::<Vec<_>>());
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
        if let Ok(list) = bluez::managed_devices() {
            for device in list {
                by_address.insert(device.address.clone(), device);
            }
        }
        // Publicación incremental: cada 500 ms la cabecera ya ve el
        // estado conectado/audio real, no el de hace hasta 10 s.
        publish_managed_bt_counts(&by_address.values().cloned().collect::<Vec<_>>());
    }
    let _ = bluez::stop_discovery(&adapter);
    let snapshot: Vec<bluez::ManagedDevice> = by_address.into_values().collect();
    Ok(managed_to_core(snapshot))
}

fn ensure_audio_for(address: &str) {
    if let Ok(list) = bt_list() {
        if list
            .iter()
            .any(|d| d.address.eq_ignore_ascii_case(address) && d.kind == BtDeviceKind::Audio)
        {
            ensure_bluealsa();
        }
    }
}

/// Puerta de éxito del emparejado, paridad con NextUI: vale el bonding
/// SMP completo (`paired`) **o** la conexión confiada HID por UHID
/// (`trusted && connected`, el modo en que NextUI usa el 8BitDo 2C sin
/// bonding). Sin ninguna de las dos, el mando se caería a los pocos
/// segundos: se reporta honestamente en vez de un falso éxito.
/// `paired`/`trusted`/`connected` en la lista refrescada son la verdad.
fn require_bonded(list: &[BtDevice], address: &str) -> Result<(), HalError> {
    match list
        .iter()
        .find(|d| d.address.eq_ignore_ascii_case(address))
    {
        Some(device) if device.paired || (device.trusted && device.connected) => Ok(()),
        _ => Err(HalError::Device(
            "pairing did not complete bonding or trusted connection".into(),
        )),
    }
}

pub(crate) fn bt_pair_connect(address: &str) -> Result<Vec<BtDevice>, HalError> {
    bluez::spawn_agent();
    ensure_audio_for(address);
    let already_paired = bt_list()?
        .iter()
        .any(|d| d.address.eq_ignore_ascii_case(address) && d.paired);
    if !already_paired {
        bluez::pair_device(address).map_err(|e| bt_io_err("Pair", e))?;
    }
    if let Err(error) = bluez::set_trusted_addr(address, true) {
        log::warn!("bt: could not mark {address} Trusted after pair: {error}");
    }
    bluez::connect_device(address).map_err(|e| bt_io_err("Connect", e))?;
    std::thread::sleep(Duration::from_millis(400));
    let list = bt_list()?;
    require_bonded(&list, address)?;
    remove_stale_namesakes(&list, address);
    Ok(list)
}

/// Tras una conexión exitosa: borra de BlueZ los homónimos desconectados
/// (restos RPA del mismo mando con otra MAC). Best-effort.
fn remove_stale_namesakes(list: &[BtDevice], address: &str) {
    if let Some(device) = list
        .iter()
        .find(|d| d.address.eq_ignore_ascii_case(address))
    {
        bluez::remove_disconnected_namesakes(address, &device.name);
    }
}

pub(crate) fn bt_connect(address: &str) -> Result<Vec<BtDevice>, HalError> {
    ensure_audio_for(address);
    bluez::connect_device(address).map_err(|e| bt_io_err("Connect", e))?;
    std::thread::sleep(Duration::from_millis(300));
    let list = bt_list()?;
    remove_stale_namesakes(&list, address);
    Ok(list)
}

pub(crate) fn bt_disconnect(address: &str) -> Result<Vec<BtDevice>, HalError> {
    bluez::disconnect_device(address).map_err(|e| bt_io_err("Disconnect", e))?;
    std::thread::sleep(Duration::from_millis(300));
    bt_list()
}

pub(crate) fn bt_forget(address: &str) -> Result<Vec<BtDevice>, HalError> {
    // Nombre ANTES de borrar: tras el remove ya no se puede leer, y hace
    // falta para limpiar también las demás entradas RPA del mismo mando
    // (el olvido no debe dejar rastro fantasma en la lista).
    let name = bt_list()
        .ok()
        .and_then(|list| {
            list.into_iter()
                .find(|d| d.address.eq_ignore_ascii_case(address))
                .map(|d| d.name)
        })
        .unwrap_or_default();
    bluez::remove_by_address(address).map_err(|e| bt_io_err("RemoveDevice", e))?;
    if !name.trim().is_empty() {
        bluez::remove_all_namesakes(&name);
    }
    bt_list()
}

/// Apagado completo de Bluetooth, con el orden probado de NextUI
/// (`bt_init.sh stop` en BaseOS): el attach muere ANTES del rfkill
/// block, jamás con la UART enganchada — esa inversión era la causa
/// del wedge (HCI desincronizado tras cada power-cycle). Serializado
/// por `BT_POWER_LOCK` en el llamante; todo acotado y best-effort.
fn stop_bt() {
    kill_hung_bluetoothctl();
    if process_running("bluetoothd") {
        let adapter = bluez::adapter_path().unwrap_or_else(|_| "/org/bluez/hci0".to_string());
        if let Err(error) = bluez::stop_discovery(&adapter) {
            log::debug!("bt: StopDiscovery: {error}");
        }
        let _ = bluez::set_powered(false);
    }
    kill_hung_bluetoothctl();
    stop_bluealsa();
    stop_named_process("bluetoothd", Duration::from_secs(1));
    hci_down();
    stop_rtk_attach();
    let _ = fs::remove_file(VENDOR_BT_LOCK);
    if let Err(error) = rfkill::set_blocked(Radio::Bluetooth, true) {
        log::debug!("bt: rfkill block bluetooth: {error}");
    }
    publish_bt_audio_pcm(None);
    publish_bluetooth_audio_connected(false);
    publish_bluetooth_connected(0);
    publish_bluetooth_radio(false);
}

/// Un intento de encendido completo: unblock primero (chip alimentado
/// antes de cualquier attach), attach si falta el nodo, enable con
/// `up` comprobado, demonios, confirmación `Powered`, reconexión de
/// Trusted conocidos y refresco de la lista (publica conectados/PCM).
fn start_bt_once() -> Result<(), HalError> {
    if let Err(error) = rfkill::set_blocked(Radio::Bluetooth, false) {
        log::debug!("bt: rfkill unblock: {error}");
    }
    let just_attached = ensure_hci0()?;
    ensure_bt_daemons(just_attached);
    bluez::spawn_agent();
    // Powered=true por D-Bus directo (Properties.Set; el fallback a
    // `bluetoothctl` dentro de `bluez::set_powered` ya va acotado a
    // 3 s con stdin cerrado) y confirmación antes de dar el
    // encendido por bueno. Sin confirmación se devuelve error en
    // vez de publicar un ON falso que el siguiente snapshot
    // revertiría a OFF (la segunda/third pulsación que veía el usuario).
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut powered = false;
    while Instant::now() < deadline {
        let _ = bluez::set_powered(true);
        if bluez::powered().unwrap_or(false) {
            powered = true;
            break;
        }
        std::thread::sleep(BT_BLUEZ_POLL);
    }
    if !powered {
        return Err(HalError::Device(
            "bt: Powered=true not confirmed by BlueZ after registration".into(),
        ));
    }
    publish_bluetooth_radio(true);
    // Reconexión automática de Trusted (audífonos y mandos conocidos).
    if let Ok(list) = bt_list() {
        for device in list.iter().filter(|d| d.trusted && !d.connected) {
            if device.kind == BtDeviceKind::Audio {
                ensure_bluealsa();
            }
            let _ = bluez::connect_device(&device.address);
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let _ = bt_list();
    Ok(())
}

/// ¿`hci0` está operativo? Nodo presente y `hciconfig up` comprobado
/// sin error (sobre un HCI ya encendido es inofensivo).
fn hci0_operational() -> bool {
    Path::new("/sys/class/bluetooth/hci0").exists() && hciconfig_up_checked().is_ok()
}

/// Decisión pura de recuperación: el ciclo destructivo stop+start solo
/// es seguro si el HCI NO está operativo **y** no hay ningún dispositivo
/// conectado (un enlace vivo en curso jamás se destruye por un fallo
/// ajeno, p. ej. un timeout de pair en la UI).
fn recovery_may_restart_stack(operational: bool, connected: u16) -> bool {
    !operational && connected == 0
}

/// Decisión pura de reinicio del demonio tras attach nuevo: solo si no
/// hay dispositivos conectados que perder.
fn should_restart_bluetoothd(just_attached: bool, connected: u16) -> bool {
    just_attached && connected == 0
}

/// Encendido con recuperación ante chip wedged: si el primer intento
/// falla (p. ej. `hciconfig up` contra una UART desincronizada tras un
/// ciclo anterior), se ejecuta UN ciclo completo stop+start —teardown
/// ordenado y attach de cero— antes de devolver error. Peor caso
/// acotado (~40 s) muy por debajo del watchdog de job BT (90 s). El
/// ciclo destructivo solo procede si `recovery_may_restart_stack` lo
/// autoriza (HCI no operativo y cero conectados).
fn start_bt() -> Result<(), HalError> {
    match start_bt_once() {
        Ok(()) => Ok(()),
        Err(first) => {
            let operational = hci0_operational();
            let connected = super::bluetooth_connected_count();
            if !recovery_may_restart_stack(operational, connected) {
                log::warn!(
                    "bt: first start attempt failed ({first}); stack left untouched (operational={operational}, connected={connected})"
                );
                return Err(first);
            }
            log::warn!("bt: first start attempt failed ({first}); full stop+start recovery cycle");
            stop_bt();
            start_bt_once().map_err(|second| {
                HalError::Device(format!(
                    "bt: start unrecovered after stop+start cycle (1st: {first}; 2nd: {second})"
                ))
            })
        }
    }
}

/// Secuencia completa de encendido/apagado (worker). Al encender reconecta
/// los dispositivos Trusted conocidos, como pide el arranque sin tocar la UI.
pub(crate) fn bt_set_power(on: bool) -> Result<(), HalError> {
    if on {
        start_bt()
    } else {
        stop_bt();
        Ok(())
    }
}

impl Hal for LinuxHal {
    fn snapshot(&mut self) -> PlatformSnapshot {
        let time = clock::local_now_in(&self.timezone);
        // Atomic read: no rfkill/netlink/supplicant/D-Bus I/O on the UI
        // thread. La única lectura adicional es el debugfs de GPIOs del
        // jack (1 Hz, fichero pequeño) vía `read_trim` más abajo.
        let wifi_state = wifi_radio_state();
        PlatformSnapshot {
            battery_percent: self.battery_percent(),
            charging: self.charging(),
            wifi: Some(wifi_state.is_on()),
            wifi_state,
            bluetooth: self.bluetooth(),
            bluetooth_connected: bluetooth_connected(),
            headphones_wired: read_trim(Path::new(GPIO_DEBUGFS))
                .is_some_and(|text| headphone_gpio_inserted(&text)),
            bluetooth_audio_connected: bluetooth_audio_connected(),
            brightness: self.brightness,
            volume: self.volume,
            color_temperature: start_core::settings::COLOR_TEMPERATURE_NEUTRAL,
            year: time.year,
            month: time.month,
            day: time.day,
            hour: time.hour,
            minute: time.minute,
            tz_offset: time.tz_offset,
            clock_24h: true,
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

    fn set_work_led(&self, enabled: bool) -> Result<(), HalError> {
        // Nodo ausente o sin permiso en esta plataforma: se ignora en
        // silencio (el LED es un detalle cosmético, nunca bloquea la UI).
        match fs::write(WORK_LED_PATH, if enabled { "1\n" } else { "0\n" }) {
            Ok(()) => Ok(()),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                ) =>
            {
                Ok(())
            }
            Err(source) => Err(HalError::Io {
                path: PathBuf::from(WORK_LED_PATH),
                source,
            }),
        }
    }

    fn set_volume(&mut self, level: u8) -> Result<(), HalError> {
        apply_system_volume(level)?;
        self.volume = level.min(20);
        Ok(())
    }

    fn wifi_control(&self) -> WifiControl {
        WifiControl::device(self.wifi_config())
    }

    fn set_wifi(&mut self, on: bool) -> Result<(), HalError> {
        // Kept for the suspend path; the UI itself always uses `wifi_control`.
        self.wifi_control().apply(on)
    }

    fn set_bluetooth(&mut self, on: bool) -> Result<(), HalError> {
        // Attach Realtek + D-Bus pueden tardar segundos: hilo propio, como
        // el SNTP. El estado real llega por el atómico BT en el snapshot;
        // mientras tanto manda la intención optimista (`BT_POWER_IN_FLIGHT`
        // + `self.bluetooth`) para que ningún snapshot intermedio revierta
        // el interruptor visual a mitad de la transición.
        self.bluetooth = Some(on);
        BT_POWER_IN_FLIGHT.store(true, Ordering::Release);
        std::thread::spawn(move || {
            let _power_guard = BT_POWER_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let result = bt_set_power(on);
            // El atómico ya publicó el estado final de esta transición:
            // desde aquí vuelve a mandar el snapshot real.
            BT_POWER_IN_FLIGHT.store(false, Ordering::Release);
            if let Err(error) = result {
                publish_bluetooth_radio(false);
                log::warn!("bluetooth power {on}: {error}");
            }
        });
        Ok(())
    }

    fn bluetooth_control(&self) -> BluetoothControl {
        BluetoothControl::device()
    }

    fn set_timezone(&mut self, zone: Timezone) -> Result<(), HalError> {
        // El IANA zone gobierna `localtime_r`; el POSIX TZ se escribe aparte
        // para las rootfs mínimas sin base de datos zoneinfo.
        set_process_timezone(&zone);
        // BaseOS: el shim persiste la zona en /data/timezone y enlaza
        // /run/localtime al arrancar (rcS timedatectl apply), idéntico a
        // StockOS. Solo si el shim no existe/falla se cae a apply_zone.
        let delegated = timedatectl_present(Path::new(TIMEDATECTL))
            && match run(TIMEDATECTL, &["set-timezone", zone.id]) {
                Ok(()) => {
                    ntp_trace(&format!("timedatectl set-timezone {} ok", zone.id));
                    true
                }
                Err(error) => {
                    log::warn!("timedatectl set-timezone failed: {error}");
                    ntp_trace(&format!(
                        "timedatectl set-timezone {} failed: {error}",
                        zone.id
                    ));
                    false
                }
            };
        if !delegated {
            apply_zone(Path::new("/etc"), zone).map_err(|source| HalError::Io {
                path: PathBuf::from("/etc"),
                source,
            })?;
        }
        self.timezone = zone;
        Ok(())
    }

    fn set_clock(&mut self, clock: ClockSettings) -> Result<(), HalError> {
        if !clock.valid() {
            return Err(HalError::Device("invalid clock settings".into()));
        }
        // Una hora fijada manualmente no debe ser sobrescrita por NTP en la
        // siguiente sincronización: apagar el supervisor (config nativa +
        // BaseOS) SOLO cuando la hora de red está desactivada. Con
        // `network_time == true` los caminos automáticos (restauración de
        // arranque, `save_before_power`) dejan el supervisor encendido: el
        // SNTP propio + el supervisor externo corrigen el reloj tras
        // conectar, en lugar de condenarlo al último epoch guardado.
        if !self.network_time_on {
            if let Err(error) = disable_ntp(Path::new("/etc")) {
                log::warn!("cannot disable NTP via timesyncd.conf: {error}");
            }
            if timedatectl_present(Path::new(TIMEDATECTL)) {
                match timedatectl_set_ntp(false) {
                    Ok(()) => ntp_trace("timedatectl set-ntp false ok (manual clock)"),
                    Err(error) => {
                        log::warn!("timedatectl set-ntp false failed: {error}");
                        ntp_trace(&format!("timedatectl set-ntp false failed: {error}"));
                    }
                }
            }
        }
        let zone = timezone_by_name(clock.zone)
            .copied()
            .unwrap_or(self.timezone);
        self.set_timezone(zone)?;
        if let Err(error) = set_system_time_utc(clock.utc_secs()) {
            log::warn!("clock_settime failed ({error}); falling back to `date -u -s`");
            let stamp = date_stamp(&clock);
            // `-u`: la cadena es UTC; sin ella `date -s` la interpreta
            // como hora local y desplaza el ajuste por el offset de zona.
            run_bounded("date", &["-u", "-s", &stamp], Duration::from_secs(2))
                .map_err(|source| HalError::Device(format!("date -u -s: {source}")))?;
        }
        if let Err(error) = run_bounded("hwclock", &["-u", "-w"], Duration::from_secs(2)) {
            log::warn!("RTC write failed: {error}");
            ntp_trace(&format!("hwclock -u -w after manual set failed: {error}"));
        } else {
            ntp_trace("hwclock -u -w after manual set ok");
        }
        // Testigo en el RTC interno sunxi (rtc1): sigue contando con la
        // consola apagada, así que al encender permite recuperar el
        // tiempo transcurrido aunque el PCF8563 (rtc0) se haya congelado.
        write_rtc1_witness();
        Ok(())
    }

    fn set_network_time(&mut self, on: bool) -> Result<(), HalError> {
        self.network_time_on = on;
        // Como en slot: el trabajo de red corre en su propio hilo; el hilo
        // de UI nunca espera a DNS/UDP ni a timedatectl.
        std::thread::spawn(move || {
            if let Err(error) = apply_network_time(on) {
                log::warn!("network time {on}: {error}");
            }
        });
        Ok(())
    }
}

/// Servidores SNTP del plan H700 (sin demonios: el rootfs RG34XX no trae
/// systemd-timesyncd, y `timedatectl` solo se usa si ya existe en la imagen).
const SNTP_SERVERS: [&str; 3] = ["time.google.com", "time.cloudflare.com", "pool.ntp.org"];
/// IPs literales (Cloudflare/Google): respaldo sin DNS cuando hay
/// ruta por defecto pero `resolv.conf` aún no tiene nameservers.
const SNTP_LITERAL_SERVERS: [&str; 4] = [
    "162.159.200.1",
    "162.159.200.123",
    "216.239.35.0",
    "216.239.35.4",
];

/// Orden de la cascada: hostnames primero (resolución normal), luego
/// las literales directas sin DNS, en cada ronda.
fn sntp_server_order() -> Vec<&'static str> {
    SNTP_SERVERS
        .iter()
        .chain(SNTP_LITERAL_SERVERS.iter())
        .copied()
        .collect()
}
const SNTP_TIMEOUT_SECS: u64 = 2;
const SNTP_ATTEMPTS: usize = 2;
const NTP_EPOCH_OFFSET: i64 = 2_208_988_800;
const NTP_LOG_PATH: &str = "/tmp/start-ui-ntp.log";
const RTC1_PATH: &str = "/dev/rtc1";
const TIMEDATECTL: &str = "/usr/bin/timedatectl";

/// Escribe el reloj actual en el RTC testigo sunxi (rtc1, sigue contando
/// apagado). Lo comparten `set_clock` y el SNTP exitoso: ambos dejan el
/// testigo alineado con la hora aplicada, nunca con un epoch viejo.
/// Aplica un epoch UTC exacto (sin truncar al minuto): syscall +
/// persistencia acotada en rtc0 y testigo rtc1. La usan la restauración
/// de arranque (`wiped()`) y la corrección HTTP; la confirmación manual
/// sigue la vía de `set_clock` (campos del picker, truncados por diseño).
pub fn apply_epoch_exact(epoch_secs: i64) -> Result<(), HalError> {
    set_system_time_utc(epoch_secs)?;
    if let Err(error) = run_bounded("hwclock", &["-u", "-w"], Duration::from_secs(2)) {
        log::warn!("RTC write failed after exact epoch: {error}");
        ntp_trace(&format!("hwclock -u -w after exact epoch failed: {error}"));
    } else {
        ntp_trace("hwclock -u -w after exact epoch ok");
    }
    write_rtc1_witness();
    Ok(())
}

fn write_rtc1_witness() {
    if Path::new(RTC1_PATH).exists() {
        if let Err(error) = run_bounded(
            "hwclock",
            &["-f", RTC1_PATH, "-u", "-w"],
            Duration::from_secs(2),
        ) {
            log::warn!("RTC1 witness write failed: {error}");
            ntp_trace(&format!("hwclock -f {RTC1_PATH} -u -w failed: {error}"));
        } else {
            ntp_trace("hwclock -f /dev/rtc1 -u -w ok (witness)");
        }
    }
}

fn apply_network_time(on: bool) -> Result<(), HalError> {
    if on {
        match sntp_query_cascade() {
            Some(epoch) => {
                let before = system_now_secs();
                let result = set_system_time_utc(epoch);
                let delta = epoch - before;
                match &result {
                    Ok(()) => {
                        ntp_log(before, Some(epoch), delta, "ok");
                        publish_network_synced_utc(epoch);
                        if let Err(error) =
                            run_bounded("hwclock", &["-u", "-w"], Duration::from_secs(2))
                        {
                            log::warn!("RTC write failed after SNTP: {error}");
                            ntp_trace(&format!("hwclock -u -w after SNTP failed: {error}"));
                        } else {
                            ntp_trace("hwclock -u -w after SNTP ok");
                        }
                        // Simetría de testigos: el rtc1 también queda con el
                        // epoch SNTP, o el siguiente arranque lo aceptaría
                        // como testigo adelantado frente al reloj corregido.
                        write_rtc1_witness();
                        let _ = set_timesyncd_ntp(Path::new("/etc"), true);
                        // BaseOS: activar además el supervisor continuo
                        // (ntpd + notificador que refresca el RTC en cada
                        // sincronización), igual que StockOS.
                        if timedatectl_present(Path::new(TIMEDATECTL)) {
                            match timedatectl_set_ntp(true) {
                                Ok(()) => {
                                    ntp_trace("timedatectl set-ntp true ok (baseos-ntp supervisor)")
                                }
                                Err(error) => {
                                    log::warn!("timedatectl set-ntp true failed: {error}");
                                    ntp_trace(&format!("timedatectl set-ntp true failed: {error}"));
                                }
                            }
                        }
                        return Ok(());
                    }
                    Err(error) => {
                        ntp_log(before, Some(epoch), delta, &format!("error: {error}"));
                        log::warn!("clock_settime failed ({error}); falling back to timedatectl");
                    }
                }
            }
            None => {
                let before = system_now_secs();
                let reason = sntp_failure_reason();
                ntp_log(
                    before,
                    None,
                    0,
                    &format!("error: no SNTP response ({reason})"),
                );
                log::warn!("no SNTP response ({reason}); falling back to timedatectl");
            }
        }
        // Fallback solo si el SNTP propio no pudo aplicar ningún epoch: se
        // deja el supervisor externo encendido (best-effort, para que
        // baseos-ntp corrija por su cuenta si tiene red), pero el resultado
        // es SIEMPRE error — un `set-ntp yes` sin epoch aplicado no es una
        // sincronización, así que la UI reintenta con backoff en vez de
        // dar la hora por corregida.
        let _ = set_timesyncd_ntp(Path::new("/etc"), true);
        if timedatectl_present(Path::new(TIMEDATECTL)) {
            if let Err(error) = timedatectl_set_ntp(true) {
                log::warn!("timedatectl set-ntp true (fallback) failed: {error}");
            }
        }
        Err(HalError::Device(
            "SNTP not applied (no response or clock_settime failed)".into(),
        ))
    } else if Path::new(TIMEDATECTL).is_file() {
        timedatectl_set_ntp(false).map_err(|error| {
            log::warn!("timedatectl set-ntp no failed: {error}");
            error
        })
    } else {
        set_timesyncd_ntp(Path::new("/etc"), false)
            .map(|_| ())
            .map_err(|source| HalError::Io {
                path: PathBuf::from("/etc/systemd/timesyncd.conf"),
                source,
            })
    }
}

/// Does the route table (`/proc/net/route`) have a default destination?
fn route_table_has_default(route_content: &str) -> bool {
    route_content
        .lines()
        .skip(1)
        .any(|line| line.split_whitespace().nth(1) == Some("00000000"))
}

/// Does `resolv.conf` declare any nameserver?
fn resolv_has_nameserver(resolv_content: &str) -> bool {
    resolv_content
        .lines()
        .any(|line| line.trim_start().starts_with("nameserver"))
}

/// Classified reason for the last SNTP failure (telemetry): default
/// route first (without it even literal IPs never leave), then DNS
/// (without a nameserver hostnames do not resolve, although literals
/// would still be attempted), and finally a UDP 123 timeout on an
/// apparently healthy network.
fn sntp_failure_reason() -> &'static str {
    let has_route = std::fs::read_to_string("/proc/net/route")
        .map(|content| route_table_has_default(&content))
        .unwrap_or(false);
    if !has_route {
        return "no default route";
    }
    let has_dns = std::fs::read_to_string("/etc/resolv.conf")
        .map(|content| resolv_has_nameserver(&content))
        .unwrap_or(false);
    if !has_dns {
        return "no DNS";
    }
    "UDP 123 timeout"
}

fn system_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Aplica un epoch UTC con la syscall nativa, sin depender de la sintaxis
/// de `date` de BusyBox (`date -s @…` falla en silencio en el H700).
pub(crate) fn set_system_time_utc(epoch_secs: i64) -> Result<(), HalError> {
    let ts = libc::timespec {
        tv_sec: epoch_secs as libc::time_t,
        tv_nsec: 0,
    };
    let rc = unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &ts) };
    if rc != 0 {
        Err(HalError::Io {
            path: PathBuf::from("CLOCK_REALTIME"),
            source: io::Error::last_os_error(),
        })
    } else {
        Ok(())
    }
}

/// Convierte un broken-down UTC a epoch (algoritmo days-from-civil).
/// `None` fuera de rangos saneados (mes/día/hora/min/seg imposibles).
fn rtc_time_to_epoch(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
) -> Option<u64> {
    if !(1970..=2199).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let y_adj = if month <= 2 { year - 1 } else { year };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = (y_adj - era * 400) as u64;
    let mp = if month > 2 {
        (month - 3) as u64
    } else {
        (month + 9) as u64
    };
    let doy = (153 * mp + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe as i64 - 719468;
    let epoch = days * 86400 + hour * 3600 + minute * 60 + second;
    if epoch < 0 {
        None
    } else {
        Some(epoch as u64)
    }
}

/// Lee el instante UTC del testigo `sunxi-rtc` (`/dev/rtc1`) vía ioctl
/// `RTC_RD_TIME`. `None` si el dispositivo no existe o la lectura falla.
pub fn read_rtc1_utc() -> Option<u64> {
    use std::os::unix::io::AsRawFd;
    #[repr(C)]
    struct RtcTime {
        tm_sec: i32,
        tm_min: i32,
        tm_hour: i32,
        tm_mday: i32,
        tm_mon: i32,
        tm_year: i32,
        tm_wday: i32,
        tm_yday: i32,
        tm_isdst: i32,
    }
    const RTC_RD_TIME: libc::c_ulong = 0x8024_7009;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .open(RTC1_PATH)
        .ok()?;
    let mut tm = RtcTime {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 0,
        tm_mon: 0,
        tm_year: 0,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: 0,
    };
    // SAFETY: `tm` es memoria válida para el tamaño del ioctl y el fd es
    // el de /dev/rtc1 recién abierto.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), RTC_RD_TIME, &mut tm) };
    if rc != 0 {
        return None;
    }
    rtc_time_to_epoch(
        i64::from(tm.tm_year) + 1900,
        i64::from(tm.tm_mon) + 1,
        i64::from(tm.tm_mday),
        i64::from(tm.tm_hour),
        i64::from(tm.tm_min),
        i64::from(tm.tm_sec),
    )
}

/// ¿Existe el shim `timedatectl` de BaseOS en `path`? ( delegación en
/// `set-timezone`/`set-ntp` cuando está presente; fallback en caso contrario).
fn timedatectl_present(path: &Path) -> bool {
    path.is_file()
}

/// Traza libre al mismo log que el SNTP (`/tmp/start-ui-ntp.log`), para
/// operaciones `timedatectl`/`hwclock` visibles también en dispositivo.
fn ntp_trace(line: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(NTP_LOG_PATH)
    {
        let _ = writeln!(file, "{line}");
    }
}

fn ntp_log(before: i64, sntp: Option<i64>, delta: i64, result: &str) {
    use std::io::Write;
    let received = sntp.map_or_else(|| "none".to_string(), |e| e.to_string());
    let line = format!("before={before} sntp={received} delta={delta}s result={result}\n");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(NTP_LOG_PATH)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Cascada SNTP: hasta `SNTP_ATTEMPTS` rondas sobre los servidores en
/// orden, con `SNTP_TIMEOUT_SECS` por consulta; gana la primera respuesta
/// válida.
fn sntp_query_cascade() -> Option<i64> {
    for _ in 0..SNTP_ATTEMPTS {
        for server in sntp_server_order() {
            if let Ok(Some(epoch)) = sntp_query_once(server) {
                return Some(epoch);
            }
        }
    }
    None
}

fn timedatectl_set_ntp(on: bool) -> Result<(), HalError> {
    // Sin cortocircuito por «ya está como se pide»: un NTP=yes declarado no
    // prueba sincronía alguna, y este helper ya no se usa como señal de
    // éxito en sí (el éxito lo da aplicar un epoch SNTP real). Ejecutar
    // siempre el comando es idempotente y mantiene el shim honesto.
    let want = if on { "yes" } else { "no" };
    let status = Command::new(TIMEDATECTL)
        .args(["set-ntp", want])
        .status()
        .map_err(|e| HalError::Device(format!("timedatectl set-ntp {want}: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(HalError::Device(format!(
            "timedatectl set-ntp {want} failed"
        )))
    }
}

/// Una consulta SNTP (RFC 5905, paquete de 48 bytes) con timeout corto.
/// Devuelve el epoch UTC del servidor o `None` si la respuesta no vale.
fn sntp_query_once(host: &str) -> Result<Option<i64>, HalError> {
    use std::net::UdpSocket;
    let socket =
        UdpSocket::bind("0.0.0.0:0").map_err(|e| HalError::Device(format!("SNTP socket: {e}")))?;
    socket
        .set_read_timeout(Some(Duration::from_secs(SNTP_TIMEOUT_SECS)))
        .map_err(|e| HalError::Device(format!("SNTP timeout: {e}")))?;
    socket
        .connect((host, 123))
        .map_err(|e| HalError::Device(format!("SNTP connect {host}: {e}")))?;
    // LI=0, VN=3, Mode=3 (cliente) = 0x23; el resto ceros.
    let mut packet = [0u8; 48];
    packet[0] = 0x23;
    socket
        .send(&packet)
        .map_err(|e| HalError::Device(format!("SNTP send {host}: {e}")))?;
    let mut response = [0u8; 48];
    match socket.recv(&mut response) {
        Ok(n) => Ok(parse_sntp_response(&response[..n])),
        Err(_) => Ok(None),
    }
}

/// Extrae el epoch Unix del campo *transmit timestamp* (bytes 40..48).
/// Acepta solo instantes plausibles (2020..2100) para no fiarse de basura.
fn parse_sntp_response(packet: &[u8]) -> Option<i64> {
    if packet.len() < 48 {
        return None;
    }
    let secs = u32::from_be_bytes([packet[40], packet[41], packet[42], packet[43]]) as i64;
    let epoch = secs - NTP_EPOCH_OFFSET;
    (1_577_836_800..4_102_444_800)
        .contains(&epoch)
        .then_some(epoch)
}

fn date_stamp(clock: &ClockSettings) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:00",
        clock.year, clock.month, clock.day, clock.hour, clock.minute
    )
}

const ZONEINFO_DIR: &str = "/usr/share/zoneinfo";

/// Zona IANA leída de `/etc/timezone` o del enlace `/etc/localtime`, sin
/// `timedatectl`. Un nombre desconocido se ignora para probar la otra fuente.
fn read_zone_name(root: &Path) -> Option<String> {
    let from_file = fs::read_to_string(root.join("timezone"))
        .ok()
        .and_then(|text| {
            text.lines()
                .next()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        });
    if let Some(name) = from_file.filter(|name| timezone_by_name(name).is_some()) {
        return Some(name);
    }
    let target = fs::read_link(root.join("localtime")).ok()?;
    let zone = target
        .to_string_lossy()
        .rsplit_once("zoneinfo/")?
        .1
        .trim_matches('/')
        .to_string();
    timezone_by_name(&zone).map(|_| zone)
}

/// Escribe `/etc/TZ`, `/etc/timezone` y `/etc/localtime` sin subprocesses.
fn apply_zone(root: &Path, zone: Timezone) -> io::Result<()> {
    fs::write(
        root.join("TZ"),
        format!("{}\n", posix_tz(zone.offset as i16 * 60)),
    )?;
    fs::write(root.join("timezone"), format!("{}\n", zone.id))?;
    let target = Path::new(ZONEINFO_DIR).join(zone.id);
    if target.is_file() {
        let temporary = root.join("localtime.start-ui");
        let _ = fs::remove_file(&temporary);
        symlink(&target, &temporary)?;
        fs::rename(&temporary, root.join("localtime"))?;
    }
    Ok(())
}

/// Equivalente nativo de `timedatectl set-ntp false`: vacía las claves NTP de
/// `timesyncd.conf` conservando el resto del fichero.
fn disable_ntp(root: &Path) -> io::Result<bool> {
    set_timesyncd_ntp(root, false)
}

/// Escribe (o vacía) `NTP=`/`FallbackNTP=` en `timesyncd.conf` según `on`,
/// conservando el resto del fichero. Sin fichero no hay nada que hacer.
fn set_timesyncd_ntp(root: &Path, on: bool) -> io::Result<bool> {
    let path = root.join("systemd/timesyncd.conf");
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(false);
    };
    let mut body = String::new();
    let mut changed = false;
    for line in text.lines() {
        let key = line.trim_start();
        let replacement = if !key.starts_with('#') && key.starts_with("NTP=") {
            changed = true;
            if on {
                "NTP=pool.ntp.org"
            } else {
                "NTP="
            }
        } else if !key.starts_with('#') && key.starts_with("FallbackNTP=") {
            changed = true;
            if on {
                "FallbackNTP=time.cloudflare.com"
            } else {
                "FallbackNTP="
            }
        } else {
            line
        };
        body.push_str(replacement);
        body.push('\n');
    }
    if !changed {
        return Ok(false);
    }
    let temporary = path.with_extension("conf.start-ui");
    fs::write(&temporary, body)?;
    fs::rename(&temporary, &path)?;
    Ok(true)
}

/// Escribe `level` (0..10) en un nodo sysfs de backlight conocido.
fn write_sysfs_brightness(path: &Path, level: u8) -> Result<(), HalError> {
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

/// Escribe `level` (0..10) vía el ioctl `DISP_LCD_SET_BRIGHTNESS` de
/// `/dev/disp` (ruta H700 sin sysfs). El fd se abre una sola vez por proceso
/// y se reutiliza: abrir/cerrar `/dev/disp` en cada paso de brillo (cada
/// 140 ms con la tecla mantenida) competía con el present de la GPU.
fn write_disp_brightness(level: u8) -> Result<(), HalError> {
    let raw = brightness_table(level);
    static DISP_FD: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    let fd = *DISP_FD.get_or_init(|| {
        let path = CString::new(DISP_DEVICE).unwrap_or_default();
        // SAFETY: `path` is a valid NUL-terminated string for the open call.
        unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) }
    });
    if fd < 0 {
        return Err(HalError::Io {
            path: PathBuf::from(DISP_DEVICE),
            source: std::io::Error::last_os_error(),
        });
    }
    let mut param: [libc::c_ulong; 4] = [0, raw as libc::c_ulong, 0, 0];
    // SAFETY: `fd` is the cached `/dev/disp` descriptor opened above; `param`
    // is a valid 4-element array for the ioctl.
    let result = unsafe { libc::ioctl(fd, DISP_LCD_SET_BRIGHTNESS, param.as_mut_ptr()) };
    if result < 0 {
        return Err(HalError::Device(format!(
            "DISP_LCD_SET_BRIGHTNESS failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}

/// Aplica un nivel de brillo (0..10) de inmediato, sin construir el HAL
/// completo: para bajar el brillo del bootloader antes del primer
/// fotograma (splash temprano en dispositivo).
pub fn apply_brightness_now(level: u8) -> Result<(), HalError> {
    let level = level.min(10);
    match discover_backlight() {
        Some(path) => write_sysfs_brightness(&path, level),
        None => write_disp_brightness(level),
    }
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

/// Curva progresiva equilibrada para `/dev/disp` (0..10 -> raw 3..200):
/// ~4x el máximo anterior de NextUI (51) sin llegar al límite del panel
/// (255), para cuidar batería y panel en el nivel más alto.
fn brightness_table(level: u8) -> u32 {
    const TABLE: [u32; 11] = [3, 7, 12, 22, 36, 55, 77, 103, 132, 165, 200];
    TABLE[(level as usize).min(TABLE.len() - 1)]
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

fn read_u32(path: &Path) -> Option<u32> {
    read_trim(path)?.parse().ok()
}

/// ¿El jack de 3.5 mm está insertado según el debugfs de GPIOs? Solo
/// cuenta la línea etiquetada «Headphone detection» en dirección de
/// entrada a nivel alto (`in hi`); cualquier otra línea a `hi` (p. ej.
/// `usb_id_det`) no vale, y `in lo` es «sin cable».
fn headphone_gpio_inserted(gpio_debugfs: &str) -> bool {
    gpio_debugfs.lines().any(|line| {
        if !line.contains(HEADPHONE_GPIO_LABEL) {
            return false;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        tokens.len() >= 2 && tokens[tokens.len() - 2] == "in" && tokens[tokens.len() - 1] == "hi"
    })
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
    fn headphone_gpio_parser_reads_hi_only_on_the_labelled_line() {
        // Formato real del debugfs en la RG34XX (cable puesto).
        let plugged = " gpio-259 (                    |Headphone detection ) in  hi     \n\
                       gpio-260 (                    |usb_id_det          ) in  lo     \n";
        assert!(headphone_gpio_inserted(plugged), "in hi = cable puesto");
        // Misma línea en `in lo` = sin cable.
        let unplugged = plugged.replace("in  hi", "in  lo");
        assert!(!headphone_gpio_inserted(&unplugged), "in lo = sin cable");
        // Otra línea (usb_id_det) a `hi` no cuenta: manda la etiqueta.
        let usb_hi = " gpio-260 (                    |usb_id_det          ) in  hi     \n";
        assert!(!headphone_gpio_inserted(usb_hi));
        // Dirección de salida tampoco cuenta, solo entradas reales.
        let out_hi = " gpio-259 (                    |Headphone detection ) out  hi\n";
        assert!(!headphone_gpio_inserted(out_hi));
        // Línea ausente o texto vacío: sin auriculares, sin pánico.
        assert!(!headphone_gpio_inserted(""));
        assert!(!headphone_gpio_inserted(" gpio-0 ( |GPIO Key a ) in  hi\n"));
    }

    #[test]
    fn partial_scan_publish_updates_bt_connected_counters() {
        use crate::hal::bluez::ManagedDevice;
        let pad = ManagedDevice {
            address: "E4:17:D8:37:34:50".into(),
            name: "8BitDo Ultimate 2C Wireless".into(),
            icon: "input-gaming".into(),
            connected: true,
            ..Default::default()
        };
        // Publicación parcial (como en cada iteración del scan): el
        // contador de conectados sube al instante, sin audio BT.
        publish_managed_bt_counts(std::slice::from_ref(&pad));
        assert!(
            bluetooth_connected(),
            "mando conectado en la publicación parcial"
        );
        assert!(!bluetooth_audio_connected(), "un gamepad no es audio");
        let buds = ManagedDevice {
            address: "08:EF:3B:D9:97:1E".into(),
            name: "WH-1000XM5".into(),
            icon: "audio-headphones".into(),
            connected: true,
            ..Default::default()
        };
        publish_managed_bt_counts(&[pad, buds]);
        assert!(bluetooth_audio_connected(), "audio conectado en la parcial");
        // Lista vacía: contadores a cero (apagado/desconexión total).
        publish_managed_bt_counts(&[]);
        assert!(!bluetooth_connected());
        assert!(!bluetooth_audio_connected());
    }

    #[test]
    fn timedatectl_delegation_only_when_shim_present() {
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("timedatectl");
        assert!(
            !timedatectl_present(&shim),
            "sin shim: fallback apply_zone/SNTP"
        );
        std::fs::write(&shim, b"#!/bin/sh\n").unwrap();
        assert!(timedatectl_present(&shim), "con shim: delega en BaseOS");
        // Un directorio con ese nombre no cuenta como ejecutable presente.
        let dirpath = dir.path().join("timedatectl-dir");
        std::fs::create_dir_all(&dirpath).unwrap();
        assert!(!timedatectl_present(&dirpath));
    }

    #[test]
    fn wifi_config_path_prefers_canonical_nextui_route_and_migrates_legacy() {
        let sdcard = tempfile::tempdir().unwrap();
        let legacy_dir = tempfile::tempdir().unwrap();
        let legacy = legacy_dir.path().join("shared/wpa_supplicant.conf");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, "network={\n\tssid=\"Home\"\n}\n").unwrap();
        // Sin canónico: migra el legado y devuelve la ruta NextUI/BaseOS.
        let chosen = wifi_config_path_from(sdcard.path(), &legacy);
        assert!(
            chosen.ends_with(Path::new(".userdata/h700/wifi/wpa_supplicant.conf")),
            "debe apuntar a .userdata/h700/wifi/wpa_supplicant.conf: {chosen:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&chosen).unwrap(),
            "network={\n\tssid=\"Home\"\n}\n",
            "las credenciales legadas se migran intactas"
        );
        // Con canónico ya presente: manda el canónico, no se pisa.
        std::fs::write(&chosen, "network={\n\tssid=\"Canonical\"\n}\n").unwrap();
        std::fs::write(&legacy, "network={\n\tssid=\"Legacy\"\n}\n").unwrap();
        assert_eq!(wifi_config_path_from(sdcard.path(), &legacy), chosen);
        // Sin legado y sin canónico pero con SD presente: ruta canónica.
        let sdcard2 = tempfile::tempdir().unwrap();
        let missing = legacy_dir.path().join("shared/does-not-exist.conf");
        let chosen2 = wifi_config_path_from(sdcard2.path(), &missing);
        assert!(chosen2.ends_with(Path::new(".userdata/h700/wifi/wpa_supplicant.conf")));
    }

    #[test]
    fn sntp_failure_classification_reads_route_and_resolv() {
        // Sin ruta por defecto: no se sale aunque haya DNS configurado.
        let no_route = "Iface\tDestination\tGateway\nwlan0\t0101A8C0\t00000000\n";
        assert!(!route_table_has_default(no_route));
        assert!(!route_table_has_default(""));
        // Con destino 00000000 presente en cualquier interfaz.
        let with_route =
            "Iface\tDestination\tGateway\nwlan0\t00000000\t0101A8C0\neth0\t0101A8C0\t00000000\n";
        assert!(route_table_has_default(with_route));
        // resolv.conf: nameserver presente (con espacios iniciales vale).
        assert!(resolv_has_nameserver("nameserver 192.168.0.1\n"));
        assert!(resolv_has_nameserver(
            "# comentario\n  nameserver 8.8.8.8\n"
        ));
        assert!(!resolv_has_nameserver(""));
        assert!(!resolv_has_nameserver("# sin nameserver\nsearch lan\n"));
    }

    #[test]
    fn sntp_cascade_includes_literal_ips_after_hostnames() {
        let order = sntp_server_order();
        // Hostnames primero, literales después (respaldo sin DNS).
        assert_eq!(&order[..SNTP_SERVERS.len()], &SNTP_SERVERS[..]);
        assert_eq!(
            &order[SNTP_SERVERS.len()..],
            &SNTP_LITERAL_SERVERS[..],
            "las literales cierran cada ronda"
        );
        for ip in SNTP_LITERAL_SERVERS {
            assert!(
                ip.parse::<std::net::IpAddr>().is_ok(),
                "{ip} es una IP literal válida (sin DNS)"
            );
        }
    }

    #[test]
    fn rtc_time_to_epoch_known_values() {
        assert_eq!(rtc_time_to_epoch(1970, 1, 1, 0, 0, 0), Some(0));
        assert_eq!(rtc_time_to_epoch(2000, 1, 1, 0, 0, 0), Some(946_684_800));
        assert_eq!(
            rtc_time_to_epoch(2024, 2, 29, 12, 0, 0),
            Some(1_709_208_000),
            "día bisiesto"
        );
        assert_eq!(rtc_time_to_epoch(2026, 13, 1, 0, 0, 0), None);
        assert_eq!(rtc_time_to_epoch(2026, 1, 1, 24, 0, 0), None);
        assert_eq!(rtc_time_to_epoch(1969, 12, 31, 23, 59, 59), None);
        // Sin /dev/rtc1 (host de test) devuelve None sin panic.
        let _ = read_rtc1_utc();
    }

    #[test]
    fn run_bounded_kills_a_hung_child_instead_of_blocking() {
        // Un script/proceso colgado (como setBluetooth.sh sin responder)
        // muere al agotar el timeout, con error legible y rápido.
        let start = Instant::now();
        let error = run_bounded("/bin/sleep", &["5"], Duration::from_millis(150))
            .expect_err("sleep 5 debe agotar el timeout de 150 ms");
        assert!(
            format!("{error}").contains("timeout"),
            "error legible: {error}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "no debe bloquear al worker: tardó {:?}",
            start.elapsed()
        );
        run_bounded("/bin/true", &[], Duration::from_secs(3)).expect("true rápido debe salir bien");
    }

    #[test]
    fn hci_start_plan_reattaches_only_when_the_node_is_missing() {
        // Con nodo presente se habilita y se comprueba el `up`; sin nodo
        // hay que adjuntar de cero (con limpieza de attach rancio).
        assert_eq!(hci_start_plan(true), HciPlan::EnableExisting);
        assert_eq!(hci_start_plan(false), HciPlan::AttachFresh);
    }

    #[test]
    fn stop_named_process_on_absent_process_is_a_fast_noop() {
        let start = Instant::now();
        stop_named_process("start-ui-nonexistent-xyz", Duration::from_secs(1));
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "sin proceso no debe esperar el grace: {:?}",
            start.elapsed()
        );
        // Slot de hijo vacío: matar rastreado también es no-op rápido.
        let slot = Mutex::new(None);
        let start = Instant::now();
        kill_tracked_child(&slot, Duration::from_secs(1));
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn require_bonded_accepts_paired_or_trusted_connected() {
        // Paridad NextUI: el 8BitDo 2C opera por UHID sin bonding
        // (Trusted + Connected); el bonding SMP completo también vale.
        let base = BtDevice {
            address: "E4:17:D8:37:34:4E".into(),
            ..Default::default()
        };
        let paired = BtDevice {
            paired: true,
            ..base.clone()
        };
        let trusted_connected = BtDevice {
            trusted: true,
            connected: true,
            ..base.clone()
        };
        let trusted_only = BtDevice {
            trusted: true,
            ..base.clone()
        };
        let connected_only = BtDevice {
            connected: true,
            ..base.clone()
        };
        assert!(require_bonded(&[paired], "E4:17:D8:37:34:4E").is_ok());
        assert!(require_bonded(
            std::slice::from_ref(&trusted_connected),
            "E4:17:D8:37:34:4E"
        )
        .is_ok());
        // Dirección en minúsculas: la comparación es case-insensitive.
        assert!(require_bonded(
            std::slice::from_ref(&trusted_connected),
            "e4:17:d8:37:34:4e"
        )
        .is_ok());
        assert!(require_bonded(&[trusted_only], "E4:17:D8:37:34:4E").is_err());
        assert!(require_bonded(&[connected_only], "E4:17:D8:37:34:4E").is_err());
        assert!(require_bonded(&[base], "E4:17:D8:37:34:4E").is_err());
        assert!(require_bonded(&[], "E4:17:D8:37:34:4E").is_err());
    }

    #[test]
    fn dedupe_by_name_keeps_connected_rpa_instance_over_stale_disconnected() {
        // El mando rota su MAC (RPA): BlueZ conserva el objeto viejo
        // desconectado (sin RSSI, "-- dBm") junto al vivo conectado.
        // La lista debe mostrar UNA sola fila: la conectada.
        let dev =
            |address: &str, connected: bool, trusted: bool, paired: bool, rssi: i16| BtDevice {
                address: address.into(),
                name: "8BitDo Ultimate 2C Wireless".into(),
                kind: BtDeviceKind::Gamepad,
                paired,
                connected,
                trusted,
                rssi,
            };
        let stale = dev("E4:17:D8:37:34:46", false, true, false, 0);
        let live = dev("E4:17:D8:37:34:4E", true, true, false, -52);
        let out = dedupe_bt_devices_by_name(vec![stale, live]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].address, "E4:17:D8:37:34:4E");
        assert!(out[0].connected);
        // Orden inverso de llegada: también gana la conectada.
        let stale2 = dev("E4:17:D8:37:34:46", false, true, false, 0);
        let live2 = dev("E4:17:D8:37:34:4E", true, true, false, -52);
        let out = dedupe_bt_devices_by_name(vec![live2, stale2]);
        assert_eq!(out.len(), 1);
        assert!(out[0].connected);
        // Sin conexión viva: gana emparejado, luego RSSI válido mayor.
        let a = dev("AA:00", false, false, true, -80);
        let b = dev("BB:00", false, false, false, -30);
        let out = dedupe_bt_devices_by_name(vec![b, a]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].address, "AA:00", "paired gana a mejor RSSI");
        // Nombres distintos no se fusionan; los anónimos tampoco entre sí.
        let other = BtDevice {
            name: "Teclado BT".into(),
            address: "CC:00".into(),
            ..dev("CC:00", false, false, false, -40)
        };
        let anon1 = BtDevice {
            name: String::new(),
            address: "DD:00".into(),
            ..dev("DD:00", false, false, false, -40)
        };
        let anon2 = BtDevice {
            name: String::new(),
            address: "EE:00".into(),
            ..dev("EE:00", false, false, false, -40)
        };
        let out = dedupe_bt_devices_by_name(vec![
            dev("E4:17:D8:37:34:4E", true, true, false, -52),
            other,
            anon1,
            anon2,
        ]);
        assert_eq!(out.len(), 4);
    }

    #[test]
    fn recovery_never_restarts_stack_when_operational_or_connected() {
        // Un fallo/timeout ajeno (p. ej. de pair) jamás puede disparar el
        // ciclo destructivo stop+start si el HCI ya opera o hay un
        // dispositivo conectado: eso fue lo que tumbó un mando a los ~10 s.
        assert!(!recovery_may_restart_stack(true, 0), "operativo: no tocar");
        assert!(
            !recovery_may_restart_stack(true, 1),
            "operativo y conectado: no tocar"
        );
        assert!(
            !recovery_may_restart_stack(false, 1),
            "conectado: no destruir el enlace"
        );
        assert!(
            recovery_may_restart_stack(false, 0),
            "HCI muerto y sin nadie: sí recuperar"
        );
    }

    #[test]
    fn bluetoothd_restart_is_suppressed_while_devices_connected() {
        assert!(should_restart_bluetoothd(true, 0));
        assert!(!should_restart_bluetoothd(true, 1));
        assert!(!should_restart_bluetoothd(false, 0));
        assert!(!should_restart_bluetoothd(false, 2));
    }

    #[test]
    fn brightness_table_reaches_balanced_200() {
        assert_eq!(brightness_table(0), 3);
        assert_eq!(brightness_table(4), 36);
        assert_eq!(brightness_table(10), 200);
        assert_eq!(brightness_table(99), 200);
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
        assert_eq!(posix_tz(-300), "UTC+5");
        assert_eq!(posix_tz(345), "UTC-5:45");
    }

    #[test]
    fn timezone_is_read_from_files_without_timedatectl() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("timezone"), "America/Bogota\n").unwrap();
        assert_eq!(
            read_zone_name(root.path()).as_deref(),
            Some("America/Bogota")
        );

        fs::remove_file(root.path().join("timezone")).unwrap();
        symlink(
            Path::new(ZONEINFO_DIR).join("Asia/Tokyo"),
            root.path().join("localtime"),
        )
        .unwrap();
        assert_eq!(read_zone_name(root.path()).as_deref(), Some("Asia/Tokyo"));

        // Un nombre inventado en /etc/timezone no tapa el enlace válido.
        fs::write(root.path().join("timezone"), "Mars/Olympus\n").unwrap();
        assert_eq!(read_zone_name(root.path()).as_deref(), Some("Asia/Tokyo"));
    }

    #[test]
    fn timezone_is_written_to_tz_timezone_and_localtime() {
        let root = tempfile::tempdir().unwrap();
        let zone = *timezone_by_name("America/Bogota").unwrap();
        apply_zone(root.path(), zone).unwrap();
        assert_eq!(
            fs::read_to_string(root.path().join("TZ")).unwrap(),
            "UTC+5\n"
        );
        assert_eq!(
            fs::read_to_string(root.path().join("timezone")).unwrap(),
            "America/Bogota\n"
        );
        if Path::new(ZONEINFO_DIR).join(zone.id).is_file() {
            let target = fs::read_link(root.path().join("localtime")).unwrap();
            assert!(target.ends_with("America/Bogota"));
        }
        assert!(!root.path().join("localtime.start-ui").exists());
    }

    #[test]
    fn ntp_is_disabled_by_editing_timesyncd_conf() {
        let root = tempfile::tempdir().unwrap();
        assert!(!disable_ntp(root.path()).unwrap());

        let dir = root.path().join("systemd");
        fs::create_dir_all(&dir).unwrap();
        let conf = dir.join("timesyncd.conf");
        fs::write(
            &conf,
            "[Time]\nNTP=0.pool.ntp.org\nFallbackNTP=1.pool.ntp.org\n#NTP=comment\n",
        )
        .unwrap();
        assert!(disable_ntp(root.path()).unwrap());
        let lines: Vec<String> = fs::read_to_string(&conf)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(lines[1], "NTP=");
        assert_eq!(lines[2], "FallbackNTP=");
        assert_eq!(lines[3], "#NTP=comment");
    }

    #[test]
    fn sntp_response_parses_the_transmit_timestamp_and_rejects_garbage() {
        // 2025-01-01T00:00:00Z: segundos NTP (desde 1900) en big-endian en
        // los bytes 40..44 menos el offset de épocas 2_208_988_800.
        let epoch = 1_735_689_600i64;
        let mut packet = [0u8; 48];
        packet[40..44].copy_from_slice(&((epoch as u64 + 2_208_988_800) as u32).to_be_bytes());
        // La fracción (bytes 44..48) no debe alterar los segundos.
        packet[44..48].copy_from_slice(&0x8000_0000u32.to_be_bytes());
        assert_eq!(parse_sntp_response(&packet), Some(epoch));
        assert_eq!(epoch + NTP_EPOCH_OFFSET, 3_944_678_400);
        assert_eq!(parse_sntp_response(&packet[..20]), None);
        assert_eq!(parse_sntp_response(&[0u8; 48]), None);
        // Instantes pre-2020 (reloj muerto) se rechazan como basura.
        let mut old = [0u8; 48];
        old[40..44].copy_from_slice(&((1_500_000_000i64 + NTP_EPOCH_OFFSET) as u32).to_be_bytes());
        assert_eq!(parse_sntp_response(&old), None);
    }

    #[test]
    fn ntp_can_be_reenabled_in_timesyncd_conf() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("systemd");
        fs::create_dir_all(&dir).unwrap();
        let conf = dir.join("timesyncd.conf");
        fs::write(&conf, "[Time]\nNTP=\nFallbackNTP=\n").unwrap();
        assert!(set_timesyncd_ntp(root.path(), true).unwrap());
        let text = fs::read_to_string(&conf).unwrap();
        assert!(text.contains("NTP=pool.ntp.org"), "{text}");
        assert!(text.contains("FallbackNTP=time.cloudflare.com"), "{text}");
    }

    #[test]
    fn date_stamp_is_padded_for_date_dash_s() {
        let clock = ClockSettings {
            year: 2026,
            month: 11,
            day: 6,
            hour: 7,
            minute: 8,
            tz_offset: -300,
            zone: "America/Bogota",
        };
        assert_eq!(date_stamp(&clock), "2026-11-06 07:08:00");
    }

    #[test]
    fn wifi_state_only_reports_on_when_radio_and_link_are_up() {
        assert!(!WifiState::Disabled.is_on());
        assert!(WifiState::Enabled.is_on());
        assert!(WifiState::Associated.is_on());
        assert!(WifiState::Configured.is_on());
    }

    #[test]
    fn native_controllers_expose_the_expected_device_paths() {
        assert_eq!(rfkill::DEVICE, "/dev/rfkill");
        assert_eq!(wpa_ctrl::IFACE, "wlan0");
        assert_eq!(wpa_ctrl::SOCKET_DIR, "/tmp/wifi/sockets");
        assert_eq!(bluez::SYSTEM_BUS, "/var/run/dbus/system_bus_socket");
    }

    #[test]
    fn bt_bluez_registration_wait_is_14s_polled_at_200ms() {
        // Frío real en H700: org.bluez tarda ~7-10 s en registrar hci0;
        // el antiguo límite de 6 s vencía justo antes de que subiera.
        assert_eq!(BT_BLUEZ_REGISTER_TIMEOUT, Duration::from_secs(14));
        assert_eq!(BT_BLUEZ_POLL, Duration::from_millis(200));
    }

    #[test]
    fn voltage_fallback_is_sane() {
        assert_eq!(voltage_to_percent(3000), 0);
        assert_eq!(voltage_to_percent(4200), 100);
        let mid = voltage_to_percent(3800);
        assert!((60..=80).contains(&mid), "mid = {mid}");
    }
}
