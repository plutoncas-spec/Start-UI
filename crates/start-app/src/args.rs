use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    Display,
    Input,
    Hal,
}

#[derive(Debug)]
pub struct Args {
    pub config: Option<PathBuf>,
    pub screenshot: Option<PathBuf>,
    pub demo: bool,
    pub probe: Option<Probe>,
    pub device: bool,
    /// Desktop preview integer scale (1 or 2).
    pub scale: u32,
    /// Restore/save preview navigation state from this directory.
    pub sim_state: Option<PathBuf>,
    /// Vista previa de escritorio de la pantalla de instalación.
    pub preview_install: bool,
    /// Vista previa de escritorio de la pantalla de arranque (Splash).
    pub preview_splash: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            config: None,
            screenshot: None,
            demo: false,
            probe: None,
            device: false,
            scale: 1,
            sim_state: None,
            preview_install: false,
            preview_splash: false,
        }
    }
}

pub enum Command {
    Run(Args),
    Help,
    Version,
    /// Instalación/actualización en dispositivo desde un paquete ZIP.
    Install(PathBuf),
    /// Pantalla estática de mensaje temprano.
    SplashText(String),
}

pub fn parse_from<I>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let mut parsed = Args::default();

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--config" | "-c" => {
                parsed.config = Some(PathBuf::from(iter.next().ok_or("--config needs a path")?));
            }
            "--screenshot" => {
                parsed.screenshot = Some(PathBuf::from(
                    iter.next().ok_or("--screenshot needs a path")?,
                ));
            }
            "--demo" => parsed.demo = true,
            "--device" => parsed.device = true,
            "--scale" => {
                let value = iter.next().ok_or("--scale needs 1 or 2")?;
                parsed.scale = match value.as_str() {
                    "1" => 1,
                    "2" => 2,
                    other => return Err(format!("unknown scale `{other}` (expected 1 or 2)")),
                };
            }
            "--sim-state" => {
                parsed.sim_state = Some(PathBuf::from(
                    iter.next().ok_or("--sim-state needs a path")?,
                ));
            }
            "--probe" => {
                let value = iter.next().ok_or("--probe needs display|input|hal")?;
                parsed.probe = Some(match value.as_str() {
                    "display" => Probe::Display,
                    "input" => Probe::Input,
                    "hal" => Probe::Hal,
                    other => {
                        return Err(format!(
                            "unknown probe `{other}` (expected display, input or hal)"
                        ))
                    }
                });
            }
            "--install" => {
                return Ok(Command::Install(PathBuf::from(
                    iter.next().ok_or("--install needs a zip path")?,
                )))
            }
            "--splash-text" => {
                return Ok(Command::SplashText(
                    iter.next().ok_or("--splash-text needs a message")?,
                ))
            }
            "--help" | "-h" => return Ok(Command::Help),
            "--version" | "-V" => return Ok(Command::Version),
            "--preview-install" => parsed.preview_install = true,
            "--preview-splash" => parsed.preview_splash = true,
            other => return Err(format!("unknown argument `{other}` (try --help)")),
        }
    }

    Ok(Command::Run(parsed))
}

pub fn help() -> &'static str {
    "\
Start-UI - minimal launcher for the Anbernic RG34XX

USAGE:
    start-ui [OPTIONS]

OPTIONS:
    -c, --config <PATH>      Configuration file (default: ./config.toml)
        --demo               Use the built-in demo catalog
        --scale <1|2>        Desktop preview scale (1=720x480, 2=1440x960)
        --screenshot <PATH>  Render one frame to a PPM file and exit
        --probe display      Print framebuffer geometry and exit
        --probe input        List input devices and print events for 3 s
        --probe hal          Print a platform snapshot and exit
        --install <ZIP>      Install/update from a StartUI.zip and exit
        --preview-install    Preview the install screen on desktop (Esc/Q closes)
        --preview-splash     Preview the splash screen on desktop (Esc/Q closes)
        --splash-text <TXT>  Show a static splash message and wait
        --device             Use the fbdev/evdev backend (device builds)
    -h, --help               Show this help
    -V, --version            Show the version

CONTROLS (desktop preview):
    Arrows       D-pad          Z / Enter    A
    X / Backspace B             A            X
    S            Y              Q / W        L1 / R1
    M / Tab      Menu           Space / RShift Select
    F2           Toggle 1x/2x   Esc          Close preview
"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_from(args.iter().map(|arg| (*arg).to_string()))
    }

    #[test]
    fn parses_run_options() {
        match parse(&["--demo", "--device", "--screenshot", "out.ppm"]).unwrap() {
            Command::Run(args) => {
                assert!(args.demo);
                assert!(args.device);
                assert_eq!(args.screenshot, Some(PathBuf::from("out.ppm")));
            }
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn parses_install_and_splash_text() {
        match parse(&["--install", "/mnt/sdcard/StartUI.zip"]).unwrap() {
            Command::Install(path) => assert_eq!(path, PathBuf::from("/mnt/sdcard/StartUI.zip")),
            _ => panic!("expected install"),
        }
        match parse(&["--splash-text", "INSERT TF2 CARD"]).unwrap() {
            Command::SplashText(text) => assert_eq!(text, "INSERT TF2 CARD"),
            _ => panic!("expected splash text"),
        }
        assert!(parse(&["--install"]).is_err());
    }

    #[test]
    fn parses_preview_install() {
        match parse(&["--preview-install"]).unwrap() {
            Command::Run(args) => assert!(args.preview_install),
            _ => panic!("expected run"),
        }
        match parse(&["--scale", "2", "--preview-install"]).unwrap() {
            Command::Run(args) => assert!(args.preview_install && args.scale == 2),
            _ => panic!("expected run"),
        }
        match parse(&["--preview-install", "--scale", "2"]).unwrap() {
            Command::Run(args) => assert!(args.preview_install && args.scale == 2),
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn parses_preview_splash() {
        match parse(&["--preview-splash"]).unwrap() {
            Command::Run(args) => assert!(args.preview_splash),
            _ => panic!("expected run"),
        }
        match parse(&["--preview-splash", "--scale", "2"]).unwrap() {
            Command::Run(args) => assert!(args.preview_splash && args.scale == 2),
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn parses_probes() {
        match parse(&["--probe", "display"]).unwrap() {
            Command::Run(args) => assert_eq!(args.probe, Some(Probe::Display)),
            _ => panic!("expected run"),
        }
        assert!(parse(&["--probe", "nope"]).is_err());
        assert!(parse(&["--probe"]).is_err());
    }

    #[test]
    fn help_and_version_short_circuit() {
        assert!(matches!(parse(&["--help"]).unwrap(), Command::Help));
        assert!(matches!(parse(&["-V"]).unwrap(), Command::Version));
    }

    #[test]
    fn rejects_unknown_flags() {
        assert!(parse(&["--nope"]).is_err());
    }
}
