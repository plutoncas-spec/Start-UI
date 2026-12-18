use std::path::PathBuf;
#[cfg(feature = "desktop")]
use std::process::ExitStatus;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use start_platform::{netlink, wpa_ctrl};

use start_core::state::RecentGame;
use start_core::{
    countdown_for, countdown_seconds, hold_reached, in_resume_guard, is_short_power_release,
    move_selection, timezone_by_name, timezone_by_offset, utc_minutes, Action, AppState,
    BatteryPercentage, Button, Catalog, ClockAdjustment, ClockSettings, ClockVisibility, Config,
    Effect, Navigation, OsdKind, PowerChoice, Repeat, ResolvedPaths, Route, ScreenTimeout,
    UserSettings, WifiRadioState, BRIGHTNESS_MAX, COLOR_TEMPERATURE_MAX, CONTRAST_MAX,
    DEFAULT_BRIGHTNESS, SATURATION_MAX, START_HOLD, VOLUME_MAX,
};
use start_gfx::{Framebuffer, Rect, TextRenderer, TextStyle};
use start_launcher::{resolve, LaunchPlan, RomTreeSignature, ScanOptions};
use start_platform::Hal;
use start_plugins::{AboutModule, ModuleCtx, Registry, SettingsModule};
use start_ui::backdrop::list_general_backgrounds;
use start_ui::{Backdrops, CoverCache, Layout, ListLayout, POWER_ITEMS};

/// A launch ready to be dispatched by the backend.
/// The desktop backend spawns external plans itself; the device backend runs
/// the native `start-player` plan in-process and never writes a handoff file.
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub struct LaunchRequest {
    pub plan: LaunchPlan,
    pub env: Vec<(String, String)>,
    pub log: Option<PathBuf>,
    pub game: String,
    /// ROM folder tag (GBA, GBC, GB, NES, SNES, PS, SG).
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub system: String,
    /// Ruta del ROM lanzado (para acumular tiempo y core al volver).
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub rom_path: PathBuf,
    /// Nombre corto del core resuelto.
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub core_name: String,
}

/// Fila con foco candidata a marquee: clave de estado, texto, estilo y ancho útil.
type MarqueeCandidate<'a> = ((Route, usize, usize), &'a str, TextStyle, i32);

/// What the input/state machine asks the backend to do.
pub enum Outcome {
    None,
    Quit,
    Suspend,
    Reset,
    PowerOff,
    Launch(Box<LaunchRequest>),
}

/// Contexto de un lanzamiento activo para registrar tiempo jugado y core al volver.
#[derive(Debug, Clone)]
pub struct ActiveLaunch {
    pub system_tag: String,
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub rom_path: PathBuf,
    pub game_name: String,
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub core_name: String,
    pub started_at: Instant,
}

/// Paso de persistencia que queda pendiente tras volver de un juego en
/// device: se ejecuta en orden solo DESPUÉS de presentar el primer frame
/// del launcher, para que los `sync_all` de la escritura atómica no
/// alarguen la pantalla congelada al salir del juego (Save & Quit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchReturnPersistStep {
    SaveRecent,
    SaveSettings,
}

/// Persistencias de disco diferidas del retorno desde `start-player`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingLaunchReturnPersist {
    recent: bool,
    settings: bool,
}

impl PendingLaunchReturnPersist {
    /// Pasos en el orden obligatorio: primero recientes, luego ajustes,
    /// igual que hacía el retorno anterior (`finish` + `resync`).
    fn steps(&self) -> Vec<LaunchReturnPersistStep> {
        let mut steps = Vec::new();
        if self.recent {
            steps.push(LaunchReturnPersistStep::SaveRecent);
        }
        if self.settings {
            steps.push(LaunchReturnPersistStep::SaveSettings);
        }
        steps
    }
}

/// Micro-rebote elástico de portada/tarjetas al cambiar de pestaña
/// (`L1`/`R1`) o de juego en la lista (`Up`/`Down`).
///
/// Avance de fase de un frame (60 FPS) al disparar el micro-rebote: el
/// primer fotograma presentado tras la pulsación ya muestra movimiento
/// (≈3 px) en vez de salir en 0 y perder un frame sin desplazamiento.
const TAB_FRAME_STEP: Duration = Duration::from_micros(16_667);

/// Estado mínimo, sin búferes de captura: portada y tarjetas se dibujan
/// desplazadas `(dx, dy)` px respecto a su sitio y vuelven a él en 120 ms
/// (`0 → ±4 px → 0`). Fondo, textos/título, cabecera y medallones se
/// dibujan siempre en su sitio (`dx = dy = 0`). Al terminar, el estado se
/// suelta y el bucle vuelve al reposo sin coste.
struct TabEntrance {
    started_at: Instant,
    /// Amplitud horizontal con signo (`+6` tras R1, `-6` tras L1, 0 si el
    /// disparo fue vertical).
    amp_dx: i32,
    /// Amplitud vertical (`+6` tras Up/Down en lista de juegos, 0 si el
    /// disparo fue de pestaña).
    amp_dy: i32,
    /// Últimos valores presentados; `tick` solo marca `dirty` cuando cambian.
    last_dx: i32,
    last_dy: i32,
}

impl TabEntrance {
    fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.started_at)
    }

    fn is_finished(&self, now: Instant) -> bool {
        self.elapsed(now) >= start_ui::TAB_NUDGE_DURATION
    }

    fn dx_at(&self, now: Instant) -> i32 {
        start_ui::nudge_offset(self.elapsed(now), self.amp_dx)
    }

    fn dy_at(&self, now: Instant) -> i32 {
        start_ui::nudge_offset(self.elapsed(now), self.amp_dy)
    }
}

/// Signo del rebote vertical al cambiar de juego: `+4` al avanzar en la
/// lista (Down o página adelante, incluido el wrap último→primero) y
/// `−4` al retroceder (Up o página atrás, incluido primero→último). Se
/// elige el sentido circular más corto; sin datos útiles, hacia abajo.
fn nudge_amp_dy(prev: (usize, usize), curr: (usize, usize)) -> i32 {
    let amp = start_ui::TAB_NUDGE_AMPLITUDE_PX;
    let (prev_idx, prev_total) = prev;
    let (curr_idx, curr_total) = curr;
    if curr_idx == prev_idx || curr_total == 0 || prev_total == 0 {
        return amp;
    }
    let total = curr_total.max(prev_total);
    let forward = (curr_idx + total - prev_idx) % total;
    let backward = (prev_idx + total - curr_idx) % total;
    if forward <= backward {
        amp
    } else {
        -amp
    }
}

/// Ancla de arranque para aprender la deriva de rtc1: par guardado en el
/// apagado anterior (`last_known_utc`/`last_rtc1_utc`), lectura rtc1 de este
/// arranque y el instante monotónico del arranque. Al llegar el primer SNTP
/// fresco se compara el avance rtc1 bruto con el avance real y se actualiza
/// `UserSettings::rtc1_drift_ppm` con EMA; después se descarta.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BootClockAnchor {
    instant: Instant,
    rtc1_utc: Option<u64>,
    last_known_utc: Option<i64>,
    last_rtc1_utc: Option<i64>,
}

/// Backend-independent state and rendering.
pub struct Session {
    pub config: Config,
    pub paths: ResolvedPaths,
    pub catalog: Catalog,
    pub text: TextRenderer,
    pub fb: Framebuffer,
    pub layout: Layout,
    pub backdrops: Backdrops,
    pub cover_cache: CoverCache,
    /// Última selección buscada en `.media`; evita `read_dir` en cada frame.
    cover_lookup_key: Option<(Route, usize, usize, usize)>,
    /// Opciones del escaneo inicial, reutilizadas en los rescans en caliente
    /// cuando cambia el árbol `Roms/` (ROMs añadidas/borradas sin reiniciar).
    scan_options: ScanOptions,
    /// Firma `mtime` (raíz + carpetas de sistema) contra la que se compara
    /// el árbol `Roms/`; solo `fs::metadata` por comprobación.
    roms_signature: RomTreeSignature,
    /// Próxima comprobación periódica del árbol (cada 1,5 s en primer plano).
    next_rom_check: Option<Instant>,
    /// Ruta en la que se hizo la última comprobación: cambiar de ruta
    /// (entrar en una pestaña de biblioteca) fuerza una inmediata.
    rom_check_route: Option<Route>,
    /// Última pantalla/contexto ya volcado a `navigation.toml`.
    last_saved_navigation: Navigation,
    /// Desde cuándo `navigation()` difiere de lo guardado (debounce 500 ms
    /// para no escribir en cada desplazamiento de selección).
    navigation_change_since: Option<Instant>,
    /// Cadencia explícita del marquee (30 FPS) cuando el texto no cabe.
    next_marquee_paint: Option<Instant>,
    /// Micro-rebote de portada/tarjetas en curso; `None` en reposo (sin
    /// búferes ni repintados: coste cero hasta el próximo cambio de
    /// pestaña o de selección en una lista de juegos).
    tab_entrance: Option<TabEntrance>,
    /// Última selección de juego conocida (detector del rebote vertical).
    nudge_selection_key: Option<(String, PathBuf)>,
    /// Índice (índice, total) de esa selección: decide el signo del rebote
    /// vertical (abajo +6, arriba −6, con wrap en los extremos).
    nudge_selection_index: Option<(usize, usize)>,
    /// Índice (índice, total) del sistema seleccionado conocido, para el
    /// rebote vertical de la fila en `Systems`.
    nudge_systems_index: Option<(usize, usize)>,
    pub state: AppState,
    pub modules: Registry,
    pub hal: Box<dyn Hal>,
    pub backend: &'static str,
    pub launch_mode: String,
    pub font_name: String,
    pub repeat: Repeat,
    pub input: Vec<(Button, bool)>,
    pub settings: UserSettings,
    pub select_held: bool,
    /// Contexto del juego lanzado para persistir tiempo/core al volver.
    pub active_launch: Option<ActiveLaunch>,
    /// Persistencias de disco diferidas hasta tras el primer frame al
    /// volver de un juego en device; `None` = nada pendiente.
    pending_launch_return_persist: Option<PendingLaunchReturnPersist>,
    /// Power hold-to-open state. A short release now suspends; the 1.5 s hold
    /// opens the modal and its release is ignored.
    pub power_pressed_at: Option<Instant>,
    /// Long-press de `Start` (600 ms): alterna el panel contextual de
    /// la tarjeta de estadísticas en las vistas de juegos.
    pub start_pressed_at: Option<Instant>,
    pub power_modal_triggered: bool,
    /// Deadline of the five-second countdown while `Power Off` is focused.
    pub power_countdown: Option<Instant>,
    /// Momento en que el hardware volvió de `mem`. Durante ~1 s se descartan
    /// los eventos de `Power` pendientes para que el soltar que despertó la
    /// consola no abra el modal ni vuelva a suspender.
    pub resume_tick: Option<Instant>,
    /// Alarma RTC programada al entrar en Sleep (epoch), si Auto Power Off > 0.
    pub suspend_alarm: Option<i64>,
    /// El despertar actual fue por vencimiento del Auto Power Off.
    pub auto_power_off_due: bool,
    /// True while suspended (kernel suspend on device, visual simulation on
    /// desktop). Only a fresh Power press wakes the UI.
    pub suspended: bool,
    pub power_down_at_suspend: bool,
    /// Any button press restarts the `Screen Timeout` inactivity timer.
    pub(crate) last_input_at: Instant,
    /// M is a modifier: a short press opens Menu, M+D-pad adjusts OSD levels.
    pub menu_held: bool,
    pub menu_combo_used: bool,
    /// Only an M press registered *inside Start-UI* arms Menu on release. It
    /// prevents a stale release after returning from a game (e.g. `M + Y`
    /// exit) from opening the menu.
    pub menu_armed_in_ui: bool,
    next_status: Instant,
    wifi_retry_at: Option<Instant>,
    wifi_retries: u8,
    wifi_job: Option<WifiJob>,
    bt_job: Option<BtJob>,
    /// The saved intent is reconciled once on the first tick, in the worker.
    wifi_startup_pending: bool,
    /// Último epoch SNTP ya consumido (0 = ninguno); distinto cada vez que
    /// el worker publica uno nuevo, también hacia atrás.
    synced_consumed: i64,
    /// Flanco anterior del enlace Wi-Fi para disparar SNTP al conectar.
    wifi_was_on: bool,
    /// Flanco anterior a `Configured` (IP+ruta+DNS): el SNTP solo puede
    /// funcionar ahí, no en el mero encendido de la radio.
    wifi_was_configured: bool,
    /// Instante de la última sincronización SNTP válida consumida en esta
    /// sesión; `None` = aún sin sincronizar (reintentos activos).
    network_synced_at: Option<Instant>,
    /// Próximo reintento SNTP programado (backoff progresivo).
    sntp_retry_at: Option<Instant>,
    /// Escalón actual del backoff SNTP (0=30 s … 3=5 min).
    sntp_backoff_step: u32,
    /// La hora actual viene de una restauración `wiped()` al arrancar:
    /// es aproximada hasta la primera corrección de red válida.
    clock_uncertain: bool,
    /// Último guardado periódico de `last_known_utc` (memoria estilo
    /// Slot: cada 10 min si el instante es creíble).
    last_known_saved_at: Option<Instant>,
    /// Ancla del arranque en curso para calibrar `rtc1_drift_ppm` con el
    /// primer SNTP fresco; `None` tras consumirla o sin par guardado.
    boot_clock_anchor: Option<BootClockAnchor>,
    /// Canal hacia el hilo escritor de persistencia (navegación/ajustes).
    /// `None` en escritorio o si no se pudo crear; el hilo UI hace el
    /// guardado directo como fallback.
    persist_tx: Option<mpsc::SyncSender<PersistJob>>,
}

enum WifiJob {
    Scan(mpsc::Receiver<WifiJobMsg>),
    Connect(mpsc::Receiver<WifiJobMsg>),
    Toggle(mpsc::Receiver<WifiJobMsg>),
    Forget(mpsc::Receiver<WifiJobMsg>),
    Info(mpsc::Receiver<WifiJobMsg>),
}

// Every variant is a completion message from a worker; the uniform `Done`
// suffix documents that the receiver only ever sees finished jobs.
#[allow(clippy::enum_variant_names)]
enum WifiJobMsg {
    ScanDone {
        networks: Vec<start_core::WifiNetwork>,
        /// Empty on success; on failure the stage-tagged error
        /// (`ensure_supplicant`/`open`/`attach`/`scan`/`event`/
        /// `scan_results: …`), shown instead of "No networks found".
        message: String,
    },
    ConnectDone {
        ok: bool,
        ssid: String,
        message: String,
    },
    ToggleDone {
        on: bool,
        ok: bool,
        message: String,
    },
    ForgetDone {
        ssid: String,
        ok: bool,
        message: String,
    },
    InfoDone {
        info: start_core::state::WifiInfo,
    },
}

#[cfg_attr(not(feature = "device"), allow(dead_code))]
enum BtJob {
    Scan(mpsc::Receiver<BtJobMsg>),
    Work(mpsc::Receiver<BtJobMsg>),
    /// Refresco ligero de contadores de cabecera: no toca la lista mostrada.
    Refresh(mpsc::Receiver<BtJobMsg>),
}

enum BtJobMsg {
    Done {
        devices: Vec<start_core::BtDevice>,
        ok: bool,
        message: String,
    },
}

/// Trabajo de persistencia encolado al hilo escritor en segundo plano.
/// Usa `atomic_write_data` (sync_data) para navegación y ajustes frecuentes;
/// `save_before_power` vacía la cola y hace el volcado garantizado con sync_all.
/// La variante `Flush` sincroniza los trabajos pendientes sin cerrar el canal,
/// dejando el hilo escritor vivo para guardados posteriores.
enum PersistJob {
    Navigation {
        nav: Navigation,
        userdata: PathBuf,
    },
    Settings {
        settings: UserSettings,
        userdata: PathBuf,
    },
    /// Espera a que el hilo escritor procese todos los trabajos encolados
    /// y responde al canal de confirmación `tx` cuando ha terminado.
    Flush(std::sync::mpsc::SyncSender<()>),
}

/// Exponential backoff for automatic reconciliation, capped at 30 s.
fn wifi_backoff(retries: u8) -> Duration {
    Duration::from_secs((1u64 << retries.min(5)).min(30))
}

const WIFI_MAX_RETRIES: u8 = 8;

/// Module that owns the full-screen body of a route, if any.
fn plugin_id(route: Route) -> Option<&'static str> {
    match route {
        Route::Settings => Some("settings"),
        Route::About => Some("about"),
        Route::Systems
        | Route::Games
        | Route::AllGames
        | Route::Favorites
        | Route::RecentGames
        | Route::Customize
        | Route::Wifi
        | Route::WifiPassword
        | Route::WifiInfo
        | Route::Clock
        | Route::Bluetooth
        | Route::Help
        | Route::Splash
        | Route::Menu => None,
    }
}

/// 2020-01-01T00:00:00Z: anything before this is a clock that never got set.
pub(crate) const CLOCK_FLOOR: i64 = 1_577_836_800;
/// How far behind the last known time a clock may be and still be believed.
const BEHIND_SLACK: i64 = 120;

/// Slot's `wiped()`: the kernel clock came up without a believable time —
/// never set at all, or behind the last time we were sure of.
pub(crate) fn clock_wiped(secs: i64, known: i64) -> bool {
    secs < CLOCK_FLOOR || secs.saturating_add(BEHIND_SLACK) < known
}

/// Slot's `believable()`: worth writing down as the last known time.
pub(crate) fn clock_believable(secs: i64, last: Option<i64>) -> bool {
    secs >= CLOCK_FLOOR && last.is_none_or(|m| secs.saturating_add(BEHIND_SLACK) >= m)
}

/// Lee el testigo rtc1 en este instante y lo empareja con el
/// `last_known_utc` que se acaba de guardar: al arrancar, el avance de
/// rtc1 entre ambas lecturas recupera el tiempo apagado que el PCF8563
/// (rtc0) no contó. Solo debe llamarse justo tras asignar `last_known_utc`.
fn capture_rtc1_witness(settings: &mut UserSettings) {
    settings.last_rtc1_utc = start_platform::read_rtc1_utc().map(|v| v as i64);
}

/// Realinea el par guardado tras restaurar en el arranque: `apply_epoch_exact`
/// ya escribió el instante restaurado en ambos RTC de hardware, pero el par
/// en `settings` seguía siendo el del apagado anterior (desalineado en el
/// siguiente arranque). Fija `last_known_utc = target` y recaptura el
/// testigo rtc1 de hardware en este instante.
fn realign_witness_after_boot_restore(settings: &mut UserSettings, target: i64) {
    settings.last_known_utc = Some(target);
    capture_rtc1_witness(settings);
}

/// Instante UTC a restaurar al arrancar, si procede (estilo Slot).
///
/// Dos vías, en este orden:
/// 1. Reloj *borrado* (`clock_wiped`): se restaura el último instante
///    conocido tal cual.
/// 2. Tiempo apagado recuperado vía testigo rtc1: el PCF8563 (rtc0) se
///    congela al apagar, así que la deriva se acumula apagado a apagado y
///    ninguna comparación contra `last_known` la detecta (al arrancar,
///    `now` siempre va por delante de lo guardado). Si rtc1 avanzó más
///    que el reloj cargado, candidata = last + (rtc1_now − rtc1_al_guardar)
///    estima el instante real; se restaura solo si supera a `now` más
///    `BEHIND_SLACK` y es un epoch razonable. El valor devuelto es el
///    epoch exacto, sin truncar al minuto.
#[cfg(test)]
pub(crate) fn compute_restored_utc(
    now_utc: i64,
    last_known_utc: Option<i64>,
    rtc1_utc: Option<u64>,
    last_rtc1_utc: Option<i64>,
) -> Option<u64> {
    compute_restored_utc_with_drift(now_utc, last_known_utc, rtc1_utc, last_rtc1_utc, None)
}

/// Deriva máxima creíble del testigo rtc1 (ppm rápido): en dispositivo se
/// miden ≈12 500–26 000 ppm en apagados largos; por encima sería sospechoso.
pub(crate) const RTC1_DRIFT_MAX_PPM: i64 = 50_000;

/// Deriva por defecto del sunxi-rtc (H700) cuando aún no se ha aprendido
/// ninguna (consola que nunca sincronizó por red): ~1,5 %, promedio de lo
/// medido en dispositivo (1,2–2,6 % en apagados largos). El aprendizaje EMA
/// por SNTP la sustituye en cuanto hay una sincronización real.
pub(crate) const DEFAULT_H700_RTC1_DRIFT_PPM: i64 = 15_000;

/// Slack reducido cuando hay testigo rtc1 guardado válido: los reinicios
/// cortos (30 s) deben restaurar también sin Wi-Fi, sin acumular lag.
const BEHIND_SLACK_WITH_WITNESS: i64 = 10;

/// Como [`compute_restored_utc`], pero corrigiendo el avance de rtc1 con la
/// deriva aprendida (`drift_ppm`, acotada a `0..=RTC1_DRIFT_MAX_PPM`):
/// `candidate = last + delta_rtc1·(1 − ppm/10⁶)`. Sin deriva aprendida se
/// aplica [`DEFAULT_H700_RTC1_DRIFT_PPM`] (calibración offline H700).
pub(crate) fn compute_restored_utc_with_drift(
    now_utc: i64,
    last_known_utc: Option<i64>,
    rtc1_utc: Option<u64>,
    last_rtc1_utc: Option<i64>,
    drift_ppm: Option<i64>,
) -> Option<u64> {
    let last = last_known_utc?;
    if clock_wiped(now_utc, last) {
        return Some(last as u64);
    }
    if let (Some(rtc1_now), Some(rtc1_saved)) = (rtc1_utc, last_rtc1_utc) {
        let rtc1_now = rtc1_now as i64;
        if rtc1_now >= rtc1_saved {
            let ppm = drift_ppm
                .unwrap_or(DEFAULT_H700_RTC1_DRIFT_PPM)
                .clamp(0, RTC1_DRIFT_MAX_PPM);
            let delta = rtc1_now.saturating_sub(rtc1_saved);
            let corrected = delta
                .saturating_mul(1_000_000i64.saturating_sub(ppm))
                .saturating_div(1_000_000);
            let candidate = last.saturating_add(corrected);
            // Con testigo válido basta superar el reloj cargado por el
            // slack reducido: reinicios cortos sin red no acumulan lag.
            let slack = BEHIND_SLACK_WITH_WITNESS;
            if candidate >= CLOCK_FLOOR && candidate > now_utc.saturating_add(slack) {
                return Some(candidate as u64);
            }
        }
    }
    None
}

/// Deriva observada (ppm) de un ciclo apagado completo: compara el avance
/// bruto de rtc1 entre el par guardado al apagar y este arranque con el
/// avance real `(true_boot − last_known)`. Exige ≥3600 s de avance rtc1 para
/// que el truncamiento a minuto de `last_known` no domine la medida.
pub(crate) fn observed_rtc1_drift_ppm(
    last_known_utc: i64,
    rtc1_boot_utc: u64,
    last_rtc1_utc: i64,
    true_boot_epoch: i64,
) -> Option<i64> {
    let delta_rtc1 = (rtc1_boot_utc as i64).saturating_sub(last_rtc1_utc);
    if delta_rtc1 < 3600 {
        return None;
    }
    let true_elapsed = true_boot_epoch.saturating_sub(last_known_utc);
    if true_elapsed <= 0 {
        return None;
    }
    Some(
        delta_rtc1
            .saturating_sub(true_elapsed)
            .saturating_mul(1_000_000)
            .saturating_div(delta_rtc1),
    )
}

/// EMA entera de la deriva: `ppm += (obs − ppm)/2` con ambos valores
/// acotados a `0..=RTC1_DRIFT_MAX_PPM`; sin memoria, la observación manda.
pub(crate) fn rtc1_drift_ema_update(old_ppm: Option<i64>, observed_ppm: i64) -> i64 {
    let observed = observed_ppm.clamp(0, RTC1_DRIFT_MAX_PPM);
    match old_ppm {
        None => observed,
        Some(old) => {
            let old = old.clamp(0, RTC1_DRIFT_MAX_PPM);
            old.saturating_add(observed.saturating_sub(old).saturating_div(2))
        }
    }
}

/// Backoff de reintento SNTP mientras la red está configurada y aún no hay
/// sincronización válida en la sesión: 30 s → 60 s → 2 min → 5 min (tope).
fn sntp_backoff(step: u32) -> Duration {
    match step.min(3) {
        0 => Duration::from_secs(30),
        1 => Duration::from_secs(60),
        2 => Duration::from_secs(120),
        _ => Duration::from_secs(300),
    }
}

impl Session {
    pub fn new(
        config: Config,
        paths: ResolvedPaths,
        catalog: Catalog,
        text: TextRenderer,
        mut hal: Box<dyn Hal>,
        backend: &'static str,
    ) -> Self {
        // Primer arranque en una SD vacía: estructura base idempotente
        // (Roms/<tag>, Bios, Saves, States). Sin raíz montada es no-op.
        if let Err(error) = start_core::ensure_base_folders(&paths.sdcard) {
            log::warn!("cannot create base SD folders: {error}");
        }
        // Restore our own settings when present, otherwise migrate the H700
        // values once. With neither file, leave the hardware exactly as booted.
        let mut state = AppState::new(hal.snapshot());
        let restored = UserSettings::load(&paths.userdata)
            .or_else(|| UserSettings::from_nextui(&paths.userdata));
        let mut clock_restored_uncertain = false;
        let mut boot_clock_anchor: Option<BootClockAnchor> = None;
        let settings = if let Some(mut settings) = restored {
            if let Err(error) = hal.set_timezone(*settings.timezone()) {
                log::warn!("cannot restore timezone: {error}");
            }
            if let Err(error) = hal.set_brightness(settings.brightness) {
                log::warn!("cannot restore brightness: {error}");
            }
            if let Err(error) = hal.set_volume(settings.volume) {
                log::warn!("cannot restore volume: {error}");
            }
            // Wi-Fi is reconciled by the worker on the first tick: rfkill,
            // wlan0 and wpa_supplicant can take seconds and must never delay
            // the first frame or the boot handoff.
            if let Err(error) = hal.set_bluetooth(settings.bluetooth) {
                log::warn!("cannot restore Bluetooth: {error}");
            }
            // Hora de red primero: el HAL recuerda la intención, así la
            // restauración automática de abajo no apaga el supervisor NTP
            // (ningún `set-ntp false` con network_time activo).
            if settings.network_time {
                if let Err(error) = hal.set_network_time(true) {
                    log::warn!("cannot start network time at boot: {error}");
                }
            }
            // El PCF8563 (rtc0) se congela al apagar: al encender
            // puede mostrar la hora del apagado. El testigo sunxi-rtc
            // (rtc1) sigue contando apagado y permite recuperar el
            // tiempo exacto transcurrido, incluso sin Wi-Fi.
            {
                let now_utc = utc_minutes(
                    state.status.year,
                    state.status.month,
                    state.status.day,
                    state.status.hour,
                    state.status.minute,
                    state.status.tz_offset,
                ) * 60;
                let rtc1_utc = start_platform::read_rtc1_utc();
                // Ancla para calibrar la deriva de rtc1 con el primer SNTP
                // fresco de esta sesión (ver `refresh_status`).
                boot_clock_anchor = Some(BootClockAnchor {
                    instant: Instant::now(),
                    rtc1_utc,
                    last_known_utc: settings.last_known_utc,
                    last_rtc1_utc: settings.last_rtc1_utc,
                });
                // Telemetría de deriva en cada arranque: deltas del testigo
                // y del último instante conocido frente al reloj cargado.
                let rtc1_delta = rtc1_utc.map(|rtc1| rtc1 as i64 - now_utc);
                let last_delta = settings.last_known_utc.map(|last| last - now_utc);
                log::info!(
                    "boot clock sources: now={now_utc}, rtc1_delta={rtc1_delta:?}, last_known_delta={last_delta:?}"
                );
                if let Some(target) = compute_restored_utc_with_drift(
                    now_utc,
                    settings.last_known_utc,
                    rtc1_utc,
                    settings.last_rtc1_utc,
                    settings.rtc1_drift_ppm,
                ) {
                    match start_platform::apply_epoch_exact(target as i64) {
                        Ok(()) => {
                            clock_restored_uncertain = true;
                            let previous_last = settings.last_known_utc;
                            // Realinear el par al instante restaurado (el hw
                            // rtc1 ya vale target) y persistirlo ya: sin
                            // esto el siguiente arranque delta contra un
                            // testigo desalineado y no restaura.
                            realign_witness_after_boot_restore(&mut settings, target as i64);
                            if let Err(error) = settings.save(&paths.userdata) {
                                log::warn!("cannot persist realigned boot clock: {error}");
                            }
                            log::info!(
                                "boot clock restored (wiped) to exact {target} (now={now_utc}, rtc1={rtc1_utc:?}, last_known={previous_last:?}), marked uncertain"
                            );
                        }
                        Err(error) => {
                            log::warn!("cannot restore boot time: {error}");
                        }
                    }
                }
            }
            state.status = hal.snapshot();
            state.status.color_temperature = settings.color_temperature;
            settings
        } else {
            // Instalación nueva sin ajustes: brillo inicial equilibrado
            // (nivel 5), aplicado al hardware antes del primer fotograma
            // en vez de heredar el nivel alto del bootloader.
            if let Err(error) = hal.set_brightness(DEFAULT_BRIGHTNESS) {
                log::warn!("cannot apply default brightness: {error}");
            }
            UserSettings {
                wifi: state.status.wifi.unwrap_or(false),
                bluetooth: state.status.bluetooth.unwrap_or(false),
                brightness: DEFAULT_BRIGHTNESS,
                volume: state.status.volume,
                color_temperature: state.status.color_temperature,
                tz_offset: state.status.tz_offset,
                timezone: Some(state.status.timezone.to_string()),
                battery_percentage: BatteryPercentage::Hidden,
                clock: ClockVisibility::Shown,
                screen_timeout: ScreenTimeout::OneMin,
                wallpaper: None,
                boot_splash: true,
                game_led: true,
                pinned_screen: None,
                auto_power_off_mins: 0,
                saturation: 0,
                contrast: 0,
                clock_24h: true,
                network_time: false,
                clock_set: false,
                last_known_utc: None,
                last_rtc1_utc: None,
                rtc1_drift_ppm: None,
            }
        };
        // En la interfaz el LED de estado va siempre encendido (la
        // preferencia `game_led` solo gobierna dentro de las partidas).
        if let Err(error) = hal.set_work_led(true) {
            log::warn!("cannot restore work LED at boot: {error}");
        }
        // The switch follows the persisted intent, not the lagging probe.
        state.wifi_intent = settings.wifi;
        state.bt_intent = settings.bluetooth;
        state.saturation = settings.saturation;
        state.contrast = settings.contrast;
        state.clock_24h = settings.clock_24h;
        state.network_time = settings.network_time;
        state.status.clock_24h = settings.clock_24h;
        state.demo = catalog.demo;
        let (recent_games, game_stats) = AppState::load_recent(&paths.userdata);
        state.recent_games = recent_games;
        state.game_stats = game_stats;
        // Favoritos persistentes junto a `recent_games.toml`.
        state.favorite_games = AppState::load_favorites(&paths.userdata);
        if let Some(nav) = Navigation::load(&paths.userdata) {
            log::info!(
                "restoring navigation: {:?} system={} game={}",
                nav.route,
                nav.system_sel,
                nav.game_sel
            );
            state.restore(nav, &catalog);
        }
        // La pantalla fijada (`Pin`) se restaura desde `settings.toml`,
        // validada contra las listas ya cargadas en este arranque.
        state.pinned_route = settings.pinned_screen.filter(|route| match route {
            Route::Favorites => !state.favorite_games.is_empty(),
            Route::RecentGames => !state.recent_games.is_empty(),
            Route::Systems | Route::Games | Route::AllGames => true,
            _ => false,
        });
        state.apply_customize_settings(
            settings.battery_percentage,
            settings.clock,
            settings.screen_timeout,
            settings.auto_power_off_mins,
            settings.boot_splash,
            settings.game_led,
        );
        // Fondos extra disponibles (sin `bg.png`: es el Default embebido,
        // slot 0 de la lista unificada): `<sdcard>/Wallpapers` o, en
        // escritorio si no hay, `<sdcard>/assets/images/bg`.
        let wallpaper_names = list_general_backgrounds(&paths.sdcard)
            .iter()
            .filter_map(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name.to_string())
            })
            .collect::<Vec<_>>();
        state.set_available_wallpapers(wallpaper_names);
        // Restaurar la elección persistida, re-validando que el archivo sigue
        // existiendo en disco (si no, `set_available_wallpapers` la limpia).
        state.wallpaper = settings.wallpaper.clone();
        state.set_available_wallpapers(state.available_wallpapers.clone());
        let fb = Framebuffer::new(config.ui.width, config.ui.height);
        let layout = Layout::new(fb.width(), fb.height());
        let backdrops = Backdrops::load_with_choice(
            &paths.sdcard,
            state.wallpaper.as_deref(),
            fb.width(),
            fb.height(),
        );
        // Caché persistente de portadas procesadas: en dispositivo vive en
        // la microSD bajo `.system/res/cover_cache/` (sobrevive reinicios,
        // nunca en `/tmp`); en escritorio/tests, bajo los datos de la app.
        let cover_cache_dir = if backend.starts_with("device") {
            paths.sdcard.join(".system/res/cover_cache")
        } else {
            paths.userdata.join("cover_cache")
        };
        let mut cover_cache = CoverCache::none().with_disk_cache_dir(cover_cache_dir);
        // Portada inicial síncrona (como el fondo): si la ruta restaurada
        // es de juegos, se resuelve aquí en RAM y el frame 0 ya la lleva,
        // sin depender del trabajador ni de `has_pending()`.
        if matches!(
            state.route,
            Route::Games | Route::AllGames | Route::Favorites | Route::RecentGames
        ) {
            let prime_rom = match state.route {
                Route::Games => catalog
                    .games(state.system_sel)
                    .get(state.game_sel)
                    .map(|game| game.path.clone()),
                Route::AllGames => catalog
                    .all_game(state.allgame_sel)
                    .map(|(_, game)| game.path.clone()),
                Route::Favorites => state
                    .favorite_games
                    .get(state.favorite_sel)
                    .map(|game| game.rom_path.clone()),
                Route::RecentGames => state
                    .recent_games
                    .get(state.recent_sel)
                    .map(|game| game.rom_path.clone()),
                _ => None,
            };
            cover_cache.prime_sync(prime_rom.as_deref());
        }
        let cover_lookup_key = None;
        // Foto inicial ya persistida/restaurada: el debounce de `tick` solo
        // escribe cuando la posición visible cambie de verdad.
        let last_saved_navigation = state.navigation();
        let navigation_change_since = None;
        let next_marquee_paint = None;
        let mut modules = Registry::new();
        modules.register(Box::new(SettingsModule::new()));
        modules.register(Box::new(AboutModule::new()));

        let font_name = if config.ui.font.as_os_str().is_empty() {
            "embedded Press Start 2P".to_string()
        } else {
            config.ui.font.to_string_lossy().into_owned()
        };

        // Misma derivación que `load_catalog`: los rescans en caliente
        // reutilizan exactamente las opciones del escaneo de arranque. La
        // firma se captura tras `ensure_base_folders`, con las carpetas
        // esqueleto ya creadas.
        let scan_options = ScanOptions {
            roms: paths.roms.clone(),
            emus: paths.emus.clone(),
            system: paths.system.clone(),
            platform: paths.platform.clone(),
            system_order: config.cores.keys().cloned().collect(),
            strict: config.launcher.strict_systems,
        };
        let roms_signature = RomTreeSignature::capture(&scan_options.roms);

        Self {
            launch_mode: config.launcher.mode.to_string(),
            config,
            paths,
            catalog,
            text,
            fb,
            layout,
            backdrops,
            cover_cache,
            cover_lookup_key,
            scan_options,
            roms_signature,
            next_rom_check: None,
            rom_check_route: None,
            last_saved_navigation,
            navigation_change_since,
            next_marquee_paint,
            tab_entrance: None,
            nudge_selection_key: None,
            nudge_selection_index: None,
            nudge_systems_index: None,
            state,
            modules,
            hal,
            backend,
            font_name,
            repeat: Repeat::new(),
            input: Vec::with_capacity(32),
            settings,
            select_held: false,
            active_launch: None,
            pending_launch_return_persist: None,
            power_pressed_at: None,
            start_pressed_at: None,
            power_modal_triggered: false,
            power_countdown: None,
            resume_tick: None,
            suspend_alarm: None,
            auto_power_off_due: false,
            suspended: false,
            power_down_at_suspend: false,
            last_input_at: Instant::now(),
            menu_held: false,
            menu_combo_used: false,
            menu_armed_in_ui: false,
            next_status: Instant::now() + Duration::from_secs(1),
            wifi_retry_at: None,
            wifi_retries: 0,
            wifi_job: None,
            bt_job: None,
            wifi_startup_pending: true,
            synced_consumed: 0,
            wifi_was_on: false,
            wifi_was_configured: false,
            network_synced_at: None,
            sntp_retry_at: None,
            sntp_backoff_step: 0,
            clock_uncertain: clock_restored_uncertain,
            last_known_saved_at: Some(Instant::now()),
            boot_clock_anchor,
            persist_tx: {
                let (tx, rx) = mpsc::sync_channel::<PersistJob>(8);
                let _ = std::thread::Builder::new()
                    .name("startui-persist".into())
                    .spawn(move || {
                        while let Ok(job) = rx.recv() {
                            match job {
                                PersistJob::Navigation { nav, userdata } => {
                                    if let Err(e) = nav.save_data(&userdata) {
                                        log::warn!("persist: navigation save failed: {e}");
                                    }
                                }
                                PersistJob::Settings { settings, userdata } => {
                                    if let Err(e) = settings.save_data(&userdata) {
                                        log::warn!("persist: settings save failed: {e}");
                                    }
                                }
                                PersistJob::Flush(tx) => {
                                    // Procesar trabajos ya recibidos (éstos ya se han consumido
                                    // en los casos Navigation/Settings arriba), luego responder
                                    // al canal de confirmación para que el llamante sepa que
                                    // la cola está vacía y el hilo escritor sigue vivo.
                                    let _ = tx.send(());
                                }
                            }
                        }
                    });
                Some(tx)
            },
        }
    }

    /// Resetea el modificador `M` al entrar/salir de un juego. Sin este
    /// reinicio, un soltar de `M` pendiente tras `M + Y` abriría el menú.
    pub fn reset_menu_modifier(&mut self) {
        self.menu_held = false;
        self.menu_combo_used = false;
        self.menu_armed_in_ui = false;
        // `Select + A` lanza el juego, pero el soltar de Select llega después
        // de que el player haya devuelto el control; no conservar un modificador obsoleto.
        self.select_held = false;
        self.repeat.clear();
    }

    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub fn resize(&mut self, width: u32, height: u32) {
        if self.fb.width() == width && self.fb.height() == height {
            return;
        }
        self.tab_entrance = None;
        self.fb = Framebuffer::new(width, height);
        self.layout = Layout::new(width, height);
        self.backdrops = Backdrops::load(&self.paths.sdcard, width, height);
        self.state.dirty = true;
    }

    pub fn content_area(&self) -> Rect {
        // Columna centrada uniforme de las listas de menú (528 px en
        // 720×480: x=96..624) y área vertical útil compartida 56..424 de
        // `ListLayout`, igual que el resto de listas del sistema.
        let column = self.layout.menu_list;
        Rect::new(
            column.x,
            ListLayout::AREA_TOP_Y,
            column.w,
            ListLayout::AREA_HEIGHT,
        )
    }

    pub(crate) fn update_cover_cache(&mut self) {
        // Nunca bloquear el frame: incorporar lo que el trabajador ya tenga
        // listo, aunque la selección no haya cambiado desde el frame anterior.
        self.cover_cache.poll();

        let key = match self.state.route {
            Route::Games => Some((
                Route::Games,
                self.state.system_sel,
                self.state.game_sel,
                usize::MAX,
            )),
            Route::AllGames => Some((Route::AllGames, self.state.allgame_sel, 0, usize::MAX)),
            Route::Favorites => Some((Route::Favorites, 0, 0, self.state.favorite_sel)),
            Route::RecentGames => Some((Route::RecentGames, 0, 0, self.state.recent_sel)),
            _ => None,
        };
        if key == self.cover_lookup_key {
            return;
        }
        let entered_games_view = !matches!(
            self.cover_lookup_key.map(|(route, _, _, _)| route),
            Some(Route::Games | Route::AllGames | Route::Favorites | Route::RecentGames)
        ) && matches!(
            key.map(|(route, _, _, _)| route),
            Some(Route::Games | Route::AllGames | Route::Favorites | Route::RecentGames)
        );
        if entered_games_view {
            self.cover_cache.clear();
        }
        self.cover_lookup_key = key;

        let neighbor_indices = |sel: usize| {
            [
                Some(sel),
                sel.checked_add(1),
                sel.checked_sub(1),
                sel.checked_add(2),
                sel.checked_sub(2),
            ]
        };
        let mut roms: Vec<PathBuf> = Vec::new();
        match self.state.route {
            Route::Games => {
                let games = self.catalog.games(self.state.system_sel);
                for index in neighbor_indices(self.state.game_sel).into_iter().flatten() {
                    if let Some(game) = games.get(index) {
                        roms.push(game.path.clone());
                    }
                }
            }
            Route::AllGames => {
                for index in neighbor_indices(self.state.allgame_sel)
                    .into_iter()
                    .flatten()
                {
                    if let Some((_, game)) = self.catalog.all_game(index) {
                        roms.push(game.path.clone());
                    }
                }
            }
            Route::Favorites => {
                for index in neighbor_indices(self.state.favorite_sel)
                    .into_iter()
                    .flatten()
                {
                    if let Some(game) = self.state.favorite_games.get(index) {
                        roms.push(game.rom_path.clone());
                    }
                }
            }
            Route::RecentGames => {
                for index in neighbor_indices(self.state.recent_sel)
                    .into_iter()
                    .flatten()
                {
                    if let Some(game) = self.state.recent_games.get(index) {
                        roms.push(game.rom_path.clone());
                    }
                }
            }
            _ => self.cover_cache.clear(),
        }

        // Solo al cambiar de selección o de ruta (la clave ya cambió arriba):
        // si el `mtime` de alguna `.media/` cambió, se purgean sus entradas
        // para recargar portadas nuevas o reemplazadas sin reiniciar.
        self.cover_cache.invalidate_changed_media_dirs(&roms);

        if let Some((first, neighbors)) = roms.split_first() {
            if entered_games_view {
                self.cover_cache.prime_sync(Some(first));
            } else {
                self.cover_cache.ensure_rom(Some(first));
            }
            self.cover_cache.prefetch_roms(neighbors);
        } else if key.is_some() {
            self.cover_cache.ensure_rom(None);
        }
    }

    pub fn draw(&mut self, now: Instant) {
        self.state
            .ensure_visible(self.layout.rows, self.layout.game_rows, &self.catalog);
        self.update_cover_cache();
        // Telemetría: la portada actual se está presentando en este frame.
        self.cover_cache.note_presented(now);
        if let Some(telemetry) = self.cover_cache.take_current_telemetry() {
            let latency = now
                .saturating_duration_since(telemetry.finished_at)
                .as_millis();
            start_ui::log_cover_present(&telemetry.name, latency);
        }

        // Cambios de ruta y de juego: inmediatos, sin fundido ni
        // desplazamiento de textos; al pulsar L1/R1 o subir/bajar en la
        // lista, la pestaña/juego nuevo se presenta tal cual en este mismo
        // fotograma y solo portada y tarjetas nacen con su micro-rebote
        // elástico (abajo, 120 ms).

        if let Some(selected) = self.state.power_modal {
            self.backdrops.draw(&mut self.fb);
            let countdown = (selected == 0)
                .then(|| countdown_seconds(self.power_countdown, now))
                .filter(|seconds| *seconds > 0);
            start_ui::render_power_screen(
                &mut self.fb,
                &self.text,
                selected,
                countdown,
                &self.layout,
            );
            self.apply_color_grade();
            return;
        }

        // Micro-rebote en curso: solo viajan portada y tarjetas (`dx`/`dy`
        // en el dibujo del cuerpo); el shell (fondo, cabecera y pie) y los
        // textos se dibujan siempre en su sitio, sin capturas.
        let (content_dx, content_dy) = self
            .tab_entrance
            .as_ref()
            .filter(|entrance| !entrance.is_finished(now))
            .map(|entrance| (entrance.dx_at(now), entrance.dy_at(now)))
            .unwrap_or((0, 0));

        if let Some(module) = plugin_id(self.state.route) {
            start_ui::render_shell(
                &mut self.fb,
                &self.text,
                &self.state,
                &self.catalog,
                &self.layout,
                &self.backdrops,
                self.select_held,
                now,
            );
            if let Some(module) = self.modules.get(module) {
                let area = self.content_area();
                let ctx = ModuleCtx {
                    state: &self.state,
                    catalog: &self.catalog,
                    paths: &self.paths,
                    backend: self.backend,
                    launch_mode: &self.launch_mode,
                    font: &self.font_name,
                    back_route: self.state.settings_return,
                };
                module.draw(&ctx, &mut self.fb, &self.text, area);
            }
        } else {
            start_ui::render_with_content_nudge(
                &mut self.fb,
                &self.text,
                &self.state,
                &self.catalog,
                &self.layout,
                &self.backdrops,
                self.cover_cache.image(),
                self.select_held,
                now,
                content_dx,
                content_dy,
            );
        }

        // El OSD se compone una sola vez, al final, sobre fondo, lista,
        // carátula o módulo; así nunca queda tapado por el cuerpo de la vista.
        start_ui::render_overlays(&mut self.fb, &self.text, &self.state, &self.layout, now);
        self.apply_color_grade();
    }

    /// Soft grade goes last so it never changes text metrics or geometry.
    fn apply_color_grade(&mut self) {
        self.fb.apply_color_grade(
            self.state.status.color_temperature,
            self.state.saturation,
            self.state.contrast,
        );
    }

    /// Dispara el micro-rebote de portada/tarjetas con las amplitudes
    /// indicadas (una sola eje activo por disparo: pestaña → horizontal,
    /// lista → vertical). Sin capturas: el siguiente `draw` pinta la
    /// entrante viva con el avance de fase de un frame ya aplicado
    /// (≈3 px), para que el movimiento se vea desde el primer fotograma.
    /// Si había otro rebote en curso, reinicia el temporizador desde el
    /// pico del nuevo.
    fn begin_tab_entrance(&mut self, now: Instant, amp_dx: i32, amp_dy: i32) {
        let started_at = now.checked_sub(TAB_FRAME_STEP).unwrap_or(now);
        self.tab_entrance = Some(TabEntrance {
            started_at,
            amp_dx,
            amp_dy,
            last_dx: start_ui::nudge_offset(TAB_FRAME_STEP, amp_dx),
            last_dy: start_ui::nudge_offset(TAB_FRAME_STEP, amp_dy),
        });
        self.state.dirty = true;
    }

    /// Cancela el micro-rebote en curso (portada/tarjetas vuelven a su
    /// sitio al instante). Se usa ante input que no sea `L1`/`R1` del
    /// carrusel, menú o repetición direccional.
    fn cancel_tab_entrance(&mut self) {
        self.tab_entrance = None;
    }

    /// ¿Hay un micro-rebote en curso? Lo consultan los bucles
    /// device/desktop para gobernar su cadencia de despertar.
    pub fn tab_entrance_active(&self) -> bool {
        self.tab_entrance.is_some()
    }

    /// Instante en que el micro-rebote en curso vence (para que el bucle
    /// de escritorio despierte y lo cierre sin esperar a su timeout).
    #[cfg(feature = "desktop")]
    pub fn tab_entrance_deadline(&self) -> Option<Instant> {
        self.tab_entrance
            .as_ref()
            .map(|entrance| entrance.started_at + start_ui::TAB_NUDGE_DURATION)
    }

    /// Próximo paso de auto-repetición (direccional o volumen mantenido)
    /// para que el bucle de escritorio despierte a tiempo sin sondear.
    /// En device el bucle ya itera cada ≤10 ms y no lo necesita.
    #[cfg(feature = "desktop")]
    pub fn repeat_deadline(&self) -> Option<Instant> {
        self.repeat.deadline()
    }

    /// Avanza el micro-rebote desde `tick`: marca `dirty` solo cuando
    /// `(dx, dy)` cambia en píxeles enteros y cierra el estado a los
    /// 120 ms, dejando un último repintado a `(0, 0)`.
    fn advance_tab_entrance(&mut self, now: Instant) {
        // Espera limpia de portada: mientras la carátula destino sigue
        // decodificándose desde la SD, el reloj del rebote no consume su
        // duración (queda clavado en el avance de fase de un frame); al
        // llegar la portada, el recorrido completo arranca desde ahí.
        // Solo aplica en pantallas con portada del carrusel sin juego en
        // sesión (AllGames/RecentGames/Favorites): en `Menu` y `Systems`
        // el rebote corre siempre libre, haya portada en vuelo o no.
        self.cover_cache.poll();
        let frozen = self.tab_entrance.is_some()
            && matches!(
                self.state.route,
                Route::AllGames | Route::RecentGames | Route::Favorites
            )
            && self.cover_cache.has_pending();
        if frozen {
            if let Some(entrance) = self.tab_entrance.as_mut() {
                entrance.started_at = now.checked_sub(TAB_FRAME_STEP).unwrap_or(now);
            }
            return;
        }
        let Some(entrance) = self.tab_entrance.as_ref() else {
            return;
        };
        let finished = entrance.is_finished(now);
        let dx = entrance.dx_at(now);
        let dy = entrance.dy_at(now);
        let changed = dx != entrance.last_dx || dy != entrance.last_dy;
        if finished {
            self.tab_entrance = None;
            self.state.dirty = true;
        } else if changed {
            if let Some(entrance) = self.tab_entrance.as_mut() {
                entrance.last_dx = dx;
                entrance.last_dy = dy;
            }
            self.state.dirty = true;
        }
    }

    /// Drain queued samples, apply auto-repeat and return at most one effect.
    pub fn handle_input(&mut self, now: Instant) -> Outcome {
        if !self.input.is_empty() {
            self.last_input_at = now;
        }

        // Tras un wake real el soltar de Power (o un eco del fd de evdev)
        // llega con el hardware ya restaurado. Se descarta durante ~1 s para
        // que nunca abra el modal ni vuelva a suspender.
        if in_resume_guard(self.resume_tick, now) {
            self.input.retain(|(button, _)| *button != Button::Power);
            self.power_pressed_at = None;
            self.power_modal_triggered = false;
        }

        // Mientras está suspendido sólo se atiende Power: un toque nuevo
        // despierta sin cerrar la ventana ni relanzar el juego.
        if self.suspended {
            let mut wake = false;
            for (button, pressed) in &self.input {
                if *button == Button::Power {
                    if *pressed && !self.power_down_at_suspend {
                        wake = true;
                    }
                    self.power_down_at_suspend = *pressed;
                }
            }
            self.input.clear();
            if wake {
                self.resume(now);
            }
            return Outcome::None;
        }

        // Un toque corto de Power suspende; la pulsación sostenida de 1,5 s
        // abre la pantalla sin depender de repeat ni del soltar del botón.
        if self.state.power_modal.is_none() {
            for (button, pressed) in &self.input {
                if *button != Button::Power {
                    continue;
                }
                if *pressed {
                    if self.power_pressed_at.is_none() {
                        self.power_pressed_at = Some(now);
                    }
                } else {
                    let held = self.power_pressed_at.take();
                    let short = is_short_power_release(held, now, self.power_modal_triggered);
                    self.power_modal_triggered = false;
                    if short {
                        self.input.clear();
                        return self.suspend(now);
                    }
                }
            }
            if hold_reached(self.power_pressed_at, now) {
                self.power_pressed_at = None;
                self.power_modal_triggered = true;
                self.state.power_modal = Some(0);
                self.power_countdown = countdown_for(PowerChoice::PowerOff, now);
                self.state.dirty = true;
                self.input.clear();
                log::info!("power held for 1.5s; opening the power screen");
                return self.handle_power_modal(now);
            }
            // Long-press de Start (600 ms): alterna el panel contextual
            // de la tarjeta de estadísticas en las vistas de juegos.
            if self
                .start_pressed_at
                .is_some_and(|since| now.duration_since(since) >= START_HOLD)
            {
                self.start_pressed_at = None;
                if self.state.stats_panel.is_some() {
                    self.state.close_stats_panel();
                } else if matches!(
                    self.state.route,
                    Route::Games | Route::AllGames | Route::Favorites | Route::RecentGames
                ) {
                    if let Some(item) = self.selected_carousel_game() {
                        let available = start_core::available_cores(
                            &item.system_tag,
                            self.config.core_for_tag(&item.system_tag),
                            &self.paths.cores,
                        );
                        let cores: Vec<String> = available
                            .iter()
                            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                            .collect();
                        let active = self
                            .state
                            .game_meta(&item.system_tag, &item.rom_path)
                            .and_then(|g| g.core.clone())
                            .unwrap_or_else(|| {
                                start_core::clean_core_name(
                                    self.config
                                        .core_for_tag(&item.system_tag)
                                        .unwrap_or_default(),
                                )
                            });
                        let current_idx = cores
                            .iter()
                            .position(|f| start_core::clean_core_name(f) == active)
                            .unwrap_or(0);
                        self.state.open_stats_panel(cores, current_idx);
                    }
                }
                self.state.dirty = true;
                self.input.clear();
                self.repeat.clear();
                return Outcome::None;
            }
        }

        if self.state.power_modal.is_some() {
            return self.handle_power_modal(now);
        }

        if self.state.input_blocked(now) {
            self.input.clear();
            self.select_held = false;
            self.menu_held = false;
            self.menu_combo_used = false;
            self.menu_armed_in_ui = false;
            self.repeat.clear();
            return Outcome::None;
        }

        let mut outcome = Outcome::None;
        let len = self.input.len();
        for index in 0..len {
            let (button, pressed) = self.input[index];
            if button == Button::Power {
                continue;
            }
            if button == Button::Start {
                if pressed {
                    if self.start_pressed_at.is_none() {
                        self.start_pressed_at = Some(now);
                    }
                } else if self.start_pressed_at.take().is_some() && self.state.stats_panel.is_some()
                {
                    // Pulsación simple de Start con el panel abierto:
                    // cierre inmediato (el long-press ya alternó antes
                    // de soltar y limpió la marca, así que no hay doble
                    // toggle al soltar tras un hold).
                    self.state.close_stats_panel();
                    self.state.dirty = true;
                }
                continue;
            }
            if button == Button::Select && self.select_held != pressed {
                self.select_held = pressed;
                self.state.dirty = true;
            }
            if button == Button::Menu {
                if pressed {
                    if !self.menu_held {
                        self.menu_held = true;
                        self.menu_combo_used = false;
                        // Solo una pulsación vista aquí puede abrir el menú.
                        self.menu_armed_in_ui = true;
                        self.repeat.clear();
                    }
                    continue;
                }
                let armed = self.menu_armed_in_ui;
                let combo = self.menu_combo_used;
                self.menu_held = false;
                self.menu_combo_used = false;
                self.menu_armed_in_ui = false;
                self.repeat.clear();
                if armed && !combo {
                    self.cancel_tab_entrance();
                    outcome = self.dispatch(Action::Menu, now);
                    if !matches!(outcome, Outcome::None) {
                        break;
                    }
                }
                continue;
            }
            if self.menu_held && button.is_directional() {
                if pressed {
                    self.menu_combo_used = true;
                    if self.repeat.press(button, now) {
                        outcome = self.dispatch_menu_combo(button.action(), now);
                    }
                } else {
                    self.repeat.release(button);
                }
                continue;
            }
            // Panel de estadísticas abierto: lista bloqueada. Solo
            // Arriba/Abajo/A/B llegan al estado; el resto se consume.
            if self.state.stats_panel.is_some()
                && !matches!(
                    button,
                    Button::Up
                        | Button::Down
                        | Button::Left
                        | Button::Right
                        | Button::A
                        | Button::B
                )
            {
                if !pressed {
                    self.repeat.release(button);
                }
                continue;
            }
            if pressed {
                if self.repeat.press(button, now) {
                    outcome = self.dispatch_press(button, now);
                    if !matches!(outcome, Outcome::None) {
                        break;
                    }
                }
            } else {
                self.repeat.release(button);
            }
        }
        self.input.clear();

        if matches!(outcome, Outcome::None) {
            if let Some(action) = self.repeat.tick(now) {
                // Volumen en el tope: la repetición se detiene (el paso
                // inicial al pulsar ya se aplicó en su borde).
                let at_limit = matches!(
                    (action, self.settings.volume),
                    (Action::VolumeUp, VOLUME_MAX) | (Action::VolumeDown, 0)
                );
                if at_limit {
                    self.repeat.release(match action {
                        Action::VolumeUp => Button::VolumeUp,
                        _ => Button::VolumeDown,
                    });
                } else {
                    self.cancel_tab_entrance();
                    outcome = if self.menu_held {
                        self.dispatch_menu_combo(action, now)
                    } else {
                        self.dispatch(action, now)
                    };
                }
            }
        }
        outcome
    }

    /// Modales de la Pantalla de Apagado: Up/Down eligen, A ejecuta, B vuelve
    /// sin tocar la navegación previa ni el estado del juego en curso. La
    /// cuenta de 5 s corre sólo con `Power Off` enfocado y se reinicia al volver.
    fn handle_power_modal(&mut self, now: Instant) -> Outcome {
        self.repeat.clear();
        let events = std::mem::take(&mut self.input);
        let mut outcome = Outcome::None;
        for (button, pressed) in events {
            match button {
                Button::Power => {
                    if !pressed {
                        // El soltar posterior a los 1,5 s no cancela ni repite.
                        self.power_modal_triggered = false;
                    }
                }
                Button::Up | Button::Down if pressed => {
                    if let Some(selected) = self.state.power_modal.as_mut() {
                        *selected =
                            move_selection(*selected, button == Button::Up, POWER_ITEMS.len());
                        self.power_countdown =
                            countdown_for(PowerChoice::from_index(*selected), now);
                    }
                    self.state.dirty = true;
                }
                Button::A if pressed => {
                    let selected = self
                        .state
                        .power_modal
                        .take()
                        .unwrap_or(0)
                        .min(POWER_ITEMS.len() - 1);
                    self.power_countdown = None;
                    self.power_modal_triggered = false;
                    self.state.dirty = true;
                    outcome = if selected == 0 {
                        Outcome::PowerOff
                    } else {
                        Outcome::Reset
                    };
                    break;
                }
                Button::B if pressed => {
                    self.state.power_modal = None;
                    self.power_countdown = None;
                    self.power_modal_triggered = false;
                    self.state.dirty = true;
                    break;
                }
                _ => {}
            }
        }
        // Al llegar a 0 se ejecuta Power Off igual que si se pulsara A.
        if self.state.power_modal == Some(0)
            && self.power_countdown.is_some_and(|deadline| now >= deadline)
        {
            self.state.power_modal = None;
            self.power_countdown = None;
            self.power_modal_triggered = false;
            self.state.dirty = true;
            outcome = Outcome::PowerOff;
        }
        outcome
    }

    /// Solicitud de suspensión compartida por toque corto de Power y por
    /// inactividad. El backend decide si duerme el kernel o simula el estado.
    pub fn suspend(&mut self, now: Instant) -> Outcome {
        self.last_input_at = now;
        self.resume_tick = None;
        self.power_pressed_at = None;
        self.power_modal_triggered = false;
        self.power_countdown = None;
        self.state.power_modal = None;
        self.power_down_at_suspend = self
            .input
            .iter()
            .any(|(button, pressed)| *button == Button::Power && *pressed);
        self.input.clear();
        self.repeat.clear();
        self.state.dirty = true;
        Outcome::Suspend
    }

    /// Programa la alarma RTC de Auto Power Off antes de dormir (solo
    /// corre en Sleep; con el ajuste en Off no se programa nada).
    pub fn program_auto_power_off(&mut self) {
        self.suspend_alarm =
            start_platform::system::program_auto_power_off(self.settings.auto_power_off_mins);
    }

    /// Al despertar: `true` si el plazo en Sleep venció (la alarma suena
    /// dentro del margen o ya pasó); si fue manual antes de tiempo cancela
    /// la alarma y devuelve `false`. Consume la alarma guardada.
    pub fn take_auto_power_off_expired(&mut self) -> bool {
        let Some(alarm) = self.suspend_alarm.take() else {
            return false;
        };
        if start_platform::system::auto_power_off_expired(
            alarm,
            start_platform::system::now_epoch(),
        ) {
            true
        } else {
            start_platform::system::cancel_wakealarm();
            false
        }
    }

    /// El backend marca el estado suspendido tras aceptar la solicitud.
    pub fn mark_suspended(&mut self) {
        self.suspended = true;
        self.state.dirty = true;
    }

    /// Despierta por un toque fresco de Power y descarta el soltar pendiente.
    pub fn resume(&mut self, now: Instant) {
        self.auto_power_off_due = self.take_auto_power_off_expired();
        self.suspended = false;
        self.power_down_at_suspend = true;
        self.resume_tick = Some(now);
        self.last_input_at = now;
        self.power_pressed_at = None;
        self.input.clear();
        self.repeat.clear();
        self.state.dirty = true;
    }

    /// Tras el tiempo configurado sin pulsaciones se suspende igual que con
    /// el botón Power. El modal de apagado nunca dispara este temporizador.
    pub fn poll_screen_timeout(&mut self, now: Instant) -> Outcome {
        if self.suspended || self.state.power_modal.is_some() {
            return Outcome::None;
        }
        if now.saturating_duration_since(self.last_input_at)
            >= self.settings.screen_timeout.duration()
        {
            return self.suspend(now);
        }
        Outcome::None
    }

    /// M + D-pad: Up/Down = brightness, Left/Right = colour temperature.
    fn dispatch_menu_combo(&mut self, action: Action, now: Instant) -> Outcome {
        let level = self.state.status.brightness;
        let value = self.state.status.color_temperature;
        let effect = match action {
            Action::Up => Effect::Brightness((level + 1).min(BRIGHTNESS_MAX)),
            Action::Down => Effect::Brightness(level.saturating_sub(1)),
            Action::Left => Effect::ColorTemperature(value.saturating_sub(5)),
            Action::Right => Effect::ColorTemperature((value + 5).min(COLOR_TEMPERATURE_MAX)),
            _ => return Outcome::None,
        };
        self.apply_effect(effect, now)
    }

    fn dispatch_press(&mut self, button: Button, now: Instant) -> Outcome {
        // Todo input que no sea L1/R1 del carrusel cancela el micro-rebote
        // al instante (portada/tarjetas vuelven a su sitio en el dibujo
        // vivo). Excepción: Up/Down en listas de juegos disparan su propio
        // rebote vertical vía el detector de selección en `tick`.
        let carousel_shoulder = matches!(button, Button::L1 | Button::R1)
            && AppState::is_carousel_route(self.state.route);
        let vertical_nav = matches!(button, Button::Up | Button::Down)
            && matches!(
                self.state.route,
                Route::Games
                    | Route::AllGames
                    | Route::Favorites
                    | Route::RecentGames
                    | Route::Systems
            );
        if !carousel_shoulder && !vertical_nav {
            self.cancel_tab_entrance();
        }
        // Start es no-op reservado en toda la UI: nunca abre ni alterna el
        // menú principal (eso es exclusivo del botón Menu, atendido en
        // `handle_input` al soltar) ni actúa en ninguna otra vista. Las
        // combinaciones in-game con Start viven en `start-player` y no
        // pasan por aquí.
        if button == Button::Start {
            return Outcome::None;
        }
        // Raíces del carrusel: B no hace nada; el cambio se hace con L1/R1.
        // Excepción: con el panel de estadísticas abierto, B debe llegar
        // al estado (cancela confirmaciones y cierra el panel).
        if button == Button::B
            && self.state.stats_panel.is_none()
            && matches!(
                self.state.route,
                Route::AllGames | Route::Favorites | Route::RecentGames
            )
        {
            return Outcome::None;
        }
        // Carrusel principal con L/R.
        // - Con Select: navegación libre, conservando el pin.
        // - Sin Select y con pin: vuelve a la ruta fijada y muestra el icono.
        // - Sin Select y sin pin: navegación normal.
        // La pila se limpia para volver siempre como nivel principal.
        if AppState::is_carousel_route(self.state.route)
            && matches!(button, Button::L1 | Button::R1)
        {
            let from_route = self.state.route;
            let direction = if button == Button::L1 { -1 } else { 1 };
            // Signo del rebote horizontal: el del botón, salvo en el salto
            // por pin (sin Select), donde manda el índice relativo entre
            // el origen y la ruta fijada en el carrusel.
            let nudge_sign = match (self.select_held, self.state.pinned_route) {
                (false, Some(pinned)) if pinned != from_route => {
                    let routes = self.state.carousel_routes();
                    let from_idx = routes.iter().position(|route| *route == from_route);
                    let to_idx = routes.iter().position(|route| *route == pinned);
                    match (from_idx, to_idx) {
                        (Some(from), Some(to)) => (to as i32 - from as i32).signum(),
                        _ => direction,
                    }
                }
                _ => direction,
            };
            if self.select_held {
                self.state.step_carousel(direction);
                self.state.nav_stack.clear();
                self.state.dirty = true;
            } else if let Some(pinned) = self.state.pinned_route {
                if self.state.route != pinned {
                    self.state.route = pinned;
                }
                self.state.nav_stack.clear();
                self.state.trigger_pin_indicator(now);
                self.state.dirty = true;
            } else {
                self.state.step_carousel(direction);
                self.state.nav_stack.clear();
                self.state.dirty = true;
            }
            // Rebote horizontal en todo cambio real de pestaña: hacia
            // vistas con portada/tarjetas viaja el contenido; hacia
            // Systems solo se desplaza la fila del sistema seleccionado.
            if self.state.route != from_route {
                self.begin_tab_entrance(now, nudge_sign * start_ui::TAB_NUDGE_AMPLITUDE_PX, 0);
            }
            return Outcome::None;
        }
        // Select + Y: fija/libera la ruta actual del carrusel (Pin).
        if self.select_held && button == Button::Y && AppState::is_carousel_route(self.state.route)
        {
            self.state.toggle_pin_current(now);
            // Persistencia inmediata y atómica (`tmp` + `sync_all` +
            // `rename` en `atomic_write_toml`): el pin nunca se pierde al
            // apagar o reiniciar, aunque se corte la corriente acto seguido.
            self.settings.pinned_screen = self.state.pinned_route;
            self.save_settings();
            self.state.dirty = true;
            return Outcome::None;
        }
        // Favoritos, unificados en capa 2 con `Select + X`: fuera de
        // Favorites solo agrega (nunca elimina un favorito hecho). En
        // Favorites la capa 2 es inerte: quitar se hace desde el panel
        // de la tarjeta (Start) con confirmación Yes/No. `X`/`Y` pelados
        // quedan libres en todas las vistas, incluida Favorites.
        if self.select_held
            && button == Button::X
            && matches!(
                self.state.route,
                Route::Games | Route::AllGames | Route::Favorites | Route::RecentGames
            )
        {
            if self.state.route == Route::Favorites {
                return Outcome::None;
            }
            if let Some(item) = self.selected_carousel_game() {
                let already = self.state.is_favorite(&item.system_tag, &item.rom_path);
                if !already {
                    self.state.toggle_favorite(item);
                    if let Err(error) = self.state.save_favorites(&self.paths.userdata) {
                        log::warn!("cannot persist favorites: {error}");
                    }
                    self.state.normalize_carousel_route();
                } else {
                    // Ya favorito fuera de Favorites: se mantiene intacto
                    // y se confirma con un toast localizado.
                    let text =
                        start_ui::i18n::favorite_action_texts(start_ui::i18n::UiLang::current())
                            .favorite;
                    self.state.toast(text, now, Duration::from_secs(2));
                }
                self.state.dirty = true;
            }
            return Outcome::None;
        }
        // Y sin Select es inerte en el carrusel: `PIN/UNPIN` y favoritos
        // sólo existen en capa 2 con Select. Evita que caiga en
        // `Action::Y` (legacy Menu).
        if button == Button::Y
            && !self.select_held
            && matches!(
                self.state.route,
                Route::Systems
                    | Route::Games
                    | Route::AllGames
                    | Route::Favorites
                    | Route::RecentGames
            )
        {
            return Outcome::None;
        }
        // Select+A en Games/AllGames/Favorites/RecentGames: borra solo resume.state (slot 0)+thumb y lanza desde cero.
        if button == Button::A
            && self.select_held
            && matches!(
                self.state.route,
                Route::Games | Route::AllGames | Route::Favorites | Route::RecentGames
            )
        {
            return self.launch_request(now, true);
        }
        // X pelado queda libre (sin acción) en las vistas de juegos; con
        // Select lo atiende el bloque de favoritos anterior en las cuatro
        // vistas (agrega fuera de Favorites, quita dentro).
        if button == Button::X
            && matches!(
                self.state.route,
                Route::Games | Route::AllGames | Route::Favorites | Route::RecentGames
            )
        {
            return Outcome::None;
        }
        // Select es modificador global (no abre Menu/Settings).
        if button == Button::Select {
            return Outcome::None;
        }
        self.dispatch(button.action(), now)
    }

    pub fn refresh_status(&mut self, now: Instant) {
        // SNTP completado en el worker (en cualquier dirección: un reloj
        // adelantado ~9 min también debe corregirse): persistir el nuevo
        // `last_known_utc` y forzar el snapshot de este tick (cabecera al
        // instante con el minuto exacto).
        let synced = start_platform::network_synced_utc();
        if synced != 0 && synced != self.synced_consumed {
            self.synced_consumed = synced;
            // Calibración de deriva rtc1: solo el primer SNTP fresco de la
            // sesión (ancla de arranque) revela el avance real del apagado.
            // Se aprende antes de sobrescribir el par guardado, y el
            // `save_settings()` de este bloque persiste el nuevo ppm.
            if let Some(anchor) = self.boot_clock_anchor.take() {
                if let (Some(rtc1_boot), Some(last), Some(rtc1_saved)) =
                    (anchor.rtc1_utc, anchor.last_known_utc, anchor.last_rtc1_utc)
                {
                    let true_boot =
                        synced.saturating_sub(anchor.instant.elapsed().as_secs() as i64);
                    if let Some(observed) =
                        observed_rtc1_drift_ppm(last, rtc1_boot, rtc1_saved, true_boot)
                    {
                        let updated = rtc1_drift_ema_update(self.settings.rtc1_drift_ppm, observed);
                        self.settings.rtc1_drift_ppm = Some(updated);
                        log::info!(
                            "rtc1 drift learned: observed {observed} ppm, stored {updated} ppm"
                        );
                    }
                }
            }
            // Epoch SNTP fresco: sobrescribe `last_known_utc` también hacia
            // abajo (sin el `max()` monótono de `save_before_power`), para
            // que un reloj adelantado no quede sellado entre reinicios.
            self.settings.last_known_utc = Some(synced);
            capture_rtc1_witness(&mut self.settings);
            self.network_synced_at = Some(now);
            self.clock_uncertain = false;
            self.last_known_saved_at = Some(now);
            self.sntp_backoff_step = 0;
            self.sntp_retry_at = None;
            self.save_settings();
            self.next_status = now;
        }
        if now >= self.next_status {
            let mut snap = self.hal.snapshot();
            // Colour grade is a renderer setting, not a HAL reading.
            snap.color_temperature = self.settings.color_temperature;
            snap.clock_24h = self.settings.clock_24h;
            if snap != self.state.status {
                self.state.status = snap;
                self.state.dirty = true;
            }
            self.next_status = now + Duration::from_secs(1);

            // Memoria periódica estilo Slot (`Keep`): cada 10 min, guarda
            // el instante actual como último conocido si es creíble, para
            // que un cuelgue sin apagado limpio no deje la cota rancia.
            // Con el reloj aún incierto (restaurado `wiped()`), nunca se
            // degrada el epoch exacto guardado hacia atrás.
            let keep_due = self
                .last_known_saved_at
                .is_none_or(|at| now.duration_since(at) >= Duration::from_secs(600));
            if keep_due {
                self.last_known_saved_at = Some(now);
                let candidate = utc_minutes(
                    snap.year,
                    snap.month,
                    snap.day,
                    snap.hour,
                    snap.minute,
                    snap.tz_offset,
                ) * 60;
                let would_lower_uncertain =
                    self.clock_uncertain && candidate < self.settings.last_known_utc.unwrap_or(0);
                if clock_believable(candidate, self.settings.last_known_utc)
                    && !would_lower_uncertain
                    && self.settings.last_known_utc != Some(candidate)
                {
                    self.settings.last_known_utc = Some(candidate);
                    capture_rtc1_witness(&mut self.settings);
                    self.save_settings();
                }
            }

            // Reconciliación simétrica: la intención guardada manda, y el
            // estado real publicado por el worker dice si hace falta actuar.
            let wifi_busy = self.wifi_job.is_some()
                || self.state.wifi.scanning()
                || self.state.wifi.connecting();
            let real_on = snap.wifi_state.is_on();
            // Flanco de subida a Online: sincronizar nada más conectar
            // (arranque con red guardada incluido), una vez por conexión.
            if real_on && !self.wifi_was_on && self.settings.network_time {
                if let Err(error) = self.hal.set_network_time(true) {
                    log::warn!("cannot start network time sync on Wi-Fi connect: {error}");
                }
            }
            self.wifi_was_on = real_on;
            // Flanco a Configured (IP+ruta+DNS reales): es el primer
            // instante en que el SNTP puede funcionar; reinicia el backoff
            // y el bucle de reintento de abajo dispara al momento.
            let configured = snap.wifi_state == WifiRadioState::Configured;
            let sync_stale = self
                .network_synced_at
                .is_none_or(|at| now.duration_since(at) > Duration::from_secs(600));
            if configured && !self.wifi_was_configured {
                // Disparo inmediato de SNTP al obtener IP (Configured):
                // sincroniza y calibra rtc1 en este mismo tick, sin esperar
                // al backoff. El reintento programado queda a +30 s para no
                // duplicar el intento en el bucle de abajo.
                if self.settings.network_time && sync_stale {
                    if let Err(error) = self.hal.set_network_time(true) {
                        log::warn!("cannot start network time sync on Wi-Fi configured: {error}");
                    }
                    self.sntp_retry_at = Some(now + sntp_backoff(0));
                    self.sntp_backoff_step = 1;
                } else {
                    self.sntp_backoff_step = 0;
                    self.sntp_retry_at = None;
                }
            }
            self.wifi_was_configured = configured;
            // Reintento SNTP con backoff progresivo (30 s → 5 min) mientras
            // haya hora de red, Wi-Fi configurada y ninguna sincronización
            // válida reciente en esta sesión. Sin esto, un primer intento
            // pre-DHCP condenaba el reloj hasta el siguiente reconectar.
            if self.settings.network_time
                && configured
                && sync_stale
                && self.sntp_retry_at.is_none_or(|at| now >= at)
            {
                if let Err(error) = self.hal.set_network_time(true) {
                    log::warn!("cannot start network time sync retry: {error}");
                }
                self.sntp_retry_at = Some(now + sntp_backoff(self.sntp_backoff_step));
                self.sntp_backoff_step = (self.sntp_backoff_step + 1).min(3);
            }
            if real_on != self.settings.wifi {
                if !wifi_busy
                    && self.wifi_retries < WIFI_MAX_RETRIES
                    && self.wifi_retry_at.is_none_or(|at| now >= at)
                {
                    self.wifi_retries += 1;
                    self.wifi_retry_at = Some(now + wifi_backoff(self.wifi_retries));
                    // Force: the intent is already correct; this is a retry.
                    self.start_wifi_job(self.settings.wifi, false, true);
                }
            } else {
                self.wifi_retries = 0;
                self.wifi_retry_at = None;
            }
        }
    }

    /// Tras volver de un juego: refresca el HAL y persiste cambios de volumen.
    /// Se conserva como contrato completo (resync + persistencia inmediata,
    /// usado en tests); el retorno device usa las fases
    /// `prepare_launch_return`/`flush_pending_launch_return_persist`.
    #[allow(dead_code)]
    pub fn resync(&mut self) {
        self.resync_inner(true);
    }

    /// Cuerpo de `resync`. Con `persist_settings = false` la escritura de
    /// ajustes queda pendiente en `pending_launch_return_persist` para no
    /// bloquear con `sync_all` el primer frame tras volver de un juego;
    /// el backend la descarga con `flush_pending_launch_return_persist`.
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    fn resync_inner(&mut self, persist_settings: bool) {
        self.repeat.clear();
        self.input.clear();
        self.select_held = false;
        // The player may have persisted brightness/temperature while the UI
        // was suspended; reload before saving anything back.
        if let Some(saved) = UserSettings::load(&self.paths.userdata) {
            self.settings = saved;
        }
        self.state.screen_timeout = self.settings.screen_timeout;
        self.state.auto_power_off_mins = self.settings.auto_power_off_mins;
        self.state.boot_splash = self.settings.boot_splash;
        self.state.game_led = self.settings.game_led;
        self.state.saturation = self.settings.saturation;
        self.state.contrast = self.settings.contrast;
        self.state.pinned_route = self.settings.pinned_screen;
        self.state.wifi_intent = self.settings.wifi;
        self.state.status = self.hal.snapshot();
        // Neither value comes from the HAL: temperature is a renderer grade,
        // and brightness is owned by the persisted settings after a game.
        self.state.status.brightness = self.settings.brightness;
        self.state.status.color_temperature = self.settings.color_temperature;
        // Volume: prefer the persisted value written by the player during the
        // session instead of overwriting it with the pre-game HAL snapshot.
        if let Err(error) = self.hal.set_volume(self.settings.volume) {
            log::warn!("cannot restore volume: {error}");
        }
        // Al volver de una partida el LED de la interfaz va encendido.
        if let Err(error) = self.hal.set_work_led(true) {
            log::warn!("cannot restore work LED after game: {error}");
        }
        self.state.status.volume = self.settings.volume;
        if let Some(on) = self.state.status.bluetooth {
            self.settings.bluetooth = on;
        }
        self.state.bt_intent = self.settings.bluetooth;
        self.settings.tz_offset = self.state.status.tz_offset;
        self.settings.timezone = Some(self.state.status.timezone.to_string());
        if persist_settings {
            self.save_settings();
        } else {
            self.mark_pending_settings_persist();
        }
        self.state.dirty = true;
    }

    fn mark_pending_settings_persist(&mut self) {
        match &mut self.pending_launch_return_persist {
            Some(pending) => pending.settings = true,
            None => {
                self.pending_launch_return_persist = Some(PendingLaunchReturnPersist {
                    recent: false,
                    settings: true,
                });
            }
        }
    }

    /// Clave del juego seleccionado ahora mismo (tag, ROM) en las rutas
    /// con tarjeta de metadatos; `None` fuera de ellas.
    fn current_selection_key(&self) -> Option<(String, PathBuf)> {
        let state = &self.state;
        match state.route {
            Route::Games => {
                let system = self.catalog.system(state.system_sel)?;
                let game = self.catalog.games(state.system_sel).get(state.game_sel)?;
                Some((system.tag.clone(), game.path.clone()))
            }
            Route::AllGames => {
                let (system, game) = self.catalog.all_game(state.allgame_sel)?;
                Some((system.tag.clone(), game.path.clone()))
            }
            Route::Favorites => state
                .favorite_games
                .get(state.favorite_sel)
                .map(|game| (game.system_tag.clone(), game.rom_path.clone())),
            Route::RecentGames => state
                .recent_games
                .get(state.recent_sel)
                .map(|game| (game.system_tag.clone(), game.rom_path.clone())),
            _ => None,
        }
    }

    /// `(índice, total)` de la selección actual en las listas con carátula;
    /// `None` fuera de ellas o sin elementos.
    fn current_selection_index(&self) -> Option<(usize, usize)> {
        let state = &self.state;
        match state.route {
            Route::Games => Some((state.game_sel, self.catalog.games(state.system_sel).len())),
            Route::AllGames => Some((state.allgame_sel, self.catalog.all_games().len())),
            Route::Favorites => Some((state.favorite_sel, state.favorite_games.len())),
            Route::RecentGames => Some((state.recent_sel, state.recent_games.len())),
            _ => None,
        }
    }

    /// Vigila el árbol `Roms/` por `mtime`: fuerza la comprobación al
    /// cambiar de ruta (entrar en una pestaña de biblioteca, volver de un
    /// juego) y la repite cada 1,5 s en primer plano. En cada cadencia solo
    /// se hacen `fs::metadata` sobre la raíz y las carpetas conocidas.
    fn maybe_refresh_rom_tree(&mut self, now: Instant) {
        if self.catalog.demo {
            return;
        }
        let forced = self.rom_check_route != Some(self.state.route);
        if !forced && self.next_rom_check.is_some_and(|next| now < next) {
            return;
        }
        self.next_rom_check = Some(now + Duration::from_millis(1500));
        self.rom_check_route = Some(self.state.route);
        self.refresh_rom_tree();
    }

    /// Si el `mtime` de `Roms/` o de alguna carpeta de sistema cambió,
    /// rescanear (lista completa si cambió la raíz; solo las carpetas
    /// tocadas en caso contrario), podar recientes/favoritos de ROMs ya
    /// borradas y acotar selecciones para que ningún índice quede fuera.
    fn refresh_rom_tree(&mut self) {
        if self.catalog.demo {
            return;
        }
        let changes = self.roms_signature.check(&self.scan_options.roms);
        if !changes.any() {
            return;
        }
        let refreshed = if changes.root_changed {
            match start_launcher::scan(&self.scan_options) {
                Ok(fresh) => {
                    self.catalog.set_systems(fresh.systems);
                    true
                }
                Err(error) => {
                    log::warn!("rom tree rescan failed: {error}");
                    false
                }
            }
        } else {
            match start_launcher::scan::rescan_system_dirs(
                &self.scan_options,
                &mut self.catalog,
                &changes.changed_dirs,
            ) {
                Ok(()) => true,
                Err(error) => {
                    log::warn!("rom folder rescan failed: {error}");
                    false
                }
            }
        };
        if !refreshed {
            // Conservar la firma vieja: el próximo intervalo lo reintenta.
            return;
        }
        self.roms_signature = RomTreeSignature::capture(&self.scan_options.roms);
        let pruned = self.state.prune_missing_roms();
        self.state.clamp_selections(&self.catalog);
        // La selección visible puede ser ahora otro juego con el mismo
        // índice: forzar la resolución de portada y guardados desde cero.
        self.cover_lookup_key = None;
        self.nudge_selection_key = None;
        self.nudge_selection_index = None;
        self.nudge_systems_index = None;
        self.state.saves_cache_key = None;
        self.state.dirty = true;
        log::info!(
            "rom tree changed (root_changed={}, folders={}, pruned={}): {} systems, {} games",
            changes.root_changed,
            changes.changed_dirs.len(),
            pruned,
            self.catalog.systems.len(),
            self.catalog.total_games()
        );
    }

    pub fn tick(&mut self, now: Instant) {
        // ROMs añadidas/borradas en `Roms/` sin reiniciar: comprobación
        // ligera (solo `metadata`) al cambiar de ruta y cada 1,5 s.
        self.maybe_refresh_rom_tree(now);
        self.state.tick(now);
        // Micro-rebote: avanza `(dx, dy)` sin bloquear el bucle; marca
        // `dirty` solo cuando el valor entero cambia.
        self.advance_tab_entrance(now);
        // Partidas guardadas: detección ligera SOLO al cambiar de juego
        // seleccionado (una lectura de directorio cacheada, jamás por frame).
        {
            let key = self.current_selection_key();
            // Detector del rebote vertical bidireccional: al cambiar el
            // juego seleccionado en una lista con portada/tarjetas, portada
            // y tarjetas rebotan en vertical con el signo de la navegación
            // (+4 al bajar/avanzar, −4 al subir/retroceder, wrap incluido).
            // Si ya hay un rebote de pestaña en curso no se pisa: solo se
            // actualizan clave e índice.
            if key != self.nudge_selection_key {
                let curr_index = self.current_selection_index();
                if self.nudge_selection_key.is_some()
                    && key.is_some()
                    && self.tab_entrance.is_none()
                {
                    let amp_dy = match (self.nudge_selection_index, curr_index) {
                        (Some(prev), Some(curr)) => nudge_amp_dy(prev, curr),
                        _ => start_ui::TAB_NUDGE_AMPLITUDE_PX,
                    };
                    self.begin_tab_entrance(now, 0, amp_dy);
                }
                self.nudge_selection_key = key.clone();
                self.nudge_selection_index = curr_index;
            }
            // Detector vertical en Systems: al cambiar el sistema
            // seleccionado, solo su fila rebota en vertical (signo por
            // distancia circular, wrap incluido). Si ya hay un rebote de
            // pestaña en curso no se pisa.
            if self.state.route == Route::Systems {
                let curr = Some((self.state.system_sel, self.catalog.systems.len()));
                if let (Some(prev), Some(curr_i)) = (self.nudge_systems_index, curr) {
                    if prev.0 != curr_i.0 && self.tab_entrance.is_none() {
                        let amp_dy = nudge_amp_dy(prev, curr_i);
                        self.begin_tab_entrance(now, 0, amp_dy);
                    }
                }
                self.nudge_systems_index = curr;
            }
            if key != self.state.saves_cache_key {
                self.state.selected_has_saves = key.as_ref().is_some_and(|(tag, path)| {
                    start_core::game_has_saves(&self.paths.sdcard, tag, path)
                });
                self.state.saves_cache_key = key;
            }
        }
        // Despertar al llegar una portada: sin esto, si el trabajador termina
        // entre pulsaciones, la imagen no se repintaba hasta la siguiente
        // entrada (o el siguiente cambio de estado) y se percibía retraso.
        // Con el rebote en curso el dibujo es vivo: la portada aparece en
        // el siguiente frame ya con su desplazamiento aplicado.
        if self.cover_cache.poll() {
            self.state.dirty = true;
        }
        // Última pantalla con debounce de 500 ms: al cambiar de selección
        // no se escribe en cada pulsación, pero si el usuario se queda en
        // la nueva pantalla (o apaga justo después, ver `save_before_power`)
        // su posición queda guardada para el siguiente arranque.
        let nav = self.state.navigation();
        if nav != self.last_saved_navigation {
            match self.navigation_change_since {
                None => self.navigation_change_since = Some(now),
                Some(since)
                    if now.saturating_duration_since(since) >= Duration::from_millis(500) =>
                {
                    self.save_navigation(&nav);
                }
                Some(_) => {}
            }
        } else {
            self.navigation_change_since = None;
        }
        // El icono de Pin se apaga a los 3 s aunque el pin siga activo.
        if self
            .state
            .pin_indicator_until
            .is_some_and(|until| now >= until)
        {
            self.state.pin_indicator_until = None;
            self.state.dirty = true;
        }
        if self.wifi_startup_pending && self.wifi_job.is_none() {
            self.wifi_startup_pending = false;
            // Force: the intent already equals the saved value. Quiet: boot
            // reconciliation is not a user-visible toggle.
            self.start_wifi_job(self.settings.wifi, false, true);
        }
        self.poll_wifi_job();
        self.poll_bt_job();
        self.update_marquee(now);
    }

    fn update_marquee(&mut self, now: Instant) {
        // Con el modal de apagado la pantalla es estática: nada de marquee ni
        // de repintados a 100 Hz mientras el usuario decide.
        if self.state.power_modal.is_some() {
            return;
        }
        let Some((key, label, style, max_w)) = self.marquee_candidate() else {
            if self.state.marquee_key.take().is_some() {
                self.state.marquee_started = None;
            }
            self.next_marquee_paint = None;
            return;
        };
        if self.text.measure(style, label) <= max_w {
            if self.state.marquee_key.take().is_some() {
                self.state.marquee_started = None;
            }
            self.next_marquee_paint = None;
            return;
        }
        if self.state.marquee_key != Some(key) {
            self.state.marquee_key = Some(key);
            self.state.marquee_started = Some(now);
            self.next_marquee_paint = Some(now + Duration::from_millis(33));
            self.state.dirty = true;
            return;
        }
        // Marquee activo: 30 FPS explícitos en vez de un repintado por tick.
        if self
            .next_marquee_paint
            .is_none_or(|deadline| now >= deadline)
        {
            self.state.dirty = true;
            self.next_marquee_paint = Some(now + Duration::from_millis(33));
        }
    }

    /// (ruta, selección, subselección), texto y ancho útil de la fila con foco.
    fn marquee_candidate(&self) -> Option<MarqueeCandidate<'_>> {
        let pad = start_ui::theme::ROW_TEXT_PAD;
        match self.state.route {
            Route::Systems => {
                let system = self.catalog.system(self.state.system_sel)?;
                Some((
                    (Route::Systems, self.state.system_sel, 0),
                    &system.name,
                    TextStyle::Display,
                    (self.layout.list.w - 2 * pad).max(0),
                ))
            }
            Route::Games => {
                let game = self.state.selected_game(&self.catalog)?;
                Some((
                    (Route::Games, self.state.system_sel, self.state.game_sel),
                    &game.name,
                    TextStyle::Body,
                    self.games_text_max_w(),
                ))
            }
            Route::AllGames => {
                let (_, game) = self.state.selected_all_game(&self.catalog)?;
                Some((
                    (Route::AllGames, self.state.allgame_sel, 0),
                    &game.name,
                    TextStyle::Body,
                    self.games_text_max_w(),
                ))
            }
            Route::Favorites => {
                let game = self.state.favorite_games.get(self.state.favorite_sel)?;
                Some((
                    (Route::Favorites, self.state.favorite_sel, 0),
                    &game.name,
                    TextStyle::Body,
                    self.recent_text_max_w(),
                ))
            }
            Route::RecentGames => {
                let game = self.state.selected_recent()?;
                Some((
                    (Route::RecentGames, self.state.recent_sel, 0),
                    &game.name,
                    TextStyle::Body,
                    self.recent_text_max_w(),
                ))
            }
            // El menú principal ya no usa marquee: dibuja el nombre de la celda
            // enfocada centrado bajo la cabecera, con `draw_plain`.
            Route::Wifi => {
                // `sel` 0 = interruptor; las redes empiezan en la fila 1.
                let net = self
                    .state
                    .wifi
                    .networks
                    .get(self.state.wifi.sel.checked_sub(1)?)?;
                let left_x = self.layout.list.x + pad;
                let right_x = self.layout.list.right() - pad;
                let status = if net.connected {
                    "CONNECTED".to_owned()
                } else if net.secured {
                    format!("LOCK {:>3}%", net.signal)
                } else {
                    format!("{:>3}%", net.signal)
                };
                let right_draw_x =
                    (right_x - self.text.measure(TextStyle::Body, &status)).max(left_x);
                Some((
                    (Route::Wifi, self.state.wifi.sel, 0),
                    &net.ssid,
                    TextStyle::Body,
                    (right_draw_x - left_x - 12).max(40),
                ))
            }
            _ => None,
        }
    }

    fn games_text_max_w(&self) -> i32 {
        let list_x = self.layout.list.x;
        let list_w = if let Some(img) = self.cover_cache.image() {
            let w = img.width as i32;
            // Misma geometría que draw_games_screen: cover alineada al borde derecho del contador.
            let mut count = String::new();
            use std::fmt::Write as _;
            let _ = write!(
                count,
                "{} GAMES",
                self.catalog.games(self.state.system_sel).len()
            );
            let counter_right = self.layout.width - start_ui::theme::PAD;
            let _raw_w = self.text.measure(start_gfx::TextStyle::Counter, &count) + 2 * 10; // GAMES_BADGE_PAD_X
            let cover_x = counter_right - w;
            let right_margin = (self.layout.width - (cover_x + w)).max(0);
            let max_list_right = cover_x - right_margin;
            (max_list_right - list_x).max(1)
        } else {
            self.layout.list.w
        };
        (list_w - start_ui::theme::ROW_TEXT_PAD * 2).max(0)
    }

    /// Misma geometría que `draw_recent_screen`: contador, carátula y márgenes.
    fn recent_text_max_w(&self) -> i32 {
        let list_x = self.layout.list.x;
        let pad = start_ui::theme::ROW_TEXT_PAD;
        let counter_right = self.layout.width - start_ui::theme::PAD;
        let list_w = if let Some(img) = self.cover_cache.image() {
            let w = img.width as i32;
            let cover_x = counter_right - w;
            (cover_x - 16 - list_x).max(80)
        } else {
            self.layout.list.w
        };
        (list_w - pad * 2).max(0)
    }

    fn poll_wifi_job(&mut self) {
        let Some(job) = self.wifi_job.take() else {
            return;
        };
        match job {
            WifiJob::Scan(rx) => match rx.try_recv() {
                Ok(WifiJobMsg::ScanDone {
                    mut networks,
                    message,
                }) => {
                    let cur_ssid = self
                        .state
                        .wifi
                        .networks
                        .iter()
                        .find(|n| n.connected)
                        .map(|n| n.ssid.clone());
                    if let Some(cur) = cur_ssid {
                        for n in &mut networks {
                            if n.ssid == cur {
                                n.connected = true;
                            }
                        }
                    }
                    self.state.wifi.networks = networks;
                    self.state.wifi.job = start_core::WifiJobState::Idle;
                    self.state.wifi.status = if !message.is_empty() {
                        // Fallo de etapa (open/attach/scan/event/…): error
                        // visible y distinto del escaneo vacío legítimo.
                        format!("{}: {message}", self.wifi_texts().scan_failed)
                    } else if self.state.wifi.networks.is_empty() {
                        self.wifi_texts().no_networks_found.into()
                    } else {
                        String::new()
                    };
                    if self.state.wifi.sel > self.state.wifi.networks.len() {
                        self.state.wifi.sel = 0;
                        self.state.wifi.scroll = 0;
                    }
                    self.state.dirty = true;
                }
                Ok(_) => {
                    self.wifi_job = Some(WifiJob::Scan(rx));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.wifi_job = Some(WifiJob::Scan(rx));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.state.wifi.job = start_core::WifiJobState::Idle;
                    self.state.wifi.status = self.wifi_texts().scan_failed.into();
                    self.state.dirty = true;
                }
            },
            WifiJob::Connect(rx) => match rx.try_recv() {
                Ok(WifiJobMsg::ConnectDone { ok, ssid, message }) => {
                    self.state.wifi.job = start_core::WifiJobState::Idle;
                    self.state.wifi.status = message;
                    if ok {
                        if self.state.route == Route::WifiPassword {
                            let _ = self.state.pop_nav();
                        }
                        for n in &mut self.state.wifi.networks {
                            n.connected = n.ssid == ssid;
                        }
                    }
                    self.state.dirty = true;
                    // refresh scan in background to update connected flags/signal
                    if ok {
                        // Hora de red: una sincronización por conexión.
                        if self.settings.network_time {
                            if let Err(error) = self.hal.set_network_time(true) {
                                log::warn!("cannot start network time sync: {error}");
                            }
                        }
                        self.wifi_scan();
                    }
                }
                Ok(_) => {
                    self.wifi_job = Some(WifiJob::Connect(rx));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.wifi_job = Some(WifiJob::Connect(rx));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.state.wifi.job = start_core::WifiJobState::Idle;
                    self.state.wifi.status = self.wifi_texts().connection_failed.into();
                    self.state.dirty = true;
                }
            },
            WifiJob::Toggle(rx) => match rx.try_recv() {
                Ok(WifiJobMsg::ToggleDone { on, ok, message }) => {
                    if ok {
                        self.wifi_retries = 0;
                        self.wifi_retry_at = None;
                        // The worker published the authoritative state; the
                        // snapshot is now an atomic read, so this is cheap.
                        let mut snap = self.hal.snapshot();
                        snap.color_temperature = self.settings.color_temperature;
                        snap.clock_24h = self.settings.clock_24h;
                        self.state.status = snap;
                        // Entering the network list while Wi-Fi was off starts
                        // the radio first; scan once it is actually up.
                        if on
                            && self.state.route == Route::Wifi
                            && self.state.wifi.networks.is_empty()
                        {
                            self.wifi_scan();
                        }
                    } else {
                        log::warn!("cannot switch Wi-Fi to {on}: {message}");
                        // Keep the saved intent: `refresh_status` retries with
                        // backoff instead of silently swallowing the error.
                    }
                    self.state.dirty = true;
                }
                Ok(_) => {
                    self.wifi_job = Some(WifiJob::Toggle(rx));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.wifi_job = Some(WifiJob::Toggle(rx));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.state.dirty = true;
                }
            },
            WifiJob::Forget(rx) => match rx.try_recv() {
                Ok(WifiJobMsg::ForgetDone { ssid, ok, message }) => {
                    if ok {
                        for net in &mut self.state.wifi.networks {
                            if net.ssid == ssid {
                                net.connected = false;
                            }
                        }
                        self.state.wifi.status = self.wifi_texts().network_forgotten.into();
                        self.state.dirty = true;
                        self.wifi_scan();
                    } else {
                        log::warn!("cannot forget Wi-Fi network {ssid}: {message}");
                        self.state.wifi.status =
                            format!("{}: {message}", self.wifi_texts().forget_failed);
                        self.state.dirty = true;
                    }
                }
                Ok(_) => {
                    self.wifi_job = Some(WifiJob::Forget(rx));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.wifi_job = Some(WifiJob::Forget(rx));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.state.wifi.status = self.wifi_texts().forget_failed.into();
                    self.state.dirty = true;
                }
            },
            WifiJob::Info(rx) => match rx.try_recv() {
                Ok(WifiJobMsg::InfoDone { info }) => {
                    self.state.wifi.info = info;
                    self.state.dirty = true;
                }
                Ok(_) => {
                    self.wifi_job = Some(WifiJob::Info(rx));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.wifi_job = Some(WifiJob::Info(rx));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    // The screen already shows the last known values.
                    self.state.dirty = true;
                }
            },
        }
    }

    #[cfg(feature = "desktop")]
    pub fn launch_finished(&mut self, game: &str, status: Option<ExitStatus>, now: Instant) {
        // El Boot Splash es solo de arranque en frío: si la partida se
        // lanzó con la ruta aún en Splash (p. ej. auto-resume), se sale de
        // él aquí y el launcher aterriza en la última vista, sin repetir
        // la pantalla de bienvenida al volver del juego.
        self.state.finish_splash_now();
        self.repeat.clear();
        self.state.block_input_for(now, Duration::from_millis(350));
        self.finish_active_launch(now);
        let message = match status {
            Some(status) if status.success() => format!("Returned from {game}"),
            Some(status) => format!("{game} exited with {:?}", status.code()),
            None => format!("Returned from {game}"),
        };
        let _ = message;
        self.state.dirty = true;
    }

    pub fn launch_failed(&mut self, error: &str, _now: Instant) {
        self.repeat.clear();
        self.active_launch = None;
        log::error!("cannot launch: {error}");
        self.state.dirty = true;
    }

    /// Registra en memoria la sesión que acaba de terminar (tiempo y
    /// core en recientes/stats); devuelve `true` si había un lanzamiento
    /// activo. No persiste nada en disco.
    fn record_finished_launch(&mut self, now: Instant) -> bool {
        let Some(active) = self.active_launch.take() else {
            return false;
        };
        let elapsed = now.saturating_duration_since(active.started_at).as_secs();
        self.state.record_play_session(
            &active.system_tag,
            &active.rom_path,
            &active.game_name,
            elapsed,
            Some(active.core_name),
        );
        true
    }

    // Solo lo usa `launch_finished` (desktop); en device las fases de
    // retorno registran con `record_finished_launch` sin persistir allí.
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    fn finish_active_launch(&mut self, now: Instant) {
        if !self.record_finished_launch(now) {
            return;
        }
        if let Err(error) = self.state.save_recent(&self.paths.userdata) {
            log::warn!("cannot persist recent play metadata: {error}");
        }
    }

    /// Primera fase del retorno desde `start-player` en device: deja la
    /// sesión lista para dibujar (memoria + HAL) SIN las escrituras
    /// atómicas con `sync_all`. `save_recent` y el `save_settings` del
    /// `resync` quedan pendientes en `pending_launch_return_persist`
    /// hasta que el backend presente el primer frame del launcher y
    /// llame a `flush_pending_launch_return_persist`.
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub fn prepare_launch_return(&mut self, now: Instant) {
        // Como en `launch_finished`: el Boot Splash nunca reaparece al
        // volver de un juego, ni siquiera tras un auto-resume que lanzó
        // la partida con la ruta aún en Splash.
        self.state.finish_splash_now();
        self.repeat.clear();
        // El primer frame del launcher sale sin píldora heredada: nada de
        // parpadeo contra el OSD sólido que pudiera quedar en el player.
        self.state.osd.clear();
        let recent = self.record_finished_launch(now);
        self.pending_launch_return_persist = Some(PendingLaunchReturnPersist {
            recent,
            settings: false,
        });
        // Al volver de la partida puede haber guardados nuevos: recalcular.
        self.state.saves_cache_key = None;
        self.resync_inner(false);
        self.state.dirty = true;
    }

    /// Segunda fase del retorno device, tras presentar el primer frame:
    /// ejecuta en orden `save_recent` y luego `save_settings`, una sola
    /// vez (consume el pendiente con `take`); las llamadas posteriores
    /// son no-op.
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub fn flush_pending_launch_return_persist(&mut self) {
        let Some(pending) = self.pending_launch_return_persist.take() else {
            return;
        };
        for step in pending.steps() {
            match step {
                LaunchReturnPersistStep::SaveRecent => {
                    if let Err(error) = self.state.save_recent(&self.paths.userdata) {
                        log::warn!("cannot persist recent play metadata: {error}");
                    }
                }
                LaunchReturnPersistStep::SaveSettings => self.save_settings(),
            }
        }
    }

    /// Reaplica las preferencias de `Customize` guardadas. Lo llaman ambos
    /// backends para que el escritorio pueda hacerlo también después de
    /// restaurar su `sim_state`. Si `boot_splash` está activado (defecto en
    /// `settings.toml`), el arranque en frío entra directamente en
    /// `Route::Splash`: el destino guardado queda en
    /// `state.splash_destination` y el primer frame se presenta sobre el
    /// bootlogo del hardware sin fundido de entrada.
    pub fn apply_startup_screen(&mut self) {
        self.state.apply_customize_settings(
            self.settings.battery_percentage,
            self.settings.clock,
            self.settings.screen_timeout,
            self.settings.auto_power_off_mins,
            self.settings.boot_splash,
            self.settings.game_led,
        );
        // Primera configuración (o RTC muerto < 2020): abrir Date & Time
        // directamente, como slot abre su pantalla de reloj al arrancar.
        let forced_clock = !self.settings.clock_set && self.state.status.year < 2020;
        if forced_clock {
            self.state.route = Route::Clock;
            self.seed_clock();
        } else if self.state.route == Route::Clock {
            // Restaurada desde navigation.toml sin pasar por el efecto
            // Route(Clock) que siembra el picker.
            self.seed_clock();
        }
        if self.settings.boot_splash {
            self.state.enter_splash(Instant::now());
            if forced_clock {
                // enter_splash solo destina a rutas del carrusel; el
                // forzado debe aterrizar en Date & Time tras el splash.
                self.state.splash_destination = Route::Clock;
            }
        }
    }

    fn dispatch(&mut self, action: Action, now: Instant) -> Outcome {
        // Physical volume keys are a system function: they work over every
        // route and every module before its own key handling runs.
        let (effect, from_module) = match action {
            Action::VolumeUp => (Effect::Volume(1), false),
            Action::VolumeDown => (Effect::Volume(-1), false),
            _ => {
                let module = plugin_id(self.state.route);
                if let Some(module) = module {
                    if let Some(handler) = self.modules.get_mut(module) {
                        let ctx = ModuleCtx {
                            state: &self.state,
                            catalog: &self.catalog,
                            paths: &self.paths,
                            backend: self.backend,
                            launch_mode: &self.launch_mode,
                            font: &self.font_name,
                            back_route: self.state.settings_return,
                        };
                        (handler.handle(action, &ctx), true)
                    } else {
                        (self.state.handle(action, &self.catalog, now), false)
                    }
                } else {
                    (self.state.handle(action, &self.catalog, now), false)
                }
            }
        };

        // Módulos no pasan por AppState::handle/apply_effect; hay que aplicar
        // navegación aquí y marcar dirty para que Up/Down respondan al instante.
        let effect = if from_module {
            self.state.dirty = true;
            self.state.apply_effect(effect)
        } else {
            effect
        };

        self.apply_effect(effect, now)
    }

    /// Apply one already-resolved effect. Also used by M+D-pad combos, which
    /// bypass modules and the navigation state machine entirely.
    fn apply_effect(&mut self, effect: Effect, now: Instant) -> Outcome {
        if matches!(effect, Effect::Launch) {
            self.save_navigation_now();
        }

        match effect {
            Effect::None => Outcome::None,
            Effect::Quit => Outcome::Quit,
            Effect::Reset => Outcome::Reset,
            Effect::PowerOff => Outcome::PowerOff,
            Effect::PowerScreen(choice) => {
                self.state.power_modal = Some(choice.index());
                self.power_countdown = countdown_for(choice, now);
                self.state.dirty = true;
                Outcome::None
            }
            Effect::Back | Effect::Home | Effect::Route(_) => {
                if matches!(effect, Effect::Route(Route::Clock)) {
                    self.seed_clock();
                }
                if matches!(effect, Effect::Route(Route::Bluetooth)) && self.state.bt_intent {
                    self.bt_scan();
                }
                if matches!(effect, Effect::Route(Route::Wifi)) {
                    if !self.settings.wifi {
                        self.apply_wifi(true);
                    }
                    // Muestra la pantalla inmediatamente; el scan corre en worker.
                    if self.state.wifi.networks.is_empty() && self.wifi_job.is_none() {
                        self.state.wifi.status = self.wifi_texts().scanning.into();
                    }
                    self.wifi_scan();
                }
                if matches!(effect, Effect::Route(Route::About)) {
                    // Único momento de lectura del espacio SD (`statvfs`
                    // en start-platform): al entrar en About, nunca en bucle.
                    self.state.sd_storage = Some(self.compute_sd_storage());
                }
                self.save_navigation_now();
                self.state.dirty = true;
                Outcome::None
            }
            Effect::Launch => self.launch_request(now, false),
            Effect::Brightness(level) => {
                self.apply_brightness(level);
                Outcome::None
            }
            Effect::Volume(delta) => {
                self.apply_volume(delta);
                Outcome::None
            }
            Effect::ColorTemperature(value) => {
                self.apply_color_temperature(value);
                Outcome::None
            }
            Effect::Saturation(value) => {
                let value = value.min(SATURATION_MAX);
                self.state.saturation = value;
                self.settings.saturation = value;
                self.save_settings();
                self.state.dirty = true;
                Outcome::None
            }
            Effect::Contrast(value) => {
                let value = value.min(CONTRAST_MAX);
                self.state.contrast = value;
                self.settings.contrast = value;
                self.save_settings();
                self.state.dirty = true;
                Outcome::None
            }
            Effect::BatteryPercentage(value) => {
                self.state.battery_percentage = value;
                self.settings.battery_percentage = value;
                self.save_settings();
                self.state.dirty = true;
                Outcome::None
            }
            Effect::Clock(value) => {
                self.state.clock = value;
                self.settings.clock = value;
                self.save_settings();
                self.state.dirty = true;
                Outcome::None
            }
            Effect::ScreenTimeout(value) => {
                self.state.screen_timeout = value;
                self.settings.screen_timeout = value;
                self.last_input_at = now;
                self.save_settings();
                self.state.dirty = true;
                Outcome::None
            }
            Effect::AutoPowerOff(mins) => {
                self.state.auto_power_off_mins = mins;
                self.settings.auto_power_off_mins = mins;
                self.save_settings();
                self.state.dirty = true;
                Outcome::None
            }
            Effect::BootSplash(value) => {
                self.state.boot_splash = value;
                self.settings.boot_splash = value;
                self.save_settings();
                self.state.dirty = true;
                Outcome::None
            }
            Effect::GameLed(value) => {
                self.state.game_led = value;
                self.settings.game_led = value;
                self.save_settings();
                // En la interfaz el LED va siempre encendido.
                if let Err(error) = self.hal.set_work_led(true) {
                    log::warn!("cannot restore work LED in UI: {error}");
                }
                self.state.dirty = true;
                Outcome::None
            }
            Effect::Wifi(on) => {
                self.apply_wifi(on);
                // Encender desde la propia pantalla Wi-Fi lanza el escaneo
                // para poblar la lista bajo el interruptor.
                if on && self.state.route == Route::Wifi {
                    self.wifi_scan();
                }
                Outcome::None
            }
            Effect::Bluetooth(on) => {
                self.apply_bluetooth(on);
                Outcome::None
            }
            Effect::BluetoothScan => {
                self.bt_scan();
                Outcome::None
            }
            Effect::BluetoothActivate => {
                self.bt_activate();
                Outcome::None
            }
            Effect::BluetoothForget => {
                self.bt_forget();
                Outcome::None
            }
            Effect::SetClock(clock) => {
                self.apply_clock(clock);
                Outcome::None
            }
            Effect::SetClockAdjustment(adj) => {
                self.apply_clock_adjustment(adj);
                Outcome::None
            }
            Effect::WifiScan => {
                self.wifi_scan();
                Outcome::None
            }
            Effect::WifiConnect => {
                self.wifi_connect_flow();
                Outcome::None
            }
            Effect::WifiOskBackspace => {
                self.wifi_osk_backspace();
                Outcome::None
            }
            Effect::WifiOskConfirm => {
                self.wifi_osk_confirm();
                Outcome::None
            }
            // X físico (NextUI: ENTER): conecta directamente, sin
            // importar la celda bajo el cursor.
            Effect::WifiOskSubmit => {
                self.wifi_connect_with_password();
                Outcome::None
            }
            Effect::WifiForget => {
                self.wifi_forget();
                Outcome::None
            }
            Effect::StatsToggleFavorite => {
                if let Some(item) = self.selected_carousel_game() {
                    self.state.toggle_favorite(item);
                    if let Err(error) = self.state.save_favorites(&self.paths.userdata) {
                        log::warn!("cannot persist favorites: {error}");
                    }
                    self.state.normalize_carousel_route();
                }
                self.state.dirty = true;
                Outcome::None
            }
            Effect::StatsResetPlaytime => {
                if let Some(item) = self.selected_carousel_game() {
                    self.state
                        .reset_play_seconds(&item.system_tag, &item.rom_path);
                    if let Err(error) = self.state.save_recent(&self.paths.userdata) {
                        log::warn!("cannot persist play stats: {error}");
                    }
                    if let Err(error) = self.state.save_favorites(&self.paths.userdata) {
                        log::warn!("cannot persist favorites: {error}");
                    }
                }
                self.state.dirty = true;
                Outcome::None
            }
            Effect::StatsSetCore(core) => {
                if let Some(item) = self.selected_carousel_game() {
                    self.state
                        .set_game_core(&item.system_tag, &item.rom_path, &core);
                    if let Err(error) = self.state.save_recent(&self.paths.userdata) {
                        log::warn!("cannot persist game core choice: {error}");
                    }
                }
                self.state.dirty = true;
                Outcome::None
            }
            Effect::Wallpaper(choice) => {
                // `AppState::handle_customize` ya sincroniza `state.wallpaper`.
                self.state.wallpaper = choice.clone();
                self.settings.wallpaper = choice.clone();
                self.save_settings();
                self.backdrops.reload_general(
                    &self.paths.sdcard,
                    choice.as_deref(),
                    self.fb.width(),
                    self.fb.height(),
                );
                self.state.dirty = true;
                Outcome::None
            }
        }
    }

    /// Siembra el editor Date & Time (en core) desde el snapshot vivo.
    fn seed_clock(&mut self) {
        // Entrar en Date & Time con hora de red activa re-sincroniza al
        // instante (la cabecera se refresca al llegar el epoch publicado).
        if self.settings.network_time {
            if let Err(error) = self.hal.set_network_time(true) {
                log::warn!("cannot start network time sync on clock entry: {error}");
            }
        }
        let status = &self.state.status;
        let utc_secs = utc_minutes(
            status.year,
            status.month,
            status.day,
            status.hour,
            status.minute,
            status.tz_offset,
        ) * 60;
        let zone = timezone_by_name(status.timezone)
            .unwrap_or_else(|| timezone_by_offset(status.tz_offset));
        let has_saved = self.wifi_has_saved();
        self.state.open_clock_picker(utc_secs, zone, has_saved);
    }

    /// ¿Hay una red Wi-Fi guardada/configurada? Decide si Date & Time
    /// ofrece `Set Automatically` (equivalente al `has_saved` de slot).
    /// Solo cuenta una red real: conectada en la lista, SSID en curso o
    /// configurada en el supplicant (`LIST_NETWORKS` no vacío). La radio
    /// encendida a secas NO cuenta: en una instalación limpia no hay nada
    /// guardado y el camino manual debe quedar disponible sin enmascarar.
    fn wifi_has_saved(&self) -> bool {
        self.state.wifi.networks.iter().any(|n| n.connected)
            || !self.state.wifi.ssid.is_empty()
            || self.hal.wifi_control().has_configured_network()
    }

    fn apply_brightness(&mut self, level: u8) {
        let level = level.min(BRIGHTNESS_MAX);
        match self.hal.set_brightness(level) {
            Ok(()) => {
                self.state.status.brightness = level;
                self.settings.brightness = level;
                self.save_settings();
                self.state.osd.show(
                    OsdKind::Brightness,
                    (level as u16 * 100 / BRIGHTNESS_MAX as u16) as u8,
                    Instant::now(),
                );
            }
            Err(error) => log::error!("cannot set brightness: {error}"),
        }
        self.state.dirty = true;
    }

    /// Valor formateado de la fila SD de About (`42% · 34.1 GB free`),
    /// desde `path_storage_usage` de la plataforma; `--` sin volumen.
    fn compute_sd_storage(&self) -> String {
        let lang = start_ui::i18n::UiLang::current();
        match start_platform::system::path_storage_usage(&self.paths.sdcard) {
            Some((percent, free)) if free != "--" => format!(
                "{percent}% · {} {}",
                free,
                start_ui::i18n::about_free_word(lang)
            ),
            _ => "--".to_string(),
        }
    }

    fn apply_volume(&mut self, delta: i8) {
        let level =
            (self.state.status.volume as i16 + delta as i16).clamp(0, VOLUME_MAX as i16) as u8;
        match self.hal.set_volume(level) {
            Ok(()) => {
                self.state.status.volume = level;
                self.settings.volume = level;
                self.save_settings();
                self.state.osd.show(
                    OsdKind::Volume,
                    (level as u16 * 100 / VOLUME_MAX as u16) as u8,
                    Instant::now(),
                );
            }
            Err(error) => log::error!("cannot set volume: {error}"),
        }
        self.state.dirty = true;
    }

    fn apply_color_temperature(&mut self, value: u8) {
        let value = value.min(COLOR_TEMPERATURE_MAX);
        self.state.status.color_temperature = value;
        self.settings.color_temperature = value;
        self.save_settings();
        self.state
            .osd
            .show(OsdKind::ColorTemperature, value, Instant::now());
        self.state.dirty = true;
    }

    /// User-visible toggle. The intent is persisted immediately; the slow
    /// native work happens in `WifiJob` so the 60 FPS loop never waits for
    /// rfkill, `wlan0`, `wpa_supplicant` or DHCP.
    fn apply_wifi(&mut self, on: bool) {
        self.start_wifi_job(on, true, false);
    }

    fn start_wifi_job(&mut self, on: bool, _announce: bool, force: bool) {
        if self.wifi_job.is_some() {
            return;
        }
        // Repeated presses in the direction already requested are ignored:
        // the intent, not the lagging radio, decides what "same" means.
        if !force && self.settings.wifi == on {
            return;
        }
        self.settings.wifi = on;
        self.state.wifi_intent = on;
        self.save_settings();
        self.state.dirty = true;

        let (tx, rx) = mpsc::channel();
        self.wifi_job = Some(WifiJob::Toggle(rx));
        let control = self.hal.wifi_control();
        let spawned = std::thread::Builder::new()
            .name("start-ui-wifi-toggle".into())
            .spawn(move || {
                let result = control.apply(on);
                let message = match &result {
                    Ok(()) => String::new(),
                    Err(error) => error.to_string(),
                };
                let _ = tx.send(WifiJobMsg::ToggleDone {
                    on,
                    ok: result.is_ok(),
                    message,
                });
            });
        if let Err(error) = spawned {
            self.wifi_job = None;
            log::warn!("cannot start Wi-Fi worker: {error}");
        }
    }

    fn apply_bluetooth(&mut self, on: bool) {
        // La intención es lo persistido y lo que siguen los toggles; el
        // estado real llega por snapshot (atómico del worker).
        self.state.bt_intent = on;
        match self.hal.set_bluetooth(on) {
            Ok(()) => {
                self.state.status.bluetooth = Some(on);
                self.settings.bluetooth = on;
                self.save_settings();
                // Encender desde la propia pantalla Bluetooth escanea.
                if on && self.state.route == Route::Bluetooth {
                    self.bt_scan();
                }
            }
            Err(error) => log::error!("cannot switch Bluetooth: {error}"),
        }
        self.state.dirty = true;
    }

    /// Refresco ligero de los contadores BT de cabecera (sin escaneo ni
    /// tocar la lista mostrada): `bt_list` en worker publica conectados/
    /// audio al instante vía `managed_to_core`, y `poll_bt_job` fuerza el
    /// snapshot al llegar. Se dispara cuando el reescaneo evdev detecta
    /// que apareció/desapareció un mando (reconectar/apagar el pad fuera
    /// del menú ya no deja el icono rancio hasta entrar en Bluetooth).
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub fn refresh_bt_counters(&mut self) {
        if self.bt_job.is_some() || !self.state.bt_intent {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.bt_job = Some(BtJob::Refresh(rx));
        let control = self.hal.bluetooth_control();
        let spawned = std::thread::Builder::new()
            .name("startui-bt-refresh".to_string())
            .spawn(move || {
                let (devices, ok, message) = match control.list() {
                    Ok(devices) => (devices, true, String::new()),
                    Err(error) => (Vec::new(), false, error.to_string()),
                };
                let _ = tx.send(BtJobMsg::Done {
                    devices,
                    ok,
                    message,
                });
            });
        if let Err(error) = spawned {
            self.bt_job = None;
            log::warn!("cannot start BT refresh worker: {error}");
        }
    }

    /// Escaneo BT (~10 s en worker, patrón `WifiJob::Scan`): la lista se
    /// deduplica por dirección y se ordena conectados→emparejados→RSSI.
    fn bt_scan(&mut self) {
        if self.bt_job.is_some() || !self.state.bt_intent {
            return;
        }
        self.state.bluetooth.job = start_core::BtJobState::Scanning;
        if self.state.bluetooth.devices.is_empty() {
            self.state.bluetooth.status = "Scanning...".into();
        }
        self.state.dirty = true;
        let (tx, rx) = mpsc::channel();
        self.bt_job = Some(BtJob::Scan(rx));
        let control = self.hal.bluetooth_control();
        let spawned = std::thread::Builder::new()
            .name("startui-bt-scan".to_string())
            .spawn(move || {
                let (devices, ok, message) = match control.scan() {
                    Ok(devices) => (devices, true, String::new()),
                    Err(error) => (Vec::new(), false, error.to_string()),
                };
                let _ = tx.send(BtJobMsg::Done {
                    devices,
                    ok,
                    message,
                });
            });
        if let Err(error) = spawned {
            self.bt_job = None;
            self.state.bluetooth.job = start_core::BtJobState::Idle;
            log::warn!("cannot start BT scan worker: {error}");
        }
    }

    /// A sobre un dispositivo: desconectar si está conectado, conectar si
    /// está emparejado, emparejar+conectar si es nuevo.
    fn bt_activate(&mut self) {
        if self.bt_job.is_some() {
            return;
        }
        let Some(device) = self
            .state
            .bluetooth
            .device_at(self.state.bluetooth.sel)
            .cloned()
        else {
            return;
        };
        self.state.bluetooth.job = start_core::BtJobState::Working;
        self.state.bluetooth.status = if device.connected {
            "Disconnecting...".into()
        } else if device.paired {
            "Connecting...".into()
        } else {
            "Pairing...".into()
        };
        self.state.dirty = true;
        let (tx, rx) = mpsc::channel();
        self.bt_job = Some(BtJob::Work(rx));
        let control = self.hal.bluetooth_control();
        let address = device.address.clone();
        let spawned = std::thread::Builder::new()
            .name("startui-bt-activate".to_string())
            .spawn(move || {
                let result = if device.connected {
                    control.disconnect(&address)
                } else if device.paired {
                    control.connect(&address)
                } else {
                    control.pair_connect(&address)
                };
                let (devices, ok, message) = match result {
                    Ok(devices) => (devices, true, String::new()),
                    Err(error) => (Vec::new(), false, error.to_string()),
                };
                let _ = tx.send(BtJobMsg::Done {
                    devices,
                    ok,
                    message,
                });
            });
        if let Err(error) = spawned {
            self.bt_job = None;
            self.state.bluetooth.job = start_core::BtJobState::Idle;
            log::warn!("cannot start BT activate worker: {error}");
        }
    }

    /// X sobre un emparejado: olvidar (`RemoveDevice`, borra el bonding).
    fn bt_forget(&mut self) {
        if self.bt_job.is_some() {
            return;
        }
        let Some(device) = self
            .state
            .bluetooth
            .device_at(self.state.bluetooth.sel)
            .cloned()
        else {
            return;
        };
        self.state.bluetooth.job = start_core::BtJobState::Working;
        self.state.bluetooth.status = "Forgetting...".into();
        self.state.dirty = true;
        let (tx, rx) = mpsc::channel();
        self.bt_job = Some(BtJob::Work(rx));
        let control = self.hal.bluetooth_control();
        let address = device.address.clone();
        let spawned = std::thread::Builder::new()
            .name("startui-bt-forget".to_string())
            .spawn(move || {
                let (devices, ok, message) = match control.forget(&address) {
                    Ok(devices) => (devices, true, String::new()),
                    Err(error) => (Vec::new(), false, error.to_string()),
                };
                let _ = tx.send(BtJobMsg::Done {
                    devices,
                    ok,
                    message,
                });
            });
        if let Err(error) = spawned {
            self.bt_job = None;
            self.state.bluetooth.job = start_core::BtJobState::Idle;
            log::warn!("cannot start BT forget worker: {error}");
        }
    }

    fn poll_bt_job(&mut self) {
        let Some(job) = self.bt_job.take() else {
            return;
        };
        let silent = matches!(job, BtJob::Refresh(_));
        let rx = match &job {
            BtJob::Scan(rx) | BtJob::Work(rx) | BtJob::Refresh(rx) => rx,
        };
        match rx.try_recv() {
            Ok(BtJobMsg::Done {
                devices,
                ok,
                message,
            }) => {
                self.state.bluetooth.job = start_core::BtJobState::Idle;
                // Refresh (`silent`): los contadores ya los publicó
                // `bt_list` en el worker; aquí solo se fuerza el snapshot
                // de abajo para que la cabecera pinte el icono nuevo.
                if ok && !silent {
                    let mut devices = devices;
                    start_core::sort_bt_devices(&mut devices);
                    let len = devices.len();
                    self.state.bluetooth.devices = devices;
                    if self.state.bluetooth.sel > len {
                        self.state.bluetooth.sel = len;
                    }
                    if self.state.bluetooth.scroll >= len && len > 0 {
                        self.state.bluetooth.scroll = len - 1;
                    }
                    self.state.bluetooth.status = message;
                } else {
                    self.state.bluetooth.status = message;
                }
                let mut snap = self.hal.snapshot();
                snap.color_temperature = self.settings.color_temperature;
                snap.clock_24h = self.settings.clock_24h;
                self.state.status = snap;
                self.state.dirty = true;
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.bt_job = Some(job);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.state.bluetooth.job = start_core::BtJobState::Idle;
                self.state.bluetooth.status = "Bluetooth operation failed".into();
                self.state.dirty = true;
            }
        }
    }

    fn apply_clock(&mut self, clock: start_core::ClockSettings) {
        match self.hal.set_clock(clock) {
            Ok(()) => {
                self.state.status.year = clock.year;
                self.state.status.month = clock.month;
                self.state.status.day = clock.day;
                self.state.status.hour = clock.hour;
                self.state.status.minute = clock.minute;
                self.state.status.tz_offset = clock.tz_offset;
                self.state.status.timezone = clock.zone;
                self.state.status.time_valid = clock.valid();
                self.settings.tz_offset = clock.tz_offset;
                self.settings.timezone = Some(clock.zone.to_string());
                self.settings.clock_set = true;
                self.settings.last_known_utc = Some(clock.utc_secs());
                capture_rtc1_witness(&mut self.settings);
                self.save_settings();
                // Snapshot inmediato: la cabecera refleja la nueva hora y
                // zona en este mismo frame, sin esperar al tick de 1 s.
                let mut snap = self.hal.snapshot();
                snap.color_temperature = self.settings.color_temperature;
                snap.clock_24h = self.settings.clock_24h;
                self.state.status = snap;
            }
            Err(error) => log::error!("cannot set clock: {error}"),
        }
        self.state.dirty = true;
    }

    /// Aplica la confirmación de Date & Time: formato 12/24 h y preferencia
    /// NTP siempre; la hora manual solo si no hay hora de red (con red activa
    /// el ajuste por delta ya trae el "ahora" y no se toca el reloj).
    fn apply_clock_adjustment(&mut self, adj: ClockAdjustment) {
        self.state.clock_24h = adj.clock_24h;
        self.settings.clock_24h = adj.clock_24h;
        let network_changed = adj
            .network_time
            .is_some_and(|on| on != self.settings.network_time);
        if let Some(on) = adj.network_time {
            self.settings.network_time = on;
            self.state.network_time = on;
        }
        if adj.network_time == Some(true) {
            self.settings.clock_set = true;
            if let Some(zone) = timezone_by_name(adj.clock.zone) {
                self.settings.tz_offset = adj.clock.tz_offset;
                self.settings.timezone = Some(adj.clock.zone.to_string());
                if let Err(error) = self.hal.set_timezone(*zone) {
                    log::warn!("cannot apply timezone: {error}");
                }
            }
            self.settings.last_known_utc = Some(adj.clock.utc_secs());
            capture_rtc1_witness(&mut self.settings);
            self.save_settings();
            if let Err(error) = self.hal.set_network_time(true) {
                log::warn!("cannot start network time sync: {error}");
            }
            let mut snap = self.hal.snapshot();
            snap.color_temperature = self.settings.color_temperature;
            snap.clock_24h = self.settings.clock_24h;
            self.state.status = snap;
        } else {
            self.apply_clock(adj.clock);
            if network_changed {
                if let Err(error) = self.hal.set_network_time(false) {
                    log::warn!("cannot stop network time sync: {error}");
                }
            }
        }
        self.state.dirty = true;
    }

    /// Textos Wi-Fi localizados según el idioma actual (detectado una sola
    /// vez desde el entorno). El worker de conexión captura esta copia
    /// antes del spawn para componer sus mensajes ya localizados.
    fn wifi_texts(&self) -> start_ui::i18n::WifiTexts {
        start_ui::i18n::wifi_texts(start_ui::i18n::UiLang::current())
    }

    fn wifi_scan(&mut self) {
        if !self.settings.wifi {
            self.apply_wifi(true);
        }
        if self.wifi_job.is_some() {
            return;
        }
        self.state.wifi.job = start_core::WifiJobState::Scanning;
        if self.state.wifi.networks.is_empty() {
            self.state.wifi.status = self.wifi_texts().scanning.into();
        }
        self.state.dirty = true;
        let (tx, rx) = std::sync::mpsc::channel();
        self.wifi_job = Some(WifiJob::Scan(rx));
        let control = self.hal.wifi_control();
        std::thread::spawn(move || {
            // Asegurar el demonio ANTES de abrir el socket, con un
            // reintento: en una instalación limpia `wifi = true` es solo la
            // intención guardada; el supplicant puede no estar corriendo
            // todavía (arranque en frío) y `open()` fallaría para siempre
            // sin este paso. Cada etapa lleva su propio error visible.
            let scanned: Result<Vec<wpa_ctrl::ScanResult>, String> = (|| {
                if let Err(first) = control.ensure_supplicant() {
                    std::thread::sleep(Duration::from_millis(250));
                    control
                        .ensure_supplicant()
                        .map_err(|second| format!("ensure_supplicant: {first}; retry: {second}"))?;
                }
                let mut ctrl =
                    wpa_ctrl::WpaCtrl::open().map_err(|error| format!("open: {error}"))?;
                ctrl.scan(Duration::from_secs(15))
                    .map_err(|error| error.to_string())
            })();
            let results = match scanned {
                Ok(results) => results,
                Err(message) => {
                    log::warn!("wifi scan failed: {message}");
                    let _ = tx.send(WifiJobMsg::ScanDone {
                        networks: Vec::new(),
                        message,
                    });
                    return;
                }
            };
            let mut nets: Vec<start_core::WifiNetwork> = Vec::new();
            for scan in results {
                let signal = ((scan.signal + 100).clamp(0, 70) * 100 / 70) as u8;
                let secured = scan.flags.contains("WPA")
                    || scan.flags.contains("WEP")
                    || scan.flags.contains("SAE");
                if let Some(net) = nets.iter_mut().find(|n| n.ssid == scan.ssid) {
                    if signal > net.signal {
                        net.signal = signal;
                        net.secured = secured;
                        net.frequency = Some(scan.frequency);
                        net.flags = scan.flags.clone();
                    }
                } else {
                    nets.push(start_core::WifiNetwork {
                        ssid: scan.ssid,
                        signal,
                        secured,
                        connected: false,
                        frequency: Some(scan.frequency),
                        flags: scan.flags,
                    });
                }
            }
            let current = wpa_ctrl::WpaCtrl::open()
                .ok()
                .and_then(|ctrl| ctrl.status().ok())
                .map(|status| status.ssid().to_string())
                .unwrap_or_default();
            for net in &mut nets {
                net.connected = !current.is_empty() && net.ssid == current;
            }
            nets.sort_by(|a, b| {
                b.connected
                    .cmp(&a.connected)
                    .then(b.signal.cmp(&a.signal))
                    .then(a.ssid.cmp(&b.ssid))
            });
            let _ = tx.send(WifiJobMsg::ScanDone {
                networks: nets,
                message: String::new(),
            });
        });
    }

    fn wifi_connect_flow(&mut self) {
        if self.state.route == start_core::Route::WifiPassword {
            self.wifi_connect_with_password();
            return;
        }
        let Some(net) = self
            .state
            .wifi
            .sel
            .checked_sub(1)
            .and_then(|index| self.state.wifi.networks.get(index))
            .cloned()
        else {
            return;
        };
        self.state.wifi.ssid = net.ssid.clone();
        if net.connected {
            self.open_wifi_info(&net);
            return;
        }
        if net.secured {
            self.state.wifi.password.clear();
            self.state.wifi.osk_row = 0;
            self.state.wifi.osk_col = 0;
            self.state.wifi.layout = start_core::WifiOskLayout::Lower;
            self.state.wifi.show_password = false;
            self.state.wifi.status.clear();
            self.state.push_nav();
            self.state.overlay = start_core::Overlay::None;
            self.state.route = start_core::Route::WifiPassword;
            self.state.dirty = true;
        } else {
            self.wifi_connect_open(&net.ssid);
        }
    }

    fn open_wifi_info(&mut self, net: &start_core::WifiNetwork) {
        let net = net.clone();
        // Open the screen immediately with the last known values. IP, MAC and
        // gateway come from RTM_* and are fetched in the worker, never here.
        self.state.wifi.info = start_core::state::WifiInfo {
            ssid: net.ssid.clone(),
            ip: String::new(),
            mac: String::new(),
            gateway: String::new(),
            signal: net.signal,
            secured: net.secured,
        };
        self.state.push_nav();
        self.state.overlay = start_core::Overlay::None;
        self.state.route = start_core::Route::WifiInfo;
        self.state.dirty = true;
        if self.wifi_job.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.wifi_job = Some(WifiJob::Info(rx));
        std::thread::spawn(move || {
            let link = netlink::interface_info(wpa_ctrl::IFACE).unwrap_or_default();
            // Netlink owns IP/MAC/gateway; the scan row owns SSID/signal.
            let info = start_core::state::WifiInfo {
                ssid: net.ssid.clone(),
                ip: link.ip,
                mac: link.mac,
                gateway: link.gateway,
                signal: net.signal,
                secured: net.secured,
            };
            let _ = tx.send(WifiJobMsg::InfoDone { info });
        });
    }

    fn wifi_forget(&mut self) {
        let ssid = self.state.wifi.info.ssid.clone();
        if ssid.is_empty() || self.wifi_job.is_some() {
            return;
        }
        self.state.wifi.status = self.wifi_texts().forgetting.into();
        let _ = self.state.pop_nav(); // back to the Wi-Fi list right away
        self.state.dirty = true;
        let (tx, rx) = mpsc::channel();
        self.wifi_job = Some(WifiJob::Forget(rx));
        std::thread::spawn(move || {
            let result = wpa_ctrl::WpaCtrl::forget(&ssid);
            let message = match &result {
                Ok(()) => String::new(),
                Err(error) => error.to_string(),
            };
            let _ = tx.send(WifiJobMsg::ForgetDone {
                ssid,
                ok: result.is_ok(),
                message,
            });
        });
    }

    /// Flags anunciados por el AP elegido en el último escaneo: deciden
    /// WPA2 / transición WPA2+SAE / SAE-only al conectar.
    fn wifi_flags_for(&self, ssid: &str) -> String {
        self.state
            .wifi
            .networks
            .iter()
            .find(|n| n.ssid == ssid)
            .map(|n| n.flags.clone())
            .unwrap_or_default()
    }

    fn wifi_connect_open(&mut self, ssid: &str) {
        let flags = self.wifi_flags_for(ssid);
        self.wifi_connect_async(ssid.to_string(), None, flags);
    }

    fn wifi_connect_with_password(&mut self) {
        let ssid = self.state.wifi.ssid.clone();
        let flags = self.wifi_flags_for(&ssid);
        let pass = self.state.wifi.password.clone();
        self.wifi_connect_async(ssid, Some(pass), flags);
    }

    fn wifi_connect_async(&mut self, ssid: String, password: Option<String>, flags: String) {
        if self.wifi_job.is_some() {
            return;
        }
        self.state.wifi.job = start_core::WifiJobState::Connecting;
        // Localizar ANTES del spawn: el worker compone sus mensajes con
        // esta misma copia (nada de literales en un solo idioma).
        let texts = self.wifi_texts();
        self.state.wifi.status = texts.connecting.into();
        self.state.dirty = true;
        let (tx, rx) = mpsc::channel();
        self.wifi_job = Some(WifiJob::Connect(rx));
        std::thread::spawn(move || {
            let outcome: Result<(), String> = (|| {
                // The native controller removes only saved networks with the
                // same SSID, quotes SSID/PSK correctly and polls STATUS
                // until the full deadline (events wake the slices early).
                // The association budget is 15 s: after a re-added network
                // the RTW scan alone takes ~4.2 s before auth/assoc/EAPOL.
                let connected = wpa_ctrl::WpaCtrl::connect(
                    &ssid,
                    password.as_deref(),
                    &flags,
                    Duration::from_secs(15),
                )
                .map_err(|error| error.to_string())?;
                if !connected {
                    return Err(texts.could_not_associate.into());
                }
                let _ = wpa_ctrl::start_dhcp();
                if !wpa_ctrl::wait_for_ip(Duration::from_secs(5)) {
                    return Err(texts.no_ip.into());
                }
                Ok(())
            })();
            // Cada intento queda en el log con SSID y etapa/`wpa_state` del
            // error; la contraseña jamás se registra.
            let (ok, message) = match outcome {
                Ok(()) => {
                    log::info!("wifi connect ok ssid={ssid}");
                    (true, texts.connected.into())
                }
                Err(error) => {
                    log::warn!("wifi connect failed ssid={ssid}: {error}");
                    (false, format!("{}: {error}", texts.connection_failed))
                }
            };
            let _ = tx.send(WifiJobMsg::ConnectDone { ok, ssid, message });
        });
    }

    fn wifi_osk_backspace(&mut self) {
        // B = DEL (NextUI): con la pila vacía no hace nada; salir del
        // teclado es Y/Menu (EXIT), no un B sobre texto vacío.
        self.state.wifi.password.pop();
        self.state.dirty = true;
    }

    fn wifi_osk_confirm(&mut self) {
        let key = self.state.wifi_key_at();
        match key {
            start_core::WifiOskKey::Char(c) => self.state.wifi.password.push(c),
            start_core::WifiOskKey::Space => self.state.wifi.password.push(' '),
            start_core::WifiOskKey::Backspace => {
                self.state.wifi.password.pop();
            }
            start_core::WifiOskKey::Shift => {
                self.state.wifi.layout = match self.state.wifi.layout {
                    start_core::WifiOskLayout::Lower => start_core::WifiOskLayout::Upper,
                    start_core::WifiOskLayout::Upper => start_core::WifiOskLayout::Special,
                    start_core::WifiOskLayout::Special => start_core::WifiOskLayout::Lower,
                };
            }
            start_core::WifiOskKey::Enter => {
                self.wifi_connect_with_password();
                return;
            }
        }
        self.state.dirty = true;
    }

    fn save_settings(&mut self) {
        let job = PersistJob::Settings {
            settings: self.settings.clone(),
            userdata: self.paths.userdata.clone(),
        };
        if let Some(tx) = &self.persist_tx {
            let _ = tx.try_send(job);
        } else {
            // Fallback: escritorio sin hilo escritor.
            if let Err(error) = self.settings.save(&self.paths.userdata) {
                log::warn!("cannot persist settings: {error}");
            }
        }
    }

    /// Vuelca una posición de navegación (escritura atómica diferida con
    /// `sync_data`) y la recuerda como última guardada.
    fn save_navigation(&mut self, nav: &Navigation) {
        let job = PersistJob::Navigation {
            nav: *nav,
            userdata: self.paths.userdata.clone(),
        };
        if let Some(tx) = &self.persist_tx {
            let _ = tx.try_send(job);
        } else {
            // Fallback: escritorio sin hilo escritor.
            if let Err(error) = nav.save(&self.paths.userdata) {
                log::warn!("cannot persist navigation: {error}");
            }
        }
        self.last_saved_navigation = *nav;
        self.navigation_change_since = None;
    }

    /// Guarda ya la pantalla/contexto actuales, encolando al hilo escritor.
    fn save_navigation_now(&mut self) {
        let nav = self.state.navigation();
        self.save_navigation(&nav);
    }

    /// Vacía la cola de persistencia: espera a que el hilo escritor termine
    /// los trabajos encolados. Se llama desde `save_before_power` para
    /// garantizar que no hay escrituras pendientes antes del volcado final
    /// con `sync_all`.
    fn flush_persistence(&mut self) {
        // Sincronizar trabajos pendientes sin cerrar el hilo escritor:
        // 1. Crear un canal oneshot para esperar confirmación.
        // 2. Enviar PersistJob::Flush(tx) al hilo escritor.
        // 3. Esperar la respuesta (bloqueante con timeout corto).
        if let Some(tx) = &self.persist_tx {
            let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
            let _ = tx.try_send(PersistJob::Flush(done_tx));
            // Esperar confirmación hasta 100ms; si el hilo está vivo responderá rápido.
            let _ = done_rx.recv_timeout(std::time::Duration::from_millis(100));
        }
    }

    /// Volcado garantizado antes de apagar/reiniciar: última pantalla con
    /// su contexto y la pantalla fijada, ambos de forma atómica (el
    /// `sync` final lo hace `system::perform` antes de cortar).
    pub fn save_before_power(&mut self) {
        self.settings.pinned_screen = self.state.pinned_route;
        // Último instante bueno conocido: nunca perder el avance del reloj (ni el de un SNTP recién aplicado) al apagar.
        let status = &self.state.status;
        let now_utc = utc_minutes(
            status.year,
            status.month,
            status.day,
            status.hour,
            status.minute,
            status.tz_offset,
        ) * 60;
        let synced = start_platform::network_synced_utc();
        let best = now_utc.max(synced);
        // Un epoch SNTP fresco consumido en esta sesión fue aplicado al reloj de sistema: manda sobre el `last_known` guardado aunque sea menor (corrección hacia atrás de un reloj adelantado, sin quedar atrapado por el `max()` monótono de abajo).
        let sntp_fresh = synced > 0 && synced == self.synced_consumed;
        if sntp_fresh || best > self.settings.last_known_utc.unwrap_or(0) {
            self.settings.last_known_utc = Some(best);
        }
        // Siempre recapturar el testigo al apagar: el par guardado debe
        // quedar emparejado con este instante también si `best` no superó
        // al último conocido (p. ej. truncamiento a minuto tras un restore).
        capture_rtc1_witness(&mut self.settings);
        // Refrescar el RTC hardware (PCF8563) con el mejor instante conocido antes de cortar: al reiniciar, `hwclock -u -s` de BaseOS cargará la hora correcta sin esperar a la sesión.
        if best > 0 {
            let clock = ClockSettings::from_utc_secs(best, self.settings.timezone());
            if let Err(error) = self.hal.set_clock(clock) {
                log::warn!("cannot refresh RTC before power: {error}");
            }
        }
        // Vaciar cola de persistencia diferida antes del volcado síncrono.
        self.flush_persistence();
        self.save_navigation_now();
        self.save_settings();
        // Una vez guardados, vaciar de nuevo para garantizar que los trabajos
        // recién encolados (de save_navigation/save_settings) sean persistidos
        // con `sync_all` antes del corte.
        self.flush_persistence();
    }

    fn selected_carousel_game(&self) -> Option<RecentGame> {
        match self.state.route {
            Route::Games => {
                let system = self.state.selected_system(&self.catalog)?;
                let game = self.state.selected_game(&self.catalog)?;
                Some(RecentGame {
                    system_tag: system.tag.clone(),
                    rom_path: game.path.clone(),
                    name: game.name.clone(),
                    play_seconds: 0,
                    core: None,
                })
            }
            Route::AllGames => {
                let (system, game) = self.state.selected_all_game(&self.catalog)?;
                Some(RecentGame {
                    system_tag: system.tag.clone(),
                    rom_path: game.path.clone(),
                    name: game.name.clone(),
                    play_seconds: 0,
                    core: None,
                })
            }
            Route::Favorites => self
                .state
                .favorite_games
                .get(self.state.favorite_sel)
                .cloned(),
            Route::RecentGames => self.state.selected_recent().cloned(),
            _ => None,
        }
    }

    /// Si el juego guarda un core elegido en el panel de estadísticas
    /// y ese fichero está entre los cores disponibles del sistema, el
    /// plan `Player` lo usa en vez del mapeo por tag de la configuración.
    fn apply_core_override(
        &self,
        plan: LaunchPlan,
        system: &start_core::System,
        game: &start_core::Game,
    ) -> LaunchPlan {
        let LaunchPlan::Player { core, rom } = &plan else {
            return plan;
        };
        let Some(meta_core) = self
            .state
            .game_meta(&system.tag, &game.path)
            .and_then(|g| g.core.clone())
        else {
            return plan;
        };
        let available = start_core::available_cores(
            &system.tag,
            self.config.core_for_tag(&system.tag),
            &self.paths.cores,
        );
        let found = available.iter().find(|path| {
            path.file_name()
                .map(|name| start_core::clean_core_name(&name.to_string_lossy()))
                .is_some_and(|clean| clean == meta_core)
        });
        match found {
            Some(path) if path != core => LaunchPlan::Player {
                core: path.clone(),
                rom: rom.clone(),
            },
            _ => plan,
        }
    }

    fn launch_request(&mut self, now: Instant, clear_resume: bool) -> Outcome {
        let (system, game) = if matches!(self.state.route, Route::RecentGames | Route::Favorites) {
            let recent = if self.state.route == Route::Favorites {
                self.state
                    .favorite_games
                    .get(self.state.favorite_sel)
                    .cloned()
            } else {
                self.state.selected_recent().cloned()
            };
            let Some(recent) = recent else {
                return Outcome::None;
            };
            let Some(system) = self
                .catalog
                .systems
                .iter()
                .find(|s| s.tag == recent.system_tag)
                .cloned()
            else {
                self.launch_failed("system not found for recent game", now);
                return Outcome::None;
            };
            let game = start_core::Game {
                name: recent.name.clone(),
                path: recent.rom_path.clone(),
            };
            (system, game)
        } else if self.state.route == Route::AllGames {
            let Some((system, game)) = self.state.selected_all_game(&self.catalog) else {
                return Outcome::None;
            };
            (system.clone(), game.clone())
        } else {
            let Some(system) = self.state.selected_system(&self.catalog).cloned() else {
                return Outcome::None;
            };
            let Some(game) = self.state.selected_game(&self.catalog).cloned() else {
                return Outcome::None;
            };
            (system, game)
        };

        if clear_resume {
            #[cfg(feature = "device")]
            if let Err(e) = start_player::clear_resume(&system.tag, &game.path) {
                log::warn!("cannot clear resume for {}: {e}", game.name);
            }
            #[cfg(not(feature = "device"))]
            if let Err(e) = start_core::clear_resume(&system.tag, &game.path) {
                log::warn!("cannot clear resume for {}: {e}", game.name);
            }
        }

        // Actualiza historial de recientes: primero, sin duplicados, max 10.
        self.state.push_recent(&system.tag, &game.path, &game.name);
        let _ = self.state.save_recent(&self.paths.userdata);

        match resolve(&self.config, &self.paths, &system, &game) {
            Ok(plan) => {
                let plan = self.apply_core_override(plan, &system, &game);
                let core_name = match &plan {
                    LaunchPlan::Player { core, .. } => {
                        start_core::clean_core_name(&core.to_string_lossy())
                    }
                    LaunchPlan::Pak { script, .. } => {
                        start_core::clean_core_name(&script.to_string_lossy())
                    }
                    LaunchPlan::Mock { .. } => "MOCK".to_string(),
                    LaunchPlan::Command { program, .. } => {
                        start_core::clean_core_name(&program.to_string_lossy())
                    }
                };
                let mut env = self.paths.child_env();
                for (key, value) in &self.config.launcher.env {
                    env.push((key.clone(), value.clone()));
                }
                let log = if self.config.launcher.log {
                    Some(self.paths.logs.join("launch.log"))
                } else {
                    None
                };
                self.active_launch = Some(ActiveLaunch {
                    system_tag: system.tag.clone(),
                    rom_path: game.path.clone(),
                    game_name: game.name.clone(),
                    core_name: core_name.clone(),
                    started_at: now,
                });
                Outcome::Launch(Box::new(LaunchRequest {
                    plan,
                    env,
                    log,
                    game: game.name,
                    system: system.tag,
                    rom_path: game.path,
                    core_name,
                }))
            }
            Err(error) => {
                self.launch_failed(&error.to_string(), now);
                Outcome::None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use start_core::{
        BatteryPercentage, Catalog, Config, UserSettings, MENU_BLUETOOTH, MENU_CUSTOMIZE,
        MENU_POWER_OFF, MENU_RESET, MENU_SETTINGS, MENU_WIFI, POWER_HOLD, POWER_RELEASE_GUARD,
    };
    use start_gfx::TextRenderer;
    use start_platform::MockHal;

    fn session() -> (tempfile::TempDir, Session) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mut session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        // Tests drive Wi-Fi explicitly; boot reconciliation is covered on its own.
        session.wifi_startup_pending = false;
        (dir, session)
    }

    /// Drain the async `WifiJob` the same way a 60 FPS loop does.
    fn settle_wifi(session: &mut Session, now: Instant) {
        for _ in 0..20 {
            session.tick(now);
            if session.wifi_job.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("Wi-Fi worker did not finish");
    }

    #[test]
    fn fresh_install_defaults_to_balanced_brightness() {
        let (_dir, session) = session();
        assert_eq!(session.settings.brightness, DEFAULT_BRIGHTNESS);
        assert_eq!(DEFAULT_BRIGHTNESS, 5);
    }

    #[test]
    fn rom_tree_refresh_picks_up_added_and_deleted_roms() {
        let dir = tempfile::tempdir().unwrap();
        let nes = dir.path().join("Roms/Nintendo (NES)");
        std::fs::create_dir_all(&nes).unwrap();
        let game = nes.join("Game.nes");
        let other = nes.join("Other.nes");
        std::fs::write(&game, b"x").unwrap();
        std::fs::write(&other, b"x").unwrap();

        let mut config = Config::default();
        config.paths.sdcard = dir.path().to_path_buf();
        config.paths.userdata = dir.path().join("userdata");
        let paths = config.resolved();
        let options = ScanOptions {
            roms: paths.roms.clone(),
            emus: paths.emus.clone(),
            system: paths.system.clone(),
            platform: paths.platform.clone(),
            system_order: config.cores.keys().cloned().collect(),
            strict: false,
        };
        let catalog = start_launcher::scan(&options).unwrap();
        assert_eq!(catalog.total_games(), 2);

        let mut session = Session::new(
            config,
            paths,
            catalog,
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        session.wifi_startup_pending = false;
        session.state.route = Route::Games;

        let entry = |path: &std::path::Path, name: &str| RecentGame {
            system_tag: "NES".to_string(),
            rom_path: path.to_path_buf(),
            name: name.to_string(),
            play_seconds: 0,
            core: None,
        };

        // Alta en caliente: la ROM nueva aparece sin reiniciar.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(nes.join("New.nes"), b"x").unwrap();
        session.refresh_rom_tree();
        assert_eq!(session.catalog.total_games(), 3);
        let names: Vec<&str> = session
            .catalog
            .games(0)
            .iter()
            .map(|g| g.name.as_str())
            .collect();
        assert_eq!(names, ["Game", "New", "Other"]);

        // Seleccionada y referenciada en recientes/favoritos: `Other`.
        session.state.game_sel = 2;
        session.state.recent_games = vec![entry(&game, "Game"), entry(&other, "Other")];
        session.state.recent_sel = 1;
        session.state.favorite_games = vec![entry(&other, "Other")];
        session.state.favorite_sel = 0;

        // Baja en caliente: desaparece de la lista, se podan recientes y
        // favoritos, y los índices quedan acotados sin pánico.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::remove_file(&other).unwrap();
        session.refresh_rom_tree();
        assert_eq!(session.catalog.total_games(), 2);
        assert_eq!(session.state.game_sel, 1);
        assert_eq!(
            session.state.selected_game(&session.catalog).unwrap().name,
            "New"
        );
        assert_eq!(session.state.recent_games.len(), 1);
        assert_eq!(session.state.recent_games[0].rom_path, game);
        assert_eq!(session.state.recent_sel, 0);
        assert!(session.state.favorite_games.is_empty());
        assert_eq!(session.state.favorite_sel, 0);
    }

    #[test]
    fn clock_wiped_and_believable_match_slot_bounds() {
        let known = 1_700_000_123i64;
        // wiped(): nunca fijado (<2020) o >120 s por detrás de lo conocido.
        assert!(clock_wiped(CLOCK_FLOOR - 1, known));
        assert!(clock_wiped(known - 121, known));
        assert!(!clock_wiped(known - 120, known));
        assert!(!clock_wiped(known, known));
        assert!(!clock_wiped(known + 3600, known));
        // believable(): >=2020 y nunca >120 s hacia atrás.
        assert!(!clock_believable(CLOCK_FLOOR - 1, None));
        assert!(clock_believable(CLOCK_FLOOR, None));
        assert!(clock_believable(known - 120, Some(known)));
        assert!(!clock_believable(known - 121, Some(known)));
        assert!(clock_believable(known + 5, Some(known)));
        assert!(!clock_believable(0, None));
    }

    #[test]
    fn compute_restored_utc_only_when_wiped_and_exact_seconds() {
        // Instante de memoria con segundos no alineados a minuto: la
        // restauración debe devolverlo exacto, sin truncar.
        let last = 1_700_000_123i64;
        // Reloj sano del kernel sin testigo guardado: manda aunque rtc1
        // vaya muy por delante (deriva rápida del oscilador interno).
        assert_eq!(
            compute_restored_utc(last + 10, Some(last), Some((last + 7200) as u64), None),
            None
        );
        assert_eq!(
            compute_restored_utc(
                last + 3600,
                Some(last),
                Some((last + 3600 + 962) as u64),
                None
            ),
            None
        );
        // Dentro de la tolerancia de 120 s por detrás: tampoco se toca.
        assert_eq!(
            compute_restored_utc(last - 60, Some(last), None, None),
            None
        );
        assert_eq!(
            compute_restored_utc(last - 120, Some(last), None, None),
            None
        );
        // Wiped (>120 s por detrás o época de fábrica): epoch exacto.
        assert_eq!(
            compute_restored_utc(last - 121, Some(last), None, None),
            Some(last as u64)
        );
        assert_eq!(
            compute_restored_utc(last - 3600, Some(last), Some((last + 7200) as u64), None),
            Some(last as u64)
        );
        assert_eq!(
            compute_restored_utc(1_000_000, Some(last), Some((last + 7200) as u64), None),
            Some(last as u64)
        );
        assert_eq!(last % 60, 23, "el caso usa segundos no triviales");
        // Sin memoria no hay restauración posible, haya o no testigo.
        assert_eq!(
            compute_restored_utc(last, None, Some(1_800_000_000), Some(1_700_000_000)),
            None
        );
        assert_eq!(compute_restored_utc(0, None, None, None), None);
    }

    #[test]
    fn rtc1_elapsed_recovers_time_lost_while_off() {
        let last = 1_700_000_123i64;
        let rtc1_saved = 1_700_000_500i64;
        // RTC0 congelado: al arrancar, `now` va por delante de `last`
        // (contó solo el tiempo encendido) y la rama wiped no dispara.
        // rtc1 avanzó 3600 s desde el guardado: se restaura last + 3600
        // aunque now > last.
        assert_eq!(
            compute_restored_utc_with_drift(
                last + 600,
                Some(last),
                Some((rtc1_saved + 3600) as u64),
                Some(rtc1_saved),
                Some(0),
            ),
            Some((last + 3600) as u64)
        );
        // Sin testigo guardado: comportamiento anterior (nada).
        assert_eq!(
            compute_restored_utc(
                last + 600,
                Some(last),
                Some((rtc1_saved + 3600) as u64),
                None
            ),
            None
        );
        // rtc1 retrocedido respecto al guardado: no restaura por esta vía.
        assert_eq!(
            compute_restored_utc(
                last + 600,
                Some(last),
                Some((rtc1_saved - 3600) as u64),
                Some(rtc1_saved),
            ),
            None
        );
        // Avance de rtc1 dentro de la tolerancia: tampoco se toca.
        assert_eq!(
            compute_restored_utc(
                last + 600,
                Some(last),
                Some((rtc1_saved + 600) as u64),
                Some(rtc1_saved),
            ),
            None
        );
    }

    #[test]
    fn rtc1_drift_ppm_corrects_twenty_hours_fast_rtc1() {
        let last = 1_700_000_000i64;
        let rtc1_saved = last + 500;
        // Apagado real de 20 h: rtc1 rápido a 12 500 ppm avanza 72 900 s.
        let raw = compute_restored_utc_with_drift(
            last + 600,
            Some(last),
            Some((rtc1_saved + 72_900) as u64),
            Some(rtc1_saved),
            Some(0),
        )
        .unwrap_or_default() as i64;
        assert_eq!(raw, last + 72_900, "sin corrección (0 ppm): delta bruto");
        // Con 12 500 ppm el error frente a las 20 h reales queda <60 s.
        let corrected = compute_restored_utc_with_drift(
            last + 600,
            Some(last),
            Some((rtc1_saved + 72_900) as u64),
            Some(rtc1_saved),
            Some(12_500),
        )
        .unwrap_or_default() as i64;
        assert!((corrected - (last + 72_000)).abs() < 60);
        // Y también con 20 000 ppm (rtc1 a +2 %: avanza 73 440 s en 20 h).
        let corrected20k = compute_restored_utc_with_drift(
            last + 600,
            Some(last),
            Some((rtc1_saved + 73_440) as u64),
            Some(rtc1_saved),
            Some(20_000),
        )
        .unwrap_or_default() as i64;
        assert!((corrected20k - (last + 72_000)).abs() < 60);
        // Un ppm absurdo se acota a RTC1_DRIFT_MAX_PPM.
        let clamped = compute_restored_utc_with_drift(
            last + 600,
            Some(last),
            Some((rtc1_saved + 72_900) as u64),
            Some(rtc1_saved),
            Some(999_999),
        );
        let maxed = compute_restored_utc_with_drift(
            last + 600,
            Some(last),
            Some((rtc1_saved + 72_900) as u64),
            Some(rtc1_saved),
            Some(RTC1_DRIFT_MAX_PPM),
        );
        assert_eq!(clamped, maxed);
    }

    #[test]
    fn default_h700_drift_ppm_applies_when_never_learned() {
        // Consola que nunca sincronizó por red (drift None): se aplica el
        // defecto calibrado de 15 000 ppm en vez de 0.
        let last = 1_700_000_000i64;
        let rtc1_saved = last + 500;
        // 20 h reales con rtc1 a +15 000 ppm: avanza 73 080 s.
        let with_default = compute_restored_utc_with_drift(
            last + 600,
            Some(last),
            Some((rtc1_saved + 73_080) as u64),
            Some(rtc1_saved),
            None,
        );
        let explicit = compute_restored_utc_with_drift(
            last + 600,
            Some(last),
            Some((rtc1_saved + 73_080) as u64),
            Some(rtc1_saved),
            Some(DEFAULT_H700_RTC1_DRIFT_PPM),
        );
        assert_eq!(with_default, explicit);
        let candidate = with_default.unwrap_or_default() as i64;
        assert!(
            (candidate - (last + 72_000)).abs() < 60,
            "el defecto debe dejar el error <60 s en 20 h: {}",
            candidate - (last + 72_000)
        );
    }

    #[test]
    fn short_reboot_30s_restores_without_wifi() {
        // Reinicio corto sin red: rtc1 avanzó ~30 s apagado; con testigo
        // válido el slack reducido (10 s) restaura en vez de acumular lag.
        let last = 1_700_000_000i64;
        let rtc1_saved = last + 17;
        let restored = compute_restored_utc_with_drift(
            last,
            Some(last),
            Some((rtc1_saved + 30) as u64),
            Some(rtc1_saved),
            None,
        )
        .unwrap_or_default() as i64;
        assert!(
            (restored - (last + 30)).abs() <= 2,
            "30 s apagado debe restaurarse casi exacto: {}",
            restored - last
        );
        // Sin testigo guardado no hay restauración por esta vía.
        assert_eq!(
            compute_restored_utc_with_drift(
                last,
                Some(last),
                Some((rtc1_saved + 30) as u64),
                None,
                None,
            ),
            None
        );
    }

    #[test]
    fn boot_restore_realigns_witness_pair() {
        // Tras restaurar en el arranque, el par no debe seguir apuntando
        // al testigo del apagado anterior.
        let mut settings = UserSettings {
            last_known_utc: Some(1000),
            last_rtc1_utc: Some(2000),
            ..UserSettings::default()
        };
        realign_witness_after_boot_restore(&mut settings, 5000);
        assert_eq!(settings.last_known_utc, Some(5000));
        assert_ne!(
            settings.last_rtc1_utc,
            Some(2000),
            "el testigo viejo no debe sobrevivir a la realineación"
        );
    }

    #[test]
    fn rtc1_drift_learning_ema_and_observed() {
        let last = 1_700_000_000i64;
        let rtc1_saved = last + 500;
        // 20 h reales, rtc1 avanzó 72 900 s: (72900−72000)·10⁶/72900 = 12345.
        assert_eq!(
            observed_rtc1_drift_ppm(
                last,
                (rtc1_saved + 72_900) as u64,
                rtc1_saved,
                last + 72_000
            ),
            Some(12_345)
        );
        // Avance corto (<3600 s): el truncamiento a minuto dominaría la medida.
        assert_eq!(
            observed_rtc1_drift_ppm(last, (rtc1_saved + 1800) as u64, rtc1_saved, last + 1800),
            None
        );
        // EMA entera con clamp 0..=50_000 en ambos lados.
        assert_eq!(rtc1_drift_ema_update(None, 20_000), 20_000);
        assert_eq!(rtc1_drift_ema_update(Some(10_000), 20_000), 15_000);
        assert_eq!(rtc1_drift_ema_update(Some(10_000), 999_999), 30_000);
        assert_eq!(rtc1_drift_ema_update(Some(999_999), 10_000), 30_000);
        assert_eq!(rtc1_drift_ema_update(Some(10_000), -5_000), 5_000);
    }

    #[test]
    fn sntp_backoff_grows_30s_to_5min_cap() {
        assert_eq!(sntp_backoff(0), Duration::from_secs(30));
        assert_eq!(sntp_backoff(1), Duration::from_secs(60));
        assert_eq!(sntp_backoff(2), Duration::from_secs(120));
        assert_eq!(sntp_backoff(3), Duration::from_secs(300));
        assert_eq!(sntp_backoff(99), Duration::from_secs(300));
    }

    #[test]
    fn boot_arms_network_time_when_enabled_in_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let settings = UserSettings {
            network_time: true,
            ..UserSettings::default()
        };
        settings.save(dir.path()).unwrap();
        let paths = config.resolved();
        let mock = start_platform::MockHal::new();
        let probe = mock.network_time.clone();
        let _session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(mock),
            "test",
        );
        assert_eq!(
            *probe.lock().unwrap(),
            Some(true),
            "con network_time activo, el arranque arma SNTP/supervisor"
        );
    }

    #[test]
    fn start_hold_600ms_toggles_stats_panel_and_locks_navigation() {
        let (_dir, mut session) = session();
        session.catalog.systems.push(start_core::System {
            name: "Game Boy Advance".into(),
            tag: "GBA".into(),
            dir: std::path::PathBuf::from("gba"),
            games: vec![
                start_core::Game {
                    name: "Alpha".into(),
                    path: std::path::PathBuf::from("alpha.gba"),
                },
                start_core::Game {
                    name: "Beta".into(),
                    path: std::path::PathBuf::from("beta.gba"),
                },
            ],
        });
        session.state.route = Route::Games;
        session.state.system_sel = 0;
        session.state.game_sel = 0;

        let t0 = Instant::now();
        session.input.push((Button::Start, true));
        session.handle_input(t0);
        assert!(session.state.stats_panel.is_none(), "pulsar no abre");
        session.handle_input(t0 + Duration::from_millis(599));
        assert!(session.state.stats_panel.is_none(), "aun no: <600 ms");
        session.handle_input(t0 + Duration::from_millis(600));
        assert!(session.state.stats_panel.is_some(), "abre a los 600 ms");
        session.input.push((Button::Start, false));

        // Con el panel abierto, Down mueve el cursor del panel y el
        // juego seleccionado no cambia (numerador bloqueado).
        session.input.push((Button::Down, true));
        session.handle_input(t0 + Duration::from_millis(700));
        session.input.push((Button::Down, false));
        session.handle_input(t0 + Duration::from_millis(750));
        assert_eq!(session.state.game_sel, 0, "el juego no cambia");
        assert_eq!(session.state.stats_panel.as_ref().unwrap().selected, 1);

        // Segundo long-press de Start: cierra el panel.
        let t1 = t0 + Duration::from_millis(900);
        session.input.push((Button::Start, true));
        session.handle_input(t1);
        session.handle_input(t1 + START_HOLD);
        assert!(session.state.stats_panel.is_none(), "segundo hold cierra");
    }

    #[test]
    fn physical_b_cancels_and_closes_stats_panel_in_allgames() {
        // Regresión: el guard de `B` en raíces carrusel no debe impedir
        // cancelar/cerrar el panel en AllGames (ni Favorites/Recent).
        let (_dir, mut session) = session();
        session.catalog.systems.push(start_core::System {
            name: "Game Boy Advance".into(),
            tag: "GBA".into(),
            dir: std::path::PathBuf::from("gba"),
            games: vec![start_core::Game {
                name: "Alpha".into(),
                path: std::path::PathBuf::from("alpha.gba"),
            }],
        });
        session.state.route = Route::AllGames;
        session.state.allgame_sel = 0;
        session.state.game_stats = vec![start_core::state::RecentGame {
            system_tag: "GBA".into(),
            rom_path: std::path::PathBuf::from("alpha.gba"),
            name: "Alpha".into(),
            play_seconds: 60,
            core: None,
        }];
        session.state.open_stats_panel(vec![], 0);
        session.state.stats_panel.as_mut().unwrap().phase = start_core::StatsPhase::ConfirmReset;

        let now = Instant::now();
        // B físico en ConfirmReset: cancela a Options, tiempo intacto.
        session.input.push((Button::B, true));
        session.handle_input(now);
        session.input.push((Button::B, false));
        session.handle_input(now);
        let panel = session.state.stats_panel.as_ref().expect("sigue abierto");
        assert_eq!(panel.phase, start_core::StatsPhase::Options);
        assert_eq!(session.state.game_stats[0].play_seconds, 60);
        assert_eq!(session.state.route, Route::AllGames);

        // B físico en Options: no hace nada (solo cierra Start).
        session.input.push((Button::B, true));
        session.handle_input(now);
        session.input.push((Button::B, false));
        session.handle_input(now);
        assert!(
            session.state.stats_panel.is_some(),
            "B no cierra en Options"
        );
        assert_eq!(session.state.route, Route::AllGames);
        // Pulsación simple de Start: cierra el panel al instante.
        session.input.push((Button::Start, true));
        session.handle_input(now);
        session.input.push((Button::Start, false));
        session.handle_input(now);
        assert!(session.state.stats_panel.is_none(), "Start simple cierra");
        assert_eq!(session.state.route, Route::AllGames);
    }

    #[test]
    fn save_before_power_persists_best_known_utc_for_rtc() {
        let (_dir, mut session) = session();
        // Fecha conocida y posterior a cualquier last_known previo.
        session.state.status.year = 2026;
        session.state.status.month = 12;
        session.state.status.day = 10;
        session.state.status.hour = 3;
        session.state.status.minute = 37;
        session.state.status.tz_offset = -300;
        session.settings.last_known_utc = Some(1_700_000_000);
        session.save_before_power();
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        let expected = utc_minutes(2026, 12, 10, 3, 37, -300) * 60;
        assert_eq!(saved.last_known_utc, Some(expected));
    }

    /// Catálogo mínimo con `count` juegos para que `AllGames` tenga índices
    /// reales al restaurar (`restore` clampa contra el catálogo vivo).
    fn catalog_with_games(count: usize) -> Catalog {
        let mut catalog = Catalog::default();
        catalog.systems.push(start_core::System {
            name: "Nintendo (NES)".into(),
            tag: "NES".into(),
            dir: PathBuf::from("Nintendo (NES)"),
            games: (0..count)
                .map(|index| start_core::Game {
                    name: format!("Game {index}"),
                    path: PathBuf::from(format!("/roms/NES/Game {index}.nes")),
                })
                .collect(),
        });
        catalog
    }

    /// Abre el menú real y pulsa A en `entry` (por defecto Settings), sin
    /// tocar `settings_return` a mano: reproduce el flujo del usuario.
    fn open_menu_entry(session: &mut Session, entry: usize, now: Instant) -> Outcome {
        session.dispatch(Action::Menu, now);
        assert_eq!(session.state.route, Route::Menu);
        session.state.menu_sel = entry;
        session.dispatch(Action::Confirm, now)
    }

    #[test]
    fn save_before_power_persists_navigation_from_transient_routes() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.catalog = catalog_with_games(10);
        session.state.step_carousel(1);
        assert_eq!(session.state.route, Route::AllGames);
        session.state.allgame_sel = 5;
        // Menú → Settings con el dispatch real (módulos incluidos).
        open_menu_entry(&mut session, MENU_SETTINGS, now);
        assert_eq!(session.state.route, Route::Settings);
        session.save_before_power();
        let nav = start_core::Navigation::load(&session.paths.userdata).expect("navigation.toml");
        assert_eq!(nav.route, Route::AllGames);
        assert_eq!(nav.allgame_sel, 5);

        // Segundo arranque sobre el mismo userdata: la pestaña vuelve sola.
        let mut config = Config::default();
        config.paths.userdata = session.paths.userdata.clone();
        let paths = config.resolved();
        let mut booted = Session::new(
            config,
            paths,
            catalog_with_games(10),
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        assert_eq!(booted.state.route, Route::AllGames);
        assert_eq!(booted.state.allgame_sel, 5);
        // Con boot_splash activo el arranque pasa por la bienvenida; su
        // destino es ya la pestaña restaurada.
        booted.apply_startup_screen();
        assert_eq!(booted.state.splash_destination, Route::AllGames);
        booted.state.finish_splash_now();
        assert_eq!(booted.state.route, Route::AllGames);
    }

    #[test]
    fn power_off_after_settings_restores_all_games_tab() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.catalog = catalog_with_games(10);
        session.state.step_carousel(1);
        session.state.allgame_sel = 5;
        // Regresión del síntoma: Menu → Settings y después Power Off.
        open_menu_entry(&mut session, MENU_SETTINGS, now);
        assert_eq!(session.state.route, Route::Settings);
        session.dispatch(Action::Back, now);
        assert_eq!(session.state.route, Route::Menu);
        session.state.menu_sel = MENU_POWER_OFF;
        assert!(matches!(
            session.dispatch(Action::Confirm, now),
            Outcome::PowerOff
        ));
        // El harness no puede ejecutar el apagado real (`system::perform`);
        // se simula exactamente la persistencia que hace `run_power_action`
        // en device.rs antes de cortar.
        session.save_before_power();
        let nav = start_core::Navigation::load(&session.paths.userdata).expect("navigation.toml");
        assert_eq!(
            nav.route,
            Route::AllGames,
            "Menu/Settings must not clobber the user's tab"
        );
        assert_eq!(nav.allgame_sel, 5);
    }

    #[test]
    fn game_selection_change_is_immediate() {
        let (_dir, mut session) = session();
        session.catalog.systems.push(start_core::System {
            name: "Game Boy Advance".into(),
            tag: "GBA".into(),
            dir: std::path::PathBuf::from("gba"),
            games: vec![
                start_core::Game {
                    name: "Alpha".into(),
                    path: std::path::PathBuf::from("alpha.gba"),
                },
                start_core::Game {
                    name: "Beta".into(),
                    path: std::path::PathBuf::from("beta.gba"),
                },
            ],
        });
        session.state.route = Route::Games;
        session.state.system_sel = 0;
        session.state.game_sel = 0;
        let t0 = Instant::now();
        session.draw(t0);
        let before = session.fb.pixels().to_vec();

        // Sin fundido: el nuevo juego se dibuja ya en este mismo frame.
        session.state.game_sel = 1;
        let t1 = t0 + Duration::from_millis(16);
        session.draw(t1);
        let layout = session.layout;
        let title_y = layout.header.h + 15;
        let title_changed = (layout.list.x..layout.list.x + 240).any(|x| {
            (title_y..title_y + 32).any(|y| {
                before[(y * layout.width + x) as usize]
                    != session.fb.pixels()[(y * layout.width + x) as usize]
            })
        });
        assert!(
            title_changed,
            "game title must change in the same frame (no transition)"
        );
        assert_ne!(
            before,
            session.fb.pixels(),
            "frame must already show the new game"
        );
    }

    #[test]
    fn route_change_to_games_shows_cached_cover_in_first_frame() {
        let (_dir, mut session) = session();
        let rom_dir = _dir.path().join("Roms/GBA");
        std::fs::create_dir_all(rom_dir.join(".media")).unwrap();
        let png = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/pixel icons/save.png"
        ))
        .expect("fixture PNG");
        let mut rom_paths = Vec::new();
        for stem in ["game0", "game1"] {
            std::fs::write(rom_dir.join(format!("{stem}.gba")), b"rom").unwrap();
            std::fs::write(rom_dir.join(".media").join(format!("{stem}.png")), &png).unwrap();
            rom_paths.push(rom_dir.join(format!("{stem}.gba")));
        }
        session.catalog.systems.push(start_core::System {
            name: "Game Boy Advance".into(),
            tag: "GBA".into(),
            dir: std::path::PathBuf::from("gba"),
            games: rom_paths
                .iter()
                .zip(["Alpha", "Beta"])
                .map(|(path, name)| start_core::Game {
                    name: name.into(),
                    path: path.clone(),
                })
                .collect(),
        });
        session.state.route = Route::Games;
        session.state.system_sel = 0;
        session.state.game_sel = 0;

        // Esperar a que la portada del primer juego llegue a la caché RAM.
        let deadline = Instant::now() + Duration::from_secs(5);
        while session.cover_cache.image().is_none() && Instant::now() < deadline {
            session.draw(Instant::now());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(session.cover_cache.image().is_some(), "cover must load");

        // Games -> AllGames con el mismo juego: hit síncrono por ruta de
        // ROM, sin ningún fotograma con la portada vacía.
        session.state.route = Route::AllGames;
        session.state.allgame_sel = 0;
        session.draw(Instant::now());
        assert!(
            session.cover_cache.image().is_some(),
            "AllGames first frame must show the cached cover"
        );

        // Games -> Favorites con el mismo juego: igual.
        session.state.favorite_games = vec![RecentGame {
            system_tag: "GBA".into(),
            rom_path: rom_paths[0].clone(),
            name: "Alpha".into(),
            play_seconds: 0,
            core: None,
        }];
        session.state.route = Route::Favorites;
        session.state.favorite_sel = 0;
        session.draw(Instant::now());
        assert!(
            session.cover_cache.image().is_some(),
            "Favorites first frame must show the cached cover"
        );

        // Al cambiar de juego dentro de la lista tampoco hay fotograma
        // vacío: la portada anterior se retiene mientras la nueva está
        // en curso, o la nueva ya está decodificada.
        session.state.route = Route::Games;
        session.state.game_sel = 1;
        session.draw(Instant::now());
        assert!(
            session.cover_cache.image().is_some(),
            "game change must not flash an empty cover"
        );
    }

    #[test]
    fn entering_games_view_loads_cover_asynchronously() {
        let (_dir, mut session) = session();
        let rom_dir = _dir.path().join("Roms/GBA");
        std::fs::create_dir_all(rom_dir.join(".media")).unwrap();
        let png = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/pixel icons/save.png"
        ))
        .expect("fixture PNG");
        let mut rom_paths = Vec::new();
        for stem in ["game0", "game1"] {
            std::fs::write(rom_dir.join(format!("{stem}.gba")), b"rom").unwrap();
            std::fs::write(rom_dir.join(".media").join(format!("{stem}.png")), &png).unwrap();
            rom_paths.push(rom_dir.join(format!("{stem}.gba")));
        }
        session.catalog.systems.push(start_core::System {
            name: "Game Boy Advance".into(),
            tag: "GBA".into(),
            dir: PathBuf::from("gba"),
            games: rom_paths
                .iter()
                .zip(["Alpha", "Beta"])
                .map(|(path, name)| start_core::Game {
                    name: name.into(),
                    path: path.clone(),
                })
                .collect(),
        });

        // Systems -> Games: el primer draw en Games encola la portada
        // de forma asíncrona; `held_cover` será `None` hasta que el
        // trabajador termine. Aquí verificamos que no hay pánico y el
        // flujo asíncrono funciona.
        session.state.route = Route::Systems;
        session.draw(Instant::now());
        session.state.route = Route::Games;
        session.state.system_sel = 0;
        session.state.game_sel = 0;
        session.draw(Instant::now());
        assert!(
            session.cover_cache.image().is_some(),
            "Systems -> Games: primer frame con portada real (síncrona)"
        );

        // Menu -> AllGames (segundo juego, frío en RAM): igual.
        session.state.route = Route::Menu;
        session.draw(Instant::now());
        session.state.route = Route::AllGames;
        session.state.allgame_sel = 1;
        session.draw(Instant::now());
        assert!(
            session.cover_cache.image().is_some(),
            "Menu -> AllGames: primer frame con portada real (síncrona)"
        );
    }

    #[test]
    fn power_hold_opens_the_screen_after_1500ms() {
        assert_eq!(POWER_HOLD, Duration::from_millis(1500));
        let (_dir, mut session) = session();
        let t0 = Instant::now();

        session.input.push((Button::Power, true));
        assert!(matches!(session.handle_input(t0), Outcome::None));
        assert!(session.state.power_modal.is_none());

        let before = t0 + POWER_HOLD - Duration::from_millis(1);
        assert!(matches!(session.handle_input(before), Outcome::None));
        assert!(session.state.power_modal.is_none());

        let at = t0 + POWER_HOLD;
        assert!(matches!(session.handle_input(at), Outcome::None));
        assert_eq!(session.state.power_modal, Some(0));
    }

    #[test]
    fn physical_volume_keys_work_on_every_screen_and_persist() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        assert_eq!(session.state.status.volume, 12);

        assert!(matches!(
            session.dispatch(Action::VolumeUp, now),
            Outcome::None
        ));
        assert_eq!(session.state.status.volume, 13);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            UserSettings::load(&session.paths.userdata).unwrap().volume,
            13
        );

        session.state.route = Route::Clock;
        session.dispatch(Action::VolumeDown, now);
        assert_eq!(session.state.status.volume, 12);

        session.state.route = Route::About;
        session.dispatch(Action::VolumeUp, now);
        assert_eq!(session.state.status.volume, 13);
    }

    #[test]
    fn wifi_osk_backspace_on_empty_password_stays_on_the_keyboard() {
        // B = DEL estilo NextUI: con la pila vacía no sale del teclado
        // (salir es Y/Menu); con texto, borra el último carácter.
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.state.route = Route::WifiPassword;
        session.state.wifi.password.clear();
        session.dispatch(Action::Back, now);
        assert_eq!(session.state.route, Route::WifiPassword);
        session.state.wifi.password.push_str("ab");
        session.dispatch(Action::Back, now);
        assert_eq!(session.state.wifi.password, "a");
        assert_eq!(session.state.route, Route::WifiPassword);
    }

    #[test]
    fn volume_keys_auto_repeat_after_300ms_every_90ms_until_released() {
        let (_dir, mut session) = session();
        let t0 = Instant::now();
        assert_eq!(session.state.status.volume, 12);

        // Pulsación física: paso inmediato al entrar por handle_input.
        session.input.push((Button::VolumeUp, true));
        assert!(matches!(session.handle_input(t0), Outcome::None));
        assert_eq!(session.state.status.volume, 13);

        // Sin repetir antes de los 300 ms; el primer paso llega a los 300.
        session.handle_input(t0 + Duration::from_millis(299));
        assert_eq!(session.state.status.volume, 13);
        session.handle_input(t0 + Duration::from_millis(300));
        assert_eq!(session.state.status.volume, 14);
        // Y luego cada 90 ms mientras siga pulsado.
        session.handle_input(t0 + Duration::from_millis(389));
        assert_eq!(session.state.status.volume, 14);
        session.handle_input(t0 + Duration::from_millis(390));
        assert_eq!(session.state.status.volume, 15);

        // Al soltar se detiene: el tiempo ya no cambia nada.
        session.input.push((Button::VolumeUp, false));
        session.handle_input(t0 + Duration::from_millis(400));
        session.handle_input(t0 + Duration::from_secs(2));
        assert_eq!(session.state.status.volume, 15);

        // En el tope la repetición se detiene sola.
        session.settings.volume = VOLUME_MAX;
        session.state.status.volume = VOLUME_MAX;
        session.input.push((Button::VolumeUp, true));
        session.handle_input(t0 + Duration::from_secs(3));
        session.handle_input(t0 + Duration::from_secs(4));
        assert_eq!(session.state.status.volume, VOLUME_MAX);
    }

    #[test]
    fn menu_switches_toggle_without_leaving_the_menu() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.dispatch(Action::Menu, now);
        session.state.menu_sel = MENU_WIFI;
        session.state.status.wifi = Some(false);
        session.state.wifi_intent = false;
        session.settings.wifi = false;
        session.dispatch(Action::Confirm, now);
        assert!(session.state.wifi_intent, "intent is immediate");
        settle_wifi(&mut session, now);
        assert_eq!(session.state.status.wifi, Some(true));
        assert_eq!(session.state.route, Route::Menu);

        session.state.menu_sel = MENU_BLUETOOTH;
        session.state.status.bluetooth = Some(false);
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.status.bluetooth, Some(true));
        assert_eq!(session.state.route, Route::Menu);

        // Esperar a que el hilo escritor del fondo procese el job encolado.
        std::thread::sleep(Duration::from_millis(150));
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert!(saved.wifi);
        assert!(saved.bluetooth);
    }

    #[test]
    fn y_without_select_is_inert_in_every_carousel_view() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        for route in [
            Route::Systems,
            Route::Games,
            Route::AllGames,
            Route::Favorites,
            Route::RecentGames,
        ] {
            session.state.route = route;
            let outcome = session.dispatch_press(Button::Y, now);
            assert!(matches!(outcome, Outcome::None), "Y is inert on {route:?}");
            assert_eq!(session.state.route, route, "Y must not open Menu");
        }
    }

    #[test]
    fn y_on_systems_no_longer_opens_recent_games() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.state.recent_sel = 4;
        session.state.recent_scroll = 3;

        // `Y RECENT` removido en Systems + bloque `Button::Y` obsoleto removido:
        // ya no abre `Route::RecentGames`; el cursor de recientes no se reinicia.
        session.dispatch_press(Button::Y, now);
        assert_ne!(session.state.route, Route::RecentGames);
        assert_eq!(session.state.recent_sel, 4);
        assert_eq!(session.state.recent_scroll, 3);
    }

    #[test]
    fn b_from_customize_returns_to_menu() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.dispatch(Action::Menu, now);
        assert_eq!(session.state.route, Route::Menu);
        session.state.menu_sel = MENU_CUSTOMIZE;
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.route, Route::Customize);
        assert_eq!(session.state.nav_stack.last().unwrap().route, Route::Menu);

        session.dispatch_press(Button::B, now);
        assert_eq!(session.state.route, Route::Menu);
    }

    #[test]
    fn menu_settings_opens_settings_and_b_returns_to_the_menu() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.dispatch(Action::Menu, now);
        assert_eq!(session.state.route, Route::Menu);
        assert_eq!(session.state.menu_sel, MENU_SETTINGS);
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.route, Route::Settings);
        assert_eq!(session.state.nav_stack.last().unwrap().route, Route::Menu);

        session.dispatch_press(Button::B, now);
        assert_eq!(session.state.route, Route::Menu);
    }

    #[test]
    fn customize_persists_the_battery_percentage_change() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.dispatch(Action::Menu, now);
        session.state.menu_sel = MENU_CUSTOMIZE;
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.route, Route::Customize);
        assert_eq!(session.state.battery_percentage, BatteryPercentage::Hidden);

        // Fila 0 Background, fila 1 Game LED; bajar a Battery Percentage (fila 2).
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Right, now);
        assert_eq!(
            session.settings.battery_percentage,
            BatteryPercentage::Shown
        );
        // Esperar a que el hilo escritor del fondo procese el job encolado.
        std::thread::sleep(Duration::from_millis(150));
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert_eq!(saved.battery_percentage, BatteryPercentage::Shown);
        std::thread::sleep(Duration::from_millis(150));
        let raw = std::fs::read_to_string(session.paths.userdata.join(UserSettings::FILE)).unwrap();
        assert!(raw.contains("battery_percentage = \"shown\""), "{raw}");

        session.dispatch(Action::Left, now);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(
            UserSettings::load(&session.paths.userdata)
                .unwrap()
                .battery_percentage,
            BatteryPercentage::Hidden
        );
    }

    #[test]
    fn customize_persists_the_clock_change() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.dispatch(Action::Menu, now);
        session.state.menu_sel = MENU_CUSTOMIZE;
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.route, Route::Customize);
        assert_eq!(session.state.clock, ClockVisibility::Shown);

        // Fila 0 Background, fila 1 Game LED, fila 2 Battery; Clock ahora es fila 3.
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Right, now);
        assert_eq!(session.settings.clock, ClockVisibility::Hidden);
        std::thread::sleep(Duration::from_millis(150));
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert_eq!(saved.clock, ClockVisibility::Hidden);
        std::thread::sleep(Duration::from_millis(150));
        let raw = std::fs::read_to_string(session.paths.userdata.join(UserSettings::FILE)).unwrap();
        assert!(raw.contains("clock = \"hidden\""), "{raw}");

        session.dispatch(Action::Left, now);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(
            UserSettings::load(&session.paths.userdata).unwrap().clock,
            ClockVisibility::Shown
        );
    }

    #[test]
    fn legacy_startup_screen_is_ignored_and_boots_to_splash_over_systems() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(UserSettings::FILE),
            "startup_screen = \"recent\"\nstartup = \"all\"\n",
        )
        .unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mut booted = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        // `Session::new` deja el destino principal listo; el gancho de
        // arranque de los backends entra en Splash (defecto `true`).
        assert_eq!(booted.state.route, Route::Systems);
        booted.apply_startup_screen();
        assert_eq!(booted.state.route, Route::Splash);
        assert_eq!(booted.state.splash_destination, Route::Systems);
        assert!(booted.state.nav_stack.is_empty());
    }

    #[test]
    fn launch_return_never_reshows_boot_splash() {
        // Con boot_splash activo, volver de un juego aterriza en la última
        // vista (el destino del splash), nunca de nuevo en Route::Splash —
        // ni por el retorno device (prepare_launch_return) ni por el de
        // escritorio (launch_finished), incluido el caso auto-resume en
        // que la partida se lanzó con la ruta aún en Splash.
        let t0 = Instant::now();
        let launch = |started_at: Instant| ActiveLaunch {
            system_tag: "GBA".to_string(),
            rom_path: PathBuf::from("/roms/game.gba"),
            game_name: "game".to_string(),
            core_name: "mgba".to_string(),
            started_at,
        };

        // Caso A (device): arranque en frío con splash, partida lanzada
        // sin confirmar la bienvenida (auto-resume) y retorno.
        let (_dir, mut session) = session();
        assert!(session.settings.boot_splash);
        session.apply_startup_screen();
        assert_eq!(session.state.route, Route::Splash);
        session.active_launch = Some(launch(t0));
        session.prepare_launch_return(t0 + Duration::from_secs(90));
        assert_ne!(session.state.route, Route::Splash);
        assert_eq!(session.state.route, session.state.splash_destination);
        assert_eq!(session.state.route, Route::Systems);

        // Caso B (desktop): mismo retorno vía launch_finished.
        let (_dir2, mut session2) = self::session();
        session2.apply_startup_screen();
        assert_eq!(session2.state.route, Route::Splash);
        session2.active_launch = Some(launch(t0));
        session2.launch_finished("game", None, t0 + Duration::from_secs(5));
        assert_ne!(session2.state.route, Route::Splash);
        assert_eq!(session2.state.route, Route::Systems);

        // Caso C (manual): en una pestaña real, el retorno la conserva tal
        // cual aunque boot_splash siga activado.
        let (_dir3, mut session3) = self::session();
        session3.state.route = Route::AllGames;
        session3.active_launch = Some(launch(t0));
        session3.prepare_launch_return(t0 + Duration::from_secs(90));
        assert_eq!(session3.state.route, Route::AllGames);
    }

    #[test]
    fn cold_boot_splash_confirm_fades_into_the_main_view() {
        let (_dir, mut session) = session();
        session.apply_startup_screen();
        assert_eq!(session.state.route, Route::Splash);

        let fade_at = Instant::now();
        session.dispatch(Action::Confirm, fade_at);
        assert_eq!(session.state.route, Route::Splash);
        session.tick(fade_at + Duration::from_millis(149));
        assert_eq!(session.state.route, Route::Splash);
        session.tick(fade_at + Duration::from_millis(150));
        assert_eq!(session.state.route, Route::Systems);
    }

    #[test]
    fn boot_splash_off_skips_the_splash_screen_on_cold_boot() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(UserSettings::FILE), "boot_splash = false\n").unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mut booted = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        booted.apply_startup_screen();
        assert_eq!(booted.state.route, Route::Systems);
    }

    #[test]
    fn customize_persists_the_boot_splash_toggle() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.dispatch(Action::Menu, now);
        session.state.menu_sel = MENU_CUSTOMIZE;
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.route, Route::Customize);
        assert!(session.state.boot_splash);

        // Fila 5: Auto Power Off (Off -> 1 min) persiste en settings.toml.
        for _ in 0..5 {
            session.dispatch(Action::Down, now);
        }
        assert_eq!(session.state.customize_sel, 5);
        session.dispatch(Action::Right, now);
        assert_eq!(session.state.auto_power_off_mins, 1);
        // Esperar a que el hilo escritor del fondo procese el job encolado.
        std::thread::sleep(Duration::from_millis(150));
        let saved_apo = UserSettings::load(&session.paths.userdata).unwrap();
        assert_eq!(saved_apo.auto_power_off_mins, 1);

        // Fila 6: Boot Splash.
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Right, now);
        assert!(!session.state.boot_splash);
        assert!(!session.settings.boot_splash);
        std::thread::sleep(Duration::from_millis(150));
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert!(!saved.boot_splash);
        std::thread::sleep(Duration::from_millis(150));
        let raw = std::fs::read_to_string(session.paths.userdata.join(UserSettings::FILE)).unwrap();
        assert!(raw.contains("boot_splash = false"), "{raw}");
    }

    #[test]
    fn menu_key_opens_on_release_but_mdpad_consumes_it_as_a_combo() {
        let (_dir, mut short) = session();
        let now = Instant::now();
        let home = short.state.route;

        // M down alone must not open the menu.
        short.input.push((Button::Menu, true));
        assert!(matches!(short.handle_input(now), Outcome::None));
        assert!(short.menu_held);
        assert_eq!(short.state.route, home);

        // M up with no combo opens the menu.
        short.input.push((Button::Menu, false));
        short.handle_input(now);
        assert!(!short.menu_held);
        assert_eq!(short.state.route, Route::Menu);

        // M + Up adjusts brightness and does not open the menu on release.
        let (_dir2, mut combo) = session();
        let home = combo.state.route;
        let level = combo.state.status.brightness;
        combo.input.push((Button::Menu, true));
        combo.handle_input(now);
        combo.input.push((Button::Up, true));
        combo.handle_input(now);
        assert!(combo.menu_combo_used);
        let next = (level + 1).min(BRIGHTNESS_MAX);
        assert_eq!(combo.state.status.brightness, next);
        assert_eq!(
            combo.state.osd.visible(now),
            Some((
                OsdKind::Brightness,
                (next as u16 * 100 / BRIGHTNESS_MAX as u16) as u8
            ))
        );
        combo.input.push((Button::Up, false));
        combo.input.push((Button::Menu, false));
        combo.handle_input(now);
        assert_eq!(combo.state.route, home);
        // Persistencia asíncrona: esperar a que el hilo escritor termine.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            UserSettings::load(&combo.paths.userdata)
                .unwrap()
                .brightness,
            next
        );

        // M + Right tints the frame and persists the grade.
        combo.input.push((Button::Menu, true));
        combo.handle_input(now);
        combo.input.push((Button::Right, true));
        combo.handle_input(now);
        assert_eq!(combo.state.status.color_temperature, 55);
        assert_eq!(
            combo.state.osd.visible(now),
            Some((OsdKind::ColorTemperature, 55))
        );
        combo.input.push((Button::Right, false));
        combo.input.push((Button::Menu, false));
        combo.handle_input(now);
        assert_eq!(combo.state.route, home);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            UserSettings::load(&combo.paths.userdata)
                .unwrap()
                .color_temperature,
            55
        );
    }

    #[test]
    fn start_button_never_opens_the_menu_but_menu_toggles_it() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        let home = session.state.route;

        // Start no abre el menú (reservado, no-op en toda la UI).
        assert!(matches!(
            session.dispatch_press(Button::Start, now),
            Outcome::None
        ));
        assert_eq!(session.state.route, home);
        assert!(session.state.nav_stack.is_empty());

        // Menu al soltar abre el menú...
        session.input.push((Button::Menu, true));
        session.handle_input(now);
        session.input.push((Button::Menu, false));
        session.handle_input(now);
        assert_eq!(session.state.route, Route::Menu);

        // ...y Menu al soltar dentro del menú lo cierra (como B).
        session.input.push((Button::Menu, true));
        session.handle_input(now);
        session.input.push((Button::Menu, false));
        session.handle_input(now);
        assert_eq!(session.state.route, home);
    }

    #[test]
    fn stale_menu_release_after_game_exit_never_opens_the_menu() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        let home = session.state.route;

        // M+Y dentro del juego consume M; el launcher limpia el estado al volver.
        session.menu_held = true;
        session.menu_combo_used = true;
        session.menu_armed_in_ui = true;
        session.reset_menu_modifier();
        assert!(!session.menu_held);
        assert!(!session.menu_combo_used);
        assert!(!session.menu_armed_in_ui);

        // Un soltar rezagado de M se ignora aunque no haya combinación marcada.
        session.input.push((Button::Menu, false));
        assert!(matches!(session.handle_input(now), Outcome::None));
        assert_eq!(session.state.route, home);

        // Una pulsación nueva de M dentro de Start-UI sí arma el menú.
        session.input.push((Button::Menu, true));
        assert!(matches!(session.handle_input(now), Outcome::None));
        assert!(session.menu_armed_in_ui);
        session.input.push((Button::Menu, false));
        session.handle_input(now);
        assert_eq!(session.state.route, Route::Menu);
    }

    #[test]
    fn brightness_wifi_and_clock_effects_reach_the_hal_and_settings() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.dispatch(Action::Menu, now);
        session.state.menu_sel = MENU_SETTINGS;
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.route, Route::Settings);
        // Brightness es la primera fila: Izquierda baja de 7 a 6.
        session.dispatch(Action::Left, now);
        assert_eq!(session.state.status.brightness, 6);
        session.dispatch(Action::Right, now);
        assert_eq!(session.state.status.brightness, 7);

        let clock = start_core::ClockSettings {
            year: 2026,
            month: 11,
            day: 26,
            hour: 6,
            minute: 30,
            tz_offset: -300,
            zone: "America/Bogota",
        };
        session.apply_wifi(true);
        assert!(session.state.wifi_intent);
        settle_wifi(&mut session, now);
        assert_eq!(session.state.status.wifi, Some(true));
        session.apply_clock(clock);
        assert_eq!(session.state.status.hour, 6);
        assert_eq!(session.state.status.tz_offset, -300);
        assert_eq!(session.state.status.timezone, "America/Bogota");
        // Esperar a que el hilo escritor del fondo procese el job encolado.
        std::thread::sleep(Duration::from_millis(150));
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert!(saved.wifi);
        assert_eq!(saved.brightness, 7);
        assert_eq!(saved.tz_offset, -300);
        assert_eq!(
            saved.timezone(),
            start_core::timezone_by_name("America/Bogota").unwrap()
        );
        assert!(saved.clock_set, "apply_clock marks the clock as set");
        assert_eq!(saved.last_known_utc, Some(clock.utc_secs()));
    }

    #[test]
    fn clock_adjustment_persists_format_and_network_preference() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mock = MockHal::new();
        let network_time = mock.network_time.clone();
        let mut session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(mock),
            "test",
        );
        session.wifi_startup_pending = false;

        // Set Automatically On: no toca la hora manual, persiste formato +
        // NTP, marca clock_set y dispara set_network_time en el HAL.
        session.apply_clock_adjustment(ClockAdjustment {
            clock: ClockSettings {
                year: 2026,
                month: 12,
                day: 6,
                hour: 9,
                minute: 5,
                tz_offset: -300,
                zone: "America/Bogota",
            },
            clock_24h: false,
            network_time: Some(true),
        });
        // Esperar a que el hilo escritor del fondo procese el job encolado.
        std::thread::sleep(Duration::from_millis(150));
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert!(!saved.clock_24h, "12-hour format persisted");
        assert!(saved.network_time, "network_time persisted");
        assert!(saved.clock_set);
        assert!(saved.last_known_utc.is_some());
        assert_eq!(*network_time.lock().unwrap(), Some(true));
        assert!(!session.state.status.clock_24h, "header snapshot uses 12 h");

        // Manual (red a Off): aplica la hora por el HAL y desactiva NTP.
        let manual = ClockSettings {
            year: 2026,
            month: 12,
            day: 6,
            hour: 15,
            minute: 30,
            tz_offset: -300,
            zone: "America/Bogota",
        };
        session.apply_clock_adjustment(ClockAdjustment {
            clock: manual,
            clock_24h: true,
            network_time: Some(false),
        });
        // Esperar a que el hilo escritor del fondo procese el job encolado.
        std::thread::sleep(Duration::from_millis(150));
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert!(saved.clock_24h);
        assert!(!saved.network_time);
        assert_eq!(saved.last_known_utc, Some(manual.utc_secs()));
        assert_eq!(*network_time.lock().unwrap(), Some(false));
        assert_eq!(session.state.status.hour, 15);
    }

    #[test]
    fn bluetooth_scan_connect_and_forget_reach_the_mock_hal() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mock = MockHal::new();
        let bt_devices = mock.bt_devices.clone();
        bt_devices.lock().unwrap().extend([
            start_core::BtDevice {
                address: "AA:BB:CC:DD:EE:09".into(),
                name: "New Pad".into(),
                kind: start_core::BtDeviceKind::Gamepad,
                paired: false,
                connected: false,
                trusted: false,
                rssi: -80,
            },
            start_core::BtDevice {
                address: "AA:BB:CC:DD:EE:02".into(),
                name: "WH-1000XM5".into(),
                kind: start_core::BtDeviceKind::Audio,
                paired: true,
                connected: false,
                trusted: true,
                rssi: -55,
            },
        ]);
        let mut session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(mock),
            "test",
        );
        session.wifi_startup_pending = false;
        let settle_bt = |session: &mut Session, now: Instant| {
            for _ in 0..40 {
                session.tick(now);
                if session.bt_job.is_none() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("BT worker did not finish");
        };
        let now = Instant::now();

        // Encender desde la propia pantalla escanea solo y ordena.
        session.state.route = Route::Bluetooth;
        session.apply_bluetooth(true);
        assert!(session.state.bt_intent);
        // Esperar a que el hilo escritor del fondo procese el job encolado.
        std::thread::sleep(Duration::from_millis(150));
        assert!(
            UserSettings::load(&session.paths.userdata)
                .unwrap()
                .bluetooth
        );
        settle_bt(&mut session, now);
        assert_eq!(session.state.bluetooth.devices.len(), 2);
        assert_eq!(
            session.state.bluetooth.devices[0].name, "WH-1000XM5",
            "paired sorts before discovered"
        );
        assert!(session.state.bluetooth.status.is_empty());

        // A sobre el emparejado: conecta y publica la ruta de audio BT.
        session.state.bluetooth.sel = 1;
        session.dispatch(Action::Confirm, now);
        settle_bt(&mut session, now);
        assert!(session.state.bluetooth.devices[0].connected);
        assert_eq!(
            session.hal.bt_audio_pcm().as_deref(),
            Some("bluealsa:DEV=AA:BB:CC:DD:EE:02,PROFILE=a2dp")
        );

        // X sobre el emparejado: olvida y la ruta BT se limpia.
        session.dispatch(Action::X, now);
        settle_bt(&mut session, now);
        assert_eq!(session.state.bluetooth.devices.len(), 1);
        assert_eq!(session.state.bluetooth.devices[0].name, "New Pad");
        assert_eq!(session.hal.bt_audio_pcm(), None);
    }

    #[test]
    fn entering_clock_and_wifi_connect_edge_trigger_network_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mock = MockHal::new();
        let network_time = mock.network_time.clone();
        let mut session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(mock),
            "test",
        );
        session.wifi_startup_pending = false;
        session.settings.network_time = true;

        // Al entrar en Date & Time (seed_clock) se re-sincroniza.
        session.seed_clock();
        assert_eq!(
            *network_time.lock().unwrap(),
            Some(true),
            "seed_clock dispara SNTP con network_time activo"
        );

        // Flanco de subida a Online: un solo disparo por conexión.
        *network_time.lock().unwrap() = None;
        session.wifi_was_on = false;
        let t0 = Instant::now() + Duration::from_secs(2);
        session.refresh_status(t0);
        assert_eq!(
            *network_time.lock().unwrap(),
            Some(true),
            "el flanco a Online dispara SNTP"
        );
        *network_time.lock().unwrap() = None;
        session.refresh_status(t0 + Duration::from_secs(2));
        assert_eq!(
            *network_time.lock().unwrap(),
            None,
            "sin nuevo flanco no se repite el disparo"
        );
    }

    #[test]
    fn sntp_retries_with_backoff_until_configured_and_synced() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mock = MockHal::new();
        let network_time = mock.network_time.clone();
        let mut session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(mock),
            "test",
        );
        session.wifi_startup_pending = false;
        session.settings.network_time = true;
        // El mock publica Wi-Fi configurada (Some(true) -> Configured);
        // marcamos el epoch global ya consumido para que el consumo no
        // marque "sincronizado" en esta sesión.
        session.synced_consumed = start_platform::network_synced_utc();
        let fired = |network_time: &std::sync::Arc<std::sync::Mutex<Option<bool>>>| {
            let mut guard = network_time.lock().unwrap();
            let was = guard.is_some();
            *guard = None;
            was
        };

        let t0 = Instant::now() + Duration::from_secs(2);
        session.refresh_status(t0);
        assert!(fired(&network_time), "primer intento al estar Configured");

        // Dentro del primer backoff (30 s) no se repite.
        session.refresh_status(t0 + Duration::from_secs(10));
        assert!(!fired(&network_time), "backoff de 30 s no vencido");

        // Vencido el primer escalón, segundo intento y siguiente a +60 s.
        session.refresh_status(t0 + Duration::from_secs(31));
        assert!(fired(&network_time), "reintento tras 30 s");
        session.refresh_status(t0 + Duration::from_secs(60));
        assert!(!fired(&network_time), "segundo escalón de 60 s no vencido");
        session.refresh_status(t0 + Duration::from_secs(92));
        assert!(fired(&network_time), "reintento tras 60 s");

        // Nuevo flanco a Configured: reinicia el backoff y dispara ya.
        session.wifi_was_configured = false;
        session.refresh_status(t0 + Duration::from_secs(100));
        assert!(fired(&network_time), "flanco a Configured re-dispara");

        // Con red desactivada en ajustes no se intenta nada.
        session.settings.network_time = false;
        session.sntp_retry_at = Some(t0);
        session.refresh_status(t0 + Duration::from_secs(200));
        assert!(!fired(&network_time), "sin network_time no hay reintentos");
    }

    #[test]
    fn save_before_power_accepts_fresh_sntp_epoch_below_last_known() {
        let (_dir, mut session) = session();
        let synced = 1_700_000_000i64;
        start_platform::publish_network_synced_utc(synced);
        session.synced_consumed = synced;
        session.settings.last_known_utc = Some(1_800_000_000);
        // El snapshot del mock (hora del host, ~1.797e9) queda por debajo
        // del `last_known` inflado; con SNTP fresco consumido, el guardado
        // baja al mejor instante real (corrección hacia atrás).
        session.save_before_power();
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        let lowered = saved.last_known_utc.unwrap();
        assert!(
            lowered < 1_800_000_000,
            "el epoch SNTP fresco debe bajar last_known: {lowered}"
        );
        assert!(
            lowered >= synced,
            "best debe cubrir el epoch SNTP: {lowered}"
        );
    }

    #[test]
    fn unset_clock_before_2020_forces_the_clock_screen_at_startup() {
        use start_platform::Hal as _;
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mut mock = MockHal::new();
        mock.set_clock(ClockSettings {
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            tz_offset: 0,
            zone: "Etc/UTC",
        })
        .unwrap();
        let mut session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(mock),
            "test",
        );
        session.wifi_startup_pending = false;
        session.apply_startup_screen();
        assert_eq!(
            session.state.splash_destination,
            Route::Clock,
            "first boot lands on Date & Time after the splash"
        );
        assert!(session.state.clock_picker.is_some(), "picker is seeded");
    }

    #[test]
    fn select_held_is_cleared_when_leaving_for_a_game_and_on_resync() {
        let (_dir, mut session) = session();
        session.select_held = true;
        session.reset_menu_modifier();
        assert!(!session.select_held);

        session.select_held = true;
        session.resync();
        assert!(!session.select_held);
    }

    #[test]
    fn launch_return_persists_only_after_first_frame_and_exactly_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mut mock = MockHal::new();
        // El HAL "devuelve" tz +120 tras el juego; el jugador dejó otro en disco.
        mock.tz_offset = Some(120);
        let mut session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(mock),
            "test",
        );
        session.wifi_startup_pending = false;
        let userdata = session.paths.userdata.clone();

        // Lo que `start-player` dejó en disco durante la partida.
        let player_settings = UserSettings {
            volume: 3,
            tz_offset: 300,
            ..Default::default()
        };
        player_settings.save(&userdata).unwrap();

        let t0 = Instant::now();
        session.active_launch = Some(ActiveLaunch {
            system_tag: "GBA".to_string(),
            rom_path: PathBuf::from("/roms/game.gba"),
            game_name: "game".to_string(),
            core_name: "mgba".to_string(),
            started_at: t0,
        });
        let now = t0 + Duration::from_secs(90);

        // Fase 1 (device): memoria + HAL listos para el primer frame,
        // sin escrituras atómicas en disco todavía.
        session.prepare_launch_return(now);
        assert_eq!(
            session.settings.volume, 3,
            "el resync recarga en memoria lo persistido por el jugador"
        );
        assert_eq!(
            session.settings.tz_offset, 120,
            "el resync aplica en memoria el tz del HAL"
        );
        assert_eq!(
            session
                .state
                .recent_games
                .first()
                .map(|game| game.play_seconds),
            Some(90),
            "el tiempo jugado ya está registrado en memoria"
        );
        let pending = session.pending_launch_return_persist.unwrap();
        assert_eq!(
            pending.steps(),
            vec![
                LaunchReturnPersistStep::SaveRecent,
                LaunchReturnPersistStep::SaveSettings,
            ],
            "orden obligatorio tras el present: recientes, luego ajustes"
        );
        let recent_path = userdata.join(AppState::recent_file());
        assert!(
            !recent_path.exists(),
            "save_recent no debe tocar disco antes del primer frame"
        );
        let on_disk = UserSettings::load(&userdata).unwrap();
        assert_eq!(
            on_disk.tz_offset, 300,
            "save_settings diferido: el disco conserva el tz del jugador"
        );

        // Primer frame del launcher (draw; en device le sigue el present).
        session.draw(now);

        // Fase 2: ahora sí, recientes y después ajustes, una sola vez.
        session.flush_pending_launch_return_persist();
        assert!(
            recent_path.exists(),
            "save_recent debe persistir tras el primer frame"
        );
        let recent_text = std::fs::read_to_string(&recent_path).unwrap();
        assert!(
            recent_text.contains("play_seconds = 90"),
            "recientes persistidos con el tiempo jugado: {recent_text}"
        );
        // `save_settings` está encolado al hilo escritor: esperar
        // a que procese el job antes de leer el disco.
        std::thread::sleep(Duration::from_millis(150));
        let on_disk = UserSettings::load(&userdata).unwrap();
        assert_eq!(on_disk.tz_offset, 120, "save_settings tras el primer frame");
        assert_eq!(on_disk.volume, 3);
        assert!(session.pending_launch_return_persist.is_none());

        // Exactamente una vez: un segundo flush no reescribe nada.
        std::fs::remove_file(&recent_path).unwrap();
        std::fs::remove_file(userdata.join(UserSettings::FILE)).unwrap();
        session.flush_pending_launch_return_persist();
        assert!(!recent_path.exists(), "save_recent no debe repetirse");
        assert!(
            !userdata.join(UserSettings::FILE).exists(),
            "save_settings no debe repetirse"
        );
    }

    #[test]
    fn launch_return_without_active_launch_persists_only_settings() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.prepare_launch_return(now);
        let pending = session.pending_launch_return_persist.unwrap();
        assert_eq!(
            pending.steps(),
            vec![LaunchReturnPersistStep::SaveSettings],
            "sin lanzamiento activo no hay save_recent espurio"
        );

        session.draw(now);
        session.flush_pending_launch_return_persist();
        assert!(session.pending_launch_return_persist.is_none());
        let recent_path = session.paths.userdata.join(AppState::recent_file());
        assert!(!recent_path.exists());
    }

    #[test]
    fn marquee_is_paused_while_the_power_modal_is_open() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.state.marquee_key = Some((Route::Systems, 0, 0));
        session.state.marquee_started = Some(now);
        session.state.dirty = false;
        session.state.power_modal = Some(0);

        session.tick(now + Duration::from_millis(100));

        assert!(!session.state.dirty);
        assert_eq!(session.state.marquee_started, Some(now));
    }

    #[test]
    fn short_power_tap_suspends_and_a_fresh_press_wakes() {
        let (_dir, mut session) = session();
        let t0 = Instant::now();
        let home = session.state.route;

        session.input.push((Button::Power, true));
        assert!(matches!(session.handle_input(t0), Outcome::None));
        session.input.push((Button::Power, false));
        assert!(matches!(
            session.handle_input(t0 + Duration::from_millis(200)),
            Outcome::Suspend
        ));
        assert_eq!(
            session.state.route, home,
            "a short tap must not go home or quit"
        );
        assert!(session.power_countdown.is_none());

        session.mark_suspended();
        assert!(session.suspended);
        session.input.push((Button::Power, true));
        assert!(matches!(
            session.handle_input(t0 + Duration::from_millis(300)),
            Outcome::None
        ));
        assert!(!session.suspended);
        // El soltar de la pulsación que despertó no debe volver a suspender.
        session.input.push((Button::Power, false));
        assert!(matches!(
            session.handle_input(t0 + Duration::from_millis(320)),
            Outcome::None
        ));
    }

    #[test]
    fn suspending_never_draws_a_suspended_curtain() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.draw(now);
        let awake = session.fb.pixels().to_vec();

        session.mark_suspended();
        session.draw(now);

        assert_eq!(
            session.fb.pixels(),
            awake.as_slice(),
            "the suspended frame must stay identical: no overlay or 'SUSPENDED' text"
        );
    }

    #[test]
    fn resume_guard_ignores_the_residual_power_release() {
        let (_dir, mut session) = session();
        let t0 = Instant::now();
        session.resume(t0);
        assert_eq!(session.resume_tick, Some(t0));

        session.input.push((Button::Power, false));
        assert!(matches!(
            session.handle_input(t0 + Duration::from_millis(50)),
            Outcome::None
        ));
        assert!(session.power_pressed_at.is_none());
        assert!(session.state.power_modal.is_none());

        // Fuera de la guardia un toque corto vuelve a suspender normalmente.
        session.input.push((Button::Power, true));
        assert!(matches!(
            session.handle_input(t0 + POWER_RELEASE_GUARD + Duration::from_millis(1)),
            Outcome::None
        ));
        session.input.push((Button::Power, false));
        assert!(matches!(
            session.handle_input(t0 + POWER_RELEASE_GUARD + Duration::from_millis(80)),
            Outcome::Suspend
        ));
    }

    #[test]
    fn power_off_countdown_runs_for_five_seconds_stops_on_reset_and_restarts() {
        let (_dir, mut session) = session();
        let t0 = Instant::now();
        session.state.power_modal = Some(0);
        session.power_countdown = countdown_for(PowerChoice::PowerOff, t0);

        assert_eq!(
            countdown_seconds(session.power_countdown, t0 + Duration::from_secs(4)),
            1
        );
        assert!(matches!(
            session.handle_input(t0 + Duration::from_secs(4)),
            Outcome::None
        ));
        assert!(matches!(
            session.handle_input(t0 + Duration::from_secs(5)),
            Outcome::PowerOff
        ));
        assert_eq!(session.state.power_modal, None);

        // Reset detiene y oculta la cuenta; volver a Power Off la reinicia.
        session.state.power_modal = Some(0);
        session.power_countdown = countdown_for(PowerChoice::PowerOff, t0);
        session.input.push((Button::Down, true));
        session.handle_input(t0 + Duration::from_secs(2));
        assert_eq!(session.state.power_modal, Some(1));
        assert_eq!(session.power_countdown, None);
        assert!(matches!(
            session.handle_input(t0 + Duration::from_secs(9)),
            Outcome::None
        ));
        session.input.push((Button::Up, true));
        session.handle_input(t0 + Duration::from_secs(10));
        assert_eq!(session.state.power_modal, Some(0));
        assert_eq!(session.power_countdown, Some(t0 + Duration::from_secs(15)));
        assert!(matches!(
            session.handle_input(t0 + Duration::from_secs(14)),
            Outcome::None
        ));
        assert!(matches!(
            session.handle_input(t0 + Duration::from_secs(15)),
            Outcome::PowerOff
        ));
    }

    #[test]
    fn power_modal_a_confirms_immediately_and_b_keeps_the_previous_route() {
        let (_dir, mut session) = session();
        let t0 = Instant::now();
        let home = session.state.route;
        session.state.power_modal = Some(0);
        session.power_countdown = countdown_for(PowerChoice::PowerOff, t0);

        session.input.push((Button::B, true));
        assert!(matches!(session.handle_input(t0), Outcome::None));
        assert_eq!(session.state.power_modal, None);
        assert_eq!(session.state.route, home);

        session.state.power_modal = Some(1);
        session.input.push((Button::A, true));
        assert!(matches!(session.handle_input(t0), Outcome::Reset));
    }

    #[test]
    fn customize_persists_the_screen_timeout_choice() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.dispatch(Action::Menu, now);
        session.state.menu_sel = MENU_CUSTOMIZE;
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.route, Route::Customize);
        assert_eq!(session.state.customize_sel, 0);

        // Screen Timeout ahora es fila 4 (tras Background/Game LED/Battery/Clock).
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Down, now);
        assert_eq!(session.state.customize_sel, 4);
        session.dispatch(Action::Right, now);
        assert_eq!(session.settings.screen_timeout, ScreenTimeout::TwoMin);
        std::thread::sleep(Duration::from_millis(150));
        let raw = std::fs::read_to_string(session.paths.userdata.join(UserSettings::FILE)).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        assert!(raw.contains("screen_timeout = 2"), "{raw}");
        assert_eq!(
            UserSettings::load(&session.paths.userdata)
                .unwrap()
                .screen_timeout,
            ScreenTimeout::TwoMin
        );

        session.dispatch(Action::Left, now);
        assert_eq!(session.settings.screen_timeout, ScreenTimeout::OneMin);
    }

    #[test]
    fn wallpaper_effect_updates_persists_and_survives_session_reload() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        // Un PNG en `Wallpapers` para que `foo.png` esté disponible; `sdcard`
        // apunta a un tempdir escribible.
        session.paths.sdcard = session.paths.userdata.clone();
        let wallpapers = session.paths.sdcard.join("Wallpapers");
        std::fs::create_dir_all(&wallpapers).unwrap();
        std::fs::write(wallpapers.join("foo.png"), b"not-a-real-png").unwrap();
        session
            .state
            .set_available_wallpapers(vec!["foo.png".into()]);

        session.apply_effect(Effect::Wallpaper(Some("foo.png".into())), now);

        // `settings.wallpaper` actualizado.
        assert_eq!(session.settings.wallpaper, Some("foo.png".into()));
        assert_eq!(session.state.wallpaper, Some("foo.png".into()));

        // Persistido en `settings.toml`.
        let settings_path = session.paths.userdata.join(UserSettings::FILE);
        let raw = std::fs::read_to_string(&settings_path).unwrap();
        assert!(raw.contains("wallpaper = \"foo.png\""), "{raw}");
        assert_eq!(
            UserSettings::load(&session.paths.userdata)
                .unwrap()
                .wallpaper,
            Some("foo.png".into())
        );

        // Sobrevive a recargar `Session` con el mismo userdata/sdcard.
        let paths = session.paths.clone();
        let mut config = Config::default();
        config.paths.userdata = paths.userdata.clone();
        let booted = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        assert_eq!(booted.settings.wallpaper, Some("foo.png".into()));
        assert_eq!(booted.state.wallpaper, Some("foo.png".into()));
        assert!(booted
            .state
            .available_wallpapers
            .iter()
            .any(|name| name == "foo.png"));
    }

    #[test]
    fn inactivity_suspends_like_power_but_not_while_the_modal_is_open() {
        let (_dir, mut session) = session();
        let t0 = Instant::now();
        session.settings.screen_timeout = ScreenTimeout::OneMin;
        assert!(matches!(
            session.poll_screen_timeout(t0 + Duration::from_secs(59)),
            Outcome::None
        ));
        assert!(matches!(
            session.poll_screen_timeout(t0 + Duration::from_secs(60)),
            Outcome::Suspend
        ));

        session.resume(t0 + Duration::from_secs(61));
        session.state.power_modal = Some(0);
        assert!(matches!(
            session.poll_screen_timeout(t0 + Duration::from_secs(200)),
            Outcome::None
        ));
    }

    #[test]
    fn wifi_toggle_uses_a_while_left_right_navigate() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.dispatch(Action::Menu, now);
        session.state.menu_sel = MENU_WIFI;
        session.state.status.wifi = Some(true);
        session.settings.wifi = true;
        session.state.wifi_intent = true;

        session.dispatch_press(Button::X, now);
        assert_eq!(session.state.status.wifi, Some(true));
        assert_eq!(session.state.route, Route::Menu);
        session.dispatch_press(Button::Start, now);
        assert_eq!(session.state.status.wifi, Some(true));
        assert_eq!(session.state.route, Route::Menu);

        session.dispatch_press(Button::A, now);
        settle_wifi(&mut session, now);
        assert_eq!(session.state.status.wifi, Some(false));
        assert!(!session.settings.wifi);
        assert!(!UserSettings::load(&session.paths.userdata).unwrap().wifi);

        // Izquierda/Derecha ya no son interruptores: mueven el foco.
        session.dispatch_press(Button::Right, now);
        assert_eq!(session.state.menu_sel, MENU_BLUETOOTH);
        assert_eq!(session.state.status.wifi, Some(false));
        session.dispatch_press(Button::Left, now);
        assert_eq!(session.state.menu_sel, MENU_WIFI);

        session.dispatch_press(Button::A, now);
        settle_wifi(&mut session, now);
        assert_eq!(session.state.status.wifi, Some(true));
        assert!(UserSettings::load(&session.paths.userdata).unwrap().wifi);
    }

    #[test]
    fn pinned_screen_persists_immediately_and_reloads_on_boot() {
        let (dir, mut session) = session();
        let now = Instant::now();
        assert_eq!(session.state.route, Route::Systems);

        session.select_held = true;
        session.dispatch_press(Button::Y, now);
        assert_eq!(session.state.pinned_route, Some(Route::Systems));
        // Persistencia asíncrona: esperar a que el hilo escritor termine.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            UserSettings::load(&session.paths.userdata)
                .unwrap()
                .pinned_screen,
            Some(Route::Systems),
            "el pin debe estar en disco tras la escritura asíncrona"
        );

        // Un arranque nuevo con el mismo userdata lo recupera, y Splash
        // (activado por defecto) aterriza en la última pantalla, no en el pin.
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mut booted = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        assert_eq!(booted.state.pinned_route, Some(Route::Systems));
        booted.apply_startup_screen();
        assert_eq!(booted.state.route, Route::Splash);
        assert_eq!(booted.state.splash_destination, Route::Systems);
        assert_eq!(booted.state.pinned_route, Some(Route::Systems));
    }

    #[test]
    fn menu_reboot_and_power_off_act_directly_without_the_power_screen() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.dispatch(Action::Menu, now);

        session.state.menu_sel = MENU_RESET;
        assert!(
            matches!(session.dispatch(Action::Confirm, now), Outcome::Reset),
            "Reset must act directly from the main menu"
        );
        assert_eq!(session.state.power_modal, None);
        assert!(session.power_countdown.is_none());

        session.state.menu_sel = MENU_POWER_OFF;
        assert!(
            matches!(session.dispatch(Action::Confirm, now), Outcome::PowerOff),
            "Power must act directly from the main menu"
        );
        assert_eq!(session.state.power_modal, None);
        assert!(session.power_countdown.is_none());
        assert_eq!(session.state.route, Route::Menu);
    }

    #[test]
    fn x_and_start_do_not_open_settings_rows() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.dispatch(Action::Menu, now);
        session.state.menu_sel = MENU_SETTINGS;
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.route, Route::Settings);

        session.dispatch_press(Button::X, now);
        assert_eq!(session.state.route, Route::Settings);
        session.dispatch_press(Button::Start, now);
        assert_eq!(session.state.route, Route::Settings);

        // A sí abre la fila Wi-Fi (índice 5 en el nuevo orden).
        for _ in 0..5 {
            session.dispatch(Action::Down, now);
        }
        session.dispatch_press(Button::A, now);
        assert_eq!(session.state.route, Route::Wifi);
    }

    #[test]
    fn x_and_start_do_not_confirm_the_power_modal() {
        let (_dir, mut session) = session();
        let t0 = Instant::now();
        session.state.power_modal = Some(0);
        session.power_countdown = countdown_for(PowerChoice::PowerOff, t0);

        session.input.push((Button::Start, true));
        assert!(matches!(session.handle_input(t0), Outcome::None));
        assert_eq!(session.state.power_modal, Some(0));

        session.input.push((Button::X, true));
        assert!(matches!(session.handle_input(t0), Outcome::None));
        assert_eq!(session.state.power_modal, Some(0));

        session.input.push((Button::A, true));
        assert!(matches!(session.handle_input(t0), Outcome::PowerOff));
    }

    #[test]
    fn wifi_retry_reconciles_both_directions_with_backoff() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.settings.wifi = true;
        session.state.wifi_intent = true;
        session.hal.set_wifi(false).unwrap();
        session.next_status = now;

        // Intention ON but hardware reports Disabled: schedule a retry ON.
        session.refresh_status(now);
        assert_eq!(session.wifi_retries, 1);
        assert!(session.wifi_retry_at.is_some());
        settle_wifi(&mut session, now);
        assert_eq!(session.state.status.wifi, Some(true));
        assert_eq!(session.wifi_retries, 0);
        assert_eq!(session.wifi_retry_at, None);

        // Now the saved intent is OFF while the radio is still up: the same
        // code path must schedule a retry OFF, not silently leave it on.
        session.settings.wifi = false;
        session.state.wifi_intent = false;
        session.next_status = now + Duration::from_secs(1);
        let later = now + Duration::from_secs(2);
        session.refresh_status(later);
        assert_eq!(session.wifi_retries, 1);
        settle_wifi(&mut session, later);
        assert_eq!(session.state.status.wifi, Some(false));
        assert_eq!(session.wifi_retries, 0);
    }

    #[test]
    fn wifi_failure_keeps_the_intent_without_an_osd_toast() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.settings.wifi = true;
        session.state.wifi_intent = true;
        let (tx, rx) = mpsc::channel();
        session.wifi_job = Some(WifiJob::Toggle(rx));
        tx.send(WifiJobMsg::ToggleDone {
            on: true,
            ok: false,
            message: "rfkill did not confirm".into(),
        })
        .unwrap();

        session.tick(now);
        assert!(
            session.settings.wifi,
            "the requested intent survives a failure"
        );
        assert!(session.state.wifi_intent);
        assert!(session.wifi_job.is_none());
        assert_eq!(session.state.osd.message(now), None);
    }

    #[test]
    fn wifi_job_success_publishes_state_and_clears_the_backoff() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.hal.set_wifi(false).unwrap();
        session.wifi_retries = 3;
        session.wifi_retry_at = Some(now + Duration::from_secs(30));
        let (tx, rx) = mpsc::channel();
        session.wifi_job = Some(WifiJob::Toggle(rx));
        tx.send(WifiJobMsg::ToggleDone {
            on: false,
            ok: true,
            message: String::new(),
        })
        .unwrap();

        session.tick(now);
        assert_eq!(session.wifi_retries, 0);
        assert_eq!(session.wifi_retry_at, None);
        assert_eq!(session.state.status.wifi, Some(false));
        assert_eq!(session.state.osd.message(now), None);
    }

    #[test]
    fn wifi_startup_reconciles_in_the_worker_without_a_progress_toast() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.wifi_startup_pending = true;
        session.settings.wifi = false;
        session.state.wifi_intent = false;

        session.tick(now);
        assert!(!session.wifi_startup_pending);
        assert_eq!(session.state.osd.message(now), None);
        settle_wifi(&mut session, now);
        assert_eq!(session.state.status.wifi, Some(false));
    }

    #[test]
    fn repeating_an_already_requested_direction_does_not_start_a_job() {
        let (_dir, mut session) = session();
        session.settings.wifi = true;
        session.state.wifi_intent = true;
        session.apply_wifi(true);
        assert!(session.wifi_job.is_none());
        assert!(session.settings.wifi);
    }

    fn test_recent(name: &str) -> RecentGame {
        RecentGame {
            system_tag: "NES".into(),
            rom_path: PathBuf::from(format!("/roms/NES/{name}.rom")),
            name: name.into(),
            play_seconds: 0,
            core: None,
        }
    }

    #[test]
    fn carousel_l_and_r_navigate_dynamic_routes_and_clear_nav_stack() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        // Con Favoritos y Recientes vacíos: Systems ↔ AllGames.
        session.state.route = Route::Systems;
        session.state.push_nav();
        session.dispatch_press(Button::R1, now);
        assert_eq!(session.state.route, Route::AllGames);
        assert!(session.state.nav_stack.is_empty());
        session.dispatch_press(Button::R1, now);
        assert_eq!(session.state.route, Route::Systems);
        session.dispatch_press(Button::L1, now);
        assert_eq!(session.state.route, Route::AllGames);

        // Con ambos populados: Systems → AllGames → Favorites → RecentGames.
        session.state.favorite_games.push(test_recent("fav"));
        session.state.recent_games.push(test_recent("recent"));
        session.state.route = Route::Systems;
        session.state.push_nav();
        session.dispatch_press(Button::R1, now);
        assert_eq!(session.state.route, Route::AllGames);
        assert!(session.state.nav_stack.is_empty());
        session.dispatch_press(Button::R1, now);
        assert_eq!(session.state.route, Route::Favorites);
        session.dispatch_press(Button::R1, now);
        assert_eq!(session.state.route, Route::RecentGames);
        session.dispatch_press(Button::R1, now);
        assert_eq!(session.state.route, Route::Systems);

        session.dispatch_press(Button::L1, now);
        assert_eq!(session.state.route, Route::RecentGames);
        session.dispatch_press(Button::L1, now);
        assert_eq!(session.state.route, Route::Favorites);
    }

    fn session_with_two_games() -> (tempfile::TempDir, Session) {
        let (dir, mut session) = session();
        session.catalog.systems.push(start_core::System {
            name: "Game Boy Advance".into(),
            tag: "GBA".into(),
            dir: std::path::PathBuf::from("gba"),
            games: vec![
                start_core::Game {
                    name: "Alpha".into(),
                    path: std::path::PathBuf::from("alpha.gba"),
                },
                start_core::Game {
                    name: "Beta".into(),
                    path: std::path::PathBuf::from("beta.gba"),
                },
            ],
        });
        (dir, session)
    }

    #[test]
    fn r1_starts_horizontal_nudge_and_finishes_to_the_live_frame() {
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.draw(t0);
        let (_dir2, mut dest_session) = self::session();
        dest_session.catalog = session.catalog.clone();
        dest_session.state.route = Route::AllGames;
        dest_session.draw(t0);
        let dest_frame = dest_session.fb.pixels().to_vec();
        let width = session.fb.width() as usize;

        session.state.dirty = false;
        session.dispatch_press(Button::R1, t0);
        assert_eq!(session.state.route, Route::AllGames);
        let entrance = session
            .tab_entrance
            .as_ref()
            .expect("R1 debe disparar el rebote horizontal (+6 px)");
        assert_eq!(entrance.amp_dx, start_ui::TAB_NUDGE_AMPLITUDE_PX);
        assert_eq!(entrance.amp_dy, 0);
        assert_eq!(entrance.started_at, t0 - TAB_FRAME_STEP);

        // Pico a los 60 ms: dx = +4 exacto; cabecera y medallones intactos.
        let mid = t0 + Duration::from_millis(50);
        session.tick(mid);
        assert_eq!(session.tab_entrance.as_ref().unwrap().dx_at(mid), 6);
        session.draw(mid);
        let fb = session.fb.pixels();
        let (y_top, y_bottom) = (44usize, 428usize);
        assert_eq!(&fb[..y_top * width], &dest_frame[..y_top * width]);
        assert_eq!(&fb[y_bottom * width..], &dest_frame[y_bottom * width..]);
        assert_ne!(
            &fb[y_top * width..y_bottom * width],
            &dest_frame[y_top * width..y_bottom * width],
        );

        // A los 120 ms: estado liberado y frame vivo idéntico.
        session.state.dirty = false;
        session.tick(t0 + start_ui::TAB_NUDGE_DURATION);
        assert!(session.tab_entrance.is_none());
        assert!(session.state.dirty);
        session.draw(t0 + start_ui::TAB_NUDGE_DURATION);
        assert_eq!(session.fb.pixels(), dest_frame.as_slice());
    }

    #[test]
    fn tab_nudge_first_frame_already_moves_one_frame_in() {
        // Con el avance de fase, el fotograma de la pulsación ya va
        // desplazado (≈3 px), no en 0: respuesta inmediata percibida.
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.dispatch_press(Button::R1, t0);
        let entrance = session.tab_entrance.as_ref().unwrap();
        assert_eq!(entrance.started_at, t0 - TAB_FRAME_STEP);
        assert_eq!(entrance.dx_at(t0), 3);
    }

    #[test]
    fn tab_nudge_clock_freezes_while_cover_is_pending() {
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::AllGames;
        session.tick(t0);
        let t1 = t0 + Duration::from_millis(30);
        session.input.push((Button::Down, true));
        session.handle_input(t1);
        session.tick(t1);
        assert!(session.tab_entrance.is_some());
        session.update_cover_cache();
        assert!(
            session.cover_cache.has_pending(),
            "la portada destino queda en vuelo"
        );

        // A mitad de la duración nominal, congelado: sigue en fase inicial.
        session.tick(t1 + Duration::from_millis(60));
        let entrance = session.tab_entrance.as_ref().unwrap();
        assert_eq!(entrance.dy_at(t1 + Duration::from_millis(60)), 3);

        // Al completarse la portada, el recorrido corre desde el inicio en fase.
        for _ in 0..100 {
            session.cover_cache.poll();
            if !session.cover_cache.has_pending() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!session.cover_cache.has_pending());
        let entrance = session.tab_entrance.as_ref().unwrap();
        let peak = entrance.started_at + Duration::from_millis(60);
        assert_eq!(entrance.dy_at(peak), 6);
        session.tick(peak);
        assert!(session.tab_entrance.is_some());
        session.tick(peak + start_ui::TAB_NUDGE_DURATION);
        assert!(session.tab_entrance.is_none());
    }

    #[test]
    fn l1_starts_negative_horizontal_nudge() {
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.draw(t0);

        session.dispatch_press(Button::L1, t0);
        assert_eq!(session.state.route, Route::AllGames);
        let entrance = session
            .tab_entrance
            .as_ref()
            .expect("L1 debe disparar el rebote horizontal (-6 px)");
        assert_eq!(entrance.amp_dx, -start_ui::TAB_NUDGE_AMPLITUDE_PX);
        assert_eq!(entrance.amp_dy, 0);
        let mid = t0 + Duration::from_millis(50);
        assert_eq!(entrance.dx_at(mid), -6);
        session.tick(t0 + start_ui::TAB_NUDGE_DURATION);
        assert!(session.tab_entrance.is_none());
    }

    #[test]
    fn down_in_game_list_starts_vertical_nudge() {
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::AllGames;
        session.draw(t0);
        // Primar el detector con la selección inicial (sin disparar).
        session.tick(t0);
        assert!(session.tab_entrance.is_none());

        let t1 = t0 + Duration::from_millis(30);
        session.input.push((Button::Down, true));
        session.handle_input(t1);
        session.tick(t1);
        let entrance = session
            .tab_entrance
            .as_ref()
            .expect("bajar en la lista debe disparar el rebote vertical (+6 px)");
        assert_eq!(entrance.amp_dy, start_ui::TAB_NUDGE_AMPLITUDE_PX);
        assert_eq!(entrance.amp_dx, 0);
        let peak = t1 + Duration::from_millis(50);
        assert_eq!(entrance.dy_at(peak), 6);
        assert_eq!(entrance.dx_at(peak), 0);

        session.tick(t1 + start_ui::TAB_NUDGE_DURATION);
        assert!(session.tab_entrance.is_none());
    }

    #[test]
    fn up_in_game_list_starts_negative_vertical_nudge() {
        let (_dir, mut session) = session_with_two_games();
        // Tres juegos: con dos, el wrap es circularmente ambiguo (1 paso
        // en ambos sentidos) y el signo no se puede distinguir por índice.
        session.catalog.systems[0].games.push(start_core::Game {
            name: "Gamma".into(),
            path: std::path::PathBuf::from("gamma.gba"),
        });
        let t0 = Instant::now();
        session.state.route = Route::AllGames;
        session.draw(t0);
        session.tick(t0);
        assert!(session.tab_entrance.is_none());

        // Up desde el primero: envuelve al último y el rebote es hacia
        // arriba (−4 px en el pico), no hacia abajo.
        let t1 = t0 + Duration::from_millis(30);
        session.input.push((Button::Up, true));
        session.handle_input(t1);
        session.tick(t1);
        let entrance = session
            .tab_entrance
            .as_ref()
            .expect("subir en la lista debe disparar el rebote vertical (-6 px)");
        assert_eq!(entrance.amp_dy, -start_ui::TAB_NUDGE_AMPLITUDE_PX);
        assert_eq!(entrance.amp_dx, 0);
        let peak = t1 + Duration::from_millis(50);
        assert_eq!(entrance.dy_at(peak), -6);
        assert_eq!(entrance.dx_at(peak), 0);
    }

    #[test]
    fn down_wrap_from_last_to_first_still_nudges_down() {
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::AllGames;
        session.state.allgame_sel = 1;
        session.draw(t0);
        session.tick(t0);
        assert!(session.tab_entrance.is_none());

        // Down desde el último envuelve al primero: el sentido circular
        // más corto es hacia abajo (+4), no hacia arriba.
        let t1 = t0 + Duration::from_millis(30);
        session.input.push((Button::Down, true));
        session.handle_input(t1);
        session.tick(t1);
        let entrance = session
            .tab_entrance
            .as_ref()
            .expect("bajar con wrap debe disparar el rebote vertical (+6 px)");
        assert_eq!(entrance.amp_dy, start_ui::TAB_NUDGE_AMPLITUDE_PX);
    }

    #[test]
    fn nudge_amp_dy_signs_by_circular_distance() {
        // Directo: abajo +4, arriba −4.
        assert_eq!(
            nudge_amp_dy((2, 10), (3, 10)),
            start_ui::TAB_NUDGE_AMPLITUDE_PX
        );
        assert_eq!(
            nudge_amp_dy((3, 10), (2, 10)),
            -start_ui::TAB_NUDGE_AMPLITUDE_PX
        );
        // Wrap: último→primero es avanzar; primero→último, retroceder.
        assert_eq!(
            nudge_amp_dy((9, 10), (0, 10)),
            start_ui::TAB_NUDGE_AMPLITUDE_PX
        );
        assert_eq!(
            nudge_amp_dy((0, 10), (9, 10)),
            -start_ui::TAB_NUDGE_AMPLITUDE_PX
        );
        // Página adelante/atrás (salto > 1) respeta el sentido del salto.
        assert_eq!(
            nudge_amp_dy((2, 31), (12, 31)),
            start_ui::TAB_NUDGE_AMPLITUDE_PX
        );
        assert_eq!(
            nudge_amp_dy((12, 31), (2, 31)),
            -start_ui::TAB_NUDGE_AMPLITUDE_PX
        );
        // Sin cambio de índice (mutación de lista): defecto hacia abajo.
        assert_eq!(
            nudge_amp_dy((0, 10), (0, 10)),
            start_ui::TAB_NUDGE_AMPLITUDE_PX
        );
    }

    #[test]
    fn static_shell_never_moves_during_the_nudge_in_either_direction() {
        for button in [Button::R1, Button::L1] {
            let (_dir, mut session) = session_with_two_games();
            let t0 = Instant::now();
            session.state.route = Route::Systems;
            session.draw(t0);
            let (_dir2, mut dest_session) = self::session();
            dest_session.catalog = session.catalog.clone();
            dest_session.state.route = Route::AllGames;
            dest_session.draw(t0);
            let dest_frame = dest_session.fb.pixels().to_vec();
            let width = session.fb.width() as usize;
            let (y_top, y_bottom) = (44usize, 428usize);

            session.dispatch_press(button, t0);
            assert!(session.tab_entrance.is_some(), "debe disparar ({button:?})");

            for ms in [20u64, 50, 80] {
                let now = t0 + Duration::from_millis(ms);
                session.tick(now);
                session.draw(now);
                let fb = session.fb.pixels();

                assert_eq!(
                    &fb[..y_top * width],
                    &dest_frame[..y_top * width],
                    "la cabecera se movió ({button:?}, {ms} ms)"
                );
                assert_eq!(
                    &fb[y_bottom * width..],
                    &dest_frame[y_bottom * width..],
                    "los medallones se movieron ({button:?}, {ms} ms)"
                );
                // Tira de título del juego (filas 44..100): estática.
                assert_eq!(
                    &fb[44 * width..100 * width],
                    &dest_frame[44 * width..100 * width],
                    "el título se movió ({button:?}, {ms} ms)"
                );
                assert_ne!(
                    &fb[y_top * width..y_bottom * width],
                    &dest_frame[y_top * width..y_bottom * width],
                    "portada/tarjetas no van en rebote ({button:?}, {ms} ms)"
                );
            }
        }
    }

    #[test]
    fn entering_systems_starts_horizontal_nudge_on_selected_row() {
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.draw(t0);
        session.dispatch_press(Button::R1, t0);
        assert!(session.tab_entrance.is_some());

        // Volver a Systems a mitad de rebote: arranca un rebote horizontal
        // nuevo en sentido L1 (−6 px) para la fila seleccionada.
        let mid = t0 + Duration::from_millis(40);
        session.tick(mid);
        session.dispatch_press(Button::L1, mid);
        assert_eq!(session.state.route, Route::Systems);
        let entrance = session
            .tab_entrance
            .as_ref()
            .expect("entrar en Systems dispara el rebote horizontal");
        assert_eq!(entrance.started_at, mid - TAB_FRAME_STEP);
        assert_eq!(entrance.amp_dx, -start_ui::TAB_NUDGE_AMPLITUDE_PX);
        assert_eq!(entrance.amp_dy, 0);
    }

    #[test]
    fn systems_down_and_up_start_vertical_nudge_on_selected_row() {
        let (_dir, mut session) = session_with_two_games();
        // Tres sistemas para que el wrap sea inequívoco por índice.
        for name in ["SEGA", "SNK"] {
            session.catalog.systems.push(start_core::System {
                name: name.into(),
                tag: name.into(),
                dir: PathBuf::from(name),
                games: vec![start_core::Game {
                    name: "Game".into(),
                    path: PathBuf::from("game.rom"),
                }],
            });
        }
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.draw(t0);
        session.tick(t0);
        assert!(session.tab_entrance.is_none());

        // Down: avanza de sistema → rebote vertical +6 px.
        let t1 = t0 + Duration::from_millis(30);
        session.input.push((Button::Down, true));
        session.handle_input(t1);
        session.tick(t1);
        let entrance = session
            .tab_entrance
            .as_ref()
            .expect("bajar en Systems debe disparar el rebote vertical (+6 px)");
        assert_eq!(entrance.amp_dy, start_ui::TAB_NUDGE_AMPLITUDE_PX);
        assert_eq!(entrance.amp_dx, 0);
        assert_eq!(entrance.dy_at(t1 + Duration::from_millis(60)), 6);
        session.tick(t1 + start_ui::TAB_NUDGE_DURATION);
        assert!(session.tab_entrance.is_none());

        // Up desde el primero: envuelve al último → rebote −6 px.
        session.state.system_sel = 0;
        session.nudge_systems_index = Some((0, 3));
        let t2 = t1 + Duration::from_millis(200);
        session.input.push((Button::Up, true));
        session.handle_input(t2);
        session.tick(t2);
        let entrance = session
            .tab_entrance
            .as_ref()
            .expect("subir en Systems debe disparar el rebote vertical (-6 px)");
        assert_eq!(entrance.amp_dy, -start_ui::TAB_NUDGE_AMPLITUDE_PX);
        assert_eq!(entrance.dy_at(t2 + Duration::from_millis(60)), -6);
    }

    #[test]
    fn second_shoulder_press_restarts_the_nudge_cleanly() {
        let (_dir, mut session) = session_with_two_games();
        session
            .state
            .favorite_games
            .push(start_core::state::RecentGame {
                system_tag: "GBA".into(),
                rom_path: PathBuf::from("alpha.gba"),
                name: "Alpha".into(),
                play_seconds: 0,
                core: None,
            });
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.draw(t0);

        session.dispatch_press(Button::R1, t0);
        assert!(session.tab_entrance.is_some());
        let mid = t0 + Duration::from_millis(50);
        session.tick(mid);
        session.draw(mid);

        // Segunda pulsación a mitad: AllGames -> Favorites con rebote nuevo
        // en el mismo sentido (+) desde su inicio limpio.
        session.dispatch_press(Button::R1, mid);
        assert_eq!(session.state.route, Route::Favorites);
        let entrance = session
            .tab_entrance
            .as_ref()
            .expect("la segunda pulsación debe reiniciar el rebote");
        assert_eq!(entrance.started_at, mid - TAB_FRAME_STEP);
        assert_eq!(entrance.amp_dx, start_ui::TAB_NUDGE_AMPLITUDE_PX);
        assert_eq!(entrance.last_dx, 3);

        session.tick(mid + start_ui::TAB_NUDGE_DURATION);
        assert!(session.tab_entrance.is_none());
    }

    #[test]
    fn pin_jump_nudges_by_relative_index_and_no_nudge_when_already_pinned() {
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::AllGames;
        session.select_held = true;
        session.dispatch_press(Button::Y, t0);
        assert_eq!(session.state.pinned_route, Some(Route::AllGames));

        // Sin Select, L1 salta a la fijada: Systems (0) -> AllGames (1) el
        // rebote horizontal es +4 pese a pulsar L1.
        session.select_held = false;
        session.state.route = Route::Systems;
        session.draw(t0);
        let t1 = t0 + Duration::from_millis(50);
        session.dispatch_press(Button::L1, t1);
        assert_eq!(session.state.route, Route::AllGames);
        let entrance = session
            .tab_entrance
            .as_ref()
            .expect("el salto por pin debe disparar el rebote");
        assert_eq!(entrance.amp_dx, start_ui::TAB_NUDGE_AMPLITUDE_PX);
        session.tick(t1 + start_ui::TAB_NUDGE_DURATION);
        assert!(session.tab_entrance.is_none());

        // Ya en la ruta fijada: sin cambio de ruta, sin rebote.
        let t2 = t1 + Duration::from_millis(200);
        session.dispatch_press(Button::R1, t2);
        assert_eq!(session.state.route, Route::AllGames);
        assert!(session.state.pin_icon_visible(t2));
        assert!(session.tab_entrance.is_none());
    }

    #[test]
    fn shoulder_inside_games_pages_without_starting_a_nudge() {
        let (_dir, mut session) = session_with_two_games();
        let now = Instant::now();
        session.state.route = Route::Games;
        session.dispatch_press(Button::R1, now);
        assert_eq!(session.state.route, Route::Games);
        assert!(session.tab_entrance.is_none());
        session.dispatch_press(Button::L1, now);
        assert_eq!(session.state.route, Route::Games);
        assert!(session.tab_entrance.is_none());
    }

    #[test]
    fn non_carousel_input_cancels_the_nudge_immediately() {
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.draw(t0);
        session.dispatch_press(Button::R1, t0);
        assert!(session.tab_entrance.is_some());

        // B en AllGames es inerte como ruta, pero cancela el rebote.
        session.dispatch_press(Button::B, t0 + Duration::from_millis(30));
        assert!(session.tab_entrance.is_none());
    }

    #[test]
    fn repeated_ticks_do_not_restart_the_nudge() {
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.draw(t0);
        session.dispatch_press(Button::R1, t0);

        for step in 1..=4 {
            let now = t0 + Duration::from_millis(16 * step);
            session.tick(now);
            session.draw(now);
            let entrance = session.tab_entrance.as_ref().expect("el rebote sigue vivo");
            assert_eq!(entrance.started_at, t0 - TAB_FRAME_STEP);
        }
    }

    #[test]
    fn finished_nudge_leaves_no_dirty_behind() {
        // Sin catálogo de juegos: ningún trabajador de portadas ensucia el
        // reposo; el ciclo de vida del rebote no depende de los píxeles.
        let (_dir, mut session) = session();
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.draw(t0);
        session.dispatch_press(Button::R1, t0);

        let end = t0 + start_ui::TAB_NUDGE_DURATION;
        session.tick(end);
        session.draw(end);
        session.state.dirty = false;

        for step in 1..=5 {
            session.tick(end + Duration::from_millis(16 * step));
            assert!(!session.tab_entrance_active());
            assert!(!session.state.dirty, "tick en reposo marcó dirty");
        }
    }

    #[test]
    fn resize_cancels_the_nudge() {
        let (_dir, mut session) = session_with_two_games();
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.draw(t0);
        session.dispatch_press(Button::R1, t0);
        assert!(session.tab_entrance.is_some());

        session.resize(640, 480);
        assert!(session.tab_entrance.is_none());
        assert_eq!(session.fb.width(), 640);
    }

    #[test]
    fn select_y_pins_and_unpins_the_current_carousel_route() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.state.route = Route::AllGames;
        session.select_held = true;

        session.dispatch_press(Button::Y, now);
        assert_eq!(session.state.pinned_route, Some(Route::AllGames));
        assert!(session.state.pin_icon_visible(now));
        assert!(session.state.dirty);

        session.state.dirty = false;
        session.dispatch_press(Button::Y, now + Duration::from_secs(1));
        assert_eq!(session.state.pinned_route, None);
        assert_eq!(session.state.pin_indicator_until, None);
        assert!(session.state.dirty);
    }

    #[test]
    fn l_or_r_without_select_jumps_to_pinned_route_and_restarts_indicator() {
        let (_dir, mut session) = session();
        let t0 = Instant::now();
        session.state.route = Route::AllGames;
        session.select_held = true;
        session.dispatch_press(Button::Y, t0);
        assert_eq!(session.state.pinned_route, Some(Route::AllGames));

        // Sin Select, L/R no navega: vuelve a la pantalla fijada.
        session.select_held = false;
        session.state.route = Route::Systems;
        session.state.dirty = false;
        let t1 = t0 + Duration::from_secs(1);
        session.dispatch_press(Button::L1, t1);
        assert_eq!(session.state.route, Route::AllGames);
        assert_eq!(session.state.pinned_route, Some(Route::AllGames));
        assert!(session.state.pin_icon_visible(t1));
        assert!(session.state.dirty);

        // Aunque ya esté en la ruta fijada, el indicador se reabre 3 s.
        let t2 = t1 + Duration::from_secs(1);
        session.dispatch_press(Button::R1, t2);
        assert_eq!(session.state.route, Route::AllGames);
        assert!(session.state.pin_icon_visible(t2));
        assert!(!session.state.pin_icon_visible(t2 + Duration::from_secs(3)));
    }

    #[test]
    fn select_l_or_r_navigates_freely_while_keeping_the_pin() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.state.route = Route::AllGames;
        session.select_held = true;
        session.dispatch_press(Button::Y, now);
        assert_eq!(session.state.pinned_route, Some(Route::AllGames));

        session.dispatch_press(Button::R1, now);
        assert_eq!(session.state.route, Route::Systems);
        assert_eq!(session.state.pinned_route, Some(Route::AllGames));

        session.dispatch_press(Button::L1, now);
        assert_eq!(session.state.route, Route::AllGames);
        assert_eq!(session.state.pinned_route, Some(Route::AllGames));
    }

    #[test]
    fn pin_indicator_expires_after_three_seconds_in_tick() {
        let (_dir, mut session) = session();
        let t0 = Instant::now();
        session.state.route = Route::Systems;
        session.select_held = true;
        session.dispatch_press(Button::Y, t0);
        assert!(session.state.pin_icon_visible(t0));
        session.state.dirty = false;

        session.tick(t0 + Duration::from_millis(2999));
        assert_eq!(
            session.state.pin_indicator_until,
            Some(t0 + Duration::from_secs(3))
        );
        assert!(session
            .state
            .pin_icon_visible(t0 + Duration::from_millis(2999)));

        session.tick(t0 + Duration::from_secs(3));
        assert_eq!(session.state.pin_indicator_until, None);
        assert_eq!(session.state.pinned_route, Some(Route::Systems));
        assert!(session.state.dirty);
    }

    #[test]
    fn select_x_only_adds_favorites_outside_favorites_view() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        let mut catalog = Catalog::default();
        catalog.systems.push(start_core::System {
            name: "Nintendo (NES)".into(),
            tag: "NES".into(),
            dir: PathBuf::from("Nintendo (NES)"),
            games: vec![start_core::Game {
                name: "Game".into(),
                path: PathBuf::from("/roms/NES/Game.rom"),
            }],
        });
        session.catalog = catalog;
        session.state.route = Route::AllGames;
        session.state.allgame_sel = 0;

        // Capa 1 (sin Select): ni `Y` solo ni `X` solo tocan favoritos.
        session.dispatch_press(Button::Y, now);
        assert!(session.state.favorite_games.is_empty(), "Y solo no agrega");
        session.dispatch_press(Button::X, now);
        assert!(session.state.favorite_games.is_empty(), "X solo no agrega");

        // Capa 2: Select + X agrega.
        session.select_held = true;
        session.dispatch_press(Button::X, now);
        assert_eq!(session.state.favorite_games.len(), 1);
        assert_eq!(
            session.state.favorite_games[0].rom_path,
            PathBuf::from("/roms/NES/Game.rom")
        );

        // Segunda pulsación fuera de Favorites: nunca elimina; queda
        // intacto y muestra el feedback localizado.
        session.dispatch_press(Button::X, now + Duration::from_secs(1));
        assert_eq!(session.state.favorite_games.len(), 1);
        let expected =
            start_ui::i18n::favorite_action_texts(start_ui::i18n::UiLang::current()).favorite;
        assert_eq!(
            session.state.active_toast(now + Duration::from_secs(1)),
            Some(expected)
        );
    }

    #[test]
    fn y_alone_is_noop_and_select_x_adds_in_games_and_recent_games() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        let mut catalog = Catalog::default();
        catalog.systems.push(start_core::System {
            name: "Nintendo (NES)".into(),
            tag: "NES".into(),
            dir: PathBuf::from("Nintendo (NES)"),
            games: vec![start_core::Game {
                name: "Game".into(),
                path: PathBuf::from("/roms/NES/Game.rom"),
            }],
        });
        session.catalog = catalog;

        // Games: capa 1 sin Select deja `Y`/`X` libres; `Select + X` agrega.
        session.state.route = Route::Games;
        session.dispatch_press(Button::Y, now);
        assert!(session.state.favorite_games.is_empty(), "Y solo no agrega");
        session.dispatch_press(Button::X, now);
        assert!(session.state.favorite_games.is_empty(), "X solo no agrega");
        session.select_held = true;
        session.dispatch_press(Button::X, now);
        assert_eq!(session.state.favorite_games.len(), 1);
        session.select_held = false;
        session.state.favorite_games.clear();

        // RecentGames: misma regla; `Y` solo tampoco quita un favorito ya hecho.
        session.state.route = Route::RecentGames;
        session.state.recent_games.push(test_recent("recent"));
        session.state.recent_sel = 0;
        session.dispatch_press(Button::Y, now);
        assert!(session.state.favorite_games.is_empty(), "Y solo no agrega");
        session.select_held = true;
        session.dispatch_press(Button::X, now);
        assert_eq!(session.state.favorite_games.len(), 1);
        session.select_held = false;
        session.dispatch_press(Button::Y, now);
        assert_eq!(
            session.state.favorite_games.len(),
            1,
            "Y solo nunca elimina fuera de Favorites"
        );
    }

    #[test]
    fn carousel_auto_hides_when_last_favorite_is_removed() {
        let (_dir, mut session) = session();
        session.state.route = Route::Favorites;
        session.state.favorite_games.push(test_recent("fav"));
        session.state.favorite_sel = 0;
        // Capa 1: `Y` pelado ya no quita ni en Favorites.
        session.dispatch_press(Button::Y, Instant::now());
        assert_eq!(session.state.favorite_games.len(), 1);
        assert_eq!(session.state.route, Route::Favorites);
        // Capa 2: `Select + X` es inerte en Favorites (quitar solo
        // desde el panel de la tarjeta con confirmación Yes/No).
        session.select_held = true;
        session.dispatch_press(Button::X, Instant::now());
        assert_eq!(session.state.favorite_games.len(), 1);
        assert_eq!(session.state.route, Route::Favorites);

        // Al quitar el último favorito (vía panel), la ruta se oculta.
        let item = session.state.favorite_games[0].clone();
        session.state.toggle_favorite(item);
        session.state.normalize_carousel_route();
        assert!(session.state.favorite_games.is_empty());
        assert_eq!(session.state.route, Route::AllGames);
        assert!(!session.state.carousel_routes().contains(&Route::Favorites));
    }

    #[test]
    fn x_without_select_is_inert_in_favorites_and_recent_games() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.state.route = Route::Favorites;
        session.state.favorite_games.push(test_recent("fav"));
        session.state.favorite_sel = 0;

        let outcome = session.dispatch_press(Button::X, now);
        assert!(matches!(outcome, Outcome::None));
        assert_eq!(session.state.favorite_games.len(), 1);
        assert_eq!(session.state.route, Route::Favorites);

        // `Y` pelado tampoco quita dentro de Favorites (capa 1 libre);
        // ni `Select + X` quita ya en Favorites.
        let outcome = session.dispatch_press(Button::Y, now);
        assert!(matches!(outcome, Outcome::None));
        assert_eq!(session.state.favorite_games.len(), 1);
        assert_eq!(session.state.route, Route::Favorites);

        session.state.route = Route::RecentGames;
        session.state.recent_games.push(test_recent("recent"));
        session.state.recent_sel = 0;

        let outcome = session.dispatch_press(Button::X, now);
        assert!(matches!(outcome, Outcome::None));
        assert_eq!(session.state.recent_games.len(), 1);
        assert_eq!(session.state.route, Route::RecentGames);
    }

    #[test]
    fn navigation_save_enqueues_to_background_writer_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mut session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        session.wifi_startup_pending = false;

        // Cambiar de pestaña y navegar para disparar el guardado
        let now = Instant::now();
        session.state.route = Route::AllGames;
        session.state.allgame_sel = 2;
        session.tick(now);

        // El debounce de 500 ms aún no ha pasado, no debe haber escrito aún
        let nav_path = dir.path().join("navigation.toml");
        assert!(
            !nav_path.exists(),
            "antes del debounce no debe haber archivo"
        );

        // Avanzar 600 ms para pasar el debounce
        let later = now + Duration::from_millis(600);
        session.tick(later);

        // Ahora el hilo escritor debe haber persistido
        std::thread::sleep(Duration::from_millis(100));
        assert!(nav_path.exists(), "después del debounce debe haber archivo");

        let content = std::fs::read_to_string(&nav_path).unwrap();
        assert!(content.contains("allgame_sel = 2"));
    }

    #[test]
    fn save_before_power_flushes_persistence_queue_and_uses_sync_all() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let mut session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        session.wifi_startup_pending = false;

        // Encolar algunos guardados cambiando selección varias veces
        let now = Instant::now();
        session.state.route = Route::AllGames;
        session.state.allgame_sel = 1;
        session.tick(now);
        session.state.allgame_sel = 3;
        session.tick(now + Duration::from_millis(100));
        session.state.allgame_sel = 5;
        session.tick(now + Duration::from_millis(200));

        // save_before_power debe vaciar la cola y persistir con sync_all
        session.save_before_power();

        let nav_path = dir.path().join("navigation.toml");
        assert!(nav_path.exists());
        let content = std::fs::read_to_string(&nav_path).unwrap();
        assert!(content.contains("allgame_sel = 5"));
    }
}
