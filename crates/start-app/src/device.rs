use std::error::Error;
use std::time::{Duration, Instant};

use start_core::{Catalog, Config, ResolvedPaths, Route};
use start_gfx::{Framebuffer, TextRenderer};
use start_platform::device::{EvdevInput, FbdevPresenter};
use start_platform::system::{self, PowerAction};
use start_platform::LinuxHal;

use crate::common::{LaunchRequest, Outcome, Session};

pub fn run(
    config: Config,
    paths: ResolvedPaths,
    catalog: Catalog,
    text: TextRenderer,
    backend: &'static str,
) -> Result<(), Box<dyn Error>> {
    // Start-UI fija el modo reposo (schedutil + GPU a máximo) al arrancar;
    // start-player alterna `performance` mientras dura el juego. Sin shell.
    if let Err(error) = start_platform::governor::apply(start_platform::governor::CpuMode::Auto) {
        log::warn!("cannot apply auto CPU governor at startup: {error}");
    }

    let mut session = Session::new(
        config,
        paths,
        catalog,
        text,
        Box::new(LinuxHal::new()),
        backend,
    );
    session.apply_startup_screen();

    let mut presenter = Some(FbdevPresenter::open()?);
    {
        let current = presenter.as_ref().unwrap();
        session.resize(current.width(), current.height());
    }

    // Session::new has already decoded bg.png and scanned the catalog, so the
    // complete first frame is ready. Present it immediately, before probing
    // evdev, to hand off straight from the bootlogo with no black frame.
    let first = Instant::now();
    let boot_settled_until = first + Duration::from_millis(1200);
    session.draw(first);
    if let Some(p) = presenter.as_mut() {
        p.present_boot_handoff(&session.fb)?;
    }
    session.state.dirty = false;
    log::info!("first frame presented directly over the bootlogo");

    let mut input = Some(EvdevInput::open()?);
    if input.as_ref().map(|input| input.is_empty()).unwrap_or(true) {
        log::warn!("no evdev gamepad found; only the launcher will be visible");
    }

    // Auto-resume estilo slot.: si existe marcador, lanzar automáticamente tras mostrar UI.
    let mut pending_auto_resume: Option<LaunchRequest> = resolve_auto_resume(&session);

    let mut samples = Vec::with_capacity(32);
    let mut next_status = first + Duration::from_secs(1);

    loop {
        if let Some(input) = input.as_mut() {
            input.poll(&mut samples);
            for sample in &samples {
                session.input.push(*sample);
            }
        }

        let now = Instant::now();
        let input_outcome = if let Some(req) = pending_auto_resume.take() {
            Outcome::Launch(req)
        } else {
            session.handle_input(now)
        };
        session.tick(now);
        let outcome = if matches!(input_outcome, Outcome::None) {
            let timeout = session.poll_screen_timeout(now);
            if matches!(timeout, Outcome::None) {
                input_outcome
            } else {
                timeout
            }
        } else {
            input_outcome
        };
        if now >= next_status {
            session.refresh_status(now);
            next_status = now + Duration::from_secs(1);
        }

        match outcome {
            Outcome::Quit => break,
            Outcome::Suspend => {
                // Native H700 sleep blocks until KEY_POWER wakes the kernel.
                // On return the hardware is restored, so we drop the pending
                // Power release and resume immediately with a ~1 s guard.
                session.mark_suspended();
                let brightness = session.settings.brightness;
                if let Err(error) = system::suspend(brightness) {
                    log::error!("suspend failed: {error}; keeping the UI awake");
                    session.resume(now);
                } else {
                    if let Some(input) = input.as_mut() {
                        input.drain();
                    }
                    let wake_now = Instant::now();
                    session.resume(wake_now);
                    log::info!("resumed from hardware sleep; Power release ignored for 1s");
                }
            }
            Outcome::Reset => {
                log::info!("power screen: Reset selected; syncing and rebooting");
                match system::perform(PowerAction::Reset) {
                    Ok(()) => std::process::exit(0),
                    Err(error) => log::error!("reboot failed: {error}; keeping the UI alive"),
                }
            }
            Outcome::PowerOff => {
                log::info!("power screen: Power Off selected; syncing and powering off");
                match system::perform(PowerAction::PowerOff) {
                    Ok(()) => std::process::exit(0),
                    Err(error) => log::error!("power off failed: {error}; keeping the UI alive"),
                }
            }
            Outcome::Launch(request) => {
                session.state.dirty = false;

                // En device el único lanzador es `start-player`, en proceso.
                // No hay handoff por /tmp/next ni ejecutable minarch.elf.
                let start_launcher::LaunchPlan::Player { core, rom } = &request.plan else {
                    log::error!(
                        "device backend rejects non-native plan: {}",
                        request.plan.describe()
                    );
                    session.launch_failed(
                        "only the native start-player can launch games on device",
                        now,
                    );
                    continue;
                };

                let launch = start_player::Launch {
                    core: core.clone(),
                    rom: rom.clone(),
                    system: request.system.clone(),
                    game: request.game.clone(),
                    color_temperature: session.settings.color_temperature,
                    userdata: session.paths.userdata.clone(),
                };
                // --- Fade-out real de 75 ms sobre framebuffer CPU ---
                // 5 pasos × 15 ms aplicando apply_fade_brightness desde 255 a 0,
                // con present() en cada paso para que el hardware vea la transición.
                let mut fade_step: u8 = 255;
                let step_duration = Duration::from_millis(15);
                for _ in 0..5u32 {
                    if let Some(p) = presenter.as_mut() {
                        session.fb.apply_fade_brightness(fade_step);
                        let _ = p.present(&session.fb);
                    }
                    fade_step = fade_step.saturating_sub(51); // 255/5 ≈ 51, rounded
                    std::thread::sleep(step_duration);
                }
                // Asegurar que el último paso quede en 0 para clear_all_black.
                session.fb.apply_fade_brightness(0);
                // --- Fade-out completado, ahora sí limpiar y ceder a start-player ---
                if let Some(p) = presenter.as_mut() {
                    p.clear_all_black();
                }
                // El modificador M pertenece al juego mientras éste corre:
                // no heredamos su estado al entrar ni al volver.
                session.reset_menu_modifier();
                match start_player::run(
                    launch,
                    &session.text,
                    &mut presenter,
                    &mut input,
                    Some(ui_frame),
                ) {
                    Ok(()) => {
                        session.reset_menu_modifier();
                        if let Some(p) = presenter.as_mut() {
                            p.resync();
                        }
                        session.resync();
                        session.draw(Instant::now());
                        present(&mut presenter, &session.fb)?;
                        // --- Resetear last_input_at y iniciar fade-in ---
                        // Evita que poll_screen_timeout suspenda la pantalla 2 s después.
                        session.last_input_at = Instant::now();
                        session.state.dirty = true;
                        session.fade.start_fade_in();
                        session.state.dirty = false;
                    }
                    Err(error) => {
                        session.reset_menu_modifier();
                        if let Some(p) = presenter.as_mut() {
                            p.resync();
                        }
                        log::error!("start-player failed: {error}");
                        session.launch_failed(&error.to_string(), now);
                        session.resync();
                        session.draw(Instant::now());
                        // --- Resetear last_input_at y iniciar fade-in ---
                        // Evita que poll_screen_timeout suspenda la pantalla 2 s después.
                        session.last_input_at = Instant::now();
                        session.state.dirty = true;
                        session.fade.start_fade_in();
                        session.state.dirty = false;
                    }
                }
            }
            Outcome::None => {}
        }

        // El BaseOS puede repintar el bootlogo tarde durante el arranque.
        // Refrescamos sin entrada durante 1,2 s y mientras el OSD esté vigente.
        // Mientras haya un fade activo, forzamos repintado a ~16 ms para animarlo.
        // Cuando termine, volvemos al reposo bajo demanda (sleep 10 ms).
        let repaint_interval = if session.is_fading() {
            // Fade activo: repintar cada ~16 ms (60 FPS equivalente para la animación).
            Duration::from_millis(16)
        } else {
            // Sin fade: reposo bajo demanda, 0 % CPU.
            Duration::from_millis(10)
        };

        if !session.suspended
            && (session.state.dirty
                || session.config.ui.always_redraw
                || now < boot_settled_until
                || session.state.osd.visible(now).is_some())
        {
            session.draw(now);
            present(&mut presenter, &session.fb)?;
            session.state.dirty = false;
        }

        std::thread::sleep(repaint_interval);
    }

    Ok(())
}

fn resolve_auto_resume(session: &Session) -> Option<LaunchRequest> {
    let sd = session.paths.sdcard.clone();
    let (system_tag, rom_path) = start_player::read_auto_resume(&sd)?;
    if !rom_path.is_file() {
        start_player::clear_auto_resume(&sd);
        return None;
    }
    let system = session
        .catalog
        .systems
        .iter()
        .find(|s| s.tag.eq_ignore_ascii_case(&system_tag))?;
    let game = system.games.iter().find(|g| g.path == rom_path)?;
    let plan = start_launcher::resolve(&session.config, &session.paths, system, game).ok()?;
    Some(LaunchRequest {
        plan,
        env: Vec::new(),
        log: None,
        game: game.name.clone(),
        system: system.tag.clone(),
    })
}
fn present(
    presenter: &mut Option<FbdevPresenter>,
    framebuffer: &Framebuffer,
) -> Result<(), Box<dyn Error>> {
    if let Some(presenter) = presenter.as_mut() {
        presenter.present(framebuffer)?;
    }
    Ok(())
}
