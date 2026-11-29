//! Sesión del player: core + audio + input + menú in-game.
//!
//! El hilo principal mantiene la propiedad de `/dev/fb0` y `/dev/input/event*`
//! como `start-app` antes del lanzamiento. Así, al salir del juego se devuelve
//! el control al frontend sin conflictos de lectura ni un frame negro forzado.

use std::path::{Path, PathBuf};

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static TERM_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_term(_sig: libc::c_int) {
    TERM_REQUESTED.store(true, Ordering::Relaxed);
}

fn install_term_handlers() {
    unsafe {
        libc::signal(libc::SIGTERM, on_term as *const () as usize);
        libc::signal(libc::SIGINT, on_term as *const () as usize);
    }
}

fn auto_resume_path(sdcard: &std::path::Path) -> PathBuf {
    sdcard.join(".system/h700/auto_resume.txt")
}

pub fn write_auto_resume(sdcard: &std::path::Path, system: &str, rom: &std::path::Path) {
    let path = auto_resume_path(sdcard);
    let body = format!("{}
{}
", system, rom.to_string_lossy());
    if let Err(e) = crate::persist::atomic_write(&path, body.as_bytes()) {
        eprintln!("start-player: auto_resume write failed: {e}");
    } else {
        unsafe { libc::sync(); }
    }
}

pub fn clear_auto_resume(sdcard: &std::path::Path) {
    let path = auto_resume_path(sdcard);
    let _ = std::fs::remove_file(path);
}

pub fn read_auto_resume(sdcard: &std::path::Path) -> Option<(String, PathBuf)> {
    let text = std::fs::read_to_string(auto_resume_path(sdcard)).ok()?;
    let mut lines = text.lines();
    let system = lines.next()?.trim().to_string();
    let rom = lines.next()?.trim().to_string();
    if system.is_empty() || rom.is_empty() { return None; }
    Some((system, PathBuf::from(rom)))
}

use start_core::{Button, Osd, OsdKind, PlatformSnapshot, UserSettings, BRIGHTNESS_MAX};
use start_gfx::TextRenderer;
use start_platform::device::{EvdevInput, FbdevPresenter};
use start_platform::system::{self, PowerAction};
use start_platform::{set_system_volume, Hal, LinuxHal};
use start_ui::{
    draw_osd, render_in_game, render_power_screen, InGameMenu, Layout, IN_GAME_ITEMS, POWER_ITEMS,
};

use crate::core::ButtonMask;
use crate::emu::{load_slot, save_resume};
use crate::host::{default_dirs, LibretroCore};
use crate::input::{Pad, MAX_VOLUME};
use crate::persist::Store;
use crate::{PlayerResult, RetroCore};


fn controls_rows(mappings: &[start_core::input::Button; 14]) -> [(&'static str, String); 15] {
    use crate::input::{button_name, DEFAULT_MAPPINGS};
    let labels = ["A","B","X","Y","L1","R1","L2","R2","Start","Select","Up","Down","Left","Right","Reset Defaults"];
    let logicals = [
        start_core::input::Button::A, start_core::input::Button::B, start_core::input::Button::X, start_core::input::Button::Y,
        start_core::input::Button::L1, start_core::input::Button::R1, start_core::input::Button::L2, start_core::input::Button::R2,
        start_core::input::Button::Start, start_core::input::Button::Select,
        start_core::input::Button::Up, start_core::input::Button::Down, start_core::input::Button::Left, start_core::input::Button::Right,
    ];
    let mut out: [(&'static str, String); 15] = std::array::from_fn(|i| (labels[i], String::new()));
    for (i, logical) in logicals.iter().enumerate() {
        // find physical button that maps to this logical
        let physical = DEFAULT_MAPPINGS.iter().enumerate()
            .find(|(j, _)| mappings[*j] == *logical)
            .map(|(_, m)| m.physical)
            .unwrap_or(*logical);
        out[i].1 = button_name(physical).to_string();
    }
    out[14].1 = String::new();
    out
}

fn refresh_controls(ui: &mut Ui, pad: &Pad) {
    ui.controls = controls_rows(pad.mappings());
}
/// Repetición simple: el primer paso tarda más que los siguientes.
const REPEAT_FIRST: Duration = Duration::from_millis(300);
const REPEAT_NEXT: Duration = Duration::from_millis(140);
const STATUS_INTERVAL: Duration = Duration::from_secs(1);
const MESSAGE_TTL: Duration = Duration::from_secs(2);
/// Misma pulsación sostenida que en Start-UI: 3 s abren la pantalla de apagado.
const POWER_HOLD: Duration = Duration::from_millis(1500);

/// Atajo global `Select` sostenido + `Y`, igual en todos los sistemas: se lee
/// del botón físico, así que no depende del core ni del remapeo de controles.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ExitChord {
    select_held: bool,
}

impl ExitChord {
    fn track(&mut self, button: Button, down: bool) {
        if button == Button::Select {
            self.select_held = down;
        }
    }

    /// Detecta el acorde. El `Y` que lo dispara debe descartarse antes de
    /// llegar al `Pad` para que no quede pulsación residual dentro del juego.
    fn update(&mut self, button: Button, down: bool) -> bool {
        self.track(button, down);
        button == Button::Y && down && self.select_held
    }
}

/// Aplica el evento al pad salvo que active la salida; devuelve `true` en ese
/// caso. Es el punto por el que entran los eventos normales del juego.
fn apply_or_exit(pad: &mut Pad, chord: &mut ExitChord, button: Button, down: bool) -> bool {
    let exit = chord.update(button, down);
    if !exit {
        pad.apply_event(button, down);
    }
    exit
}

struct CpuGovernor {
    prev: Option<String>,
}
impl CpuGovernor {
    fn performance() -> Self {
        let path = "/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor";
        let prev = std::fs::read_to_string(path).ok().map(|s| s.trim().to_string());
        let _ = std::fs::write(path, "performance");
        if let Some(p) = &prev { eprintln!("start-player: cpu governor {p} -> performance"); }
        Self { prev }
    }
}
impl Drop for CpuGovernor {
    fn drop(&mut self) {
        if let Some(prev) = &self.prev {
            let _ = std::fs::write("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor", prev);
            eprintln!("start-player: cpu governor restored to {prev}");
        }
    }
}

/// Petición completa para abrir un juego dentro de `start-player`.
#[derive(Debug, Clone)]
pub struct Launch {
    pub core: PathBuf,
    pub rom: PathBuf,
    pub system: String,
    pub game: String,
    /// Renderer colour grade inherited from the launcher (0..=100, 50 neutral).
    pub color_temperature: u8,
    /// Userdata directory used to persist M+D-pad colour-temperature changes.
    pub userdata: PathBuf,
}

struct Repeat {
    button: Button,
    next: Instant,
}

struct Ui {
    menu: bool,
    selected: usize,
    slot: u8,
    status: PlatformSnapshot,
    osd: Osd,
    hal: LinuxHal,
    next_status: Instant,
    message: Option<String>,
    message_until: Instant,
    controls_mode: bool,
    controls_selected: usize,
    capturing: bool,
    controls: [(&'static str, String); 15],
    /// Pantalla de apagado: `Some(selected)` while it is visible.
    power_modal: Option<usize>,
}

impl Ui {
    fn new(volume: u8, color_temperature: u8) -> Self {
        let mut hal = LinuxHal::new();
        let mut ui = Self {
            menu: false,
            selected: 0,
            slot: 1,
            status: hal.snapshot(),
            osd: Osd::default(),
            hal,
            next_status: Instant::now() + STATUS_INTERVAL,
            message: None,
            message_until: Instant::now(),
            controls_mode: false,
            controls_selected: 0,
            capturing: false,
            controls: controls_rows(&crate::input::DEFAULT_MAPPINGS.map(|m| m.logical)),
            power_modal: None,
        };
        ui.status.volume = volume.min(MAX_VOLUME);
        ui.status.color_temperature = color_temperature.min(100);
        ui
    }

    fn refresh(&mut self, now: Instant) {
        if now >= self.next_status {
            let temperature = self.status.color_temperature;
            self.status = self.hal.snapshot();
            // Temperature is a renderer grade, never read back from the HAL.
            self.status.color_temperature = temperature;
            self.next_status = now + STATUS_INTERVAL;
        }
        if self.message.is_some() && now >= self.message_until {
            self.message = None;
        }
    }

    fn set_message(&mut self, text: impl Into<String>, now: Instant) {
        self.message = Some(text.into());
        self.message_until = now + MESSAGE_TTL;
    }
}

/// Ejecuta un juego hasta `Quit` o cierre del dispositivo de entrada.
///
/// Recibe `presenter` e `input` prestados para devolver el control a
/// `start-app` sin soltar `/dev/fb0` ni `/dev/input/event*`.
pub fn run(
    launch: Launch,
    text: &TextRenderer,
    presenter: &mut Option<FbdevPresenter>,
    input: &mut Option<EvdevInput>,
    ui_frame: Option<start_gfx::Framebuffer>,
) -> PlayerResult<()> {
    let t_boot = Instant::now();
    TERM_REQUESTED.store(false, Ordering::Relaxed);
    install_term_handlers();
    let _cpu = CpuGovernor::performance();
    let sdcard = std::env::var_os("START_SD").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/mnt/sdcard"));
    let (system_dir, save_dir) = default_dirs(&sdcard);
    let stem = launch
        .rom
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| launch.game.clone());
    let store = Store::new(&sdcard, &launch.system, &stem);
    // Preserva partidas antiguas en `.srm` o `.<ext>.sav` copiándolas a
    // `<NombreSinExtension>.sav` antes de que el core toque la SRAM.
    match store.migrate_legacy_sram(&launch.rom) {
        Ok(Some(from)) => eprintln!(
            "start-player: migrated legacy SRAM {} -> {}",
            from.display(),
            store.sram_path().display()
        ),
        Ok(None) => {}
        Err(e) => eprintln!("start-player: legacy SRAM migration failed: {e}"),
    }

    let t0 = Instant::now();
    let mut core = unsafe { LibretroCore::open(&launch.core, &system_dir, &save_dir)? };
    let t_core = t0.elapsed();
    let t0 = Instant::now();
    RetroCore::load(&mut core, &launch.rom)?;
    let t_rom = t0.elapsed();
    let t0 = Instant::now();
    if let Some(sram) = store.load_sram() {
        match RetroCore::load_save_ram(&mut core, &sram) {
            Ok(()) => eprintln!("start-player: auto-resume sram loaded ({} bytes)", sram.len()),
            Err(e) => eprintln!("start-player: auto-resume sram load failed: {e}"),
        }
    }
    // Algunos cores necesitan un retro_run inicial para inicializar RAM/VRAM antes de unserialize.
    core.run_frame(ButtonMask::default());
    let resumed = load_slot(&mut core, &store, 0);
    // Tras unserialize el buffer de video puede seguir con el frame previo (ej. boot blanco mGBA).
    // Ejecutar siempre un frame para presentar estado real restaurado/arranque real.
    core.run_frame(ButtonMask::default());
    let t_state = t0.elapsed();
    let t0 = Instant::now();
    let _ = core.start_audio();
    let t_audio = t0.elapsed();

    let width = presenter.as_ref().map(FbdevPresenter::width).unwrap_or(720);
    let height = presenter.as_ref().map(FbdevPresenter::height).unwrap_or(480);
    let layout = Layout::new(width, height);
    let mut game_frame = start_gfx::Framebuffer::new(width, height);
    let t0 = Instant::now();
    let mut gpu = crate::gpu::Gpu::open().ok();
    if let Some(g) = &mut gpu { g.set_color_temperature(launch.color_temperature); }
    let t_gpu = t0.elapsed();
    if let Some(g) = &gpu { eprintln!("start-player: gpu {}x{}", g.w, g.h); } else { eprintln!("start-player: gpu unavailable, using fbdev cpu"); }

    let mut pad = Pad::empty();
    pad.sync_volume();
    pad.set_mappings(Store::load_controls(&sdcard, &launch.system));
    let mut ui = Ui::new(pad.volume(), launch.color_temperature);
    refresh_controls(&mut ui, &pad);
    if resumed {
        ui.set_message("Reanudado", Instant::now());
    }

    let av = core.av_info();
    let nominal_period = if av.fps.is_finite() && av.fps > 1.0 {
        Duration::from_secs_f64(1.0 / av.fps)
    } else {
        Duration::from_micros(16_667)
    };
    let nominal_secs = nominal_period.as_secs_f64().max(0.001);
    // En H700 fbdev+Mali, eglSwapInterval(1) puede ser no-op/triple-buffer.
    // Usamos Pacer adaptativo estilo slot: aprende periodo real 12..22ms (EMA 95/5).
    let mut pacer = crate::pacer::Pacer::new();
    eprintln!(
        "start-player: timing fps={:.4} nominal={:.3}ms pacer=adaptive",
        av.fps,
        nominal_period.as_secs_f64() * 1000.0
    );

    let mut samples = Vec::with_capacity(32);
    let mut repeat: Option<Repeat> = None;
    let system_tag = launch.system.clone();
    let sdcard_root = sdcard.clone();
    let mut autosave = crate::autosave::SaveWorker::spawn();
    let mut next_autosave = Instant::now() + Duration::from_secs(15);
    let mut power_held_since: Option<Instant> = None;
    let mut power_modal_triggered = false;
    let mut power_return_menu = false;
    // M is a modifier held across frames: short press opens Menu, M+D-pad
    // adjusts an OSD level and consumes the press.
    let mut menu_held = pad.hotkeys().menu;
    let mut menu_combo_used = false;
    let mut exit_chord = ExitChord::default();
    write_auto_resume(&sdcard_root, &launch.system, &launch.rom);
    eprintln!(
        "start-player: boot_open core={}ms rom={}ms state={}ms audio={}ms gpu={}ms total={}ms",
        t_core.as_millis(), t_rom.as_millis(), t_state.as_millis(), t_audio.as_millis(), t_gpu.as_millis(), t_boot.elapsed().as_millis()
    );

    // Entrada directa: presentar primer frame real del juego (nunca blanco).
    // run_frame ya se ejecutó tras cargar resume.state; si el core no entregó
    // frame aún, ejecutar uno más antes de presentar.
    let (mut pixels, mut fw, mut fh) = RetroCore::video(&core);
    if pixels.is_empty() || fw == 0 || fh == 0 {
        core.run_frame(ButtonMask::default());
        let (p, w, h) = RetroCore::video(&core);
        pixels = p; fw = w; fh = h;
    }
    let aspect = RetroCore::geometry(&core).aspect_ratio;
    if !pixels.is_empty() && fw > 0 && fh > 0 {
        if let Some(g) = &mut gpu {
            g.present(pixels, fw, fh, aspect);
        } else {
            crate::video::blit_nearest(pixels, fw, fh, aspect, &mut game_frame);
            game_frame.apply_color_temperature(ui.status.color_temperature);
            if let Some(device) = presenter.as_mut() {
                device.present(&game_frame)?;
            }
        }
    } else if let Some(g) = &mut gpu {
        // Sin frame de core: mantener negro (GPU ya limpió buffers en open).
        let black = [0u32; 4];
        g.present(&black, 2, 2, 3.0 / 2.0);
    } else if let Some(device) = presenter.as_mut() {
        game_frame.clear(start_gfx::Color::BLACK);
        device.present(&game_frame)?;
    }
    let mut last_present = Instant::now();
    let mut voluntary_quit = false;

    'main: loop {
        if TERM_REQUESTED.load(Ordering::Relaxed) {
            break 'main;
        }
        samples.clear();
        if let Some(device) = input.as_mut() {
            device.poll(&mut samples);
        } else {
            break;
        }

        let now = Instant::now();
        let mut menu_toggle = false;
        let mut power_confirm: Option<usize> = None;
        for (button, down) in &samples {
            let was_menu = pad.hotkeys().menu;
            let was_power = pad.hotkeys().power;

            // Pantalla de apagado: el juego queda pausado y sólo navegan
            // Up/Down, A y B. Power se absorbe para no reabrir ni cancelar.
            if ui.power_modal.is_some() {
                pad.apply_event(*button, *down);
                if *button == Button::Power {
                    if !*down {
                        power_modal_triggered = false;
                    }
                    continue;
                }
                if *down {
                    match *button {
                        Button::Up | Button::Down => {
                            if let Some(selected) = ui.power_modal.as_mut() {
                                let delta = if *button == Button::Up {
                                    POWER_ITEMS.len() - 1
                                } else {
                                    1
                                };
                                *selected = (*selected + delta) % POWER_ITEMS.len();
                            }
                        }
                        Button::A => {
                            power_confirm = ui.power_modal.take();
                            power_modal_triggered = false;
                        }
                        Button::B => {
                            ui.power_modal = None;
                            power_modal_triggered = false;
                            pad.clear();
                            repeat = None;
                            core.set_input(0, ButtonMask::default());
                            if !power_return_menu {
                                gpu = crate::gpu::Gpu::open().ok();
                                next_autosave = now + Duration::from_secs(15);
                            }
                        }
                        _ => {}
                    }
                }
                continue;
            }

            // M down only arms the modifier; Menu opens on M up if no combo ran.
            if *button == Button::Menu {
                pad.apply_event(*button, *down);
                if *down && !was_menu {
                    menu_held = true;
                    menu_combo_used = false;
                    if ui.controls_mode && ui.capturing {
                        ui.capturing = false;
                    }
                    pad.clear_directionals();
                    repeat = None;
                } else if !*down && was_menu {
                    let combo = menu_combo_used;
                    menu_held = false;
                    menu_combo_used = false;
                    pad.clear_directionals();
                    repeat = None;
                    if !combo {
                        menu_toggle = true;
                    }
                }
                continue;
            }

            // M + D-pad: brillo con Arriba/Abajo, temperatura con Izq/Der.
            // El D-pad no llega al core mientras M está sostenido.
            if menu_held && button.is_directional() {
                if *down {
                    menu_combo_used = true;
                    apply_menu_combo(&mut ui, *button, now, &launch.userdata);
                    repeat = Some(Repeat { button: *button, next: now + REPEAT_FIRST });
                } else if matches!(repeat, Some(Repeat { button: active, .. }) if active == *button) {
                    repeat = None;
                }
                continue;
            }

            // `Select + Y` sale del juego como `[Y] EXIT`, sin dejar que ese Y
            // se cuele en la máscara del core. M sigue siendo modificador y sus
            // combinaciones no se ven afectadas.
            let exit = if menu_held {
                exit_chord.track(*button, *down);
                pad.apply_event(*button, *down);
                false
            } else {
                apply_or_exit(&mut pad, &mut exit_chord, *button, *down)
            };
            if exit {
                pad.clear();
                core.set_input(0, ButtonMask::default());
                eprintln!("start-player: Select+Y exit chord; saving resume.state and .sav");
                voluntary_quit = true;
                break 'main;
            }
            if *button == Button::Power {
                if *down && !was_power {
                    power_held_since = Some(now);
                } else if !*down {
                    if !power_modal_triggered {
                        power_held_since = None;
                    }
                    power_modal_triggered = false;
                }
            }
            if *down && is_repeatable(*button) {
                repeat = Some(Repeat { button: *button, next: now + REPEAT_FIRST });
            } else if !*down && matches!(repeat, Some(Repeat { button: active, .. }) if active == *button) {
                repeat = None;
            }

            if *down && matches!(*button, Button::VolumeUp | Button::VolumeDown) {
                ui.status.volume = pad.volume();
                ui.osd.show(
                    OsdKind::Volume,
                    (ui.status.volume as u16 * 100 / MAX_VOLUME as u16) as u8,
                    now,
                );
            }

            if ui.menu && !menu_held && *down {
                if ui.controls_mode && ui.capturing {
                    if !matches!(button, Button::Menu | Button::Power | Button::VolumeUp | Button::VolumeDown) {
                        let mut map = *pad.mappings();
                        if ui.controls_selected < 14 {
                            let logicals = [
                                Button::A, Button::B, Button::X, Button::Y,
                                Button::L1, Button::R1, Button::L2, Button::R2,
                                Button::Start, Button::Select,
                                Button::Up, Button::Down, Button::Left, Button::Right,
                            ];
                            let target_logical = logicals[ui.controls_selected];
                            if let Some(phys_idx) = crate::input::DEFAULT_MAPPINGS.iter().position(|m| m.physical == *button) {
                                let old_logical_of_pressed = map[phys_idx];
                                for (j, slot) in map.iter_mut().enumerate() {
                                    if *slot == target_logical && j != phys_idx { *slot = old_logical_of_pressed; }
                                }
                                map[phys_idx] = target_logical;
                                pad.set_mappings(map);
                                let _ = Store::save_controls(&sdcard_root, &system_tag, &map);
                                refresh_controls(&mut ui, &pad);
                                ui.set_message("Mapped", now);
                            }
                        }
                        ui.capturing = false;
                    } else if matches!(button, Button::Menu) {
                        ui.capturing = false;
                    }
                } else if handle_menu_action(*button, &mut ui, &mut core, &store, &mut pad, now, &sdcard_root, &system_tag)? {
                    voluntary_quit = true;
                    break 'main;
                }
            }
        }

        if let Some(selected) = power_confirm.take() {
            // Guardado sincronizado antes de cortar la alimentación: el worker
            // de autosave puede tener una escritura en vuelo, así que se vacía.
            autosave.flush();
            match save_resume(&mut core, &store) {
                Ok(()) => {
                    write_auto_resume(&sdcard_root, &system_tag, &launch.rom);
                    unsafe { libc::sync(); }
                    let action = if selected == 0 {
                        PowerAction::PowerOff
                    } else {
                        PowerAction::Reset
                    };
                    eprintln!(
                        "start-player: power screen: {} selected; saved resume.state and .sav",
                        action.as_str()
                    );
                    match system::perform(action) {
                        Ok(()) => eprintln!("start-player: {} accepted; waiting for init", action.as_str()),
                        Err(error) => eprintln!("start-player: {} failed: {error}", action.as_str()),
                    }
                    break 'main;
                }
                Err(error) => {
                    eprintln!("start-player: power screen save failed, keeping the game alive: {error}");
                    autosave = crate::autosave::SaveWorker::spawn();
                    ui.set_message("Save failed", now);
                }
            }
        }

        if let Some(active) = repeat.as_mut() {
            if now >= active.next {
                active.next = now + REPEAT_NEXT;
                if menu_held {
                    apply_menu_combo(&mut ui, active.button, now, &launch.userdata);
                } else if ui.menu && !ui.capturing
                    && handle_menu_action(active.button, &mut ui, &mut core, &store, &mut pad, now, &sdcard_root, &system_tag)?
                {
                    voluntary_quit = true;
                    break 'main;
                }
            }
        }

        if menu_toggle && ui.power_modal.is_none() {
            if !ui.menu {
                // Capturar frame del juego antes de que el menú UI tome fbdev.
                let (pixels, fw, fh) = RetroCore::video(&core);
                let aspect = RetroCore::geometry(&core).aspect_ratio;
                crate::video::blit_nearest(pixels, fw, fh, aspect, &mut game_frame);
                // Guardar resume al abrir menú (protege ante corte de energía), en background.
                if let Ok(state) = core.serialize() {
                    autosave.submit(crate::autosave::SaveJob {
                        state_path: store.state_path(0),
                        state,
                        sram_path: store.sram_path(),
                        sram: core.save_ram(),
                    });
                }
                if let Some(g) = &mut gpu { g.close(); gpu = None; }
            }
            ui.menu = !ui.menu;
            ui.controls_mode = false;
            ui.capturing = false;
            pad.clear();
            core.set_input(0, ButtonMask::default());
            if !ui.menu {
                // Reabrir GPU al volver al juego.
                gpu = crate::gpu::Gpu::open().ok();
                next_autosave = now + Duration::from_secs(15);
            }
        }

        ui.refresh(now);
        let pv = pad.volume();
        if pv != ui.status.volume { ui.status.volume = pv; }
        if pad.volume() != ui.status.volume { pad.set_volume(ui.status.volume); }

        if let Some(since) = power_held_since {
            if now.duration_since(since) >= POWER_HOLD {
                power_held_since = None;
                power_modal_triggered = true;
                power_return_menu = ui.menu;
                if !ui.menu {
                    // Congelar el frame actual para dibujar el modal encima.
                    let (pixels, fw, fh) = RetroCore::video(&core);
                    let aspect = RetroCore::geometry(&core).aspect_ratio;
                    crate::video::blit_nearest(pixels, fw, fh, aspect, &mut game_frame);
                    if let Some(mut g) = gpu.take() {
                        g.close();
                    }
                }
                ui.power_modal = Some(0);
                pad.clear();
                repeat = None;
                core.set_input(0, ButtonMask::default());
                eprintln!("start-player: power held for 1.5s; opening power screen");
            }
        }

        if !ui.menu && ui.power_modal.is_none() && now >= next_autosave {
            // Autosave periódico (~15s): serializa en hilo principal, escribe en worker.
            if let Ok(state) = core.serialize() {
                autosave.submit(crate::autosave::SaveJob {
                    state_path: store.state_path(0),
                    state,
                    sram_path: store.sram_path(),
                    sram: core.save_ram(),
                });
            }
            next_autosave = now + Duration::from_secs(15);
        }

        if ui.power_modal.is_some() {
            let selected = ui.power_modal.unwrap_or(0);
            let mut frame = game_frame.clone();
            render_power_screen(&mut frame, text, selected, &layout);
            frame.apply_color_temperature(ui.status.color_temperature);
            if let Some(device) = presenter.as_mut() {
                device.present(&frame)?;
            }
            std::thread::sleep(Duration::from_millis(16));
        } else if ui.menu {
            let (pixels, fw, fh) = RetroCore::video(&core);
            let aspect = RetroCore::geometry(&core).aspect_ratio;
            crate::video::blit_nearest(pixels, fw, fh, aspect, &mut game_frame);
            let mut frame = game_frame.clone();
            let message = ui.message.as_deref();
            let controls_view: Vec<(&str, &str)> = ui.controls.iter().map(|(l,v)| (*l, v.as_str())).collect();
            let menu = InGameMenu {
                title: &launch.game,
                selected: ui.selected,
                slot: ui.slot,
                save_exists: store.state_path(ui.slot).is_file(),
                load_exists: store.state_path(ui.slot).is_file(),
                status: ui.status,
                message,
                controls_mode: ui.controls_mode,
                controls: &controls_view,
                controls_selected: ui.controls_selected,
                capturing: ui.capturing,
            };
            render_in_game(&mut frame, text, &menu, &layout);
            if let Some((kind, value)) = ui.osd.visible(now) {
                draw_osd(&mut frame, &layout, kind, value);
            }
            frame.apply_color_temperature(ui.status.color_temperature);
            if let Some(device) = presenter.as_mut() { device.present(&frame)?; }
            std::thread::sleep(Duration::from_millis(16));
        } else {
            // H700 fbdev+Mali: eglSwapInterval(1) puede ser no-op/triple-buffer.
            // Pacer adaptativo (slot-style) gobierna cadencia; swap_took indica bloqueo real.
            pacer.wait();
            let t0 = Instant::now();
            core.set_input(0, pad.mask());
            core.run_frame(pad.mask());
            let t1 = Instant::now();
            let dt_scale = (pacer.period().as_secs_f64() / nominal_secs).clamp(0.98, 1.02);
            core.pump_audio(pad.volume(), dt_scale);
            let t2 = Instant::now();
            let (pixels, fw, fh) = RetroCore::video(&core);
            let aspect = RetroCore::geometry(&core).aspect_ratio;
            let t3 = Instant::now();
            let swap_start = Instant::now();
            let osd = ui.osd.visible(now);
            if let Some(g) = &mut gpu {
                g.set_color_temperature(ui.status.color_temperature);
                if let Some((kind, value)) = osd {
                    // Mientras el OSD está visible se compone en CPU sobre el
                    // frame ya escalado; el shader GPU aplica después el tinte.
                    crate::video::blit_nearest(pixels, fw, fh, aspect, &mut game_frame);
                    draw_osd(&mut game_frame, &layout, kind, value);
                    let screen_aspect = game_frame.width() as f32 / game_frame.height() as f32;
                    g.present(
                        game_frame.pixels(),
                        game_frame.width(),
                        game_frame.height(),
                        screen_aspect,
                    );
                } else {
                    g.present(pixels, fw, fh, aspect);
                }
            } else {
                crate::video::blit_nearest(pixels, fw, fh, aspect, &mut game_frame);
                if let Some((kind, value)) = osd {
                    draw_osd(&mut game_frame, &layout, kind, value);
                }
                game_frame.apply_color_temperature(ui.status.color_temperature);
                if let Some(device) = presenter.as_mut() {
                    device.present(&game_frame)?;
                }
            }
            let t4 = Instant::now();
            let swap_took = t4.saturating_duration_since(swap_start);
            let frame_dt = t4.saturating_duration_since(last_present);
            last_present = t4;
            let work = t4.saturating_duration_since(t0);
            let _missed = pacer.swapped(work, swap_took > Duration::from_millis(1));
            static mut N: u32 = 0;
            static mut RUN_US: u64 = 0;
            static mut AUD_US: u64 = 0;
            static mut VID_US: u64 = 0;
            static mut PRE_US: u64 = 0;
            static mut OVER_LAST: u64 = 0;
            static mut UNDER_LAST: u64 = 0;
            static mut XRUN_LAST: u64 = 0;
            unsafe {
                N += 1;
                RUN_US += (t1 - t0).as_micros() as u64;
                AUD_US += (t2 - t1).as_micros() as u64;
                VID_US += (t3 - t2).as_micros() as u64;
                PRE_US += swap_took.as_micros() as u64;
                if N == 300 {
                    let ring = core.audio_sink().ring();
                    let over = ring.overruns();
                    let under = ring.underruns();
                    let xruns = ring.xruns();
                    eprintln!(
                        "start-player: perf run={}us audio={}us video={}us present={}us total={}us dt={}us period={:.3}ms scale={:.5} over={}(+{}) under={}(+{}) xruns={} (+{})",
                        RUN_US / 300,
                        AUD_US / 300,
                        VID_US / 300,
                        PRE_US / 300,
                        (RUN_US + AUD_US + VID_US + PRE_US) / 300,
                        frame_dt.as_micros(),
                        pacer.period().as_secs_f64() * 1000.0,
                        dt_scale,
                        over,
                        over.saturating_sub(OVER_LAST),
                        under,
                        under.saturating_sub(UNDER_LAST),
                        xruns,
                        xruns.saturating_sub(XRUN_LAST)
                    );
                    OVER_LAST = over;
                    UNDER_LAST = under;
                    XRUN_LAST = xruns;
                    N = 0;
                    RUN_US = 0;
                    AUD_US = 0;
                    VID_US = 0;
                    PRE_US = 0;
                }
            }
        }
    }

    // Salida directa: cerrar GPU y devolver fbdev a UI sin transiciones.
    if let Some(mut g) = gpu { g.close(); }
    if let Some(device) = presenter.as_mut() {
        device.resync();
        if let Some(to_ui) = ui_frame.as_ref() {
            let _ = device.present(to_ui);
        }
    }

    // Flush autosave worker antes del guardado final para evitar carreras.
    autosave.flush();
    if let Err(e) = save_resume(&mut core, &store) {
        eprintln!(
            "start-player: final save_resume failed path={}: {e}",
            store.state_path(0).display()
        );
    }
    if voluntary_quit {
        clear_auto_resume(&sdcard_root);
    } else {
        // Power/SIGTERM/cierre forzado: mantener auto_resume.txt para boot auto-launch.
        write_auto_resume(&sdcard_root, &system_tag, &launch.rom);
        unsafe { libc::sync(); }
    }

    // Devolver control a UI con frame limpio.
    if let Some(to_ui) = ui_frame.as_ref() {
        if let Some(device) = presenter.as_mut() {
            let _ = device.present(to_ui);
        }
    }
    Ok(())
}

fn is_repeatable(button: Button) -> bool {
    matches!(button, Button::Up | Button::Down | Button::Left | Button::Right)
}

/// M + D-pad: Arriba/Abajo = brillo, Izquierda/Derecha = temperatura de color.
/// El valor se muestra en el OSD y se persiste en `settings.toml` del launcher.
fn apply_menu_combo(ui: &mut Ui, button: Button, now: Instant, userdata: &Path) {
    let (kind, value) = match button {
        Button::Up | Button::Down => {
            let next = if button == Button::Up {
                ui.status.brightness.saturating_add(1)
            } else {
                ui.status.brightness.saturating_sub(1)
            };
            let level = next.min(BRIGHTNESS_MAX);
            if ui.hal.set_brightness(level).is_ok() {
                ui.status.brightness = level;
            }
            let mut settings = UserSettings::load(userdata)
                .or_else(|| UserSettings::from_nextui(userdata))
                .unwrap_or_default();
            settings.brightness = ui.status.brightness;
            let _ = settings.save(userdata);
            (
                OsdKind::Brightness,
                (ui.status.brightness as u16 * 100 / BRIGHTNESS_MAX as u16) as u8,
            )
        }
        Button::Left | Button::Right => {
            let current = ui.status.color_temperature;
            let value = if button == Button::Left {
                current.saturating_sub(5)
            } else {
                (current + 5).min(100)
            };
            ui.status.color_temperature = value;
            let mut settings = UserSettings::load(userdata)
                .or_else(|| UserSettings::from_nextui(userdata))
                .unwrap_or_default();
            settings.color_temperature = value;
            let _ = settings.save(userdata);
            (OsdKind::ColorTemperature, value)
        }
        _ => return,
    };
    ui.osd.show(kind, value, now);
}

#[allow(clippy::too_many_arguments)]
fn handle_menu_action(
    button: Button,
    ui: &mut Ui,
    core: &mut LibretroCore,
    store: &Store,
    pad: &mut Pad,
    now: Instant,
    sdcard: &std::path::Path,
    system: &str,
) -> PlayerResult<bool> {
    if ui.controls_mode {
        return handle_controls_action(button, ui, pad, now, sdcard, system);
    }
    let slots = IN_GAME_ITEMS.len();
    match button {
        Button::Up => { ui.selected = ui.selected.saturating_sub(1); }
        Button::Down => { ui.selected = (ui.selected + 1).min(slots - 1); }
        Button::Left if ui.selected == 1 || ui.selected == 2 => { ui.slot = if ui.slot == 0 { 9 } else { ui.slot - 1 }; }
        Button::Right if ui.selected == 1 || ui.selected == 2 => { ui.slot = if ui.slot >= 9 { 0 } else { ui.slot + 1 }; }
        Button::B | Button::Menu => { ui.menu = false; }
        Button::Y => { return Ok(true); } // Quit desde botón físico Y (menú principal)
        Button::A => match ui.selected {
            0 => { ui.menu = false; }
            1 => {
                if let Err(e) = crate::emu::save_slot(core, store, ui.slot) { ui.set_message(format!("Error: {e}"), now); }
                else { ui.set_message(format!("Guardado en slot {}", ui.slot), now); }
            }
            2 => {
                if store.state_path(ui.slot).is_file() {
                    if load_slot(core, store, ui.slot) { core.audio_sink().ring().clear(); ui.menu = false; }
                    else { ui.set_message("Slot incompatible", now); }
                } else { ui.set_message("Slot vacío", now); }
            }
            3 => { ui.controls_mode = true; ui.controls_selected = 0; ui.capturing = false; refresh_controls(ui, pad); }
            4 => {
                core.reset();
                core.audio_sink().ring().clear();
                if let Err(e) = store.delete_slot(0) {
                    eprintln!("start-player: restart delete resume failed: {e}");
                } else {
                    eprintln!("start-player: restart cleared auto-resume path={}", store.state_path(0).display());
                }
                let _ = std::fs::remove_file(store.sram_path());
                ui.menu = false;
                ui.set_message("Reiniciado", now);
            }
            _ => {}
        },
        Button::VolumeUp | Button::VolumeDown => {
            let next = if button == Button::VolumeUp { (ui.status.volume + 1).min(MAX_VOLUME) } else { ui.status.volume.saturating_sub(1) };
            let _ = set_system_volume(next);
            pad.set_volume(next);
            ui.status.volume = next;
        }
        _ => {}
    }
    let _ = (sdcard, system);
    Ok(false)
}

fn handle_controls_action(
    button: Button,
    ui: &mut Ui,
    pad: &mut Pad,
    now: Instant,
    sdcard: &std::path::Path,
    system: &str,
) -> PlayerResult<bool> {
    match button {
        Button::Up => { ui.controls_selected = ui.controls_selected.saturating_sub(1); }
        Button::Down => { ui.controls_selected = (ui.controls_selected + 1).min(ui.controls.len() - 1); }
        Button::B | Button::Menu => { ui.controls_mode = false; ui.capturing = false; }
        Button::A => {
            if ui.controls_selected == 14 {
                let defaults = crate::input::DEFAULT_MAPPINGS.map(|m| m.logical);
                pad.set_mappings(defaults);
                let _ = Store::save_controls(sdcard, system, &defaults);
                refresh_controls(ui, pad);
                ui.set_message("Defaults restored", now);
                ui.capturing = false;
            } else {
                ui.capturing = true;
            }
        }
        Button::VolumeUp | Button::VolumeDown => {
            let next = if button == Button::VolumeUp { (ui.status.volume + 1).min(MAX_VOLUME) } else { ui.status.volume.saturating_sub(1) };
            let _ = set_system_volume(next);
            pad.set_volume(next);
            ui.status.volume = next;
        }
        _ => {}
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_hold_is_one_and_a_half_seconds() {
        assert_eq!(POWER_HOLD, Duration::from_millis(1500));
        assert!(POWER_HOLD < Duration::from_secs(2));
    }

    #[test]
    fn select_plus_y_exits_without_leaving_y_in_the_game_mask() {
        let mut chord = ExitChord::default();
        let mut pad = Pad::empty();

        // Y solo es un botón normal del juego, en cualquier sistema.
        assert!(!apply_or_exit(&mut pad, &mut chord, Button::Y, true));
        assert!(pad.mask().has(ButtonMask::Y));
        assert!(!apply_or_exit(&mut pad, &mut chord, Button::Y, false));
        assert!(!pad.mask().has(ButtonMask::Y));

        // Select sostenido + Y dispara la salida y NO entrega Y al core.
        assert!(!apply_or_exit(&mut pad, &mut chord, Button::Select, true));
        assert!(apply_or_exit(&mut pad, &mut chord, Button::Y, true));
        assert!(!pad.mask().has(ButtonMask::Y), "the chord Y must not reach the game");
        assert!(!apply_or_exit(&mut pad, &mut chord, Button::Y, false));

        // Tras soltar Select, Y vuelve a ser un botón de juego normal.
        assert!(!apply_or_exit(&mut pad, &mut chord, Button::Select, false));
        assert!(!apply_or_exit(&mut pad, &mut chord, Button::Y, true));
        assert!(pad.mask().has(ButtonMask::Y));
    }

    #[test]
    fn chord_tracking_is_system_agnostic() {
        for tag in ["GBA", "GB", "GBC", "NES", "SNES", "SG", "PS", "ARCADE"] {
            let mut chord = ExitChord::default();
            assert!(!chord.update(Button::Select, true), "{tag}");
            assert!(chord.update(Button::Y, true), "{tag}");
        }
    }
}