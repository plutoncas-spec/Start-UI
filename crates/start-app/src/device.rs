use std::error::Error;
use std::time::{Duration, Instant};

use start_core::{Catalog, Config, ResolvedPaths};
use start_gfx::{Framebuffer, TextRenderer};
use start_platform::device::{EvdevInput, FbdevPresenter};
use start_platform::system::{self, PowerAction};
use start_platform::LinuxHal;

use crate::common::{Outcome, Session};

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

    let mut presenter = Some(FbdevPresenter::open()?);
    {
        let current = presenter.as_ref().unwrap();
        session.resize(current.width(), current.height());
    }

    // Session::new has already decoded bg.png and scanned the catalog, so the
    // complete first frame is ready. Present it immediately, before probing
    // evdev, to hand off straight from the bootlogo with no black frame.
    let first = Instant::now();
    session.draw(first);
    present(&mut presenter, &session.fb)?;
    session.state.dirty = false;
    log::info!("first frame presented directly over the bootlogo");

    let mut input = Some(EvdevInput::open()?);
    if input.as_ref().map(|input| input.is_empty()).unwrap_or(true) {
        log::warn!("no evdev gamepad found; only the launcher will be visible");
    }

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
        let outcome = session.handle_input(now);
        session.tick(now);
        if now >= next_status {
            session.refresh_status(now);
            next_status = now + Duration::from_secs(1);
        }

        match outcome {
            Outcome::Quit => break,
            Outcome::Reset => match system::perform(PowerAction::Reset) {
                Ok(()) => std::process::exit(0),
                Err(error) => log::error!("reboot failed: {error}; keeping the UI alive"),
            },
            Outcome::PowerOff => match system::perform(PowerAction::PowerOff) {
                Ok(()) => std::process::exit(0),
                Err(error) => log::error!("power off failed: {error}; keeping the UI alive"),
            },
            Outcome::Launch(request) => {
                session.draw(now);
                present(&mut presenter, &session.fb)?;
                session.state.dirty = false;

                // Player nativo por defecto en device; minarch queda como fallback.
                if let start_launcher::LaunchPlan::Minarch { core, rom, .. } = &request.plan {
                    let launch = start_player::Launch {
                        core: core.clone(),
                        rom: rom.clone(),
                        system: request.system.clone(),
                        game: request.game.clone(),
                    };
                    match start_player::run(launch, &session.text, &mut presenter, &mut input) {
                        Ok(()) => {
                            session.resync();
                            session.draw(Instant::now());
                            present(&mut presenter, &session.fb)?;
                            session.state.dirty = false;
                            continue;
                        }
                        Err(error) => {
                            log::error!("start-player failed: {error}; falling back to minarch");
                            let _ = std::fs::write("/tmp/start-player.log", format!("{error}\n"));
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

        if session.state.dirty || session.config.ui.always_redraw {
            session.draw(now);
            present(&mut presenter, &session.fb)?;
            session.state.dirty = false;
        }

        std::thread::sleep(Duration::from_millis(10));
    }

    Ok(())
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
