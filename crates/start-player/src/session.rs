//! Sesión del player: core + audio + input + menú in-game.
//!
//! El hilo principal mantiene la propiedad de `/dev/fb0` y `/dev/input/event*`
//! como `start-app` antes del lanzamiento. Así, al salir del juego se devuelve
//! el control al frontend sin conflictos de lectura ni un frame negro forzado.

use std::path::PathBuf;

use std::time::{Duration, Instant};

use start_core::Button;
use start_gfx::TextRenderer;
use start_platform::device::{EvdevInput, FbdevPresenter};
use start_platform::{set_system_volume, Hal, LinuxHal};
use start_core::PlatformSnapshot;
use start_ui::{render_in_game, InGameMenu, Layout, IN_GAME_ITEMS};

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
    hal: LinuxHal,
    next_status: Instant,
    message: Option<String>,
    message_until: Instant,
    controls_mode: bool,
    controls_selected: usize,
    capturing: bool,
    controls: [(&'static str, String); 15],
}

impl Ui {
    fn new(volume: u8) -> Self {
        let mut hal = LinuxHal::new();
        let mut ui = Self {
            menu: false,
            selected: 0,
            slot: 1,
            status: hal.snapshot(),
            hal,
            next_status: Instant::now() + STATUS_INTERVAL,
            message: None,
            message_until: Instant::now(),
            controls_mode: false,
            controls_selected: 0,
            capturing: false,
            controls: controls_rows(&crate::input::DEFAULT_MAPPINGS.map(|m| m.logical)),
        };
        ui.status.volume = volume.min(MAX_VOLUME);
        ui
    }

    fn refresh(&mut self, now: Instant) {
        if now >= self.next_status {
            self.status = self.hal.snapshot();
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
) -> PlayerResult<()> {
    let _cpu = CpuGovernor::performance();
    let sdcard = std::env::var_os("START_SD").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/mnt/sdcard"));
    let (system_dir, save_dir) = default_dirs(&sdcard);
    let stem = launch
        .rom
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| launch.game.clone());
    let store = Store::new(&sdcard, &launch.system, &stem);

    let mut core = unsafe { LibretroCore::open(&launch.core, &system_dir, &save_dir)? };
    RetroCore::load(&mut core, &launch.rom)?;
    if let Some(sram) = store.load_sram() {
        let _ = RetroCore::load_save_ram(&mut core, &sram);
    }
    let resumed = load_slot(&mut core, &store, 0);
    let _ = core.start_audio();

    let width = presenter.as_ref().map(FbdevPresenter::width).unwrap_or(720);
    let height = presenter.as_ref().map(FbdevPresenter::height).unwrap_or(480);
    let layout = Layout::new(width, height);
    let mut game_frame = start_gfx::Framebuffer::new(width, height);
    let mut gpu = crate::gpu::Gpu::open().ok();
    if let Some(g) = &gpu { eprintln!("start-player: gpu {}x{}", g.w, g.h); } else { eprintln!("start-player: gpu unavailable, using fbdev cpu"); }

    let (pixels, frame_w, frame_h) = RetroCore::video(&core);
    let aspect = RetroCore::geometry(&core).aspect_ratio;
    if let Some(g) = &mut gpu {
        g.present(pixels, frame_w, frame_h, aspect);
    } else {
        crate::video::blit_nearest(pixels, frame_w, frame_h, aspect, &mut game_frame);
    }

    let mut pad = Pad::empty();
    pad.sync_volume();
    pad.set_mappings(Store::load_controls(&sdcard, &launch.system));
    let mut ui = Ui::new(pad.volume());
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
    let mut last_present = Instant::now();
    eprintln!(
        "start-player: timing fps={:.4} nominal={:.3}ms pacer=adaptive",
        av.fps,
        nominal_period.as_secs_f64() * 1000.0
    );

    let mut samples = Vec::with_capacity(32);
    let mut repeat: Option<Repeat> = None;
    let system_tag = launch.system.clone();
    let sdcard_root = sdcard.clone();

    'main: loop {
        samples.clear();
        if let Some(device) = input.as_mut() {
            device.poll(&mut samples);
        } else {
            break;
        }

        let now = Instant::now();
        let mut menu_toggle = false;
        for (button, down) in &samples {
            let was_menu = pad.hotkeys().menu;
            pad.apply_event(*button, *down);
            if *button == Button::Menu && *down && !was_menu {
                menu_toggle = true;
            }
            if *down && is_repeatable(*button) {
                repeat = Some(Repeat { button: *button, next: now + REPEAT_FIRST });
            } else if !*down && matches!(repeat, Some(Repeat { button: active, .. }) if active == *button) {
                repeat = None;
            }

            if *down && matches!(*button, Button::VolumeUp | Button::VolumeDown) {
                ui.status.volume = pad.volume();
            }

            if ui.menu && *down {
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
                    break 'main;
                }
            }
        }

        if ui.menu && !ui.capturing {
            if let Some(active) = repeat.as_mut() {
                if now >= active.next {
                    active.next = now + REPEAT_NEXT;
                    if handle_menu_action(active.button, &mut ui, &mut core, &store, &mut pad, now, &sdcard_root, &system_tag)? {
                        break 'main;
                    }
                }
            }
        }

        if menu_toggle {
            if !ui.menu {
                // Capturar frame del juego antes de que el menú UI tome fbdev.
                let (pixels, fw, fh) = RetroCore::video(&core);
                let aspect = RetroCore::geometry(&core).aspect_ratio;
                crate::video::blit_nearest(pixels, fw, fh, aspect, &mut game_frame);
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
            }
        }

        ui.refresh(now);
        let pv = pad.volume();
        if pv != ui.status.volume { ui.status.volume = pv; }
        if pad.volume() != ui.status.volume { pad.set_volume(ui.status.volume); }

        if ui.menu {
            if gpu.is_some() {
                let (pixels, fw, fh) = RetroCore::video(&core);
                let aspect = RetroCore::geometry(&core).aspect_ratio;
                crate::video::blit_nearest(pixels, fw, fh, aspect, &mut game_frame);
            }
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
            if let Some(g) = &mut gpu {
                g.present(pixels, fw, fh, aspect);
            } else if let Some(device) = presenter.as_mut() {
                device.present_nearest(pixels, fw, fh, aspect)?;
            } else {
                crate::video::blit_nearest(pixels, fw, fh, aspect, &mut game_frame);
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

    if let Some(mut g) = gpu { g.close(); }
    save_resume(&mut core, &store)?;
    Ok(())
}

fn is_repeatable(button: Button) -> bool {
    matches!(button, Button::Up | Button::Down | Button::Left | Button::Right)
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
                let _ = store.delete_slot(0);
                ui.menu = false;
                ui.set_message("Reiniciado", now);
            }
            5 => { return Ok(true); }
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