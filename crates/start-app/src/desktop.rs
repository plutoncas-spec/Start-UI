use std::error::Error;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gilrs::Gilrs;
use start_core::{Action, AppState, Catalog, Config, PlatformSnapshot, ResolvedPaths};
use start_gfx::{Framebuffer, TextRenderer};
use start_platform::desktop::{map_key, poll_gamepad, DesktopPresenter, GamepadState};
use start_platform::MockHal;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::PhysicalKey;
use winit::window::{Window, WindowId};

use crate::common::{LaunchRequest, Outcome, Session};

struct LaunchJob {
    child: std::process::Child,
    game: String,
}

struct App {
    session: Session,
    window: Option<Rc<Window>>,
    presenter: Option<DesktopPresenter>,
    gilrs: Option<Gilrs>,
    gamepad: GamepadState,
    launch: Option<LaunchJob>,
    scale: u32,
    sim_state: Option<std::path::PathBuf>,
}

pub fn run(
    config: Config,
    paths: ResolvedPaths,
    catalog: Catalog,
    text: TextRenderer,
    backend: &'static str,
    scale: u32,
    sim_state: Option<std::path::PathBuf>,
) -> Result<(), Box<dyn Error>> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Wait);

    let session = Session::new(
        config,
        paths,
        catalog,
        text,
        Box::new(MockHal::new()),
        backend,
    );
    let mut session = session;
    if let Some(path) = &sim_state {
        if let Some(nav) = load_sim_state(path) {
            session.state.restore(nav, &session.catalog);
        }
    }
    // `Session::new` ya lo aplicó; el `sim_state` del escritorio puede haber
    // sobrescrito la ruta, así que se vuelve a aplicar después de restaurar.
    session.apply_startup_screen();
    let mut app = App {
        session,
        window: None,
        presenter: None,
        gilrs: None,
        gamepad: GamepadState::new(),
        launch: None,
        scale: scale.clamp(1, 2),
        sim_state,
    };

    event_loop.run_app(&mut app)?;
    Ok(())
}

impl App {
    fn present(&mut self) {
        if let Some(presenter) = self.presenter.as_mut() {
            if let Err(error) = presenter.present(&self.session.fb) {
                log::error!("present failed: {error}");
            }
        }
    }

    fn save_sim_state(&self) {
        let Some(path) = &self.sim_state else {
            return;
        };
        let nav = self.session.state.navigation();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = toml::to_string(&nav) {
            let _ = std::fs::write(path, text);
        }
    }

    fn start_launch(&mut self, request: LaunchRequest, now: Instant) {
        self.session.reset_menu_modifier();
        self.session.draw(now);
        self.present();
        if let Some(presenter) = &self.presenter {
            presenter.set_visible(false);
        }

        match start_launcher::process::spawn(&request.plan, &request.env, request.log.as_deref()) {
            Ok(child) => {
                log::info!("launched {}", request.plan.describe());
                self.launch = Some(LaunchJob {
                    child,
                    game: request.game,
                });
            }
            Err(error) => {
                log::error!("cannot launch: {error}");
                if let Some(presenter) = &self.presenter {
                    presenter.set_visible(true);
                    presenter.focus();
                }
                self.session.launch_failed(&error.to_string(), now);
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
        }
    }

    fn poll_launch(&mut self, now: Instant) {
        let status = match self.launch.as_mut() {
            Some(job) => job.child.try_wait(),
            None => return,
        };

        match status {
            Ok(Some(status)) => {
                let job = self.launch.take().expect("launch job exists");
                self.session.reset_menu_modifier();
                if let Some(presenter) = &self.presenter {
                    presenter.set_visible(true);
                    presenter.focus();
                }
                self.session.launch_finished(&job.game, Some(status), now);
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            Ok(None) => {}
            Err(error) => {
                log::error!("waiting for the child failed: {error}");
                let job = self.launch.take();
                self.session.reset_menu_modifier();
                if let Some(presenter) = &self.presenter {
                    presenter.set_visible(true);
                    presenter.focus();
                }
                let game = job.map(|job| job.game).unwrap_or_default();
                self.session.launch_finished(&game, None, now);
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let scale = self.scale.clamp(1, 2);
        let attributes = Window::default_attributes()
            .with_title("Start-UI Preview (720×480)")
            .with_inner_size(PhysicalSize::new(
                self.session.config.ui.width * scale,
                self.session.config.ui.height * scale,
            ))
            .with_resizable(false);

        let window = match event_loop.create_window(attributes) {
            Ok(window) => Rc::new(window),
            Err(error) => {
                log::error!("cannot create window: {error}");
                event_loop.exit();
                return;
            }
        };

        match DesktopPresenter::new(window.clone()) {
            Ok(mut presenter) => {
                presenter.set_scale(scale);
                self.presenter = Some(presenter);
                self.window = Some(window.clone());
                self.session.state.dirty = true;
                window.request_redraw();
            }
            Err(error) => {
                log::error!("cannot create presenter: {error}");
                event_loop.exit();
                return;
            }
        }

        match Gilrs::new() {
            Ok(gilrs) => self.gilrs = Some(gilrs),
            Err(error) => log::warn!("gamepad support unavailable: {error}"),
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                self.save_sim_state();
                event_loop.exit();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.repeat {
                    return;
                }
                let pressed = event.state == ElementState::Pressed;
                if let PhysicalKey::Code(code) = event.physical_key {
                    if pressed && code == winit::keyboard::KeyCode::F2 {
                        self.scale = if self.scale == 1 { 2 } else { 1 };
                        let w = self.session.config.ui.width * self.scale;
                        let h = self.session.config.ui.height * self.scale;
                        if let Some(window) = &self.window {
                            let _ = window.request_inner_size(PhysicalSize::new(w, h));
                            window.request_redraw();
                        }
                        if let Some(presenter) = self.presenter.as_mut() {
                            presenter.set_scale(self.scale);
                        }
                        self.session.state.dirty = true;
                        return;
                    }
                    if pressed && code == winit::keyboard::KeyCode::Escape {
                        self.save_sim_state();
                        event_loop.exit();
                        return;
                    }
                    if let Some(button) = map_key(code) {
                        self.session.input.push((button, pressed));
                        self.session.state.dirty = true;
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                if self.launch.is_none() {
                    let now = Instant::now();
                    if !self.session.suspended {
                        self.session.draw(now);
                        self.session.state.dirty = false;
                    }
                    // Presenta siempre el último frame: mientras está
                    // "suspendida" la ventana permanece visible sin texto.
                    self.present();
                }
            }
            WindowEvent::Focused(true) => {
                self.session.repeat.clear();
                self.session.state.dirty = true;
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            return;
        }

        let now = Instant::now();
        if self.launch.is_some() {
            self.poll_launch(now);
            event_loop.set_control_flow(ControlFlow::WaitUntil(now + Duration::from_millis(120)));
            return;
        }

        if let Some(gilrs) = self.gilrs.as_mut() {
            poll_gamepad(gilrs, &mut self.gamepad, &mut self.session.input);
        }

        let input = self.session.handle_input(now);
        self.session.tick(now);
        self.session.refresh_status(now);
        let outcome = if matches!(input, Outcome::None) {
            self.session.poll_screen_timeout(now)
        } else {
            input
        };

        if self.session.auto_power_off_due {
            self.session.auto_power_off_due = false;
            self.session.save_before_power();
            self.save_sim_state();
            log::info!("auto power off: deadline reached during sleep (desktop preview exits)");
            event_loop.exit();
            return;
        }

        match outcome {
            Outcome::Suspend => {
                // La ventana sigue abierta y conserva el último frame: no hay
                // cortina de texto. Sólo vuelve con un toque de Power.
                self.session.mark_suspended();
                self.session.program_auto_power_off();
                log::info!("desktop preview: suspended (press Power to wake)");
            }
            Outcome::Quit => {
                self.save_sim_state();
                event_loop.exit();
                return;
            }
            Outcome::Reset => {
                self.session.save_before_power();
                self.save_sim_state();
                log::info!("power screen: Reset selected (desktop preview exits only)");
                event_loop.exit();
                return;
            }
            Outcome::PowerOff => {
                self.session.save_before_power();
                self.save_sim_state();
                log::info!("power screen: Power Off selected (desktop preview exits only)");
                event_loop.exit();
                return;
            }
            Outcome::Launch(request) => self.start_launch(*request, now),
            Outcome::None => {}
        }

        let osd_active = self.session.state.osd.visible(now).is_some();
        let redraw = !self.session.suspended
            && (self.session.state.dirty || self.session.config.ui.always_redraw || osd_active);
        if redraw {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }

        let mut next = now + Duration::from_millis(250);
        if redraw {
            next = now + Duration::from_millis(16);
        }
        if self.session.state.active_toast(now).is_some() {
            next = next.min(now + Duration::from_millis(100));
        }
        // El icono de Pin debe desaparecer exactamente a los 3 s también en
        // escritorio: despierta en el deadline para limpiarlo y repintar.
        if let Some(until) = self.session.state.pin_indicator_until {
            next = next.min(until);
        }
        // Splash: despertar en el próximo borde de parpadeo (500 ms) o al
        // terminar el fundido (150 ms) para repintar sin esperar al timeout.
        if let Some(deadline) = self.session.state.next_splash_deadline(now) {
            next = next.min(deadline);
        }
        // Portadas en vuelo: sondear al trabajador a ritmo de frame para
        // presentar la imagen en cuanto llegue, sin esperar 250 ms.
        if self.session.cover_cache.has_pending() {
            next = next.min(now + Duration::from_millis(16));
        }
        // Micro-zoom de carátula: despertar a ritmo de frame y cerrar el
        // estado exactamente en su vencimiento (120 ms), igual que el pin.
        if self.session.tab_entrance_active() {
            next = next.min(now + Duration::from_millis(16));
        }
        if let Some(deadline) = self.session.tab_entrance_deadline() {
            next = next.min(deadline);
        }
        // Auto-repetición mantenida (direccional o volumen): despertar en
        // su próximo paso para no cuantizar la cadencia al timeout de reposo.
        if let Some(deadline) = self.session.repeat_deadline() {
            next = next.min(deadline);
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.save_sim_state();
        if let Some(mut job) = self.launch.take() {
            let _ = job.child.kill();
            let _ = job.child.wait();
        }
    }
}

/// Duración del bucle de animación de la vista previa de instalación.
const INSTALL_PREVIEW_CYCLE: Duration = Duration::from_secs(3);

struct InstallPreviewApp {
    window: Option<Rc<Window>>,
    presenter: Option<DesktopPresenter>,
    text: TextRenderer,
    framebuffer: Framebuffer,
    started: Instant,
    scale: u32,
}

/// `--preview-install`: ventana de escritorio con la misma
/// `render_install_screen` del instalador en dispositivo, animando la
/// barra en bucle 0 % -> 100 %. Esc/Q (o cerrar la ventana) salen.
pub fn run_install_preview(scale: u32) -> Result<(), Box<dyn Error>> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = InstallPreviewApp {
        window: None,
        presenter: None,
        text: TextRenderer::embedded()?,
        framebuffer: Framebuffer::new(720, 480),
        started: Instant::now(),
        scale: scale.clamp(1, 2),
    };
    event_loop.run_app(&mut app)?;
    Ok(())
}

impl InstallPreviewApp {
    fn progress(&self) -> f32 {
        let cycle = INSTALL_PREVIEW_CYCLE.as_secs_f32();
        (self.started.elapsed().as_secs_f32() % cycle) / cycle
    }
}

impl ApplicationHandler for InstallPreviewApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("Start-UI Install Preview (720x480)")
            .with_inner_size(PhysicalSize::new(720 * self.scale, 480 * self.scale))
            .with_resizable(false);
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Rc::new(window),
            Err(error) => {
                log::error!("cannot create install preview window: {error}");
                event_loop.exit();
                return;
            }
        };
        match DesktopPresenter::new(window.clone()) {
            Ok(mut presenter) => {
                presenter.set_scale(self.scale);
                self.presenter = Some(presenter);
                self.window = Some(window.clone());
                window.request_redraw();
            }
            Err(error) => {
                log::error!("cannot create install preview presenter: {error}");
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.repeat || event.state != ElementState::Pressed {
                    return;
                }
                if let PhysicalKey::Code(code) = event.physical_key {
                    match code {
                        winit::keyboard::KeyCode::Escape | winit::keyboard::KeyCode::KeyQ => {
                            event_loop.exit()
                        }
                        winit::keyboard::KeyCode::F2 => {
                            self.scale = if self.scale == 1 { 2 } else { 1 };
                            if let Some(window) = &self.window {
                                let _ = window.request_inner_size(PhysicalSize::new(
                                    720 * self.scale,
                                    480 * self.scale,
                                ));
                                window.request_redraw();
                            }
                            if let Some(presenter) = &mut self.presenter {
                                presenter.set_scale(self.scale);
                            }
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                let progress = self.progress();
                if let Some(presenter) = &mut self.presenter {
                    start_ui::render_install_screen(&mut self.framebuffer, &self.text, progress);
                    if let Err(error) = presenter.present(&self.framebuffer) {
                        log::error!("install preview present failed: {error}");
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(16),
        ));
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

struct SplashPreviewApp {
    window: Option<Rc<Window>>,
    presenter: Option<DesktopPresenter>,
    text: TextRenderer,
    state: AppState,
    framebuffer: Framebuffer,
    scale: u32,
}

/// `--preview-splash`: ventana de escritorio con la misma
/// `draw_splash_screen` del dispositivo. El prompt parpadea con su ritmo
/// real; Enter/Z dispara el fundido y la preview vuelve a Splash en
/// bucle. Esc/Q (o cerrar la ventana) salen.
pub fn run_splash_preview(scale: u32) -> Result<(), Box<dyn Error>> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut state = AppState::new(PlatformSnapshot::mock());
    state.enter_splash(Instant::now());
    let mut app = SplashPreviewApp {
        window: None,
        presenter: None,
        text: TextRenderer::embedded()?,
        state,
        framebuffer: Framebuffer::new(720, 480),
        scale: scale.clamp(1, 2),
    };
    event_loop.run_app(&mut app)?;
    Ok(())
}

impl ApplicationHandler for SplashPreviewApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("Start-UI Splash Preview (720x480)")
            .with_inner_size(PhysicalSize::new(720 * self.scale, 480 * self.scale))
            .with_resizable(false);
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Rc::new(window),
            Err(error) => {
                log::error!("cannot create splash preview window: {error}");
                event_loop.exit();
                return;
            }
        };
        match DesktopPresenter::new(window.clone()) {
            Ok(mut presenter) => {
                presenter.set_scale(self.scale);
                self.presenter = Some(presenter);
                self.window = Some(window.clone());
                window.request_redraw();
            }
            Err(error) => {
                log::error!("cannot create splash preview presenter: {error}");
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.repeat || event.state != ElementState::Pressed {
                    return;
                }
                if let PhysicalKey::Code(code) = event.physical_key {
                    match code {
                        winit::keyboard::KeyCode::Escape | winit::keyboard::KeyCode::KeyQ => {
                            event_loop.exit()
                        }
                        winit::keyboard::KeyCode::Enter | winit::keyboard::KeyCode::KeyZ => {
                            let catalog = Catalog::default();
                            self.state.handle(Action::Confirm, &catalog, Instant::now());
                        }
                        winit::keyboard::KeyCode::F2 => {
                            self.scale = if self.scale == 1 { 2 } else { 1 };
                            if let Some(window) = &self.window {
                                let _ = window.request_inner_size(PhysicalSize::new(
                                    720 * self.scale,
                                    480 * self.scale,
                                ));
                                window.request_redraw();
                            }
                            if let Some(presenter) = &mut self.presenter {
                                presenter.set_scale(self.scale);
                            }
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(presenter) = &mut self.presenter {
                    start_ui::draw_splash_screen(
                        &mut self.framebuffer,
                        &self.text,
                        &self.state,
                        Instant::now(),
                    );
                    if let Err(error) = presenter.present(&self.framebuffer) {
                        log::error!("splash preview present failed: {error}");
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        self.state.tick(now);
        // Al completar el fundido la preview vuelve a Splash para poder
        // inspeccionar el parpadeo en bucle.
        if self.state.route != start_core::Route::Splash {
            self.state.enter_splash(now);
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(now + Duration::from_millis(16)));
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

fn load_sim_state(path: &std::path::Path) -> Option<start_core::Navigation> {
    let text = std::fs::read_to_string(path).ok()?;
    toml::from_str(&text).ok()
}
