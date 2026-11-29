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
        let outcome = if let Some(req) = pending_auto_resume.take() {
            Outcome::Launch(req)
        } else {
            session.handle_input(now)
        };
        session.tick(now);
        if now >= next_status {
            session.refresh_status(now);
            next_status = now + Duration::from_secs(1);
        }

        match outcome {
            Outcome::Quit => break,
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

                // Player nativo por defecto en device; minarch queda como fallback.
                if let start_launcher::LaunchPlan::Minarch { core, rom, .. } = &request.plan {
                    let launch = start_player::Launch {
                        core: core.clone(),
                        rom: rom.clone(),
                        system: request.system.clone(),
                        game: request.game.clone(),
                        color_temperature: session.settings.color_temperature,
                        userdata: session.paths.userdata.clone(),
                    };
                    let ui_frame = session.fb.clone();
                    if let Some(p) = presenter.as_mut() {
                        p.clear_all_black();
                    }
                    // El modificador M pertenece al juego mientras éste corre:
                    // no heredamos su estado al entrar ni al volver.
                    session.reset_menu_modifier();
                    match start_player::run(launch, &session.text, &mut presenter, &mut input, Some(ui_frame)) {
                        Ok(()) => {
                            session.reset_menu_modifier();
                            if let Some(p) = presenter.as_mut() { p.resync(); }
                            session.resync();
                            session.draw(Instant::now());
                            present(&mut presenter, &session.fb)?;
                            session.state.dirty = false;
                            continue;
                        }
                        Err(error) => {
                            session.reset_menu_modifier();
                            if let Some(p) = presenter.as_mut() { p.resync(); }
                            log::error!("start-player failed: {error}");
                            let _ = std::fs::write("/tmp/start-player.log", format!("{error}\n"));
                            session.resync();
                            session.draw(Instant::now());
                            present(&mut presenter, &session.fb)?;
                            session.state.dirty = false;
                            continue;
                        }
                    }
                }

                // Fallback: el boot script evalúa /tmp/next tras salir.
                let command = start_launcher::process::command_line(&request.plan);
                if let Err(error) = start_launcher::process::queue_next(&command) {
                    session.launch_failed(&error.to_string(), now);
                    continue;
                }

                drop(input.take());
                drop(presenter.take());
                return Ok(());
            }
            Outcome::None => {}
        }

        // El BaseOS puede repintar el bootlogo tarde durante el arranque.
        // Refrescamos sin entrada durante 1,2 s y mientras el OSD esté vigente.
        if session.state.dirty
            || session.config.ui.always_redraw
            || now < boot_settled_until
            || session.state.osd.visible(now).is_some()
        {
            session.draw(now);
            present(&mut presenter, &session.fb)?;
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
    let system = session.catalog.systems.iter().find(|s| s.tag.eq_ignore_ascii_case(&system_tag))?;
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
