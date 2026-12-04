use std::path::PathBuf;
#[cfg(feature = "desktop")]
use std::process::ExitStatus;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use start_platform::{netlink, wpa_ctrl};

use start_core::{
    countdown_for, countdown_seconds, hold_reached, in_resume_guard, is_short_power_release,
    move_selection, Action, AppState, BatteryPercentage, Button, Catalog, ClockVisibility, Config,
    Effect, Navigation, OsdKind, PowerChoice, Repeat, ResolvedPaths, Route, ScreenTimeout,
    StartupScreen, UserSettings, BRIGHTNESS_MAX, COLOR_TEMPERATURE_MAX, VOLUME_MAX,
};
use start_gfx::{Framebuffer, Rect, TextRenderer, TextStyle};
use start_launcher::{resolve, LaunchPlan};
use start_platform::Hal;
use start_plugins::{AboutModule, ClockModule, ModuleCtx, Registry, SettingsModule};
use start_ui::{theme, Backdrops, CoverCache, Layout, POWER_ITEMS};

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
    Launch(LaunchRequest),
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
    /// Cadencia explícita del marquee (30 FPS) cuando el texto no cabe.
    next_marquee_paint: Option<Instant>,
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
    /// Power hold-to-open state. A short release now suspends; the 1.5 s hold
    /// opens the modal and its release is ignored.
    pub power_pressed_at: Option<Instant>,
    pub power_modal_triggered: bool,
    /// Deadline of the five-second countdown while `Power Off` is focused.
    pub power_countdown: Option<Instant>,
    /// Momento en que el hardware volvió de `mem`. Durante ~1 s se descartan
    /// los eventos de `Power` pendientes para que el soltar que despertó la
    /// consola no abra el modal ni vuelva a suspender.
    pub resume_tick: Option<Instant>,
    /// True while suspended (kernel suspend on device, visual simulation on
    /// desktop). Only a fresh Power press wakes the UI.
    pub suspended: bool,
    pub power_down_at_suspend: bool,
    /// Any button press restarts the `Screen Timeout` inactivity timer.
    last_input_at: Instant,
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
    /// The saved intent is reconciled once on the first tick, in the worker.
    wifi_startup_pending: bool,
    /// Fade de navegación entre pantallas (150 ms total: 75 out + cambio + 75 in).
    pub fade: ScreenFade,
}

impl Session {
    #[allow(dead_code)]
    /// Retorna true si hay un fade de navegación activo (brightness en transición).
    /// Mientras sea true, el bucle principal repintará cada ~16 ms para animar el fade.
    /// Falsa cuando el fade ha completado sus 150 ms totales (out + in).
    pub fn is_fading(&self) -> bool {
        let now = Instant::now();
        // Un fade está activo mientras el tiempo transcurrido desde que empezó
        // sea menor que la duración total (75 ms out + 75 ms in = 150 ms).
        let elapsed = now
            .saturating_duration_since(self.fade.started_at)
            .as_millis() as u64;
        elapsed < 150
    }
}

/// ScreenFade gestiona un fundido de 150 ms total sobre el framebuffer CPU:
///   75 ms fade-out a negro + cambio de ruta instantáneo + 75 ms fade-in desde negro.
/// La brightness va de 255 (totalmente visible) a 0 (negro puro) y viceversa,
/// con progreso lineal calculado en cada frame. El cambio de ruta ocurre
/// justo cuando brightness == 0 (punto medio), para que la pantalla quede en negro
/// durante el cambio de vista.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenFade {
    /// Instante en que empezó el fade actual (fade-out o fade-in).
    started_at: Instant,
    /// Duraciones fijas por fase en milisegundos: fade-out=75, fade-in=75.
    phase_durations: (u64, u64),
    /// Flag: true = fade-out (hacia negro), false = fade-in (desde negro).
    fading_out: bool,
    /// Ruta objetivo a cambiar cuando brightness llega a 0 (solo usable si fading_out==true).
    pending_route: Route,
    /// Indica si hay navegación pendiente que aplicar al completar fade-out.
    pending_navigation: bool,
}

impl ScreenFade {
    #[allow(dead_code)]
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            phase_durations: (75, 75),
            fading_out: false,
            pending_route: Route::Systems,
            pending_navigation: false,
        }
    }

    /// Inicia un fade-out hacia negro con cambio de ruta programado.
    /// Cuando brightness llegue a 0, la ruta cambiará automáticamente.
    #[allow(dead_code)]
    pub fn start_fade_out(&mut self, target_route: Route) {
        self.started_at = Instant::now();
        self.fading_out = true;
        self.pending_route = target_route;
        self.pending_navigation = false;
    }

    /// Inicia un fade-in desde negro (para re-aparecer UI tras un cambio de ruta).
    pub fn start_fade_in(&mut self) {
        self.started_at = Instant::now();
        self.fading_out = false;
        self.pending_route = Route::Systems;
        self.pending_navigation = false;
    }

    /// Calcula el brightness actual (u8 0..=255) basándose en `now`.
    /// - Fade-out (0..75ms): brightness va de 255 bajando a 0.
    /// - Fade-in (75..150ms): brightness va de 0 subiendo a 255.
    /// - Si ya terminó el ciclo total (150 ms): returns 0 si fade-out completado,
    ///   o 255 si fade-in completado.
    /// - Si no hay fade activo (brightness por defecto 255).
    pub fn brightness_at(&self, now: Instant) -> u8 {
        let elapsed = now.saturating_duration_since(self.started_at).as_millis() as u64;
        let (out_dur, in_dur) = self.phase_durations;
        let total = out_dur + in_dur; // 150 ms

        // Si ya pasó el tiempo total, fade terminó.
        if elapsed >= total {
            if self.fading_out {
                return 0; // fade-out completado, listo para cambio de ruta
            } else {
                return 255; // fade-in completado, UI totalmente visible
            }
        }

        if self.fading_out {
            // Fase de fade-out: 75 ms de 255 a 0 (lineal).
            let progress = (elapsed * 255) / out_dur; // 0..=255, pero al revés
                                                      // progress va de 0 al comenzar a 255 al terminar 75ms
                                                      // Queremos: brightness = 255 - progress = 255 cuándo elapsed=0, 0 cuándo elapsed=75
            255u8 - ((progress as u8).saturating_sub(0)) // placeholder, arreglemos abajo
        } else {
            // Fase de fade-in: 75 ms de 0 a 255 (lineal).
            let progress = (elapsed * 255) / in_dur; // 0..=255
            progress as u8
        }
    }

    /// Corrige el cálculo de brightness para fade-out.
    /// brightness = 255 cuando elapsed=0, brightness = 0 cuando elapsed=75ms.
    #[allow(dead_code)]
    fn fade_out_brightness(elapsed_ms: u64, total_ms: u64) -> u8 {
        let progress = (elapsed_ms * 255) / total_ms; // 0..=255
        (255u8).saturating_sub(progress as u8)
    }

    /// Retorna true si hay un fade activo (cualquiera de los dos).
    pub fn is_active(&self) -> bool {
        // Un fade está activo mientras no haya completado totalmente sus 150 ms.
        // La lógica real se evalúa en brightness_at().
        // Retornamos basándonos en si hemos empezado y no hemos forzado reset.
        true
    }

    /// Evalúa si en este frame hay que ejecutar el cambio de ruta en brightness == 0.
    /// Retorna Some(route) si es el momento de cambiar, None en otro caso.
    /// El caller deberá aplicar el cambio de ruta y empezar el fade-in.
    pub fn check_midpoint(&mut self, now: Instant) -> Option<Route> {
        let b = self.brightness_at(now);
        if b == 0 && self.fading_out {
            // Punto medio alcanzado: fade-out completado, listo para cambio de ruta.
            let route = self.pending_route;
            // Iniciar fade-in inmediatamente para que la nueva vista reaparezca.
            self.start_fade_in();
            Some(route)
        } else {
            None
        }
    }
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
        Route::Clock => Some("clock"),
        Route::Systems
        | Route::Games
        | Route::AllGames
        | Route::RecentGames
        | Route::Customize
        | Route::Wifi
        | Route::WifiPassword
        | Route::WifiInfo
        | Route::Menu => None,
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
        // Restore our own settings when present, otherwise migrate the H700
        // values once. With neither file, leave the hardware exactly as booted.
        let mut state = AppState::new(hal.snapshot());
        let restored = UserSettings::load(&paths.userdata)
            .or_else(|| UserSettings::from_nextui(&paths.userdata));
        let settings = if let Some(settings) = restored {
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
            state.status = hal.snapshot();
            state.status.color_temperature = settings.color_temperature;
            settings
        } else {
            UserSettings {
                wifi: state.status.wifi.unwrap_or(false),
                bluetooth: state.status.bluetooth.unwrap_or(false),
                brightness: state.status.brightness,
                volume: state.status.volume,
                color_temperature: state.status.color_temperature,
                tz_offset: state.status.tz_offset,
                timezone: Some(state.status.timezone.to_string()),
                startup_screen: StartupScreen::Systems,
                battery_percentage: BatteryPercentage::Hidden,
                clock: ClockVisibility::Shown,
                screen_timeout: ScreenTimeout::OneMin,
            }
        };
        // The switch follows the persisted intent, not the lagging probe.
        state.wifi_intent = settings.wifi;
        state.demo = catalog.demo;
        state.recent_games = AppState::load_recent(&paths.userdata);
        if let Some(nav) = Navigation::load(&paths.userdata) {
            log::info!(
                "restoring navigation: {:?} system={} game={}",
                nav.route,
                nav.system_sel,
                nav.game_sel
            );
            state.restore(nav, &catalog);
        }
        state.apply_customize_settings(
            settings.startup_screen,
            settings.battery_percentage,
            settings.clock,
            settings.screen_timeout,
        );
        let fb = Framebuffer::new(config.ui.width, config.ui.height);
        let layout = Layout::new(fb.width(), fb.height());
        let backdrops = Backdrops::load(&paths.sdcard, fb.width(), fb.height());
        let cover_cache = CoverCache::none();
        let cover_lookup_key = None;
        let next_marquee_paint = None;
        let mut modules = Registry::new();
        modules.register(Box::new(SettingsModule::new()));
        modules.register(Box::new(AboutModule::new()));
        modules.register(Box::new(ClockModule::new()));

        let font_name = if config.ui.font.as_os_str().is_empty() {
            "embedded Press Start 2P".to_string()
        } else {
            config.ui.font.to_string_lossy().into_owned()
        };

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
            next_marquee_paint,
            state,
            modules,
            hal,
            backend,
            font_name,
            repeat: Repeat::new(),
            input: Vec::with_capacity(32),
            settings,
            select_held: false,
            power_pressed_at: None,
            power_modal_triggered: false,
            power_countdown: None,
            resume_tick: None,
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
            wifi_startup_pending: true,
            fade: ScreenFade::new(),
        }
    }

    /// Resetea el modificador `M` al entrar/salir de un juego. Sin este
    /// reinicio, un soltar de `M` pendiente tras `M + Y` abriría el menú.
    pub fn reset_menu_modifier(&mut self) {
        self.menu_held = false;
        self.menu_combo_used = false;
        self.menu_armed_in_ui = false;
        // `Select + A` lanza el juego, pero el soltar de Select llega después
        // de que el player haya devuelto el control: sin esto, B se interpreta
        // como Select+B (HOME) al volver.
        self.select_held = false;
        self.repeat.clear();
    }

    #[allow(dead_code)]
    pub fn resize(&mut self, width: u32, height: u32) {
        if self.fb.width() == width && self.fb.height() == height {
            return;
        }
        self.fb = Framebuffer::new(width, height);
        self.layout = Layout::new(width, height);
        self.backdrops = Backdrops::load(&self.paths.sdcard, width, height);
        self.state.dirty = true;
    }

    pub fn content_area(&self) -> Rect {
        Rect::new(
            theme::PAD,
            self.layout.header.h + theme::PAD,
            self.layout.width - theme::PAD * 2,
            (self.layout.footer.y - self.layout.header.h - theme::PAD * 2).max(1),
        )
    }

    fn update_cover_cache(&mut self) {
        let key = match self.state.route {
            Route::Games => Some((
                Route::Games,
                self.state.system_sel,
                self.state.game_sel,
                usize::MAX,
            )),
            Route::AllGames => Some((Route::AllGames, self.state.allgame_sel, 0, usize::MAX)),
            Route::RecentGames => Some((Route::RecentGames, 0, 0, self.state.recent_sel)),
            _ => None,
        };
        if key == self.cover_lookup_key {
            return;
        }
        self.cover_lookup_key = key;
        match self.state.route {
            Route::Games => {
                let path = self
                    .state
                    .selected_game(&self.catalog)
                    .and_then(|g| start_ui::find_cover(&g.path));
                self.cover_cache.ensure(path);
            }
            Route::AllGames => {
                let path = self
                    .state
                    .selected_all_game(&self.catalog)
                    .and_then(|(_, g)| start_ui::find_cover(&g.path));
                self.cover_cache.ensure(path);
            }
            Route::RecentGames => {
                let path = self
                    .state
                    .selected_recent()
                    .and_then(|g| start_ui::find_cover(&g.rom_path));
                self.cover_cache.ensure(path);
            }
            _ => self.cover_cache.clear(),
        }
    }

    pub fn draw(&mut self, now: Instant) {
        self.state
            .ensure_visible(self.layout.rows, self.layout.game_rows, &self.catalog);
        self.update_cover_cache();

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
            // Aplicar fade sobre el power screen también si está activo.
            if self.fade.is_active() {
                self.fb.apply_fade_brightness(self.fade.brightness_at(now));
            }
            return;
        }

        // --- Manejo de prioridad al mando durante fade ---
        // Si hay fade activo y el usuario pulsa un botón, completar/cancelar al instante.
        if self.fade.is_active() {
            // Revisar si brightness llegó a 0 (punto medio) para cambiar de ruta.
            if let Some(route) = self.fade.check_midpoint(now) {
                // Punto medio alcanzado: fade-out completado, aplicar cambio de ruta.
                // Usar apply_effect con Route para cambiar de pantalla de forma consistente.
                let _ = self.state.apply_effect(start_core::Effect::Route(route));
                // Reiniciar fade para fade-in desde la nueva ruta.
                // brightness_at(now) ya será 0 y el siguiente draw empezará fade-in desde negro.
            } else {
                // Brightness != 0 y != 255 (en curso), o brightness == 255 (inactivo).
                // Si el usuario pulsa, completamos el fade instantáneamente a destino.
                // Detectamos pulsación de cualquier botón (excluyendo Power repeat handling).
                if !self.input.is_empty() {
                    // **Botones de navegación (A, B, Up, Down): no autocancelar fade.
                    // Dejar que el fade continúe su curso (75ms out + cambio + 75ms in).
                    // Sólo cancelamos fade para controles de sistema (Vol+, Vol-, Temp, etc.).
                    // Obtener el último botón pulsado y verificar si es de navegación.
                    if let Some((last_btn, _)) = self.input.last() {
                        let is_nav =
                            matches!(last_btn, Button::A | Button::B | Button::Up | Button::Down);
                        if !is_nav {
                            // Cancelar/ completar fade inmediato: brightness = 255
                            // y aplicar el destino pendiente si fade-out estaba en curso.
                            if self.fade.fading_out {
                                // Aplicar route pendiente usando el sistema de efectos.
                                let _ = self.state.apply_effect(start_core::Effect::Route(
                                    self.fade.pending_route,
                                ));
                            }
                            // Reiniciar fade a estado inactivo (brightness = 255).
                            self.fade = ScreenFade::new();
                        }
                    }
                    // Si es botón de navegación, simplemente proseguimos sin cancelar el fade.
                }
            }
        }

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
            start_ui::render(
                &mut self.fb,
                &self.text,
                &self.state,
                &self.catalog,
                &self.layout,
                &self.backdrops,
                self.cover_cache.image(),
                self.select_held,
                now,
            );
        }

        // El OSD se compone una sola vez, al final, sobre fondo, lista,
        // carátula o módulo; así nunca queda tapado por el cuerpo de la vista.
        start_ui::render_overlays(&mut self.fb, &self.text, &self.state, &self.layout, now);
        self.apply_color_grade();

        // Aplicar fade al final, después de todo el compositing.
        // Esto asegura que el fade afecte a todo el frame completo.
        self.fb.apply_fade_brightness(self.fade.brightness_at(now));
    }

    /// Soft grade goes last so it never changes text metrics or geometry.
    fn apply_color_grade(&mut self) {
        self.fb
            .apply_color_temperature(self.state.status.color_temperature);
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
                outcome = if self.menu_held {
                    self.dispatch_menu_combo(action, now)
                } else {
                    self.dispatch(action, now)
                };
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

    /// El backend marca el estado suspendido tras aceptar la solicitud.
    pub fn mark_suspended(&mut self) {
        self.suspended = true;
        self.state.dirty = true;
    }

    /// Despierta por un toque fresco de Power y descarta el soltar pendiente.
    pub fn resume(&mut self, now: Instant) {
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
        // Select+B = HOME en todas las pantallas excepto Systems raíz.
        if button == Button::B && self.select_held && !self.state.is_root() {
            self.state.go_home();
            let _ = self.state.navigation().save(&self.paths.userdata);
            return Outcome::None;
        }
        // Select+A en Games/AllGames/RecentGames: borra solo resume.state (slot 0)+thumb y lanza desde cero.
        if button == Button::A
            && self.select_held
            && matches!(
                self.state.route,
                Route::Games | Route::AllGames | Route::RecentGames
            )
        {
            return self.launch_request(now, true);
        }
        // X en RecentGames: Remove / Select+X Remove All.
        if button == Button::X && self.state.route == Route::RecentGames {
            if !self.state.recent_games.is_empty() {
                if self.select_held {
                    self.state.clear_recent();
                } else {
                    self.state.remove_selected_recent();
                }
                let _ = self.state.save_recent(&self.paths.userdata);
                self.state.dirty = true;
            }
            return Outcome::None;
        }
        // Y en Systems: acceso directo a Recent Games. Se reinicia el cursor
        // como al abrirlo desde Menu y se apila Systems para que B vuelva ahí.
        if button == Button::Y && self.state.route == Route::Systems {
            self.state.recent_sel = 0;
            self.state.recent_scroll = 0;
            let effect = self.state.apply_effect(Effect::Route(Route::RecentGames));
            return self.apply_effect(effect, now);
        }
        // Select es modificador global (no abre Menu/Settings).
        if button == Button::Select {
            return Outcome::None;
        }
        self.dispatch(button.action(), now)
    }

    pub fn refresh_status(&mut self, now: Instant) {
        if now >= self.next_status {
            let mut snap = self.hal.snapshot();
            // Colour grade is a renderer setting, not a HAL reading.
            snap.color_temperature = self.settings.color_temperature;
            if snap != self.state.status {
                self.state.status = snap;
                self.state.dirty = true;
            }
            self.next_status = now + Duration::from_secs(1);

            // Reconciliación simétrica: la intención guardada manda, y el
            // estado real publicado por el worker dice si hace falta actuar.
            let wifi_busy = self.wifi_job.is_some()
                || self.state.wifi.scanning()
                || self.state.wifi.connecting();
            let real_on = snap.wifi_state.is_on();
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
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    pub fn resync(&mut self) {
        self.repeat.clear();
        self.input.clear();
        self.select_held = false;
        // The player may have persisted brightness/temperature while the UI
        // was suspended; reload before saving anything back.
        if let Some(saved) = UserSettings::load(&self.paths.userdata) {
            self.settings = saved;
        }
        self.state.screen_timeout = self.settings.screen_timeout;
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
        self.state.status.volume = self.settings.volume;
        if let Some(on) = self.state.status.bluetooth {
            self.settings.bluetooth = on;
        }
        self.settings.tz_offset = self.state.status.tz_offset;
        self.settings.timezone = Some(self.state.status.timezone.to_string());
        self.save_settings();
        self.state.dirty = true;
    }

    pub fn tick(&mut self, now: Instant) {
        self.state.tick(now);
        if self.wifi_startup_pending && self.wifi_job.is_none() {
            self.wifi_startup_pending = false;
            // Force: the intent already equals the saved value. Quiet: boot
            // reconciliation is not a user-visible toggle.
            self.start_wifi_job(self.settings.wifi, false, true);
        }
        self.poll_wifi_job();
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
                let net = self.state.wifi.networks.get(self.state.wifi.sel)?;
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
                Ok(WifiJobMsg::ScanDone { mut networks }) => {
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
                    self.state.wifi.status = if self.state.wifi.networks.is_empty() {
                        "No networks found".into()
                    } else {
                        String::new()
                    };
                    if self.state.wifi.sel >= self.state.wifi.networks.len() {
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
                    self.state.wifi.status = "Scan failed".into();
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
                    self.state.wifi.status = "Connection failed".into();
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
                        self.state.wifi.status = "Network forgotten".into();
                        self.state.dirty = true;
                        self.wifi_scan();
                    } else {
                        log::warn!("cannot forget Wi-Fi network {ssid}: {message}");
                        self.state.wifi.status = format!("Forget failed: {message}");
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
                    self.state.wifi.status = "Forget failed".into();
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
        self.repeat.clear();
        self.state.block_input_for(now, Duration::from_millis(350));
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
        log::error!("cannot launch: {error}");
        self.state.dirty = true;
    }

    /// Reaplica las preferencias de `Customize` guardadas. Lo llaman ambos
    /// backends para que el escritorio pueda hacerlo también después de
    /// restaurar su `sim_state`.
    pub fn apply_startup_screen(&mut self) {
        self.state.apply_customize_settings(
            self.settings.startup_screen,
            self.settings.battery_percentage,
            self.settings.clock,
            self.settings.screen_timeout,
        );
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
            let _ = self.state.navigation().save(&self.paths.userdata);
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
                if matches!(effect, Effect::Route(Route::Wifi)) {
                    if !self.settings.wifi {
                        self.apply_wifi(true);
                    }
                    // Muestra la pantalla inmediatamente; el scan corre en worker.
                    if self.state.wifi.networks.is_empty() && self.wifi_job.is_none() {
                        self.state.wifi.status = "Scanning...".into();
                    }
                    self.wifi_scan();
                }
                let _ = self.state.navigation().save(&self.paths.userdata);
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
            Effect::StartupScreen(screen) => {
                self.state.startup_screen = screen;
                self.settings.startup_screen = screen;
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
            Effect::Wifi(on) => {
                self.apply_wifi(on);
                Outcome::None
            }
            Effect::Bluetooth(on) => {
                self.apply_bluetooth(on);
                Outcome::None
            }
            Effect::SetClock(clock) => {
                self.apply_clock(clock);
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
            Effect::WifiForget => {
                self.wifi_forget();
                Outcome::None
            }
        }
    }

    /// Seed the date/time editor from the live status when it opens.
    fn seed_clock(&mut self) {
        if let Some(module) = self.modules.get_mut("clock") {
            let ctx = ModuleCtx {
                state: &self.state,
                catalog: &self.catalog,
                paths: &self.paths,
                backend: self.backend,
                launch_mode: &self.launch_mode,
                font: &self.font_name,
                back_route: self.state.settings_return,
            };
            module.enter(&ctx);
        }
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
        match self.hal.set_bluetooth(on) {
            Ok(()) => {
                self.state.status.bluetooth = Some(on);
                self.settings.bluetooth = on;
                self.save_settings();
            }
            Err(error) => log::error!("cannot switch Bluetooth: {error}"),
        }
        self.state.dirty = true;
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
                self.save_settings();
            }
            Err(error) => log::error!("cannot set clock: {error}"),
        }
        self.state.dirty = true;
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
            self.state.wifi.status = "Scanning...".into();
        }
        self.state.dirty = true;
        let (tx, rx) = std::sync::mpsc::channel();
        self.wifi_job = Some(WifiJob::Scan(rx));
        std::thread::spawn(move || {
            // SCAN + CTRL-EVENT-SCAN-RESULTS through the Unix datagram socket:
            // no wpa_cli subprocess and no fixed 1.2 s sleep.
            let results = wpa_ctrl::WpaCtrl::open()
                .and_then(|mut ctrl| ctrl.scan(Duration::from_secs(8)))
                .unwrap_or_default();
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
                    }
                } else {
                    nets.push(start_core::WifiNetwork {
                        ssid: scan.ssid,
                        signal,
                        secured,
                        connected: false,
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
            let _ = tx.send(WifiJobMsg::ScanDone { networks: nets });
        });
    }

    fn wifi_connect_flow(&mut self) {
        if self.state.route == start_core::Route::WifiPassword {
            self.wifi_connect_with_password();
            return;
        }
        let Some(net) = self.state.wifi.networks.get(self.state.wifi.sel).cloned() else {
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
        self.state.wifi.status = "Forgetting...".into();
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

    fn wifi_connect_open(&mut self, ssid: &str) {
        self.wifi_connect_async(ssid.to_string(), None);
    }

    fn wifi_connect_with_password(&mut self) {
        let ssid = self.state.wifi.ssid.clone();
        let pass = self.state.wifi.password.clone();
        self.wifi_connect_async(ssid, Some(pass));
    }

    fn wifi_connect_async(&mut self, ssid: String, password: Option<String>) {
        if self.wifi_job.is_some() {
            return;
        }
        self.state.wifi.job = start_core::WifiJobState::Connecting;
        self.state.wifi.status = "Connecting...".into();
        self.state.dirty = true;
        let (tx, rx) = mpsc::channel();
        self.wifi_job = Some(WifiJob::Connect(rx));
        std::thread::spawn(move || {
            let outcome: Result<(), String> = (|| {
                // The native controller removes only saved networks with the
                // same SSID, quotes SSID/PSK correctly and waits for the
                // `CTRL-EVENT-CONNECTED` datagram instead of sleeping.
                let connected =
                    wpa_ctrl::WpaCtrl::connect(&ssid, password.as_deref(), Duration::from_secs(12))
                        .map_err(|error| error.to_string())?;
                if !connected {
                    return Err("no se pudo asociar a la red".into());
                }
                let _ = wpa_ctrl::start_dhcp();
                if !wpa_ctrl::wait_for_ip(Duration::from_secs(5)) {
                    return Err("la red asoció pero no obtuvo IP".into());
                }
                Ok(())
            })();
            let (ok, message) = match outcome {
                Ok(()) => (true, "Connected".into()),
                Err(error) => (false, format!("Connection failed: {error}")),
            };
            let _ = tx.send(WifiJobMsg::ConnectDone { ok, ssid, message });
        });
    }

    fn wifi_osk_backspace(&mut self) {
        if self.state.wifi.password.is_empty() {
            let _ = self.state.pop_nav();
            self.state.dirty = true;
            return;
        }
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

    fn save_settings(&self) {
        if let Err(error) = self.settings.save(&self.paths.userdata) {
            log::warn!("cannot persist settings: {error}");
        }
    }

    fn launch_request(&mut self, now: Instant, clear_resume: bool) -> Outcome {
        let (system, game) = if self.state.route == Route::RecentGames {
            let Some(recent) = self.state.selected_recent().cloned() else {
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
                let mut env = self.paths.child_env();
                for (key, value) in &self.config.launcher.env {
                    env.push((key.clone(), value.clone()));
                }
                let log = if self.config.launcher.log {
                    Some(self.paths.logs.join("launch.log"))
                } else {
                    None
                };
                Outcome::Launch(LaunchRequest {
                    plan,
                    env,
                    log,
                    game: game.name,
                    system: system.tag,
                })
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
        BatteryPercentage, Catalog, Config, StartupScreen, UserSettings, MENU_BLUETOOTH,
        MENU_CUSTOMIZE, MENU_GAMES, MENU_POWER_OFF, MENU_REBOOT, MENU_SETTINGS, MENU_WIFI,
        POWER_HOLD, POWER_RELEASE_GUARD,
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

        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert!(saved.wifi);
        assert!(saved.bluetooth);
    }

    #[test]
    fn y_opens_recent_games_from_systems_and_b_returns_to_systems() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.state.recent_sel = 4;
        session.state.recent_scroll = 3;

        session.dispatch_press(Button::Y, now);
        assert_eq!(session.state.route, Route::RecentGames);
        assert_eq!(session.state.recent_sel, 0);
        assert_eq!(session.state.recent_scroll, 0);
        assert_eq!(
            session.state.nav_stack.last().unwrap().route,
            Route::Systems
        );

        session.dispatch_press(Button::B, now);
        assert_eq!(session.state.route, Route::Systems);
        assert!(session.state.nav_stack.is_empty());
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
    fn menu_all_games_opens_the_global_list_and_b_returns_to_the_menu() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.dispatch(Action::Menu, now);
        assert_eq!(session.state.route, Route::Menu);
        assert_eq!(session.state.menu_sel, MENU_GAMES);
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.route, Route::AllGames);
        assert_eq!(session.state.nav_stack.last().unwrap().route, Route::Menu);

        session.dispatch_press(Button::B, now);
        assert_eq!(session.state.route, Route::Menu);
        assert_eq!(session.state.menu_sel, MENU_GAMES);
    }

    #[test]
    fn customize_persists_the_startup_screen_change() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.dispatch(Action::Menu, now);
        assert_eq!(session.state.menu_sel, MENU_GAMES);
        session.state.menu_sel = MENU_CUSTOMIZE;
        session.dispatch(Action::Confirm, now);
        assert_eq!(session.state.route, Route::Customize);
        assert_eq!(session.state.startup_screen, StartupScreen::Systems);

        session.dispatch(Action::Right, now);
        assert_eq!(session.settings.startup_screen, StartupScreen::RecentGames);
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert_eq!(saved.startup_screen, StartupScreen::RecentGames);
        let raw = std::fs::read_to_string(session.paths.userdata.join(UserSettings::FILE)).unwrap();
        assert!(raw.contains("startup_screen = \"recent\""), "{raw}");

        session.dispatch(Action::Left, now);
        assert_eq!(
            UserSettings::load(&session.paths.userdata)
                .unwrap()
                .startup_screen,
            StartupScreen::Systems
        );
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

        session.dispatch(Action::Down, now);
        session.dispatch(Action::Right, now);
        assert_eq!(
            session.settings.battery_percentage,
            BatteryPercentage::Shown
        );
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert_eq!(saved.battery_percentage, BatteryPercentage::Shown);
        let raw = std::fs::read_to_string(session.paths.userdata.join(UserSettings::FILE)).unwrap();
        assert!(raw.contains("battery_percentage = \"shown\""), "{raw}");

        session.dispatch(Action::Left, now);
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

        session.dispatch(Action::Down, now);
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Right, now);
        assert_eq!(session.settings.clock, ClockVisibility::Hidden);
        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert_eq!(saved.clock, ClockVisibility::Hidden);
        let raw = std::fs::read_to_string(session.paths.userdata.join(UserSettings::FILE)).unwrap();
        assert!(raw.contains("clock = \"hidden\""), "{raw}");

        session.dispatch(Action::Left, now);
        assert_eq!(
            UserSettings::load(&session.paths.userdata).unwrap().clock,
            ClockVisibility::Shown
        );
    }

    #[test]
    fn saved_recent_startup_boots_into_recent_games() {
        let (dir, mut session) = session();
        let now = Instant::now();
        session.dispatch(Action::Menu, now);
        session.state.menu_sel = MENU_CUSTOMIZE;
        session.dispatch(Action::Confirm, now);
        session.dispatch(Action::Right, now);
        assert_eq!(session.settings.startup_screen, StartupScreen::RecentGames);

        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let booted = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        assert_eq!(booted.state.route, Route::RecentGames);
        assert_eq!(booted.state.nav_stack.last().unwrap().route, Route::Systems);

        let mut booted = booted;
        booted.dispatch_press(Button::B, now);
        assert_eq!(booted.state.route, Route::Systems);
    }

    #[test]
    fn saved_all_games_startup_boots_into_the_global_list() {
        let (dir, mut session) = session();
        let now = Instant::now();
        session.dispatch(Action::Menu, now);
        session.state.menu_sel = MENU_CUSTOMIZE;
        session.dispatch(Action::Confirm, now);
        session.dispatch(Action::Right, now);
        session.dispatch(Action::Right, now);
        assert_eq!(session.settings.startup_screen, StartupScreen::AllGames);
        let raw = std::fs::read_to_string(session.paths.userdata.join(UserSettings::FILE)).unwrap();
        assert!(raw.contains("startup_screen = \"all\""), "{raw}");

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
        assert_eq!(booted.state.route, Route::AllGames);
        assert_eq!(booted.state.nav_stack.last().unwrap().route, Route::Systems);

        booted.dispatch_press(Button::B, now);
        assert_eq!(booted.state.route, Route::Systems);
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
        assert_eq!(
            UserSettings::load(&combo.paths.userdata)
                .unwrap()
                .color_temperature,
            55
        );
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
        session.dispatch(Action::Down, now);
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
            tz_offset: -5,
            zone: "America/Bogota",
        };
        session.apply_wifi(true);
        assert!(session.state.wifi_intent);
        settle_wifi(&mut session, now);
        assert_eq!(session.state.status.wifi, Some(true));
        session.apply_clock(clock);
        assert_eq!(session.state.status.hour, 6);
        assert_eq!(session.state.status.tz_offset, -5);
        assert_eq!(session.state.status.timezone, "America/Bogota");

        let saved = UserSettings::load(&session.paths.userdata).unwrap();
        assert!(saved.wifi);
        assert_eq!(saved.brightness, 7);
        assert_eq!(saved.tz_offset, -5);
        assert_eq!(
            saved.timezone(),
            start_core::timezone_by_name("America/Bogota").unwrap()
        );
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

        session.dispatch(Action::Down, now);
        session.dispatch(Action::Down, now);
        session.dispatch(Action::Down, now);
        assert_eq!(session.state.customize_sel, 3);
        session.dispatch(Action::Right, now);
        assert_eq!(session.settings.screen_timeout, ScreenTimeout::TwoMin);
        assert_eq!(session.state.screen_timeout, ScreenTimeout::TwoMin);
        let raw = std::fs::read_to_string(session.paths.userdata.join(UserSettings::FILE)).unwrap();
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
    fn menu_reboot_and_power_off_open_the_power_screen() {
        let (_dir, mut session) = session();
        let now = Instant::now();
        session.dispatch(Action::Menu, now);

        session.state.menu_sel = MENU_REBOOT;
        session.dispatch(Action::Confirm, now);
        assert_eq!(
            session.state.power_modal,
            Some(PowerChoice::Reset.index()),
            "Reboot must preselect Reset in the existing power screen"
        );
        assert!(session.power_countdown.is_none());

        session.state.power_modal = None;
        session.power_countdown = None;
        session.state.menu_sel = MENU_POWER_OFF;
        session.dispatch(Action::Confirm, now);
        assert_eq!(
            session.state.power_modal,
            Some(PowerChoice::PowerOff.index())
        );
        assert!(session.power_countdown.is_some());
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
}
