use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::catalog::{Catalog, Game, System};
use crate::input::Action;
use crate::osd::Osd;
use crate::power::PowerChoice;
use crate::settings::{
    utc_minutes, BatteryPercentage, ClockAdjustment, ClockSettings, ClockVisibility, ScreenTimeout,
};
use crate::status::PlatformSnapshot;
use crate::timezone::Timezone;

/// Opciones activas del menú principal: las 8 primeras celdas de la cuadrícula.
pub const MENU_ITEMS: usize = 8;
/// Cuadrícula lógica 4x4. Las filas 3 y 4 quedan reservadas para el futuro.
pub const MENU_COLS: usize = 4;
pub const MENU_ROWS: usize = 4;
pub const MENU_CELLS: usize = MENU_COLS * MENU_ROWS;
pub const MENU_SETTINGS: usize = 0;
pub const MENU_CUSTOMIZE: usize = 1;
pub const MENU_WIFI: usize = 2;
pub const MENU_BLUETOOTH: usize = 3;
pub const MENU_HELP: usize = 4;
pub const MENU_ABOUT: usize = 5;
pub const MENU_RESET: usize = 6;
pub const MENU_POWER_OFF: usize = 7;
/// Filas de `Customize`: Background, Game LED, Battery Percentage, Clock,
/// Screen Timeout, Auto Power Off, Boot Splash.
pub const CUSTOMIZE_ROWS: usize = 7;
/// Duración del fundido a negro al salir de `Route::Splash` con A/START.
pub const SPLASH_FADE_DURATION: Duration = Duration::from_millis(150);
/// Semiperíodo del parpadeo de `PRESS START TO PLAY` en `Route::Splash`:
/// visible 500 ms, oculto 500 ms.
pub const SPLASH_BLINK_INTERVAL: Duration = Duration::from_millis(500);

/// Full-screen destinations. Systems and Games are independent, single-column
/// screens; Settings is a plugin module drawn over the same shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    /// Pantalla inicial de bienvenida; sólo se entra al arrancar en frío con
    /// `boot_splash` activo y se sale con A tras el fundido a negro.
    Splash,
    #[default]
    Systems,
    Games,
    AllGames,
    Favorites,
    RecentGames,
    Customize,
    Settings,
    About,
    Help,
    Clock,
    Wifi,
    WifiPassword,
    WifiInfo,
    Bluetooth,
    Menu,
}

/// Compatibilidad: overlay legado; Menu ahora es Route::Menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Overlay {
    #[default]
    None,
}

/// Snapshot de un nivel de navegación para la pila real.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NavFrame {
    pub route: Route,
    pub overlay: Overlay,
    pub system_sel: usize,
    pub game_sel: usize,
    pub system_scroll: usize,
    pub game_scroll: usize,
    pub allgame_sel: usize,
    pub allgame_scroll: usize,
    pub recent_sel: usize,
    pub recent_scroll: usize,
    pub favorite_sel: usize,
    pub favorite_scroll: usize,
    pub menu_sel: usize,
    pub customize_sel: usize,
    pub wifi_sel: usize,
    pub wifi_scroll: usize,
    pub bluetooth_sel: usize,
    pub bluetooth_scroll: usize,
}

/// Side effect requested by the state machine. The app decides how to run it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    None,
    Launch,
    Quit,
    Reset,
    PowerOff,
    /// Abre la pantalla de apagado con la opción indicada preseleccionada.
    PowerScreen(PowerChoice),
    /// Absolute 0..10 backlight level, already clamped by the module.
    Brightness(u8),
    /// Relative volume step in the 0..20 range.
    Volume(i8),
    /// Absolute soft colour grade, 0..=100 (50 = neutral).
    ColorTemperature(u8),
    /// Absolute saturation step, 0..=9 (0 = Off/neutral).
    Saturation(u8),
    /// Absolute contrast step, 0..=9 (0 = Off/neutral).
    Contrast(u8),
    Wifi(bool),
    Bluetooth(bool),
    /// Escanear dispositivos BT (fila 0 con X, o al entrar/encender).
    BluetoothScan,
    /// A sobre un dispositivo: emparejar+conectar, conectar o desconectar
    /// según su estado (decide el Session con la lista viva).
    BluetoothActivate,
    /// X sobre un emparejado: olvidar (`RemoveDevice`).
    BluetoothForget,
    SetClock(ClockSettings),
    /// Confirmación de Date & Time (B): reloj por delta + formato + NTP.
    /// La aplica el Session y de paso sale de la pantalla (pop en core).
    SetClockAdjustment(ClockAdjustment),
    /// Persistir la visibilidad del porcentaje de batería elegida en `Customize`.
    BatteryPercentage(BatteryPercentage),
    /// Persistir la visibilidad del reloj elegida en `Customize`.
    Clock(ClockVisibility),
    /// Persistir los minutos de inactividad elegidos en `Customize`.
    ScreenTimeout(ScreenTimeout),
    /// Persistir el Auto Power Off (minutos en Sleep, 0 = Off).
    AutoPowerOff(u16),
    /// Persistir el fondo elegido en `Customize`; `None` = fondo por defecto.
    Wallpaper(Option<String>),
    /// Persistir el interruptor `Boot Splash` elegido en `Customize`.
    BootSplash(bool),
    /// Persistir el LED de juego elegido en `Customize`.
    GameLed(bool),
    Route(Route),
    /// Retrocede un nivel en la pila de navegación.
    Back,
    /// Vuelve a la raíz Systems limpiando la pila.
    Home,
    WifiScan,
    WifiConnect,
    WifiOskBackspace,
    WifiOskConfirm,
    WifiOskSubmit,
    WifiForget,
    /// Confirmado en el panel de estadísticas: alternar favorito del
    /// juego seleccionado (lo aplica y persiste la sesión).
    StatsToggleFavorite,
    /// Confirmado en el panel de estadísticas: tiempo de juego a 0.
    StatsResetPlaytime,
    /// Core elegido en el panel de estadísticas para este juego
    /// (nombre de fichero `.so`).
    StatsSetCore(String),
}

/// Entrada persistente de Juegos Recientes / metadatos por juego.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentGame {
    /// Tag del sistema (ej. "GBA").
    pub system_tag: String,
    /// Ruta absoluta del ROM.
    pub rom_path: PathBuf,
    /// Nombre visible.
    pub name: String,
    /// Tiempo total jugado acumulado, en segundos.
    pub play_seconds: u64,
    /// Nombre corto del core realmente usado al lanzar (ej. "mGBA").
    pub core: Option<String>,
}

impl Default for RecentGame {
    fn default() -> Self {
        Self {
            system_tag: String::new(),
            rom_path: PathBuf::new(),
            name: String::new(),
            play_seconds: 0,
            core: None,
        }
    }
}

pub const MAX_RECENT_GAMES: usize = 10;

/// Formatea segundos acumulados de juego en texto corto para la tarjeta (24 px).
/// 0 -> "00:00". Menos de 1h -> "MM:SS". 1h o más -> "H:MM:SS" (horas sin padding).
pub fn format_play_seconds(total_seconds: u64) -> String {
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let seconds = total_seconds % 60;
    if hours == 0 {
        format!("{minutes:02}:{seconds:02}")
    } else {
        format!("{hours}:{minutes:02}:{seconds:02}")
    }
}

/// Devuelve nombre corto y legible del core a partir de ruta o nombre de archivo.
pub fn clean_core_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "AUTO".to_string();
    }
    let file = std::path::Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(trimmed);
    let no_ext = file.strip_suffix(".so").unwrap_or(file);
    let no_suffix = no_ext.strip_suffix("_libretro").unwrap_or(no_ext);
    if no_suffix.is_empty() {
        return "AUTO".to_string();
    }
    let mut out = String::with_capacity(no_suffix.len());
    let mut chars = no_suffix.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '_' || ch == '-' {
            out.push(' ');
            continue;
        }
        out.push(ch);
        // Separa camelCase/PascalCase simple: "GenesisPlusGX" -> "Genesis Plus GX" (best effort).
        if ch.is_ascii_lowercase() {
            if let Some(next) = chars.peek().copied() {
                if next.is_ascii_uppercase() {
                    out.push(' ');
                }
            }
        } else if ch.is_ascii_uppercase() {
            if let Some(next) = chars.peek().copied() {
                if next.is_ascii_uppercase() {
                    if let Some(after) = {
                        let mut it = chars.clone();
                        it.next();
                        it.next()
                    } {
                        if after.is_ascii_lowercase() && !out.ends_with(' ') {
                            out.push(' ');
                        }
                    }
                }
            }
        }
    }
    let compact = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        "AUTO".to_string()
    } else {
        compact
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiNetwork {
    pub ssid: String,
    pub signal: u8, // 0-100
    pub secured: bool,
    pub connected: bool,
    /// Frecuencia del AP en MHz (2412 = 2,4 GHz, 5180 = 5 GHz); la UI la
    /// usa para el distintivo de banda. `None` si no se conoce.
    pub frequency: Option<u32>,
    /// Flags WPA del `scan_results` (`[WPA2-PSK-CCMP]`, `[SAE-CCMP]`…):
    /// deciden el `key_mgmt` al conectar (WPA2, transición o SAE-only).
    pub flags: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WifiOskLayout {
    #[default]
    Lower,
    Upper,
    Special,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiOskKey {
    Char(char),
    Shift,
    Space,
    Backspace,
    Enter,
}

impl WifiOskKey {
    pub fn label(self) -> &'static str {
        match self {
            WifiOskKey::Char(' ') => "space",
            WifiOskKey::Char(_c) => "",
            WifiOskKey::Shift => "shift",
            WifiOskKey::Space => "space",
            WifiOskKey::Backspace => "del",
            WifiOskKey::Enter => "done",
        }
    }
    pub fn is_char(self) -> bool {
        matches!(self, WifiOskKey::Char(_))
    }
}

pub const WIFI_OSK_ROWS: usize = 5;
pub const WIFI_OSK_COLS: usize = 14;

/// Teclado OSK con la disposición exacta de NextUI (`keyboardprompt.cpp`):
/// 3 modos cíclicos (`abc`/`ABC`/`123`) de 5 filas; la fila 4 lleva las
/// teclas especiales como spans (SHIFT ×3, SPACE ×7, DONE ×4). `Char('\0')`
/// es celda vacía de padding (se normaliza fuera por navegación/rescate).
pub fn wifi_osk_layout(layout: WifiOskLayout) -> [[WifiOskKey; WIFI_OSK_COLS]; WIFI_OSK_ROWS] {
    use WifiOskKey::{Char as C, Enter, Shift, Space};
    let n = C('\0'); // celda vacía/no usada; se normaliza fuera
    let special_row = [
        Shift, Shift, Shift, Space, Space, Space, Space, Space, Space, Space, Enter, Enter, Enter,
        Enter,
    ];
    match layout {
        WifiOskLayout::Lower => [
            [
                C('`'),
                C('1'),
                C('2'),
                C('3'),
                C('4'),
                C('5'),
                C('6'),
                C('7'),
                C('8'),
                C('9'),
                C('0'),
                C('-'),
                C('='),
                n,
            ],
            [
                C('q'),
                C('w'),
                C('e'),
                C('r'),
                C('t'),
                C('y'),
                C('u'),
                C('i'),
                C('o'),
                C('p'),
                C('['),
                C(']'),
                C('\\'),
                n,
            ],
            [
                C('a'),
                C('s'),
                C('d'),
                C('f'),
                C('g'),
                C('h'),
                C('j'),
                C('k'),
                C('l'),
                C(';'),
                C('\''),
                n,
                n,
                n,
            ],
            [
                C('z'),
                C('x'),
                C('c'),
                C('v'),
                C('b'),
                C('n'),
                C('m'),
                C(','),
                C('.'),
                C('/'),
                n,
                n,
                n,
                n,
            ],
            special_row,
        ],
        WifiOskLayout::Upper => [
            [
                C('~'),
                C('!'),
                C('@'),
                C('#'),
                C('$'),
                C('%'),
                C('^'),
                C('&'),
                C('*'),
                C('('),
                C(')'),
                C('_'),
                C('+'),
                n,
            ],
            [
                C('Q'),
                C('W'),
                C('E'),
                C('R'),
                C('T'),
                C('Y'),
                C('U'),
                C('I'),
                C('O'),
                C('P'),
                C('{'),
                C('}'),
                C('|'),
                n,
            ],
            [
                C('A'),
                C('S'),
                C('D'),
                C('F'),
                C('G'),
                C('H'),
                C('J'),
                C('K'),
                C('L'),
                C(':'),
                C('"'),
                n,
                n,
                n,
            ],
            [
                C('Z'),
                C('X'),
                C('C'),
                C('V'),
                C('B'),
                C('N'),
                C('M'),
                C('<'),
                C('>'),
                C('?'),
                n,
                n,
                n,
                n,
            ],
            special_row,
        ],
        WifiOskLayout::Special => [
            [
                C('~'),
                C('!'),
                C('@'),
                C('#'),
                C('$'),
                C('%'),
                C('^'),
                C('&'),
                C('*'),
                C('('),
                C(')'),
                C('_'),
                C('+'),
                n,
            ],
            [
                C('{'),
                C('}'),
                C('|'),
                C('\\'),
                C('<'),
                C('>'),
                C('?'),
                C('"'),
                C(';'),
                C(':'),
                C('['),
                C(']'),
                C('\\'),
                n,
            ],
            [
                C('±'),
                C('§'),
                C('¶'),
                C('©'),
                C('®'),
                C('™'),
                C('€'),
                C('£'),
                C('¥'),
                C('¢'),
                C('¤'),
                n,
                n,
                n,
            ],
            [
                C('°'),
                C('•'),
                C('·'),
                C('†'),
                C('‡'),
                C('¬'),
                C('¦'),
                C('¡'),
                n,
                n,
                n,
                n,
                n,
                n,
            ],
            special_row,
        ],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WifiJobState {
    #[default]
    Idle,
    Scanning,
    Connecting,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiInfo {
    pub ssid: String,
    pub ip: String,
    pub mac: String,
    pub gateway: String,
    pub signal: u8,
    pub secured: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiUiState {
    pub networks: Vec<WifiNetwork>,
    /// Fila seleccionada: 0 = interruptor On/Off; `n > 0` = red `n - 1`.
    pub sel: usize,
    pub scroll: usize,
    pub job: WifiJobState,
    pub status: String,
    pub ssid: String,
    pub password: String,
    pub show_password: bool,
    pub layout: WifiOskLayout,
    pub osk_row: usize,
    pub osk_col: usize,
    pub info: WifiInfo,
}

impl WifiUiState {
    pub fn scanning(&self) -> bool {
        self.job == WifiJobState::Scanning
    }
    pub fn connecting(&self) -> bool {
        self.job == WifiJobState::Connecting
    }
}

/// Tipo de dispositivo Bluetooth para su icono en la lista.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BtDeviceKind {
    Gamepad,
    Audio,
    Keyboard,
    #[default]
    Unknown,
}

/// Clasifica un dispositivo por el `Icon` de BlueZ, sus UUIDs de servicio
/// y, en último término, la clase mayor del CoD. Los UUIDs llegan con o
/// sin el prefijo `0000…-0000-1000-8000-00805f9b34fb` (forma corta típica).
pub fn bt_device_kind(icon: &str, class: u32, uuids: &[String]) -> BtDeviceKind {
    let has = |short: &str| {
        let short_digits = short.trim_start_matches("0x");
        uuids.iter().any(|u| {
            let u = u.trim().trim_start_matches("0x").to_ascii_lowercase();
            u == short_digits
                || u.strip_prefix("0000")
                    .and_then(|rest| rest.strip_suffix("-0000-1000-8000-00805f9b34fb"))
                    .map(|mid| mid == short_digits)
                    .unwrap_or(false)
        })
    };
    if icon.contains("keyboard") {
        return BtDeviceKind::Keyboard;
    }
    if icon.contains("gaming") || icon.contains("gamepad") || icon.contains("joystick") {
        return BtDeviceKind::Gamepad;
    }
    if icon.contains("audio") || icon.contains("headphone") || icon.contains("headset") {
        return BtDeviceKind::Audio;
    }
    // Audio: A2DP sink/source (110b/110a), AVRCP (110e), HFP (111e/111f).
    if has("0x110b") || has("0x110a") || has("0x110e") || has("0x111e") || has("0x111f") {
        return BtDeviceKind::Audio;
    }
    // HID: HOGP 1812 (BLE) / perfil HID 1124; el icono/teclado ya salió.
    if has("0x1812") || has("0x1124") {
        return BtDeviceKind::Gamepad;
    }
    // CoD: clase mayor 4 = Audio/Video, 5 = Peripheral (mando/teclado).
    match (class >> 8) & 0x1f {
        4 => BtDeviceKind::Audio,
        5 => BtDeviceKind::Gamepad,
        _ => BtDeviceKind::Unknown,
    }
}

/// Un dispositivo Bluetooth tal como lo reporta BlueZ (`Device1`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BtDevice {
    pub address: String,
    pub name: String,
    pub kind: BtDeviceKind,
    pub paired: bool,
    pub connected: bool,
    pub trusted: bool,
    /// RSSI en dBm (negativo); 0 si BlueZ no lo reporta aún.
    pub rssi: i16,
}

/// Orden de la lista BT: conectados, luego emparejados, luego descubiertos
/// por RSSI descendente; empates por nombre. Misma regla que la pantalla.
pub fn sort_bt_devices(devices: &mut [BtDevice]) {
    fn rank(d: &BtDevice) -> u8 {
        if d.connected {
            0
        } else if d.paired {
            1
        } else {
            2
        }
    }
    devices.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| b.rssi.cmp(&a.rssi))
            .then_with(|| a.name.cmp(&b.name))
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BtJobState {
    #[default]
    Idle,
    Scanning,
    Working,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BluetoothUiState {
    pub devices: Vec<BtDevice>,
    /// Fila seleccionada: 0 = interruptor On/Off; `n > 0` = dispositivo `n - 1`.
    pub sel: usize,
    pub scroll: usize,
    pub job: BtJobState,
    pub status: String,
}

impl BluetoothUiState {
    pub fn scanning(&self) -> bool {
        self.job == BtJobState::Scanning
    }
    pub fn working(&self) -> bool {
        self.job == BtJobState::Working
    }
    pub fn busy(&self) -> bool {
        self.job != BtJobState::Idle
    }
    pub fn device_at(&self, row: usize) -> Option<&BtDevice> {
        row.checked_sub(1).and_then(|i| self.devices.get(i))
    }
}

/// Última pantalla del usuario y su contexto básico, persistida para
/// restaurarla siempre al arrancar (haya o no pantalla fijada). Los
/// archivos antiguos solo traen `route`/`system_sel`/`game_sel`: el resto
/// cae a cero por `#[serde(default)]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Navigation {
    pub route: Route,
    pub system_sel: usize,
    pub game_sel: usize,
    /// Índice en `AllGames`.
    pub allgame_sel: usize,
    /// Índice en `Favorites`.
    pub favorite_sel: usize,
    /// Índice en `RecentGames`.
    pub recent_sel: usize,
}

impl Navigation {
    /// Written under the resolved userdata directory.
    pub const FILE: &'static str = "navigation.toml";

    /// Serializa la navegación a bytes TOML para escritura atómica diferida.
    pub fn to_bytes(&self) -> std::io::Result<Vec<u8>> {
        let text = toml::to_string(self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        Ok(text.into_bytes())
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let text = toml::to_string(self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        crate::persist::atomic_write_toml(&dir.join(Self::FILE), &text)
    }

    /// Guarda la navegación usando `atomic_write_data` (sync_data en vez de
    /// sync_all): más ligero para guardados frecuentes, suficiente porque
    /// `save_before_power` hace el volcado garantizado con sync_all.
    pub fn save_data(&self, dir: &Path) -> std::io::Result<()> {
        let bytes = self.to_bytes()?;
        crate::persist::atomic_write_data(&dir.join(Self::FILE), &bytes)
    }

    pub fn load(dir: &Path) -> Option<Self> {
        let path = dir.join(Self::FILE);
        let text = crate::persist::read_toml_with_backup(&path)?;
        match toml::from_str::<Self>(&text) {
            Ok(nav) => Some(nav),
            Err(error) => {
                eprintln!(
                    "start-core: invalid navigation TOML {}: {error}",
                    path.display()
                );
                None
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub until: Instant,
}

/// Fase del panel contextual de la tarjeta de estadísticas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsPhase {
    /// Lista de opciones (Favorito / Reset / Core).
    Options,
    /// Confirmación de alternar favorito.
    ConfirmFavorite,
    /// Confirmación de resetear el tiempo de juego.
    ConfirmReset,
    /// Lista de cores disponibles del sistema.
    CoreList,
}

/// Panel contextual dentro de la tarjeta de estadísticas, abierto con
/// un long-press de `Start` sobre un juego. Bloquea la navegación de
/// la lista hasta cerrarlo con otro long-press de `Start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatsPanel {
    /// Fila activa en la fase `Options` (0 favorito, 1 reset, 2 core).
    pub selected: usize,
    pub phase: StatsPhase,
    /// Ficheros de core disponibles para el sistema (solo presenten en
    /// disco); la fila Core existe solo si hay más de uno.
    pub cores: Vec<String>,
    /// Core preseleccionado en la fase `CoreList`.
    pub core_sel: usize,
    /// Selector horizontal de confirmación: `false` = No (defecto
    /// seguro), `true` = Yes. Left elige Yes, Right elige No.
    pub confirm_yes: bool,
}

impl StatsPanel {
    /// Opciones visibles según haya o no fila de Core.
    pub fn option_count(&self) -> usize {
        2 + usize::from(self.cores.len() > 1)
    }
}

/// All mutable UI state. Owned by the event loop and borrowed by the renderer.
#[derive(Debug, Clone)]
pub struct AppState {
    pub route: Route,
    /// Última pantalla principal (`is_main_route`) desde la que se abrió una
    /// transitoria; es el origen que `navigation()` persiste y al que
    /// vuelven las subpantallas del menú/ajustes.
    pub settings_return: Route,
    pub nav_stack: Vec<NavFrame>,
    /// Ruta fijada con `Select + Y`; `None` = carrusel libre.
    pub pinned_route: Option<Route>,
    /// Deadline del icono de pin visible tras fijarlo o pulsar `L1/R1`.
    pub pin_indicator_until: Option<Instant>,
    pub overlay: Overlay,
    pub system_sel: usize,
    pub game_sel: usize,
    pub system_scroll: usize,
    pub game_scroll: usize,
    pub system_page: usize,
    pub game_page: usize,
    pub menu_sel: usize,
    pub recent_sel: usize,
    pub recent_scroll: usize,
    pub recent_page: usize,
    pub allgame_sel: usize,
    pub allgame_scroll: usize,
    pub allgame_page: usize,
    pub favorite_games: Vec<RecentGame>,
    pub favorite_sel: usize,
    pub favorite_scroll: usize,
    pub favorite_page: usize,
    pub recent_games: Vec<RecentGame>,
    /// Metadatos acumulados por juego (tiempo/core), persistidos aunque no estén en recientes.
    pub game_stats: Vec<RecentGame>,
    /// Fila activa de `Customize` (0 = Background, 1 = Battery Percentage,
    /// 2 = Clock, 3 = Screen Timeout, 4 = Boot Splash).
    pub customize_sel: usize,
    /// Nombres de archivo PNG disponibles para el fondo `Background`.
    pub available_wallpapers: Vec<String>,
    /// Fondo elegido (`None` = por defecto); guardado como `wallpaper`.
    pub wallpaper: Option<String>,
    pub battery_percentage: BatteryPercentage,
    pub clock: ClockVisibility,
    pub screen_timeout: ScreenTimeout,
    /// Minutos en Sleep antes de apagar solo (0 = Off), espejo de settings.
    pub auto_power_off_mins: u16,
    /// Interruptor `Boot Splash` de `Customize` / `settings.toml`
    /// (por defecto `true`).
    pub boot_splash: bool,
    /// LED de juego de `Customize` / `settings.toml` (por defecto `true`).
    pub game_led: bool,
    /// Saturation step aplicado a la UI (0..=9, 0 = Off), espejo de
    /// `UserSettings.saturation`.
    pub saturation: u8,
    /// Contrast step aplicado a la UI (0..=9, 0 = Off), espejo de
    /// `UserSettings.contrast`.
    pub contrast: u8,
    /// Editor Date & Time en curso (`Route::Clock`); `None` fuera de ella.
    pub clock_picker: Option<crate::ClockPicker>,
    /// Formato 24 h activo, espejo de `UserSettings.clock_24h`.
    pub clock_24h: bool,
    /// Preferencia de hora de red, espejo de `UserSettings.network_time`.
    pub network_time: bool,
    /// Vista principal a la que se entra tras confirmar `Route::Splash`
    /// (la configurada/restaurada, p. ej. `Systems` o `RecentGames`).
    pub splash_destination: Route,
    /// Instante en que se entró en `Route::Splash`; origen del parpadeo.
    pub splash_started_at: Option<Instant>,
    /// Instante en que empezó el fundido a negro de salida de Splash.
    pub splash_fade_started_at: Option<Instant>,
    /// Última fase de parpadeo ya repintada, para marcar `dirty` sólo al
    /// cruzar el borde de 500 ms.
    pub splash_blink_on: bool,
    pub bluetooth: BluetoothUiState,
    /// Intención BT persistida (espejo de `settings.bluetooth`), como
    /// `wifi_intent`: los toggles la siguen, no el probe con retardo.
    pub bt_intent: bool,
    pub wifi: WifiUiState,
    /// Valor formateado de la fila SD de About (`42% · 34.1 GB free`),
    /// calculado por la app al entrar en la ruta; `None` hasta la
    /// primera entrada (la fila degrada a `--`).
    pub sd_storage: Option<String>,
    /// Primera línea visible de la lista de Help (se acota en el render
    /// contra la longitud real; se reinicia al entrar en la ruta).
    pub help_scroll: usize,
    /// Persisted user intent, mirrored from `settings.wifi`. The toggle key
    /// follows this, never the lagging hardware probe, so a failed attempt is
    /// not repeated by accident.
    pub wifi_intent: bool,
    pub status: PlatformSnapshot,
    pub osd: Osd,
    pub toast: Option<Toast>,
    pub launch_block_until: Option<Instant>,
    pub dirty: bool,
    pub demo: bool,
    /// Marquee genérico de listas: (ruta, selección, subselección) + inicio.
    pub marquee_key: Option<(Route, usize, usize)>,
    pub marquee_started: Option<Instant>,
    /// ¿El juego seleccionado tiene partidas guardadas? Se calcula al
    /// cambiar de selección (nunca en el bucle de dibujo) y se invalida al
    /// volver de una partida.
    pub selected_has_saves: bool,
    /// Clave (tag, ROM) contra la que se calculó `selected_has_saves`.
    pub saves_cache_key: Option<(String, PathBuf)>,
    /// Pantalla de apagado: `Some(selected)` while the modal is visible.
    /// Navigation is deliberately untouched so Back returns exactly where it was.
    pub power_modal: Option<usize>,
    /// Panel contextual de la tarjeta de estadísticas (long-press de
    /// `Start`); `None` en el uso normal de listas.
    pub stats_panel: Option<StatsPanel>,
}

impl AppState {
    pub fn new(status: PlatformSnapshot) -> Self {
        Self {
            route: Route::Systems,
            settings_return: Route::Systems,
            nav_stack: Vec::new(),
            pinned_route: None,
            pin_indicator_until: None,
            overlay: Overlay::None,
            system_sel: 0,
            game_sel: 0,
            system_scroll: 0,
            game_scroll: 0,
            system_page: 1,
            game_page: 1,
            menu_sel: 0,
            recent_sel: 0,
            recent_scroll: 0,
            recent_page: 1,
            allgame_sel: 0,
            allgame_scroll: 0,
            allgame_page: 1,
            favorite_games: Vec::new(),
            favorite_sel: 0,
            favorite_scroll: 0,
            favorite_page: 1,
            recent_games: Vec::new(),
            game_stats: Vec::new(),
            customize_sel: 0,
            available_wallpapers: Vec::new(),
            wallpaper: None,
            battery_percentage: BatteryPercentage::Hidden,
            clock: ClockVisibility::Shown,
            screen_timeout: ScreenTimeout::OneMin,
            auto_power_off_mins: 0,
            boot_splash: true,
            game_led: true,
            saturation: 0,
            contrast: 0,
            clock_picker: None,
            clock_24h: true,
            network_time: false,
            splash_destination: Route::Systems,
            splash_started_at: None,
            splash_fade_started_at: None,
            splash_blink_on: true,
            bluetooth: BluetoothUiState::default(),
            bt_intent: false,
            wifi: WifiUiState::default(),
            sd_storage: None,
            help_scroll: 0,
            wifi_intent: false,
            status,
            osd: Osd::default(),
            toast: None,
            launch_block_until: None,
            dirty: true,
            demo: false,
            marquee_key: None,
            marquee_started: None,
            power_modal: None,
            stats_panel: None,
            selected_has_saves: false,
            saves_cache_key: None,
        }
    }

    /// Crea el estado y carga favoritos desde `favorites.json` en `userdata_dir`.
    ///
    /// Un archivo ausente, vacío o inválido produce una lista vacía. Los recientes
    /// siguen cargándose por el camino actual de `start-app`.
    pub fn new_with_userdata(status: PlatformSnapshot, userdata_dir: &Path) -> Self {
        let mut state = Self::new(status);
        state.favorite_games = Self::load_favorites(userdata_dir);
        state
    }

    pub fn selected_system<'a>(&self, catalog: &'a Catalog) -> Option<&'a System> {
        catalog.system(self.system_sel)
    }

    pub fn selected_game<'a>(&self, catalog: &'a Catalog) -> Option<&'a Game> {
        catalog.games(self.system_sel).get(self.game_sel)
    }

    pub fn selected_recent(&self) -> Option<&RecentGame> {
        self.recent_games.get(self.recent_sel)
    }

    /// Selected entry of the global all-games list, together with its system.
    pub fn selected_all_game<'a>(&self, catalog: &'a Catalog) -> Option<(&'a System, &'a Game)> {
        catalog.all_game(self.allgame_sel)
    }

    fn nav_frame(&self) -> NavFrame {
        NavFrame {
            route: self.route,
            overlay: self.overlay,
            system_sel: self.system_sel,
            game_sel: self.game_sel,
            system_scroll: self.system_scroll,
            game_scroll: self.game_scroll,
            allgame_sel: self.allgame_sel,
            allgame_scroll: self.allgame_scroll,
            recent_sel: self.recent_sel,
            recent_scroll: self.recent_scroll,
            favorite_sel: self.favorite_sel,
            favorite_scroll: self.favorite_scroll,
            menu_sel: self.menu_sel,
            customize_sel: self.customize_sel,
            wifi_sel: self.wifi.sel,
            wifi_scroll: self.wifi.scroll,
            bluetooth_sel: self.bluetooth.sel,
            bluetooth_scroll: self.bluetooth.scroll,
        }
    }

    fn restore_frame(&mut self, f: NavFrame) {
        self.route = f.route;
        self.overlay = f.overlay;
        self.system_sel = f.system_sel;
        self.game_sel = f.game_sel;
        self.system_scroll = f.system_scroll;
        self.game_scroll = f.game_scroll;
        self.allgame_sel = f.allgame_sel;
        self.allgame_scroll = f.allgame_scroll;
        self.recent_sel = f.recent_sel;
        self.recent_scroll = f.recent_scroll;
        self.favorite_sel = f.favorite_sel;
        self.favorite_scroll = f.favorite_scroll;
        self.menu_sel = f.menu_sel;
        self.customize_sel = f.customize_sel;
        self.wifi.sel = f.wifi_sel;
        self.wifi.scroll = f.wifi_scroll;
        self.bluetooth.sel = f.bluetooth_sel;
        self.bluetooth.scroll = f.bluetooth_scroll;
    }

    pub fn push_nav(&mut self) {
        self.nav_stack.push(self.nav_frame());
    }

    pub fn pop_nav(&mut self) -> bool {
        if let Some(f) = self.nav_stack.pop() {
            self.restore_frame(f);
            self.dirty = true;
            true
        } else {
            self.reset_to_systems();
            false
        }
    }

    /// Reinicia navegación a `Systems`, primera pestaña del carrusel.
    fn reset_to_systems(&mut self) {
        self.customize_sel = 0;
        self.route = Route::Systems;
        self.nav_stack.clear();
        self.overlay = Overlay::None;
        self.power_modal = None;
        self.menu_sel = 0;
        self.recent_sel = 0;
        self.recent_scroll = 0;
        self.allgame_sel = 0;
        self.allgame_scroll = 0;
        self.settings_return = Route::Systems;
        self.splash_started_at = None;
        self.splash_fade_started_at = None;
        self.splash_blink_on = true;
        self.reset_marquee();
        self.dirty = true;
    }

    /// Aplica las preferencias persistidas de `Customize` antes del primer frame.
    pub fn apply_customize_settings(
        &mut self,
        battery_percentage: BatteryPercentage,
        clock: ClockVisibility,
        screen_timeout: ScreenTimeout,
        auto_power_off_mins: u16,
        boot_splash: bool,
        game_led: bool,
    ) {
        self.battery_percentage = battery_percentage;
        self.clock = clock;
        self.screen_timeout = screen_timeout;
        self.auto_power_off_mins = auto_power_off_mins;
        self.boot_splash = boot_splash;
        self.game_led = game_led;
        // Sin reset de navegación: al arrancar debe sobrevivir la última
        // pantalla restaurada (ver `restore`), no volver siempre a Systems.
    }

    /// Vista a la que debe llevar Splash: siempre la última pantalla del
    /// usuario (la restaurada al arrancar), haya o no pantalla fijada.
    /// El pin no impone destino aquí; solo se vuelve a él con su atajo
    /// (`L1`/`R1`). Nunca `Splash` ni una pestaña vacía.
    fn splash_home_route(&self) -> Route {
        let route = match self.route {
            Route::Systems
            | Route::Games
            | Route::AllGames
            | Route::RecentGames
            | Route::Favorites => self.route,
            _ => Route::Systems,
        };
        match route {
            Route::RecentGames if self.recent_games.is_empty() => Route::Systems,
            Route::Favorites if self.favorite_games.is_empty() => Route::Systems,
            _ => route,
        }
    }

    /// Entra en `Route::Splash` guardando la vista principal actual como
    /// destino. Sin pila de navegación: al confirmar no se puede volver a
    /// Splash con B.
    pub fn enter_splash(&mut self, now: Instant) {
        let destination = self.splash_home_route();
        self.splash_destination = destination;
        self.settings_return = destination;
        self.route = Route::Splash;
        self.nav_stack.clear();
        self.splash_started_at = Some(now);
        self.splash_fade_started_at = None;
        self.splash_blink_on = true;
        self.overlay = Overlay::None;
        self.power_modal = None;
        self.reset_marquee();
        self.dirty = true;
    }

    /// ¿Debe verse `PRESS START TO PLAY` en `now`? Visible durante los
    /// primeros 500 ms de cada período de 1000 ms desde la entrada en Splash.
    pub fn splash_press_visible(&self, now: Instant) -> bool {
        let Some(started) = self.splash_started_at else {
            return true;
        };
        let elapsed = now.saturating_duration_since(started);
        elapsed.as_millis() / SPLASH_BLINK_INTERVAL.as_millis() % 2 == 0
    }

    /// Progreso 0..=1 del fundido a negro de salida, o `None` si no hay fundido.
    pub fn splash_fade_fraction(&self, now: Instant) -> Option<f32> {
        let started = self.splash_fade_started_at?;
        let elapsed = now.saturating_duration_since(started);
        Some((elapsed.as_secs_f32() / SPLASH_FADE_DURATION.as_secs_f32()).clamp(0.0, 1.0))
    }

    /// Próximo instante en que Splash debe repintarse solo: el siguiente
    /// borde de parpadeo (500 ms) o el fin del fundido (150 ms).
    pub fn next_splash_deadline(&self, now: Instant) -> Option<Instant> {
        if self.route != Route::Splash {
            return None;
        }
        if let Some(started) = self.splash_fade_started_at {
            return Some(started + SPLASH_FADE_DURATION);
        }
        let started = self.splash_started_at?;
        let elapsed = now.saturating_duration_since(started);
        let step = SPLASH_BLINK_INTERVAL.as_millis().max(1);
        let periods = elapsed.as_millis() / step + 1;
        let next_ms = u64::try_from(periods * step).unwrap_or(u64::MAX);
        Some(started + Duration::from_millis(next_ms))
    }

    /// Sale de Splash hacia su destino cuando el fundido de 150 ms termina.
    /// Devuelve `true` si este tick cambió de ruta.
    fn finish_splash_fade_if_due(&mut self, now: Instant) -> bool {
        if self.route != Route::Splash {
            return false;
        }
        let Some(started) = self.splash_fade_started_at else {
            return false;
        };
        if now.saturating_duration_since(started) < SPLASH_FADE_DURATION {
            return false;
        }
        self.finish_splash_now();
        true
    }

    /// Sale de `Route::Splash` al instante, sin fundido, hacia
    /// `splash_destination` (normalizado: nunca Splash ni pestaña vacía).
    /// Lo usa el retorno desde un juego: el Boot Splash es exclusivo del
    /// arranque en frío, así que al volver del jugador (p. ej. tras un
    /// auto-resume que lanzó la partida con la ruta aún en Splash) el
    /// launcher aterriza directamente en la última vista, sin mostrar
    /// `PRESS START TO PLAY` otra vez. No-op fuera de Splash.
    pub fn finish_splash_now(&mut self) {
        if self.route != Route::Splash {
            return;
        }
        let destination = match self.splash_destination {
            Route::Splash => Route::Systems,
            Route::RecentGames if self.recent_games.is_empty() => Route::Systems,
            Route::Favorites if self.favorite_games.is_empty() => Route::Systems,
            route => route,
        };
        self.route = destination;
        // Solo una pantalla principal es un origen válido de retorno (el
        // reloj forzado puede usar `Clock` como destino del splash; ahí se
        // conserva el origen previo para no fijar una ruta transitoria).
        if Self::is_main_route(destination) {
            self.settings_return = destination;
        }
        self.nav_stack.clear();
        self.splash_started_at = None;
        self.splash_fade_started_at = None;
        self.splash_blink_on = true;
        self.dirty = true;
    }

    /// Sustituye la lista de fondos disponibles (`*.png`) y sincroniza
    /// `self.wallpaper`: si la selección actual no está en la lista, vuelve a
    /// `None`; si la lista queda vacía, `wallpaper` también pasa a `None`.
    pub fn set_available_wallpapers(&mut self, names: Vec<String>) {
        // Dedupe por nombre normalizado (minúsculas) y fuera `bg.png`:
        // es siempre el slot Default embebido, nunca un fondo extra.
        let mut seen = std::collections::HashSet::new();
        self.available_wallpapers = names
            .into_iter()
            .filter(|name| !name.eq_ignore_ascii_case("bg.png"))
            .filter(|name| seen.insert(name.to_lowercase()))
            .collect();
        if self.available_wallpapers.is_empty() {
            self.wallpaper = None;
        } else if let Some(current) = self.wallpaper.as_ref() {
            if !self.available_wallpapers.iter().any(|name| name == current) {
                self.wallpaper = None;
            }
        }
    }

    pub fn is_root(&self) -> bool {
        self.route == Route::Systems
    }

    /// El menú principal se abre solo con Menu (Start es no-op reservado
    /// en toda la UI) en Systems, Games, AllGames, Favorites y RecentGames.
    pub fn can_open_menu(&self) -> bool {
        matches!(
            self.route,
            Route::Systems | Route::Games | Route::AllGames | Route::Favorites | Route::RecentGames
        )
    }

    pub fn is_text_input_route(&self) -> bool {
        matches!(self.route, Route::WifiPassword)
    }

    /// Nombre del archivo JSON de favoritos dentro del directorio `userdata`.
    pub fn favorites_file() -> &'static str {
        "favorites.json"
    }

    pub fn is_favorite(&self, system_id: &str, rom_path: &Path) -> bool {
        self.favorite_games
            .iter()
            .any(|g| g.system_tag == system_id && g.rom_path.as_path() == rom_path)
    }

    /// Añade al inicio si no estaba o elimina si ya estaba.
    ///
    /// Devuelve `true` si el elemento quedó añadido. Ajusta selección y scroll
    /// para que no apunten fuera de la lista y normaliza la ruta del carrusel.
    pub fn toggle_favorite(&mut self, item: RecentGame) -> bool {
        let system_tag = item.system_tag.as_str();
        let rom_path = item.rom_path.as_path();
        if let Some(index) = self
            .favorite_games
            .iter()
            .position(|g| g.system_tag == system_tag && g.rom_path.as_path() == rom_path)
        {
            self.favorite_games.remove(index);
            self.clamp_favorites();
            self.normalize_carousel_route();
            false
        } else {
            self.favorite_games.insert(0, item);
            self.favorite_sel = 0;
            self.favorite_scroll = 0;
            true
        }
    }

    pub fn remove_selected_favorite(&mut self) {
        if self.favorite_sel < self.favorite_games.len() {
            self.favorite_games.remove(self.favorite_sel);
            self.clamp_favorites();
            self.normalize_carousel_route();
        }
    }

    pub fn clear_favorites(&mut self) {
        self.favorite_games.clear();
        self.favorite_sel = 0;
        self.favorite_scroll = 0;
        self.favorite_page = 1;
        self.normalize_carousel_route();
    }

    pub fn save_favorites(&self, userdata_dir: &Path) -> std::io::Result<()> {
        #[derive(Serialize)]
        struct Wrap<'a> {
            games: &'a [RecentGame],
        }
        let text = serde_json::to_string_pretty(&Wrap {
            games: &self.favorite_games,
        })
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let path = userdata_dir.join(Self::favorites_file());
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Atómica (temporal + sync + rename): un corte a mitad nunca deja
        // un `favorites.json` truncado que la carga degrade a lista vacía.
        crate::persist::atomic_write(&path, text.as_bytes())
    }

    /// Carga favoritos desde `favorites.json`. Archivo ausente, vacío o inválido
    /// produce lista vacía. Se aceptan `{"games":[...]}`, `{"favorites":[...]}`
    /// o un array JSON directo.
    pub fn load_favorites(dir: &Path) -> Vec<RecentGame> {
        let path = dir.join(Self::favorites_file());
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        if text.trim().is_empty() {
            return Vec::new();
        }

        #[derive(Deserialize, Default)]
        struct Wrap {
            #[serde(default)]
            games: Vec<RecentGame>,
            #[serde(default)]
            favorites: Vec<RecentGame>,
        }

        if let Ok(wrap) = serde_json::from_str::<Wrap>(&text) {
            return if !wrap.games.is_empty() {
                wrap.games
            } else {
                wrap.favorites
            };
        }

        if let Ok(games) = serde_json::from_str::<Vec<RecentGame>>(&text) {
            return games;
        }

        Vec::new()
    }

    /// Carrusel principal en orden fijo; oculta pestañas vacías.
    pub fn carousel_routes(&self) -> Vec<Route> {
        let mut routes = vec![Route::Systems, Route::AllGames];
        if !self.favorite_games.is_empty() {
            routes.push(Route::Favorites);
        }
        if !self.recent_games.is_empty() {
            routes.push(Route::RecentGames);
        }
        routes
    }

    pub fn is_carousel_route(route: Route) -> bool {
        matches!(
            route,
            Route::Systems | Route::AllGames | Route::Favorites | Route::RecentGames
        )
    }

    /// ¿Pantalla principal (persistible) frente a una transitoria?
    ///
    /// Es el carrusel (`is_carousel_route`) más `Games`, la lista de juegos
    /// de un sistema, que se abre desde `Systems` y también es un destino
    /// real del usuario. Este es el único conjunto válido para
    /// `settings_return` y para el `route` de `navigation()`.
    pub fn is_main_route(route: Route) -> bool {
        Self::is_carousel_route(route) || route == Route::Games
    }

    /// `Select + Y`: fija la ruta actual o la libera si ya estaba fijada.
    ///
    /// Devuelve `true` cuando la ruta queda fijada. Al fijar (o volver a fijar
    /// otra), el icono de pin es visible durante 3 s.
    pub fn toggle_pin_current(&mut self, now: Instant) -> bool {
        if self.pinned_route == Some(self.route) {
            self.pinned_route = None;
            self.pin_indicator_until = None;
            false
        } else {
            self.pinned_route = Some(self.route);
            self.pin_indicator_until = Some(now + Duration::from_secs(3));
            true
        }
    }

    /// Reabre el indicador 3 s si hay una ruta fijada.
    pub fn trigger_pin_indicator(&mut self, now: Instant) {
        if self.pinned_route.is_some() {
            self.pin_indicator_until = Some(now + Duration::from_secs(3));
        }
    }

    /// El icono sólo se dibuja durante la ventana de 3 s; el pin sigue activo.
    pub fn pin_icon_visible(&self, now: Instant) -> bool {
        self.pinned_route.is_some() && self.pin_indicator_until.is_some_and(|until| now < until)
    }

    /// Mueve la selección por el carrusel con wrap. `direction < 0` retrocede y
    /// `direction > 0` avanza. Las rutas vacías no están incluidas.
    pub fn step_carousel(&mut self, direction: i32) {
        self.normalize_carousel_route();
        let routes = self.carousel_routes();
        if routes.is_empty() {
            return;
        }
        let current = routes
            .iter()
            .position(|route| *route == self.route)
            .unwrap_or(0) as i32;
        let len = routes.len() as i32;
        let next = (current + direction).rem_euclid(len) as usize;
        if let Some(route) = routes.get(next).copied() {
            self.route = route;
            // La pestaña activa es siempre el origen al que vuelven las
            // pantallas transitorias: se refresca aquí para que un guardado
            // posterior (p. ej. en el menú o antes de apagar) conserve la
            // pestaña recién elegida.
            self.settings_return = route;
            self.dirty = true;
        }
    }

    /// Si la pestaña activa desaparece porque su lista quedó vacía, vuelve a la
    /// pestaña válida anterior del carrusel.
    pub fn normalize_carousel_route(&mut self) {
        // Un pin sobre una pestaña que acaba de vaciarse deja de tener sentido.
        let pinned_invalid = match self.pinned_route {
            Some(Route::Favorites) => self.favorite_games.is_empty(),
            Some(Route::RecentGames) => self.recent_games.is_empty(),
            _ => false,
        };
        if pinned_invalid {
            self.pinned_route = None;
            self.pin_indicator_until = None;
        }

        let invalid = match self.route {
            Route::Favorites if self.favorite_games.is_empty() => Route::Favorites,
            Route::RecentGames if self.recent_games.is_empty() => Route::RecentGames,
            _ => return,
        };
        let invalid_pos = match invalid {
            Route::Favorites => 2,
            Route::RecentGames => 3,
            _ => return,
        };
        let routes = self.carousel_routes();
        self.route = routes
            .iter()
            .take(invalid_pos)
            .next_back()
            .copied()
            .unwrap_or(Route::Systems);
    }

    fn clamp_favorites(&mut self) {
        if self.favorite_games.is_empty() {
            self.favorite_sel = 0;
            self.favorite_scroll = 0;
        } else {
            self.favorite_sel = self.favorite_sel.min(self.favorite_games.len() - 1);
            if self.favorite_scroll > self.favorite_sel {
                self.favorite_scroll = self.favorite_sel;
            }
            let max_scroll = self.favorite_games.len().saturating_sub(1);
            if self.favorite_scroll > max_scroll {
                self.favorite_scroll = max_scroll;
            }
        }
    }

    /// Elimina de recientes y favoritos las entradas cuyo ROM ya no existe
    /// en disco (p. ej. borrado en caliente) y acota las selecciones de
    /// ambas listas al nuevo tamaño. Devuelve `true` si quitó algo.
    pub fn prune_missing_roms(&mut self) -> bool {
        let before = (self.recent_games.len(), self.favorite_games.len());
        self.recent_games.retain(|g| g.rom_path.exists());
        self.favorite_games.retain(|g| g.rom_path.exists());
        if self.recent_games.is_empty() {
            self.recent_sel = 0;
            self.recent_scroll = 0;
        } else {
            self.recent_sel = self.recent_sel.min(self.recent_games.len() - 1);
            if self.recent_scroll > self.recent_sel {
                self.recent_scroll = self.recent_sel;
            }
        }
        self.clamp_favorites();
        let changed = (self.recent_games.len(), self.favorite_games.len()) != before;
        if changed {
            self.dirty = true;
        }
        changed
    }

    /// Acota los índices de selección de las listas del catálogo (sistemas,
    /// juegos del sistema y lista global) al tamaño actual tras un rescan:
    /// `len - 1` como máximo, o `0` cuando la lista queda vacía.
    pub fn clamp_selections(&mut self, catalog: &Catalog) {
        self.system_sel = self.system_sel.min(catalog.systems.len().saturating_sub(1));
        if self.system_scroll > self.system_sel {
            self.system_scroll = self.system_sel;
        }
        let games = catalog.games(self.system_sel).len();
        self.game_sel = self.game_sel.min(games.saturating_sub(1));
        if self.game_scroll > self.game_sel {
            self.game_scroll = self.game_sel;
        }
        self.allgame_sel = self
            .allgame_sel
            .min(catalog.total_games().saturating_sub(1));
        if self.allgame_scroll > self.allgame_sel {
            self.allgame_scroll = self.allgame_sel;
        }
    }

    pub fn push_recent(&mut self, system_tag: &str, rom_path: &Path, name: &str) {
        let existing = self
            .recent_games
            .iter()
            .find(|g| g.rom_path == rom_path)
            .cloned();
        self.recent_games.retain(|g| g.rom_path != rom_path);
        self.recent_games.insert(
            0,
            RecentGame {
                system_tag: system_tag.to_string(),
                rom_path: rom_path.to_path_buf(),
                name: name.to_string(),
                play_seconds: existing.as_ref().map(|g| g.play_seconds).unwrap_or(0),
                core: existing.and_then(|g| g.core),
            },
        );
        if self.recent_games.len() > MAX_RECENT_GAMES {
            self.recent_games.truncate(MAX_RECENT_GAMES);
        }
        self.recent_sel = 0;
        self.recent_scroll = 0;
    }

    /// Suma tiempo jugado y actualiza el core usado para un ROM.
    /// Persiste en recientes, favoritos (si aplica) y `game_stats` (persistente aunque salga de recientes).
    pub fn record_play_session(
        &mut self,
        system_tag: &str,
        rom_path: &Path,
        name: &str,
        elapsed_seconds: u64,
        core: Option<String>,
    ) {
        let clean = core.map(|c| clean_core_name(&c)).filter(|c| c != "AUTO");

        let existing = self.game_meta(system_tag, rom_path).cloned();
        let play_seconds = existing
            .as_ref()
            .map(|g| g.play_seconds)
            .unwrap_or(0)
            .saturating_add(elapsed_seconds);
        let core_name = clean.clone().or_else(|| existing.and_then(|g| g.core));

        let entry = RecentGame {
            system_tag: system_tag.to_string(),
            rom_path: rom_path.to_path_buf(),
            name: name.to_string(),
            play_seconds,
            core: core_name.clone(),
        };

        // Recientes (tope).
        self.recent_games.retain(|g| g.rom_path != rom_path);
        self.recent_games.insert(0, entry.clone());
        if self.recent_games.len() > MAX_RECENT_GAMES {
            self.recent_games.truncate(MAX_RECENT_GAMES);
        }
        self.recent_sel = 0;
        self.recent_scroll = 0;

        // Favoritos (si existe).
        for fav in &mut self.favorite_games {
            if fav.system_tag == system_tag && fav.rom_path.as_path() == rom_path {
                fav.play_seconds = play_seconds;
                if let Some(ref c) = core_name {
                    fav.core = Some(c.clone());
                }
                if fav.name.is_empty() {
                    fav.name = name.to_string();
                }
            }
        }

        // Stats persistentes (no truncado por MAX_RECENT_GAMES).
        if let Some(stat) = self
            .game_stats
            .iter_mut()
            .find(|g| g.system_tag == system_tag && g.rom_path.as_path() == rom_path)
        {
            stat.play_seconds = play_seconds;
            if let Some(c) = core_name {
                stat.core = Some(c);
            }
            if stat.name.is_empty() {
                stat.name = name.to_string();
            }
        } else {
            self.game_stats.push(entry);
        }
    }

    /// Abre el panel contextual de estadísticas sobre el juego actual.
    pub fn open_stats_panel(&mut self, cores: Vec<String>, current_core: usize) {
        let core_sel = if cores.is_empty() {
            0
        } else {
            current_core.min(cores.len() - 1)
        };
        self.stats_panel = Some(StatsPanel {
            selected: 0,
            phase: StatsPhase::Options,
            cores,
            core_sel,
            confirm_yes: false,
        });
    }

    /// Cierra el panel contextual (long-press de `Start` de nuevo).
    pub fn close_stats_panel(&mut self) {
        self.stats_panel = None;
    }

    /// Juego sobre el que actúa el panel según la ruta actual.
    fn panel_selected_game(&self, catalog: &Catalog) -> Option<(String, PathBuf)> {
        match self.route {
            Route::Games => {
                let system = catalog.systems.get(self.system_sel)?;
                let game = system.games.get(self.game_sel)?;
                Some((system.tag.clone(), game.path.clone()))
            }
            Route::AllGames => self
                .selected_all_game(catalog)
                .map(|(system, game)| (system.tag.clone(), game.path.clone())),
            Route::Favorites => self
                .favorite_games
                .get(self.favorite_sel)
                .map(|g| (g.system_tag.clone(), g.rom_path.clone())),
            Route::RecentGames => self
                .selected_recent()
                .map(|g| (g.system_tag.clone(), g.rom_path.clone())),
            _ => None,
        }
    }

    /// Navegación dentro del panel de estadísticas. Solo existe cuando
    /// `stats_panel.is_some()`; no toca selección de juego ni rutas.
    /// `B` en Options no hace nada: el panel solo se cierra con `Start`
    /// (pulsación simple o long-press, gestionado en la sesión).
    fn handle_stats_panel(&mut self, action: Action, catalog: &Catalog) -> Effect {
        // Datos del juego seleccionado, antes de tomar el panel mutable.
        let panel_game = self.panel_selected_game(catalog);
        let panel_is_favorite = panel_game
            .as_ref()
            .is_some_and(|(tag, rom)| self.is_favorite(tag, rom));
        let panel_play_seconds = panel_game
            .as_ref()
            .and_then(|(tag, rom)| self.game_meta(tag, rom))
            .map(|g| g.play_seconds)
            .unwrap_or(0);
        let Some(panel) = self.stats_panel.as_mut() else {
            return Effect::None;
        };
        match panel.phase {
            StatsPhase::Options => match action {
                Action::Up => {
                    panel.selected = wrap(panel.selected, -1, panel.option_count());
                    Effect::None
                }
                Action::Down => {
                    panel.selected = wrap(panel.selected, 1, panel.option_count());
                    Effect::None
                }
                Action::Confirm => {
                    let selected = panel.selected;
                    match selected {
                        // Añadir es inmediato; quitar pide confirmación.
                        0 if panel_is_favorite => {
                            panel.phase = StatsPhase::ConfirmFavorite;
                            panel.confirm_yes = false;
                            Effect::None
                        }
                        0 => Effect::StatsToggleFavorite,
                        // Reset deshabilitado con el tiempo ya a 0.
                        1 => {
                            if panel_play_seconds == 0 {
                                Effect::None
                            } else {
                                panel.phase = StatsPhase::ConfirmReset;
                                panel.confirm_yes = false;
                                Effect::None
                            }
                        }
                        _ => {
                            panel.phase = StatsPhase::CoreList;
                            Effect::None
                        }
                    }
                }
                _ => Effect::None,
            },
            StatsPhase::ConfirmFavorite | StatsPhase::ConfirmReset => {
                let phase = panel.phase;
                match action {
                    // Selector horizontal: Left = Yes, Right = No.
                    Action::Left => {
                        panel.confirm_yes = true;
                        Effect::None
                    }
                    Action::Right => {
                        panel.confirm_yes = false;
                        Effect::None
                    }
                    Action::Confirm => {
                        let yes = panel.confirm_yes;
                        panel.phase = StatsPhase::Options;
                        panel.confirm_yes = false;
                        if !yes {
                            return Effect::None;
                        }
                        if phase == StatsPhase::ConfirmFavorite {
                            Effect::StatsToggleFavorite
                        } else {
                            Effect::StatsResetPlaytime
                        }
                    }
                    Action::Back => {
                        panel.phase = StatsPhase::Options;
                        panel.confirm_yes = false;
                        Effect::None
                    }
                    _ => Effect::None,
                }
            }
            StatsPhase::CoreList => match action {
                Action::Up => {
                    if !panel.cores.is_empty() {
                        panel.core_sel = wrap(panel.core_sel, -1, panel.cores.len());
                    }
                    Effect::None
                }
                Action::Down => {
                    if !panel.cores.is_empty() {
                        panel.core_sel = wrap(panel.core_sel, 1, panel.cores.len());
                    }
                    Effect::None
                }
                Action::Confirm => {
                    panel.phase = StatsPhase::Options;
                    match panel.cores.get(panel.core_sel).cloned() {
                        Some(core) => Effect::StatsSetCore(core),
                        None => Effect::None,
                    }
                }
                Action::Back => {
                    panel.phase = StatsPhase::Options;
                    Effect::None
                }
                _ => Effect::None,
            },
        }
    }

    /// Pone a cero el tiempo de juego en recientes, favoritos y stats.
    pub fn reset_play_seconds(&mut self, system_tag: &str, rom_path: &Path) {
        let matches =
            |g: &RecentGame| g.system_tag == system_tag && g.rom_path.as_path() == rom_path;
        for game in self
            .recent_games
            .iter_mut()
            .chain(self.favorite_games.iter_mut())
            .chain(self.game_stats.iter_mut())
        {
            if matches(game) {
                game.play_seconds = 0;
            }
        }
    }

    /// Guarda el core elegido para un juego en los tres almacenes de
    /// metadatos (misma forma que `record_play_session`).
    pub fn set_game_core(&mut self, system_tag: &str, rom_path: &Path, core: &str) {
        let clean = clean_core_name(core);
        let existing = self.game_meta(system_tag, rom_path).cloned();
        let name = existing
            .as_ref()
            .map(|g| g.name.clone())
            .unwrap_or_default();
        let play_seconds = existing.as_ref().map(|g| g.play_seconds).unwrap_or(0);
        let matches =
            |g: &RecentGame| g.system_tag == system_tag && g.rom_path.as_path() == rom_path;
        for game in self
            .recent_games
            .iter_mut()
            .chain(self.favorite_games.iter_mut())
            .chain(self.game_stats.iter_mut())
        {
            if matches(game) {
                game.core = Some(clean.clone());
            }
        }
        if !self.game_stats.iter().any(matches) {
            self.game_stats.push(RecentGame {
                system_tag: system_tag.to_string(),
                rom_path: rom_path.to_path_buf(),
                name,
                play_seconds,
                core: Some(clean),
            });
        }
    }

    /// Busca metadatos persistidos (tiempo/core) para un juego.
    pub fn game_meta(&self, system_tag: &str, rom_path: &Path) -> Option<&RecentGame> {
        self.game_stats
            .iter()
            .find(|g| g.system_tag == system_tag && g.rom_path.as_path() == rom_path)
            .or_else(|| {
                self.recent_games
                    .iter()
                    .find(|g| g.system_tag == system_tag && g.rom_path.as_path() == rom_path)
            })
            .or_else(|| {
                self.favorite_games
                    .iter()
                    .find(|g| g.system_tag == system_tag && g.rom_path.as_path() == rom_path)
            })
    }

    pub fn remove_selected_recent(&mut self) {
        if self.recent_sel < self.recent_games.len() {
            self.recent_games.remove(self.recent_sel);
            if self.recent_games.is_empty() {
                self.recent_sel = 0;
                self.recent_scroll = 0;
            } else if self.recent_sel >= self.recent_games.len() {
                self.recent_sel = self.recent_games.len() - 1;
            }
        }
    }

    pub fn clear_recent(&mut self) {
        self.recent_games.clear();
        self.recent_sel = 0;
        self.recent_scroll = 0;
    }

    pub fn recent_file() -> &'static str {
        "recent_games.toml"
    }

    pub fn save_recent(&self, dir: &Path) -> std::io::Result<()> {
        #[derive(Serialize)]
        struct Wrap<'a> {
            games: &'a [RecentGame],
            #[serde(skip_serializing_if = "<[_]>::is_empty")]
            game_stats: &'a [RecentGame],
        }
        let text = toml::to_string(&Wrap {
            games: &self.recent_games,
            game_stats: &self.game_stats,
        })
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::persist::atomic_write_toml(&dir.join(Self::recent_file()), &text)
    }

    pub fn load_recent(dir: &Path) -> (Vec<RecentGame>, Vec<RecentGame>) {
        let path = dir.join(Self::recent_file());
        let Some(text) = crate::persist::read_toml_with_backup(&path) else {
            return (Vec::new(), Vec::new());
        };
        #[derive(Deserialize, Default)]
        struct Wrap {
            #[serde(default)]
            games: Vec<RecentGame>,
            #[serde(default)]
            game_stats: Vec<RecentGame>,
        }
        let mut wrap: Wrap = toml::from_str(&text).unwrap_or_default();
        wrap.games.retain(|g| g.rom_path.is_file());
        wrap.games.truncate(MAX_RECENT_GAMES);
        wrap.game_stats.retain(|g| g.rom_path.is_file());
        (wrap.games, wrap.game_stats)
    }

    /// Última pantalla a persistir, con su contexto básico. Las rutas
    /// principales (`is_main_route`: el carrusel y `Games`) se guardan tal
    /// cual; desde una transitoria (`Splash`, `Menu`, `Settings` y demás
    /// subpantallas/modales) se guarda `settings_return`, que por invariante
    /// es siempre la última pantalla principal del usuario. Como red de
    /// seguridad, si `settings_return` no fuera principal se rescata el
    /// primer frame principal de `nav_stack` antes de caer a `Systems`.
    pub fn navigation(&self) -> Navigation {
        let route = if Self::is_main_route(self.route) {
            self.route
        } else if Self::is_main_route(self.settings_return) {
            self.settings_return
        } else {
            self.nav_stack
                .iter()
                .rev()
                .map(|frame| frame.route)
                .find(|route| Self::is_main_route(*route))
                .unwrap_or(Route::Systems)
        };
        Navigation {
            route,
            system_sel: self.system_sel,
            game_sel: self.game_sel,
            allgame_sel: self.allgame_sel,
            favorite_sel: self.favorite_sel,
            recent_sel: self.recent_sel,
        }
    }

    /// Aplica la última pantalla persistida, siempre (haya pin o no),
    /// clampando cada índice a lo que exista al arrancar. Una pestaña
    /// guardada que ya no existe (vacía) cae a `Systems`.
    pub fn restore(&mut self, nav: Navigation, catalog: &Catalog) {
        self.system_sel = nav.system_sel.min(catalog.systems.len().saturating_sub(1));
        let games = catalog.game_count(self.system_sel);
        self.game_sel = if games == 0 {
            0
        } else {
            nav.game_sel.min(games - 1)
        };
        let total_games = catalog.total_games();
        self.allgame_sel = if total_games == 0 {
            0
        } else {
            nav.allgame_sel.min(total_games - 1)
        };
        self.favorite_sel = if self.favorite_games.is_empty() {
            0
        } else {
            nav.favorite_sel.min(self.favorite_games.len() - 1)
        };
        self.recent_sel = if self.recent_games.is_empty() {
            0
        } else {
            nav.recent_sel.min(self.recent_games.len() - 1)
        };
        self.system_scroll = 0;
        self.game_scroll = 0;
        self.allgame_scroll = 0;
        self.favorite_scroll = 0;
        self.recent_scroll = 0;
        self.route = match nav.route {
            Route::Games if games > 0 => Route::Games,
            Route::AllGames if total_games > 0 => Route::AllGames,
            Route::Favorites if !self.favorite_games.is_empty() => Route::Favorites,
            Route::RecentGames if !self.recent_games.is_empty() => Route::RecentGames,
            _ => Route::Systems,
        };
        self.settings_return = self.route;
        self.overlay = Overlay::None;
        self.power_modal = None;
        self.dirty = true;
    }

    pub fn handle(&mut self, action: Action, catalog: &Catalog, now: Instant) -> Effect {
        if self.input_blocked(now) {
            return Effect::None;
        }
        self.dirty = true;

        // X nunca debe duplicar A: conserva sólo sus acciones propias en las
        // pantallas Wi-Fi (SCAN / DEL / FORGET). Y mantiene su acceso legacy.
        let action = match action {
            Action::Y if !matches!(self.route, Route::Wifi | Route::WifiPassword) => Action::Menu,
            a => a,
        };

        // Panel de estadísticas abierto: captura toda la navegación de
        // las vistas de juegos (lista bloqueada hasta long-press Start).
        if self.stats_panel.is_some() {
            let effect = self.handle_stats_panel(action, catalog);
            return self.apply_effect(effect);
        }

        let effect = match self.route {
            Route::Splash => self.handle_splash(action, now),
            Route::Menu => self.handle_menu(action),
            Route::Settings => match action {
                Action::Back => Effect::Back,
                Action::Menu | Action::Start => Effect::None,
                Action::Quit => Effect::Quit,
                _ => Effect::None,
            },
            Route::Systems => self.handle_systems(action, catalog, now),
            Route::Games => self.handle_games(action, catalog),
            Route::AllGames => self.handle_all_games(action, catalog),
            Route::Favorites => self.handle_favorites(action),
            Route::RecentGames => self.handle_recent(action),
            Route::Customize => self.handle_customize(action),
            Route::Wifi => self.handle_wifi(action),
            Route::Bluetooth => self.handle_bluetooth(action),
            Route::WifiPassword => self.handle_wifi_password(action),
            Route::WifiInfo => self.handle_wifi_info(action),
            Route::Help => self.handle_help(action),
            Route::About => match action {
                Action::Back => Effect::Back,
                Action::Menu | Action::Start => Effect::None,
                _ => Effect::None,
            },
            Route::Clock => self.handle_clock(action),
        };
        self.apply_effect(effect)
    }

    fn same_frame(a: &NavFrame, b: &NavFrame) -> bool {
        a.route == b.route
            && a.overlay == b.overlay
            && a.system_sel == b.system_sel
            && a.game_sel == b.game_sel
            && a.allgame_sel == b.allgame_sel
            && a.recent_sel == b.recent_sel
            && a.favorite_sel == b.favorite_sel
            && a.menu_sel == b.menu_sel
            && a.customize_sel == b.customize_sel
            && a.wifi_sel == b.wifi_sel
            && a.bluetooth_sel == b.bluetooth_sel
    }

    fn push_nav_unique(&mut self) {
        let frame = self.nav_frame();
        if self
            .nav_stack
            .last()
            .map(|f| Self::same_frame(f, &frame))
            .unwrap_or(false)
        {
            return;
        }
        self.nav_stack.push(frame);
    }

    /// Aplica efectos de navegación en la propia máquina de estados.
    /// El app puede interceptar Route(Clock) para seed_clock y Back/Home para persistir.
    pub fn apply_effect(&mut self, effect: Effect) -> Effect {
        match effect {
            Effect::Back => {
                self.pop_nav();
                Effect::Back
            }
            Effect::Home => {
                self.reset_to_systems();
                Effect::Home
            }
            Effect::Route(route) => {
                self.push_nav_unique();
                self.overlay = Overlay::None;
                // Invariante de `settings_return`: la última pantalla
                // principal (`is_main_route`) desde la que se abrió una
                // transitoria. Solo se refresca cuando el ORIGEN lo es;
                // desde otra transitoria —Menu → Settings/About/Clock/
                // Customize/Bluetooth/Help, Settings → Wifi/Bluetooth/
                // Clock— se conserva intacto el origen real del usuario.
                let origin = self.route;
                if Self::is_main_route(origin) {
                    self.settings_return = origin;
                }
                if route == Route::Menu {
                    self.menu_sel = MENU_SETTINGS;
                }
                if route == Route::Help {
                    self.help_scroll = 0;
                }
                self.route = route;
                Effect::Route(route)
            }
            Effect::SetClockAdjustment(adj) => {
                // B confirma y sale (como slot): sincroniza espejos,
                // cierra el editor y retrocede, como un Back normal.
                self.clock_24h = adj.clock_24h;
                if let Some(on) = adj.network_time {
                    self.network_time = on;
                }
                self.clock_picker = None;
                self.pop_nav();
                Effect::SetClockAdjustment(adj)
            }
            other => other,
        }
    }

    /// Siembra el editor Date & Time desde el snapshot vivo. `has_saved`
    /// (red Wi-Fi guardada) decide si se ofrece `Set Automatically`.
    pub fn open_clock_picker(&mut self, utc_secs: i64, zone: &'static Timezone, has_saved: bool) {
        self.clock_picker = Some(
            crate::ClockPicker::new(utc_secs, zone, self.clock_24h)
                .with_network_time(has_saved.then_some(self.network_time)),
        );
    }

    /// Ruta Date & Time: delega en el `ClockPicker` (slot). `B` elige
    /// ciudad dentro de la lista y fuera de ella CONFIRMA y sale.
    fn handle_clock(&mut self, action: Action) -> Effect {
        let Some(picker) = &mut self.clock_picker else {
            return match action {
                Action::Back => Effect::Back,
                _ => Effect::None,
            };
        };
        match action {
            Action::Up => {
                picker.up();
                Effect::None
            }
            Action::Down => {
                picker.down();
                Effect::None
            }
            Action::Left => {
                picker.left();
                Effect::None
            }
            Action::Right => {
                picker.right();
                Effect::None
            }
            Action::Confirm => {
                picker.a();
                Effect::None
            }
            Action::Back => {
                if picker.b() {
                    // Elegida la ciudad resaltada: sigue en la pantalla.
                    Effect::None
                } else {
                    // B confirma (semántica slot): delta contra la semilla
                    // aplicado al ahora del snapshot (resolución 1 min).
                    let now_secs = utc_minutes(
                        self.status.year,
                        self.status.month,
                        self.status.day,
                        self.status.hour,
                        self.status.minute,
                        self.status.tz_offset,
                    ) * 60;
                    Effect::SetClockAdjustment(picker.adjustment(now_secs))
                }
            }
            _ => Effect::None,
        }
    }

    /// `Splash`: A inicia el fundido a negro de 150 ms; la ruta destino
    /// se aplica en `tick` al completarlo. El resto de botones no hace
    /// nada (Start incluido: es no-op reservado en toda la UI).
    fn handle_splash(&mut self, action: Action, now: Instant) -> Effect {
        match action {
            Action::Confirm => {
                if self.splash_fade_started_at.is_none() {
                    self.splash_fade_started_at = Some(now);
                    self.dirty = true;
                }
                Effect::None
            }
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn handle_menu(&mut self, action: Action) -> Effect {
        match action {
            Action::Up | Action::Down | Action::Left | Action::Right => {
                self.menu_sel = move_menu_grid(self.menu_sel, action);
                Effect::None
            }
            Action::Confirm => match self.menu_sel {
                MENU_SETTINGS => Effect::Route(Route::Settings),
                MENU_CUSTOMIZE => Effect::Route(Route::Customize),
                // A toggles the *intent*. If the previous attempt failed the
                // persisted value still says what the user asked for, so A
                // asks for the opposite instead of retrying the same state.
                MENU_WIFI => Effect::Wifi(!self.wifi_intent),
                MENU_BLUETOOTH => Effect::Bluetooth(!self.bt_intent),
                MENU_HELP => Effect::Route(Route::Help),
                MENU_ABOUT => Effect::Route(Route::About),
                // Reset/Power actúan directo, sin pantalla intermedia de
                // apagado: el backend oscurece el framebuffer y ejecuta.
                MENU_RESET => Effect::Reset,
                MENU_POWER_OFF => Effect::PowerOff,
                _ => Effect::None,
            },
            // B o Menu cierran el menú volviendo a la pantalla de origen.
            Action::Back | Action::Menu => Effect::Back,
            // Start es no-op reservado en toda la UI.
            Action::Start => Effect::None,
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn handle_systems(&mut self, action: Action, catalog: &Catalog, _now: Instant) -> Effect {
        let systems = catalog.systems.len();
        match action {
            Action::Up => {
                self.move_system(-1, systems);
                Effect::None
            }
            Action::Down => {
                self.move_system(1, systems);
                Effect::None
            }
            Action::L1 => {
                self.move_system_page(-1, systems);
                Effect::None
            }
            Action::R1 => {
                self.move_system_page(1, systems);
                Effect::None
            }
            Action::Confirm => {
                if catalog.game_count(self.system_sel) == 0 {
                    return Effect::None;
                }
                Effect::Route(Route::Games)
            }
            Action::Menu => {
                if self.can_open_menu() {
                    Effect::Route(Route::Menu)
                } else {
                    Effect::None
                }
            }
            // Start es no-op reservado en toda la UI: nunca abre ni
            // alterna el menú principal (eso es exclusivo de Menu).
            Action::Start => Effect::None,
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn handle_games(&mut self, action: Action, catalog: &Catalog) -> Effect {
        let games = catalog.game_count(self.system_sel);
        match action {
            Action::Up => {
                self.move_game(-1, games);
                Effect::None
            }
            Action::Down => {
                self.move_game(1, games);
                Effect::None
            }
            Action::L1 => {
                self.move_game_page(-1, games);
                Effect::None
            }
            Action::R1 => {
                self.move_game_page(1, games);
                Effect::None
            }
            Action::Confirm => {
                if self.selected_game(catalog).is_some() {
                    Effect::Launch
                } else {
                    Effect::None
                }
            }
            Action::Back => Effect::Back,
            Action::Menu => {
                if self.can_open_menu() {
                    Effect::Route(Route::Menu)
                } else {
                    Effect::None
                }
            }
            // Start es no-op reservado en toda la UI: nunca abre ni
            // alterna el menú principal (eso es exclusivo de Menu).
            Action::Start => Effect::None,
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn handle_all_games(&mut self, action: Action, catalog: &Catalog) -> Effect {
        let games = catalog.total_games();
        match action {
            Action::Up => {
                self.move_all_game(-1, games);
                Effect::None
            }
            Action::Down => {
                self.move_all_game(1, games);
                Effect::None
            }
            Action::L1 => {
                self.move_all_game_page(-1, games);
                Effect::None
            }
            Action::R1 => {
                self.move_all_game_page(1, games);
                Effect::None
            }
            Action::Confirm => {
                if self.selected_all_game(catalog).is_some() {
                    Effect::Launch
                } else {
                    Effect::None
                }
            }
            Action::Back => Effect::Back,
            Action::Menu => {
                if self.can_open_menu() {
                    Effect::Route(Route::Menu)
                } else {
                    Effect::None
                }
            }
            // Start es no-op reservado en toda la UI: nunca abre ni
            // alterna el menú principal (eso es exclusivo de Menu).
            Action::Start => Effect::None,
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn handle_favorites(&mut self, action: Action) -> Effect {
        let count = self.favorite_games.len();
        match action {
            Action::Up => {
                self.move_favorite(-1, count);
                Effect::None
            }
            Action::Down => {
                self.move_favorite(1, count);
                Effect::None
            }
            Action::L1 => {
                self.move_favorite_page(-1, count);
                Effect::None
            }
            Action::R1 => {
                self.move_favorite_page(1, count);
                Effect::None
            }
            Action::Confirm => {
                if count > 0 {
                    Effect::Launch
                } else {
                    Effect::None
                }
            }
            Action::Back => Effect::Back,
            Action::Menu => {
                if self.can_open_menu() {
                    Effect::Route(Route::Menu)
                } else {
                    Effect::None
                }
            }
            // Start es no-op reservado en toda la UI: nunca abre ni
            // alterna el menú principal (eso es exclusivo de Menu).
            Action::Start => Effect::None,
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn handle_recent(&mut self, action: Action) -> Effect {
        let count = self.recent_games.len();
        match action {
            Action::Up => {
                self.move_recent(-1, count);
                Effect::None
            }
            Action::Down => {
                self.move_recent(1, count);
                Effect::None
            }
            Action::L1 => {
                self.move_recent_page(-1, count);
                Effect::None
            }
            Action::R1 => {
                self.move_recent_page(1, count);
                Effect::None
            }
            Action::Confirm => {
                if self.selected_recent().is_some() {
                    Effect::Launch
                } else {
                    Effect::None
                }
            }
            Action::Back => Effect::Back,
            Action::Menu => {
                if self.can_open_menu() {
                    Effect::Route(Route::Menu)
                } else {
                    Effect::None
                }
            }
            // Start es no-op reservado en toda la UI: nunca abre ni
            // alterna el menú principal (eso es exclusivo de Menu).
            Action::Start => Effect::None,
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    /// `Customize` tiene siete filas: arriba/abajo eligen la fila y
    /// izquierda/derecha/A cambian su valor.
    fn handle_customize(&mut self, action: Action) -> Effect {
        match action {
            Action::Up => {
                self.customize_sel = (self.customize_sel + CUSTOMIZE_ROWS - 1) % CUSTOMIZE_ROWS;
                Effect::None
            }
            Action::Down => {
                self.customize_sel = (self.customize_sel + 1) % CUSTOMIZE_ROWS;
                Effect::None
            }
            Action::Left | Action::Right | Action::Confirm => match self.customize_sel {
                0 => {
                    let direction = if action == Action::Left { -1 } else { 1 };
                    self.cycle_wallpaper(direction);
                    Effect::Wallpaper(self.wallpaper.clone())
                }
                1 => {
                    self.game_led = !self.game_led;
                    Effect::GameLed(self.game_led)
                }
                2 => {
                    self.battery_percentage = self.battery_percentage.toggle();
                    Effect::BatteryPercentage(self.battery_percentage)
                }
                3 => {
                    self.clock = self.clock.toggle();
                    Effect::Clock(self.clock)
                }
                4 => {
                    let direction = if action == Action::Left { -1 } else { 1 };
                    self.screen_timeout = self.screen_timeout.step(direction);
                    Effect::ScreenTimeout(self.screen_timeout)
                }
                5 => {
                    let direction = if action == Action::Left { -1 } else { 1 };
                    self.auto_power_off_mins =
                        crate::settings::auto_power_off_step(self.auto_power_off_mins, direction);
                    Effect::AutoPowerOff(self.auto_power_off_mins)
                }
                _ => {
                    self.boot_splash = !self.boot_splash;
                    Effect::BootSplash(self.boot_splash)
                }
            },
            Action::Back => Effect::Back,
            Action::Menu | Action::Start => Effect::None,
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    /// Cicla sobre la lista unificada `[Default, ...extras]`: el slot 0
    /// (Default embebido) se representa con `wallpaper = None` y los
    /// extras son `available_wallpapers` en orden. Ambos sentidos
    /// envuelven en bucle modular simétrico (`rem_euclid`).
    fn cycle_wallpaper(&mut self, direction: i32) {
        let count = self.available_wallpapers.len() as i32 + 1;
        let current = match self.wallpaper.as_deref() {
            None => 0,
            Some(name) => self
                .available_wallpapers
                .iter()
                .position(|n| n == name)
                .map(|index| index as i32 + 1)
                .unwrap_or(0),
        };
        let next = (current + direction).rem_euclid(count);
        self.wallpaper = if next == 0 {
            None
        } else {
            Some(self.available_wallpapers[(next - 1) as usize].clone())
        };
    }

    fn handle_wifi(&mut self, action: Action) -> Effect {
        // Fila 0: interruptor On/Off. Filas 1..: redes escaneadas.
        let rows = self.wifi.networks.len() + 1;
        match action {
            Action::Up => {
                self.move_wifi(-1, rows);
                Effect::None
            }
            Action::Down => {
                self.move_wifi(1, rows);
                Effect::None
            }
            Action::Back => Effect::Back,
            Action::Menu | Action::Start => Effect::None,
            Action::X => Effect::WifiScan,
            Action::Confirm | Action::Left | Action::Right => {
                if self.wifi.sel == 0 {
                    Effect::Wifi(!self.wifi_intent)
                } else if action == Action::Confirm {
                    Effect::WifiConnect
                } else {
                    Effect::None
                }
            }
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    /// `Route::Bluetooth`: fila 0 interruptor (A/←/→ alternan, X escanea);
    /// filas de dispositivo: A actúa (emparejar/conectar/desconectar según
    /// estado, lo resuelve el Session), X olvida si está emparejado.
    fn handle_bluetooth(&mut self, action: Action) -> Effect {
        let rows = if self.bt_intent {
            self.bluetooth.devices.len() + 1
        } else {
            1
        };
        match action {
            Action::Up => {
                self.move_bluetooth(-1, rows);
                Effect::None
            }
            Action::Down => {
                self.move_bluetooth(1, rows);
                Effect::None
            }
            Action::Back => Effect::Back,
            Action::Menu | Action::Start => Effect::None,
            Action::X => {
                if self.bluetooth.sel == 0 {
                    Effect::BluetoothScan
                } else if self
                    .bluetooth
                    .device_at(self.bluetooth.sel)
                    .is_some_and(|d| d.paired || d.trusted)
                {
                    Effect::BluetoothForget
                } else {
                    Effect::None
                }
            }
            Action::Confirm | Action::Left | Action::Right => {
                if self.bluetooth.sel == 0 {
                    Effect::Bluetooth(!self.bt_intent)
                } else if action == Action::Confirm {
                    Effect::BluetoothActivate
                } else {
                    Effect::None
                }
            }
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn move_bluetooth(&mut self, delta: i32, count: usize) {
        if count == 0 {
            self.bluetooth.sel = 0;
            self.bluetooth.scroll = 0;
            return;
        }
        self.bluetooth.sel = wrap(self.bluetooth.sel, delta, count);
        // `scroll` indexa solo dispositivos; la fila 0 es el interruptor.
        let visible_rows = self.game_page.max(1).saturating_sub(1).max(1);
        if self.bluetooth.sel == 0 {
            self.bluetooth.scroll = self
                .bluetooth
                .scroll
                .min(self.bluetooth.devices.len().saturating_sub(visible_rows));
        } else {
            self.bluetooth.scroll =
                scroll_to(self.bluetooth.sel - 1, self.bluetooth.scroll, visible_rows);
        }
    }

    fn handle_wifi_info(&mut self, action: Action) -> Effect {
        match action {
            Action::Back => Effect::Back,
            Action::X => Effect::WifiForget,
            Action::Menu | Action::Start => Effect::None,
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    /// Help: la cruceta desplaza la lista (con repetición al mantener);
    /// el render acota el desplazamiento a la última página real.
    fn handle_help(&mut self, action: Action) -> Effect {
        match action {
            Action::Up => {
                self.help_scroll = self.help_scroll.saturating_sub(1);
                Effect::None
            }
            Action::Down => {
                self.help_scroll = (self.help_scroll + 1).min(32);
                Effect::None
            }
            Action::Back => Effect::Back,
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn handle_wifi_password(&mut self, action: Action) -> Effect {
        match action {
            Action::Up => {
                self.wifi_move_osk_row(true);
                Effect::None
            }
            Action::Down => {
                self.wifi_move_osk_row(false);
                Effect::None
            }
            Action::Left => {
                self.wifi_move_osk_col(-1);
                Effect::None
            }
            Action::Right => {
                self.wifi_move_osk_col(1);
                Effect::None
            }
            // Y y Menu cancelan y vuelven a la lista de redes (NextUI:
            // EXIT restaura el texto inicial; aquí la pila se limpia al
            // reabrir la pantalla, ver `open_wifi_password` en start-app).
            Action::Y | Action::Menu => Effect::Back,
            Action::Select => {
                self.wifi_cycle_layout();
                Effect::None
            }
            // X confirma y conecta, como la celda Enter (NextUI: ENTER).
            Action::X => Effect::WifiOskSubmit,
            // A activa la celda bajo el cursor (carácter/SHIFT/SPACE/DONE).
            Action::Confirm => Effect::WifiOskConfirm,
            // B borra el último carácter (NextUI: DEL).
            Action::Back => Effect::WifiOskBackspace,
            // Start nunca actúa como A: no conecta ni guarda desde el teclado.
            Action::Start => Effect::None,
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn wifi_cycle_layout(&mut self) {
        self.wifi.layout = match self.wifi.layout {
            WifiOskLayout::Lower => WifiOskLayout::Upper,
            WifiOskLayout::Upper => WifiOskLayout::Special,
            WifiOskLayout::Special => WifiOskLayout::Lower,
        };
        self.wifi_cursor_rescue();
    }

    fn wifi_osk_key_at(&self, row: usize, col: usize) -> WifiOskKey {
        wifi_osk_layout(self.wifi.layout)[row.min(WIFI_OSK_ROWS - 1)][col.min(WIFI_OSK_COLS - 1)]
    }

    fn wifi_is_blank_key(key: WifiOskKey) -> bool {
        matches!(key, WifiOskKey::Char('\0'))
    }

    /// Runs de teclas reales de una fila del OSK: `(columna inicial, tecla)`
    /// por tecla lógica (los spans de la fila 4 y las celdas repetidas
    /// cuentan como una sola tecla). Portado del modelo de NextUI, donde
    /// cada fila es una lista de teclas y la fila 4 tiene 3.
    fn wifi_osk_runs(
        layout: &[[WifiOskKey; WIFI_OSK_COLS]; WIFI_OSK_ROWS],
        row: usize,
    ) -> Vec<(usize, WifiOskKey)> {
        let mut runs = Vec::new();
        for (col, &key) in layout[row].iter().enumerate() {
            if Self::wifi_is_blank_key(key) {
                continue;
            }
            let continues = col > 0 && layout[row][col - 1] == key;
            if !continues {
                runs.push((col, key));
            }
        }
        runs
    }

    fn wifi_osk_row_len(layout: &[[WifiOskKey; WIFI_OSK_COLS]; WIFI_OSK_ROWS], row: usize) -> i32 {
        Self::wifi_osk_runs(layout, row).len() as i32
    }

    /// Índice lógico (ordinal de tecla) de la run que contiene `col`.
    fn wifi_osk_logical_index(
        layout: &[[WifiOskKey; WIFI_OSK_COLS]; WIFI_OSK_ROWS],
        row: usize,
        col: usize,
    ) -> usize {
        Self::wifi_osk_runs(layout, row)
            .iter()
            .rposition(|&(start, _)| start <= col)
            .unwrap_or(0)
    }

    fn wifi_osk_col_for_index(
        layout: &[[WifiOskKey; WIFI_OSK_COLS]; WIFI_OSK_ROWS],
        row: usize,
        idx: usize,
    ) -> usize {
        Self::wifi_osk_runs(layout, row)
            .get(idx)
            .map(|&(start, _)| start)
            .unwrap_or(0)
    }

    /// Compensación de columna entre filas de distinta longitud
    /// (NextUI: `calculateColumnOffset`, centro de cada fila alineado).
    fn wifi_calculate_column_offset(
        layout: &[[WifiOskKey; WIFI_OSK_COLS]; WIFI_OSK_ROWS],
        from_row: usize,
        to_row: usize,
    ) -> i32 {
        (Self::wifi_osk_row_len(layout, to_row) - Self::wifi_osk_row_len(layout, from_row)) / 2
    }

    fn wifi_adjust_offset_exit_last_row(offset: i32, logical_col: i32) -> i32 {
        match logical_col {
            0 => offset - 1,
            2 => offset + 1,
            _ => offset,
        }
    }

    fn wifi_adjust_offset_enter_last_row(offset: i32, logical_col: i32, center: i32) -> i32 {
        if logical_col > center {
            offset - 1
        } else if logical_col < center {
            offset + 1
        } else {
            offset
        }
    }

    /// `cursorRescue` de NextUI en espacio lógico: fija fila/columna en
    /// rango y deja el cursor sobre la última tecla válida de la fila.
    fn wifi_cursor_rescue(&mut self) {
        let layout = wifi_osk_layout(self.wifi.layout);
        let row = self.wifi.osk_row.min(WIFI_OSK_ROWS - 1);
        self.wifi.osk_row = row;
        let len = Self::wifi_osk_row_len(&layout, row);
        if len == 0 {
            self.wifi.osk_col = 0;
            return;
        }
        let logical =
            Self::wifi_osk_logical_index(&layout, row, self.wifi.osk_col).min((len - 1) as usize);
        self.wifi.osk_col = Self::wifi_osk_col_for_index(&layout, row, logical);
    }

    /// Arriba/Abajo con wrap-around y compensación de centro entre filas
    /// (portado de `handleKeyboardInput` de NextUI, en espacio lógico).
    fn wifi_move_osk_row(&mut self, up: bool) {
        let layout = wifi_osk_layout(self.wifi.layout);
        let max_row = WIFI_OSK_ROWS as i32;
        let mut row = self.wifi.osk_row.min(WIFI_OSK_ROWS - 1) as i32;
        let mut logical =
            Self::wifi_osk_logical_index(&layout, row as usize, self.wifi.osk_col) as i32;
        if up {
            if row > 0 {
                let mut offset =
                    Self::wifi_calculate_column_offset(&layout, row as usize, (row - 1) as usize);
                if row == max_row - 1 {
                    offset = Self::wifi_adjust_offset_exit_last_row(offset, logical);
                }
                logical += offset;
                row -= 1;
            } else {
                let mut offset =
                    Self::wifi_calculate_column_offset(&layout, 0, (max_row - 1) as usize);
                let row_length = Self::wifi_osk_row_len(&layout, 0);
                let center = (row_length - 1) / 2;
                if !((row_length % 2 == 0) && logical == center - 1) {
                    offset = Self::wifi_adjust_offset_enter_last_row(offset, logical, center);
                }
                logical += offset;
                row = max_row - 1;
            }
        } else if row < max_row - 1 {
            let mut offset =
                Self::wifi_calculate_column_offset(&layout, row as usize, (row + 1) as usize);
            let row_length = Self::wifi_osk_row_len(&layout, row as usize);
            let center = (row_length - 1) / 2;
            if row + 1 == max_row - 1
                && (logical > center || (row_length % 2 == 1 && logical < center))
            {
                offset = Self::wifi_adjust_offset_enter_last_row(offset, logical, center);
            }
            logical += offset;
            row += 1;
        } else {
            let mut offset = Self::wifi_calculate_column_offset(&layout, (max_row - 1) as usize, 0);
            offset = Self::wifi_adjust_offset_exit_last_row(offset, logical);
            logical += offset;
            row = 0;
        }
        self.wifi.osk_row = row as usize;
        let len = Self::wifi_osk_row_len(&layout, row as usize);
        let logical = logical.clamp(0, (len - 1).max(0));
        self.wifi.osk_col = Self::wifi_osk_col_for_index(&layout, row as usize, logical as usize);
    }

    /// Izquierda/Derecha por tecla lógica, con wrap-around en la fila.
    fn wifi_move_osk_col(&mut self, delta: i32) {
        let layout = wifi_osk_layout(self.wifi.layout);
        let row = self.wifi.osk_row.min(WIFI_OSK_ROWS - 1);
        let len = Self::wifi_osk_row_len(&layout, row);
        if len == 0 {
            return;
        }
        let logical = Self::wifi_osk_logical_index(&layout, row, self.wifi.osk_col) as i32;
        let next = if delta < 0 {
            if logical == 0 {
                len - 1
            } else {
                logical - 1
            }
        } else if logical + 1 >= len {
            0
        } else {
            logical + 1
        };
        self.wifi.osk_col = Self::wifi_osk_col_for_index(&layout, row, next as usize);
    }

    fn move_system(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        self.system_sel = wrap(self.system_sel, delta, count);
        self.game_sel = 0;
        self.game_scroll = 0;
        self.reset_marquee();
    }

    fn move_system_page(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        let page = self.system_page.max(1) as i32;
        let next = self.system_sel as i32 + delta * page;
        self.system_sel = next.clamp(0, count as i32 - 1) as usize;
        self.game_sel = 0;
        self.game_scroll = 0;
        self.reset_marquee();
    }

    fn move_game(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        self.game_sel = wrap(self.game_sel, delta, count);
        self.reset_marquee();
    }

    fn move_game_page(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        let page = self.game_page.max(1) as i32;
        let next = self.game_sel as i32 + delta * page;
        self.game_sel = next.clamp(0, count as i32 - 1) as usize;
        self.reset_marquee();
    }

    fn move_all_game(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        self.allgame_sel = wrap(self.allgame_sel, delta, count);
        self.reset_marquee();
    }

    fn move_all_game_page(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        let page = self.allgame_page.max(1) as i32;
        let next = self.allgame_sel as i32 + delta * page;
        self.allgame_sel = next.clamp(0, count as i32 - 1) as usize;
        self.reset_marquee();
    }

    fn reset_marquee(&mut self) {
        self.marquee_key = None;
        self.marquee_started = None;
    }

    fn move_favorite(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        self.favorite_sel = wrap(self.favorite_sel, delta, count);
    }

    fn move_favorite_page(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        let page = self.favorite_page.max(1) as i32;
        let next = self.favorite_sel as i32 + delta * page;
        self.favorite_sel = next.clamp(0, count as i32 - 1) as usize;
    }

    fn move_recent(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        self.recent_sel = wrap(self.recent_sel, delta, count);
    }

    fn move_recent_page(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        let page = self.recent_page.max(1) as i32;
        let next = self.recent_sel as i32 + delta * page;
        self.recent_sel = next.clamp(0, count as i32 - 1) as usize;
    }

    /// Clamp selection and scroll offsets for the visible row counts.
    ///
    /// Called by the app after the layout is known and before rendering. It
    /// also publishes the page size used by the L/R shortcuts.
    pub fn ensure_visible(&mut self, system_rows: usize, game_rows: usize, catalog: &Catalog) {
        self.system_page = system_rows.max(1);
        self.game_page = game_rows.max(1);
        self.recent_page = game_rows.max(1);
        self.allgame_page = game_rows.max(1);
        self.favorite_page = game_rows.max(1);
        if catalog.systems.is_empty() {
            self.system_sel = 0;
            self.system_scroll = 0;
            self.game_sel = 0;
            self.game_scroll = 0;
        } else {
            self.system_sel = self.system_sel.min(catalog.systems.len() - 1);
            self.system_scroll = scroll_to(self.system_sel, self.system_scroll, system_rows);

            let games = catalog.game_count(self.system_sel);
            if games == 0 {
                self.game_sel = 0;
                self.game_scroll = 0;
            } else {
                self.game_sel = self.game_sel.min(games - 1);
                self.game_scroll = scroll_to(self.game_sel, self.game_scroll, game_rows);
            }
        }

        let favorites = self.favorite_games.len();
        if favorites == 0 {
            self.favorite_sel = 0;
            self.favorite_scroll = 0;
        } else {
            self.favorite_sel = self.favorite_sel.min(favorites - 1);
            self.favorite_scroll = scroll_to(self.favorite_sel, self.favorite_scroll, game_rows);
        }

        let recents = self.recent_games.len();
        if recents == 0 {
            self.recent_sel = 0;
            self.recent_scroll = 0;
        } else {
            self.recent_sel = self.recent_sel.min(recents - 1);
            self.recent_scroll = scroll_to(self.recent_sel, self.recent_scroll, game_rows);
        }

        let all_games = catalog.all_games().len();
        if all_games == 0 {
            self.allgame_sel = 0;
            self.allgame_scroll = 0;
        } else {
            self.allgame_sel = self.allgame_sel.min(all_games - 1);
            self.allgame_scroll = scroll_to(self.allgame_sel, self.allgame_scroll, game_rows);
        }

        // `wifi.sel` 0 = interruptor On/Off; 1..=count = redes.
        let wifi_count = self.wifi.networks.len();
        let visible_network_rows = game_rows.max(1).saturating_sub(1).max(1);
        self.wifi.sel = self.wifi.sel.min(wifi_count);
        if self.wifi.sel == 0 {
            self.wifi.scroll = self
                .wifi
                .scroll
                .min(wifi_count.saturating_sub(visible_network_rows));
        } else {
            self.wifi.scroll = scroll_to(self.wifi.sel - 1, self.wifi.scroll, visible_network_rows);
        }
        self.wifi.osk_row = self.wifi.osk_row.min(WIFI_OSK_ROWS - 1);
        self.wifi.osk_col = self.wifi.osk_col.min(WIFI_OSK_COLS - 1);
        self.wifi_cursor_rescue();
    }

    pub fn toast(&mut self, text: impl Into<String>, now: Instant, duration: Duration) {
        self.toast = Some(Toast {
            text: text.into(),
            until: now + duration,
        });
        self.dirty = true;
    }

    pub fn active_toast(&self, now: Instant) -> Option<&str> {
        self.toast
            .as_ref()
            .filter(|t| t.until > now)
            .map(|t| t.text.as_str())
    }

    pub fn tick(&mut self, now: Instant) {
        // Splash: el parpadeo cruza cada 500 ms y el fundido dura 150 ms;
        // ambos sólo marcan `dirty` para repintar, sin bloquear el bucle.
        if self.route == Route::Splash {
            if self.splash_fade_started_at.is_some() {
                if !self.finish_splash_fade_if_due(now) {
                    self.dirty = true;
                }
            } else {
                let visible = self.splash_press_visible(now);
                if visible != self.splash_blink_on {
                    self.splash_blink_on = visible;
                    self.dirty = true;
                }
            }
        }
        if let Some(toast) = &self.toast {
            if toast.until <= now {
                self.toast = None;
                self.dirty = true;
            }
        }
        // Al cumplirse los 3 s del OSD hay un último repintado para retirarlo
        // sin esperar a que el usuario pulse nada.
        if self.osd.expired(now) {
            self.osd.clear();
            self.dirty = true;
        }
    }

    pub fn block_input_for(&mut self, now: Instant, duration: Duration) {
        self.launch_block_until = Some(now + duration);
    }

    pub fn input_blocked(&self, now: Instant) -> bool {
        // Durante el fundido de salida de Splash no se acepta otra entrada:
        // terminaría en la vista destino con un A/START duplicado.
        if self.route == Route::Splash
            && self.splash_fade_started_at.is_some_and(|started| {
                now.saturating_duration_since(started) < SPLASH_FADE_DURATION
            })
        {
            return true;
        }
        self.launch_block_until
            .map(|until| now < until)
            .unwrap_or(false)
    }

    fn move_wifi(&mut self, delta: i32, count: usize) {
        if count == 0 {
            self.wifi.sel = 0;
            self.wifi.scroll = 0;
            return;
        }
        self.wifi.sel = wrap(self.wifi.sel, delta, count);
        // `scroll` indexa solo redes; la fila 0 es el interruptor fijo.
        let visible_network_rows = self.game_page.max(1).saturating_sub(1).max(1);
        if self.wifi.sel == 0 {
            self.wifi.scroll = self.wifi.scroll.min(
                self.wifi
                    .networks
                    .len()
                    .saturating_sub(visible_network_rows),
            );
        } else {
            self.wifi.scroll = scroll_to(self.wifi.sel - 1, self.wifi.scroll, visible_network_rows);
        }
    }

    pub fn wifi_key_at(&self) -> WifiOskKey {
        self.wifi_osk_key_at(self.wifi.osk_row, self.wifi.osk_col)
    }
}

/// Una celda de la cuadrícula está activa mientras tenga una opción asignada.
/// Las filas 3 y 4 (índices 8..15) quedan reservadas y nunca reciben foco.
pub fn menu_cell_active(index: usize) -> bool {
    index < MENU_ITEMS.min(MENU_CELLS)
}

/// Movimiento por la cuadrícula 4x4. Izquierda/derecha recorren en bucle
/// todas las celdas activas (0 -> 1 -> ... -> 7 -> 0 y al revés); arriba/abajo
/// saltan entre la fila superior e inferior sin wrap. Las celdas reservadas se
/// siguen saltando.
fn move_menu_grid(current: usize, action: Action) -> usize {
    if current >= MENU_CELLS || !menu_cell_active(current) {
        return current;
    }
    let row = current / MENU_COLS;
    let col = current % MENU_COLS;
    match action {
        Action::Left => (1..MENU_CELLS)
            .map(|step| (current + MENU_CELLS - step) % MENU_CELLS)
            .find(|&index| menu_cell_active(index))
            .unwrap_or(current),
        Action::Right => (1..MENU_CELLS)
            .map(|step| (current + step) % MENU_CELLS)
            .find(|&index| menu_cell_active(index))
            .unwrap_or(current),
        Action::Up => (0..row)
            .rev()
            .map(|r| r * MENU_COLS + col)
            .find(|&index| menu_cell_active(index))
            .unwrap_or(current),
        Action::Down => ((row + 1)..MENU_ROWS)
            .map(|r| r * MENU_COLS + col)
            .find(|&index| menu_cell_active(index))
            .unwrap_or(current),
        _ => current,
    }
}

fn wrap(current: usize, delta: i32, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    if delta < 0 {
        if current == 0 {
            count - 1
        } else {
            current - 1
        }
    } else if current + 1 >= count {
        0
    } else {
        current + 1
    }
}

fn scroll_to(selected: usize, scroll: usize, rows: usize) -> usize {
    if rows == 0 {
        return 0;
    }
    if selected < scroll {
        selected
    } else if selected >= scroll + rows {
        selected + 1 - rows
    } else {
        scroll
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Game;
    use std::path::PathBuf;

    fn catalog() -> Catalog {
        let mut catalog = Catalog::default();
        for (name, tag, games) in [
            ("Nintendo (NES)", "NES", 3),
            ("Super Nintendo (SNES)", "SNES", 2),
            ("Game Boy (GB)", "GB", 0),
        ] {
            catalog.systems.push(System {
                name: name.into(),
                tag: tag.into(),
                dir: PathBuf::from(name),
                games: (0..games)
                    .map(|i| Game {
                        name: format!("Game {i}"),
                        path: PathBuf::from(format!("{name}/Game {i}.rom")),
                    })
                    .collect(),
            });
        }
        catalog
    }

    #[test]
    fn confirm_on_system_opens_games_screen() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        assert_eq!(state.route, Route::Systems);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Route(Route::Games)
        );
        assert_eq!(state.route, Route::Games);
        assert_eq!(state.handle(Action::Confirm, &catalog, now), Effect::Launch);
    }

    #[test]
    fn back_restores_the_parent_sel_and_scroll_exactly() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());

        // Padre Favorites con (sel, scroll) propios: al volver de Wi-Fi
        // debe recuperarlos tal cual, sin pisar el estado del hijo.
        state.route = Route::Favorites;
        state.favorite_sel = 2;
        state.favorite_scroll = 1;
        state.wifi.sel = 3;
        state.wifi.scroll = 2;
        state.apply_effect(Effect::Route(Route::Wifi));
        assert_eq!(state.route, Route::Wifi);
        state.wifi.sel = 0;
        state.wifi.scroll = 0;
        state.favorite_sel = 0;
        state.favorite_scroll = 0;
        assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
        assert_eq!(state.route, Route::Favorites);
        assert_eq!(state.favorite_sel, 2, "parent Favorites sel restored");
        assert_eq!(state.favorite_scroll, 1, "parent Favorites scroll restored");
        assert_eq!(
            state.wifi.sel, 3,
            "frame snapshot restores the pre-entry child state"
        );

        // Padre Menu: su cursor vuelve intacto tras salir de Customize.
        state.route = Route::Menu;
        state.menu_sel = MENU_CUSTOMIZE;
        state.customize_sel = 3;
        state.apply_effect(Effect::Route(Route::Customize));
        state.customize_sel = 0;
        state.menu_sel = 0;
        assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
        assert_eq!(state.route, Route::Menu);
        assert_eq!(state.menu_sel, MENU_CUSTOMIZE);
    }

    #[test]
    fn all_games_uses_its_own_cursor_and_launches_the_global_entry() {
        let mut catalog = Catalog::default();
        for (name, tag, games) in [
            ("Nintendo (NES)", "NES", ["Zeta", "Alpha"]),
            ("Super Nintendo (SNES)", "SNES", ["Beta", "Gamma"]),
        ] {
            catalog.systems.push(System {
                name: name.into(),
                tag: tag.into(),
                dir: PathBuf::from(name),
                games: games
                    .iter()
                    .map(|game| Game {
                        name: (*game).into(),
                        path: PathBuf::from(format!("{name}/{game}.rom")),
                    })
                    .collect(),
            });
        }
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.apply_effect(Effect::Route(Route::AllGames));
        assert_eq!(state.route, Route::AllGames);
        assert_eq!(state.nav_stack.last().unwrap().route, Route::Systems);

        let (system, game) = state.selected_all_game(&catalog).unwrap();
        assert_eq!(system.tag, "NES");
        assert_eq!(game.name, "Alpha");

        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.allgame_sel, 1);
        let (system, game) = state.selected_all_game(&catalog).unwrap();
        assert_eq!(system.tag, "SNES");
        assert_eq!(game.name, "Beta");

        assert_eq!(state.handle(Action::Confirm, &catalog, now), Effect::Launch);
        assert_eq!(state.route, Route::AllGames, "launch keeps the list intact");
        assert_eq!(state.allgame_sel, 1);

        assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
        assert_eq!(state.route, Route::Systems);
    }

    #[test]
    fn all_games_scroll_keeps_the_selection_visible() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::AllGames;
        for _ in 0..4 {
            state.handle(Action::Down, &catalog, now);
        }
        assert_eq!(state.allgame_sel, 4);
        state.ensure_visible(10, 2, &catalog);
        assert_eq!(state.allgame_sel, 4);
        assert_eq!(state.allgame_scroll, 3);
    }

    #[test]
    fn start_is_a_no_op_and_only_menu_opens_and_closes_the_menu() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());

        // Start ya no abre el menú en Systems...
        assert_eq!(state.handle(Action::Start, &catalog, now), Effect::None);
        assert_eq!(state.route, Route::Systems);
        assert!(state.nav_stack.is_empty());

        // ...ni actúa en ninguna otra vista de la UI.
        for route in [
            Route::Splash,
            Route::Menu,
            Route::Settings,
            Route::Systems,
            Route::Games,
            Route::AllGames,
            Route::Favorites,
            Route::RecentGames,
            Route::Customize,
            Route::Wifi,
            Route::Bluetooth,
            Route::WifiPassword,
            Route::WifiInfo,
            Route::About,
            Route::Help,
            Route::Clock,
        ] {
            state.route = route;
            assert_eq!(
                state.handle(Action::Start, &catalog, now),
                Effect::None,
                "{route:?}"
            );
            assert_eq!(state.route, route, "{route:?}");
        }
        assert!(state.splash_fade_started_at.is_none());

        // Solo el botón Menu abre el menú...
        state.route = Route::Systems;
        state.nav_stack.clear();
        assert_eq!(
            state.handle(Action::Menu, &catalog, now),
            Effect::Route(Route::Menu)
        );
        assert_eq!(state.route, Route::Menu);
        assert_eq!(state.nav_stack.last().unwrap().route, Route::Systems);
        // ...y Menu (como B) lo cierra volviendo a la pantalla de origen.
        assert_eq!(state.handle(Action::Menu, &catalog, now), Effect::Back);
        assert_eq!(state.route, Route::Systems);
    }

    #[test]
    fn systems_to_games_and_back_preserves_selection() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.handle(Action::Up, &catalog, now);
        assert_eq!(state.system_sel, 2);
        state.handle(Action::Up, &catalog, now);
        assert_eq!(state.system_sel, 1);

        state.handle(Action::Confirm, &catalog, now);
        assert_eq!(state.route, Route::Games);
        assert_eq!(state.game_sel, 0);
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.game_sel, 1);

        assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
        assert_eq!(state.route, Route::Systems);
        assert_eq!(state.system_sel, 1);

        state.handle(Action::Confirm, &catalog, now);
        assert_eq!(state.route, Route::Games);
        // Re-entrar a Games: con pila, el frame restaurado conserva estado previo.
        assert_eq!(state.game_sel, 0);
    }

    #[test]
    fn menu_returns_to_the_screen_that_opened_it() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.handle(Action::Confirm, &catalog, now);
        assert_eq!(state.route, Route::Games);
        state.handle(Action::Menu, &catalog, now);
        assert_eq!(state.route, Route::Menu);
        // Al entrar al menú, la selección vuelve a la primera celda: Settings.
        assert_eq!(state.menu_sel, MENU_SETTINGS);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Route(Route::Settings)
        );
        assert_eq!(state.route, Route::Settings);
        // B from Settings retrocede nivel por nivel: vuelve al Menu abierto sobre Games.
        assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
        assert_eq!(state.route, Route::Menu);
        assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
        assert_eq!(state.route, Route::Games);
        assert_eq!(state.game_sel, 0);
    }

    #[test]
    fn menu_offers_eight_grid_cells_and_two_switches() {
        assert_eq!(MENU_ITEMS, 8);
        assert_eq!(MENU_CELLS, 16);
        assert_eq!(MENU_SETTINGS, 0);
        assert_eq!(MENU_CUSTOMIZE, 1);
        assert_eq!(MENU_WIFI, 2);
        assert_eq!(MENU_BLUETOOTH, 3);
        assert_eq!(MENU_HELP, 4);
        assert_eq!(MENU_ABOUT, 5);
        assert_eq!(MENU_RESET, 6);
        assert_eq!(MENU_POWER_OFF, 7);

        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.handle(Action::Menu, &catalog, now);
        assert_eq!(state.route, Route::Menu);
        assert_eq!(state.menu_sel, MENU_SETTINGS);

        // Izquierda/derecha recorren en bucle todas las celdas activas y
        // arriba/abajo saltan entre las dos filas.
        for expected in 1..MENU_ITEMS {
            state.handle(Action::Right, &catalog, now);
            assert_eq!(state.menu_sel, expected);
        }
        state.handle(Action::Right, &catalog, now);
        assert_eq!(state.menu_sel, MENU_SETTINGS, "right wraps 7 -> 0");

        for expected in (0..MENU_ITEMS).rev() {
            state.handle(Action::Left, &catalog, now);
            assert_eq!(state.menu_sel, expected);
        }
        assert_eq!(state.menu_sel, MENU_SETTINGS);
        state.handle(Action::Left, &catalog, now);
        assert_eq!(state.menu_sel, MENU_POWER_OFF, "left wraps 0 -> 7");

        state.menu_sel = MENU_BLUETOOTH;
        state.handle(Action::Up, &catalog, now);
        assert_eq!(state.menu_sel, MENU_BLUETOOTH, "up stops on the top row");
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.menu_sel, MENU_POWER_OFF);
        state.handle(Action::Down, &catalog, now);
        assert_eq!(
            state.menu_sel, MENU_POWER_OFF,
            "down stops on the bottom row"
        );

        // A alterna Wi-Fi y Bluetooth sin salir de la pantalla.
        state.menu_sel = MENU_WIFI;
        state.status.wifi = Some(true);
        state.wifi_intent = true;
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Wifi(false)
        );
        assert_eq!(state.route, Route::Menu);

        state.menu_sel = MENU_BLUETOOTH;
        state.status.bluetooth = Some(false);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Bluetooth(true)
        );
        assert_eq!(state.route, Route::Menu);

        // Reset y Power actúan directo desde el menú, sin pasar por la
        // pantalla intermedia de apagado.
        state.menu_sel = MENU_RESET;
        assert_eq!(state.handle(Action::Confirm, &catalog, now), Effect::Reset);
        assert_eq!(state.route, Route::Menu);
        state.menu_sel = MENU_POWER_OFF;
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::PowerOff
        );
        assert_eq!(state.route, Route::Menu);
    }

    #[test]
    fn menu_grid_confirms_the_four_destination_tiles() {
        let catalog = catalog();
        let now = Instant::now();
        for (selection, route) in [
            (MENU_SETTINGS, Route::Settings),
            (MENU_CUSTOMIZE, Route::Customize),
            (MENU_HELP, Route::Help),
            (MENU_ABOUT, Route::About),
        ] {
            let mut state = AppState::new(PlatformSnapshot::mock());
            state.route = Route::Menu;
            state.menu_sel = selection;
            assert_eq!(
                state.handle(Action::Confirm, &catalog, now),
                Effect::Route(route)
            );
            assert_eq!(state.route, route);
        }
    }

    #[test]
    fn customize_toggles_all_rows_and_back_returns_to_menu() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());

        state.handle(Action::Menu, &catalog, now);
        state.menu_sel = MENU_CUSTOMIZE;
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Route(Route::Customize)
        );
        assert_eq!(state.route, Route::Customize);
        assert_eq!(state.customize_sel, 0);
        assert_eq!(CUSTOMIZE_ROWS, 7);

        // Fila 0: Background. Sin fondos disponibles, cicla a `None`
        // y emite `Effect::Wallpaper(None)`.
        assert!(state.available_wallpapers.is_empty());
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::Wallpaper(None)
        );
        assert_eq!(state.wallpaper, None);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Wallpaper(None)
        );

        // Fila 1: Game LED, On -> Off -> On con Izquierda/Derecha/A.
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.customize_sel, 1);
        assert!(state.game_led);
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::GameLed(false)
        );
        assert!(!state.game_led);
        assert_eq!(
            state.handle(Action::Left, &catalog, now),
            Effect::GameLed(true)
        );
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::GameLed(false)
        );

        // Fila 2: Battery Percentage, Hidden -> Shown -> Hidden.
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.customize_sel, 2);
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::BatteryPercentage(BatteryPercentage::Shown)
        );
        assert_eq!(state.battery_percentage, BatteryPercentage::Shown);
        assert_eq!(
            state.handle(Action::Left, &catalog, now),
            Effect::BatteryPercentage(BatteryPercentage::Hidden)
        );
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::BatteryPercentage(BatteryPercentage::Shown)
        );

        // Fila 3: Clock, Shown -> Hidden con Izquierda/Derecha/A.
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.customize_sel, 3);
        assert_eq!(state.clock, ClockVisibility::Shown);
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::Clock(ClockVisibility::Hidden)
        );
        assert_eq!(state.clock, ClockVisibility::Hidden);
        assert_eq!(
            state.handle(Action::Left, &catalog, now),
            Effect::Clock(ClockVisibility::Shown)
        );
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Clock(ClockVisibility::Hidden)
        );

        // Fila 4: Screen Timeout.
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.customize_sel, 4);
        assert_eq!(state.screen_timeout, ScreenTimeout::OneMin);
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::ScreenTimeout(ScreenTimeout::TwoMin)
        );
        assert_eq!(state.screen_timeout, ScreenTimeout::TwoMin);
        state.handle(Action::Left, &catalog, now);
        assert_eq!(state.screen_timeout, ScreenTimeout::OneMin);

        // Fila 5: Auto Power Off, Off -> 1 min -> Off ciclando pasos.
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.customize_sel, 5);
        assert_eq!(state.auto_power_off_mins, 0);
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::AutoPowerOff(1)
        );
        assert_eq!(state.auto_power_off_mins, 1);
        assert_eq!(
            state.handle(Action::Left, &catalog, now),
            Effect::AutoPowerOff(0)
        );

        // Fila 6: Boot Splash, On -> Off -> On con Izquierda/Derecha/A.
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.customize_sel, 6);
        assert!(state.boot_splash);
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::BootSplash(false)
        );
        assert!(!state.boot_splash);
        assert_eq!(
            state.handle(Action::Left, &catalog, now),
            Effect::BootSplash(true)
        );
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::BootSplash(false)
        );

        for expected in [5, 4, 3, 2, 1] {
            state.handle(Action::Up, &catalog, now);
            assert_eq!(state.customize_sel, expected);
        }

        assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
        assert_eq!(state.route, Route::Menu);
    }

    #[test]
    fn customize_background_cycles_available_wallpapers() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::Customize;
        state.customize_sel = 0;
        state.set_available_wallpapers(vec!["a.png".into(), "b.png".into(), "c.png".into()]);

        assert_eq!(state.wallpaper, None);
        // Sin selección previa, adelante al primero y atrás al último.
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::Wallpaper(Some("a.png".into()))
        );
        assert_eq!(state.wallpaper, Some("a.png".into()));
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Wallpaper(Some("b.png".into()))
        );
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::Wallpaper(Some("c.png".into()))
        );
        // Cicla con wrap-around sobre [Default, a, b, c].
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::Wallpaper(None)
        );
        assert_eq!(state.wallpaper, None);
        assert_eq!(
            state.handle(Action::Left, &catalog, now),
            Effect::Wallpaper(Some("c.png".into()))
        );
    }

    #[test]
    fn customize_wallpaper_wraps_symmetrically_with_two_backgrounds() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::Customize;
        state.customize_sel = 0;
        // `bg.png` en disco nunca cuenta: la lista unificada es
        // [Default (slot 0), other.png] -> total 02.
        state.set_available_wallpapers(vec!["bg.png".into(), "BG.PNG".into(), "other.png".into()]);
        assert_eq!(state.available_wallpapers, ["other.png"]);

        // Desde Default (01): ← pasa al último (02) y → vuelve a Default.
        assert_eq!(state.wallpaper, None);
        assert_eq!(
            state.handle(Action::Left, &catalog, now),
            Effect::Wallpaper(Some("other.png".into()))
        );
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::Wallpaper(None)
        );
        // Y al revés: → avanza a 02 y ← vuelve a 01, sin topes.
        assert_eq!(
            state.handle(Action::Right, &catalog, now),
            Effect::Wallpaper(Some("other.png".into()))
        );
        assert_eq!(
            state.handle(Action::Left, &catalog, now),
            Effect::Wallpaper(None)
        );
    }

    #[test]
    fn set_available_wallpapers_synchronizes_wallpaper() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.wallpaper = Some("gone.png".into());

        // La selección actual desaparece de disco -> `None`.
        state.set_available_wallpapers(vec!["a.png".into()]);
        assert_eq!(state.available_wallpapers, vec!["a.png".to_string()]);
        assert_eq!(state.wallpaper, None);

        // Se conserva si sigue presente.
        state.wallpaper = Some("a.png".into());
        state.set_available_wallpapers(vec!["a.png".into(), "b.png".into()]);
        assert_eq!(state.wallpaper, Some("a.png".into()));

        // Lista vacía -> `None`.
        state.set_available_wallpapers(Vec::new());
        assert!(state.available_wallpapers.is_empty());
        assert_eq!(state.wallpaper, None);
    }

    #[test]
    fn customize_cycles_the_four_screen_timeout_options() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::Customize;
        state.customize_sel = 4;

        assert_eq!(state.screen_timeout, ScreenTimeout::OneMin);
        for expected in [
            ScreenTimeout::TwoMin,
            ScreenTimeout::FiveMin,
            ScreenTimeout::TenMin,
            ScreenTimeout::OneMin,
        ] {
            assert_eq!(
                state.handle(Action::Right, &catalog, now),
                Effect::ScreenTimeout(expected)
            );
            assert_eq!(state.screen_timeout, expected);
        }
        assert_eq!(
            state.handle(Action::Left, &catalog, now),
            Effect::ScreenTimeout(ScreenTimeout::TenMin)
        );
        state.handle(Action::Up, &catalog, now);
        assert_eq!(state.customize_sel, 3);
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.customize_sel, 4);
    }

    #[test]
    fn carousel_routes_order_and_hides_empty_favorites_and_recents() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        let favorite = RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from("/roms/NES/favorite.rom"),
            name: "Favorite".into(),
            play_seconds: 0,
            core: None,
        };
        let recent = RecentGame {
            system_tag: "SNES".into(),
            rom_path: PathBuf::from("/roms/SNES/recent.rom"),
            name: "Recent".into(),
            play_seconds: 0,
            core: None,
        };

        assert_eq!(
            state.carousel_routes(),
            vec![Route::Systems, Route::AllGames]
        );

        state.favorite_games.push(favorite.clone());
        assert_eq!(
            state.carousel_routes(),
            vec![Route::Systems, Route::AllGames, Route::Favorites]
        );

        state.favorite_games.clear();
        state.recent_games.push(recent.clone());
        assert_eq!(
            state.carousel_routes(),
            vec![Route::Systems, Route::AllGames, Route::RecentGames]
        );

        state.favorite_games.push(favorite);
        assert_eq!(
            state.carousel_routes(),
            vec![
                Route::Systems,
                Route::AllGames,
                Route::Favorites,
                Route::RecentGames,
            ]
        );

        assert!(AppState::is_carousel_route(Route::Systems));
        assert!(AppState::is_carousel_route(Route::AllGames));
        assert!(AppState::is_carousel_route(Route::Favorites));
        assert!(AppState::is_carousel_route(Route::RecentGames));
        assert!(!AppState::is_carousel_route(Route::Menu));
        assert!(!AppState::is_carousel_route(Route::Games));
    }

    #[test]
    fn pin_toggles_current_route_and_shows_indicator_for_three_seconds() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        let now = Instant::now();
        state.route = Route::AllGames;

        assert!(state.toggle_pin_current(now));
        assert_eq!(state.pinned_route, Some(Route::AllGames));
        assert!(state.pin_icon_visible(now));
        assert!(state.pin_icon_visible(now + Duration::from_millis(2999)));
        assert!(!state.pin_icon_visible(now + Duration::from_secs(3)));
        // El pin sigue fijado aunque el icono ya se haya apagado.
        assert_eq!(state.pinned_route, Some(Route::AllGames));

        state.trigger_pin_indicator(now + Duration::from_secs(4));
        assert!(state.pin_icon_visible(now + Duration::from_secs(5)));
        assert!(!state.pin_icon_visible(now + Duration::from_secs(7)));

        assert!(!state.toggle_pin_current(now + Duration::from_secs(8)));
        assert_eq!(state.pinned_route, None);
        assert_eq!(state.pin_indicator_until, None);
        assert!(!state.pin_icon_visible(now + Duration::from_secs(8)));
    }

    #[test]
    fn trigger_pin_indicator_is_a_noop_without_a_pinned_route() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        let now = Instant::now();
        state.trigger_pin_indicator(now);
        assert_eq!(state.pinned_route, None);
        assert_eq!(state.pin_indicator_until, None);
    }

    #[test]
    fn normalize_carousel_route_clears_pin_on_emptied_pinned_tab() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        let now = Instant::now();

        state.pinned_route = Some(Route::Favorites);
        state.pin_indicator_until = Some(now + Duration::from_secs(3));
        state.favorite_games.clear();
        state.normalize_carousel_route();
        assert_eq!(state.pinned_route, None);
        assert_eq!(state.pin_indicator_until, None);

        state.pinned_route = Some(Route::RecentGames);
        state.pin_indicator_until = Some(now + Duration::from_secs(3));
        state.recent_games.clear();
        state.normalize_carousel_route();
        assert_eq!(state.pinned_route, None);
        assert_eq!(state.pin_indicator_until, None);
    }

    #[test]
    fn normalize_carousel_route_returns_to_previous_valid_tab_when_list_empty() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::Favorites;
        state.favorite_games.clear();
        state.normalize_carousel_route();
        assert_eq!(state.route, Route::AllGames);

        state.route = Route::RecentGames;
        state.recent_games.clear();
        state.normalize_carousel_route();
        assert_eq!(state.route, Route::AllGames);

        state.route = Route::Favorites;
        state.favorite_games.push(RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from("/roms/NES/favorite.rom"),
            name: "Favorite".into(),
            play_seconds: 0,
            core: None,
        });
        state.normalize_carousel_route();
        assert_eq!(state.route, Route::Favorites);

        state.favorite_games.clear();
        state.normalize_carousel_route();
        assert_eq!(state.route, Route::AllGames);
    }

    #[test]
    fn all_games_is_sorted_a_to_z_case_insensitive_across_systems() {
        let mut catalog = Catalog::default();
        for (name, tag, games) in [
            ("Nintendo (NES)", "NES", &["zeta", "Alpha"][..]),
            ("Super Nintendo (SNES)", "SNES", &["Beta", "apple"][..]),
            ("Game Boy (GB)", "GB", &["ALPHA"][..]),
        ] {
            catalog.systems.push(System {
                name: name.into(),
                tag: tag.into(),
                dir: PathBuf::from(name),
                games: games
                    .iter()
                    .map(|game| Game {
                        name: (*game).into(),
                        path: PathBuf::from(format!("{name}/{game}.rom")),
                    })
                    .collect(),
            });
        }

        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::AllGames;
        let mut names = Vec::new();
        for sel in 0..catalog.total_games() {
            state.allgame_sel = sel;
            let (_, game) = state.selected_all_game(&catalog).unwrap();
            names.push(game.name.clone());
        }

        assert_eq!(names, ["ALPHA", "Alpha", "apple", "Beta", "zeta"]);
        assert_eq!(names.len(), catalog.total_games());
    }

    #[test]
    fn applying_customize_settings_preserves_the_current_screen() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::AllGames;
        state.allgame_sel = 5;
        state.allgame_scroll = 3;
        state.recent_games.push(RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from("/roms/NES/recent.rom"),
            name: "Recent".into(),
            play_seconds: 0,
            core: None,
        });
        state.apply_customize_settings(
            BatteryPercentage::Shown,
            ClockVisibility::Hidden,
            ScreenTimeout::FiveMin,
            5,
            false,
            false,
        );
        assert!(!state.game_led);
        // Sin reset: la última pantalla restaurada sobrevive a las prefs,
        // para poder abrir siempre donde estaba el usuario al apagar.
        assert_eq!(state.route, Route::AllGames);
        assert_eq!(state.allgame_sel, 5);
        assert_eq!(state.allgame_scroll, 3);
        assert_eq!(state.battery_percentage, BatteryPercentage::Shown);
        assert_eq!(state.clock, ClockVisibility::Hidden);
        assert_eq!(state.screen_timeout, ScreenTimeout::FiveMin);
        assert_eq!(state.auto_power_off_mins, 5);
        assert!(!state.boot_splash);
    }

    #[test]
    fn splash_blinks_every_500ms_and_fades_to_its_destination() {
        let catalog = catalog();
        let t0 = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.enter_splash(t0);
        assert_eq!(state.route, Route::Splash);
        assert_eq!(state.splash_destination, Route::Systems);
        assert!(state.splash_press_visible(t0));
        assert!(state.splash_press_visible(t0 + Duration::from_millis(499)));
        assert!(!state.splash_press_visible(t0 + Duration::from_millis(500)));
        assert!(!state.splash_press_visible(t0 + Duration::from_millis(999)));
        assert!(state.splash_press_visible(t0 + Duration::from_millis(1000)));

        // B no sale de Splash; A inicia el fundido sin cambiar de ruta aún.
        state.handle(Action::Back, &catalog, t0);
        assert_eq!(state.route, Route::Splash);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, t0 + Duration::from_millis(100)),
            Effect::None
        );
        assert_eq!(state.route, Route::Splash);
        state.tick(t0 + Duration::from_millis(249));
        assert_eq!(state.route, Route::Splash);
        state.tick(t0 + Duration::from_millis(250));
        assert_eq!(state.route, Route::Systems);
        assert!(state.nav_stack.is_empty());
    }

    #[test]
    fn finish_splash_now_lands_on_destination_without_fade() {
        // El retorno desde un juego nunca re-muestra el Boot Splash: sale
        // al instante hacia la vista destino guardada al entrar en Splash.
        let mut state = AppState::new(crate::PlatformSnapshot::mock());
        state.route = Route::AllGames;
        let t0 = Instant::now();
        state.enter_splash(t0);
        assert_eq!(state.route, Route::Splash);
        state.finish_splash_now();
        assert_eq!(state.route, Route::AllGames);
        assert_eq!(state.settings_return, Route::AllGames);
        assert!(state.nav_stack.is_empty());
        assert!(state.splash_started_at.is_none());
        assert!(state.splash_fade_started_at.is_none());
        // Fuera de Splash es un no-op (no pisa la ruta actual).
        state.route = Route::Favorites;
        state.finish_splash_now();
        assert_eq!(state.route, Route::Favorites);
    }

    #[test]
    fn splash_destination_is_the_restored_screen_even_with_a_pin() {
        let t0 = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        // Hay pin en Recents, pero la última pantalla restaurada es AllGames:
        // Splash debe llevar a AllGames (el pin solo manda con su atajo).
        state.pinned_route = Some(Route::RecentGames);
        state.route = Route::AllGames;
        state.recent_games.push(RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from("/roms/NES/recent.rom"),
            name: "Recent".into(),
            play_seconds: 0,
            core: None,
        });
        state.enter_splash(t0);
        assert_eq!(state.splash_destination, Route::AllGames);
        assert_eq!(state.navigation().route, Route::AllGames);
        assert_eq!(state.pinned_route, Some(Route::RecentGames));
    }

    #[test]
    fn empty_system_does_not_open_games_screen() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.system_sel = 2;
        assert_eq!(state.handle(Action::Confirm, &catalog, now), Effect::None);
        assert_eq!(state.route, Route::Systems);
    }

    #[test]
    fn scrolling_follows_selection() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::Games;
        state.handle(Action::Down, &catalog, now);
        state.handle(Action::Down, &catalog, now);
        state.ensure_visible(10, 2, &catalog);
        assert_eq!(state.game_sel, 2);
        assert_eq!(state.game_scroll, 1);
    }

    #[test]
    fn shoulder_buttons_page_through_games() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.system_sel = 0;
        state.ensure_visible(10, 2, &catalog);
        state.handle(Action::Confirm, &catalog, now);
        state.handle(Action::R1, &catalog, now);
        assert_eq!(state.game_sel, 2);
        state.handle(Action::L1, &catalog, now);
        assert_eq!(state.game_sel, 0);
    }

    #[test]
    fn navigation_is_restored_after_a_launch() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.system_sel = 1;
        state.handle(Action::Confirm, &catalog, now);
        state.handle(Action::Down, &catalog, now);
        let saved = state.navigation();
        assert_eq!(saved.route, Route::Games);
        assert_eq!(saved.system_sel, 1);
        assert_eq!(saved.game_sel, 1);

        let mut fresh = AppState::new(PlatformSnapshot::mock());
        fresh.restore(saved, &catalog);
        assert_eq!(fresh.route, Route::Games);
        assert_eq!(fresh.system_sel, 1);
        assert_eq!(fresh.game_sel, 1);
        assert_eq!(fresh.selected_game(&catalog).unwrap().name, "Game 1");
    }

    #[test]
    fn stats_panel_options_confirm_cancel_and_core_flow() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.open_stats_panel(
            vec!["mgba_libretro.so".into(), "gpsp_libretro.so".into()],
            0,
        );
        // Back en Options no hace nada: el panel solo se cierra con
        // Start (sesión); la ruta tampoco cambia.
        state.route = Route::Games;
        assert_eq!(
            state.handle(Action::Back, &Catalog::default(), Instant::now()),
            Effect::None
        );
        assert!(state.stats_panel.is_some(), "B en Options no cierra");
        assert_eq!(state.route, Route::Games);
        // Down recorre las 3 opciones con wrap.
        state.handle(Action::Down, &Catalog::default(), Instant::now());
        assert_eq!(state.stats_panel.as_ref().unwrap().selected, 1);
        state.handle(Action::Down, &Catalog::default(), Instant::now());
        assert_eq!(state.stats_panel.as_ref().unwrap().selected, 2);
        state.handle(Action::Down, &Catalog::default(), Instant::now());
        assert_eq!(state.stats_panel.as_ref().unwrap().selected, 0);
        state.handle(Action::Up, &Catalog::default(), Instant::now());
        assert_eq!(state.stats_panel.as_ref().unwrap().selected, 2);
        // A en Core abre la lista; B cancela sin efecto.
        state.handle(Action::Confirm, &Catalog::default(), Instant::now());
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::CoreList
        );
        assert_eq!(
            state.handle(Action::Back, &Catalog::default(), Instant::now()),
            Effect::None
        );
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::Options
        );
        // A en Core + A en la lista guarda el core y vuelve a Options.
        state.handle(Action::Confirm, &Catalog::default(), Instant::now());
        state.handle(Action::Down, &Catalog::default(), Instant::now());
        let effect = state.handle(Action::Confirm, &Catalog::default(), Instant::now());
        assert_eq!(effect, Effect::StatsSetCore("gpsp_libretro.so".into()));
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::Options
        );
        // Favorito sin favorito: A añade al instante, sin confirmación.
        state.stats_panel.as_mut().unwrap().selected = 0;
        let effect = state.handle(Action::Confirm, &Catalog::default(), Instant::now());
        assert_eq!(effect, Effect::StatsToggleFavorite);
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::Options
        );
        // Con el juego ya favorito: A abre confirmación Yes/No.
        state.route = Route::Games;
        state.system_sel = 0;
        state.game_sel = 0;
        let seeded = RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from("Nintendo (NES)/Game 0.rom"),
            name: "Game 0".into(),
            play_seconds: 90,
            core: None,
        };
        state.favorite_games.push(seeded.clone());
        state.game_stats.push(seeded);
        let catalog = catalog();
        state.handle(Action::Confirm, &catalog, Instant::now());
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::ConfirmFavorite
        );
        assert!(
            !state.stats_panel.as_ref().unwrap().confirm_yes,
            "defecto No"
        );
        // Right = No, Left = Yes; B cancela sin tocar favoritos.
        state.handle(Action::Right, &catalog, Instant::now());
        assert!(!state.stats_panel.as_ref().unwrap().confirm_yes);
        state.handle(Action::Left, &catalog, Instant::now());
        assert!(state.stats_panel.as_ref().unwrap().confirm_yes);
        assert_eq!(
            state.handle(Action::Back, &catalog, Instant::now()),
            Effect::None
        );
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::Options
        );
        // Reabrir: sigue en No por defecto; Left + A ejecuta.
        state.handle(Action::Confirm, &catalog, Instant::now());
        assert!(!state.stats_panel.as_ref().unwrap().confirm_yes);
        state.handle(Action::Left, &catalog, Instant::now());
        let effect = state.handle(Action::Confirm, &catalog, Instant::now());
        assert_eq!(effect, Effect::StatsToggleFavorite);
        // Reset con tiempo > 0: confirmación y Left + A ejecuta.
        state.stats_panel.as_mut().unwrap().selected = 1;
        state.handle(Action::Confirm, &catalog, Instant::now());
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::ConfirmReset
        );
        state.handle(Action::Left, &catalog, Instant::now());
        let effect = state.handle(Action::Confirm, &catalog, Instant::now());
        assert_eq!(effect, Effect::StatsResetPlaytime);
    }

    #[test]
    fn stats_panel_back_cancels_confirmations_without_changes() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::Games;
        let entry = RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from("Nintendo (NES)/Game 0.rom"),
            name: "Game 0".into(),
            play_seconds: 100,
            core: None,
        };
        state.recent_games = vec![entry.clone()];
        state.favorite_games = vec![entry.clone()];
        state.game_stats = vec![entry];
        state.open_stats_panel(vec!["mgba_libretro.so".into()], 0);
        state.system_sel = 0;
        state.game_sel = 0;
        let catalog = catalog();

        // ConfirmReset + B: vuelve a Options sin tocar el tiempo.
        state.stats_panel.as_mut().unwrap().selected = 1;
        state.handle(Action::Confirm, &catalog, Instant::now());
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::ConfirmReset
        );
        assert_eq!(
            state.handle(Action::Back, &catalog, Instant::now()),
            Effect::None
        );
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::Options
        );
        assert_eq!(state.recent_games[0].play_seconds, 100);
        assert_eq!(state.favorite_games[0].play_seconds, 100);
        assert_eq!(state.game_stats[0].play_seconds, 100);

        // ConfirmFavorite + B: vuelve a Options sin tocar favoritos.
        state.stats_panel.as_mut().unwrap().selected = 0;
        state.handle(Action::Confirm, &catalog, Instant::now());
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::ConfirmFavorite
        );
        assert_eq!(
            state.handle(Action::Back, &catalog, Instant::now()),
            Effect::None
        );
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::Options
        );
        assert!(state.is_favorite("NES", Path::new("Nintendo (NES)/Game 0.rom")));

        // B en Options: bloqueado (el panel no se cierra con B; solo
        // con Start en la sesión) y sin salir de la ruta Games.
        assert_eq!(
            state.handle(Action::Back, &catalog, Instant::now()),
            Effect::None
        );
        assert!(state.stats_panel.is_some());
        assert_eq!(
            state.stats_panel.as_ref().unwrap().phase,
            StatsPhase::Options
        );
        assert_eq!(state.route, Route::Games);
    }

    #[test]
    fn stats_panel_hides_core_row_with_single_core() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.open_stats_panel(vec!["mgba_libretro.so".into()], 0);
        assert_eq!(state.stats_panel.as_ref().unwrap().option_count(), 2);
        state.handle(Action::Down, &Catalog::default(), Instant::now());
        assert_eq!(state.stats_panel.as_ref().unwrap().selected, 1);
        state.handle(Action::Down, &Catalog::default(), Instant::now());
        assert_eq!(
            state.stats_panel.as_ref().unwrap().selected,
            0,
            "wrap sin fila Core"
        );
    }

    #[test]
    fn reset_play_seconds_zeroes_all_three_stores() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        let entry = |play_seconds| RecentGame {
            system_tag: "GBA".into(),
            rom_path: PathBuf::from("game.gba"),
            name: "Game".into(),
            play_seconds,
            core: None,
        };
        state.recent_games = vec![entry(120)];
        state.favorite_games = vec![entry(120)];
        state.game_stats = vec![entry(120)];
        state.reset_play_seconds("GBA", Path::new("game.gba"));
        assert_eq!(state.recent_games[0].play_seconds, 0);
        assert_eq!(state.favorite_games[0].play_seconds, 0);
        assert_eq!(state.game_stats[0].play_seconds, 0);
        // Otro juego no se toca.
        state.game_stats.push(RecentGame {
            system_tag: "GBA".into(),
            rom_path: PathBuf::from("other.gba"),
            name: "Other".into(),
            play_seconds: 30,
            core: None,
        });
        state.reset_play_seconds("GBA", Path::new("game.gba"));
        assert_eq!(state.game_stats[1].play_seconds, 30);
    }

    #[test]
    fn set_game_core_updates_all_stores_and_creates_stat_entry() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        let entry = RecentGame {
            system_tag: "SNES".into(),
            rom_path: PathBuf::from("game.smc"),
            name: "Game".into(),
            play_seconds: 42,
            core: None,
        };
        state.recent_games = vec![entry.clone()];
        state.favorite_games = vec![entry];
        state.set_game_core("SNES", Path::new("game.smc"), "bsnes_libretro.so");
        assert_eq!(
            state.recent_games[0].core.as_deref(),
            Some("bsnes"),
            "nombre limpio persistido"
        );
        assert_eq!(state.favorite_games[0].core.as_deref(), Some("bsnes"));
        let stat = state
            .game_meta("SNES", Path::new("game.smc"))
            .expect("stat");
        assert_eq!(stat.core.as_deref(), Some("bsnes"));
        assert_eq!(stat.play_seconds, 42, "no pierde el tiempo acumulado");
    }

    #[test]
    fn restored_navigation_is_clamped_to_the_catalog() {
        let catalog = catalog();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.restore(
            Navigation {
                route: Route::Games,
                system_sel: 99,
                game_sel: 99,
                ..Default::default()
            },
            &catalog,
        );
        assert_eq!(state.system_sel, 2);
        assert_eq!(state.game_sel, 0);
        assert_eq!(state.route, Route::Systems);
    }

    #[test]
    fn navigation_round_trips_through_toml() {
        let dir = std::env::temp_dir().join(format!("start-ui-nav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let nav = Navigation {
            route: Route::Games,
            system_sel: 3,
            game_sel: 7,
            allgame_sel: 2,
            favorite_sel: 1,
            recent_sel: 4,
        };
        nav.save(&dir).unwrap();
        assert_eq!(Navigation::load(&dir), Some(nav));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_screen_and_context_restore_without_any_pin() {
        let catalog = catalog();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::AllGames;
        state.system_sel = 0;
        state.game_sel = 2;
        state.allgame_sel = 2;
        state.favorite_sel = 1;
        state.recent_sel = 1;
        state.favorite_games.push(RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from("/roms/NES/fav.rom"),
            name: "Fav".into(),
            play_seconds: 0,
            core: None,
        });
        state.favorite_games.push(RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from("/roms/NES/fav2.rom"),
            name: "Fav2".into(),
            play_seconds: 0,
            core: None,
        });
        state.recent_games.push(RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from("/roms/NES/recent.rom"),
            name: "Recent".into(),
            play_seconds: 0,
            core: None,
        });
        state.recent_games.push(RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from("/roms/NES/recent2.rom"),
            name: "Recent2".into(),
            play_seconds: 0,
            core: None,
        });
        assert_eq!(state.pinned_route, None);

        let saved = state.navigation();
        assert_eq!(saved.route, Route::AllGames);
        assert_eq!(saved.allgame_sel, 2);

        let mut fresh = AppState::new(PlatformSnapshot::mock());
        fresh.favorite_games = state.favorite_games.clone();
        fresh.recent_games = state.recent_games.clone();
        fresh.restore(saved, &catalog);
        assert_eq!(fresh.route, Route::AllGames);
        assert_eq!(fresh.system_sel, 0);
        assert_eq!(fresh.game_sel, 2);
        assert_eq!(fresh.allgame_sel, 2);
        assert_eq!(fresh.favorite_sel, 1);
        assert_eq!(fresh.recent_sel, 1);
        assert_eq!(fresh.pinned_route, None);

        // Favorites/RecentGames restauran su ruta cuando hay elementos…
        for route in [Route::Favorites, Route::RecentGames] {
            let mut fresh = AppState::new(PlatformSnapshot::mock());
            fresh.favorite_games = state.favorite_games.clone();
            fresh.recent_games = state.recent_games.clone();
            fresh.restore(
                Navigation {
                    route,
                    favorite_sel: 1,
                    recent_sel: 1,
                    ..Default::default()
                },
                &catalog,
            );
            assert_eq!(fresh.route, route);
        }

        // …y caen a Systems si la lista quedó vacía.
        let mut fresh = AppState::new(PlatformSnapshot::mock());
        fresh.restore(
            Navigation {
                route: Route::Favorites,
                ..Default::default()
            },
            &catalog,
        );
        assert_eq!(fresh.route, Route::Systems);
    }

    #[test]
    fn transient_routes_persist_their_origin_screen() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.settings_return = Route::Games;
        for route in [
            Route::Splash,
            Route::Menu,
            Route::Settings,
            Route::Customize,
            Route::Help,
            Route::Wifi,
        ] {
            state.route = route;
            assert_eq!(
                state.navigation().route,
                Route::Games,
                "{route:?} must persist its origin screen"
            );
        }
    }

    /// Estado real del bug: la pestaña activa es AllGames y el usuario abre
    /// el menú y entra en una subpantalla. El origen debe ser AllGames (no
    /// `Menu`, que es transitorio) y la selección debe conservarse.
    fn state_on_all_games() -> AppState {
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.step_carousel(1);
        assert_eq!(state.route, Route::AllGames);
        state.allgame_sel = 5;
        state
    }

    fn open_menu_entry(state: &mut AppState, catalog: &Catalog, entry: usize) -> Effect {
        let now = Instant::now();
        assert_eq!(
            state.handle(Action::Menu, catalog, now),
            Effect::Route(Route::Menu)
        );
        assert_eq!(state.route, Route::Menu);
        state.menu_sel = entry;
        state.handle(Action::Confirm, catalog, now)
    }

    #[test]
    fn menu_to_settings_keeps_carousel_origin() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = state_on_all_games();
        assert_eq!(
            open_menu_entry(&mut state, &catalog, MENU_SETTINGS),
            Effect::Route(Route::Settings)
        );
        assert_eq!(state.route, Route::Settings);
        // El origen real es el carrusel, no el menú transitorio.
        assert_eq!(state.settings_return, Route::AllGames);
        let saved = state.navigation();
        assert_eq!(saved.route, Route::AllGames);
        assert_eq!(saved.allgame_sel, 5);
        // B vuelve al menú y otro B a AllGames, sin pasar por Systems.
        assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
        assert_eq!(state.route, Route::Menu);
        assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
        assert_eq!(state.route, Route::AllGames);
        assert_eq!(state.navigation().route, Route::AllGames);
    }

    #[test]
    fn menu_to_customize_keeps_carousel_origin() {
        let catalog = catalog();
        let mut state = state_on_all_games();
        assert_eq!(
            open_menu_entry(&mut state, &catalog, MENU_CUSTOMIZE),
            Effect::Route(Route::Customize)
        );
        assert_eq!(state.settings_return, Route::AllGames);
        let saved = state.navigation();
        assert_eq!(saved.route, Route::AllGames);
        assert_eq!(saved.allgame_sel, 5);
    }

    #[test]
    fn menu_to_help_keeps_carousel_origin() {
        let catalog = catalog();
        let mut state = state_on_all_games();
        assert_eq!(
            open_menu_entry(&mut state, &catalog, MENU_HELP),
            Effect::Route(Route::Help)
        );
        assert_eq!(state.settings_return, Route::AllGames);
        let saved = state.navigation();
        assert_eq!(saved.route, Route::AllGames);
        assert_eq!(saved.allgame_sel, 5);
    }

    #[test]
    fn settings_subpages_keep_the_users_tab() {
        let catalog = catalog();
        let mut state = state_on_all_games();
        open_menu_entry(&mut state, &catalog, MENU_SETTINGS);
        assert_eq!(state.route, Route::Settings);
        // Settings → Wi-Fi/Bluetooth/Date & Time son transitorias: el
        // origen de usuario sigue siendo la pestaña del carrusel.
        for route in [Route::Wifi, Route::Bluetooth, Route::Clock] {
            state.apply_effect(Effect::Route(route));
            assert_eq!(state.route, route);
            assert_eq!(
                state.settings_return,
                Route::AllGames,
                "{route:?} must keep the carousel origin"
            );
            assert_eq!(state.navigation().route, Route::AllGames, "{route:?}");
        }
    }

    #[test]
    fn step_carousel_updates_settings_return() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        assert_eq!(state.settings_return, Route::Systems);
        state.step_carousel(1);
        assert_eq!(state.route, Route::AllGames);
        assert_eq!(state.settings_return, Route::AllGames);
        assert_eq!(state.navigation().route, Route::AllGames);
        state.step_carousel(-1);
        assert_eq!(state.route, Route::Systems);
        assert_eq!(state.settings_return, Route::Systems);
        assert_eq!(state.navigation().route, Route::Systems);
    }

    #[test]
    fn toast_expires_on_tick() {
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.toast("hello", now, Duration::from_millis(10));
        assert_eq!(state.active_toast(now), Some("hello"));
        state.tick(now + Duration::from_millis(11));
        assert_eq!(state.active_toast(now + Duration::from_millis(11)), None);
    }

    #[test]
    fn osd_expiry_forces_one_final_repaint() {
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.dirty = false;
        state.osd.show(crate::osd::OsdKind::Volume, 40, now);
        state.tick(now + Duration::from_secs(2));
        assert!(!state.dirty, "the OSD must stay put while it is visible");
        state.tick(now + crate::osd::OSD_DURATION);
        assert!(state.dirty, "the final repaint removes the OSD by itself");
        assert_eq!(state.osd.visible(now + crate::osd::OSD_DURATION), None);
    }

    #[test]
    fn menu_wifi_toggles_with_a_while_left_right_navigate() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.handle(Action::Menu, &catalog, now);
        state.menu_sel = MENU_WIFI;
        state.status.wifi = Some(true);
        state.wifi_intent = true;

        assert_eq!(state.handle(Action::X, &catalog, now), Effect::None);
        assert_eq!(state.handle(Action::Start, &catalog, now), Effect::None);
        assert_eq!(state.status.wifi, Some(true));

        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Wifi(false)
        );
        state.wifi_intent = false;
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Wifi(true)
        );

        // Izquierda/Derecha ya no son interruptores: navegan por la cuadrícula.
        assert_eq!(state.handle(Action::Right, &catalog, now), Effect::None);
        assert_eq!(state.menu_sel, MENU_BLUETOOTH);
        assert_eq!(state.handle(Action::Left, &catalog, now), Effect::None);
        assert_eq!(state.menu_sel, MENU_WIFI);
    }

    #[test]
    fn wifi_toggle_follows_intent_even_when_the_hardware_probe_lags() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.handle(Action::Menu, &catalog, now);
        state.menu_sel = MENU_WIFI;
        state.status.wifi = Some(true);
        state.wifi_intent = true;

        // The ON attempt failed: the radio never came up, but the intent is
        // still ON. A must ask for OFF instead of retrying the failed ON.
        state.status.wifi = Some(false);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Wifi(false)
        );
        state.wifi_intent = false;
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Wifi(true)
        );
    }

    #[test]
    fn format_play_seconds_is_compact_and_stable() {
        assert_eq!(format_play_seconds(0), "00:00");
        assert_eq!(format_play_seconds(59), "00:59");
        assert_eq!(format_play_seconds(60), "01:00");
        assert_eq!(format_play_seconds(61), "01:01");
        assert_eq!(format_play_seconds(3599), "59:59");
        assert_eq!(format_play_seconds(3600), "1:00:00");
        assert_eq!(format_play_seconds(3721), "1:02:01");
    }

    #[test]
    fn clean_core_name_strips_path_and_libretro_suffix() {
        assert_eq!(
            clean_core_name("/mnt/sdcard/.system/cores/mgba_libretro.so"),
            "mgba"
        );
        assert_eq!(clean_core_name("snes9x2010_libretro.so"), "snes9x2010");
        assert_eq!(clean_core_name(""), "AUTO");
    }

    #[test]
    fn recent_game_deserializes_legacy_entries_without_play_stats() {
        let toml = r#"
[[games]]
system_tag = "GBA"
rom_path = "/roms/GBA/Pokemon.gba"
name = "Pokemon"
"#;
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default)]
            games: Vec<RecentGame>,
            #[serde(default)]
            game_stats: Vec<RecentGame>,
        }
        let wrap: Wrap = toml::from_str(toml).expect("legacy recent_games.toml must parse");
        assert_eq!(wrap.games.len(), 1);
        assert_eq!(wrap.games[0].play_seconds, 0);
        assert_eq!(wrap.games[0].core, None);
        assert!(wrap.game_stats.is_empty());
    }

    #[test]
    fn prune_missing_roms_drops_deleted_entries_and_clamps_selections() {
        let temp = tempfile::tempdir().unwrap();
        let keep = temp.path().join("Keep.nes");
        let gone = temp.path().join("Gone.nes");
        std::fs::write(&keep, b"x").unwrap();
        std::fs::write(&gone, b"x").unwrap();
        let entry = |path: &Path| RecentGame {
            system_tag: "NES".to_string(),
            rom_path: path.to_path_buf(),
            name: path.file_stem().unwrap().to_string_lossy().into_owned(),
            play_seconds: 0,
            core: None,
        };

        let mut state = AppState::new(PlatformSnapshot::mock());
        state.recent_games = vec![entry(&gone), entry(&keep)];
        state.recent_sel = 1;
        state.recent_scroll = 1;
        state.favorite_games = vec![entry(&gone), entry(&keep), entry(&gone)];
        state.favorite_sel = 2;

        std::fs::remove_file(&gone).unwrap();
        assert!(state.prune_missing_roms());
        assert_eq!(state.recent_games.len(), 1);
        assert_eq!(state.recent_games[0].rom_path, keep);
        assert_eq!(state.recent_sel, 0);
        assert_eq!(state.favorite_games.len(), 1);
        assert_eq!(state.favorite_sel, 0);
        assert_eq!(state.favorite_scroll, 0);
        assert!(!state.prune_missing_roms(), "second prune is a no-op");

        // Catalog selections clamp to the last valid index, 0 when empty.
        let mut catalog = Catalog::default();
        catalog.systems.push(System {
            name: "Nintendo".to_string(),
            tag: "NES".to_string(),
            dir: temp.path().to_path_buf(),
            games: vec![
                Game {
                    name: "Keep".to_string(),
                    path: keep.clone(),
                },
                Game {
                    name: "Extra".to_string(),
                    path: keep.clone(),
                },
            ],
        });
        state.system_sel = 9;
        state.game_sel = 9;
        state.allgame_sel = 9;
        state.clamp_selections(&catalog);
        assert_eq!(
            (state.system_sel, state.game_sel, state.allgame_sel),
            (0, 1, 1)
        );

        state.clamp_selections(&Catalog::default());
        assert_eq!(
            (state.system_sel, state.game_sel, state.allgame_sel),
            (0, 0, 0)
        );
    }

    #[test]
    fn record_play_session_accumulates_time_and_core() {
        let mut state = AppState::new(PlatformSnapshot::mock());
        let rom = PathBuf::from("/roms/GBA/Pokemon.gba");
        state.record_play_session(
            "GBA",
            &rom,
            "Pokemon",
            90,
            Some("/mnt/sdcard/.system/cores/mgba_libretro.so".into()),
        );
        state.record_play_session("GBA", &rom, "Pokemon", 30, None);
        let meta = state.game_meta("GBA", &rom).expect("meta");
        assert_eq!(meta.play_seconds, 120);
        assert_eq!(meta.core.as_deref(), Some("mgba"));
    }

    #[test]
    fn wifi_screen_first_row_toggles_and_network_rows_connect() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::Wifi;
        state.wifi_intent = false;
        state.wifi.networks = vec![
            WifiNetwork {
                ssid: "Home".into(),
                signal: 80,
                secured: true,
                connected: true,
                frequency: Some(2412),
                flags: "[WPA2-PSK-CCMP]".into(),
            },
            WifiNetwork {
                ssid: "Guest".into(),
                signal: 50,
                secured: false,
                connected: false,
                frequency: Some(5180),
                flags: String::new(),
            },
        ];
        assert_eq!(state.wifi.sel, 0, "la selección arranca en el interruptor");

        // A, Izquierda y Derecha alternan el interruptor en la fila 0.
        for action in [Action::Confirm, Action::Left, Action::Right] {
            assert_eq!(
                state.handle(action, &catalog, now),
                Effect::Wifi(true),
                "{action:?} must toggle Wi-Fi on"
            );
        }

        // Abajo se mueve a la primera red; A conecta (no alterna el radio).
        assert_eq!(state.handle(Action::Down, &catalog, now), Effect::None);
        assert_eq!(state.wifi.sel, 1);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::WifiConnect
        );
        assert_eq!(state.handle(Action::Left, &catalog, now), Effect::None);

        // Abajo otra vez: segunda red; arriba vuelve y el wrap pasa por el
        // interruptor sin salir de la pantalla.
        assert_eq!(state.handle(Action::Down, &catalog, now), Effect::None);
        assert_eq!(state.wifi.sel, 2);
        assert_eq!(state.handle(Action::Down, &catalog, now), Effect::None);
        assert_eq!(state.wifi.sel, 0);
    }

    #[test]
    fn bluetooth_screen_toggle_and_device_rows_follow_wifi_semantics() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::Bluetooth;
        state.bt_intent = false;
        state.bluetooth.devices = vec![
            BtDevice {
                address: "AA:BB:CC:DD:EE:01".into(),
                name: "DualSense".into(),
                kind: BtDeviceKind::Gamepad,
                paired: true,
                connected: true,
                trusted: true,
                rssi: -40,
            },
            BtDevice {
                address: "AA:BB:CC:DD:EE:02".into(),
                name: "WH-1000XM5".into(),
                kind: BtDeviceKind::Audio,
                paired: true,
                connected: false,
                trusted: true,
                rssi: -55,
            },
            BtDevice {
                address: "AA:BB:CC:DD:EE:03".into(),
                name: "K380".into(),
                kind: BtDeviceKind::Keyboard,
                paired: false,
                connected: false,
                trusted: false,
                rssi: -70,
            },
            BtDevice {
                // Mando HID por UHID sin bonding SMP: confiado y
                // conectado, pero nunca emparejado (caso 8BitDo 2C).
                address: "E4:17:D8:37:34:4E".into(),
                name: "8BitDo Ultimate 2C Wireless".into(),
                kind: BtDeviceKind::Gamepad,
                paired: false,
                connected: true,
                trusted: true,
                rssi: -52,
            },
        ];
        assert_eq!(
            state.bluetooth.sel, 0,
            "la selección arranca en el interruptor"
        );

        // Fila 0: A/←/→ alternan por intención; X escanea.
        for action in [Action::Confirm, Action::Left, Action::Right] {
            assert_eq!(
                state.handle(action, &catalog, now),
                Effect::Bluetooth(true),
                "{action:?} must toggle BT on"
            );
        }
        assert_eq!(
            state.handle(Action::X, &catalog, now),
            Effect::BluetoothScan
        );

        // Con BT encendido, Abajo baja a los dispositivos.
        state.bt_intent = true;
        assert_eq!(state.handle(Action::Down, &catalog, now), Effect::None);
        assert_eq!(state.bluetooth.sel, 1);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::BluetoothActivate,
            "A en conectado = desconectar (lo resuelve el Session)"
        );
        assert_eq!(state.handle(Action::Left, &catalog, now), Effect::None);
        assert_eq!(
            state.handle(Action::X, &catalog, now),
            Effect::BluetoothForget,
            "X en emparejado/conectado olvida"
        );

        // Descubierto sin emparejar: X no hace nada; el wrap vuelve al 0.
        assert_eq!(state.handle(Action::Down, &catalog, now), Effect::None);
        assert_eq!(state.handle(Action::Down, &catalog, now), Effect::None);
        assert_eq!(state.bluetooth.sel, 3);
        assert_eq!(state.handle(Action::X, &catalog, now), Effect::None);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::BluetoothActivate,
            "A en descubierto = emparejar+conectar"
        );
        // HID confiado sin emparejar (8BitDo 2C): X también olvida, con
        // la misma semántica que un emparejado.
        assert_eq!(state.handle(Action::Down, &catalog, now), Effect::None);
        assert_eq!(state.bluetooth.sel, 4);
        assert_eq!(
            state.handle(Action::X, &catalog, now),
            Effect::BluetoothForget,
            "X en confiado sin emparejar también olvida"
        );
        assert_eq!(state.handle(Action::Down, &catalog, now), Effect::None);
        assert_eq!(state.bluetooth.sel, 0);
    }

    #[test]
    fn bt_device_kind_classifies_by_icon_uuids_and_class() {
        assert_eq!(
            bt_device_kind("input-gaming", 0, &[]),
            BtDeviceKind::Gamepad
        );
        assert_eq!(
            bt_device_kind("input-keyboard", 0, &[]),
            BtDeviceKind::Keyboard
        );
        assert_eq!(
            bt_device_kind("audio-headphones", 0, &[]),
            BtDeviceKind::Audio
        );
        assert_eq!(
            bt_device_kind("", 0, &["00001812-0000-1000-8000-00805f9b34fb".into()]),
            BtDeviceKind::Gamepad,
            "HOGP 1812 completo"
        );
        assert_eq!(
            bt_device_kind("", 0, &["0x110b".into()]),
            BtDeviceKind::Audio,
            "A2DP sink corto"
        );
        assert_eq!(
            bt_device_kind("", 4 << 8, &[]),
            BtDeviceKind::Audio,
            "CoD major 4 = Audio/Video"
        );
        assert_eq!(bt_device_kind("", 0, &[]), BtDeviceKind::Unknown);
    }

    #[test]
    fn bt_devices_sort_connected_then_paired_then_rssi() {
        let dev = |name: &str, paired: bool, connected: bool, rssi: i16| BtDevice {
            address: name.into(),
            name: name.into(),
            paired,
            connected,
            rssi,
            ..Default::default()
        };
        let mut devices = vec![
            dev("weak-new", false, false, -90),
            dev("paired", true, false, -50),
            dev("strong-new", false, false, -60),
            dev("connected", true, true, -80),
        ];
        sort_bt_devices(&mut devices);
        let names: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["connected", "paired", "strong-new", "weak-new"]);
    }

    #[test]
    fn wifi_osk_tables_match_nextui_layouts() {
        let row_chars = |layout: WifiOskLayout, row: usize| -> Vec<char> {
            wifi_osk_layout(layout)[row]
                .iter()
                .filter_map(|key| match key {
                    WifiOskKey::Char(c) if *c != '\0' => Some(*c),
                    _ => None,
                })
                .collect()
        };
        let upper_symbols: Vec<char> = "~!@#$%^&*()_+".chars().collect();
        assert_eq!(
            row_chars(WifiOskLayout::Lower, 0),
            "`1234567890-=".chars().collect::<Vec<_>>()
        );
        assert_eq!(
            row_chars(WifiOskLayout::Lower, 1),
            "qwertyuiop[]\\".chars().collect::<Vec<_>>()
        );
        assert_eq!(
            row_chars(WifiOskLayout::Lower, 2),
            "asdfghjkl;'".chars().collect::<Vec<_>>()
        );
        assert_eq!(
            row_chars(WifiOskLayout::Lower, 3),
            "zxcvbnm,./".chars().collect::<Vec<_>>()
        );
        assert_eq!(row_chars(WifiOskLayout::Upper, 0), upper_symbols);
        assert_eq!(
            row_chars(WifiOskLayout::Upper, 1),
            "QWERTYUIOP{}|".chars().collect::<Vec<_>>()
        );
        assert_eq!(
            row_chars(WifiOskLayout::Upper, 2),
            "ASDFGHJKL:\"".chars().collect::<Vec<_>>()
        );
        assert_eq!(
            row_chars(WifiOskLayout::Upper, 3),
            "ZXCVBNM<>?".chars().collect::<Vec<_>>()
        );
        assert_eq!(row_chars(WifiOskLayout::Special, 0), upper_symbols);
        assert_eq!(
            row_chars(WifiOskLayout::Special, 1),
            "{}|\\<>?\";:[]\\".chars().collect::<Vec<_>>()
        );
        assert_eq!(
            row_chars(WifiOskLayout::Special, 2),
            "±§¶©®™€£¥¢¤".chars().collect::<Vec<_>>()
        );
        assert_eq!(
            row_chars(WifiOskLayout::Special, 3),
            "°•·†‡¬¦¡".chars().collect::<Vec<_>>()
        );
        // Fila 4 en los tres modos: SHIFT ×3, SPACE ×7, DONE ×4.
        for layout in [
            WifiOskLayout::Lower,
            WifiOskLayout::Upper,
            WifiOskLayout::Special,
        ] {
            let row = wifi_osk_layout(layout)[4];
            assert_eq!(row[0], WifiOskKey::Shift);
            assert_eq!(row[2], WifiOskKey::Shift);
            assert_eq!(row[3], WifiOskKey::Space);
            assert_eq!(row[9], WifiOskKey::Space);
            assert_eq!(row[10], WifiOskKey::Enter);
            assert_eq!(row[13], WifiOskKey::Enter);
        }
    }

    #[test]
    fn wifi_osk_navigation_wraps_and_compensates_last_row() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::WifiPassword;
        let pos = |state: &AppState| (state.wifi.osk_row, state.wifi.osk_col);

        // Wrap vertical: Arriba en la fila 0 cae en SHIFT (fila 4, col 0);
        // Abajo desde ahí vuelve a la fila 0 con compensación de centro.
        state.wifi.osk_row = 0;
        state.wifi.osk_col = 0;
        state.handle(Action::Up, &catalog, now);
        assert_eq!(pos(&state), (4, 0));
        state.handle(Action::Down, &catalog, now);
        assert_eq!(pos(&state), (0, 4));

        // Wrap horizontal: Izquierda en col 0 → última tecla ('=' col 12);
        // Derecha al final → col 0.
        state.wifi.osk_col = 0;
        state.handle(Action::Left, &catalog, now);
        assert_eq!(pos(&state), (0, 12));
        state.handle(Action::Right, &catalog, now);
        assert_eq!(pos(&state), (0, 0));

        // Entrar a la fila 4 desde la lógica 5 de la fila 3 ('n') cae en
        // SPACE (inicio de span col 3); salir desde ENTER (lógica 2)
        // hacia arriba aterriza en la lógica 6 de la fila 3 ('m', col 6).
        state.wifi.osk_row = 3;
        state.wifi.osk_col = 5;
        state.handle(Action::Down, &catalog, now);
        assert_eq!(pos(&state), (4, 3));
        state.wifi.osk_row = 4;
        state.wifi.osk_col = 10;
        state.handle(Action::Up, &catalog, now);
        assert_eq!(pos(&state), (3, 6));

        // Rescate tras ciclar de modo: la última columna lógica de Lower
        // (fila 3, '/') no existe en Special (8 teclas) → clamp a '¡'.
        state.wifi.layout = WifiOskLayout::Lower;
        state.wifi.osk_row = 3;
        state.wifi.osk_col = 9;
        state.handle(Action::Select, &catalog, now);
        assert_eq!(state.wifi.layout, WifiOskLayout::Upper);
        state.handle(Action::Select, &catalog, now);
        assert_eq!(state.wifi.layout, WifiOskLayout::Special);
        assert_eq!(pos(&state), (3, 7));
    }

    #[test]
    fn help_route_scrolls_with_dpad_and_backs_out() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::Help;
        assert_eq!(state.handle(Action::Down, &catalog, now), Effect::None);
        assert_eq!(state.help_scroll, 1);
        assert_eq!(state.handle(Action::Up, &catalog, now), Effect::None);
        assert_eq!(state.help_scroll, 0);
        assert_eq!(state.handle(Action::Up, &catalog, now), Effect::None);
        assert_eq!(state.help_scroll, 0, "el scroll no baja de cero");
        assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
    }

    #[test]
    fn x_and_start_never_duplicate_confirm_in_shell_routes() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());

        state.route = Route::Settings;
        assert_eq!(state.handle(Action::X, &catalog, now), Effect::None);
        assert_eq!(state.handle(Action::Start, &catalog, now), Effect::None);

        state.route = Route::Customize;
        state.customize_sel = 4;
        let timeout = state.screen_timeout;
        assert_eq!(state.handle(Action::X, &catalog, now), Effect::None);
        assert_eq!(state.handle(Action::Start, &catalog, now), Effect::None);
        assert_eq!(state.screen_timeout, timeout);
        assert!(matches!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::ScreenTimeout(_)
        ));

        state.route = Route::Wifi;
        assert_eq!(state.handle(Action::X, &catalog, now), Effect::WifiScan);
        assert_eq!(state.handle(Action::Start, &catalog, now), Effect::None);

        state.route = Route::WifiPassword;
        // Atajos físicos estilo NextUI: X confirma/envía, B borra,
        // Y/Menu cancelan a la lista, Select cicla el modo, A activa la celda.
        assert_eq!(
            state.handle(Action::X, &catalog, now),
            Effect::WifiOskSubmit
        );
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::WifiOskConfirm
        );
        assert_eq!(
            state.handle(Action::Back, &catalog, now),
            Effect::WifiOskBackspace
        );
        assert_eq!(state.handle(Action::Menu, &catalog, now), Effect::Back);
        state.route = Route::WifiPassword;
        assert_eq!(state.handle(Action::Y, &catalog, now), Effect::Back);
        state.route = Route::WifiPassword;
        assert_eq!(state.wifi.layout, WifiOskLayout::Lower);
        assert_eq!(state.handle(Action::Select, &catalog, now), Effect::None);
        assert_eq!(state.wifi.layout, WifiOskLayout::Upper);
        assert_eq!(state.handle(Action::Start, &catalog, now), Effect::None);

        state.route = Route::WifiInfo;
        assert_eq!(state.handle(Action::X, &catalog, now), Effect::WifiForget);
        assert_eq!(state.handle(Action::Start, &catalog, now), Effect::None);
    }
}
