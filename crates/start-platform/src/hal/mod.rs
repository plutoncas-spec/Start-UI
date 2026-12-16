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
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use start_core::{
    BtDevice, BtDeviceKind, ClockSettings, PlatformSnapshot, Timezone, WifiRadioState,
};

pub use mock::MockHal;

pub use audio_ctl::{set_system_volume, system_volume};

#[cfg(feature = "device")]
pub use linux::{apply_brightness_now, LinuxHal};

/// Latest Wi-Fi state published by the native monitor/worker. `snapshot()` is
/// an atomic load, so the 1 Hz UI refresh never probes rfkill, netlink or the
/// supplicant on the rendering thread.
static WIFI_RADIO_STATE: AtomicU8 = AtomicU8::new(WifiRadioState::Disabled as u8);

pub fn publish_wifi_radio_state(state: WifiRadioState) {
    WIFI_RADIO_STATE.store(state as u8, Ordering::Release);
}

/// Último epoch UTC confirmado por una sincronización SNTP en el worker
/// (0 = ninguno esta sesión). La Session lo consume en su tick de 1 Hz
/// para persistir `last_known_utc` y refrescar la cabecera al instante.
/// Se ALMACENA (no max): una corrección hacia atrás de un reloj adelantado
/// también debe propagarse, si no el desfase nunca se corrige en la UI.
static NETWORK_SYNCED_UTC: AtomicI64 = AtomicI64::new(0);

pub fn publish_network_synced_utc(epoch: i64) {
    NETWORK_SYNCED_UTC.store(epoch, Ordering::Release);
}

pub fn network_synced_utc() -> i64 {
    NETWORK_SYNCED_UTC.load(Ordering::Acquire)
}

/// Estado de radio BT publicado por el worker (`snapshot()` solo lee el
/// atómico, nunca abre D-Bus): 0 = aún desconocido, 1 = apagado, 2 = encendido.
static BT_RADIO_STATE: AtomicU8 = AtomicU8::new(0);

pub fn publish_bluetooth_radio(on: bool) {
    BT_RADIO_STATE.store(if on { 2 } else { 1 }, Ordering::Release);
}

pub fn bluetooth_radio_state() -> Option<bool> {
    match BT_RADIO_STATE.load(Ordering::Acquire) {
        2 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

/// Nº de dispositivos Bluetooth conectados, publicado por el worker en
/// cada refresh de la lista (nunca por el snapshot/1 Hz de la UI).
static BT_CONNECTED_DEVICES: AtomicU8 = AtomicU8::new(0);

pub fn publish_bluetooth_connected(count: u8) {
    BT_CONNECTED_DEVICES.store(count, Ordering::Release);
}

pub fn bluetooth_connected() -> bool {
    BT_CONNECTED_DEVICES.load(Ordering::Acquire) > 0
}

/// Nº de dispositivos BT conectados según el último refresh publicado.
pub fn bluetooth_connected_count() -> u16 {
    u16::from(BT_CONNECTED_DEVICES.load(Ordering::Acquire))
}

/// Si hay auriculares Bluetooth (Audio) conectados, publicado por el
/// worker BT en cada refresh de la lista (atomico, sin D-Bus en el snapshot).
static BT_AUDIO_CONNECTED: AtomicU8 = AtomicU8::new(0);

pub fn publish_bluetooth_audio_connected(connected: bool) {
    BT_AUDIO_CONNECTED.store(if connected { 1 } else { 0 }, Ordering::Release);
}

pub fn bluetooth_audio_connected() -> bool {
    BT_AUDIO_CONNECTED.load(Ordering::Acquire) != 0
}

/// Ruta PCM de audio BT (`bluealsa:DEV=…,PROFILE=a2dp`) del dispositivo de
/// audio conectado ahora mismo, si lo hay. La fija el worker tras cada
/// operación BT; el player la consume al lanzar.
static BT_AUDIO_PCM: Mutex<Option<String>> = Mutex::new(None);

pub fn publish_bt_audio_pcm(pcm: Option<String>) {
    if let Ok(mut guard) = BT_AUDIO_PCM.lock() {
        *guard = pcm;
    }
}

pub fn bt_audio_pcm() -> Option<String> {
    BT_AUDIO_PCM.lock().ok().and_then(|guard| guard.clone())
}

/// Recalcula la ruta de audio BT desde la lista viva de dispositivos: el
/// primer mando/audio conectado de tipo Audio manda su PCM bluealsa.
pub fn refresh_bt_audio_pcm(devices: &[BtDevice]) {
    let connected = devices.iter().filter(|d| d.connected).count();
    publish_bluetooth_connected(connected.min(u8::MAX as usize) as u8);
    let pcm = devices
        .iter()
        .find(|d| d.connected && d.kind == BtDeviceKind::Audio)
        .map(|d| format!("bluealsa:DEV={},PROFILE=a2dp", d.address));
    publish_bluetooth_audio_connected(pcm.is_some());
    publish_bt_audio_pcm(pcm);
}

pub fn wifi_radio_state() -> WifiRadioState {
    match WIFI_RADIO_STATE.load(Ordering::Acquire) {
        1 => WifiRadioState::Enabled,
        2 => WifiRadioState::Associated,
        3 => WifiRadioState::Configured,
        _ => WifiRadioState::Disabled,
    }
}

/// A `Send` handle the UI worker uses to toggle Wi-Fi. It owns nothing tied to
/// the frame loop: only a config path on device or a shared mock cell on the
/// desktop. No shell scripts and no borrowed `Hal` cross the thread boundary.
#[derive(Debug, Clone)]
pub struct WifiControl(WifiControlInner);

#[derive(Debug, Clone)]
enum WifiControlInner {
    #[cfg(feature = "device")]
    Device {
        config: PathBuf,
    },
    Mock {
        wifi: Arc<Mutex<Option<bool>>>,
    },
}

impl WifiControl {
    #[cfg(feature = "device")]
    pub(crate) fn device(config: PathBuf) -> Self {
        Self(WifiControlInner::Device { config })
    }

    pub(crate) fn mock(wifi: Arc<Mutex<Option<bool>>>) -> Self {
        Self(WifiControlInner::Mock { wifi })
    }

    /// Start `wpa_supplicant` if no control socket answers yet (cold boot,
    /// fresh SD). The scan worker calls this before opening its own socket:
    /// the saved intent alone (`wifi = true`) never implies the daemon is
    /// already running. Mock: no-op.
    pub fn ensure_supplicant(&self) -> Result<(), HalError> {
        match &self.0 {
            #[cfg(feature = "device")]
            WifiControlInner::Device { config } => wpa_ctrl::ensure_supplicant(config)
                .map_err(|error| HalError::Device(format!("cannot start wpa_supplicant: {error}"))),
            WifiControlInner::Mock { .. } => Ok(()),
        }
    }

    /// True only with a real configured network in the supplicant
    /// (`LIST_NETWORKS` non-empty). A merely enabled radio does not count:
    /// on a fresh install there is nothing saved yet. Mock: false (the UI
    /// still honours a connected/in-progress SSID it already knows).
    pub fn has_configured_network(&self) -> bool {
        match &self.0 {
            #[cfg(feature = "device")]
            WifiControlInner::Device { .. } => wpa_ctrl::has_configured_network(),
            WifiControlInner::Mock { .. } => false,
        }
    }

    /// Apply the requested state. Blocking calls live here, in the worker.
    pub fn apply(&self, on: bool) -> Result<(), HalError> {
        match &self.0 {
            #[cfg(feature = "device")]
            WifiControlInner::Device { config } => linux::apply_wifi(on, config),
            WifiControlInner::Mock { wifi } => {
                let mut guard = wifi
                    .lock()
                    .map_err(|_| HalError::Device("mock Wi-Fi lock poisoned".into()))?;
                *guard = Some(on);
                Ok(())
            }
        }
    }
}

/// Handle asíncrono para operaciones Bluetooth (escaneo, emparejar,
/// conectar…) en el hilo worker, espejo de `WifiControl`. En device delega
/// en `linux::bt_*` (attach + D-Bus); en mock muta la lista compartida.
#[derive(Debug, Clone)]
pub struct BluetoothControl(BluetoothControlInner);

#[derive(Debug, Clone)]
enum BluetoothControlInner {
    #[cfg(feature = "device")]
    Device,
    Mock {
        devices: Arc<Mutex<Vec<BtDevice>>>,
    },
}

impl BluetoothControl {
    #[cfg(feature = "device")]
    pub(crate) fn device() -> Self {
        Self(BluetoothControlInner::Device)
    }

    pub(crate) fn mock(devices: Arc<Mutex<Vec<BtDevice>>>) -> Self {
        Self(BluetoothControlInner::Mock { devices })
    }

    fn mock_devices(
        devices: &Arc<Mutex<Vec<BtDevice>>>,
    ) -> Result<std::sync::MutexGuard<'_, Vec<BtDevice>>, HalError> {
        devices
            .lock()
            .map_err(|_| HalError::Device("mock BT lock poisoned".into()))
    }

    /// Escaneo de ~10 s con recolección deduplicada (en mock: la lista tal cual).
    pub fn scan(&self) -> Result<Vec<BtDevice>, HalError> {
        match &self.0 {
            #[cfg(feature = "device")]
            BluetoothControlInner::Device => linux::bt_scan(),
            BluetoothControlInner::Mock { devices, .. } => Ok(Self::mock_devices(devices)?.clone()),
        }
    }

    /// Lista actual sin escanear (emparejados/conocidos por BlueZ).
    pub fn list(&self) -> Result<Vec<BtDevice>, HalError> {
        match &self.0 {
            #[cfg(feature = "device")]
            BluetoothControlInner::Device => linux::bt_list(),
            BluetoothControlInner::Mock { devices, .. } => Ok(Self::mock_devices(devices)?.clone()),
        }
    }

    pub fn pair_connect(&self, address: &str) -> Result<Vec<BtDevice>, HalError> {
        match &self.0 {
            #[cfg(feature = "device")]
            BluetoothControlInner::Device => linux::bt_pair_connect(address),
            BluetoothControlInner::Mock { devices, .. } => {
                let mut list = Self::mock_devices(devices)?;
                if let Some(dev) = list.iter_mut().find(|d| d.address == address) {
                    dev.paired = true;
                    dev.trusted = true;
                    dev.connected = true;
                }
                let out = list.clone();
                drop(list);
                refresh_bt_audio_pcm(&out);
                Ok(out)
            }
        }
    }

    pub fn connect(&self, address: &str) -> Result<Vec<BtDevice>, HalError> {
        match &self.0 {
            #[cfg(feature = "device")]
            BluetoothControlInner::Device => linux::bt_connect(address),
            BluetoothControlInner::Mock { devices, .. } => {
                let mut list = Self::mock_devices(devices)?;
                if let Some(dev) = list.iter_mut().find(|d| d.address == address) {
                    dev.connected = true;
                }
                let out = list.clone();
                drop(list);
                refresh_bt_audio_pcm(&out);
                Ok(out)
            }
        }
    }

    pub fn disconnect(&self, address: &str) -> Result<Vec<BtDevice>, HalError> {
        match &self.0 {
            #[cfg(feature = "device")]
            BluetoothControlInner::Device => linux::bt_disconnect(address),
            BluetoothControlInner::Mock { devices, .. } => {
                let mut list = Self::mock_devices(devices)?;
                if let Some(dev) = list.iter_mut().find(|d| d.address == address) {
                    dev.connected = false;
                }
                let out = list.clone();
                drop(list);
                refresh_bt_audio_pcm(&out);
                Ok(out)
            }
        }
    }

    pub fn forget(&self, address: &str) -> Result<Vec<BtDevice>, HalError> {
        match &self.0 {
            #[cfg(feature = "device")]
            BluetoothControlInner::Device => linux::bt_forget(address),
            BluetoothControlInner::Mock { devices, .. } => {
                let mut list = Self::mock_devices(devices)?;
                list.retain(|d| d.address != address);
                let out = list.clone();
                drop(list);
                refresh_bt_audio_pcm(&out);
                Ok(out)
            }
        }
    }
}

/// Small, synchronous hardware abstraction. Refreshed at most once per second.
pub trait Hal {
    fn snapshot(&mut self) -> PlatformSnapshot;
    /// Handle for asynchronous Wi-Fi toggles in the UI worker thread.
    fn wifi_control(&self) -> WifiControl;
    fn set_brightness(&mut self, level: u8) -> Result<(), HalError>;
    /// LED de estado/encendido (`work_led` AXP2202 en H700). No-op por
    /// defecto: solo `LinuxHal` lo escribe en sysfs.
    fn set_work_led(&self, _enabled: bool) -> Result<(), HalError> {
        Ok(())
    }
    fn set_volume(&mut self, level: u8) -> Result<(), HalError>;
    fn set_wifi(&mut self, on: bool) -> Result<(), HalError>;
    fn set_bluetooth(&mut self, on: bool) -> Result<(), HalError>;
    /// Handle para trabajos BT asíncronos (escaneo/pair/conectar) en worker.
    fn bluetooth_control(&self) -> BluetoothControl;
    /// Ruta PCM de audio BT conectada ahora mismo (`bluealsa:…`), si la hay.
    fn bt_audio_pcm(&self) -> Option<String> {
        bt_audio_pcm()
    }
    /// Apply an IANA zone without changing the wall clock (used at startup).
    fn set_timezone(&mut self, zone: Timezone) -> Result<(), HalError>;
    fn set_clock(&mut self, clock: ClockSettings) -> Result<(), HalError>;
    /// Enable/disable network time sync. Implementations must not block
    /// the caller on network I/O (the Linux HAL spawns its own thread).
    fn set_network_time(&mut self, on: bool) -> Result<(), HalError>;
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
