use std::path::PathBuf;
#[cfg(feature = "desktop")]
use std::process::ExitStatus;
use std::time::{Duration, Instant};

use start_core::{
    Action, AppState, Button, Catalog, Config, Effect, Navigation, Overlay, Repeat, ResolvedPaths,
    Route, UserSettings, BRIGHTNESS_MAX, VOLUME_MAX,
};
use start_gfx::{Framebuffer, Rect, TextRenderer};
use start_launcher::{resolve, LaunchPlan};
use start_platform::Hal;
use start_plugins::{AboutModule, ClockModule, ModuleCtx, Registry, SettingsModule};
use start_ui::{theme, Backdrops, Layout};

/// A launch ready to be spawned by the backend.
/// The desktop backend spawns the child itself; the device backend only needs
/// `plan` because the boot script runs `/tmp/next` after this process exits.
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

/// What the input/state machine asks the backend to do.
pub enum Outcome {
    None,
    Quit,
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
    pub state: AppState,
    pub modules: Registry,
    pub hal: Box<dyn Hal>,
    pub backend: &'static str,
    pub launch_mode: String,
    pub font_name: String,
    pub repeat: Repeat,
    pub input: Vec<(Button, bool)>,
    pub settings: UserSettings,
    next_status: Instant,
    wifi_retry_at: Option<Instant>,
    wifi_retries: u8,
}

/// Module that owns the full-screen body of a route, if any.
fn plugin_id(route: Route) -> Option<&'static str> {
    match route {
        Route::Settings => Some("settings"),
        Route::About => Some("about"),
        Route::Clock => Some("clock"),
        Route::Systems | Route::Games => None,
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
            if let Err(error) = hal.set_wifi(settings.wifi) {
                log::warn!("cannot restore Wi-Fi: {error}");
            }
            state.status = hal.snapshot();
            settings
        } else {
            UserSettings {
                wifi: state.status.wifi.unwrap_or(false),
                brightness: state.status.brightness,
                volume: state.status.volume,
                tz_offset: state.status.tz_offset,
                timezone: Some(state.status.timezone.to_string()),
            }
        };
        state.demo = catalog.demo;
        if let Some(nav) = Navigation::load(&paths.userdata) {
            log::info!(
                "restoring navigation: {:?} system={} game={}",
                nav.route,
                nav.system_sel,
                nav.game_sel
            );
            state.restore(nav, &catalog);
        }
        let fb = Framebuffer::new(config.ui.width, config.ui.height);
        let layout = Layout::new(fb.width(), fb.height());
        let backdrops = Backdrops::load(&paths.sdcard, fb.width(), fb.height());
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
            state,
            modules,
            hal,
            backend,
            font_name,
            repeat: Repeat::new(),
            input: Vec::with_capacity(32),
            settings,
            next_status: Instant::now() + Duration::from_secs(1),
            wifi_retry_at: None,
            wifi_retries: 0,
        }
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

    pub fn draw(&mut self, now: Instant) {
        self.state
            .ensure_visible(self.layout.rows, self.layout.game_rows, &self.catalog);

        let module = if self.state.overlay == Overlay::Menu {
            None
        } else {
            plugin_id(self.state.route)
        };
        let Some(module) = module else {
            start_ui::render(
                &mut self.fb,
                &self.text,
                &self.state,
                &self.catalog,
                &self.layout,
                &self.backdrops,
                now,
            );
            return;
        };

        start_ui::render_shell(
            &mut self.fb,
            &self.text,
            &self.state,
            &self.catalog,
            &self.layout,
            &self.backdrops,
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
        start_ui::render_overlays(&mut self.fb, &self.text, &self.state, &self.layout, now);
    }

    /// Drain queued samples, apply auto-repeat and return at most one effect.
    pub fn handle_input(&mut self, now: Instant) -> Outcome {
        if self.state.input_blocked(now) {
            self.input.clear();
            return Outcome::None;
        }

        let mut outcome = Outcome::None;
        let len = self.input.len();
        for index in 0..len {
            let (button, pressed) = self.input[index];
            if pressed {
                if self.repeat.press(button, now) {
                    outcome = self.dispatch(button.action(), now);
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
                outcome = self.dispatch(action, now);
            }
        }
        outcome
    }

    pub fn refresh_status(&mut self, now: Instant) {
        if now >= self.next_status {
            self.state.status = self.hal.snapshot();
            self.state.dirty = true;
            self.next_status = now + Duration::from_secs(1);

            // The H700 brings wlan0 up slightly after the launcher starts, so
            // a saved "on" setting is retried a few times instead of being
            // lost on every boot.
            if self.settings.wifi && !matches!(self.state.status.wifi, Some(true)) {
                if self.wifi_retries < 15 && self.wifi_retry_at.is_none_or(|at| now >= at) {
                    self.wifi_retries += 1;
                    self.wifi_retry_at = Some(now + Duration::from_secs(2));
                    self.apply_wifi(true);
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
        self.state.status = self.hal.snapshot();
        self.settings.volume = self.state.status.volume;
        self.settings.brightness = self.state.status.brightness;
        self.settings.tz_offset = self.state.status.tz_offset;
        self.settings.timezone = Some(self.state.status.timezone.to_string());
        self.save_settings();
        self.state.dirty = true;
    }

    pub fn tick(&mut self, now: Instant) {
        self.state.tick(now);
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
        self.state.toast(message, now, Duration::from_secs(3));
        self.state.dirty = true;
    }

    pub fn launch_failed(&mut self, error: &str, now: Instant) {
        self.repeat.clear();
        self.state.toast(
            format!("Cannot launch: {error}"),
            now,
            Duration::from_secs(4),
        );
        self.state.dirty = true;
    }

    fn dispatch(&mut self, action: Action, now: Instant) -> Outcome {
        // Physical volume keys are a system function: they work over every
        // route and every module before its own key handling runs.
        let effect = match action {
            Action::VolumeUp => Effect::Volume(1),
            Action::VolumeDown => Effect::Volume(-1),
            _ => {
                let module = if self.state.overlay == Overlay::Menu {
                    None
                } else {
                    plugin_id(self.state.route)
                };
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
                        handler.handle(action, &ctx)
                    } else {
                        self.state.handle(action, &self.catalog, now)
                    }
                } else {
                    self.state.handle(action, &self.catalog, now)
                }
            }
        };

        if matches!(effect, Effect::Launch | Effect::Route(_)) {
            let _ = self.state.navigation().save(&self.paths.userdata);
        }

        match effect {
            Effect::None => Outcome::None,
            Effect::Quit => Outcome::Quit,
            Effect::Reset => Outcome::Reset,
            Effect::PowerOff => Outcome::PowerOff,
            Effect::Route(Route::Clock) => {
                self.seed_clock();
                self.state.route = Route::Clock;
                self.state.dirty = true;
                Outcome::None
            }
            Effect::Route(route) => {
                self.state.route = route;
                self.state.dirty = true;
                Outcome::None
            }
            Effect::Launch => self.launch_request(now),
            Effect::Brightness(level) => {
                self.apply_brightness(level);
                Outcome::None
            }
            Effect::Volume(delta) => {
                self.apply_volume(delta);
                Outcome::None
            }
            Effect::Wifi(on) => {
                self.apply_wifi(on);
                Outcome::None
            }
            Effect::SetClock(clock) => {
                self.apply_clock(clock);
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
            }
            Err(error) => log::error!("cannot set volume: {error}"),
        }
        self.state.dirty = true;
    }

    fn apply_wifi(&mut self, on: bool) {
        match self.hal.set_wifi(on) {
            Ok(()) => {
                self.state.status.wifi = Some(on);
                self.settings.wifi = on;
                self.wifi_retries = 0;
                self.wifi_retry_at = None;
                self.save_settings();
            }
            Err(error) => log::error!("cannot switch Wi-Fi: {error}"),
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

    fn save_settings(&self) {
        if let Err(error) = self.settings.save(&self.paths.userdata) {
            log::warn!("cannot persist settings: {error}");
        }
    }

    fn launch_request(&mut self, now: Instant) -> Outcome {
        let Some(system) = self.state.selected_system(&self.catalog).cloned() else {
            return Outcome::None;
        };
        let Some(game) = self.state.selected_game(&self.catalog).cloned() else {
            return Outcome::None;
        };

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
                self.state.toast(
                    format!("Launching {}", game.name),
                    now,
                    Duration::from_secs(5),
                );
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
    use start_core::{Catalog, Config, UserSettings};
    use start_gfx::TextRenderer;
    use start_platform::MockHal;

    fn session() -> (tempfile::TempDir, Session) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.userdata = dir.path().to_path_buf();
        let paths = config.resolved();
        let session = Session::new(
            config,
            paths,
            Catalog::default(),
            TextRenderer::embedded().unwrap(),
            Box::new(MockHal::new()),
            "test",
        );
        (dir, session)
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
    fn brightness_wifi_and_clock_effects_reach_the_hal_and_settings() {
        let (_dir, mut session) = session();
        let now = Instant::now();

        session.dispatch(Action::Menu, now);
        session.state.menu_sel = 1;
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
}
