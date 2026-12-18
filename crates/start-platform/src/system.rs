//! Clean reset and power-off for the device backend.
//!
//! Blindada tras el cuelgue real «Reset deja la consola en negro hasta
//! forzar el botón»: la secuencia (patrón `slot` + `reboot_next` de
//! NextUI para H700) deja traza en tmpfs, bloquea SIGTERM/SIGINT/SIGHUP
//! para que el `rcK` de BusyBox no nos mate a mitad, vacía con timeouts
//! acotados (sync en hilo auxiliar, unload del módulo Wi-Fi `8821cs`),
//! desmonta la SD con `MNT_DETACH`, libera stdout/stderr y solo entonces
//! ejecuta la escalera final acotada: syscall directa del kernel →
//! `busybox <cmd> -f` (3 s) → shim `/sbin` (3 s), con gracia total de
//! ~10 s antes de devolver error y restaurar la UI. Para PowerOff se
//! ejecuta además la secuencia PMIC AXP2202 de NextUI (el handler
//! genérico axp20x escribe el registro `0x32`, que en el AXP2202 no
//! apaga los raíles: pantalla negra con la consola «encendida»).

use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use std::ffi::CString;
use std::fs;
#[cfg(any(feature = "device", target_os = "linux"))]
use std::path::PathBuf;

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
/// Nodo sysfs del motor de vibración interno (AXP2202). Mismo path que
/// `RUMBLE_PATH` de NextUI (`h700/platform/platform.c`).
pub const RUMBLE_PATH: &str = "/sys/class/power_supply/axp2202-battery/moto";

static RUMBLE_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// ¿Hay que escribir al nodo para pasar de `prev` a `next`? Solo si el
/// estado cambia (deduplicación idéntica a `PLAT_setRumble` de NextUI
/// consumido por su `VIB_thread`, que solo llama al cambiar la fuerza).
fn rumble_should_write(prev: bool, next: bool) -> bool {
    prev != next
}

/// Escribe `"1"`/`"0"` en el motor interno solo cuando cambia el estado
/// (deduplicado). Espejo de `PLAT_setRumble(strength)` de NextUI con su
/// umbral exacto `strength > 0` ya resuelto por el llamante. Best-effort:
/// un fallo de escritura no marca el estado, así que la próxima llamada
/// reintenta. Sin el feature `device` solo se mueve el testigo lógico.
pub fn set_rumble_motor(on: bool) {
    if !rumble_should_write(RUMBLE_ON.load(std::sync::atomic::Ordering::Relaxed), on) {
        return;
    }
    #[cfg(feature = "device")]
    {
        let text = if on { "1" } else { "0" };
        match fs::write(RUMBLE_PATH, text) {
            Ok(()) => {}
            Err(error) => {
                log::warn!("rumble motor write to {RUMBLE_PATH} failed: {error}");
                return;
            }
        }
    }
    RUMBLE_ON.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Parada limpia del motor (`"0"` deduplicado): menú in-game, suspensión
/// y salida de sesión.
pub fn stop_rumble_motor() {
    set_rumble_motor(false);
}

/// Estado lógico actual del motor (última escritura aceptada).
pub fn rumble_motor_is_on() -> bool {
    RUMBLE_ON.load(std::sync::atomic::Ordering::Relaxed)
}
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

/// Contenido para limpiar la alarma RTC (`wakealarm`): epoch 0 con salto
/// de línea, el formato que aceptan los drivers RTC de sysfs.
pub const WAKEALARM_CLEAR: &str = "0\n";

/// Formato de escritura de `wakealarm`: epoch en segundos + `\n`.
pub fn format_wakealarm(epoch_secs: i64) -> String {
    format!("{epoch_secs}\n")
}

/// Resultado de volver de una suspensión `mem`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuspendOutcome {
    /// Despertar manual (o sin alarma programada): restaurar pantalla/radios.
    Awake,
    /// Despertar por `wakealarm` con el plazo ya vencido: **no** restaurar
    /// el display; el llamador apaga directamente con la pantalla en negro.
    DeadlineReached,
}

/// Decide el resultado al despertar según la alarma programada y la hora
/// actual (mismo margen ±3 s que `auto_power_off_expired`).
pub fn suspend_outcome_after_wake(deadline: Option<i64>, now_secs: i64) -> SuspendOutcome {
    match deadline {
        Some(alarm) if auto_power_off_expired(alarm, now_secs) => SuspendOutcome::DeadlineReached,
        _ => SuspendOutcome::Awake,
    }
}

pub fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Uso de un volumen a partir de bytes totales y disponibles para el
/// usuario: `(porcentaje usado 0..=100, etiqueta de espacio libre)` con
/// formato `34.1 GB`/`850.0 MB`/`512 KB` (un decimal en GB/MB). Total 0
/// (volumen no legible) → `(0, "--")`.
pub fn storage_usage(total_bytes: u64, available_bytes: u64) -> (u8, String) {
    if total_bytes == 0 {
        return (0, "--".to_string());
    }
    let available = available_bytes.min(total_bytes);
    let used = total_bytes - available;
    // Entero con redondeo mitad-hacia-arriba (u128: sin desbordar).
    let percent = ((used as u128 * 100 + total_bytes as u128 / 2) / total_bytes as u128) as u8;
    (percent.min(100), format_free_bytes(available))
}

fn format_free_bytes(bytes: u64) -> String {
    const GB: u64 = 1_000_000_000;
    const MB: u64 = 1_000_000;
    const KB: u64 = 1_000;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{} KB", bytes / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Espacio total/disponible de `path` vía `statvfs` (solo Linux):
/// `f_bavail × f_frsize` disponible para el usuario sobre
/// `f_blocks × f_frsize` total. `None` en escritorio o si la ruta no
/// está montada. Pensado para consultas puntuales (entrar en About),
/// nunca en bucle.
#[cfg(target_os = "linux")]
pub fn path_storage_usage(path: &std::path::Path) -> Option<(u8, String)> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs rellena la estructura en caso de éxito (rc == 0).
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let total = (stat.f_blocks as u64).saturating_mul(stat.f_frsize as u64);
    let available = (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64);
    Some(storage_usage(total, available))
}

#[cfg(not(target_os = "linux"))]
pub fn path_storage_usage(_path: &std::path::Path) -> Option<(u8, String)> {
    None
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
    let _ = fs::write(WAKEALARM_PATH, WAKEALARM_CLEAR);
    if let Err(error) = fs::write(WAKEALARM_PATH, format_wakealarm(alarm)) {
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
    let _ = fs::write(WAKEALARM_PATH, WAKEALARM_CLEAR);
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

/// Suspend to RAM. `wake_at_epoch` es la alarma RTC de Auto Power Off ya
/// calculada: se (re)programa en `/sys/class/rtc/rtc0/wakealarm` justo
/// antes de escribir `"mem"` para que el kernel despierte solo al vencer
/// el plazo (sin alarma, dormiría indefinidamente hasta pulsar Power).
///
/// Al despertar se comprueba el plazo **antes** de restaurar nada: si
/// venció (`DeadlineReached`), el guard queda desarmado y el display/LED
/// siguen apagados para apagar directo sin encender la pantalla. Si fue
/// despertar manual (`Awake`), la alarma se cancela y el guard restaura
/// display/LED/radios al salir. El escritorio no toca hardware.
#[cfg(feature = "device")]
pub fn suspend(brightness: u8, wake_at_epoch: Option<i64>) -> io::Result<SuspendOutcome> {
    // Armed before the first write so an error during preparation still
    // restores blank, LEDs, brightness and radios.
    let mut restore = SuspendGuard::new(brightness);

    set_raw_brightness(0);
    write_optional(FB_BLANK_PATH, "1");
    write_optional(WORK_LED_PATH, "0");
    write_optional(MCU_PWR_PATH, "0");
    // NextUI stops Wi-Fi before suspending (skeleton bin/suspend: antes de
    // `mem`) so the RTW driver never sleeps mid-association; the guard's
    // `restore_radios` re-applies the saved intent on wake.
    stop_wifi_before_suspend();
    // Super Standby. Non-SP kernels do not expose the attribute and already
    // suspend the USB controller fully, so this write is best-effort.
    write_optional(OS_SLEEP_PATH, "16");

    sync_storage();
    // Alarma RTC justo antes de mem: limpia primero ("0\n") y programa el
    // epoch del deadline (leído del RTC del kernel / reloj del sistema).
    if let Some(epoch) = wake_at_epoch {
        let _ = fs::write(WAKEALARM_PATH, WAKEALARM_CLEAR);
        match fs::write(WAKEALARM_PATH, format_wakealarm(epoch)) {
            Ok(()) => log::info!("H700 suspend: wakealarm programmed for epoch {epoch}"),
            Err(error) => log::warn!("H700 suspend: cannot program wakealarm: {error}"),
        }
    }
    if let Err(error) = write_suspend_state() {
        // No llegamos a dormir: la alarma recién programada se cancela.
        cancel_wakealarm();
        return Err(error);
    }

    let outcome =
        suspend_outcome_after_wake(wake_at_epoch, rtc_since_epoch().unwrap_or_else(now_epoch));
    match outcome {
        SuspendOutcome::DeadlineReached => {
            // Sin restaurar display/LED/radios: el llamador apaga ya.
            restore.armed = false;
            log::info!("H700 suspend: wakealarm deadline reached; staying dark for power-off");
        }
        SuspendOutcome::Awake => {
            // Despertar manual antes del plazo: cancelar la alarma RTC;
            // el guard restaura el hardware al salir de esta función.
            cancel_wakealarm();
            log::info!("H700 suspend: awake, restoring display and radios");
        }
    }
    Ok(outcome)
    // `restore` cae aquí: restaura solo si sigue armado (Awake o error).
}

#[cfg(not(feature = "device"))]
pub fn suspend(brightness: u8, _wake_at_epoch: Option<i64>) -> io::Result<SuspendOutcome> {
    log::warn!(
        "system::suspend is a desktop no-op (brightness={brightness}); no hardware was touched"
    );
    Ok(SuspendOutcome::Awake)
}

/// Restaura display/LED/radios tras una suspensión cuyo guard quedó
/// desarmado (deadline RTC con apagado fallido): mismo paso que hace
/// `SuspendGuard::drop` en el camino normal. No-op en escritorio.
#[cfg(feature = "device")]
pub fn restore_after_suspend(brightness: u8) {
    restore_suspended_hardware(brightness);
}

#[cfg(not(feature = "device"))]
pub fn restore_after_suspend(_brightness: u8) {}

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

/// Paso de restauración compartido por el guard RAII y por
/// `restore_after_suspend` (camino de deadline con apagado fallido).
#[cfg(feature = "device")]
fn restore_suspended_hardware(brightness: u8) {
    write_optional(MCU_PWR_PATH, "1");
    write_optional(WORK_LED_PATH, "1");
    write_optional(FB_BLANK_PATH, "0");

    if let Err(error) = restore_brightness(brightness) {
        log::warn!("cannot restore brightness after suspend: {error}");
    }
    restore_radios();
}

#[cfg(feature = "device")]
impl Drop for SuspendGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        restore_suspended_hardware(self.brightness);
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

/// Apaga el Wi-Fi antes de suspender solo si la intención guardada lo tenía
/// encendido (espejo de NextUI); `restore_radios` lo reactivará al despertar.
#[cfg(feature = "device")]
fn stop_wifi_before_suspend() {
    let Some(settings) = UserSettings::load(&userdata_dir()) else {
        return;
    };
    if !settings.wifi {
        return;
    }
    let mut hal = LinuxHal::new();
    if let Err(error) = hal.set_wifi(false) {
        log::warn!("cannot stop Wi-Fi before suspend: {error}");
    }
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

/// Shim estándar de BaseOS (BusyBox sin `-f`): último peldaño de la
/// escalera, por si la syscall directa y `busybox -f` fallaran.
pub fn power_command(action: PowerAction) -> &'static str {
    match action {
        PowerAction::Reset => "/sbin/reboot",
        PowerAction::PowerOff => "/sbin/poweroff",
    }
}

/// Traza del apagado/reinicio en tmpfs (nunca en la SD: puede estar
/// desmontada). Sin buffer + `sync_all` por línea, patrón NextUI.
pub const POWER_TRACE_PATH: &str = "/tmp/startui-power.txt";
/// Timeout de cada `sync` acotado de la preparación.
const SYNC_TIMEOUT: Duration = Duration::from_secs(5);
/// Módulo Wi-Fi del H700 que `slot` descarga antes de reiniciar/apagar:
/// si sigue cargado, el reinicio puede colgarse esperando al driver.
const WIFI_MODULE: &str = "8821cs";
/// Espera máxima a que `rmmod` complete.
const WIFI_UNLOAD_TIMEOUT: Duration = Duration::from_secs(5);
/// Cadencia de sondeo de `rmmod` mientras se espera.
const WIFI_UNLOAD_POLL: Duration = Duration::from_millis(50);
/// Timeout de cada peldaño de la escalera final lanzado como proceso.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
/// Presupuesto total de gracia de la escalera antes de devolver error.
const LADDER_GRACE: Duration = Duration::from_secs(10);

/// Registros AXP2202 (nombres del BSP de Allwinner): el control de
/// apagado vive en 0x27, no en el 0x32 genérico de axp20x.
#[cfg(target_os = "linux")]
const AXP_I2C_ADDR: u8 = 0x34;
#[cfg(target_os = "linux")]
const AXP_FALLBACK_DEVICE: &str = "/dev/i2c-5";
#[cfg(target_os = "linux")]
const AXP_IRQ_EN_FIRST: u8 = 0x40;
#[cfg(target_os = "linux")]
const AXP_IRQ_EN_LAST: u8 = 0x44;
#[cfg(target_os = "linux")]
const AXP_IRQ_STATE_FIRST: u8 = 0x48;
#[cfg(target_os = "linux")]
const AXP_IRQ_STATE_LAST: u8 = 0x4C;
#[cfg(target_os = "linux")]
const AXP_PWROFF_EN: u8 = 0x22;
#[cfg(target_os = "linux")]
const AXP_PWROFF_EN_VALUE: u8 = 0x0A;
#[cfg(target_os = "linux")]
const AXP_SOFT_PWROFF: u8 = 0x27;
#[cfg(target_os = "linux")]
const AXP_SOFT_PWROFF_VALUE: u8 = 0x01;

/// Añade una línea a la traza de tmpfs (best-effort, nunca bloqueante
/// más allá del `sync_all` de la propia línea en tmpfs).
fn power_trace(step: &str) {
    use std::io::Write;
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(POWER_TRACE_PATH)
    {
        let _ = writeln!(file, "{} {step}", now_epoch());
        let _ = file.sync_all();
    }
}

/// Bloquea SIGTERM/SIGINT/SIGHUP: la barrida `rcK` de init no debe
/// matarnos a mitad de la secuencia (patrón NextUI `reboot_next`).
#[cfg(target_os = "linux")]
fn block_shutdown_signals() {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::sigaddset(&mut set, libc::SIGHUP);
        libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

#[cfg(not(target_os = "linux"))]
fn block_shutdown_signals() {}

/// `sync()` acotado: el syscall corre en un hilo auxiliar y se abandona
/// si no vuelve en `timeout` (un hilo filtrado inofensivo si la SD está
/// wedged; de todos modos el proceso va a morir con la acción).
#[cfg(unix)]
fn sync_bounded(timeout: Duration) -> bool {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        unsafe {
            libc::sync();
        }
        let _ = tx.send(());
    });
    rx.recv_timeout(timeout).is_ok()
}

#[cfg(not(unix))]
fn sync_bounded(_timeout: Duration) -> bool {
    true
}

/// Descarga el módulo Wi-Fi (`8821cs`) con espera acotada, patrón `slot`:
/// si ya estaba descargado o `rmmod` no existe, se sigue sin más.
#[cfg(unix)]
fn unload_wifi_module() {
    let spawned = Command::new("rmmod")
        .arg(WIFI_MODULE)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else {
        power_trace("rmmod unavailable; continuing");
        return;
    };
    let deadline = Instant::now() + WIFI_UNLOAD_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    power_trace("rmmod 8821cs timed out; continuing anyway");
                    break;
                }
                std::thread::sleep(WIFI_UNLOAD_POLL);
            }
            Err(error) => {
                power_trace(&format!("rmmod 8821cs wait failed: {error}"));
                break;
            }
        }
    }
}

#[cfg(not(unix))]
fn unload_wifi_module() {}

/// Desmontaje perezoso de la SD (`MNT_DETACH`): no bloquea aunque haya
/// procesos con fds/cwd en la tarjeta (patrón NextUI `run_flush`).
#[cfg(target_os = "linux")]
fn umount_detach(path: &Path) -> bool {
    let Ok(c_path) = CString::new(path.to_string_lossy().as_ref()) else {
        return false;
    };
    let result = unsafe { libc::umount2(c_path.as_ptr(), libc::MNT_DETACH) };
    result == 0
}

#[cfg(not(target_os = "linux"))]
fn umount_detach(_path: &Path) -> bool {
    false
}

/// Redirige stdout/stderr a `/dev/null` (patrón `release_logs` de slot):
/// ningún log abierto sobre la SD puede bloquear la salida del proceso.
#[cfg(unix)]
fn release_stdio() {
    use std::os::unix::io::AsRawFd;
    if let Ok(null) = fs::OpenOptions::new().write(true).open("/dev/null") {
        unsafe {
            libc::dup2(null.as_raw_fd(), 1);
            libc::dup2(null.as_raw_fd(), 2);
        }
    }
}

#[cfg(not(unix))]
fn release_stdio() {}

/// Lanza un proceso con timeout: si no termina a tiempo se le mata y se
/// devuelve `TimedOut`. Ningún peldaño de la escalera espera sin límite.
fn run_bounded(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> io::Result<std::process::ExitStatus> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait()? {
            Some(status) => return Ok(status),
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("{program} {args:?} timed out"),
                    ));
                }
                std::thread::sleep(WIFI_UNLOAD_POLL);
            }
        }
    }
}

/// Peldaño 2 de la escalera: `busybox <cmd> -f` (reinicio/apagado forzado
/// del kernel vía BusyBox, sin pasar por init).
fn busybox_args(action: PowerAction) -> (&'static str, &'static [&'static str]) {
    match action {
        PowerAction::Reset => ("busybox", &["reboot", "-f"]),
        PowerAction::PowerOff => ("busybox", &["poweroff", "-f"]),
    }
}

/// Peldaño 1: comando de la syscall directa del kernel.
#[cfg(target_os = "linux")]
fn reboot_how(action: PowerAction) -> libc::c_int {
    match action {
        PowerAction::Reset => libc::RB_AUTOBOOT as libc::c_int,
        PowerAction::PowerOff => libc::RB_POWER_OFF as libc::c_int,
    }
}

/// Abre el bus I2C del PMIC AXP2202 (dirección 0x34; se busca el bus cuyo
/// dispositivo `axp*` exista y, si no, `/dev/i2c-5`), patrón NextUI.
#[cfg(target_os = "linux")]
fn axp_open() -> Option<i32> {
    let mut device = PathBuf::from(AXP_FALLBACK_DEVICE);
    if let Ok(entries) = fs::read_dir("/sys/bus/i2c/devices") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some((bus, addr)) = name.split_once('-') else {
                continue;
            };
            let Ok(addr) = u32::from_str_radix(addr, 16) else {
                continue;
            };
            if addr != u32::from(AXP_I2C_ADDR) {
                continue;
            }
            let chip = fs::read_to_string(entry.path().join("name")).unwrap_or_default();
            if chip.trim().starts_with("axp") {
                device = PathBuf::from(format!("/dev/i2c-{bus}"));
                break;
            }
        }
    }
    let c_path = CString::new(device.to_string_lossy().as_ref()).ok()?;
    let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    // `I2C_SLAVE`/`I2C_SLAVE_FORCE` de <linux/i2c-dev.h> como valores
    // crudos: la crate `libc` no los expone en todos los targets.
    const I2C_SLAVE: libc::Ioctl = 0x0703;
    const I2C_SLAVE_FORCE: libc::Ioctl = 0x0706;
    let first = unsafe { libc::ioctl(fd, I2C_SLAVE, libc::c_ulong::from(AXP_I2C_ADDR)) };
    if first < 0 {
        let forced = unsafe { libc::ioctl(fd, I2C_SLAVE_FORCE, libc::c_ulong::from(AXP_I2C_ADDR)) };
        if forced < 0 {
            unsafe {
                libc::close(fd);
            }
            return None;
        }
    }
    Some(fd)
}

#[cfg(target_os = "linux")]
fn axp_write(fd: i32, reg: u8, value: u8) -> bool {
    let buffer = [reg, value];
    let written = unsafe { libc::write(fd, buffer.as_ptr().cast(), buffer.len()) };
    written == buffer.len() as isize
}

/// Secuencia limpia del AXP2202 para **apagar** (patrón NextUI
/// `axp_power_off`): enmascarar y limpiar todas las IRQ (una IRQ pendiente
/// sin enmascarar mantiene el pin bajo >16 ms y el PMU vuelve a encender),
/// habilitar fuentes de apagado, pausa de 50 ms y corte de raíles,
/// con 1 s de latch antes de seguir. **Solo PowerOff**: reiniciar es
/// trabajo del SoC, no del PMIC.
#[cfg(target_os = "linux")]
fn axp_power_off() {
    let Some(fd) = axp_open() else {
        power_trace("axp2202: PMIC not found; continuing to kernel fallback");
        return;
    };
    for reg in AXP_IRQ_EN_FIRST..=AXP_IRQ_EN_LAST {
        axp_write(fd, reg, 0x00);
    }
    for reg in AXP_IRQ_STATE_FIRST..=AXP_IRQ_STATE_LAST {
        axp_write(fd, reg, 0xFF);
    }
    axp_write(fd, AXP_PWROFF_EN, AXP_PWROFF_EN_VALUE);
    std::thread::sleep(Duration::from_millis(50));
    let cut = axp_write(fd, AXP_SOFT_PWROFF, AXP_SOFT_PWROFF_VALUE);
    unsafe {
        libc::close(fd);
    }
    std::thread::sleep(Duration::from_secs(1));
    power_trace(if cut {
        "axp2202: soft power-off written"
    } else {
        "axp2202: soft power-off write failed; continuing"
    });
}

/// Secuencia blindada de Reset/PowerOff (ver cabecera del módulo).
/// Solo vuelve con `Err` tras agotar la escalera (~10 s máx. por peldaño
/// más la preparación acotada): si la máquina se reinicia/apaga, el
/// kernel no regresa. `sdcard_path` es la ruta resuelta de la SD a
/// desmontar perezosamente antes del último flush.
pub fn perform(action: PowerAction, sdcard_path: &Path) -> io::Result<()> {
    power_trace(&format!("{}: selected", action.as_str()));
    block_shutdown_signals();
    power_trace("signals blocked (TERM/INT/HUP); bounded sync 1");
    let synced = sync_bounded(SYNC_TIMEOUT);
    power_trace(&format!(
        "sync1 done ({synced}); unloading wifi module {WIFI_MODULE}"
    ));
    unload_wifi_module();
    power_trace("wifi unload attempted; umount sdcard (DETACH)");
    let unmounted = umount_detach(sdcard_path);
    power_trace(&format!(
        "umount attempted (detached={unmounted}); bounded sync 2"
    ));
    let synced = sync_bounded(SYNC_TIMEOUT);
    release_stdio();
    power_trace(&format!(
        "sync2 done ({synced}); stdio released; entering final ladder"
    ));

    let ladder_start = Instant::now();
    #[cfg(target_os = "linux")]
    {
        if action == PowerAction::PowerOff {
            axp_power_off();
        }
        // Peldaño 1: sync rápido acotado + syscall directa del kernel.
        // Si tiene éxito, el kernel reinicia/apaga y no se vuelve.
        sync_bounded(Duration::from_secs(1));
        power_trace("rung1: direct reboot syscall");
        let result = unsafe { libc::reboot(reboot_how(action)) };
        if result != 0 {
            let error = io::Error::last_os_error();
            log::warn!("direct reboot syscall returned {error}");
            power_trace(&format!("rung1 syscall returned error: {error}"));
        }
        // Peldaño 2: busybox forzado, 3 s.
        let (program, args) = busybox_args(action);
        power_trace(&format!("rung2: {program} {args:?} (3s)"));
        match run_bounded(program, args, COMMAND_TIMEOUT) {
            Ok(status) => power_trace(&format!("rung2 {program} exited {status}")),
            Err(error) => power_trace(&format!("rung2 {program} failed: {error}")),
        }
        // Peldaño 3: shim estándar de BaseOS vía init, 3 s.
        let program = power_command(action);
        power_trace(&format!("rung3: {program} (3s)"));
        match run_bounded(program, &[], COMMAND_TIMEOUT) {
            Ok(status) => power_trace(&format!("rung3 {program} exited {status}")),
            Err(error) => power_trace(&format!("rung3 {program} failed: {error}")),
        }
        power_trace("ladder exhausted");
    }

    // Gracia total ~10 s desde el inicio de la escalera: si init/kernel
    // están actuando, la máquina ya se habrá reiniciado/apagado. Solo si
    // todo falló se devuelve error para que la UI se restaure, en vez de
    // dejar la consola colgada en negro para siempre.
    let deadline = ladder_start + LADDER_GRACE;
    let now = Instant::now();
    if now < deadline {
        std::thread::sleep(deadline - now);
    }
    power_trace("still running after ladder; returning error");
    Err(io::Error::other(format!(
        "{} ladder exhausted; init did not act",
        action.as_str()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rumble_writer_only_writes_on_state_change() {
        // Deduplicación tipo NextUI: mismo estado = sin escritura.
        assert!(!rumble_should_write(false, false));
        assert!(!rumble_should_write(true, true));
        assert!(rumble_should_write(false, true));
        assert!(rumble_should_write(true, false));
    }

    #[test]
    fn rumble_stop_is_a_clean_deduplicated_off() {
        // La parada deja el testigo en off en cualquier entorno: en el
        // dispositivo escribe "0" y marca; en el PC de test, sin nodo
        // sysfs, la escritura falla sin marcar y el testigo ya estaba en
        // off. Repetir la parada es un no-op deduplicado seguro.
        stop_rumble_motor();
        assert!(!rumble_motor_is_on());
        // Segunda parada: ya estaba a 0, deduplicada sin escritura.
        stop_rumble_motor();
        assert!(!rumble_motor_is_on());
    }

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
    fn power_ladder_timeouts_and_modules_are_bounded() {
        assert_eq!(SYNC_TIMEOUT, Duration::from_secs(5));
        assert_eq!(WIFI_MODULE, "8821cs");
        assert_eq!(WIFI_UNLOAD_TIMEOUT, Duration::from_secs(5));
        assert_eq!(WIFI_UNLOAD_POLL, Duration::from_millis(50));
        assert_eq!(COMMAND_TIMEOUT, Duration::from_secs(3));
        assert_eq!(LADDER_GRACE, Duration::from_secs(10));
        assert_eq!(POWER_TRACE_PATH, "/tmp/startui-power.txt");
    }

    #[test]
    fn busybox_rung_uses_forced_reboot_and_poweroff() {
        assert_eq!(
            busybox_args(PowerAction::Reset),
            ("busybox", &["reboot", "-f"][..])
        );
        assert_eq!(
            busybox_args(PowerAction::PowerOff),
            ("busybox", &["poweroff", "-f"][..])
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn direct_syscall_rungs_map_to_kernel_commands() {
        assert_eq!(
            reboot_how(PowerAction::Reset),
            libc::RB_AUTOBOOT as libc::c_int
        );
        assert_eq!(
            reboot_how(PowerAction::PowerOff),
            libc::RB_POWER_OFF as libc::c_int
        );
        assert_eq!(libc::MNT_DETACH, 2);
        assert_eq!(AXP_PWROFF_EN, 0x22);
        assert_eq!(AXP_PWROFF_EN_VALUE, 0x0A);
        assert_eq!(AXP_SOFT_PWROFF, 0x27);
        assert_eq!(AXP_SOFT_PWROFF_VALUE, 0x01);
        assert_eq!(AXP_IRQ_EN_FIRST, 0x40);
        assert_eq!(AXP_IRQ_EN_LAST, 0x44);
        assert_eq!(AXP_IRQ_STATE_FIRST, 0x48);
        assert_eq!(AXP_IRQ_STATE_LAST, 0x4C);
        assert_eq!(AXP_I2C_ADDR, 0x34);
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
        // Una sola captura de referencia, desde la misma fuente de reloj
        // que usa `program_auto_power_off` en cada cfg: dos llamadas
        // abrían una condición de carrera de 1 s entre ambas cotas, y
        // con `device` el RTC y `SystemTime` pueden ir desfasados 1 s
        // (fase distinta dentro del mismo segundo) en el host de
        // desarrollo, lo que también hacía fallar la cota superior.
        #[cfg(feature = "device")]
        let now = rtc_since_epoch().unwrap_or_else(now_epoch);
        #[cfg(not(feature = "device"))]
        let now = now_epoch();
        assert!(programmed >= now + 119 && programmed <= now + 120);
    }

    #[test]
    fn wakealarm_formatting_clears_then_programs_epoch() {
        assert_eq!(WAKEALARM_CLEAR, "0\n");
        assert_eq!(format_wakealarm(1_700_000_300), "1700000300\n");
        assert_eq!(format_wakealarm(0), "0\n");
    }

    #[test]
    fn wake_by_rtc_deadline_skips_display_restore() {
        let alarm = 1_700_000_300;
        // Sin alarma programada o antes del plazo (despertar manual):
        // comportamiento normal, restaurar display/radios.
        assert_eq!(
            suspend_outcome_after_wake(None, alarm + 3600),
            SuspendOutcome::Awake
        );
        assert_eq!(
            suspend_outcome_after_wake(Some(alarm), alarm - 60),
            SuspendOutcome::Awake
        );
        // Dentro del margen (±3 s) o pasado: no restaurar nada, apagar ya.
        assert_eq!(
            suspend_outcome_after_wake(Some(alarm), alarm - 2),
            SuspendOutcome::DeadlineReached
        );
        assert_eq!(
            suspend_outcome_after_wake(Some(alarm), alarm),
            SuspendOutcome::DeadlineReached
        );
        assert_eq!(
            suspend_outcome_after_wake(Some(alarm), alarm + 600),
            SuspendOutcome::DeadlineReached
        );
    }

    #[test]
    fn storage_usage_formats_percent_and_free_space() {
        // Total ilegible.
        assert_eq!(storage_usage(0, 0), (0, "--".to_string()));
        // Disco lleno al 100 %.
        assert_eq!(storage_usage(64_000_000_000, 0), (100, "0 B".to_string()));
        // Uso parcial en GB: 26,6 de 64 GB usados = 42 %.
        assert_eq!(
            storage_usage(64_000_000_000, 37_400_000_000),
            (42, "37.4 GB".to_string())
        );
        // Espacio libre en MB con un decimal.
        assert_eq!(
            storage_usage(2_000_000_000, 850_000_000),
            (58, "850.0 MB".to_string())
        );
        // Disponible por encima del total se acota (0 % usado).
        assert_eq!(
            storage_usage(1_000_000_000, 5_000_000_000),
            (0, "1.0 GB".to_string())
        );
        // KB enteros sin decimales (el disponible se acota al total).
        assert_eq!(storage_usage(10_000, 512_000), (0, "10 KB".to_string()));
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
