mod args;
mod common;
#[cfg(feature = "desktop")]
mod desktop;
#[cfg(feature = "device")]
mod device;
mod installer;

use std::error::Error;
use std::path::PathBuf;
use std::time::Instant;

use args::{Args, Command, Probe};
use common::Session;
use start_core::{Catalog, Config, ResolvedPaths};
use start_gfx::TextRenderer;
use start_launcher::{demo, scan, ScanOptions};
use start_platform::{Hal, MockHal};

#[cfg(feature = "device")]
use start_platform::LinuxHal;

type AppResult = Result<(), Box<dyn Error>>;

/// Instante de proceso para la telemetría de arranque (`boot_timing`).
static BOOT_START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

pub(crate) fn boot_start() -> Instant {
    *BOOT_START.get_or_init(Instant::now)
}

/// Tiempos por fase medidos en `main` (ms), para la línea `boot_timing`
/// que emite `device::run` junto al primer fotograma.
#[cfg(feature = "device")]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct BootTimings {
    pub splash_ms: u64,
    pub font_ms: u64,
    pub catalog_ms: u64,
}

fn main() {
    // Paridad con NextUI/minarch (`workspace/all/minarch/minarch.c:145-150`):
    // limitar a 2 las arenas glibc por hilo ANTES de crear ningún hilo, para
    // mantener arenas y stacks fuera del rango de direcciones que necesita
    // la caché JIT de los cores con dynarec AArch64 (pcsx_rearmed). Sin esto,
    // cada hilo nuevo del proceso pide su arena de 64 MB y el `mmap` del
    // dynarec compite por huecos en esa ventana de VA.
    #[cfg(target_os = "linux")]
    // SAFETY: `mallopt` con una constante y un valor válidos de glibc
    // (M_ARENA_MAX=2, el mismo uso de minarch); el retorno 0 se reporta.
    if unsafe { libc::mallopt(libc::M_ARENA_MAX, 2) } == 0 {
        eprintln!("start-ui: mallopt(M_ARENA_MAX, 2) no aplicado");
    }
    // `udhcpc -s <this binary>` re-execs us with `bound`/`renew`/`deconfig`
    // and exports the lease in the environment. Dispatch before touching the
    // logger, config, framebuffer or window system: no shell script involved.
    if start_platform::netlink::handle_dhcp_hook() {
        return;
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(error) = run() {
        eprintln!("start-ui: {error}");
        std::process::exit(1);
    }
}

fn run() -> AppResult {
    let _ = boot_start();
    match args::parse_from(std::env::args().skip(1))? {
        Command::Help => {
            print!("{}", args::help());
            Ok(())
        }
        Command::Version => {
            println!("start-ui {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Run(parsed) => run_with(parsed),
        Command::Install(zip) => run_install_cli(&zip),
        Command::SplashText(message) => run_splash_text_cli(&message),
    }
}

fn run_with(parsed: Args) -> AppResult {
    if parsed.device && !cfg!(feature = "device") {
        return Err("this build has no device backend; rebuild with --features device".into());
    }

    #[cfg(feature = "desktop")]
    if parsed.preview_install && !parsed.device {
        return desktop::run_install_preview(parsed.scale);
    }
    if parsed.preview_install {
        return Err("--preview-install requires a desktop build without --device".into());
    }
    #[cfg(feature = "desktop")]
    if parsed.preview_splash && !parsed.device {
        return desktop::run_splash_preview(parsed.scale);
    }
    if parsed.preview_splash {
        return Err("--preview-splash requires a desktop build without --device".into());
    }

    let config = load_config(&parsed)?;
    let paths = config.resolved();

    // En dispositivo, el primer frame de Splash se pinta en cuanto se abre
    // fbdev, antes de cargar la fuente de sesión o escanear el catálogo:
    // el bootlogo del hardware pasa directamente a la base de Splash sin
    // ningún frame negro intermedio. El presenter abierto se reutiliza en
    // `device::run`. No aplica a sondas ni a capturas, que no muestran UI.
    #[cfg(feature = "device")]
    let (early_presenter, splash_ms) =
        if parsed.device && parsed.probe.is_none() && parsed.screenshot.is_none() {
            let started = Instant::now();
            // Con auto-resume válido se entra directo al juego: no se
            // pinta la base de Splash (el bootlogo del kernel queda en
            // pantalla hasta el primer frame de start-player).
            let show_splash = !device::auto_resume_will_launch(&paths);
            let presenter = device::present_early_boot_splash(&paths, show_splash);
            (presenter, started.elapsed().as_millis() as u64)
        } else {
            (None, 0)
        };
    #[cfg(not(feature = "device"))]
    let splash_ms = 0u64;

    if let Some(probe) = parsed.probe {
        return run_probe(probe, parsed.device);
    }

    // Fuente de sesión y escaneo de catálogo en paralelo (tras el splash
    // temprano ya en pantalla): ambos son trabajo independiente y el
    // mayor de los dos dejaba de sumar en serie. Se miden por separado
    // para la telemetría `boot_timing`.
    let (text, catalog, font_ms, catalog_ms) = std::thread::scope(
        |scope| -> Result<(TextRenderer, Catalog, u64, u64), Box<dyn Error>> {
            let font_thread = scope.spawn(|| {
                let started = Instant::now();
                // El error viaja como String: `Box<dyn Error>` no es Send.
                let result = load_text(&config).map_err(|error| error.to_string());
                (result, started.elapsed().as_millis() as u64)
            });
            let catalog_started = Instant::now();
            let catalog = load_catalog(&config, &paths, parsed.demo);
            let catalog_ms = catalog_started.elapsed().as_millis() as u64;
            let (text_result, font_ms) = font_thread
                .join()
                .map_err(|_| -> Box<dyn Error> { "font thread panicked".into() })?;
            let text = text_result.map_err(|error| -> Box<dyn Error> { error.into() })?;
            Ok((text, catalog, font_ms, catalog_ms))
        },
    )?;
    // En desktop estas marcas solo alimentan la telemetría de device.
    let _ = (splash_ms, font_ms, catalog_ms);
    log::info!(
        "catalog: {} systems, {} games (demo={})",
        catalog.systems.len(),
        catalog.total_games(),
        catalog.demo
    );

    if let Some(path) = &parsed.screenshot {
        let mut session = Session::new(
            config,
            paths,
            catalog,
            text,
            make_hal(parsed.device),
            backend_label(parsed.device),
        );
        let status = session.hal.snapshot();
        session.state.status = status;
        session.draw(Instant::now());
        session.fb.screenshot_ppm(path)?;
        println!("wrote {}", path.display());
        return Ok(());
    }

    let backend = backend_label(parsed.device);

    #[cfg(feature = "device")]
    if parsed.device {
        return device::run(
            config,
            paths,
            catalog,
            text,
            backend,
            early_presenter,
            BootTimings {
                splash_ms,
                font_ms,
                catalog_ms,
            },
        );
    }

    #[cfg(feature = "desktop")]
    if !parsed.device {
        return desktop::run(
            config,
            paths,
            catalog,
            text,
            backend,
            parsed.scale,
            parsed.sim_state,
        );
    }

    let _ = (config, paths, catalog, text, backend);
    Err("no graphical backend compiled".into())
}

fn load_config(parsed: &Args) -> Result<Config, Box<dyn Error>> {
    let path = match &parsed.config {
        Some(path) => Some(path.clone()),
        None => default_config_path(),
    };
    match path {
        Some(path) => {
            log::info!("configuration: {}", path.display());
            Ok(Config::load(&path)?)
        }
        None => Ok(Config::default()),
    }
}

fn default_config_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("START_UI_CONFIG") {
        return Some(PathBuf::from(path));
    }
    // Minimal device launch.sh execs `start-ui --device` without --config.
    // SYSTEM_PATH is the canonical location of the packaged config.toml and
    // wins over a stray config.toml in the current directory.
    if let Some(system) = std::env::var_os("SYSTEM_PATH") {
        let path = PathBuf::from(system).join("bin").join("config.toml");
        if path.is_file() {
            return Some(path);
        }
    }
    let local = PathBuf::from("config.toml");
    if local.is_file() {
        return Some(local);
    }
    if let Some(home) = std::env::var_os("HOME") {
        let path = PathBuf::from(home)
            .join(".config")
            .join("start-ui")
            .join("config.toml");
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn load_text(config: &Config) -> Result<TextRenderer, Box<dyn Error>> {
    if config.ui.font.as_os_str().is_empty() {
        Ok(TextRenderer::embedded()?)
    } else {
        let data = std::fs::read(&config.ui.font)?;
        Ok(TextRenderer::from_bytes(&data)?)
    }
}

fn load_catalog(config: &Config, paths: &ResolvedPaths, force_demo: bool) -> Catalog {
    if force_demo {
        log::info!("demo catalog forced");
        return demo::demo();
    }

    let options = ScanOptions {
        roms: paths.roms.clone(),
        emus: paths.emus.clone(),
        system: paths.system.clone(),
        platform: paths.platform.clone(),
        system_order: config.cores.keys().cloned().collect(),
        strict: config.launcher.strict_systems,
    };

    match scan(&options) {
        Ok(catalog) if !catalog.is_empty() => catalog,
        // A real but empty Roms/ folder must stay empty so the UI can show its
        // clean "NO GAMES FOUND" message instead of the desktop demo catalog.
        Ok(empty) if paths.roms.is_dir() => {
            log::info!(
                "no games in {}; showing an empty catalog",
                paths.roms.display()
            );
            empty
        }
        Ok(_) => {
            log::warn!(
                "no ROMs folder in {}; using the demo catalog",
                paths.roms.display()
            );
            demo::demo()
        }
        Err(error) => {
            log::warn!("ROM scan failed: {error}; using the demo catalog");
            demo::demo()
        }
    }
}

fn make_hal(device: bool) -> Box<dyn Hal> {
    if device {
        #[cfg(feature = "device")]
        {
            return Box::new(LinuxHal::new());
        }
    }
    Box::new(MockHal::new())
}

fn backend_label(device: bool) -> &'static str {
    if device {
        "device (fbdev + evdev)"
    } else {
        "desktop (winit + softbuffer)"
    }
}

fn run_probe(probe: Probe, device: bool) -> AppResult {
    match probe {
        Probe::Display => probe_display(),
        Probe::Input => probe_input(),
        Probe::Hal => {
            let mut hal = make_hal(device);
            let status = hal.snapshot();
            let battery = status
                .battery_percent
                .map(|percent| format!("{percent}%"))
                .unwrap_or_else(|| "unknown".into());
            let wifi = match status.wifi {
                Some(true) => "connected",
                Some(false) => "offline",
                None => "unknown",
            };
            println!("battery: {battery} (charging={})", status.charging);
            println!("wifi: {wifi}");
            println!("brightness: {}/10", status.brightness);
            println!("volume: {}/20", status.volume);
            if status.time_valid {
                println!("time: {:02}:{:02}", status.hour, status.minute);
            } else {
                println!("time: unknown");
            }
            Ok(())
        }
    }
}

#[cfg(feature = "device")]
fn probe_display() -> AppResult {
    println!("{}", start_platform::device::FbdevPresenter::probe()?);
    Ok(())
}

#[cfg(not(feature = "device"))]
fn probe_display() -> AppResult {
    Err("display probe requires a device build (--features device)".into())
}

#[cfg(feature = "device")]
fn probe_input() -> AppResult {
    use start_platform::device::EvdevInput;

    let mut input = EvdevInput::open()?;
    let names: Vec<String> = input.names().map(str::to_string).collect();
    if names.is_empty() {
        println!("no input devices found");
        return Ok(());
    }
    for name in &names {
        println!("device: {name}");
    }
    println!("listening for 3 seconds...");

    let mut events = Vec::new();
    let deadline = Instant::now() + std::time::Duration::from_secs(3);
    while Instant::now() < deadline {
        input.poll(&mut events);
        for (button, pressed) in &events {
            println!("{button:?} {}", if *pressed { "down" } else { "up" });
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}

#[cfg(not(feature = "device"))]
fn probe_input() -> AppResult {
    Err("input probe requires a device build (--features device)".into())
}

/// `start-ui --install <zip>`: instalación/actualización en dispositivo.
/// En device dibuja la pantalla de instalación sobre fbdev y cede el
/// control (exec) al sistema recién instalado o al frontend stock.
fn run_install_cli(zip: &std::path::Path) -> AppResult {
    #[cfg(feature = "device")]
    {
        return device::run_install_device(zip);
    }
    #[cfg(not(feature = "device"))]
    {
        let sdcard = zip
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."));
        installer::run_install(zip, sdcard, &mut |phase, percent| {
            log::info!("install: {phase} {percent}%");
        })
        .map_err(|e| -> Box<dyn Error> { e.into() })
    }
}

/// `start-ui --splash-text "<texto>"`: pantalla estática de bootstrap.
fn run_splash_text_cli(message: &str) -> AppResult {
    #[cfg(feature = "device")]
    {
        return device::run_splash_text_device(message);
    }
    #[cfg(not(feature = "device"))]
    {
        let text = TextRenderer::embedded()?;
        let mut fb = start_gfx::Framebuffer::new(720, 480);
        start_ui::draw_splash_text_screen(&mut fb, &text, message);
        println!("{message}");
        Ok(())
    }
}
