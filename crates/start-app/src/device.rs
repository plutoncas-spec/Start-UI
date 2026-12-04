use std::error::Error;
use std::time::{Duration, Instant};

use start_core::{Catalog, Config, ResolvedPaths};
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

    // Motor gráfico unificado: abrir EGL/GLESv2 una sola vez y prestarlo a
    // start-player; FbdevPresenter se conserva como fallback. `gpu.is_some()`
    // usa `(g.w, g.h)`; si `gpu.is_none()`, dimensiones de FbdevPresenter.
    let mut gpu = start_player::gpu::Gpu::open().ok();
    let mut presenter = Some(FbdevPresenter::open()?);
    {
        let (w, h) = if let Some(g) = gpu.as_ref() {
            (g.w, g.h)
        } else if let Some(p) = presenter.as_ref() {
            (p.width(), p.height())
        } else {
            (720, 480)
        };
        session.resize(w, h);
    }

    // Session::new has already decoded bg.png and scanned the catalog, so the
    // complete first frame is ready. Present it immediately, before probing
    // evdev, to hand off straight from the bootlogo with no black frame.
    let first = Instant::now();
    let boot_settled_until = first + Duration::from_millis(1200);
    session.draw(first);
    // === Zoom suave de encendido: 6 frames VSync ≈100 ms (ease cúbica) ===
    // sube textura en negro (0.94,0.0), expande 0.94→1.00, termina 1.0.
    if let Some(g) = gpu.as_mut() {
        g.present_framebuffer_zoom(
            session.fb.pixels(),
            session.fb.width(),
            session.fb.height(),
            0.94,
            0.0,
        );
        for step in 1..=6u8 {
            let t = ease((step as f32) / 6.0);
            let scale = 0.94 + 0.06 * t;
            g.present_framebuffer_zoom(
                session.fb.pixels(),
                session.fb.width(),
                session.fb.height(),
                scale,
                t,
            );
        }
        g.present_framebuffer(
            session.fb.pixels(),
            session.fb.width(),
            session.fb.height(),
            1.0,
        );
    } else if let Some(p) = presenter.as_mut() {
        // fallback `present_boot_handoff` solo si `gpu.is_none()`.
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
        // Snapshot antes de procesar input para detectar cambio de `Route`.
        let prev_route = session.state.route;
        let prev_fb = session.fb.clone();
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
                let ui_frame = session.fb.clone();
                // `gpu` prestado; NO se llama a `p.clear_all_black()`.
                // El modificador M pertenece al juego mientras éste corre:
                // no heredamos su estado al entrar ni al volver.
                session.reset_menu_modifier();
                match start_player::run(
                    launch,
                    &session.text,
                    &mut presenter,
                    &mut input,
                    Some(ui_frame),
                    &mut gpu,
                ) {
                    Ok(()) => {
                        session.reset_menu_modifier();
                        if let Some(p) = presenter.as_mut() {
                            p.resync();
                        }
                        session.resync();
                        // Resetear last_input_at; dibujar; presentar vía `present`.
                        session.last_input_at = Instant::now();
                        session.draw(Instant::now());
                        present(&mut gpu, &mut presenter, &session.fb)?;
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
                        session.last_input_at = Instant::now();
                        session.draw(Instant::now());
                        present(&mut gpu, &mut presenter, &session.fb)?;
                        session.state.dirty = false;
                    }
                }
            }
            Outcome::None => {}
        }

        // === Zoom suave de navegación entre vistas (Route), 4 out + 4 in ≈130 ms ===
        // Systems↔Games/Settings/submenús, avanzar o retroceder. Sin render loop.
        if session.state.route != prev_route {
            if let Some(g) = gpu.as_mut() {
                // avanza si prev==Systems; retrocede si nueva==Systems.
                let advancing = prev_route == start_core::Route::Systems;
                let retreating = session.state.route == start_core::Route::Systems;
                session.draw(now);
                // 4 frames out (prev_fb): advancing scale=1.0+0.05t / retreating scale=1.0-0.05t; brightness=1.0-t.
                for step in 1..=4u8 {
                    let t = ease((step as f32) / 4.0);
                    let scale = if advancing {
                        1.0 + 0.05 * t
                    } else if retreating {
                        1.0 - 0.05 * t
                    } else {
                        1.0
                    };
                    let brightness = 1.0 - t;
                    g.present_framebuffer_zoom(
                        prev_fb.pixels(),
                        prev_fb.width(),
                        prev_fb.height(),
                        scale,
                        brightness,
                    );
                }
                // 4 frames in (session.fb): advancing scale=0.95+0.05t / retreating scale=1.05-0.05t; brightness=t.
                for step in 1..=4u8 {
                    let t = ease((step as f32) / 4.0);
                    let scale = if advancing {
                        0.95 + 0.05 * t
                    } else if retreating {
                        1.05 - 0.05 * t
                    } else {
                        1.0
                    };
                    let brightness = t;
                    g.present_framebuffer_zoom(
                        session.fb.pixels(),
                        session.fb.width(),
                        session.fb.height(),
                        scale,
                        brightness,
                    );
                }
                // Termina session.fb a 1.0 + dirty=false.
                g.present_framebuffer(
                    session.fb.pixels(),
                    session.fb.width(),
                    session.fb.height(),
                    1.0,
                );
                session.state.dirty = false;
            }
        }

        // El BaseOS puede repintar el bootlogo tarde durante el arranque.
        // Refrescamos sin entrada durante 1,2 s y mientras el OSD esté vigente.
        if !session.suspended
            && (session.state.dirty
                || session.config.ui.always_redraw
                || now < boot_settled_until
                || session.state.osd.visible(now).is_some())
        {
            session.draw(now);
            present(&mut gpu, &mut presenter, &session.fb)?;
            session.state.dirty = false;
        }

        std::thread::sleep(Duration::from_millis(10));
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
    gpu: &mut Option<start_player::gpu::Gpu>,
    presenter: &mut Option<FbdevPresenter>,
    framebuffer: &Framebuffer,
) -> Result<(), Box<dyn Error>> {
    if let Some(g) = gpu.as_mut() {
        // Motor unificado: presentar por GPU a pantalla completa, brillo 1.0.
        g.present_framebuffer(
            framebuffer.pixels(),
            framebuffer.width(),
            framebuffer.height(),
            1.0,
        );
        return Ok(());
    }
    // Fallback: FbdevPresenter cuando `gpu.is_none()`.
    if let Some(presenter) = presenter.as_mut() {
        presenter.present(framebuffer)?;
    }
    Ok(())
}

/// Curva cúbica ease(t) = t*t*(3.0 - 2.0*t), 0..=1 (misma que start-player).
fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
