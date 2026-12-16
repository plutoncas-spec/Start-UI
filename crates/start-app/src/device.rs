use std::error::Error;
use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use start_core::{Catalog, Config, ResolvedPaths, Route, UserSettings, DEFAULT_BRIGHTNESS};
#[cfg(test)]
use start_gfx::Color;
use start_gfx::{Framebuffer, TextRenderer};
use start_platform::device::{EvdevInput, FbdevPresenter};
use start_platform::system::{self, PowerAction};
use start_platform::LinuxHal;

use crate::common::{LaunchRequest, Outcome, Session};

/// Aplica el brillo guardado (o el defecto equilibrado en una instalación
/// nueva) antes de pintar nada: baja de inmediato el brillo alto con el
/// que arranca el bootloader, para que ni el splash temprano deslumbre.
fn saved_brightness(userdata: &Path) -> u8 {
    UserSettings::load(userdata)
        .or_else(|| UserSettings::from_nextui(userdata))
        .map(|settings| settings.brightness)
        .unwrap_or(DEFAULT_BRIGHTNESS)
}

fn apply_saved_brightness_at(userdata: &Path) {
    if let Err(error) = start_platform::apply_brightness_now(saved_brightness(userdata)) {
        log::warn!("cannot apply saved brightness before first frame: {error}");
    }
}

fn apply_saved_brightness_early(paths: &ResolvedPaths) {
    apply_saved_brightness_at(&paths.userdata);
}

/// Lee `boot_splash` sin cargar nada más: es el único ajuste que hace falta
/// para decidir el pintado inmediato al abrir el vídeo. Sin archivo válido
/// rige el defecto `true`, igual que en `Session::new`.
fn boot_splash_enabled(paths: &ResolvedPaths) -> bool {
    UserSettings::load(&paths.userdata)
        .or_else(|| UserSettings::from_nextui(&paths.userdata))
        .map(|settings| settings.boot_splash)
        .unwrap_or(true)
}

/// Pasos del zoom de encendido (~100 ms a 60 FPS): el mismo ritmo que las
/// transiciones de entrada/salida de juego en `start-player`.
const BOOT_ZOOM_STEPS: u8 = 6;

/// Tamaño de bloque del calentamiento de page-cache: lectura secuencial
/// con un único buffer reutilizado, sin copias grandes en RAM.
const BOOT_WARMUP_CHUNK: usize = 64 * 1024;
/// Tope de tamaño de la ROM a calentar: por encima se asume ISO grande
/// (PS1) y no vale la pena poblar la caché con ella en segundo plano.
const BOOT_WARMUP_ROM_MAX: u64 = 32 * 1024 * 1024;

/// Lee `path` por bloques hasta el final solo para poblar la page-cache
/// del kernel (el contenido se descarta). Devuelve `false` si el archivo
/// no se pudo abrir/leer o si `cancel` se activó a mitad de lectura.
fn warm_file(path: &Path, cancel: &AtomicBool) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut buf = vec![0u8; BOOT_WARMUP_CHUNK];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        match file.read(&mut buf) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
}

/// ¿Merece la pena calentar una ROM de `len` bytes? (≤ 32 MiB).
fn warmup_rom_len_ok(len: u64) -> bool {
    len <= BOOT_WARMUP_ROM_MAX
}

/// Cuerpo del hilo `boot-warmup`: juego reciente (ROM ≤32 MiB + su
/// save-state `.state`/`.st0`) y núcleos `.so` de `.system/h700/cores/`,
/// en orden, cediendo en cuanto `cancel` se activa (el usuario lanzó).
fn boot_warmup_body(cancel: Arc<AtomicBool>, sdcard: PathBuf, recent: Option<(String, PathBuf)>) {
    if let Some((system, rom)) = recent {
        if !cancel.load(Ordering::Relaxed) {
            let len = fs::metadata(&rom).map(|meta| meta.len()).unwrap_or(0);
            if warmup_rom_len_ok(len) {
                warm_file(&rom, &cancel);
            }
        }
        if !cancel.load(Ordering::Relaxed) {
            let stem = rom
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            let store = start_player::persist::Store::new(&sdcard, &system, &stem);
            let state0 = store.state_path(0);
            warm_file(&state0, &cancel);
            if !cancel.load(Ordering::Relaxed) {
                warm_file(&state0.with_extension("st0"), &cancel);
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let cores = sdcard.join(".system/h700/cores");
    let Ok(entries) = fs::read_dir(&cores) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("so"))
        })
        .collect();
    paths.sort();
    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        warm_file(&path, &cancel);
    }
}

/// Lanza el calentamiento silencioso tras presentar el primer fotograma
/// (nunca retrasa el encendido visual: el hilo nace después del present).
/// Devuelve el flag de cancelación a activar si el usuario lanza un juego.
fn spawn_boot_warmup(session: &Session) -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(false));
    let recent = session
        .state
        .recent_games
        .first()
        .map(|game| (game.system_tag.clone(), game.rom_path.clone()));
    let sdcard = session.paths.sdcard.clone();
    let thread_cancel = cancel.clone();
    let spawned = std::thread::Builder::new()
        .name("boot-warmup".into())
        .spawn(move || boot_warmup_body(thread_cancel, sdcard, recent));
    if spawned.is_err() {
        // Sin hilo no hay calentamiento; marca cancelado y sigue la UI.
        cancel.store(true, Ordering::Relaxed);
    }
    cancel
}

/// Pinta `render_splash_base` directamente en fbdev, en ambas páginas, sin
/// pasar antes por ningún `clear()` negro: el bootlogo queda sustituido
/// por el Splash píxel a píxel en el mismo gesto.
fn present_splash_base_fbdev(presenter: &mut FbdevPresenter) -> Result<(), Box<dyn Error>> {
    let mut fb = Framebuffer::new(presenter.width().max(1), presenter.height().max(1));
    if let Some(text) = start_ui::splash_text_renderer() {
        start_ui::render_splash_base(&mut fb, text);
    } else if let Ok(text) = TextRenderer::embedded() {
        start_ui::render_splash_base(&mut fb, &text);
    } else {
        // Sin fuente disponible se deja el bootlogo tal cual en vez de
        // presentar un frame parcial o negro.
        return Ok(());
    }
    presenter.present_boot_handoff(&fb)?;
    Ok(())
}

/// Apertura inmediata del vídeo para el primer frame. La llama `main`
/// justo tras resolver rutas y **antes** de cargar la fuente de sesión,
/// escanear ROMs o construir la sesión: si `boot_splash` está activo y
/// `show_splash` es `true`, presenta ya `render_splash_base` en fbdev.
/// Con auto-resume válido (`show_splash == false`) se abre el presenter
/// y se aplica el brillo, pero el bootlogo del kernel queda intacto en
/// pantalla hasta el primer frame del juego. Devuelve el presenter
/// abierto (sin limpiar nunca el framebuffer) para reutilizarlo en
/// [`run`]; si la apertura falla devuelve `None` y `run` reintenta
/// abriendo el dispositivo.
pub fn present_early_boot_splash(
    paths: &ResolvedPaths,
    show_splash: bool,
) -> Option<FbdevPresenter> {
    // Primera operación del arranque en dispositivo: leer el nivel
    // guardado (defecto 5) y aplicarlo por `/dev/disp` antes de abrir
    // fbdev/GPU, recortando el `disp_para=100` del bootloader. Solo se
    // lee `settings.toml` y se hace el ioctl: jamás se tocan particiones.
    apply_saved_brightness_early(paths);
    let mut presenter = match FbdevPresenter::open() {
        Ok(presenter) => presenter,
        Err(error) => {
            log::warn!("cannot open fbdev for the early splash: {error}");
            return None;
        }
    };
    if show_splash && boot_splash_enabled(paths) {
        if let Err(error) = present_splash_base_fbdev(&mut presenter) {
            log::warn!("cannot present the early splash: {error}");
        }
    }
    Some(presenter)
}

/// Presupuesto de frame ~60 Hz: tiempo restante hasta completar 16 ms
/// desde el inicio del paso/iteración (saturado a 0 si ya se pasó). En
/// H700 el `eglSwapInterval(1)` puede ser no-op sobre Mali+fbdev, así
/// que el zoom y el bucle de asentamiento se espacian en software para
/// no presentar en ráfaga contra el escaneo (tearing en la portada).
fn frame_budget_sleep(elapsed: Duration) -> Duration {
    Duration::from_millis(16).saturating_sub(elapsed)
}

/// Acción de gobernador al cambiar el estado del micro-zoom de carátula.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntranceGovernorEdge {
    /// El zoom acaba de arrancar: subir a `Auto` activo (sin el techo de
    /// menú de 1008 MHz) para sostener 60 FPS durante los 120 ms.
    Elevate,
    /// El zoom acaba de terminar o cancelarse: restaurar al instante el
    /// reposo `apply_auto_idle()` para volver al ahorro de batería.
    RestoreIdle,
}

/// Flanco del micro-zoom: eleva solo al arrancar (no en cada frame ni al
/// reiniciar a mitad, que sigue activo) y restaura solo al apagarse.
fn entrance_governor_edge(was_up: bool, active: bool) -> Option<EntranceGovernorEdge> {
    match (was_up, active) {
        (false, true) => Some(EntranceGovernorEdge::Elevate),
        (true, false) => Some(EntranceGovernorEdge::RestoreIdle),
        _ => None,
    }
}

pub fn run(
    config: Config,
    paths: ResolvedPaths,
    catalog: Catalog,
    text: TextRenderer,
    backend: &'static str,
    early_presenter: Option<FbdevPresenter>,
    timings: crate::BootTimings,
) -> Result<(), Box<dyn Error>> {
    // Primera operación: brillo guardado (defecto 5) vía `/dev/disp`,
    // antes de gobernador, fbdev o GPU (idempotente si ya vino del splash
    // temprano: es un solo ioctl con el mismo valor).
    apply_saved_brightness_early(&paths);
    // El launcher arranca en Auto idle (CPU schedutil con ventana
    // completa, GPU relajada al mínimo): menú con consumo mínimo.
    // start-player alterna `performance` mientras dura el juego. Sin shell.
    if let Err(error) = start_platform::governor::apply_auto_idle() {
        log::warn!("cannot apply auto-idle CPU governor at startup: {error}");
    }

    // Vídeo primero, sesión después. `main` ya abrió fbdev y presentó la
    // base de Splash antes de cargar fuentes/catálogo (salvo auto-resume,
    // donde dejó el bootlogo del kernel intacto); si ese intento falló, se
    // abre aquí sin presentar nada todavía. El marcador de auto-resume se
    // resuelve ahora, antes de cualquier otra presentación: con juego
    // pendiente no se pinta ni la base por GPU ni el primer frame del
    // launcher — la cadena es bootlogo del sistema → primer frame del
    // juego. Sin pending, la cadena habitual sigue siendo bootlogo → base
    // por fbdev → base por GPU → Splash completo de sesión.
    let boot_splash = boot_splash_enabled(&paths);
    let mut presenter = Some(match early_presenter {
        Some(presenter) => presenter,
        None => FbdevPresenter::open()?,
    });

    // Auto-resume directo: resuelto antes de crear/pintar la UI del
    // launcher y antes de presentar la base de Splash por GPU. Si hay
    // marcador válido, el bucle consume el lanzamiento en su primera
    // vuelta sin que se presente un solo píxel de Start-UI.
    let mut pending_auto_resume = resolve_auto_resume(&config, &paths, &catalog);
    if pending_auto_resume.is_some() {
        log::info!("auto-resume: direct boot (system bootlogo kept, splash skipped)");
    }

    // Motor gráfico unificado: abrir EGL/GLESv2 una sola vez y prestarlo a
    // start-player; FbdevPresenter se conserva como fallback. `gpu.is_some()`
    // usa `(g.w, g.h)`; si `gpu.is_none()`, dimensiones de FbdevPresenter.
    let gpu_started = Instant::now();
    let mut gpu = start_player::gpu::Gpu::open().ok();
    let gpu_ms = gpu_started.elapsed().as_millis() as u64;
    if boot_splash && pending_auto_resume.is_none() {
        if let Some(g) = gpu.as_mut() {
            let mut fb = Framebuffer::new(g.w.max(1), g.h.max(1));
            start_ui::render_splash_base(&mut fb, &text);
            g.present_framebuffer(fb.pixels(), fb.width(), fb.height(), 1.0);
        }
    }

    let session_started = Instant::now();
    let mut session = Session::new(
        config,
        paths,
        catalog,
        text,
        Box::new(LinuxHal::new()),
        backend,
    );
    let session_ms = session_started.elapsed().as_millis() as u64;
    session.apply_startup_screen();
    // Reloj forzado (sin configurar + RTC muerto <2020) frente a
    // auto-resume: un marcador válido manda — se entra directo al juego
    // y la pantalla de reloj se difiere hasta volver al launcher; sin
    // marcador, la pantalla de reloj forzado sigue mandando como siempre.
    let forced_clock = !session.settings.clock_set && session.state.status.year < 2020;
    let has_valid_marker = pending_auto_resume.is_some();
    let mut deferred_forced_clock = false;
    if forced_clock_blocks_auto_resume(forced_clock, has_valid_marker) {
        log::info!(
            "auto-resume: forced clock (year={}, clock_set=false) without valid marker; showing Date & Time instead of direct launch",
            session.state.status.year
        );
        pending_auto_resume = None;
    } else if forced_clock && has_valid_marker {
        log::info!(
            "auto-resume: forced clock (year={}) bypassed by valid marker; direct launch, clock screen deferred until return to launcher",
            session.state.status.year
        );
        deferred_forced_clock = true;
        // `apply_startup_screen` ya encaminó a Date & Time (ruta Clock o
        // destino del splash): se deshace solo el encaminado —el picker
        // ya quedó sembrado— para que el primer bucle lance el juego.
        if session.state.route == Route::Splash {
            session.state.splash_destination = Route::Systems;
        } else {
            session.state.route = Route::Systems;
        }
    }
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

    // La base de Splash ya está en pantalla desde el pintado inmediato; este
    // primer frame completo de sesión (con `PRESS START TO PLAY`) se
    // presenta enseguida, antes de sondear evdev, sin frame negro intermedio.
    let first = Instant::now();
    // Con auto-resume directo no hay asentamiento de UI que repintar.
    let boot_settled_until = if pending_auto_resume.is_some() {
        first
    } else {
        first + Duration::from_millis(1200)
    };
    // Con auto-resume directo ni siquiera se dibuja el frame del launcher:
    // el primer lanzamiento no lo necesita (entra con `ui_frame: None`).
    if pending_auto_resume.is_none() {
        session.draw(first);
    }
    // La portada inicial ya viene resuelta síncronamente desde
    // `Session::new` (`CoverCache::prime_sync`), igual que el fondo: este
    // primer frame la lleva sin esperar al trabajador. El `poll()` por
    // paso del zoom y su redibujado posterior quedan como red de
    // seguridad si la ruta inicial no era de juegos.
    // Con `boot_splash` activo el primer frame es Splash: se presenta tal
    // cual, sin fade-in ni zoom, para empalmar 1:1 con el bootlogo del
    // hardware (mismo `render_splash_base` que exporta el BMP).
    let mut cover_arrived_during_zoom = false;
    if pending_auto_resume.is_some() {
        // Arranque directo al juego: no se presenta ni splash completo
        // ni el primer frame del launcher; la base ya pintada empalma
        // con el fade de entrada de start-player.
    } else if session.state.route == Route::Splash {
        if let Some(g) = gpu.as_mut() {
            g.present_framebuffer(
                session.fb.pixels(),
                session.fb.width(),
                session.fb.height(),
                1.0,
            );
        } else if let Some(p) = presenter.as_mut() {
            p.present_boot_handoff(&session.fb)?;
        }
    } else if let Some(g) = gpu.as_mut() {
        // === Zoom suave de encendido: 6 pasos VSync ≈100 ms (`cubic_out`) ===
        // Disparar ya la portada inicial (idempotente tras el draw de
        // arriba): el worker la decodifica en paralelo al zoom.
        session.update_cover_cache();
        g.present_framebuffer_zoom(
            session.fb.pixels(),
            session.fb.width(),
            session.fb.height(),
            0.94,
            0.0,
        );
        for step in 1..=BOOT_ZOOM_STEPS {
            let step_start = Instant::now();
            cover_arrived_during_zoom |= session.cover_cache.poll();
            let t = start_player::transition::cubic_out(step as f32 / BOOT_ZOOM_STEPS as f32);
            let scale = 0.94 + 0.06 * t;
            g.present_framebuffer_zoom(
                session.fb.pixels(),
                session.fb.width(),
                session.fb.height(),
                scale,
                t,
            );
            if step < BOOT_ZOOM_STEPS {
                std::thread::sleep(frame_budget_sleep(step_start.elapsed()));
            }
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
    if cover_arrived_during_zoom {
        // La portada llegó durante el zoom: repintar ya con ella (el
        // frame del zoom llevaba el fb dibujado antes de su llegada).
        session.draw(Instant::now());
        present(&mut gpu, &mut presenter, &session.fb)?;
    }
    session.state.dirty = false;
    if pending_auto_resume.is_none() {
        log::info!("first frame presented directly over the bootlogo");
    }
    log::info!(
        "boot_timing splash_ms={} font_ms={} catalog_ms={} gpu_ms={} session_ms={} total_to_first_frame_ms={}",
        timings.splash_ms,
        timings.font_ms,
        timings.catalog_ms,
        gpu_ms,
        session_ms,
        crate::boot_start().elapsed().as_millis()
    );
    // Cadencia de presentación para el gating de asentamiento (abajo).
    let mut last_present = Instant::now();
    // Gobernador elevado temporalmente por el micro-zoom de carátula:
    // flancos en el bucle (ver `entrance_governor_edge`).
    let mut entrance_governor_up = false;

    // Calentamiento silencioso de la page-cache en segundo plano: con el
    // primer fotograma ya en pantalla, un hilo lee el juego reciente y
    // los núcleos para que la primera apertura de juego no pague el
    // ~1 s de lectura fría de la SD. Se cancela al lanzar (ver Outcome::Launch).
    let boot_warmup_cancel = spawn_boot_warmup(&session);

    let mut input = Some(EvdevInput::open()?);
    if input.as_ref().map(|input| input.is_empty()).unwrap_or(true) {
        log::warn!("no evdev gamepad found; only the launcher will be visible");
    }

    let mut samples = Vec::with_capacity(32);
    let mut next_status = first + Duration::from_secs(1);
    let mut next_input_rescan = first + Duration::from_secs(1);

    loop {
        if let Some(input) = input.as_mut() {
            input.poll(&mut samples);
            for sample in &samples {
                session.input.push(*sample);
            }
        }

        let now = Instant::now();
        let from_auto_resume = pending_auto_resume.is_some();
        let input_outcome = if let Some(req) = pending_auto_resume.take() {
            // Lanzamiento directo en curso: contar el intento antes de
            // entrar (anti-bootloop; el player lo borra al presentar).
            start_player::bump_auto_resume_attempts(&session.paths.sdcard);
            Outcome::Launch(Box::new(req))
        } else {
            session.handle_input(now)
        };
        session.tick(now);
        // Gobernador temporal del micro-zoom: flanco de subida al arrancar
        // (Auto activo, techo completo) y restauración inmediata a reposo
        // (`apply_auto_idle`, ≤1008 MHz) en el mismo instante en que el
        // zoom llega al 100 % o se cancela. Sin flanco, no se toca sysfs.
        let entrance_now = session.tab_entrance_active();
        match entrance_governor_edge(entrance_governor_up, entrance_now) {
            Some(EntranceGovernorEdge::Elevate) => {
                if let Err(error) =
                    start_platform::governor::apply(start_platform::governor::CpuMode::Auto)
                {
                    log::warn!("cannot elevate CPU governor for cover zoom: {error}");
                }
                entrance_governor_up = true;
            }
            Some(EntranceGovernorEdge::RestoreIdle) => {
                if let Err(error) = start_platform::governor::apply_auto_idle() {
                    log::warn!("cannot restore auto-idle CPU governor after cover zoom: {error}");
                }
                entrance_governor_up = false;
            }
            None => {}
        }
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
        if now >= next_input_rescan {
            // Mandos BT en caliente: el kernel crea su nodo evdev al
            // conectar; reescaneo ligero a 1 Hz (sin cambios, coste nulo).
            // Si la lista de entrada cambió (mando BT conectado o
            // apagado), refrescar ya los contadores de cabecera.
            if let Some(input) = input.as_mut() {
                if input.rescan() {
                    session.refresh_bt_counters();
                }
            }
            next_input_rescan = now + Duration::from_secs(1);
        }

        match outcome {
            Outcome::Quit => {
                // Salida limpia (Quit): misma garantía que apagar/reiniciar
                // —última pantalla con su contexto, pin y ajustes a disco de
                // forma atómica— para que el próximo arranque restaure la
                // pestaña exacta del carrusel donde estaba el usuario.
                // El guardado diferido de la última partida se une antes
                // de persistir y salir (acotado).
                start_player::flush_pending_saves(std::time::Duration::from_secs(10));
                session.save_before_power();
                break;
            }
            Outcome::Suspend => {
                // Native H700 sleep blocks until KEY_POWER wakes the kernel
                // (or the RTC wakealarm). `system::suspend` reprograma la
                // alarma justo antes de `mem` y, si el plazo venció al
                // despertar, devuelve DeadlineReached sin restaurar nada:
                // se apaga directo con la pantalla aún apagada.
                session.mark_suspended();
                session.program_auto_power_off();
                let wake_at = session.suspend_alarm;
                let brightness = session.settings.brightness;
                match system::suspend(brightness, wake_at) {
                    Err(error) => {
                        log::error!("suspend failed: {error}; keeping the UI awake");
                        session.resume(now);
                    }
                    Ok(system::SuspendOutcome::DeadlineReached) => {
                        session.suspend_alarm = None;
                        log::info!(
                            "auto power off: RTC deadline reached during sleep; powering off without waking the display"
                        );
                        run_power_action(
                            &mut session,
                            &mut gpu,
                            &mut presenter,
                            PowerAction::PowerOff,
                        )?;
                        // Solo se llega aquí si el apagado falló y la UI se
                        // restauró dibujada pero aún a oscuras (el guard
                        // quedó desarmado): devolver display/radios y seguir.
                        system::restore_after_suspend(brightness);
                        session.resume(Instant::now());
                    }
                    Ok(system::SuspendOutcome::Awake) => {
                        if let Some(input) = input.as_mut() {
                            input.drain();
                        }
                        let wake_now = Instant::now();
                        session.resume(wake_now);
                        log::info!("resumed from hardware sleep; Power release ignored for 1s");
                    }
                }
            }
            Outcome::Reset => {
                run_power_action(&mut session, &mut gpu, &mut presenter, PowerAction::Reset)?;
            }
            Outcome::PowerOff => {
                run_power_action(
                    &mut session,
                    &mut gpu,
                    &mut presenter,
                    PowerAction::PowerOff,
                )?;
            }
            Outcome::Launch(request) => {
                // El usuario (o el auto-resume) lanzó un juego: el
                // calentamiento cede al instante y deja la SD al jugador.
                boot_warmup_cancel.store(true, Ordering::Relaxed);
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
                    saturation: session.settings.saturation,
                    contrast: session.settings.contrast,
                    userdata: session.paths.userdata.clone(),
                    bt_audio_pcm: session.hal.bt_audio_pcm(),
                    auto_power_off_mins: session.settings.auto_power_off_mins,
                    game_led: session.settings.game_led,
                };
                let ui_frame = launch_ui_frame(from_auto_resume, &session.fb);
                // `gpu` prestado; NO se llama a `p.clear_all_black()`.
                // El modificador M pertenece al juego mientras éste corre:
                // no heredamos su estado al entrar ni al volver.
                session.reset_menu_modifier();
                match start_player::run(
                    launch,
                    &session.text,
                    &mut presenter,
                    &mut input,
                    ui_frame,
                    &mut gpu,
                ) {
                    Ok(()) => {
                        session.reset_menu_modifier();
                        if let Some(p) = presenter.as_mut() {
                            p.resync();
                        }
                        if let Some(g) = gpu.as_mut() {
                            g.reset_gl_state_for_ui();
                        }
                        // Fase 1 del retorno: memoria + HAL, sin escrituras
                        // atómicas; save_recent/save_settings quedan
                        // pendientes hasta tras el primer present.
                        session.prepare_launch_return(Instant::now());
                        if deferred_forced_clock {
                            deferred_forced_clock = false;
                            show_deferred_forced_clock(&mut session);
                        }
                        // Resetear last_input_at; dibujar y presentar el
                        // PRIMER frame del launcher antes de persistir, para
                        // que los `sync_all` no congelen esa vuelta.
                        session.last_input_at = Instant::now();
                        session.draw(Instant::now());
                        let present_result = present(&mut gpu, &mut presenter, &session.fb);
                        // Fase 2: recientes + ajustes en disco, una sola
                        // vez, incluso si el present falló (el error se
                        // propaga a continuación, igual que antes).
                        session.flush_pending_launch_return_persist();
                        present_result?;
                        last_present = Instant::now();
                        session.state.dirty = false;
                    }
                    Err(error) => {
                        session.reset_menu_modifier();
                        if let Some(p) = presenter.as_mut() {
                            p.resync();
                        }
                        if let Some(g) = gpu.as_mut() {
                            g.reset_gl_state_for_ui();
                        }
                        log::error!("start-player failed: {error}");
                        // Fase 1 del retorno: memoria + HAL, sin escrituras
                        // atómicas; save_recent/save_settings quedan
                        // pendientes hasta tras el primer present.
                        session.prepare_launch_return(Instant::now());
                        if deferred_forced_clock {
                            deferred_forced_clock = false;
                            show_deferred_forced_clock(&mut session);
                        }
                        session.launch_failed(&error.to_string(), now);
                        // Dibujar y presentar el PRIMER frame del launcher
                        // antes de persistir (ver la rama `Ok`).
                        session.last_input_at = Instant::now();
                        session.draw(Instant::now());
                        let present_result = present(&mut gpu, &mut presenter, &session.fb);
                        session.flush_pending_launch_return_persist();
                        present_result?;
                        last_present = Instant::now();
                        session.state.dirty = false;
                    }
                }
            }
            Outcome::None => {}
        }

        // Cambios de ruta del carrusel: instantáneos (sin animación); la
        // portada llega vía `CoverCache::poll` en `tick` (marca `dirty`).
        // El BaseOS puede repintar el bootlogo tarde durante el arranque:
        // refrescamos sin entrada durante 1,2 s, pero a cadencia de frame
        // (~60 Hz): presentar en ráfaga contra el escaneo (swap interval
        // no-op en Mali+fbdev) lacera la portada aunque el fondo, suave,
        // ni se note. `dirty`/OSD/always_redraw siguen siendo inmediatos.
        let settled_redraw = now < boot_settled_until
            && now.saturating_duration_since(last_present) >= Duration::from_millis(16);
        if !session.suspended
            && (session.state.dirty
                || session.config.ui.always_redraw
                || settled_redraw
                || session.state.osd.visible(now).is_some())
        {
            session.draw(now);
            present(&mut gpu, &mut presenter, &session.fb)?;
            last_present = now;
            session.state.dirty = false;
        }

        // Durante el asentamiento y el micro-zoom de carátula se itera a
        // cadencia de frame (~16 ms);
        // con portadas pendientes se sondea el trabajador cada 4 ms; sin
        // nada pendiente se ahorra CPU.
        let sleep = if now < boot_settled_until || session.tab_entrance_active() {
            frame_budget_sleep(now.elapsed())
        } else if session.cover_cache.has_pending() {
            Duration::from_millis(4)
        } else {
            Duration::from_millis(10)
        };
        std::thread::sleep(sleep);
    }

    Ok(())
}

/// ¿Debe el reloj forzado (sin configurar + RTC muerto <2020) vetar el
/// auto-resume? Solo sin marcador válido: un marcador ya validado por
/// [`resolve_auto_resume`] (ROM + `resume.state` presentes) prueba que
/// hubo una sesión anterior, así que manda entrar directo al juego y
/// el reloj forzado se difiere hasta volver al launcher.
fn forced_clock_blocks_auto_resume(forced: bool, has_valid_marker: bool) -> bool {
    forced && !has_valid_marker
}

/// Pantalla de reloj forzado diferida: al volver del juego lanzado por
/// auto-resume, si el reloj sigue sin configurar y el año sigue <2020,
/// se aterriza en Date & Time (el picker ya quedó sembrado en
/// `apply_startup_screen`).
fn show_deferred_forced_clock(session: &mut Session) {
    if session.settings.clock_set || session.state.status.year >= 2020 {
        return;
    }
    log::info!(
        "auto-resume: back at launcher with clock still unset (year={}); showing forced Date & Time",
        session.state.status.year
    );
    session.state.route = Route::Clock;
    session.state.dirty = true;
}

/// Marcador de auto-resume **válido** para lanzamiento directo: existe,
/// el tag es un sistema conocido, la ROM y su `resume.state` están en
/// disco y el contador de intentos no se agotó. No limpia nada ni
/// registra nada: es la sonda pura que comparten el arranque (para
/// decidir si se pinta el Splash) y [`resolve_auto_resume`].
fn valid_auto_resume_marker(paths: &ResolvedPaths) -> Option<(String, PathBuf)> {
    let sd = &paths.sdcard;
    let (system_tag, rom_path) = start_player::read_auto_resume(sd)?;
    let known_tag = start_core::systems::SYSTEMS
        .iter()
        .any(|spec| spec.tag.eq_ignore_ascii_case(&system_tag));
    if !known_tag || !start_player::validate_auto_resume(sd, &system_tag, &rom_path) {
        return None;
    }
    if start_player::read_auto_resume_attempts(sd) >= start_player::AUTO_RESUME_MAX_ATTEMPTS {
        return None;
    }
    Some((system_tag, rom_path))
}

/// ¿Entrará este arranque directo al juego por auto-resume? Sonda
/// temprana para `main`: con `true` no se presenta la base de Splash y
/// el bootlogo del sistema queda en pantalla hasta el primer frame del
/// juego. No muta el marcador (la limpieza con motivo la hace
/// [`resolve_auto_resume`]).
pub fn auto_resume_will_launch(paths: &ResolvedPaths) -> bool {
    valid_auto_resume_marker(paths).is_some()
}

/// Frame de la UI que se entrega a `start-player` al lanzar un juego.
/// En lanzamiento manual es el frame actual del launcher (la Fase A del
/// player lo recoge con zoom-out); en lanzamiento directo por
/// auto-resume es `None` para que no se presente ni un píxel de la UI:
/// la pantalla pasa del bootlogo del sistema a la Fase B del juego.
fn launch_ui_frame(from_auto_resume: bool, fb: &Framebuffer) -> Option<Framebuffer> {
    if from_auto_resume {
        None
    } else {
        Some(fb.clone())
    }
}

/// Resuelve el marcador de auto-resume a un lanzamiento directo. Opera
/// antes de crear/pintar la UI del launcher: solo necesita config,
/// rutas y catálogo. Marcador inválido (tag desconocido, ROM ausente o
/// sin `resume.state` válido) o contador de intentos agotado ⇒ se
/// limpia todo y `None` (arranque normal a la UI). El contador de
/// intentos se incrementa al consumir el lanzamiento, no aquí. Cada
/// salida deja una línea `auto-resume: …` en el log para poder
/// diagnosticar en dispositivo por qué se entró directo o no.
fn resolve_auto_resume(
    config: &Config,
    paths: &ResolvedPaths,
    catalog: &Catalog,
) -> Option<LaunchRequest> {
    let sd = &paths.sdcard;
    let Some((system_tag, rom_path)) = valid_auto_resume_marker(paths) else {
        // Marcador ausente o inválido: se clasifica el motivo para el
        // log y se limpia todo (arranque normal a la UI).
        match start_player::read_auto_resume(sd) {
            None => log::info!("auto-resume: no marker; normal boot to launcher"),
            Some((tag, rom)) => {
                let known_tag = start_core::systems::SYSTEMS
                    .iter()
                    .any(|spec| spec.tag.eq_ignore_ascii_case(&tag));
                let attempts = start_player::read_auto_resume_attempts(sd);
                let reason = if !known_tag {
                    "unknown system tag".to_string()
                } else if !rom.is_file() {
                    "ROM missing".to_string()
                } else if attempts >= start_player::AUTO_RESUME_MAX_ATTEMPTS {
                    format!(
                        "attempts exhausted: {attempts} >= {}",
                        start_player::AUTO_RESUME_MAX_ATTEMPTS
                    )
                } else {
                    "resume.state missing or invalid".to_string()
                };
                log::info!(
                    "auto-resume: marker discarded ({reason}): tag={tag} rom={}",
                    rom.display()
                );
                start_player::clear_auto_resume(sd);
                start_player::clear_auto_resume_attempts(sd);
            }
        }
        return None;
    };
    // Nombre y tag canónicos desde el catálogo si la ROM sigue
    // escaneada; si no, sintéticos desde el marcador (tag conocido +
    // ROM presente). El plan en sí no depende del catálogo.
    let catalog_hit = catalog
        .systems
        .iter()
        .find(|s| s.tag.eq_ignore_ascii_case(&system_tag))
        .and_then(|system| {
            system
                .games
                .iter()
                .find(|game| game.path == rom_path)
                .map(|game| (system, game))
        });
    let (game_name, tag) = match catalog_hit {
        Some((system, game)) => (game.name.clone(), system.tag.clone()),
        None => {
            let name = rom_path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "game".to_string());
            (name, system_tag.clone())
        }
    };
    // Plan SIEMPRE nativo `Player` en device: jamás `Pak` aunque en la
    // SD quede un resto MinUI (`Emus/<TAG>.pak/launch.sh`), porque el
    // backend de device solo sabe lanzar `start-player` y rechazaría el
    // plan quemando un intento. Núcleo: `[cores]` por tag, después el
    // fallback global `launcher.core`, después el nombre derivado del
    // tag — la misma cadena que `player_plan` en start-launcher.
    let core_file_name = config
        .core_for_tag(&tag)
        .map(str::trim)
        .filter(|core| !core.is_empty())
        .or_else(|| {
            let global = config.launcher.core.trim();
            (!global.is_empty()).then_some(global)
        })
        .map(str::to_string)
        .unwrap_or_else(|| tag.to_ascii_lowercase());
    let core_file = if core_file_name.ends_with(".so") {
        core_file_name
    } else {
        format!("{core_file_name}_libretro.so")
    };
    let core = paths.cores.join(&core_file);
    let plan = start_launcher::LaunchPlan::Player {
        core: core.clone(),
        rom: rom_path.clone(),
    };
    let core_name = start_core::clean_core_name(&core.to_string_lossy());
    log::info!(
        "auto-resume: direct launch tag={tag} rom={} core={}",
        rom_path.display(),
        core.display()
    );
    Some(LaunchRequest {
        plan,
        env: Vec::new(),
        log: None,
        game: game_name,
        system: tag,
        rom_path,
        core_name,
    })
}
/// Ejecuta Reset/Power con la secuencia blindada de `system::perform`
/// (traza en tmpfs, señales bloqueadas, flush acotado, unload Wi-Fi,
/// umount perezoso y escalera final con timeouts; ver allí): oscurece el
/// framebuffer a negro y lo presenta como último frame. `perform` solo
/// vuelve con error tras agotar la escalera; en ese caso la UI se
/// repinta tal cual estaba antes de volver al bucle.
fn run_power_action(
    session: &mut Session,
    gpu: &mut Option<start_player::gpu::Gpu>,
    presenter: &mut Option<FbdevPresenter>,
    action: PowerAction,
) -> Result<(), Box<dyn Error>> {
    log::info!(
        "{} selected; showing the power transition and acting",
        action.as_str()
    );
    // Pantalla limpia de apagado/reinicio ANTES de guardar: el icono y el
    // mensaje permanecen visibles durante todo el guardado final en la
    // SD (unir el guardado diferido y persistir ajustes/pin), en lugar
    // de una pantalla negra vacía.
    {
        let kind = match action {
            PowerAction::PowerOff => start_ui::PowerTransition::Shutdown,
            PowerAction::Reset => start_ui::PowerTransition::Reboot,
        };
        start_ui::draw_power_transition(
            &mut session.fb,
            &session.text,
            kind,
            start_ui::i18n::UiLang::current(),
        );
        if let Err(error) = present(gpu, presenter, &session.fb) {
            log::warn!(
                "cannot present the power transition frame before {}: {error}",
                action.as_str()
            );
        }
    }
    // Después: el guardado diferido de la última partida debe haber
    // aterrizado en disco (acotado), y última pantalla/contexto y pin a
    // disco (atómico); `system::perform` hace el `sync` final.
    start_player::flush_pending_saves(std::time::Duration::from_secs(10));
    session.save_before_power();
    match system::perform(action, &session.paths.sdcard) {
        Ok(()) => std::process::exit(0),
        Err(error) => {
            log::error!("{} failed: {error}; restoring the UI", action.as_str());
            session.draw(Instant::now());
            present(gpu, presenter, &session.fb)?;
            session.state.dirty = false;
            Ok(())
        }
    }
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

/// `start-ui --splash-text`: dibuja el mensaje temprano y espera (el
/// el llamador lo mata cuando toca seguir).
pub fn run_splash_text_device(message: &str) -> Result<(), Box<dyn Error>> {
    apply_saved_brightness_early(&Config::default().resolved());
    let mut presenter = FbdevPresenter::open()?;
    let text = TextRenderer::embedded()?;
    let mut fb = Framebuffer::new(presenter.width().max(1), presenter.height().max(1));
    start_ui::draw_splash_text_screen(&mut fb, &text, message);
    presenter.present_boot_handoff(&fb)?;
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn exec_or_err(program: &str, args: &[&std::ffi::OsStr]) -> Result<(), Box<dyn Error>> {
    let mut command = Command::new(program);
    command.args(args);
    let error = command.exec();
    Err(Box::new(error))
}

/// `start-ui --install <zip>`: pantalla de instalación sobre fbdev,
/// instalación completa y `exec` al `launch.sh` recién instalado (BaseOS
/// lo vuelve a ejecutar al terminar este proceso; ante error se muestra
/// 3 s y se intenta arrancar el sistema ya instalado).
pub fn run_install_device(zip: &Path) -> Result<(), Box<dyn Error>> {
    let sdcard = zip
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    // Antes de abrir fbdev ni dibujar la pantalla de instalación: nivel
    // guardado (o defecto 5) aplicado por `/dev/disp`.
    apply_saved_brightness_at(&sdcard.join(".system").join("h700").join("userdata"));
    let mut presenter = FbdevPresenter::open().ok();
    let text = TextRenderer::embedded()?;
    let mut draw = |phase: &str, percent: u8| {
        if let Some(presenter) = presenter.as_mut() {
            let mut fb = Framebuffer::new(presenter.width().max(1), presenter.height().max(1));
            start_ui::render_install_screen(&mut fb, &text, f32::from(percent.min(100)) / 100.0);
            let _ = presenter.present_boot_handoff(&fb);
        }
        log::info!("install: {phase} {percent}%");
    };
    match crate::installer::run_install(zip, sdcard, &mut draw) {
        Ok(()) => {
            let launch = crate::installer::installed_launch_script(sdcard);
            if launch.is_file() {
                let shell = std::ffi::OsStr::new("/bin/sh");
                return exec_or_err("/bin/sh", &[&shell, launch.as_os_str()]);
            }
            Ok(())
        }
        Err(error) => {
            crate::installer::install_log(sdcard, &format!("install: ERROR {error}"));
            draw(&format!("Installation failed: {error}"), 0);
            std::thread::sleep(Duration::from_secs(3));
            let launch = crate::installer::installed_launch_script(sdcard);
            if launch.is_file() {
                let shell = std::ffi::OsStr::new("/bin/sh");
                let _ = exec_or_err("/bin/sh", &[&shell, launch.as_os_str()]);
            }
            Err(error.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto_resume_fixture(root: &Path) -> (Config, ResolvedPaths, Catalog, PathBuf) {
        let rom = root.join("Roms/Game (GBA)/game.gba");
        fs::create_dir_all(rom.parent().unwrap()).unwrap();
        let paths = ResolvedPaths {
            sdcard: root.to_path_buf(),
            roms: root.join("Roms"),
            emus: root.join("Emus"),
            cores: root.join(".system/h700/cores"),
            bios: root.join("Bios"),
            saves: root.join("Saves"),
            cheats: root.join("Cheats"),
            system: root.join(".system/h700"),
            userdata: root.join(".userdata"),
            shared_userdata: root.join(".userdata"),
            logs: root.join(".logs"),
            platform: "h700".into(),
            device: "rg34xx".into(),
        };
        let mut catalog = Catalog::default();
        catalog.systems = vec![start_core::System {
            name: "Game Boy Advance".into(),
            tag: "GBA".into(),
            dir: rom.parent().unwrap().to_path_buf(),
            games: vec![start_core::Game {
                name: "game".into(),
                path: rom.clone(),
            }],
        }];
        (Config::default(), paths, catalog, rom)
    }

    fn write_resume_state(root: &Path, rom: &Path) {
        let state = start_player::Store::resume_state_path(root, "GBA", rom);
        fs::create_dir_all(state.parent().unwrap()).unwrap();
        fs::write(&state, b"state").unwrap();
    }

    #[test]
    fn auto_resume_valid_marker_resolves_to_a_launch() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (config, paths, catalog, rom) = auto_resume_fixture(root);
        fs::write(&rom, b"rom").unwrap();
        write_resume_state(root, &rom);
        start_player::write_auto_resume(root, "GBA", &rom);

        let request = resolve_auto_resume(&config, &paths, &catalog)
            .expect("marcador válido debe resolver a lanzamiento");
        assert_eq!(request.system, "GBA");
        assert_eq!(request.rom_path, rom);
        // Resolver no incrementa el contador: se incrementa al consumir.
        assert_eq!(start_player::read_auto_resume_attempts(root), 0);
    }

    #[test]
    fn auto_resume_missing_rom_clears_marker() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (config, paths, catalog, rom) = auto_resume_fixture(root);
        // La ROM no se crea en disco.
        start_player::write_auto_resume(root, "GBA", &rom);

        assert!(resolve_auto_resume(&config, &paths, &catalog).is_none());
        assert!(!root.join(".system/h700/auto_resume.txt").exists());
    }

    #[test]
    fn auto_resume_without_state_clears_marker() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (config, paths, catalog, rom) = auto_resume_fixture(root);
        fs::write(&rom, b"rom").unwrap();
        // Sin resume.state en disco.
        start_player::write_auto_resume(root, "GBA", &rom);

        assert!(resolve_auto_resume(&config, &paths, &catalog).is_none());
        assert!(!root.join(".system/h700/auto_resume.txt").exists());
    }

    #[test]
    fn auto_resume_attempts_guard_clears_marker_and_attempts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (config, paths, catalog, rom) = auto_resume_fixture(root);
        fs::write(&rom, b"rom").unwrap();
        write_resume_state(root, &rom);
        start_player::write_auto_resume(root, "GBA", &rom);
        start_player::bump_auto_resume_attempts(root);
        start_player::bump_auto_resume_attempts(root);

        assert!(resolve_auto_resume(&config, &paths, &catalog).is_none());
        assert!(!root.join(".system/h700/auto_resume.txt").exists());
        assert!(!root.join(".system/h700/auto_resume.attempts").exists());
    }

    #[test]
    fn auto_resume_unknown_tag_clears_marker() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (config, paths, catalog, rom) = auto_resume_fixture(root);
        fs::write(&rom, b"rom").unwrap();
        start_player::write_auto_resume(root, "XXX", &rom);

        assert!(resolve_auto_resume(&config, &paths, &catalog).is_none());
        assert!(!root.join(".system/h700/auto_resume.txt").exists());
    }

    #[test]
    fn forced_clock_blocks_auto_resume_only_without_valid_marker() {
        // Con marcador válido se entra directo al juego aunque el RTC
        // haya despertado en 1970 (forced + marker ⇒ no bloquea).
        assert!(!forced_clock_blocks_auto_resume(true, true));
        // Sin marcador válido, el reloj forzado sigue mandando.
        assert!(forced_clock_blocks_auto_resume(true, false));
        // Sin forzado, nunca bloquea.
        assert!(!forced_clock_blocks_auto_resume(false, true));
        assert!(!forced_clock_blocks_auto_resume(false, false));
    }

    #[test]
    fn auto_resume_ignores_leftover_pak_and_resolves_native_player() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (config, paths, catalog, rom) = auto_resume_fixture(root);
        fs::write(&rom, b"rom").unwrap();
        write_resume_state(root, &rom);
        start_player::write_auto_resume(root, "GBA", &rom);
        // Resto MinUI en la SD: el pak externo existe y, con la lógica
        // anterior (`start_launcher::resolve` en modo Auto), el plan
        // habría salido `Pak` y el backend de device lo habría
        // rechazado quemando un intento.
        let pak = root.join("Emus/GBA.pak/launch.sh");
        fs::create_dir_all(pak.parent().unwrap()).unwrap();
        fs::write(&pak, b"#!/bin/sh\n").unwrap();
        assert!(pak.is_file());

        let request = resolve_auto_resume(&config, &paths, &catalog)
            .expect("marcador válido debe resolver pese al pak residual");
        match &request.plan {
            start_launcher::LaunchPlan::Player {
                core,
                rom: plan_rom,
            } => {
                assert_eq!(*core, paths.cores.join("mgba_libretro.so"));
                assert_eq!(*plan_rom, rom);
            }
            other => panic!("el plan debe ser Player nativo, no {other:?}"),
        }
        assert_eq!(request.system, "GBA");
        assert_eq!(request.rom_path, rom);
    }

    #[test]
    fn auto_resume_will_launch_probe_covers_all_marker_states() {
        // Marcador válido: sonda true y NO muta el marcador (la
        // limpieza con motivo es trabajo de resolve_auto_resume).
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (_config, paths, _catalog, rom) = auto_resume_fixture(root);
        assert!(!auto_resume_will_launch(&paths), "sin marcador: false");
        fs::write(&rom, b"rom").unwrap();
        write_resume_state(root, &rom);
        start_player::write_auto_resume(root, "GBA", &rom);
        assert!(auto_resume_will_launch(&paths), "marcador válido: true");
        assert!(
            root.join(".system/h700/auto_resume.txt").exists(),
            "la sonda no limpia el marcador"
        );

        // Intentos agotados: false (sigue sin limpiar; resolve lo hará).
        start_player::bump_auto_resume_attempts(root);
        start_player::bump_auto_resume_attempts(root);
        assert!(!auto_resume_will_launch(&paths), "attempts >= 2: false");
        assert!(root.join(".system/h700/auto_resume.txt").exists());

        // ROM borrada: false.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (_config, paths, _catalog, rom) = auto_resume_fixture(root);
        write_resume_state(root, &rom);
        start_player::write_auto_resume(root, "GBA", &rom);
        assert!(!auto_resume_will_launch(&paths), "ROM ausente: false");

        // Sin resume.state: false.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (_config, paths, _catalog, rom) = auto_resume_fixture(root);
        fs::write(&rom, b"rom").unwrap();
        start_player::write_auto_resume(root, "GBA", &rom);
        assert!(!auto_resume_will_launch(&paths), "sin estado: false");
    }

    #[test]
    fn launch_ui_frame_is_none_only_for_direct_auto_resume() {
        let fb = Framebuffer::new(4, 3);
        // Directo: ningún píxel de UI llega al player.
        assert!(launch_ui_frame(true, &fb).is_none());
        // Manual desde el launcher: frame actual clonado tal cual.
        let manual = launch_ui_frame(false, &fb).expect("manual conserva frame");
        assert_eq!(manual.width(), fb.width());
        assert_eq!(manual.height(), fb.height());
        assert_eq!(manual.pixels(), fb.pixels());
    }

    #[test]
    fn boot_zoom_steps_match_player_transition_rhythm() {
        assert_eq!(BOOT_ZOOM_STEPS, 6);
    }

    #[test]
    fn entrance_governor_edge_elevates_once_and_restores_at_full_scale() {
        // Arranque del zoom: elevar a Auto activo sin el cap de menú.
        assert_eq!(
            entrance_governor_edge(false, true),
            Some(EntranceGovernorEdge::Elevate)
        );
        // Reinicio a mitad (sigue activo): sin re-aplicar sysfs.
        assert_eq!(entrance_governor_edge(true, true), None);
        // Llegada al 100 % o cancelación: restaurar al instante el reposo.
        assert_eq!(
            entrance_governor_edge(true, false),
            Some(EntranceGovernorEdge::RestoreIdle)
        );
        // Reposo estable: nada.
        assert_eq!(entrance_governor_edge(false, false), None);
    }

    #[test]
    fn frame_budget_sleep_caps_present_rate_at_60hz() {
        assert_eq!(
            frame_budget_sleep(Duration::ZERO),
            Duration::from_millis(16)
        );
        assert_eq!(
            frame_budget_sleep(Duration::from_millis(10)),
            Duration::from_millis(6)
        );
        assert_eq!(
            frame_budget_sleep(Duration::from_millis(16)),
            Duration::ZERO
        );
        assert_eq!(
            frame_budget_sleep(Duration::from_millis(40)),
            Duration::ZERO,
            "pasado el presupuesto no se duerme (saturado, sin panic)"
        );
    }

    #[test]
    fn warm_file_reads_sequentially_and_honors_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blob.bin");
        fs::write(&path, vec![7u8; BOOT_WARMUP_CHUNK * 3 + 10]).unwrap();

        let cancel = AtomicBool::new(false);
        assert!(
            warm_file(&path, &cancel),
            "full sequential read warms the file"
        );
        assert!(!warm_file(&dir.path().join("missing.bin"), &cancel));

        let cancelled = AtomicBool::new(true);
        assert!(
            !warm_file(&path, &cancelled),
            "a cancelled warmup must stop before reading"
        );
    }

    #[test]
    fn warmup_rom_size_cap_is_32_mib() {
        assert!(warmup_rom_len_ok(0));
        assert!(warmup_rom_len_ok(BOOT_WARMUP_ROM_MAX));
        assert!(!warmup_rom_len_ok(BOOT_WARMUP_ROM_MAX + 1));
    }

    #[test]
    fn boot_warmup_body_covers_recent_game_state_and_cores() {
        let dir = tempfile::tempdir().unwrap();
        let sdcard = dir.path().to_path_buf();
        let rom_dir = sdcard.join("Roms/GBA");
        fs::create_dir_all(&rom_dir).unwrap();
        let rom = rom_dir.join("game.gba");
        fs::write(&rom, vec![1u8; 4096]).unwrap();
        // Save-state del slot 0 según `Store` (States/GBA/game.state).
        let store = start_player::persist::Store::new(&sdcard, "GBA", "game");
        let state0 = store.state_path(0);
        fs::create_dir_all(state0.parent().unwrap()).unwrap();
        fs::write(&state0, vec![2u8; 1024]).unwrap();
        let cores = sdcard.join(".system/h700/cores");
        fs::create_dir_all(&cores).unwrap();
        fs::write(cores.join("core_libretro.so"), vec![3u8; 2048]).unwrap();
        fs::write(cores.join("notes.txt"), b"not a core").unwrap();

        let cancel = Arc::new(AtomicBool::new(false));
        boot_warmup_body(cancel, sdcard.clone(), Some(("GBA".into(), rom.clone())));

        // Con cancelación ya activa no lee nada y termina al instante.
        let cancelled = Arc::new(AtomicBool::new(true));
        boot_warmup_body(cancelled, sdcard, Some(("GBA".into(), rom)));
    }

    #[test]
    fn boot_warmup_skips_oversized_rom_but_still_warms_cores() {
        let dir = tempfile::tempdir().unwrap();
        let sdcard = dir.path().to_path_buf();
        let rom = sdcard.join("big.iso");
        // Archivo disperso por encima del tope: no debe leerse entero.
        let file = fs::File::create(&rom).unwrap();
        file.set_len(BOOT_WARMUP_ROM_MAX + 1).unwrap();
        drop(file);
        let cores = sdcard.join(".system/h700/cores");
        fs::create_dir_all(&cores).unwrap();
        fs::write(cores.join("core_libretro.so"), vec![9u8; 512]).unwrap();

        let cancel = Arc::new(AtomicBool::new(false));
        boot_warmup_body(cancel, sdcard, Some(("PS".into(), rom)));
    }
    #[test]
    fn initial_cover_is_primed_before_first_presented_frame() {
        // Regresión del parpadeo de arranque: `prime_sync` en
        // `Session::new` deja la portada en RAM antes del primer frame
        // (igual que el fondo síncrono), sin depender del trabajador.
        let dir = tempfile::tempdir().unwrap();
        let sdcard = dir.path().join("sdcard");
        let userdata = dir.path().join("userdata");
        std::fs::create_dir_all(&userdata).unwrap();
        let rom_dir = sdcard.join("Roms/GBA");
        std::fs::create_dir_all(rom_dir.join(".media")).unwrap();
        let png = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/pixel icons/save.png"
        ))
        .expect("fixture PNG");
        std::fs::write(rom_dir.join("game0.gba"), b"rom").unwrap();
        std::fs::write(rom_dir.join(".media/game0.png"), &png).unwrap();

        let mut catalog = Catalog::default();
        catalog.systems.push(start_core::System {
            name: "Game Boy Advance".into(),
            tag: "GBA".into(),
            dir: PathBuf::from("gba"),
            games: vec![start_core::Game {
                name: "Game".into(),
                path: rom_dir.join("game0.gba"),
            }],
        });

        // Navegación guardada: arranque directo en Games (sin splash en
        // la ruta restaurada; el splash se activa tras `Session::new`).
        let mut donor = start_core::AppState::new(start_core::PlatformSnapshot::mock());
        donor.route = Route::Games;
        donor.system_sel = 0;
        donor.game_sel = 0;
        donor.navigation().save(&userdata).unwrap();

        let mut config = Config::default();
        config.paths.sdcard = sdcard.clone();
        config.paths.userdata = userdata;
        let paths = config.resolved();
        let mut session = Session::new(
            config,
            paths,
            catalog,
            TextRenderer::embedded().unwrap(),
            Box::new(start_platform::MockHal::new()),
            "device (test)",
        );

        // Antes de cualquier `draw`: la portada inicial ya está en RAM.
        assert_eq!(session.state.route, Route::Games);
        assert!(
            session.cover_cache.image().is_some(),
            "prime_sync en Session::new debe dejar la portada lista"
        );

        // Salida del splash: `apply_startup_screen` entra en Splash y el
        // tick que completa el fundido vuelve a Games; la portada sigue
        // lista antes del primer draw posterior al splash.
        session.apply_startup_screen();
        assert_eq!(session.state.route, Route::Splash);
        let t0 = Instant::now();
        session
            .state
            .handle(start_core::Action::Confirm, &session.catalog, t0);
        session.tick(t0 + Duration::from_millis(200));
        assert_eq!(session.state.route, Route::Games);
        assert!(
            session.cover_cache.image().is_some(),
            "tras salir del splash la portada ya está lista (prime_sync)"
        );
        session.draw(Instant::now());
        assert!(session.cover_cache.image().is_some());
    }
}
