//! Sesión del player: core + audio + input + menú in-game.
//!
//! El hilo principal mantiene la propiedad de `/dev/fb0` y `/dev/input/event*`
//! como `start-app` antes del lanzamiento. Así, al salir del juego se devuelve
//! el control al frontend sin conflictos de lectura ni un frame negro forzado.

use std::collections::VecDeque;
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
    let body = format!(
        "{}
{}
",
        system,
        rom.to_string_lossy()
    );
    // `atomic_write` ya sincroniza el propio archivo y su directorio:
    // ningún `libc::sync()` global que vacíe toda la tarjeta aquí.
    if let Err(e) = crate::persist::atomic_write(&path, body.as_bytes()) {
        eprintln!("start-player: auto_resume write failed: {e}");
    }
}

/// Borra el marcador sin sincronizar su directorio: lo usa la salida
/// M+Y, que ejecuta UN sync_dir final único tras escribir `.sav`,
/// estado y miniatura y limpiar ambos marcadores.
pub(crate) fn clear_auto_resume_deferred(sdcard: &std::path::Path) {
    let path = auto_resume_path(sdcard);
    let _ = std::fs::remove_file(&path);
}

pub fn clear_auto_resume(sdcard: &std::path::Path) {
    clear_auto_resume_deferred(sdcard);
    // Sincronizar el directorio: sin esto, un corte de energía inmediato
    // puede resucitar un marcador ya borrado (Quit) en el siguiente boot.
    if let Some(parent) = auto_resume_path(sdcard).parent() {
        crate::persist::sync_dir(parent);
    }
}

/// Intentos de auto-resume directos sin éxito: a partir de este número el
/// arranque limpia el marcador y cae a la UI (protección anti-bootloop
/// ante un savestate o core que crashea de forma determinista).
pub const AUTO_RESUME_MAX_ATTEMPTS: u32 = 2;

fn auto_resume_attempts_path(sdcard: &std::path::Path) -> PathBuf {
    sdcard.join(".system/h700/auto_resume.attempts")
}

pub fn read_auto_resume_attempts(sdcard: &std::path::Path) -> u32 {
    std::fs::read_to_string(auto_resume_attempts_path(sdcard))
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

/// Incrementa atómicamente el contador de intentos y devuelve el nuevo valor.
pub fn bump_auto_resume_attempts(sdcard: &std::path::Path) -> u32 {
    let next = read_auto_resume_attempts(sdcard) + 1;
    if let Err(error) = crate::persist::atomic_write(
        &auto_resume_attempts_path(sdcard),
        format!("{next}\n").as_bytes(),
    ) {
        eprintln!("start-player: auto_resume attempts write failed: {error}");
    }
    next
}

/// Borra el contador de intentos sin sincronizar: ver
/// `clear_auto_resume_deferred` (sync_dir final único en la salida).
pub(crate) fn clear_auto_resume_attempts_deferred(sdcard: &std::path::Path) {
    let path = auto_resume_attempts_path(sdcard);
    let _ = std::fs::remove_file(&path);
}

pub fn clear_auto_resume_attempts(sdcard: &std::path::Path) {
    clear_auto_resume_attempts_deferred(sdcard);
    if let Some(parent) = auto_resume_attempts_path(sdcard).parent() {
        crate::persist::sync_dir(parent);
    }
}

/// ¿Existe una reanudación válida para este sistema/ROM? ROM presente en
/// disco y `resume.state` (slot 0) válido (>0 bytes).
pub fn validate_auto_resume(sdcard: &std::path::Path, system: &str, rom: &Path) -> bool {
    rom.is_file() && Store::has_resume(sdcard, system, rom)
}

/// Qué hacer con el marcador al salir del juego. La salida voluntaria
/// (Quit / Save & Quit) siempre limpia, aunque el guardado del nuevo
/// estado haya fallado: si no, el juego resucitaría solo al encender.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExitMarkerAction {
    Clear,
    Write,
    Keep,
}

fn exit_marker_action(voluntary_quit: bool, saved_ok: bool) -> ExitMarkerAction {
    match (voluntary_quit, saved_ok) {
        (true, _) => ExitMarkerAction::Clear,
        (false, true) => ExitMarkerAction::Write,
        (false, false) => ExitMarkerAction::Keep,
    }
}

pub fn read_auto_resume(sdcard: &std::path::Path) -> Option<(String, PathBuf)> {
    let text = std::fs::read_to_string(auto_resume_path(sdcard)).ok()?;
    let mut lines = text.lines();
    let system = lines.next()?.trim().to_string();
    let rom = lines.next()?.trim().to_string();
    if system.is_empty() || rom.is_empty() {
        return None;
    }
    Some((system, PathBuf::from(rom)))
}

use crate::gpu::OsdOverlay;
use start_core::{
    countdown_for, countdown_seconds, in_resume_guard, is_short_power_release, move_selection,
    state_view_inner_width, utc_minutes, BatteryPercentage, Button, ClockVisibility, Osd, OsdKind,
    PlatformSnapshot, PowerChoice, ScreenTimeout, UserSettings, BRIGHTNESS_MAX, POWER_HOLD,
};
use start_gfx::TextRenderer;
use start_gfx::{Color, Framebuffer, Rect};
use start_platform::device::{EvdevInput, FbdevPresenter, HardwareCaps};
use start_platform::governor::{self, CpuMode};
use start_platform::system::{self, PowerAction};
use start_platform::{apply_brightness_now, set_system_volume, Hal, LinuxHal};
use start_ui::{
    decode_scaled_png, render_in_game, render_power_screen, CoverImage, InGameMenu, Layout,
    CHEATS_EMPTY_LABEL, IN_GAME_ITEMS, POWER_ITEMS, SETTINGS_ITEMS, SHADERS_EMPTY_LABEL, VALUE_OFF,
    VALUE_ON,
};

use crate::combo::{
    shortcut_internal_index, ComboEngine, ShortcutAction, ShortcutValues, SHORTCUT_DISPLAY_ORDER,
    SHORTCUT_ITEMS,
};
use crate::core::ButtonMask;
use crate::emu::{load_slot, save_resume};

/// Guardado síncrono justo antes de suspender. Escribe `.sav` y `resume.state`
/// una sola vez y actualiza el marcador de auto-resume; no hay worker ni
/// escrituras periódicas mientras el juego está en marcha.
fn save_before_suspend(
    core: &mut impl RetroCore,
    store: &Store,
    sdcard: &Path,
    system: &str,
    rom: &Path,
) {
    if let Err(error) = save_resume(core, store) {
        eprintln!("start-player: suspend save failed: {error}");
    }
    write_auto_resume(sdcard, system, rom);
}

/// ¿Debe el bloque de salida volver a guardar el resume? Solo si el
/// atajo `Save & Quit` no lo guardó ya con éxito en este ciclo: sin
/// esta puerta, Mega Man X4 (PS1) serializaba y escribía dos veces los
/// mismos ~4.6 MB en la microSD al salir.
fn exit_needs_final_save(resume_already_saved: bool) -> bool {
    !resume_already_saved
}

/// Milisegundos entre el origen (acorde M+Y o salida del bucle) y un
/// instante dado, para las marcas `exit+<ms>` del cierre de sesión.
fn exit_elapsed_ms(origin: Instant, now: Instant) -> u128 {
    now.saturating_duration_since(origin).as_millis()
}

/// Guardado diferido de la salida anterior: el canal se completa cuando
/// el worker termina de escribir `.sav`/`.state`/miniatura, actualizar
/// marcadores y sincronizar directorios.
static PENDING_RESUME_SAVE: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>> =
    std::sync::Mutex::new(None);

/// Espera acotada al guardado en segundo plano de la salida anterior.
/// `true` si terminó a tiempo (o no había ninguno); `false` si sigue en
/// curso tras el timeout (el worker continúa desacoplado: los temporales
/// únicos por secuencia y el `rename` atómico protegen cada archivo).
pub fn flush_pending_saves(timeout: Duration) -> bool {
    let receiver = PENDING_RESUME_SAVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let Some(receiver) = receiver else {
        return true;
    };
    match receiver.recv_timeout(timeout) {
        Ok(()) => true,
        Err(_) => {
            eprintln!(
                "start-player: el guardado en segundo plano no terminó en {timeout:?}; sigue en curso"
            );
            false
        }
    }
}

/// Snapshot de la configuración de opciones a auto-guardar en el worker
/// cuando el usuario cambió opciones del core en sesión y salió sin usar
/// *Save for console/game* a mano: se escribe en el origen cargado
/// (`game.toml` si `loaded_from = Game`, si no `console.toml`).
struct PendingOptionsSave {
    config: OptionsConfig,
    userdata: PathBuf,
    system: String,
    core_tag: String,
    game_stem: String,
    to_game: bool,
}

/// Lanza el worker que escribe el estado capturado en RAM: primero los
/// archivos (`sync_data` + `rename` atómico por archivo), después el
/// auto-guardado de opciones si lo hay, los marcadores de auto-resume
/// según el resultado, y al final el sync de directorios único. El hilo
/// principal no espera: la salida al launcher ya no paga la latencia de
/// la tarjeta SD.
#[allow(clippy::too_many_arguments)]
fn spawn_resume_save_worker(
    captured: crate::emu::CapturedResume,
    store: Store,
    voluntary_quit: bool,
    sdcard_root: PathBuf,
    system_tag: String,
    rom: PathBuf,
    options_save: Option<PendingOptionsSave>,
    exit_origin: Instant,
) {
    // Un worker anterior sin unir pierde su handle (sigue desacoplado);
    // se espera que `flush_pending_saves` al entrar en `run` lo haya
    // unido, así que esto es solo una red de seguridad.
    let (tx, rx) = std::sync::mpsc::channel();
    if let Ok(mut slot) = PENDING_RESUME_SAVE.lock() {
        *slot = Some(rx);
    }
    std::thread::spawn(move || {
        let saved_ok =
            crate::emu::write_captured_resume(captured, &store, true, Some(exit_origin)).is_ok();
        if let Some(save) = options_save {
            let result = if save.to_game {
                save.config.save_atomic(&OptionsConfig::game_path(
                    &save.userdata,
                    &save.system,
                    &save.core_tag,
                    &save.game_stem,
                ))
            } else {
                save.config.save_for_console(
                    &save.userdata,
                    &save.system,
                    &save.core_tag,
                    &save.game_stem,
                )
            };
            match result {
                Ok(()) => log_exit_mark(exit_origin, "opciones guardadas (segundo plano)"),
                Err(error) => {
                    eprintln!("start-player: auto-guardado de opciones falló: {error}")
                }
            }
        }
        match exit_marker_action(voluntary_quit, saved_ok) {
            ExitMarkerAction::Clear => {
                clear_auto_resume_deferred(&sdcard_root);
                clear_auto_resume_attempts_deferred(&sdcard_root);
                log_exit_mark(
                    exit_origin,
                    "marcadores de auto-resume limpiados (segundo plano)",
                );
            }
            ExitMarkerAction::Write => {
                write_auto_resume(&sdcard_root, &system_tag, &rom);
                log_exit_mark(
                    exit_origin,
                    "marcador de auto-resume escrito (segundo plano)",
                );
            }
            ExitMarkerAction::Keep => {
                log_exit_mark(
                    exit_origin,
                    "marcador de auto-resume conservado (segundo plano)",
                );
            }
        }
        let marker_dir = auto_resume_path(&sdcard_root)
            .parent()
            .map(|parent| parent.to_path_buf());
        store.sync_resume_dirs(marker_dir.as_deref());
        log_exit_mark(exit_origin, "sync_dir final completado (segundo plano)");
        let _ = tx.send(());
    });
}

fn log_exit_mark(origin: Instant, label: &str) {
    eprintln!(
        "start-player: exit+{}ms {}",
        exit_elapsed_ms(origin, Instant::now()),
        label
    );
}
use crate::host::{default_dirs, LibretroCore, RumbleSync};
use crate::input::{
    button_name, cycle_turbo_trigger, is_turbo_trigger_button, target_name, ControlValues, Pad,
    TurboKind, MAX_VOLUME,
};
use crate::options::{
    discover_shaders, frontend_visible_items, load_shader, next_value, row_detail, shader_roots,
    visible_rows, BezelImage, Cheat, CheatFile, CheatState, ConfigSource, FrontendValues,
    InGameOptionsState, OptionRowKind, OptionsConfig, OptionsScreen, SaveChangesAction,
    ShaderEntry, ShaderPreset, ShaderState, FRONTEND_ITEMS, FRONTEND_LABELS, MAX_SHADER_PASSES,
    SAVE_CHANGES_ITEMS,
};
use crate::persist::{png_rgb, Store};
use crate::{PlayerResult, RetroCore};

/// Qué hace cada fila de `Controls`: el índice de fila ya no coincide con
/// el índice de mapeo (orden visual distinto y filas Turbo intercaladas),
/// así que el handler y la captura resuelven por este modelo, no por
/// posición directa en `mappings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlRowKind {
    /// Fila normal: índice en `default_mappings()`/`controls.mappings`.
    Mapping(usize),
    /// Fila Turbo independiente: selecciona el físico disparador; no es
    /// un mapeo y no altera el mapeo normal de ese físico.
    Turbo(TurboKind),
    /// Opción no-mapeado, por su etiqueta visible (`cycle_control_option`).
    Option(&'static str),
    /// `Reset Defaults`, siempre la última fila.
    Reset,
}

/// Orden exacto de filas según capacidades/tag: botones normales en orden
/// Up, Down, Left, Right, A, B, X, Y, Turbo A/B/X/Y, Start, Select, L1,
/// R1, L2, R2 (más L3/R3 tras R2 solo con analógicos; en RG34XX ocultos),
/// luego las opciones de sticks/deadzone o `D-Pad as Left Stick` (solo PS
/// sin analógicos) y `Reset Defaults` al final. `controls_rows` y el
/// handler comparten esta secuencia para no desincronizarse.
fn control_row_kinds(caps: HardwareCaps, tag: &str) -> Vec<ControlRowKind> {
    // Índices de slot en default_mappings: A=0, B=1, X=2, Y=3, L1=4,
    // R1=5, L2=6, R2=7, Start=8, Select=9, Up=10, Down=11, Left=12,
    // Right=13, L3=14, R3=15.
    let mut kinds = vec![
        ControlRowKind::Mapping(10), // Up
        ControlRowKind::Mapping(11), // Down
        ControlRowKind::Mapping(12), // Left
        ControlRowKind::Mapping(13), // Right
        ControlRowKind::Mapping(0),  // A
        ControlRowKind::Mapping(1),  // B
        ControlRowKind::Mapping(2),  // X
        ControlRowKind::Mapping(3),  // Y
        ControlRowKind::Turbo(TurboKind::A),
        ControlRowKind::Turbo(TurboKind::B),
        ControlRowKind::Turbo(TurboKind::X),
        ControlRowKind::Turbo(TurboKind::Y),
        ControlRowKind::Mapping(8), // Start
        ControlRowKind::Mapping(9), // Select
        ControlRowKind::Mapping(4), // L1
        ControlRowKind::Mapping(5), // R1
        ControlRowKind::Mapping(6), // L2
        ControlRowKind::Mapping(7), // R2
    ];
    // (los índices son de slot en default_mappings, no de fila)
    if caps.has_analog() {
        kinds.push(ControlRowKind::Mapping(14)); // L3
        kinds.push(ControlRowKind::Mapping(15)); // R3
        kinds.push(ControlRowKind::Option("Left Stick"));
        kinds.push(ControlRowKind::Option("Right Stick"));
        kinds.push(ControlRowKind::Option("Deadzone"));
    } else if tag.eq_ignore_ascii_case("PS") {
        // Sin sticks físicos, el dpad-como-stick solo tiene sentido en
        // PS1 (único sistema soportado con stick analógico).
        kinds.push(ControlRowKind::Option("D-Pad as Left Stick"));
    }
    kinds.push(ControlRowKind::Reset);
    kinds
}

/// Aplica la pulsación capturada ("pulsa el físico a asignar") según la
/// fila en captura. Devuelve `true` si hubo asignación.
///
/// - Fila normal: comportamiento histórico de intercambio — el físico
///   pulsado recibe el `logical` de la fila y quien compartía ese destino
///   recibe el `logical` anterior del pulsado. Ambos se normalizan con
///   `as_normal()` para no propagar variantes Turbo legadas.
/// - Fila Turbo: el físico pulsado pasa a ser el disparador (con limpieza
///   de duplicados entre turbos) y ningún mapeo normal se intercambia.
///   Un físico fuera de la lista permitida (p. ej. `L3`) no asigna nada.
fn apply_controls_capture(
    controls: &mut ControlValues,
    kind: ControlRowKind,
    pressed: Button,
) -> bool {
    match kind {
        ControlRowKind::Mapping(slot) => {
            let Some(phys_idx) = crate::input::default_mappings()
                .iter()
                .position(|mapping| mapping.physical == pressed)
            else {
                return false;
            };
            let target_logical = controls.mappings[slot].logical.as_normal();
            let old_logical_of_pressed = controls.mappings[phys_idx].logical.as_normal();
            for (other, mapping) in controls.mappings.iter_mut().enumerate() {
                if other != phys_idx && mapping.logical.as_normal() == target_logical {
                    mapping.logical = old_logical_of_pressed;
                }
            }
            controls.mappings[phys_idx].logical = target_logical;
            true
        }
        ControlRowKind::Turbo(turbo) => {
            if !is_turbo_trigger_button(pressed) {
                return false;
            }
            controls.set_turbo_trigger(turbo, Some(pressed));
            true
        }
        ControlRowKind::Option(_) | ControlRowKind::Reset => false,
    }
}

/// Filas de `Controls`, derivadas de las capacidades reales del hardware:
/// las consolas sin sticks no muestran ni sus ejes ni `L3`/`R3`.
fn controls_rows(
    controls: &ControlValues,
    caps: HardwareCaps,
    tag: &str,
) -> Vec<(&'static str, String)> {
    use crate::input::default_mappings;
    let defaults = default_mappings();
    let kinds = control_row_kinds(caps, tag);
    let mut rows = Vec::with_capacity(kinds.len());
    for kind in kinds {
        let row = match kind {
            ControlRowKind::Mapping(index) => {
                let mapping = controls.mappings[index];
                // Un destino Turbo legado sin normalizar (construcción
                // directa) se muestra como su botón normal, que es como
                // lo trata `mapped_mask`: nunca se ofrece como valor.
                let mut value = target_name(mapping.logical.as_normal()).to_owned();
                if mapping.modifier {
                    value.push_str(" (M)");
                }
                (button_name(defaults[index].physical), value)
            }
            ControlRowKind::Turbo(turbo) => {
                let value = controls
                    .turbo_trigger(turbo)
                    .map(button_name)
                    .unwrap_or("None")
                    .to_owned();
                (turbo.label(), value)
            }
            ControlRowKind::Option(label) => {
                let value = match label {
                    "Left Stick" => if controls.left_stick { "On" } else { "Off" }.to_owned(),
                    "Right Stick" => if controls.right_stick { "On" } else { "Off" }.to_owned(),
                    "Deadzone" => controls.deadzone.to_string(),
                    "D-Pad as Left Stick" => if controls.dpad_as_left_stick {
                        "On"
                    } else {
                        "Off"
                    }
                    .to_owned(),
                    _ => String::new(),
                };
                (label, value)
            }
            ControlRowKind::Reset => ("Reset Defaults", String::new()),
        };
        rows.push(row);
    }
    rows
}

fn refresh_controls(ui: &mut Ui, pad: &Pad) {
    ui.controls = controls_rows(pad.controls(), pad.caps(), &ui.system_tag);
}

/// Los cheats RAM se reescriben inmediatamente antes de cada `retro_run`,
/// también en los `retro_run` extra de Fast Forward.
fn run_frame_with_cheats(core: &mut LibretroCore, cheats: &[Cheat], input: ButtonMask) {
    core.apply_ram_cheats(cheats);
    core.run_frame(input);
}

/// Filas de `Settings -> Cheats`. Sin `.cht` se muestra un único texto y
/// ningún valor, para que no aparezca un `◀ Off ▶` engañoso.
fn cheats_rows(cheats: &CheatFile) -> (Vec<String>, Vec<String>) {
    if cheats.cheats.is_empty() {
        return (vec![CHEATS_EMPTY_LABEL.to_owned()], Vec::new());
    }
    (
        cheats
            .cheats
            .iter()
            .enumerate()
            .map(|(index, cheat)| {
                if cheat.description.is_empty() {
                    format!("Cheat {}", index + 1)
                } else {
                    cheat.description.clone()
                }
            })
            .collect(),
        cheats
            .cheats
            .iter()
            .map(|cheat| if cheat.enabled { VALUE_ON } else { VALUE_OFF }.to_owned())
            .collect(),
    )
}
/// Filas de `Settings -> Shaders`: selección, número de pases, filtro, escala
/// por pase y acceso a los parámetros `#pragma`.
const SHADER_ITEMS: [&str; 7] = [
    "Shader",
    "Passes",
    "Filter",
    "Pass 1 Scale",
    "Pass 2 Scale",
    "Pass 3 Scale",
    "Shader Parameters",
];

fn shaders_rows(ui: &Ui) -> (Vec<String>, Vec<String>) {
    if ui.shader_entries.is_empty() {
        return (vec![SHADERS_EMPTY_LABEL.to_owned()], Vec::new());
    }
    let file = if ui.shaders.file.is_empty() {
        VALUE_OFF.to_owned()
    } else {
        ui.shader_entries
            .iter()
            .find(|entry| entry.id() == ui.shaders.file)
            .map(|entry| entry.name.clone())
            .unwrap_or_else(|| ui.shaders.file.clone())
    };
    let mut values = vec![
        file,
        ui.shaders.passes_label().to_owned(),
        ui.shaders.filter.label().to_owned(),
    ];
    for index in 0..MAX_SHADER_PASSES {
        values.push(format!("{}x", ui.shaders.scale(index)));
    }
    values.push(String::new()); // `Shader Parameters` es una categoría.
    (
        SHADER_ITEMS.iter().map(|item| (*item).to_owned()).collect(),
        values,
    )
}

/// Vuelve a leer los `.cfg`/`.glsl` disponibles y aplica el estado guardado.
fn reload_shader_preset(ui: &mut Ui, sdcard: &Path, system_path: Option<&Path>) {
    let roots = shader_roots(sdcard, system_path);
    ui.shader_entries = discover_shaders(&roots);
    let entry = ui
        .shader_entries
        .iter()
        .find(|entry| entry.id() == ui.shaders.file);
    ui.shader_preset = entry
        .map(|entry| load_shader(entry, &roots))
        .unwrap_or_default();
    if ui.shaders.active() {
        if ui.shader_preset.passes.is_empty() {
            ui.shaders.passes = 0;
        } else {
            ui.shaders.passes = ui.shaders.passes.min(ui.shader_preset.passes.len() as u8);
            ui.shader_preset.passes.truncate(ui.shaders.passes as usize);
        }
    } else {
        ui.shader_preset.passes.clear();
    }
    ui.shader_preset.apply_state(&ui.shaders);
}

/// Compila o retira la cadena en GPU. Sólo se llama cuando cambia la selección,
/// el número de pases, el filtro o la escala; nunca dentro del bucle de frame.
fn apply_shader_live(ui: &Ui, gpu: &mut Option<crate::gpu::Gpu>, reload: bool) {
    let Some(g) = gpu.as_mut() else {
        return;
    };
    if reload {
        let preset = ui
            .shaders
            .active()
            .then_some(&ui.shader_preset)
            .filter(|preset| !preset.passes.is_empty());
        if let Err(error) = g.set_shader(preset) {
            eprintln!("start-player: shader setup failed: {error}");
        }
    } else {
        g.update_shader_params(&ui.shader_preset);
    }
}

/// Repetición simple: el primer paso tarda más que los siguientes.
const REPEAT_FIRST: Duration = Duration::from_millis(300);
const REPEAT_NEXT: Duration = Duration::from_millis(140);
/// Cadencia de la repetición de volumen mantenido (300 ms de retardo
/// inicial, igual que `REPEAT_FIRST`; pasos cada 90 ms, igual que
/// `start_core::input::VOLUME_REPEAT_RATE` en el launcher).
const VOLUME_REPEAT_NEXT: Duration = Duration::from_millis(90);
const STATUS_INTERVAL: Duration = Duration::from_secs(1);
const MESSAGE_TTL: Duration = Duration::from_secs(2);
/// Ventana para el segundo toque de `[X]` antes de borrar el slot.
const DELETE_CONFIRM_WINDOW: Duration = Duration::from_secs(2);

/// Atajo global `M` (Menú) sostenido + `Y`, igual en todos los sistemas: se lee
/// de los botones físicos, así que no depende del core ni del remapeo. `M` ya es
/// el modificador del bucle, por eso basta con consultar `menu_held`.
#[cfg(test)]
fn is_exit_chord(menu_held: bool, button: Button, down: bool) -> bool {
    menu_held && button == Button::Y && down
}

/// La salida del juego con `Y` (y el atajo Save & Quit) solo existe en
/// la raíz del menú in-game: dentro de Settings, Controls o cualquier
/// submenú se ignora por completo (ni cierra el juego ni el menú).
fn quit_allowed_here(settings_mode: bool, controls_mode: bool) -> bool {
    !settings_mode && !controls_mode
}

/// Aplica el evento al pad salvo que active la salida; devuelve `true` en ese
/// caso. Es el punto por el que entran los eventos normales del juego. El `Y`
/// del acorde se descarta para que no quede pulsación residual en el core y se
/// registra `M` como combinación consumida, igual que `M + cruceta`.
#[cfg(test)]
fn apply_or_exit(
    pad: &mut Pad,
    menu_held: bool,
    combo_used: &mut bool,
    button: Button,
    down: bool,
) -> bool {
    let exit = is_exit_chord(menu_held, button, down);
    if exit {
        *combo_used = true;
    } else {
        pad.apply_event(button, down);
    }
    exit
}

/// Filtro de atajos para un físico suprimido al reanudar desde el menú:
/// el detector de combos consume eventos crudos `(button, down)` antes
/// que `Pad::apply_event`, así que reutiliza aquí la misma máscara de
/// supresión del `Pad` en vez de leer el estado lógico ya filtrado. Solo
/// se bloquea el flanco de bajada (disparar); la liberación no se
/// bloquea: debe llegar al motor (limpia `consumed` y apaga Hold) y a
/// `Pad` (limpia el bit suprimido al soltar). La repetición de atajos
/// (`repeat` + `is_consumed`) consulta también `Pad::is_suppressed`
/// para que un suprimido tampoco *mantenga* un atajo.
fn shortcut_press_blocked(pad: &Pad, button: Button, down: bool) -> bool {
    down && pad.is_suppressed(button)
}

/// Mapeo puro `cpu_speed` (Frontend) → modo de gobernador: el mismo
/// que aplican la siembra temprana tras cargar la config y
/// `apply_frontend_live` en vivo.
fn cpu_mode_for_speed(cpu_speed: u8) -> CpuMode {
    match cpu_speed {
        0 => CpuMode::Auto,
        2 => CpuMode::Powersave,
        _ => CpuMode::Performance,
    }
}

/// ¿Hay que reescribir el gobernador para `mode`? Puro: sin modo
/// previo aplicado siempre sí; con el mismo modo ya aplicado, no.
/// Solo gobierna la escritura de `governor::apply` dentro de
/// `apply_frontend_live`; el resto de ajustes en vivo se aplica igual.
fn governor_reapply_needed(previous: Option<CpuMode>, mode: CpuMode) -> bool {
    match previous {
        None => true,
        Some(previous) => previous != mode,
    }
}

/// Frames de bucle principal que dura el startup boost (0-based:
/// activo en 0..120, restaura al llegar el frame 120; ~2 s a 60 Hz).
const STARTUP_BOOST_FRAMES: u64 = 120;

/// Acción única que el bucle debe ejecutar al recibirla de
/// `StartupBoost::poll` (una escritura sysfs por acción, nunca por frame).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoostAction {
    /// Elevar el suelo mínimo al máximo real (`governor::apply_startup_boost_floor`).
    Apply,
    /// Devolver el suelo mínimo a la mínima real (`governor::restore_scaling_min_freq`).
    Restore,
}

/// Estado del startup boost: solo en modo `Auto`, eleva el suelo
/// mínimo de CPU al máximo real durante los primeros
/// `STARTUP_BOOST_FRAMES` frames del bucle para absorber el pico de
/// warmup (unserialize/page-faults) sin caída de FPS. Puro y
/// testeable: `poll` decide la acción; la escritura sysfs la hace el
/// llamante una sola vez por transición.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartupBoostState {
    /// Aún sin aplicar: el modo puede no haber sido `Auto` todavía.
    Pending,
    /// Suelo elevado aplicado (o intentado): restaura al frame 120.
    Active,
    /// Terminado (restaurado, cancelado al salir de `Auto` o ventana
    /// expirada sin aplicar): nunca se repite en la sesión.
    Finished,
}

struct StartupBoost {
    state: StartupBoostState,
}

impl StartupBoost {
    fn new() -> Self {
        Self {
            state: StartupBoostState::Pending,
        }
    }

    /// Avanza la máquina con el `frame_index` 0-based de la iteración
    /// actual y el modo CPU efectivo (`cpu_mode_for_speed`, el mismo
    /// mapeo que siembra/aplica en vivo; al cambiar de modo,
    /// `apply_frontend_live` ya reescribió min/max vía
    /// `governor_reapply_needed`/`governor_applied`, sin tracking
    /// duplicado aquí). Devuelve `Some(Apply)` una sola vez,
    /// `Some(Restore)` una sola vez al llegar al frame 120 en `Auto`,
    /// y `None` en el resto de casos:
    /// - Nunca aplica fuera de `Auto`; si entra en `Auto` antes del
    ///   frame 120 aplica en ese poll (resto de la ventana desde el
    ///   inicio del bucle), y con frame ≥ 120 ya no relanza.
    /// - Si el modo sale de `Auto` estando activo, cancela SIN
    ///   restore posterior (pisaría el suelo del nuevo modo) y queda
    ///   `Finished` aunque vuelva a `Auto`.
    /// - El paso que devuelve acción queda consumido aunque la
    ///   escritura sysfs falle en el llamante (log sin reintentos por
    ///   frame); el `Restore` programado sigue ocurriendo una vez.
    fn poll(&mut self, frame_index: u64, mode: CpuMode) -> Option<BoostAction> {
        match self.state {
            StartupBoostState::Finished => None,
            StartupBoostState::Pending => {
                if mode != CpuMode::Auto {
                    None
                } else if frame_index >= STARTUP_BOOST_FRAMES {
                    self.state = StartupBoostState::Finished;
                    None
                } else {
                    self.state = StartupBoostState::Active;
                    Some(BoostAction::Apply)
                }
            }
            StartupBoostState::Active => {
                if mode != CpuMode::Auto {
                    self.state = StartupBoostState::Finished;
                    None
                } else if frame_index >= STARTUP_BOOST_FRAMES {
                    self.state = StartupBoostState::Finished;
                    Some(BoostAction::Restore)
                } else {
                    None
                }
            }
        }
    }
}

/// Frames del bucle principal (índice 0-based, el mismo contador
/// que el Startup Boost: iteraciones que ejecutan trabajo, sin las
/// de espera en suspensión) en los que se emite la única línea
/// diagnóstica de arranque por sesión: al cumplirse `frame == 32`
/// (fin del warmup del Pacer, deltas desde el inicio de sesión) y
/// `frame == 120` (fin del Startup Boost, deltas desde la línea
/// anterior).
const STARTUP_DIAG_FIRST_FRAME: u64 = 32;
const STARTUP_DIAG_SECOND_FRAME: u64 = 120;

/// Delta de un contador del anillo con saturación: si el contador
/// se reinició (`actual < previous`) el delta es 0, nunca negativo
/// ni envuelto. Puro.
fn startup_diag_delta(actual: u64, previous: u64) -> u64 {
    actual.saturating_sub(previous)
}

/// `scaling_cur_freq` de cpu0 en kHz, o `-1` si no es legible o no
/// parsea. Solo se llama desde los diagnósticos periódicos de arranque
/// y `perf` (una lectura por línea, cada ~300 frames): la guardia
/// térmica no la usa.
fn read_cur_freq_khz() -> i32 {
    std::fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq")
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .unwrap_or(-1)
}

/// Campos de contexto térmico/frecuencia para la línea `perf`: cpu0 en
/// kHz (`-1` si no se pudo leer) y temperatura del SoC en miligrados
/// Celsius (`-1` si no hay sensor legible). Puro y testeable; las dos
/// lecturas sysfs las hace el llamante una vez por línea (~5 s a
/// 60 fps), nunca por frame.
fn freq_temp_fields(cur_freq_khz: i32, temp_millicelsius: Option<i32>) -> String {
    format!(
        " cur_freq={} temp_mc={}",
        cur_freq_khz,
        temp_millicelsius.unwrap_or(-1)
    )
}

/// Estado del diagnóstico de arranque: guarda la línea base de
/// contadores under/over del anillo (capturada tras `start_audio`,
/// justo antes del bucle) y decide, de forma pura y una sola vez
/// por frame objetivo, los deltas a loguear. En el frame 32 el
/// delta es desde la línea base; en el 120, desde los valores de la
/// línea del 32 (cada emisión actualiza la referencia). Si un
/// contador se reinició entre líneas, su delta satura a 0 (ver
/// `startup_diag_delta`).
struct StartupDiag {
    previous_underruns: u64,
    previous_overruns: u64,
    emitted_first: bool,
    emitted_second: bool,
}

impl StartupDiag {
    fn new(baseline_underruns: u64, baseline_overruns: u64) -> Self {
        Self {
            previous_underruns: baseline_underruns,
            previous_overruns: baseline_overruns,
            emitted_first: false,
            emitted_second: false,
        }
    }

    /// Recaptura la línea base y rearma las dos emisiones. Se usa al
    /// entrar en el bucle, tras `start_audio`, para medir los deltas
    /// desde el inicio real de sesión.
    fn reset_baseline(&mut self, underruns: u64, overruns: u64) {
        self.previous_underruns = underruns;
        self.previous_overruns = overruns;
        self.emitted_first = false;
        self.emitted_second = false;
    }

    /// ¿Toca emitir en este `frame_index` 0-based? Solo en 32 y 120,
    /// una vez cada uno. Puro.
    fn due(&self, frame_index: u64) -> bool {
        (frame_index == STARTUP_DIAG_FIRST_FRAME && !self.emitted_first)
            || (frame_index == STARTUP_DIAG_SECOND_FRAME && !self.emitted_second)
    }

    /// Consume la emisión del frame si toca y devuelve
    /// `(under_delta, over_delta)` con saturación; en cualquier otro
    /// caso (incluida una segunda llamada en el mismo frame) `None`.
    /// Puro: sin sysfs ni E/S.
    fn poll(&mut self, frame_index: u64, underruns: u64, overruns: u64) -> Option<(u64, u64)> {
        let emitted = match frame_index {
            STARTUP_DIAG_FIRST_FRAME => &mut self.emitted_first,
            STARTUP_DIAG_SECOND_FRAME => &mut self.emitted_second,
            _ => return None,
        };
        if *emitted {
            return None;
        }
        *emitted = true;
        let deltas = (
            startup_diag_delta(underruns, self.previous_underruns),
            startup_diag_delta(overruns, self.previous_overruns),
        );
        self.previous_underruns = underruns;
        self.previous_overruns = overruns;
        Some(deltas)
    }
}

/// Intervalo de la guardia térmica en partida: la comparación
/// por frame es un `Instant` (coste cero); las dos lecturas sysfs
/// solo ocurren al cumplirse este plazo (~2 s), nunca en cada
/// frame de 60 Hz ni en `pump_audio`. No reutiliza el sondeo de
/// 1 s de `Ui::refresh` (`STATUS_INTERVAL`) para mantener ~2 s.
const THERMAL_GUARD_INTERVAL: Duration = Duration::from_secs(2);

/// ¿Toca evaluar la guardia térmica en esta iteración? Puro.
fn thermal_check_due(now: Instant, next_check: Instant) -> bool {
    now >= next_check
}

/// La guardia térmica solo actúa con el modo `Auto` activo (en
/// `Performance`/`Powersave` manda el techo de ese modo) y nunca sobre
/// PS: su perfil por defecto es `Performance` y un cap térmico propio
/// (1320/1200 MHz) le robaba margen de CPU a pcsx_rearmed justo cuando
/// más lo necesita. El throttling del kernel (thermal zone/DVFS) sigue
/// protegiendo el SoC; PS simplemente no recibe caps de esta guardia.
/// Puro.
fn thermal_guard_applies_to(mode: CpuMode, tag: &str) -> bool {
    mode == CpuMode::Auto && !crate::pacer::is_ps_tag(tag)
}

/// Guardia del gobernador: ya NO fuerza `Performance` al arrancar (manda
/// únicamente el perfil `cpu_speed` cargado, aplicado al leer la config);
/// su única responsabilidad es restaurar al salir de la sesión el modo
/// reposo para el launcher (`apply_auto_idle`: `schedutil` con techo
/// fresco de menú ≤1008000 y suelo GPU al mínimo; véase
/// `start-platform::governor`).
/// `start-platform::governor` aplica CPU y GPU directamente desde Rust,
/// sin `governor.sh` ni `sh`.
struct CpuGovernor {
    restored: bool,
}
impl CpuGovernor {
    fn guard() -> Self {
        Self { restored: false }
    }

    fn restore_launcher_idle(&mut self) {
        if self.restored {
            return;
        }
        if let Err(error) = governor::apply_auto_idle() {
            eprintln!("start-player: cannot restore launcher idle governor: {error}");
        } else {
            eprintln!("start-player: cpu/gpu governor verified: auto idle (launcher)");
        }
        self.restored = true;
    }
}
impl Drop for CpuGovernor {
    fn drop(&mut self) {
        self.restore_launcher_idle();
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
    /// Saturation step inherited from the launcher (0..=9, 0 = Off).
    pub saturation: u8,
    /// Contrast step inherited from the launcher (0..=9, 0 = Off).
    pub contrast: u8,
    /// Userdata directory used to persist M+D-pad colour-temperature changes.
    pub userdata: PathBuf,
    /// Ruta PCM de audífonos BT (`bluealsa:…`) si hay uno conectado al lanzar.
    pub bt_audio_pcm: Option<String>,
    /// Minutos en Sleep antes del apagado automático (0 = Off).
    pub auto_power_off_mins: u16,
    /// Preferencia de LED en juego del launcher (Customize); las
    /// excepciones de carga/batería baja (< 20 %) manda la sesión.
    pub game_led: bool,
}

struct Repeat {
    button: Button,
    next: Instant,
    step: Duration,
}

/// Estado de la aceleración: `Toggle FF` conmuta, `Hold FF` sigue la pulsación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FfState {
    enabled: bool,
    hold: bool,
    speed: u32,
    audio: bool,
}

impl FfState {
    fn new(max_ff_speed: u8, audio: bool) -> Self {
        let speed = match max_ff_speed {
            0 => 1,
            1 => 2,
            2 => 3,
            3 => 4,
            4 => 6,
            _ => 8,
        };
        Self {
            enabled: false,
            hold: false,
            speed,
            audio,
        }
    }

    fn active(self) -> bool {
        self.enabled || self.hold
    }

    fn frames(self) -> u32 {
        if self.active() {
            self.speed
        } else {
            1
        }
    }
}

/// Frameskip adaptativo suave: cuando el `Pacer` avisa de un frame
/// perdido (`missed`), la presentación del siguiente frame puede
/// saltarse UNA vez para recuperar cadencia sin dejar de ejecutar el
/// core ni de bombear audio. Nunca hay dos saltos consecutivos: tras
/// uno, la siguiente presentación es obligatoria (recuperación
/// inmediata) aunque el aviso se repita.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct FrameSkipState {
    skipped_last: bool,
}

impl FrameSkipState {
    fn new() -> Self {
        Self::default()
    }

    /// Decisión pura para el frame actual, a partir del `missed` que
    /// devolvió `pacer.swapped` tras el frame anterior. `suppress`
    /// (p. ej. Fast-Forward activo) nunca salta y resetea el estado:
    /// el skip no interfiere con FF, screenshots ni Save & Quit (esas
    /// rutas no pasan por la presentación del bucle de juego).
    fn decide(&mut self, missed_prev: bool, suppress: bool) -> bool {
        if suppress || !missed_prev {
            self.skipped_last = false;
            return false;
        }
        if self.skipped_last {
            // El frame anterior ya se saltó: este se presenta sí o sí.
            self.skipped_last = false;
            return false;
        }
        self.skipped_last = true;
        true
    }
}

/// Restaura `eglSwapInterval(1)` al salir de la sesión, caiga por la
/// ruta que caiga (`return` o `?`): el intervalo 0 solo vive dentro
/// del juego con cores sub-60 Hz. Guard crudo sobre el `Option<Gpu>`
/// prestado (la sesión es de un solo hilo y el guard es el último en
/// caer al desenrollar `run()`).
struct SwapIntervalGuard {
    gpu: *mut Option<crate::gpu::Gpu>,
}

impl SwapIntervalGuard {
    fn arm(gpu: &mut Option<crate::gpu::Gpu>, fps: f64, core_sync: u8, tag: &str) -> (Self, i32) {
        let target = crate::gpu::swap_interval_for_fps(fps, core_sync, tag);
        if let Some(g) = gpu.as_mut() {
            g.set_swap_interval(target);
        }
        (
            Self {
                gpu: gpu as *mut Option<crate::gpu::Gpu>,
            },
            target,
        )
    }
}

impl Drop for SwapIntervalGuard {
    fn drop(&mut self) {
        // SAFETY: el puntero vive mientras dura `run()`; el guard es
        // local a la sesión y cae antes de devolver el Gpu al launcher.
        unsafe {
            if let Some(g) = (*self.gpu).as_mut() {
                g.set_swap_interval(1);
            }
        }
    }
}

/// Anillo de rewind (port minimalista de unslot `rewind`): estados `serialize`
/// periódicos; `unserialize` al retroceder. Activado en Frontend → Rewind.
struct RewindState {
    /// `VecDeque<Vec<u8>>`: snapshots `core.serialize()`, cap `cap`.
    buf: VecDeque<Vec<u8>>,
    cap: usize,
    /// Captura cada `every` frames.
    every: u32,
    counter: u32,
    /// Activado (Frontend → Rewind + shortcut `Rewind`).
    enabled: bool,
    /// Toggle activo: sigue retrocediendo cada frame hasta volver a
    /// pulsar el atajo `Toggle Rewind`.
    toggle: bool,
    /// Evita re-capturar justo después de restaurar.
    rewinding: bool,
}

impl RewindState {
    fn new(enabled: bool) -> Self {
        Self {
            buf: VecDeque::new(),
            cap: 600,
            every: 4,
            counter: 0,
            enabled,
            toggle: false,
            rewinding: false,
        }
    }

    /// Captura periódica cuando está activado. No toca Pacer ni audio.
    fn capture(&mut self, core: &mut LibretroCore) {
        if !self.enabled {
            return;
        }
        if self.rewinding {
            self.rewinding = false;
            return;
        }
        self.counter = self.counter.wrapping_add(1);
        if self.counter % self.every != 0 {
            return;
        }
        if let Ok(state) = core.serialize() {
            if !state.is_empty() {
                if self.buf.len() >= self.cap {
                    self.buf.pop_front();
                }
                self.buf.push_back(state);
            }
        }
    }

    /// Retrocede un paso con `core.unserialize`. Devuelve si restauró.
    fn rewind_one(&mut self, core: &mut LibretroCore) -> bool {
        // Descarta el snapshot actual (top) para no volver al mismo frame.
        let _ = self.buf.pop_back();
        match self.buf.pop_back() {
            Some(state) => {
                let ok = core.unserialize(&state).is_ok();
                self.rewinding = ok;
                ok
            }
            None => false,
        }
    }
}

/// Clave de la miniatura cacheada: ruta y tamaño exacto del visor.
type PreviewKey = (PathBuf, u32, u32);

/// La imagen y su clave se invalidan juntas. Si queda una sin la otra, la
/// captura borrada se sigue dibujando en todos los slots vacíos.
fn clear_preview(preview: &mut Option<CoverImage>, key: &mut Option<PreviewKey>) {
    *preview = None;
    *key = None;
}

/// Restaura el frame limpio capturado al abrir el menú/modal. Sólo se vuelve a
/// blit desde el core si no hay copia válida (p. ej. primer frame tras resize).
/// Texto del Debug HUD (FPS reales + frametime ms). Puro, testable.
fn hud_text(fps: f64, frametime_ms: f64) -> String {
    format!("FPS {fps:5.1}\nFT {frametime_ms:5.2}ms")
}

/// Render discreto del Debug HUD en esquina superior derecha del `game_frame`.
/// `debug_hud` sigue serializado; con `Off` no se llama. No toca Pacer/audio.
fn render_debug_hud(frame: &mut Framebuffer, text: &TextRenderer, fps: f64, frametime_ms: f64) {
    let label = hud_text(fps, frametime_ms);
    let w = frame.width() as i32;
    // discreto: esquina superior derecha, con sombra para leer sobre cualquier fondo
    let x = (w - 150).max(2);
    let style = start_gfx::TextStyle::Small;
    // sombra
    text.draw_plain(frame, style, x + 1, 3, &label, Color::BLACK);
    text.draw_plain(frame, style, x, 2, &label, Color::WHITE);
}

#[cfg(test)]
mod hud_tests {
    use super::hud_text;

    #[test]
    fn hud_text_shows_fps_and_frametime() {
        let s = hud_text(59.94, 16.68);
        assert!(s.contains("FPS"), "{s}");
        assert!(s.contains("FT"), "{s}");
        assert!(s.contains("16.68"), "{s}");
    }
}

/// Frame compuesto de gameplay para la miniatura de save state: el juego
/// escalado con su aspecto/modo de pantalla (`blit_frontend`), el
/// overlay/bezel del usuario si está cargado y el grado de color
/// vigente — sin menú in-game ni píldoras OSD (no se dibujan aquí).
/// Devuelve los píxeles 720×480 listos para `thumbnail_rgb`
/// (`None` si el core no tiene frame: el llamante cae al buffer crudo).
/// Los efectos solo-GPU (shader preset) no se replican en CPU.
fn compose_thumbnail_frame(core: &impl RetroCore, ui: &Ui) -> Option<(Vec<u32>, u32, u32, f32)> {
    let (pixels, fw, fh) = RetroCore::video(core);
    if fw == 0 || fh == 0 || pixels.is_empty() {
        return None;
    }
    let aspect = RetroCore::geometry(core).aspect_ratio;
    let mut fb = start_gfx::Framebuffer::new(crate::video::OUT_W, crate::video::OUT_H);
    crate::video::blit_frontend(pixels, fw, fh, aspect, ui.frontend.screen_scaling, &mut fb);
    if let Some(bezel) = &ui.bezel {
        // El bezel se guarda en BGRA para el shader GPU; al componer en
        // CPU se intercambian R/B y se blitea con alfa sobre el juego.
        let mut rgba = bezel.rgba.clone();
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        fb.blit_rgba(
            0,
            0,
            crate::options::BEZEL_WIDTH,
            crate::options::BEZEL_HEIGHT,
            &rgba,
        );
    }
    fb.apply_color_grade(ui.status.color_temperature, ui.saturation, ui.contrast);
    let aspect = fb.width() as f32 / fb.height().max(1) as f32;
    Some((fb.pixels().to_vec(), fb.width(), fb.height(), aspect))
}

fn restore_menu_backdrop(ui: &Ui, frame: &mut start_gfx::Framebuffer, core: &impl RetroCore) {
    if ui.menu_backdrop.len() == frame.pixels().len() {
        frame.pixels_mut().copy_from_slice(&ui.menu_backdrop);
        return;
    }
    let (pixels, width, height) = RetroCore::video(core);
    let aspect = RetroCore::geometry(core).aspect_ratio;
    crate::video::blit_nearest(pixels, width, height, aspect, frame);
}

/// Regla del LED en partida: encendido si la preferencia lo pide, si
/// está cargando, o si la batería bajó del 20 % (porcentaje desconocido
/// cuenta como >= 20 %).
fn should_enable_work_led(game_led: bool, is_charging: bool, battery_percent: Option<u8>) -> bool {
    game_led || is_charging || battery_percent.map(|percent| percent < 20).unwrap_or(false)
}

struct Ui {
    menu: bool,
    selected: usize,
    slot: u8,
    status: PlatformSnapshot,
    osd: Osd,
    hal: Box<dyn Hal>,
    next_status: Instant,
    message: Option<String>,
    message_until: Instant,
    settings_mode: bool,
    settings_selected: usize,
    controls_mode: bool,
    controls_selected: usize,
    capturing: bool,
    controls: Vec<(&'static str, String)>,
    /// Ruta/tamaño de la miniatura ya decodificada; evita decodificar en el render.
    preview_key: Option<PreviewKey>,
    preview: Option<CoverImage>,
    /// Primer toque de X pendiente de confirmación (se cancela al navegar).
    delete_armed: Option<Instant>,
    /// Pantalla de apagado: `Some(selected)` while it is visible.
    power_modal: Option<usize>,
    /// Deadline de la cuenta de 5 s mientras `Power Off` está enfocado.
    power_countdown: Option<Instant>,
    /// Suspendido por toque corto de Power o inactividad del menú.
    suspended: bool,
    power_down_at_suspend: bool,
    /// Instante del wake real; durante ~1 s se descarta el soltar de Power.
    resume_tick: Option<Instant>,
    /// `Screen Timeout` persistido, leído al abrir el menú.
    screen_timeout: ScreenTimeout,
    /// Saturation/contrast steps heredados del launcher (0..=9, 0 = Off);
    /// grado de color de sesión, no leído del HAL al refrescar el estado.
    saturation: u8,
    contrast: u8,
    /// Última pulsación vista: reinicia el temporizador de inactividad.
    last_input_at: Instant,
    /// Copia limpia del frame del juego: se rellena al abrir el menú o el modal
    /// para no clonar 1,38 MB de framebuffer en cada iteración.
    menu_backdrop: Vec<u32>,
    /// Preferencias leídas una sola vez al abrir el menú (no dos por frame).
    menu_prefs: Option<(BatteryPercentage, ClockVisibility, ScreenTimeout)>,
    /// Navegación y valores del menú `Options` (Fases A/B).
    pub(crate) options: InGameOptionsState,
    pub(crate) frontend: FrontendValues,
    /// Bezel/superposición decodificado para el tag actual (si lo hay).
    pub(crate) bezel: Option<BezelImage>,
    /// Tag del sistema de la partida en curso (gobierna qué filas de
    /// Controls se muestran, p. ej. `D-Pad as Left Stick` solo en PS).
    pub(crate) system_tag: String,
    /// PNG válidos de `<sdcard>/Overlays/` descubiertos al entrar
    /// (entradas del selector dinámico de `Frontend -> Overlay`).
    pub(crate) overlay_entries: Vec<PathBuf>,
    /// Escritura de captura en curso (hilo escritor): al completar se
    /// muestra la píldora inferior con el resultado.
    pub(crate) screenshot_job: Option<std::sync::mpsc::Receiver<std::io::Result<PathBuf>>>,
    pub(crate) screenshot_pill: Option<ScreenshotPillState>,
    pub(crate) screenshot_pill_seq: u64,
    pub(crate) shortcuts: ShortcutValues,
    /// Trucos del `.cht` cargado y su estado activo (Fase F).
    pub(crate) cheats: CheatFile,
    /// Presets `.cfg`/`.glsl` descubiertos y estado elegido (Fase G).
    pub(crate) shaders: ShaderState,
    pub(crate) shader_entries: Vec<ShaderEntry>,
    pub(crate) shader_preset: ShaderPreset,
    /// Ajustes en memoria sucios; se persiste UNA vez cuando el OSD expira / al salir.
    pub(crate) settings_dirty: bool,
    /// Hilo escritor de ajustes (cola perezosa): la persistencia síncrona
    /// (load + escritura atómica + fsync en la SD) en el frame de
    /// expiración del OSD causaba un pico de latencia que cortaba el
    /// audio; el bucle solo encola y el hilo guarda en segundo plano.
    pub(crate) settings_persist_tx: Option<std::sync::mpsc::Sender<SettingsPersistPatch>>,
    pub(crate) settings_worker: Option<std::thread::JoinHandle<()>>,
    /// Cola hacia el worker coalescente de volumen/brillo: los ajustes de
    /// hardware (mixer ALSA, `/dev/disp`) nunca se ejecutan en el hilo de
    /// emulación; el worker aplica siempre el último nivel pedido por tipo.
    /// `None` en tests: los handlers caen a la llamada directa histórica.
    pub(crate) hw_tx: Option<std::sync::mpsc::Sender<HwLevelRequest>>,
    /// Preferencia `game_led` heredada del launcher para esta partida.
    game_led: bool,
    /// Último estado efectivo ya escrito al LED (`None` = aún sin escribir
    /// en esta partida); evita escrituras sysfs repetidas en cada sondeo.
    led_enabled: Option<bool>,
}

/// Petición de nivel de hardware encolada desde el hilo de emulación hacia
/// el worker coalescente (volumen del sistema o brillo del panel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HwLevelRequest {
    Volume(u8),
    Brightness(u8),
}

/// Último valor pedido de cada tipo en la ráfaga drenada (coalescencia):
/// mantener Vol+/M+→ genera un paso cada 90–140 ms, pero al worker solo le
/// llega el nivel más reciente de cada control. Pura y testeable.
pub(crate) fn coalesce_hw_requests<I: IntoIterator<Item = HwLevelRequest>>(
    requests: I,
) -> (Option<u8>, Option<u8>) {
    let (mut volume, mut brightness) = (None, None);
    for request in requests {
        match request {
            HwLevelRequest::Volume(level) => volume = Some(level),
            HwLevelRequest::Brightness(level) => brightness = Some(level),
        }
    }
    (volume, brightness)
}

/// Hilo worker de niveles de hardware: bloquea esperando la primera
/// petición, drena todo lo encolado sin bloquear y aplica solo el último
/// nivel de volumen y de brillo. Muere en silencio al cerrarse el canal
/// (al salir de la sesión). `None` si el SO rechaza spawnear el hilo.
pub(crate) fn spawn_hw_level_worker() -> Option<std::sync::mpsc::Sender<HwLevelRequest>> {
    let (tx, rx) = std::sync::mpsc::channel::<HwLevelRequest>();
    let spawned = std::thread::Builder::new()
        .name("startui-hw-levels".into())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut pending = vec![first];
                while let Ok(request) = rx.try_recv() {
                    pending.push(request);
                }
                let (volume, brightness) = coalesce_hw_requests(pending);
                if let Some(level) = volume {
                    if let Err(error) = set_system_volume(level) {
                        eprintln!("start-player: hw worker volume {level}: {error}");
                    }
                }
                if let Some(level) = brightness {
                    if let Err(error) = apply_brightness_now(level) {
                        eprintln!("start-player: hw worker brightness {level}: {error}");
                    }
                }
            }
        });
    spawned.ok().map(|_| tx)
}

impl Ui {
    fn new(
        volume: u8,
        color_temperature: u8,
        saturation: u8,
        contrast: u8,
        game_led: bool,
    ) -> Self {
        let mut hal: Box<dyn Hal> = Box::new(LinuxHal::new());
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
            settings_mode: false,
            settings_selected: 0,
            controls_mode: false,
            controls_selected: 0,
            capturing: false,
            controls: controls_rows(&ControlValues::default(), HardwareCaps::default(), ""),
            preview_key: None,
            preview: None,
            delete_armed: None,
            power_modal: None,
            power_countdown: None,
            suspended: false,
            power_down_at_suspend: false,
            resume_tick: None,
            screen_timeout: ScreenTimeout::OneMin,
            saturation: saturation.min(9),
            contrast: contrast.min(9),
            last_input_at: Instant::now(),
            menu_backdrop: Vec::new(),
            menu_prefs: None,
            options: InGameOptionsState::default(),
            frontend: FrontendValues::default(),
            bezel: None,
            system_tag: String::new(),
            screenshot_job: None,
            screenshot_pill: None,
            screenshot_pill_seq: 0,
            overlay_entries: Vec::new(),
            shortcuts: ShortcutValues::default(),
            cheats: CheatFile::default(),
            shaders: ShaderState::default(),
            shader_entries: Vec::new(),
            settings_dirty: false,
            settings_persist_tx: None,
            settings_worker: None,
            hw_tx: spawn_hw_level_worker(),
            shader_preset: ShaderPreset::default(),
            game_led: true,
            led_enabled: None,
        };
        ui.game_led = game_led;
        ui.status.volume = volume.min(MAX_VOLUME);
        ui.status.color_temperature = color_temperature.min(100);
        ui
    }

    /// Escribe el LED solo cuando cambia el estado efectivo (evita tocar
    /// sysfs en cada sondeo). Ante error no se marca como escrito y se
    /// reintenta en el siguiente sondeo.
    fn update_work_led(&mut self) {
        let desired = should_enable_work_led(
            self.game_led,
            self.status.charging,
            self.status.battery_percent,
        );
        if self.led_enabled == Some(desired) {
            return;
        }
        match self.hal.set_work_led(desired) {
            Ok(()) => self.led_enabled = Some(desired),
            Err(error) => eprintln!("start-player: cannot set work LED {desired}: {error}"),
        }
    }

    /// Restaura el LED encendido al volver a la interfaz.
    fn restore_work_led(&mut self) {
        if self.led_enabled == Some(false) {
            match self.hal.set_work_led(true) {
                Ok(()) => self.led_enabled = Some(true),
                Err(error) => eprintln!("start-player: cannot restore work LED: {error}"),
            }
        }
    }

    fn refresh(&mut self, now: Instant) {
        if now >= self.next_status {
            let brightness = self.status.brightness;
            let temperature = self.status.color_temperature;
            self.status = self.hal.snapshot();
            // Brightness and temperature are renderer/session-owned grades, never
            // read back stale from the HAL.
            self.status.brightness = brightness;
            self.status.color_temperature = temperature;
            self.next_status = now + STATUS_INTERVAL;
            // LED de juego: se reevalúa con el sondeo periódico ya
            // existente (sin lecturas extra por frame).
            self.update_work_led();
        }
        if self.message.is_some() && now >= self.message_until {
            self.message = None;
        }
    }

    fn set_message(&mut self, text: impl Into<String>, now: Instant) {
        self.message = Some(text.into());
        self.message_until = now + MESSAGE_TTL;
    }

    /// Se llama al borrar o guardar un slot para que el próximo frame no
    /// reutilice una captura que ya no corresponde al estado seleccionado.
    fn invalidate_preview(&mut self) {
        clear_preview(&mut self.preview, &mut self.preview_key);
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        // Red de seguridad ante salidas por error/pánico tras apagar el
        // LED: la salida normal ya lo restaura de forma explícita.
        if self.led_enabled == Some(false) {
            if let Err(error) = self.hal.set_work_led(true) {
                eprintln!("start-player: cannot restore work LED on drop: {error}");
            }
        }
    }
}

/// Pasos por fase de las transiciones de juego (~100 ms a 60 FPS),
/// uniformes en los tres puntos: salida de la UI (Fase A de entrada,
/// Fase B de salida) y fundido del juego (Fase B de entrada, Fase A de
/// salida) comparten exactamente el mismo ritmo.
const ENTRY_UI_EXIT_STEPS: u8 = 6;
/// Pasos del fundido del juego (Fase B de entrada / Fase A de salida).
const GAME_FADE_STEPS: u8 = 6;
/// Pasos de la Fase B de salida (UI desde negro): iguala entrada y arranque.
const UI_RETURN_STEPS: u8 = 6;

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
    gpu: &mut Option<crate::gpu::Gpu>,
) -> PlayerResult<()> {
    // Guardado diferido de la salida anterior: debe terminar antes de
    // leer SRAM/savestate de esta sesión (acotado en el tiempo).
    flush_pending_saves(Duration::from_secs(10));
    let t_boot = Instant::now();
    // === Fase A inmediata (respuesta al pulsar A en 0 ms) ===
    // La UI se recoge y oscurece en 6 pasos `cubic_out` (~100 ms) ANTES de abrir el
    // core o cargar nada: la interfaz responde al instante y nunca parece
    // congelada durante la carga (en PS1, core+ROM+estado ≈ 1 s). La
    // pantalla queda en negro (brillo 0) mientras la carga síncrona corre
    // oculta tras ella; la Fase B llega al tener el primer frame real.
    if let Some(g) = gpu.as_mut() {
        if let Some(ui_fb) = ui_frame.as_ref() {
            for step in 1..=ENTRY_UI_EXIT_STEPS {
                let t = crate::transition::cubic_out(step as f32 / ENTRY_UI_EXIT_STEPS as f32);
                g.present_framebuffer_zoom(
                    ui_fb.pixels(),
                    ui_fb.width(),
                    ui_fb.height(),
                    1.0 + 0.06 * t,
                    1.0 - t,
                );
            }
        }
    }
    let caps = input
        .as_ref()
        .map(|device| device.caps())
        .unwrap_or_default();
    TERM_REQUESTED.store(false, Ordering::Relaxed);
    install_term_handlers();
    // Sin governor incondicional: el perfil real (`cpu_speed` ya
    // cargado juego > consola > default por sistema) se aplica abajo
    // en cuanto se lee la config, desde antes de abrir el core. Esta
    // guardia solo restaura Auto al terminar la sesión.
    let _cpu = CpuGovernor::guard();
    // Hilo de vibración (espejo del `VIB_thread` de NextUI): aplica la
    // fuerza encolada por el core al motor interno cada 17 ms. Al caer
    // (salida de sesión) para el hilo y apaga el motor al instante.
    let rumble_sync = RumbleSync::new();
    // Afinidad de hilos portada de unslot `slot/src/cpus.rs`: emu→último CPU,
    // presentación→penúltimo, resto→restantes; RT SCHED_RR para `emu`.
    let _cpus_confined = crate::cpus::plan().map(|plan| {
        let confined = crate::cpus::confine_slot(&plan);
        crate::cpus::place_host(plan);
        confined
    });
    let sdcard = std::env::var_os("START_SD")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard"));
    let system_path = std::env::var_os("SYSTEM_PATH").map(PathBuf::from);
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

    let core_tag = launch
        .core
        .file_stem()
        .map(|s| s.to_string_lossy().replace("_libretro", ""))
        .unwrap_or_else(|| launch.system.clone());
    let options_ctx = OptionsContext {
        userdata: launch.userdata.clone(),
        system: launch.system.clone(),
        core_tag: core_tag.clone(),
        game_stem: stem.clone(),
    };
    let loaded = OptionsConfig::load(&launch.userdata, &launch.system, &core_tag, &stem);
    // Perfil CPU efectivo desde el primer instante (sin pasar por un
    // Performance incondicional): el mismo mapeo que luego reaplica
    // `apply_frontend_live` cuando el menú cambia el valor en vivo.
    // El modo aplicado queda en `governor_applied` (solo si la siembra
    // tuvo éxito; si falló, sigue a `None` y la aplicación en vivo lo
    // reintenta) para no reescribir el gobernador cuando no cambia.
    let mut governor_applied: Option<CpuMode> = None;
    {
        let mode = cpu_mode_for_speed(loaded.0.frontend.cpu_speed);
        match governor::apply(mode) {
            Ok(()) => governor_applied = Some(mode),
            Err(error) => {
                eprintln!("start-player: cannot apply frontend CPU speed {mode:?}: {error}");
            }
        }
    }
    // Fase F: el archivo `.cht` se lee en Rust puro y los estados guardados se
    // aplican sólo si proceden exactamente del mismo archivo.
    let mut cheats = CheatFile::discover(&sdcard, &launch.system, &stem).unwrap_or_default();
    let cheat_defaults: Vec<bool> = cheats.cheats.iter().map(|cheat| cheat.enabled).collect();
    let _ = loaded.0.cheats.apply_to(&mut cheats);

    let t0 = Instant::now();
    // El bucle de sesión corre en ESTE hilo (el principal) y es quien
    // ejecuta `retro_run`: ensanchar su propia afinidad a todos los CPUs
    // online ANTES de abrir el core, para que los hilos que pcsx_rearmed
    // crea dentro (drc/cdrom/gpu) hereden la máscara ancha y Linux los
    // reparta entre los 4 núcleos, igual que en NextUI/minarch (donde el
    // hilo principal no tiene afinidad fijada en H700). Sin esto,
    // `place_host` lo había confinado al CPU 3 y el core se serializaba
    // en un único núcleo (verificado en device: pcsxr-drc/-cdrom/-gpu
    // todos con Cpus_allowed_list=3).
    #[cfg(target_os = "linux")]
    crate::cpus::place_current_on_all_cpus("session");
    // Los defaults del core y sus overrides guardados se siembran dentro de
    // `open`, siempre antes de `retro_load_game`: GET_VARIABLE nunca ve null.
    let mut core = unsafe {
        LibretroCore::open(
            &launch.core,
            &launch.system,
            &system_dir,
            &save_dir,
            &loaded.0.core,
            caps.has_analog(),
        )?
    };
    core.set_bt_audio_pcm(launch.bt_audio_pcm.clone());
    // `retro_init` ya ocurrió dentro de `open`. NO se llama
    // `apply_controller_devices` antes de `retro_load_game`: cores como
    // FCEUmm dejan los puertos de mando NULL hasta inicializar la máquina.
    let t_core = t0.elapsed();
    // Carga síncrona oculta tras la Fase A (pantalla ya en negro por el
    // zoom de salida): abrir core, ROM, SRAM/estado y shaders sin que la
    // UI parezca congelada. La Fase B (`cubic_out`) se presenta al tener
    // el primer frame real listo, más abajo.
    let t0 = Instant::now();
    RetroCore::load(&mut core, &launch.rom)?;
    // Tras `retro_load_game` el core (FCEUmm) ya ejecutó `SET_CORE_OPTIONS_V2` y
    // declaró todas sus opciones; re-aplicamos los valores guardados (incl. el
    // fallback `fceumm_sndvolume = 10`) y dejamos `dirty = true`, de modo que en el
    // primer `retro_run` FCEUmm reciba `GET_VARIABLE_UPDATE = true` y emita audio
    // real desde el primer frame, sin pasar por el menú.
    core.apply_saved_options(&loaded.0.core);
    // `retro_set_controller_port_device` se aplica DESPUÉS de `retro_load_game`.
    core.apply_controller_devices();
    let t_rom = t0.elapsed();
    // Los trucos clásicos se entregan al core con índices contiguos antes
    // del primer `retro_run`, igual que hace RetroArch al cargar la ROM.
    core.apply_legacy_cheats(&cheats.cheats);
    if !cheats.cheats.is_empty() {
        eprintln!(
            "start-player: {} cheats from {}",
            cheats.cheats.len(),
            cheats
                .path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_default()
        );
    }
    let t0 = Instant::now();
    if let Some(sram) = store.load_sram() {
        match RetroCore::load_save_ram(&mut core, &sram) {
            Ok(()) => eprintln!(
                "start-player: auto-resume sram loaded ({} bytes)",
                sram.len()
            ),
            Err(e) => eprintln!("start-player: auto-resume sram load failed: {e}"),
        }
    }
    if let Some(rtc) = store.load_rtc() {
        match RetroCore::load_rtc(&mut core, &rtc) {
            Ok(()) => eprintln!("start-player: auto-resume rtc loaded ({} bytes)", rtc.len()),
            Err(e) => eprintln!("start-player: auto-resume rtc load failed: {e}"),
        }
    }
    // Sin `run_frame` previo desperdiciado cuando hay save-state que
    // cargar: el `unserialize` directo tras `retro_load_game` restaura el
    // estado y el frame posterior genera la imagen real (en PS1 el frame
    // previo descartado costaba ~100-150 ms). Fallback seguro: si el core
    // rechaza el estado sin frame previo (algunos necesitan inicializar
    // RAM/VRAM antes de `unserialize`), se corre un frame y se reintenta
    // `load_slot` una vez. Sin estado, el frame previo de arranque se
    // mantiene como hasta ahora.
    let has_state = store.state_path(0).is_file();
    let mut resumed = false;
    if has_state {
        resumed = load_slot(&mut core, &store, 0);
        if !resumed {
            run_frame_with_cheats(&mut core, &cheats.cheats, ButtonMask::default());
            resumed = load_slot(&mut core, &store, 0);
        }
    } else {
        run_frame_with_cheats(&mut core, &cheats.cheats, ButtonMask::default());
    }
    // Tras unserialize el buffer de video puede seguir con el frame previo (ej. boot blanco mGBA).
    // Ejecutar siempre un frame para presentar estado real restaurado/arranque real.
    run_frame_with_cheats(&mut core, &cheats.cheats, ButtonMask::default());
    let t_state = t0.elapsed();
    // `start_audio` se difiere a después de la animación de entrada
    // (antes del bucle principal), igual que la salida difiere el
    // guardado: ningún trabajo bloqueante entre las Fases A y B.
    // (Asignado siempre en el bloque diferido, antes del log `boot_open`.)

    let width = presenter.as_ref().map(FbdevPresenter::width).unwrap_or(720);
    let height = presenter
        .as_ref()
        .map(FbdevPresenter::height)
        .unwrap_or(480);
    let layout = Layout::new(width, height);
    // Puntos del visor: `Start.ttf`, sin tocar la fuente del resto del UI.
    let dot_text = TextRenderer::start_font().ok();
    let mut game_frame = start_gfx::Framebuffer::new(width, height);
    let t0 = Instant::now();
    // `gpu` viene prestado desde start-app; NO se abre ni se cierra aquí.
    if let Some(g) = gpu.as_mut() {
        g.set_color_temperature(launch.color_temperature);
        g.set_saturation_contrast(launch.saturation, launch.contrast);
    }
    let t_gpu = t0.elapsed();
    if let Some(g) = gpu.as_ref() {
        eprintln!("start-player: gpu {}x{}", g.w, g.h);
    } else {
        eprintln!("start-player: gpu unavailable, using fbdev cpu");
    }

    // Capacidades físicas reales: el mismo binario sirve para una RG34XX sin
    // sticks y para una RG35XX H / RG40XX con analógicos y L3/R3.
    let mut controls = loaded.0.controls.clone();
    if loaded.1 == ConfigSource::Defaults {
        let migrated = ControlValues::from_legacy(Store::load_controls(&sdcard, &launch.system));
        if !migrated.is_default() {
            controls = migrated;
        }
    }
    let mut pad = Pad::empty();
    pad.sync_volume();
    pad.set_caps(caps);
    controls.sanitize_for_tag(&launch.system);
    pad.set_controls(controls);
    let mut ui = Ui::new(
        pad.volume(),
        launch.color_temperature,
        launch.saturation,
        launch.contrast,
        launch.game_led,
    );
    if let Some(brightness) = UserSettings::load(&launch.userdata)
        .or_else(|| UserSettings::from_nextui(&launch.userdata))
        .map(|s| s.brightness.min(BRIGHTNESS_MAX))
    {
        ui.status.brightness = brightness;
        let _ = ui.hal.set_brightness(brightness);
    }
    ui.system_tag = launch.system.clone();
    // Estado inicial del LED al entrar en la partida (primera escritura).
    ui.update_work_led();
    refresh_controls(&mut ui, &pad);
    ui.frontend = loaded.0.frontend;
    ui.shortcuts = loaded.0.shortcuts.clone();
    ui.shortcuts.normalize();
    ui.cheats = cheats;
    ui.shaders = loaded.0.shaders;
    reload_shader_preset(&mut ui, &sdcard, system_path.as_deref());
    ui.options.loaded_from = loaded.1;
    apply_frontend_live(&ui.frontend, gpu, &launch.system, &mut governor_applied);
    ui.overlay_entries = crate::options::discover_overlay_entries_in(
        &crate::options::overlay_dir_for_rom(&launch.rom),
    );
    refresh_bezel(&mut ui, gpu);
    apply_shader_live(&ui, gpu, true);
    // Sin segunda `apply_controller_devices`: la llamada útil es la de
    // tras `retro_load_game`; es idempotente (fija los mismos puertos
    // desde `host.controllers`/`analog_available`, sin estado propio)
    // y repetirla aquí solo robaba tiempo al arranque.
    if resumed {
        ui.set_message("Reanudado", Instant::now());
    }

    let av = core.av_info();
    let core_nominal_period = if av.fps.is_finite() && av.fps > 1.0 {
        Duration::from_secs_f64(1.0 / av.fps)
    } else {
        Duration::from_micros(16_667)
    };
    // Cadencia turbo del frontend desde la opción de cadencia del core
    // (`fceumm_turbo_delay`/`gambatte_turbo_period`), si el core la tiene.
    apply_turbo_period_options(&core, &mut pad, core_nominal_period);
    // Core Sync (PR-3): el Pacer aprende alrededor del periodo objetivo
    // (panel 59,155 Hz en Auto-NTSC/Screen, nominal del core en
    // Auto-PAL/Native). PS con Auto es la excepción: periodo NOMINAL del
    // core (≈16.683 µs a 59,94 Hz) igual que NextUI, en vez del grid
    // 59,155 Hz del panel (ver `pacer::target_period_us`).
    // `nominal_secs` conserva el periodo nominal DEL CORE como
    // denominador del `dt_scale` de audio (absorbe, con su clamp ±2 %
    // existente, la diferencia frente a 60,0988 Hz).
    let target_us = crate::pacer::target_period_us(av.fps, ui.frontend.core_sync, &launch.system);
    let mut nominal_period = Duration::from_micros(target_us.round().max(1.0) as u64);
    let mut nominal_secs = core_nominal_period.as_secs_f64().max(0.001);
    // En H700 fbdev+Mali, eglSwapInterval(1) puede ser no-op/triple-buffer.
    // Usamos Pacer adaptativo estilo slot: aprende periodo real 12..22ms (EMA 95/5).
    let mut pacer = crate::pacer::Pacer::new(nominal_period);
    // Deadline acumulativo para cores sub-60 Hz: desacopla el ritmo de
    // retro_run del grid de vsync del panel (ver EmuDeadline).
    let mut emu_deadline = crate::pacer::EmuDeadline::new(nominal_period);
    eprintln!(
        "start-player: timing fps={:.4} nominal={:.3}ms target={:.3}ms sync={} rate={:.0} pacer=adaptive",
        av.fps,
        core_nominal_period.as_secs_f64() * 1000.0,
        nominal_period.as_secs_f64() * 1000.0,
        ui.frontend.core_sync,
        av.sample_rate
    );
    // Cores sub-60 Hz (PAL): swap sin bloqueo, cadencia por sleep del
    // Pacer; PS con Core Sync Auto también (ver `swap_interval_for_fps`).
    // El guard restaura el intervalo 1 al salir de la sesión.
    // El margen de fase del Pacer va ligado al intervalo: 1,5 ms con
    // bloqueo (aterriza antes del vsync), 0 sin bloqueo (sleep exacto).
    let (_swap_guard, mut swap_interval) =
        SwapIntervalGuard::arm(gpu, av.fps, ui.frontend.core_sync, &launch.system);
    pacer.set_sleep_margin(if swap_interval == 0 {
        Duration::ZERO
    } else {
        Duration::from_micros(1500)
    });

    let mut samples = Vec::with_capacity(32);
    let mut repeat: Option<Repeat> = None;
    let system_tag = launch.system.clone();
    let sdcard_root = sdcard.clone();
    let mut power_held_since: Option<Instant> = None;
    let mut power_modal_triggered = false;
    // `M` es modificador: suelto abre el menú; con otro botón ejecuta un atajo.
    let mut combos = ComboEngine::new(ui.shortcuts.clone());
    // Un solo `swap` por ciclo del Pacer: FF ejecuta varios `retro_run` antes
    // de presentar. `audio=false` por defecto evita saturar el ring de ALSA.
    let mut ff = FfState::new(ui.frontend.max_ff_speed, ui.shortcuts.ff_audio);
    // Frameskip adaptativo suave (ver `FrameSkipState`): solo omite la
    // presentación; core y audio corren siempre en cada ciclo.
    let mut frame_skip = FrameSkipState::new();
    let mut frame_skip_prev_missed = false;
    // Guardia térmica dinámica (solo Auto): estado puro en
    // `governor::ThermalGuard`; aquí solo vive su vencimiento.
    // Parte de `Full`: la siembra/aplicación del perfil ya escribió
    // el techo completo del modo activo.
    let mut thermal_guard = governor::ThermalGuard::new();
    let mut next_thermal_check = Instant::now() + THERMAL_GUARD_INTERVAL;
    // Startup boost (solo Auto, ver `StartupBoost`): el contador vive
    // junto a la guardia térmica y se consulta/incrementa en el mismo
    // punto del bucle cada iteración que llega a ejecutar trabajo
    // (juego/menú/power), incluidas las de frameskip de presentación
    // (el `retro_run` y el audio corren igual); las iteraciones de
    // espera en suspensión salen antes por `continue` y no cuentan.
    let mut startup_boost = StartupBoost::new();
    let mut startup_boost_frame: u64 = 0;
    // Índice 0-based de la iteración actual: es el mismo contador del
    // boost (se asigna justo antes de incrementar), reutilizado por
    // el diagnóstico de arranque en vez de duplicar un contador. La
    // línea base de contadores del anillo se recaptura tras
    // `start_audio`, justo antes de entrar en el bucle.
    #[allow(unused_assignments)]
    let mut current_frame_index: u64 = 0;
    let mut startup_diag = StartupDiag::new(0, 0);
    let mut rewind = RewindState::new(ui.frontend.rewind == 1);
    let mut last_frame = Instant::now();
    // Cache de `osd_overlay` por (kind, value): la píldora es estática
    // (oscurecimiento tenue horneado), coste cero por frame visible. Los
    // overlays nuevos los construye el único worker persistente
    // `startui-osd-overlay` (coalescente, cachés calientes); este hilo solo
    // encola/recoge y, en miss total, construye síncrono ese primer frame.
    // La caché NO se limpia al expirar el OSD (una píldora residente): la
    // siguiente pulsación dibuja la anterior desde el primer frame.
    let mut osd_overlay_cache: OsdOverlayCache = None;
    let osd_worker = spawn_osd_overlay_worker();
    let mut osd_requested_key: Option<(OsdKind, u8)> = None;
    #[allow(unused_assignments)]
    let mut fps = 0.0_f64;
    #[allow(unused_assignments)]
    let mut frametime_ms = 0.0_f64;
    // `write_auto_resume` y el log `boot_open` se difieren a después de
    // la animación de entrada, junto a `start_audio` (ver tras la Fase B).

    // Entrada directa: presentar primer frame real del juego (nunca blanco).
    // run_frame ya se ejecutó tras cargar resume.state; si el core no entregó
    // frame aún, ejecutar uno más antes de presentar.
    let (mut pixels, mut fw, mut fh) = RetroCore::video(&core);
    if pixels.is_empty() || fw == 0 || fh == 0 {
        run_frame_with_cheats(&mut core, &ui.cheats.cheats, ButtonMask::default());
        let (p, w, h) = RetroCore::video(&core);
        pixels = p;
        fw = w;
        fh = h;
    }
    let aspect = RetroCore::geometry(&core).aspect_ratio;
    let has_frame = !pixels.is_empty() && fw > 0 && fh > 0;
    if let Some(g) = gpu.as_mut() {
        // === Entrada, Fase B (el juego entra) ===
        // La Fase A (salida de la UI) ya ocurrió al inicio de `run()`,
        // antes de la carga oculta; aquí solo se expande el primer frame
        // real, 6 pasos con `cubic_out` (ease-out) desde negro.
        if has_frame {
            // Fase B: subir textura del juego a GPU en negro (scale 0.92)
            // y expandirse desde el centro 0.92 -> 1.00, 6 frames.
            g.present_with_active_shader_zoom(pixels, fw, fh, aspect, 0.92, 0.0);
            for step in 1..=GAME_FADE_STEPS {
                let t = crate::transition::cubic_out(step as f32 / GAME_FADE_STEPS as f32);
                let scale = 0.92 + 0.08 * t;
                let brightness = t;
                g.present_with_active_shader_zoom(pixels, fw, fh, aspect, scale, brightness);
            }
        } else {
            // Sin frame de core: mantener negro.
            let black = [0u32; 4];
            g.present(&black, 2, 2, 3.0 / 2.0);
        }
    } else if has_frame {
        // Fallback sin GPU intacto: un solo blit + present del primer frame.
        crate::video::blit_frontend(
            pixels,
            fw,
            fh,
            aspect,
            ui.frontend.screen_scaling,
            &mut game_frame,
        );
        game_frame.apply_color_grade(ui.status.color_temperature, ui.saturation, ui.contrast);
        if let Some(device) = presenter.as_mut() {
            device.present(&game_frame)?;
        }
    } else if let Some(device) = presenter.as_mut() {
        game_frame.clear(start_gfx::Color::BLACK);
        device.present(&game_frame)?;
    }

    // Trabajo bloqueante diferido a DESPUÉS de la animación de entrada
    // (como el guardado tras la animación de salida): audio ALSA y
    // marcador de auto-resume, justo antes del bucle principal. Durante
    // la Fase B no hay `retro_run`, así que el audio no pierde muestras.
    // Calidad de resampling elegida en Frontend (recrea solo el Resampler).
    core.set_audio_resampling_quality(ui.frontend.audio_resampling);
    // Los discos síncronos van ANTES de abrir el audio: el hilo
    // `start-audio` ya no consume un anillo vacío (ni cuenta underruns)
    // mientras el marcador y el contador anti-bootloop tocan disco.
    write_auto_resume(&sdcard_root, &launch.system, &launch.rom);
    // La entrada superó la carga y presentó frames reales: el contador
    // anti-bootloop ya no hace falta (un crash posterior reescribe el
    // marcador arriba y el próximo arranque directo parte de cero).
    clear_auto_resume_attempts(&sdcard_root);
    let t_audio_start = Instant::now();
    let _ = core.start_audio();
    // Línea base del diagnóstico de arranque, justo antes del bucle.
    let (_, diag_base_under, diag_base_over) = core.audio_ring_stats();
    startup_diag.reset_baseline(diag_base_under, diag_base_over);
    let t_audio = t_audio_start.elapsed();
    eprintln!(
        "start-player: boot_open core={}ms rom={}ms state={}ms audio={}ms gpu={}ms total={}ms",
        t_core.as_millis(),
        t_rom.as_millis(),
        t_state.as_millis(),
        t_audio.as_millis(),
        t_gpu.as_millis(),
        t_boot.elapsed().as_millis()
    );
    let mut last_present = Instant::now();
    let mut voluntary_quit = false;
    // El atajo Save & Quit ya no serializa en el bucle: el guardado
    // único ocurre tras la Fase A (fundido a negro) en el bloque de
    // salida, así que esta bandera permanece a false en esa ruta y
    // `exit_needs_final_save` deja correr el guardado diferido una
    // sola vez. Solo estaría a true si esa escritura ya hubiera
    // tenido éxito (ver `exit_needs_final_save`).
    let mut resume_already_saved = false;
    // Instante del acorde M+Y para las marcas `exit+<ms>` del cierre.
    let mut exit_chord_at: Option<Instant> = None;

    'main: loop {
        if TERM_REQUESTED.load(Ordering::Relaxed) {
            break 'main;
        }
        samples.clear();
        if let Some(device) = input.as_mut() {
            device.poll(&mut samples);
            pad.set_analog_axes(device.analog_axes());
        } else {
            break;
        }

        let now = Instant::now();
        // El release que despertó el kernel (o su eco en evdev) no debe
        // interpretarse como un nuevo toque de Power.
        if in_resume_guard(ui.resume_tick, now) {
            samples.retain(|(button, _)| *button != Button::Power);
            power_held_since = None;
            power_modal_triggered = false;
        }
        if !samples.is_empty() {
            ui.last_input_at = now;
        }

        // Suspender por toque corto de Power o inactividad del menú: se pausa
        // el core y se cierra el PCM antes de dormir; al despertar se reanuda.
        if ui.suspended {
            let mut wake = false;
            for (button, down) in &samples {
                if *button == Button::Power {
                    if *down && !ui.power_down_at_suspend {
                        wake = true;
                    }
                    ui.power_down_at_suspend = *down;
                }
            }
            if wake {
                ui.suspended = false;
                ui.power_down_at_suspend = true;
                ui.resume_tick = Some(now);
                ui.last_input_at = now;
                core.audio_sink().ring().clear();
                if let Err(error) = core.start_audio() {
                    eprintln!("start-player: audio restart after wake failed: {error}");
                }
                // `gpu` prestado: no se reabre (lo gestiona start-app).
                eprintln!("start-player: Power woke the console; audio and core resumed");
            } else {
                std::thread::sleep(Duration::from_millis(16));
                continue;
            }
        }

        let mut menu_toggle = false;
        let mut power_confirm: Option<usize> = None;
        let mut suspend_game = false;
        for (button, down) in &samples {
            let was_menu = pad.hotkeys().menu;
            let was_power = pad.hotkeys().power;
            let menu_held = combos.modifier_held();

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
                                *selected = move_selection(
                                    *selected,
                                    *button == Button::Up,
                                    POWER_ITEMS.len(),
                                );
                                ui.power_countdown =
                                    countdown_for(PowerChoice::from_index(*selected), now);
                            }
                        }
                        Button::A => {
                            power_confirm = ui.power_modal.take();
                            ui.power_countdown = None;
                            power_modal_triggered = false;
                        }
                        Button::B => {
                            ui.power_modal = None;
                            ui.power_countdown = None;
                            power_modal_triggered = false;
                            if ui.menu {
                                // Vuelve al menú in-game, no a la partida:
                                // sin captura (ocurrirá al salir del menú).
                                pad.clear();
                            } else {
                                // Vuelve a la partida: `held` ya está
                                // actualizado por el `apply_event` de este
                                // poll; capturar lo mantenido antes del
                                // siguiente `retro_run`.
                                pad.swallow_held_on_resume();
                            }
                            combos.clear();
                            repeat = None;
                            core.set_input(0, ButtonMask::default());
                            // `gpu` prestado: no se reabre.
                        }
                        _ => {}
                    }
                }
                continue;
            }

            // M down only arms the modifier; Menu opens on M up if no combo ran.
            if *button == Button::Menu {
                pad.apply_event(*button, *down);
                combos.process(*button, *down);
                if *down && !was_menu {
                    if ui.controls_mode && ui.capturing {
                        ui.capturing = false;
                    }
                    pad.clear_directionals();
                    repeat = None;
                } else if !*down && was_menu {
                    let combo = combos.menu_combo_used();
                    combos.clear();
                    pad.clear_directionals();
                    repeat = None;
                    if !combo {
                        menu_toggle = true;
                    }
                }
                continue;
            }

            // Captura de atajo en vivo: con la fila en captura, la
            // pulsación se asigna (con M sostenido = `M + botón`, sin M
            // = botón directo) y se consume aquí, antes que el motor de
            // combos pueda disparar el atajo anterior.
            if ui.menu && ui.capturing && ui.options.screen == OptionsScreen::Shortcuts && *down {
                // `M` solo se ignora (queda como modificador para la
                // siguiente pulsación); `B` cancela la captura.
                if *button == Button::B {
                    ui.capturing = false;
                    continue;
                }
                if crate::combo::BINDABLE_BUTTONS.contains(button) {
                    let index = shortcut_internal_index(ui.options.selected);
                    ui.shortcuts.assign(index, *button, combos.modifier_held());
                    combos.set_values(ui.shortcuts.clone());
                    ui.options.dirty = true;
                    ui.capturing = false;
                    let label = ui.shortcuts.label(index);
                    ui.set_message(label, now);
                    continue;
                }
            }

            // Cualquier combinación con M se consume aquí: ni llega al core ni
            // abre el menú al soltar M. El motor decide la acción configurada.
            // Un físico suprimido al reanudar no dispara atajos con su flanco
            // de bajada (ver `shortcut_press_blocked`); su liberación sí se
            // procesa para limpiar consumidos/Hold.
            let combo = if shortcut_press_blocked(&pad, *button, *down) {
                None
            } else {
                combos.process(*button, *down)
            };
            if let Some((action, pressed)) = combo {
                pad.clear_button(*button);
                // Save & Quit solo en la raíz del menú (o en juego): en
                // Settings/Controls el acorde se consume sin salir.
                if action == crate::combo::ShortcutAction::SaveAndQuit
                    && ui.menu
                    && !quit_allowed_here(ui.settings_mode, ui.controls_mode)
                {
                    continue;
                }
                let quit = apply_shortcut(
                    action,
                    pressed,
                    *button,
                    &mut ui,
                    &mut pad,
                    &mut core,
                    &store,
                    gpu,
                    &mut governor_applied,
                    &launch.userdata,
                    &sdcard_root,
                    &launch.system,
                    &mut ff,
                    &mut rewind,
                    &mut resume_already_saved,
                    now,
                )?;
                if pressed && action.is_repeatable() {
                    repeat = Some(Repeat {
                        button: *button,
                        next: now + REPEAT_FIRST,
                        step: REPEAT_NEXT,
                    });
                } else if !pressed {
                    repeat = None;
                }
                if quit {
                    pad.clear();
                    core.set_input(0, ButtonMask::default());
                    eprintln!("start-player: Save & Quit chord; saving resume.state and .sav");
                    if action == ShortcutAction::SaveAndQuit {
                        exit_chord_at = Some(now);
                        log_exit_mark(now, "acorde M+Y detectado");
                    }
                    voluntary_quit = true;
                    break 'main;
                }
                continue;
            }

            if menu_held && combos.is_consumed(*button) {
                continue;
            }
            if *button == Button::Power {
                if *down && !was_power {
                    power_held_since = Some(now);
                } else if !*down {
                    let held = power_held_since.take();
                    if !is_short_power_release(held, now, power_modal_triggered) {
                        power_held_since = held.filter(|_| power_modal_triggered);
                    } else {
                        suspend_game = true;
                    }
                    power_modal_triggered = false;
                }
            }
            // Los botones que no son atajos siguen el camino histórico:
            // llegan al core, ajustan volumen y alimentan la repetición.
            pad.apply_event(*button, *down);
            if *down && is_repeatable(*button) {
                repeat = Some(Repeat {
                    button: *button,
                    next: now + REPEAT_FIRST,
                    step: repeat_step_duration(*button),
                });
            } else if !*down
                && matches!(repeat, Some(Repeat { button: active, .. }) if active == *button)
            {
                repeat = None;
            }

            if *down && matches!(*button, Button::VolumeUp | Button::VolumeDown) {
                ui.status.volume = pad.volume();
                ui.settings_dirty = true;
                ui.osd.show(
                    OsdKind::Volume,
                    (ui.status.volume as u16 * 100 / MAX_VOLUME as u16) as u8,
                    now,
                );
            }

            if ui.menu && !combos.modifier_held() && *down {
                if ui.controls_mode && ui.capturing {
                    if !matches!(
                        button,
                        Button::Menu | Button::Power | Button::VolumeUp | Button::VolumeDown
                    ) {
                        // La fila en captura se resuelve por el row-model:
                        // en una fila normal se intercambia el logical
                        // (como siempre); en una fila Turbo la pulsación
                        // asigna el disparador sin tocar mapeos normales.
                        let kind = control_row_kinds(pad.caps(), &ui.system_tag)
                            .get(ui.controls_selected)
                            .copied();
                        if let Some(kind) = kind {
                            let mut controls = pad.controls().clone();
                            if apply_controls_capture(&mut controls, kind, *button) {
                                pad.set_controls(controls);
                                ui.options.dirty = true;
                                refresh_controls(&mut ui, &pad);
                                ui.set_message("Mapped", now);
                            }
                        }
                        ui.capturing = false;
                    } else if matches!(button, Button::Menu) {
                        ui.capturing = false;
                    }
                } else if ui.controls_mode {
                    if handle_controls_action(
                        *button,
                        &mut ui,
                        &mut pad,
                        now,
                        &sdcard_root,
                        &system_tag,
                    )? {
                        voluntary_quit = true;
                        break 'main;
                    }
                } else if ui.settings_mode {
                    if handle_settings_action(
                        *button,
                        &mut ui,
                        &mut pad,
                        now,
                        &options_ctx,
                        gpu,
                        &mut governor_applied,
                        &mut core,
                        &mut combos,
                        &sdcard_root,
                        system_path.as_deref(),
                        &mut ff,
                        &cheat_defaults,
                    )? {
                        voluntary_quit = true;
                        break 'main;
                    }
                } else if handle_menu_action(
                    *button,
                    &mut ui,
                    &mut core,
                    &store,
                    &mut pad,
                    now,
                    &sdcard_root,
                    &system_tag,
                    &options_ctx,
                    gpu,
                    &mut governor_applied,
                    &mut combos,
                    &mut ff,
                    &cheat_defaults,
                )? {
                    voluntary_quit = true;
                    break 'main;
                }
            }
        }

        // Inactividad en el menú/pausa: misma suspensión que el botón Power.
        if ui.menu
            && ui.power_modal.is_none()
            && now.saturating_duration_since(ui.last_input_at) >= ui.screen_timeout.duration()
        {
            suspend_game = true;
        }

        if suspend_game {
            // Pausa limpia: sin run_frame ni pump_audio, y PCM cerrado antes de
            // suspender. Guardado síncrono antes de dormir; el estado se conserva.
            // Motor a 0 antes de dormir: jamás sonando en suspensión.
            rumble_sync.force_off();
            save_before_suspend(&mut core, &store, &sdcard_root, &system_tag, &launch.rom);
            core.set_input(0, ButtonMask::default());
            pad.clear();
            combos.clear();
            repeat = None;
            core.stop_audio();
            // `gpu` prestado: no se cierra entre menú/juego.
            unsafe {
                libc::sync();
            }
            let auto_power_alarm = system::program_auto_power_off(launch.auto_power_off_mins);
            let mut resume_after_wake = true;
            match system::suspend(ui.status.brightness, auto_power_alarm) {
                Ok(system::SuspendOutcome::DeadlineReached) => {
                    // Despertar por wakealarm con el plazo vencido:
                    // `suspend` no restauró el display (guard desarmado);
                    // apagar directo con la pantalla aún apagada.
                    eprintln!(
                        "start-player: auto power off tras Sleep; apagando sin despertar display"
                    );
                    refresh_rtc_before_power(&mut ui);
                    match system::perform(
                        start_platform::system::PowerAction::PowerOff,
                        &sdcard_root,
                    ) {
                        Ok(()) => std::process::exit(0),
                        Err(error) => {
                            eprintln!(
                                "start-player: auto power off falló: {error}; restaurando display"
                            );
                            system::restore_after_suspend(ui.status.brightness);
                        }
                    }
                }
                Ok(system::SuspendOutcome::Awake) => {}
                Err(error) => {
                    eprintln!("start-player: suspend failed: {error}; resuming game");
                    ui.resume_tick = Some(now);
                    core.audio_sink().ring().clear();
                    if let Err(error) = core.start_audio() {
                        eprintln!("start-player: audio restart after failed suspend: {error}");
                    }
                    // `gpu` prestado: no se reabre.
                    resume_after_wake = false;
                }
            }
            if resume_after_wake {
                // Awake (o restore tras apagado fallido): descartar el
                // soltar de Power pendiente antes de leer entrada.
                if let Some(device) = input.as_mut() {
                    device.drain();
                }
                let wake_now = Instant::now();
                ui.suspended = false;
                ui.power_down_at_suspend = true;
                ui.resume_tick = Some(wake_now);
                ui.last_input_at = wake_now;
                power_held_since = None;
                power_modal_triggered = false;
                core.audio_sink().ring().clear();
                if let Err(error) = core.start_audio() {
                    eprintln!("start-player: audio restart after wake failed: {error}");
                }
                // `gpu` prestado: no se reabre.
                eprintln!("start-player: resumed from hardware sleep; Power release ignored");
                continue 'main;
            }
        }

        // Al llegar a 0 se ejecuta Power Off igual que si se pulsara A.
        if ui.power_modal == Some(0) && ui.power_countdown.is_some_and(|deadline| now >= deadline) {
            power_confirm = Some(0);
            ui.power_modal = None;
            ui.power_countdown = None;
        }

        if let Some(selected) = power_confirm.take() {
            // Guardado sincronizado antes de cortar la alimentación.
            match save_resume(&mut core, &store) {
                Ok(()) => {
                    write_auto_resume(&sdcard_root, &system_tag, &launch.rom);
                    unsafe {
                        libc::sync();
                    }
                    let action = if selected == 0 {
                        PowerAction::PowerOff
                    } else {
                        PowerAction::Reset
                    };
                    eprintln!(
                        "start-player: power screen: {} selected; saved resume.state and .sav",
                        action.as_str()
                    );
                    refresh_rtc_before_power(&mut ui);
                    match system::perform(action, &sdcard_root) {
                        Ok(()) => eprintln!(
                            "start-player: {} accepted; waiting for init",
                            action.as_str()
                        ),
                        Err(error) => {
                            eprintln!("start-player: {} failed: {error}", action.as_str())
                        }
                    }
                    break 'main;
                }
                Err(error) => {
                    eprintln!(
                        "start-player: power screen save failed, keeping the game alive: {error}"
                    );
                    ui.set_message("Save failed", now);
                }
            }
        }

        // Volumen mantenido: repite a su cadencia (300 ms + cada 90 ms)
        // tanto jugando como con el menú abierto, sin pasar por los
        // handlers de menú; en el tope la repetición se detiene.
        let volume_due = repeat.as_ref().and_then(|active| {
            (now >= active.next && matches!(active.button, Button::VolumeUp | Button::VolumeDown))
                .then_some(active.button)
        });
        if let Some(button) = volume_due {
            if volume_repeat_step(button, ui.status.volume).is_some() {
                if let Some(active) = repeat.as_mut() {
                    active.next = now + VOLUME_REPEAT_NEXT;
                }
                adjust_volume(button, &mut ui, &mut pad);
                ui.osd.show(
                    OsdKind::Volume,
                    (ui.status.volume as u16 * 100 / MAX_VOLUME as u16) as u8,
                    now,
                );
            } else {
                repeat = None;
            }
        }

        if let Some(active) = repeat.as_mut() {
            if now >= active.next {
                active.next = now + active.step;
                if !pad.is_suppressed(active.button)
                    && combos.modifier_held()
                    && combos.is_consumed(active.button)
                {
                    let action = combos.repeat_action(active.button);
                    let fake = match action {
                        ShortcutAction::BrightnessUp => Button::Up,
                        ShortcutAction::BrightnessDown => Button::Down,
                        ShortcutAction::TemperatureUp => Button::Right,
                        ShortcutAction::TemperatureDown => Button::Left,
                        _ => active.button,
                    };
                    apply_menu_combo(&mut ui, fake, now, &launch.userdata, gpu);
                } else if ui.menu && !ui.capturing {
                    let quit = if ui.controls_mode {
                        handle_controls_action(
                            active.button,
                            &mut ui,
                            &mut pad,
                            now,
                            &sdcard_root,
                            &system_tag,
                        )?
                    } else if ui.settings_mode {
                        handle_settings_action(
                            active.button,
                            &mut ui,
                            &mut pad,
                            now,
                            &options_ctx,
                            gpu,
                            &mut governor_applied,
                            &mut core,
                            &mut combos,
                            &sdcard_root,
                            system_path.as_deref(),
                            &mut ff,
                            &cheat_defaults,
                        )?
                    } else {
                        handle_menu_action(
                            active.button,
                            &mut ui,
                            &mut core,
                            &store,
                            &mut pad,
                            now,
                            &sdcard_root,
                            &system_tag,
                            &options_ctx,
                            gpu,
                            &mut governor_applied,
                            &mut combos,
                            &mut ff,
                            &cheat_defaults,
                        )?
                    };
                    if quit {
                        voluntary_quit = true;
                        break 'main;
                    }
                }
            }
        }

        if menu_toggle && ui.power_modal.is_none() {
            if !ui.menu {
                // ABRIR menú in-game: sin animación; apertura instantánea.
                // Capturar frame del juego antes de que el menú UI toma fbdev.
                let (pixels, fw, fh) = RetroCore::video(&core);
                let aspect = RetroCore::geometry(&core).aspect_ratio;
                crate::video::blit_frontend(
                    pixels,
                    fw,
                    fh,
                    aspect,
                    ui.frontend.screen_scaling,
                    &mut game_frame,
                );
                // Una sola copia del fondo limpio y una sola lectura de ajustes.
                ui.menu_backdrop = game_frame.pixels().to_vec();
                let prefs = UserSettings::load(&launch.userdata).unwrap_or_default();
                ui.menu_prefs = Some((prefs.battery_percentage, prefs.clock, prefs.screen_timeout));
                ui.screen_timeout = prefs.screen_timeout;
                ui.last_input_at = now;
                // Fase 1: sin autosave en apertura de menú; sólo suspensión síncrona.
                // `gpu` prestado: NO se cierra; el menú in-game dibuja sobre game_frame CPU.
                ui.menu = true;
                // El motor nunca suena con el menú abierto: 0 al instante.
                rumble_sync.force_off();
                ui.settings_mode = false;
                ui.options.leave();
                ui.controls_mode = false;
                ui.capturing = false;
                pad.clear();
                combos.clear();
                core.set_input(0, ButtonMask::default());
                // Renderizar una vez el menú in-game sobre game_frame (render_in_game + color_temp).
                let (battery_percentage, clock, _) = ui.menu_prefs.unwrap_or_default();
                let controls_view: Vec<(&str, &str)> =
                    ui.controls.iter().map(|(l, v)| (*l, v.as_str())).collect();
                let menu = InGameMenu {
                    title: &launch.game,
                    system: &system_tag,
                    selected: ui.selected,
                    slot: ui.slot,
                    preview: None,
                    slot_occupied: store.state_path(ui.slot).is_file(),
                    delete_armed: delete_confirm_active(ui.delete_armed, now),
                    dot_text: dot_text.as_ref(),
                    status: ui.status,
                    battery_percentage,
                    clock,
                    message: ui.message.as_deref(),
                    settings_mode: ui.settings_mode,
                    settings_selected: ui.settings_selected,
                    controls_mode: ui.controls_mode,
                    controls: &controls_view,
                    controls_selected: ui.controls_selected,
                    capturing: ui.capturing,
                    options: None,
                };
                restore_menu_backdrop(&ui, &mut game_frame, &core);
                render_in_game(&mut game_frame, text, &menu, &layout);
                game_frame.apply_color_grade(
                    ui.status.color_temperature,
                    ui.saturation,
                    ui.contrast,
                );
            } else {
                // CERRAR menú in-game: sin animación; cierre instantáneo.
                ui.menu = false;
                ui.settings_mode = false;
                ui.options.leave();
                ui.controls_mode = false;
                ui.capturing = false;
                // Captura tras procesar todas las samples de este poll y
                // antes del `retro_run` de juego de esta misma iteración:
                // lo mantenido hasta soltarlo no llega al core. Sin
                // `pad.clear()` aquí: olvidaría `held` y la supresión recién
                // capturada (sí se usa al abrir el menú, arriba).
                pad.swallow_held_on_resume();
                combos.clear();
                core.set_input(0, ButtonMask::default());
            }
        }

        ui.refresh(now);
        // Guardia térmica (solo Auto): fuera de Auto se resetea a
        // `Full` sin escribir (la aplicación de Performance/
        // Powersave ya reescribió `scaling_max_freq` en
        // `apply_frontend_live`); al volver a Auto parte del techo
        // completo y la próxima evaluación vencida capa si toca.
        // En Auto, solo cada ~2 s se leen las zonas sysfs; la
        // escritura del cap ocurre únicamente en transiciones.
        // Al salir de sesión no restaura nada aquí: el guard
        // `CpuGovernor` reaplica el idle del launcher al caer.
        {
            let active_mode = cpu_mode_for_speed(ui.frontend.cpu_speed);
            if !thermal_guard_applies_to(active_mode, &system_tag) {
                thermal_guard.reset();
            } else if thermal_check_due(now, next_thermal_check) {
                next_thermal_check = now + THERMAL_GUARD_INTERVAL;
                let temp = governor::read_soc_temp_millicelsius();
                if let Some(new_cap) = thermal_guard.update(temp) {
                    match governor::apply_thermal_cap(new_cap) {
                        Ok(_) => eprintln!(
                            "start-player: thermal cap {new_cap:?} applied (temp={temp:?} millicelsius)"
                        ),
                        Err(error) => {
                            eprintln!(
                                "start-player: cannot apply thermal cap {new_cap:?}: {error}"
                            );
                            // Reintento en la próxima evaluación: sin
                            // esto, el estado ya avanzado no volvería
                            // a escribir el mismo cap.
                            thermal_guard.reset();
                        }
                    }
                }
            }
            // Startup boost (solo Auto): una escritura sysfs por
            // transición (Apply al entrar con Auto, Restore al frame
            // 120), nunca por frame. Si el modo salió de Auto,
            // `apply_frontend_live` ya reescribió min/max en esta
            // misma iteración (vía `governor_applied`) y `poll`
            // cancela sin restore. Un fallo de escritura se loguea y
            // el paso queda consumido (sin reintentos por frame); el
            // Restore programado sigue siendo una única escritura
            // inocua a la mínima real del modo Auto.
            // Mismo índice 0-based que recibe el poll del boost,
            // capturado antes de incrementar para el diagnóstico de
            // arranque de esta iteración (ver más abajo, solo juego).
            current_frame_index = startup_boost_frame;
            match startup_boost.poll(startup_boost_frame, active_mode) {
                Some(BoostAction::Apply) => match governor::apply_startup_boost_floor() {
                    Ok(true) => eprintln!(
                        "start-player: startup boost aplicado (suelo mínimo temporal al máximo real)"
                    ),
                    Ok(false) => eprintln!(
                        "start-player: startup boost omitido (sin nodos cpufreq)"
                    ),
                    Err(error) => eprintln!(
                        "start-player: cannot apply startup boost floor: {error} (sin reintento)"
                    ),
                },
                Some(BoostAction::Restore) => match governor::restore_scaling_min_freq() {
                    Ok(true) => eprintln!(
                        "start-player: startup boost restaurado (suelo mínimo a la mínima real)"
                    ),
                    Ok(false) => eprintln!(
                        "start-player: startup boost restore omitido (sin nodos cpufreq)"
                    ),
                    Err(error) => eprintln!(
                        "start-player: cannot restore startup boost floor: {error} (sin reintento)"
                    ),
                },
                None => {}
            }
            startup_boost_frame = startup_boost_frame.saturating_add(1);
        }
        pad.tick_turbo(now);
        let pv = pad.volume();
        if pv != ui.status.volume {
            ui.status.volume = pv;
        }
        if pad.volume() != ui.status.volume {
            pad.set_volume(ui.status.volume);
        }

        if let Some(since) = power_held_since {
            if now.duration_since(since) >= POWER_HOLD {
                power_held_since = None;
                power_modal_triggered = true;
                if !ui.menu {
                    // Congelar el frame actual para dibujar el modal encima.
                    let (pixels, fw, fh) = RetroCore::video(&core);
                    let aspect = RetroCore::geometry(&core).aspect_ratio;
                    crate::video::blit_frontend(
                        pixels,
                        fw,
                        fh,
                        aspect,
                        ui.frontend.screen_scaling,
                        &mut game_frame,
                    );
                    ui.menu_backdrop = game_frame.pixels().to_vec();
                    // `gpu` prestado: no se cierra.
                }
                ui.power_modal = Some(0);
                ui.power_countdown = countdown_for(PowerChoice::PowerOff, now);
                pad.clear();
                combos.clear();
                repeat = None;
                core.set_input(0, ButtonMask::default());
                eprintln!("start-player: power held for 1.5s; opening power screen");
            }
        }

        if ui.power_modal.is_some() {
            let selected = ui.power_modal.unwrap_or(0);
            let seconds = (selected == 0)
                .then(|| countdown_seconds(ui.power_countdown, now))
                .filter(|seconds| *seconds > 0);
            restore_menu_backdrop(&ui, &mut game_frame, &core);
            render_power_screen(&mut game_frame, text, selected, seconds, &layout);
            game_frame.apply_color_grade(ui.status.color_temperature, ui.saturation, ui.contrast);
            if let Some(device) = presenter.as_mut() {
                device.present(&game_frame)?;
            }
            std::thread::sleep(Duration::from_millis(16));
        } else if ui.menu {
            restore_menu_backdrop(&ui, &mut game_frame, &core);
            let message = ui.message.as_deref();
            let controls_view: Vec<(&str, &str)> =
                ui.controls.iter().map(|(l, v)| (*l, v.as_str())).collect();
            // Decodificación fuera del render: sólo cambia al mover el cursor
            // entre Save/Load, al cambiar de slot o al guardar un estado.
            let preview_w = state_view_inner_width(&system_tag) as u32;
            let preview_h = start_core::STATE_VIEW_INNER_HEIGHT as u32;
            let slot_occupied = store.state_path(ui.slot).is_file();
            let want_preview = if matches!(ui.selected, 0 | 1)
                && !ui.settings_mode
                && !ui.controls_mode
                && slot_occupied
            {
                Some((store.thumb_path(ui.slot), preview_w, preview_h))
            } else {
                None
            };
            if ui.preview_key != want_preview {
                ui.preview = want_preview
                    .as_ref()
                    .and_then(|(path, w, h)| decode_scaled_png(path, *w, *h));
                ui.preview_key = want_preview;
            }
            let (battery_percentage, clock, _) = ui.menu_prefs.unwrap_or_default();
            let mut menu = InGameMenu {
                title: &launch.game,
                system: &system_tag,
                selected: ui.selected,
                slot: ui.slot,
                preview: ui.preview.as_ref(),
                slot_occupied,
                delete_armed: delete_confirm_active(ui.delete_armed, now),
                dot_text: dot_text.as_ref(),
                status: ui.status,
                battery_percentage,
                clock,
                message,
                settings_mode: ui.settings_mode,
                settings_selected: ui.settings_selected,
                controls_mode: ui.controls_mode,
                controls: &controls_view,
                controls_selected: ui.controls_selected,
                capturing: ui.capturing,
                options: None,
            };
            // Las filas del core se derivan del modelo normalizado; la vista
            // de render sigue siendo pura (sólo recibe slices prestados).
            let emulator_rows = if ui.settings_mode && ui.options.screen == OptionsScreen::Emulator
            {
                let rows = visible_rows(
                    core.core_options(),
                    core.core_categories(),
                    ui.options.category.as_deref(),
                );
                // Una re-declaración del core pudo reducir las filas:
                // re-acotar ANTES de pintar con esta selección.
                ui.options.clamp_selection(rows.len());
                rows
            } else {
                Vec::new()
            };
            let shortcut_values: Vec<String> = SHORTCUT_DISPLAY_ORDER
                .iter()
                .enumerate()
                .map(|(display, &index)| {
                    if ui.capturing
                        && ui.options.screen == OptionsScreen::Shortcuts
                        && display == ui.options.selected.min(SHORTCUT_ITEMS.len() - 1)
                    {
                        "Press button...".to_owned()
                    } else {
                        ui.shortcuts.label(index)
                    }
                })
                .collect();
            let frontend_values: Vec<String> = if ui.options.screen == OptionsScreen::Frontend {
                frontend_visible_items(&options_ctx.system)
                    .iter()
                    .map(|&i| {
                        frontend_value_label(
                            &ui,
                            crate::options::navigation::frontend_field_index(i),
                        )
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let (cheat_labels, cheat_values) = cheats_rows(&ui.cheats);
            let (shader_labels, shader_values) = shaders_rows(&ui);
            let param_rows = ui.shader_preset.parameter_rows();
            let shader_param_labels: Vec<String> = param_rows
                .iter()
                .map(|(label, _, _)| label.clone())
                .collect();
            let shader_param_values: Vec<String> = param_rows
                .iter()
                .map(|(_, value, _)| value.clone())
                .collect();
            let cheat_detail = match &ui.cheats.path {
                Some(path) => format!("Loaded: {}", path.display()),
                None => format!(
                    "Expected: {}",
                    CheatFile::expected_path(
                        &sdcard_root,
                        &options_ctx.system,
                        &options_ctx.game_stem,
                    )
                    .display()
                ),
            };
            let labels: Vec<&str> = match ui.options.screen {
                OptionsScreen::Cheats => cheat_labels.iter().map(String::as_str).collect(),
                OptionsScreen::Shaders => shader_labels.iter().map(String::as_str).collect(),
                OptionsScreen::ShaderParameters => {
                    shader_param_labels.iter().map(String::as_str).collect()
                }
                OptionsScreen::Frontend => frontend_visible_items(&options_ctx.system)
                    .iter()
                    .map(|&item| FRONTEND_ITEMS[item])
                    .collect(),
                OptionsScreen::Shortcuts => SHORTCUT_DISPLAY_ORDER
                    .iter()
                    .map(|&i| SHORTCUT_ITEMS[i])
                    .collect(),
                OptionsScreen::SaveChanges => SAVE_CHANGES_ITEMS.to_vec(),
                OptionsScreen::Emulator if emulator_rows.is_empty() => {
                    vec!["This core has no options."]
                }
                OptionsScreen::Emulator => {
                    emulator_rows.iter().map(|row| row.label.as_str()).collect()
                }
                _ => Vec::new(),
            };
            let values: Vec<&str> = match ui.options.screen {
                OptionsScreen::Cheats => cheat_values.iter().map(String::as_str).collect(),
                OptionsScreen::Shaders => shader_values.iter().map(String::as_str).collect(),
                OptionsScreen::ShaderParameters => {
                    shader_param_values.iter().map(String::as_str).collect()
                }
                OptionsScreen::Frontend => frontend_values.iter().map(String::as_str).collect(),
                OptionsScreen::Shortcuts => shortcut_values.iter().map(String::as_str).collect(),
                OptionsScreen::Emulator => emulator_rows
                    .iter()
                    .map(|row| {
                        if row.kind == OptionRowKind::Value {
                            row.value.as_str()
                        } else {
                            ""
                        }
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let kinds: Vec<start_ui::InGameOptionRowKind> = match ui.options.screen {
                OptionsScreen::Emulator if emulator_rows.is_empty() => {
                    vec![start_ui::InGameOptionRowKind::Text]
                }
                OptionsScreen::Emulator => emulator_rows
                    .iter()
                    .map(|row| match row.kind {
                        OptionRowKind::Value => start_ui::InGameOptionRowKind::Value,
                        OptionRowKind::Category => start_ui::InGameOptionRowKind::Category,
                    })
                    .collect(),
                OptionsScreen::Shaders if ui.shader_entries.is_empty() => {
                    vec![start_ui::InGameOptionRowKind::Text]
                }
                OptionsScreen::Shaders => (0..SHADER_ITEMS.len())
                    .map(|index| {
                        if index == SHADER_ITEMS.len() - 1 {
                            start_ui::InGameOptionRowKind::Category
                        } else {
                            start_ui::InGameOptionRowKind::Value
                        }
                    })
                    .collect(),
                OptionsScreen::Shortcuts => (0..SHORTCUT_ITEMS.len())
                    .map(|_| start_ui::InGameOptionRowKind::PlainValue)
                    .collect(),
                _ => Vec::new(),
            };
            // Pie descriptivo: en Emulator, la `info` de la fila
            // seleccionada (opción o categoría; vacía si no declara);
            // en Cheats, la ruta del `.cht`; nada en el resto.
            let emulator_detail: String = if ui.options.screen == OptionsScreen::Emulator {
                emulator_rows
                    .get(ui.options.selected)
                    .map(row_detail)
                    .unwrap_or("")
                    .to_owned()
            } else {
                String::new()
            };
            let detail = if ui.options.screen == OptionsScreen::Cheats {
                cheat_detail.as_str()
            } else if ui.options.screen == OptionsScreen::Emulator {
                emulator_detail.as_str()
            } else {
                ""
            };
            let confirmation = ui.options.confirmation_visible(now);
            // Título dinámico: dentro de Emulator manda la categoría
            // abierta (System/Video/Audio/…); fuera, la subpantalla.
            let screen_title: &str = if ui.options.screen == OptionsScreen::Emulator {
                ui.options
                    .category
                    .as_deref()
                    .and_then(|key| {
                        core.core_categories()
                            .iter()
                            .find(|cat| cat.key == key)
                            .map(|cat| cat.desc.as_str())
                    })
                    .unwrap_or_else(|| ui.options.screen.as_str())
            } else {
                ui.options.screen.as_str()
            };
            let options_view = if ui.settings_mode
                && matches!(
                    ui.options.screen,
                    OptionsScreen::Frontend
                        | OptionsScreen::Emulator
                        | OptionsScreen::Shaders
                        | OptionsScreen::ShaderParameters
                        | OptionsScreen::Shortcuts
                        | OptionsScreen::Cheats
                        | OptionsScreen::SaveChanges
                ) {
                Some(start_ui::InGameOptionsView {
                    screen: screen_title,
                    labels: &labels,
                    values: &values,
                    selected: ui.options.selected,
                    detail,
                    confirmation,
                    kinds: &kinds,
                    now,
                    marquee_started: ui.options.marquee_started,
                })
            } else {
                None
            };
            menu.options = options_view.as_ref();
            render_in_game(&mut game_frame, text, &menu, &layout);
            if let Some((kind, value)) = ui.osd.visible(now) {
                start_ui::draw_osd(&mut game_frame, &layout, kind, value);
            }
            game_frame.apply_color_grade(ui.status.color_temperature, ui.saturation, ui.contrast);
            // Menú in-game dibuja sobre game_frame CPU; `gpu` no se cierra.
            if let Some(g) = gpu.as_mut() {
                g.present_framebuffer(
                    game_frame.pixels(),
                    game_frame.width(),
                    game_frame.height(),
                    1.0,
                );
            } else if let Some(device) = presenter.as_mut() {
                // Fallback fbdev si `gpu.is_none()`.
                device.present(&game_frame)?;
            }
            std::thread::sleep(Duration::from_millis(16));
        } else {
            // H700 fbdev+Mali: eglSwapInterval(1) puede ser no-op/triple-buffer.
            // Pacer adaptativo (slot-style) gobierna cadencia; swap_took indica bloqueo real.
            // Cores sub-60 Hz: el ritmo lo marca el deadline acumulativo
            // al periodo nominal exacto, nunca el grid de 60 Hz del panel
            // (el present puede terminar en cualquier frontera; el
            // siguiente retro_run no sale hasta su deadline).
            let sub60 = nominal_period > Duration::from_secs_f64(1.0 / 55.0);
            if sub60 {
                let nap = emu_deadline.sleep_duration(Instant::now());
                if !nap.is_zero() {
                    std::thread::sleep(nap);
                }
            } else {
                pacer.wait();
            }
            let t0 = Instant::now();
            let axes = pad.analog_axes();
            core.set_analog(0, 0, axes[0][0], axes[0][1]);
            core.set_analog(0, 1, axes[1][0], axes[1][1]);
            // FF ejecuta varios retro_run por ciclo del Pacer, pero la imagen
            // se present una sola vez. No se toca `Pacer` ni `audio.rs`.
            let runs = ff.frames();
            for _ in 0..runs {
                core.set_input(0, pad.mask());
                run_frame_with_cheats(&mut core, &ui.cheats.cheats, pad.mask());
            }
            // Rewind: captura `core.serialize()` periódica si activado.
            rewind.enabled = ui.frontend.rewind == 1 && !ui.menu;
            if rewind.toggle && rewind.enabled && rewind.rewind_one(&mut core) {
                core.audio_sink().ring().clear();
            }
            rewind.capture(&mut core);
            let t1 = Instant::now();
            // Debug HUD: frametime + FPS reales (no toca Pacer).
            let prev = std::mem::replace(&mut last_frame, t1);
            let dt_ns = t1.duration_since(prev).as_nanos().max(1) as f64;
            frametime_ms = dt_ns / 1.0e6;
            fps = 1.0e9 / dt_ns;
            // Re-sincronización en vivo: si el core actualizó su fps
            // (autodetección de región tras el arranque, SET_SYSTEM_AV_INFO),
            // el nominal sigue al core y el Pacer se re-acota a él.
            let av_now = core.av_info();
            if av_now.fps.is_finite() && av_now.fps > 1.0 {
                // El objetivo se recalcula con el Core Sync vigente: así
                // un cambio en el menú (Auto/Screen/Native) también se
                // aplica en vivo por esta misma vía de re-sincronización.
                let new_core_nominal = Duration::from_secs_f64(1.0 / av_now.fps);
                let new_target = Duration::from_micros(
                    crate::pacer::target_period_us(av_now.fps, ui.frontend.core_sync, &system_tag)
                        .round()
                        .max(1.0) as u64,
                );
                if (new_target.as_secs_f64() / nominal_period.as_secs_f64() - 1.0).abs() > 0.005
                    || (new_core_nominal.as_secs_f64() / nominal_secs - 1.0).abs() > 0.005
                {
                    nominal_period = new_target;
                    nominal_secs = new_core_nominal.as_secs_f64().max(0.001);
                    pacer.set_nominal_period(new_target);
                    swap_interval = crate::gpu::swap_interval_for_fps(
                        av_now.fps,
                        ui.frontend.core_sync,
                        &system_tag,
                    );
                    if let Some(g) = gpu.as_mut() {
                        g.set_swap_interval(swap_interval);
                    }
                    pacer.set_sleep_margin(if swap_interval == 0 {
                        Duration::ZERO
                    } else {
                        Duration::from_micros(1500)
                    });
                    emu_deadline.set_period(new_target);
                    eprintln!(
                        "start-player: timing resync fps={:.4} nominal={:.3}ms",
                        av_now.fps,
                        nominal_secs * 1000.0
                    );
                }
            }
            let dt_scale = (pacer.period().as_secs_f64() / nominal_secs).clamp(0.98, 1.02);
            if sub60 {
                // El deadline avanza por los runs de esta iteración con
                // el factor DRC ya acotado a ±0,5 % dentro de advance().
                emu_deadline.advance(Instant::now(), runs, dt_scale);
            }
            if !ff.active() || ff.audio {
                core.pump_audio(pad.volume(), dt_scale);
            } else {
                // Se descartan las muestras generadas por los `retro_run`
                // extra sin tocar `audio.rs`: FF sin audio es el default.
                let _ = core.take_audio();
            }
            // Diagnóstico único de arranque (solo rama de juego, una
            // vez por sesión en los frames 32 y 120 del contador del
            // boost): `due` evita leer estadísticas en el resto de
            // frames, y `scaling_cur_freq` solo se lee al emitir
            // (dos lecturas por sesión). Los deltas son del anillo
            // desde la línea base tras `start_audio` (frame 32) y
            // desde esa línea (frame 120), con saturación ante reset
            // de contadores (ver `StartupDiag`).
            if startup_diag.due(current_frame_index) {
                let (queued, underruns, overruns) = core.audio_ring_stats();
                if let Some((under_delta, over_delta)) =
                    startup_diag.poll(current_frame_index, underruns, overruns)
                {
                    eprintln!(
                        "start-player: startup_diag frame={} period_us={} dt_scale={:.5} queued={} under_delta={} over_delta={} cur_freq={}",
                        current_frame_index,
                        pacer.period().as_micros(),
                        dt_scale,
                        queued,
                        under_delta,
                        over_delta,
                        read_cur_freq_khz(),
                    );
                }
            }
            let t2 = Instant::now();
            let (pixels, fw, fh) = RetroCore::video(&core);
            let aspect = RetroCore::geometry(&core).aspect_ratio;
            let t3 = Instant::now();
            let swap_start = Instant::now();
            // Persistir UNA vez al expirar el OSD (no por tecla), pero
            // solo ENCOLANDO: el fsync en la SD en este frame causaba el
            // micro-corte de audio al desaparecer la píldora.
            if ui.settings_dirty && ui.osd.visible(now).is_none() {
                queue_settings_persist(&mut ui, &launch.userdata);
            }
            // Captura terminada (hilo escritor): píldora inferior con
            // el resultado; fade final y expiración a las ~1,8 s.
            {
                let texts = start_ui::i18n::screenshot_texts(start_ui::i18n::UiLang::current());
                let mut pill_msg: Option<String> = None;
                if let Some(rx) = ui.screenshot_job.as_ref() {
                    match rx.try_recv() {
                        Ok(Ok(_path)) => {
                            ui.screenshot_job = None;
                            pill_msg = Some(texts.saved.to_string());
                        }
                        Ok(Err(error)) => {
                            ui.screenshot_job = None;
                            eprintln!("start-player: screenshot failed: {error}");
                            pill_msg = Some(texts.failed.to_string());
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {}
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            ui.screenshot_job = None;
                        }
                    }
                }
                if let Some(msg) = pill_msg {
                    show_screenshot_pill(&mut ui, text, &layout, msg, now);
                }
                let mut pill_expired = false;
                if let Some(pill) = ui.screenshot_pill.as_mut() {
                    if now >= pill.until {
                        pill_expired = true;
                    } else {
                        let scale = screenshot_pill_alpha_scale(pill.until.duration_since(now));
                        if scale != pill.last_alpha {
                            let mut scaled = pill.base_rgba.clone();
                            scale_rgba_alpha(&mut scaled, scale);
                            pill.last_alpha = scale;
                            let id = (pill.id_base << 8) | u64::from(scale);
                            if let Some(g) = gpu.as_mut() {
                                g.set_screenshot_pill(Some((
                                    &scaled, pill.w, pill.h, pill.x, pill.y, id,
                                )));
                            }
                        }
                    }
                }
                if pill_expired {
                    ui.screenshot_pill = None;
                    if let Some(g) = gpu.as_mut() {
                        g.set_screenshot_pill(None);
                    }
                }
            }
            let osd = ui.osd.visible(now);
            // Al expirar el OSD solo se cancela la petición en vuelo: la
            // píldora cacheada se conserva para la siguiente pulsación
            // (mismo kind dibuja instantáneo; otro kind cae al fallback
            // síncrono de primer frame más abajo, nunca a un hueco).
            if osd.is_none() {
                osd_requested_key = None;
            }
            // Frameskip adaptativo: core (arriba) y audio (pump_audio
            // arriba) ya han corrido en este ciclo pase lo que pase;
            // como mucho se omite esta presentación. Con FF activo no
            // se salta nunca (ver `FrameSkipState::decide`).
            let skip_present = frame_skip.decide(frame_skip_prev_missed, ff.active());
            if !skip_present {
                if let Some(g) = gpu.as_mut() {
                    g.set_color_temperature(ui.status.color_temperature);
                    g.set_saturation_contrast(ui.saturation, ui.contrast);
                    if let Some((kind, value)) = osd {
                        // Misma ruta GPU con y sin OSD (sin escalado por CPU):
                        // la píldora estática cacheada se compone en GPU sobre
                        // el pipeline habitual; coste cero por frame visible.
                        // Construir el overlay (doble pase recortado a la
                        // píldora) es trabajo de un hilo de fondo: este hilo
                        // solo lanza/recoge por canal y, mientras el job
                        // está en vuelo, sigue dibujando la píldora anterior
                        // del mismo kind (sin parpadeo entre pasos).
                        let key = (kind, value);
                        let ready = matches!(&osd_overlay_cache, Some((k, _)) if *k == key);
                        if !ready && osd_requested_key != Some(key) {
                            if let Some((job_tx, _res_rx)) = &osd_worker {
                                if job_tx.send((key, layout)).is_ok() {
                                    osd_requested_key = Some(key);
                                }
                            }
                        }
                        if let Some((_job_tx, res_rx)) = &osd_worker {
                            if let Ok((ready_key, overlay)) = res_rx.try_recv() {
                                osd_overlay_cache = overlay.map(|ov| (ready_key, ov));
                                if osd_requested_key == Some(ready_key) {
                                    osd_requested_key = None;
                                }
                            }
                        }
                        // Cero frames vacíos: miss total (sin caché útil ni
                        // siquiera retenida) → construir síncrono este
                        // primer frame (recortado a píldora+margen); los
                        // pasos siguientes ya tienen píldora que retener.
                        if osd_overlay_for_draw(
                            &osd_overlay_cache,
                            osd_requested_key == Some(key),
                            key,
                        )
                        .is_none()
                        {
                            osd_overlay_cache = crate::session::osd_overlay(kind, value, &layout)
                                .map(|ov| (key, ov));
                            osd_requested_key = None;
                        }
                        let overlay = osd_overlay_for_draw(
                            &osd_overlay_cache,
                            osd_requested_key == Some(key),
                            key,
                        )
                        .map(|ov| ov.as_overlay());
                        g.present_with_active_shader_and_osd(
                            pixels,
                            fw,
                            fh,
                            aspect,
                            overlay.as_ref(),
                        );
                    } else if ui.frontend.debug_hud == 1 {
                        // Debug HUD conectado (no se borra): FPS + frametime, sin OSD.
                        crate::video::blit_frontend(
                            pixels,
                            fw,
                            fh,
                            aspect,
                            ui.frontend.screen_scaling,
                            &mut game_frame,
                        );
                        render_debug_hud(&mut game_frame, text, fps, frametime_ms);
                        // Frame ya escalado por `blit_frontend`: presentación directa
                        // a panel completo, sin re-aplicar el `Screen Scaling`.
                        g.present_scaled_bright(
                            game_frame.pixels(),
                            game_frame.width(),
                            game_frame.height(),
                            0.0,
                            0.0,
                            game_frame.width() as f32,
                            game_frame.height() as f32,
                            1.0,
                        );
                    } else {
                        g.present_with_active_shader(pixels, fw, fh, aspect, 1.0);
                    }
                } else {
                    crate::video::blit_frontend(
                        pixels,
                        fw,
                        fh,
                        aspect,
                        ui.frontend.screen_scaling,
                        &mut game_frame,
                    );
                    if let Some((kind, value)) = osd {
                        start_ui::draw_osd(&mut game_frame, &layout, kind, value);
                    }
                    game_frame.apply_color_grade(
                        ui.status.color_temperature,
                        ui.saturation,
                        ui.contrast,
                    );
                    if let Some(device) = presenter.as_mut() {
                        device.present(&game_frame)?;
                    }
                }
            }
            let t4 = Instant::now();
            let swap_took = t4.saturating_duration_since(swap_start);
            let frame_dt = t4.saturating_duration_since(last_present);
            last_present = t4;
            // Work de pacing por régimen:
            // - NTSC (interval 1, bloqueante): ciclo completo (`t4-t0`,
            //   con el bloqueo del swap incluido). El delay se satura
            //   a ~0 y el margen de 1,5 ms hace aterrizar el present
            //   antes de la frontera de vsync (16,67 ms exactos).
            //   Excluir el present dejaba la llamada sobre la frontera:
            //   cualquier pico la empujaba al siguiente vsync (dt
            //   ~18,4 ms, underruns) — regresión ya medida en Top Gear 2.
            // - PAL (interval 0): la cadencia la manda el emu_deadline
            //   acumulativo; este `work` solo alimenta el aprendizaje
            //   del periodo (dt_scale), y con interval 0 el ciclo
            //   completo es trabajo puro (upload+draw sin espera).
            let work = t4.saturating_duration_since(t0);
            // El aviso de frame perdido alimenta el frameskip del
            // siguiente ciclo. Con la presentación saltada,
            // `swap_took` es el tiempo sin present (no bloqueante) y
            // el Pacer sigue registrando el ciclo igual que siempre.
            frame_skip_prev_missed =
                pacer.swapped(work, swap_took > Duration::from_millis(1) && !sub60);
            static mut N: u32 = 0;
            static mut RUN_US: u64 = 0;
            static mut AUD_US: u64 = 0;
            static mut VID_US: u64 = 0;
            static mut PRE_US: u64 = 0;
            static mut FRAME_DT_US: u64 = 0;
            static mut OVER_LAST: u64 = 0;
            static mut UNDER_LAST: u64 = 0;
            static mut XRUN_LAST: u64 = 0;
            unsafe {
                N += 1;
                RUN_US += (t1 - t0).as_micros() as u64;
                AUD_US += (t2 - t1).as_micros() as u64;
                VID_US += (t3 - t2).as_micros() as u64;
                PRE_US += swap_took.as_micros() as u64;
                FRAME_DT_US += frame_dt.as_micros() as u64;
                if N == 300 {
                    let ring = core.audio_sink().ring();
                    let over = ring.overruns();
                    let under = ring.underruns();
                    let xruns = ring.xruns();
                    eprintln!(
                        "start-player: perf run={}us audio={}us video={}us present={}us total={}us dt={}us period={:.3}ms scale={:.5} over={}(+{}) under={}(+{}) xruns={} (+{}){}",
                        RUN_US / 300,
                        AUD_US / 300,
                        VID_US / 300,
                        PRE_US / 300,
                        (RUN_US + AUD_US + VID_US + PRE_US) / 300,
                        FRAME_DT_US / 300,
                        pacer.period().as_secs_f64() * 1000.0,
                        dt_scale,
                        over,
                        over.saturating_sub(OVER_LAST),
                        under,
                        under.saturating_sub(UNDER_LAST),
                        xruns,
                        xruns.saturating_sub(XRUN_LAST),
                        // Contexto térmico: dos lecturas sysfs por línea
                        // (cada 300 frames, ~5 s), nunca por frame.
                        freq_temp_fields(
                            read_cur_freq_khz(),
                            governor::read_soc_temp_millicelsius()
                        )
                    );
                    OVER_LAST = over;
                    UNDER_LAST = under;
                    XRUN_LAST = xruns;
                    N = 0;
                    RUN_US = 0;
                    AUD_US = 0;
                    VID_US = 0;
                    PRE_US = 0;
                    FRAME_DT_US = 0;
                }
            }
        }
    }

    // === Salida: Fase A (juego a negro) -> guardado único -> Fase B (UI) ===
    // El guardado entre fases ocurre con la pantalla ya en negro (sin
    // imagen congelada) y, al terminar la Fase B, la UI responde en 0 ms.
    // El atajo M+Y ya no guarda en el bucle: solo marca la salida, la
    // Fase A se presenta al instante y este bloque ejecuta el ÚNICO
    // guardado (antes: serialize+escritura síncronos antes de cualquier
    // feedback visual, y doble escritura de ~4,6 MB en PS1 si el atajo
    // había guardado). Marcas `exit+<ms>` desde el acorde para medir
    // qué subpaso tarda en dispositivo.
    let exit_origin = exit_chord_at.unwrap_or_else(Instant::now);
    // Sin píldoras en la transición (atajo M+Y y cualquier otra salida):
    // se apagan antes de la Fase A para que ningún frame del fundido las
    // arrastre ni parpadeen contra el primer frame del launcher.
    clear_osds_for_exit(&mut ui, exit_origin);
    if let Some(g) = gpu.as_mut() {
        g.set_screenshot_pill(None);
    }
    log_exit_mark(exit_origin, "salida del bucle principal");
    // Captura síncrona en RAM con el core vivo (serialize ~10 ms) y
    // cierre de audio solapado con los fundidos: la escritura a disco
    // (`sync_data` en FAT32, medida en 0,3–1,8 s) va al worker de abajo
    // y ya no bloquea la vuelta al launcher.
    let composed_thumb = compose_thumbnail_frame(&core, &ui);
    let captured = crate::emu::capture_resume(&mut core, Some(exit_origin), composed_thumb);
    core.stop_audio();
    log_exit_mark(exit_origin, "estado capturado y audio cerrado");
    if let Some(g) = gpu.as_mut() {
        // Fase A (juego o menú in-game recogiéndose hacia el centro 1.00 -> 0.92, 6 frames `cubic_out`).
        if ui.menu {
            // Menú in-game activo: zoom-in + fade sobre el backdrop limpio
            // del juego (sin menú ni píldoras OSD quemadas en `game_frame`).
            let fade_source: &[u32] = if ui.menu_backdrop.is_empty() {
                game_frame.pixels()
            } else {
                &ui.menu_backdrop
            };
            for step in 1..=GAME_FADE_STEPS {
                let t = crate::transition::cubic_out(step as f32 / GAME_FADE_STEPS as f32);
                let scale = 1.0 - 0.08 * t;
                let brightness = 1.0 - t;
                g.present_framebuffer_zoom(
                    fade_source,
                    game_frame.width(),
                    game_frame.height(),
                    scale,
                    brightness,
                );
            }
        } else if !ui.menu {
            // Sin menú: capturar último frame del core y recogerlo hacia el centro.
            let (last_px, lfw, lfh) = RetroCore::video(&core);
            let laspect = RetroCore::geometry(&core).aspect_ratio;
            if !last_px.is_empty() {
                for step in 1..=GAME_FADE_STEPS {
                    let t = crate::transition::cubic_out(step as f32 / GAME_FADE_STEPS as f32);
                    let scale = 1.0 - 0.08 * t;
                    let brightness = 1.0 - t;
                    g.present_with_active_shader_zoom(
                        last_px, lfw, lfh, laspect, scale, brightness,
                    );
                }
            }
        }
    }

    log_exit_mark(exit_origin, "fundido completado (Fase A)");
    // Guardado único entre fases, tras el fundido: `.sav` +
    // `resume.state` + miniatura con `sync_data` por archivo y el
    // sync_dir DIFERIDO al final único de abajo (antes de los
    // marcadores y de la Fase B). Si el acorde M+Y hubiera guardado
    // ya con éxito (`resume_already_saved`), aquí no se repetiría.
    // Guardado en disco en segundo plano: el worker escribe `.sav`,
    // `.state` y miniatura, actualiza marcadores y sincroniza directorios
    // (todo ello con marcas `exit+` al terminar, en segundo plano). El
    // launcher vuelve YA; `flush_pending_saves` une el worker antes de la
    // próxima sesión y antes de apagar/salir el launcher.
    if exit_needs_final_save(resume_already_saved) {
        // Auto-guardado de opciones del core: si cambiaron en sesión y no
        // se guardaron a mano, el worker las persiste en su origen
        // cargado tras el rename del estado (sin espera en la salida).
        let options_save = ui.options.dirty.then(|| PendingOptionsSave {
            config: OptionsConfig {
                frontend: ui.frontend,
                core: core.core_option_map(),
                shaders: ui
                    .shader_preset
                    .capture_state(&ui.shaders.file, &ui.shaders),
                cheats: CheatState::from_file(&ui.cheats),
                controls: pad.controls().clone(),
                shortcuts: ui.shortcuts.clone(),
                save_changes: crate::options::SaveChangesState {
                    last_action: if matches!(ui.options.loaded_from, ConfigSource::Game) {
                        "Save for game".to_owned()
                    } else {
                        "Save for console".to_owned()
                    },
                },
            },
            userdata: launch.userdata.clone(),
            system: system_tag.clone(),
            core_tag: core_tag.clone(),
            game_stem: stem.clone(),
            to_game: matches!(ui.options.loaded_from, ConfigSource::Game),
        });
        spawn_resume_save_worker(
            captured,
            store,
            voluntary_quit,
            sdcard_root.clone(),
            system_tag.clone(),
            launch.rom.clone(),
            options_save,
            exit_origin,
        );
        log_exit_mark(exit_origin, "guardado delegado en segundo plano");
    } else {
        eprintln!("start-player: resume already saved by Save & Quit; skipping second save");
    }

    if let Some(g) = gpu.as_mut() {
        // Fase B (`to_ui` asentándose desde 1.06 -> 1.00, 6 frames `cubic_out`; último frame 1.0).
        if let Some(to_ui) = ui_frame.as_ref() {
            for step in 1..=UI_RETURN_STEPS {
                let t = crate::transition::cubic_out(step as f32 / UI_RETURN_STEPS as f32);
                let scale = 1.06 - 0.06 * t;
                let brightness = t;
                g.present_framebuffer_zoom(
                    to_ui.pixels(),
                    to_ui.width(),
                    to_ui.height(),
                    scale,
                    brightness,
                );
            }
            // Dejar un último frame en 1.0.
            g.present_framebuffer(to_ui.pixels(), to_ui.width(), to_ui.height(), 1.0);
        }
    }
    if let Some(device) = presenter.as_mut() {
        device.resync();
        if let Some(to_ui) = ui_frame.as_ref() {
            let _ = device.present(to_ui);
        }
    }

    // Devolver control a UI con frame limpio.
    if let Some(to_ui) = ui_frame.as_ref() {
        if let Some(device) = presenter.as_mut() {
            let _ = device.present(to_ui);
        }
    }
    // Persistir SIEMPRE los ajustes sucios (brillo/volumen/temperatura) al salir
    // de la sesión, aunque el OSD no haya expirado.
    // Al salir, el LED vuelve encendido para la interfaz de Start-UI.
    ui.restore_work_led();
    queue_settings_persist(&mut ui, &launch.userdata);
    flush_settings_persist(&mut ui);
    // El audio ya se cerró tras la captura en RAM (solapado con los
    // fundidos); el guardado en disco sigue en el worker.
    log_exit_mark(exit_origin, "sesión cerrada");
    Ok(())
}

/// Contexto inmutable para las acciones de `Options` dentro del bucle.
struct OptionsContext {
    userdata: PathBuf,
    system: String,
    core_tag: String,
    game_stem: String,
}

/// Escribe la captura PNG en `<sdcard>/Screenshots/<stem>_<stamp>.png`
/// (lo ejecuta el hilo escritor lanzado por el atajo Screenshot; el
/// bucle de juego no se congela). Codificador propio en `persist.rs`.
fn write_screenshot_png(
    pixels: &[u32],
    width: u32,
    height: u32,
    sdcard: &Path,
    stem: &str,
    stamp: &str,
) -> std::io::Result<PathBuf> {
    let mut rgb = Vec::with_capacity(pixels.len() * 3);
    for pixel in pixels {
        rgb.push((*pixel >> 16) as u8);
        rgb.push((*pixel >> 8) as u8);
        rgb.push(*pixel as u8);
    }
    let png = png_rgb(width, height, &rgb);
    let dir = sdcard.join("Screenshots");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}_{stamp}.png", crate::persist::safe_name(stem)));
    crate::persist::atomic_write(&path, &png)?;
    Ok(path)
}

/// Sello `YYYYMMDD_HHMMSS` en hora local para el nombre de la captura.
fn screenshot_stamp(epoch_utc: i64, tz_offset_min: i16) -> String {
    let (y, mo, d, h, mi, sec) = civil_from_epoch(epoch_utc + i64::from(tz_offset_min) * 60);
    format!("{y:04}{mo:02}{d:02}_{h:02}{mi:02}{sec:02}")
}

/// Segundos desde epoch → fecha civil UTC (inverso de days-from-civil).
fn civil_from_epoch(epoch_secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = epoch_secs.div_euclid(86_400);
    let secs = epoch_secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (
        year,
        m,
        d,
        (secs / 3600) as u32,
        ((secs % 3600) / 60) as u32,
        (secs % 60) as u32,
    )
}

/// Vida de la píldora de captura y ventana de fundido final.
const SCREENSHOT_PILL_TTL: Duration = Duration::from_millis(1800);
const SCREENSHOT_PILL_FADE: Duration = Duration::from_millis(500);

/// Alfa de la píldora según el tiempo restante (255 hasta el fundido,
/// rampa lineal cuantizada en pasos de 16 para no re-subir por frame).
fn screenshot_pill_alpha_scale(remaining: Duration) -> u8 {
    if remaining > SCREENSHOT_PILL_FADE {
        return 255;
    }
    let raw = (remaining.as_millis() as u32 * 255 / SCREENSHOT_PILL_FADE.as_millis() as u32) as u8;
    raw & 0xF0
}

/// Escala el canal alfa de un buffer BGRA in-place.
fn scale_rgba_alpha(rgba: &mut [u8], scale: u8) {
    if scale == 255 {
        return;
    }
    for px in rgba.chunks_exact_mut(4) {
        px[3] = (u32::from(px[3]) * u32::from(scale) / 255) as u8;
    }
}

/// Estado visible de la píldora inferior de captura.
struct ScreenshotPillState {
    until: Instant,
    base_rgba: Vec<u8>,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    last_alpha: u8,
    id_base: u64,
}

/// Ejecuta un atajo `M + botón`. Devuelve `true` cuando hay que salir del juego
/// guardando el estado, como hacía históricamente `M + Y`.
#[allow(clippy::too_many_arguments)]
fn apply_shortcut(
    action: ShortcutAction,
    pressed: bool,
    button: Button,
    ui: &mut Ui,
    pad: &mut Pad,
    core: &mut LibretroCore,
    store: &Store,
    gpu: &mut Option<crate::gpu::Gpu>,
    governor_applied: &mut Option<CpuMode>,
    userdata: &Path,
    sdcard: &Path,
    system: &str,
    ff: &mut FfState,
    rewind: &mut RewindState,
    resume_already_saved: &mut bool,
    now: Instant,
) -> PlayerResult<bool> {
    if !pressed && action != ShortcutAction::HoldFf && action != ShortcutAction::Rewind {
        return Ok(false);
    }
    match action {
        ShortcutAction::BrightnessUp | ShortcutAction::BrightnessDown => {
            let direction = if action == ShortcutAction::BrightnessUp {
                Button::Up
            } else {
                Button::Down
            };
            apply_menu_combo(ui, direction, now, userdata, gpu);
        }
        ShortcutAction::TemperatureUp | ShortcutAction::TemperatureDown => {
            let direction = if action == ShortcutAction::TemperatureUp {
                Button::Right
            } else {
                Button::Left
            };
            apply_menu_combo(ui, direction, now, userdata, gpu);
        }
        ShortcutAction::SaveState => match crate::emu::save_slot_with_thumbnail(
            core,
            store,
            ui.slot.max(1),
            compose_thumbnail_frame(core, ui),
        ) {
            Ok(()) => {
                ui.invalidate_preview();
                ui.set_message(format!("Saved slot {}", ui.slot), now);
            }
            Err(error) => ui.set_message(format!("Save failed: {error}"), now),
        },
        ShortcutAction::LoadState => {
            if load_slot(core, store, ui.slot.max(1)) {
                ui.invalidate_preview();
                ui.set_message(format!("Loaded slot {}", ui.slot), now);
            } else {
                ui.set_message("No state", now);
            }
        }
        ShortcutAction::ResetGame => {
            // El siguiente ciclo del Pacer ejecuta y presenta el frame reseteado.
            RetroCore::reset(core);
            ui.invalidate_preview();
            ui.set_message("Reset", now);
        }
        ShortcutAction::SaveAndQuit => {
            // SIN guardar aquí: el acorde solo marca la salida. El
            // bucle se rompe al instante, la Fase A (fundido a negro)
            // se presenta primero y el bloque de salida ejecuta el
            // ÚNICO guardado (antes: `save_resume` síncrono en el hilo
            // principal antes de cualquier feedback visual). La
            // bandera queda a false: `exit_needs_final_save` deja
            // correr ese guardado diferido; solo estaría a true si ya
            // hubiera tenido éxito, y aun así no se repetiría.
            *resume_already_saved = false;
            let _ = (core, store, sdcard, system);
            return Ok(true);
        }
        ShortcutAction::CycleScaling | ShortcutAction::CycleEffect => {
            let index = if action == ShortcutAction::CycleScaling {
                0
            } else {
                2
            };
            let next = (ui.frontend.raw(index) + 1) % FRONTEND_LABELS[index].len();
            ui.frontend.set(index, next);
            ui.options.dirty = true;
            apply_frontend_live(&ui.frontend, gpu, system, governor_applied);
            ui.set_message(FRONTEND_LABELS[index][next], now);
        }
        ShortcutAction::ToggleFf => {
            if pressed {
                ff.enabled = !ff.enabled;
                ff.hold = false;
                ff.audio = ui.shortcuts.ff_audio;
                ui.set_message(if ff.enabled { "FF on" } else { "FF off" }, now);
            }
        }
        ShortcutAction::HoldFf => {
            ff.hold = pressed;
            ff.audio = ui.shortcuts.ff_audio;
            if pressed {
                ui.set_message("FF hold", now);
            }
        }
        ShortcutAction::Screenshot => {
            if pressed {
                // Copia del frame y escritura en un hilo: el bucle de
                // juego/audio no se congela; la píldora inferior se
                // muestra al completar (éxito o error reales).
                let (pixels, fw, fh) = RetroCore::video(core);
                let owned = pixels.to_vec();
                let stem = store.stem().to_string();
                let epoch = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let stamp = screenshot_stamp(epoch, ui.status.tz_offset);
                let sd = sdcard.to_path_buf();
                let (tx, rx) = std::sync::mpsc::channel();
                ui.screenshot_job = Some(rx);
                std::thread::spawn(move || {
                    let _ = tx.send(write_screenshot_png(&owned, fw, fh, &sd, &stem, &stamp));
                });
            }
        }
        ShortcutAction::Rewind => {
            if pressed && rewind.enabled && rewind.rewind_one(core) {
                core.audio_sink().ring().clear();
                ui.set_message("Rewind", now);
            }
        }
        ShortcutAction::ToggleRewind => {
            if pressed && rewind.enabled {
                rewind.toggle = !rewind.toggle;
                if rewind.toggle && rewind.rewind_one(core) {
                    core.audio_sink().ring().clear();
                }
                ui.set_message(
                    if rewind.toggle {
                        "Rewind on"
                    } else {
                        "Rewind off"
                    },
                    now,
                );
            }
        }
        ShortcutAction::None => {
            let _ = (button, pad);
        }
    }
    Ok(false)
}

/// Aplica en tiempo real las opciones seguras de `Frontend`.
/// El camino por defecto es el histórico: `Aspect` + `Sharp`, sin tocar
/// `Pacer`, `audio.rs` ni el bucle de `retro_run`.
fn apply_frontend_live(
    values: &FrontendValues,
    gpu: &mut Option<crate::gpu::Gpu>,
    tag: &str,
    governor_applied: &mut Option<CpuMode>,
) {
    if let Some(g) = gpu.as_mut() {
        g.set_frontend_options(
            values.screen_sharpness == 1,
            values.screen_scaling,
            values.effective_effect(tag),
        );
    }
    // El bypass es exclusivo de la escritura del gobernador: GPU y el
    // resto de ajustes se aplican siempre. Si el modo ya estaba
    // aplicado (siembra de arranque o cambio previo), no se reescribe;
    // al cambiar el CPU speed en el menú el modo difiere, se aplica y
    // `governor_applied` queda actualizado en este mismo camino. Si la
    // escritura falla, el modo previo se conserva para reintentar.
    let mode = cpu_mode_for_speed(values.cpu_speed);
    if governor_reapply_needed(*governor_applied, mode) {
        match governor::apply(mode) {
            Ok(()) => *governor_applied = Some(mode),
            Err(error) => {
                eprintln!("start-player: cannot apply frontend CPU speed {mode:?}: {error}");
            }
        }
    }
}

/// Etiqueta visible de un campo Frontend. El campo Overlay (7) es
/// dinámico: `None`/nombre del fichero elegido en
/// `<rom_dir>/Overlays/` (índice >=2; si ya no existe, `None`).
fn frontend_value_label(ui: &Ui, field_index: usize) -> String {
    if field_index == 7 {
        return match ui.frontend.overlay {
            0 | 1 => "None".to_string(),
            n => ui
                .overlay_entries
                .get((n - 2) as usize)
                .map(|path| crate::options::overlay_label(path))
                .unwrap_or_else(|| "None".to_string()),
        };
    }
    ui.frontend.label(field_index).to_string()
}

/// Re-resuelve el bezel para el tag/selección actuales y lo instala en
/// GPU. Solo `<rom_dir>/Overlays/`; decodifica cuando cambia el fichero
/// y la subida a GPU se deduplica por identidad en `Gpu::set_bezel`.
fn refresh_bezel(ui: &mut Ui, gpu: &mut Option<crate::gpu::Gpu>) {
    let next_path = match ui.frontend.overlay {
        // 1 = antiguo `Auto` eliminado: se trata como None.
        0 | 1 => None,
        n => ui.overlay_entries.get((n - 2) as usize).cloned(),
    };
    let unchanged = match (&next_path, &ui.bezel) {
        (Some(path), Some(current)) => &current.path == path,
        (None, None) => true,
        _ => false,
    };
    if !unchanged {
        ui.bezel = next_path.as_deref().and_then(crate::options::load_bezel);
    }
    if let Some(g) = gpu.as_mut() {
        g.set_bezel(ui.bezel.as_ref().map(|bezel| {
            (
                bezel.rgba.as_slice(),
                crate::options::BEZEL_WIDTH,
                crate::options::BEZEL_HEIGHT,
                bezel.upload_id(),
            )
        }));
    }
}

fn is_repeatable(button: Button) -> bool {
    matches!(
        button,
        Button::Up
            | Button::Down
            | Button::Left
            | Button::Right
            | Button::VolumeUp
            | Button::VolumeDown
    )
}

/// Intervalo entre pasos repetidos: 90 ms para volumen mantenido,
/// 140 ms para la navegación del menú.
fn repeat_step_duration(button: Button) -> Duration {
    if matches!(button, Button::VolumeUp | Button::VolumeDown) {
        VOLUME_REPEAT_NEXT
    } else {
        REPEAT_NEXT
    }
}

/// Paso de volumen a aplicar en una repetición mantenida; `None` en el
/// tope (0/20), donde la repetición se detiene hasta soltar el botón.
fn volume_repeat_step(button: Button, volume: u8) -> Option<i8> {
    match button {
        Button::VolumeUp if volume < MAX_VOLUME => Some(1),
        Button::VolumeDown if volume > 0 => Some(-1),
        _ => None,
    }
}

/// M + D-pad: Arriba/Abajo = brillo, Izquierda/Derecha = temperatura de color.
/// El valor se muestra en el OSD y se persiste en `settings.toml` del launcher.
/// Persiste UNA vez en disco los ajustes sucios (brillo/volumen/temperatura),
/// reemplazando el `UserSettings::load`+`save` síncrono por evento.
/// Muestra la píldora inferior de notificación de captura (extracción
/// doble pase una sola vez; el fade posterior solo re-escala el alfa).
/// Apaga de inmediato todas las píldoras OSD de la sesión (volumen,
/// brillo, temperatura, mensaje flotante y captura) al salir hacia el
/// launcher. Sin esto, la píldora sólida del player seguía visible en los
/// frames de la transición de salida y desaparecía de golpe al presentar
/// el primer frame del launcher (parpadeo entre ambas píldoras). La
/// textura GPU de la captura se apaga aparte en la entrada de salida
/// (`set_screenshot_pill(None)`), porque vive en el renderer, no en `Ui`.
fn clear_osds_for_exit(ui: &mut Ui, now: Instant) {
    ui.osd.clear();
    ui.screenshot_pill = None;
    ui.message = None;
    ui.message_until = now;
}

fn show_screenshot_pill(
    ui: &mut Ui,
    text: &TextRenderer,
    layout: &Layout,
    msg: String,
    now: Instant,
) {
    if let Some(ov) = screenshot_pill_overlay(&msg, text, layout) {
        ui.screenshot_pill_seq += 1;
        ui.screenshot_pill = Some(ScreenshotPillState {
            until: now + SCREENSHOT_PILL_TTL,
            base_rgba: ov.rgba.clone(),
            x: ov.x,
            y: ov.y,
            w: ov.w,
            h: ov.h,
            last_alpha: 0,
            id_base: ui.screenshot_pill_seq,
        });
    }
}

/// Escribe al RTC hardware el mejor instante UTC conocido antes de
/// cortar corriente (best-effort: nunca bloquea el apagado).
fn refresh_rtc_before_power(ui: &mut Ui) {
    let status = &ui.status;
    let now_utc = utc_minutes(
        status.year,
        status.month,
        status.day,
        status.hour,
        status.minute,
        status.tz_offset,
    ) * 60;
    let best = now_utc.max(start_platform::network_synced_utc());
    if best <= 0 {
        return;
    }
    let zone = start_core::timezone_by_name(status.timezone)
        .unwrap_or_else(|| start_core::timezone_by_offset(status.tz_offset));
    let clock = start_core::ClockSettings::from_utc_secs(best, zone);
    if let Err(error) = ui.hal.set_clock(clock) {
        eprintln!("start-player: RTC refresh before power failed: {error}");
    }
}

/// Parche de ajustes a persistir: brillo, volumen, temperatura y userdata.
type SettingsPersistPatch = (u8, u8, u8, PathBuf);

/// Guarda un parche de ajustes fusionándolo con los guardados. Lo ejecuta
/// el hilo escritor (o el cierre, vía flush): hace trabajo de disco
/// (lectura + escritura atómica + fsync) que jamás debe ocurrir en el
/// bucle de juego.
fn persist_settings_snapshot(userdata: &Path, brightness: u8, volume: u8, color_temperature: u8) {
    let mut settings = UserSettings::load(userdata)
        .or_else(|| UserSettings::from_nextui(userdata))
        .unwrap_or_default();
    settings.brightness = brightness;
    settings.volume = volume;
    settings.color_temperature = color_temperature;
    let _ = settings.save(userdata);
}

/// Hilo escritor dedicado: drena parches en orden y guarda cada uno. El
/// canal es el único punto de sincronización; el bucle solo encola.
fn spawn_settings_persist_worker() -> (
    std::sync::mpsc::Sender<SettingsPersistPatch>,
    std::thread::JoinHandle<()>,
) {
    let (tx, rx) = std::sync::mpsc::channel::<SettingsPersistPatch>();
    let handle = std::thread::spawn(move || {
        while let Ok((brightness, volume, color_temperature, userdata)) = rx.recv() {
            persist_settings_snapshot(&userdata, brightness, volume, color_temperature);
        }
    });
    (tx, handle)
}

/// Encola la persistencia de los ajustes sucios sin bloquear jamás el
/// bucle: limpia la marca, despierta/crea el hilo escritor y envía el
/// parche. Llamar al expirar el OSD es seguro (sin fsync en el frame).
fn queue_settings_persist(ui: &mut Ui, userdata: &Path) {
    if !ui.settings_dirty {
        return;
    }
    ui.settings_dirty = false;
    if ui.settings_persist_tx.is_none() {
        let (tx, handle) = spawn_settings_persist_worker();
        ui.settings_persist_tx = Some(tx);
        ui.settings_worker = Some(handle);
    }
    let patch = (
        ui.status.brightness,
        ui.status.volume,
        ui.status.color_temperature,
        userdata.to_path_buf(),
    );
    if let Some(tx) = ui.settings_persist_tx.as_ref() {
        let _ = tx.send(patch);
    }
}

/// Cierre ordenado al salir de la sesión: cierra el canal y espera a que
/// el hilo escritor guarde todo lo encolado. Fuera del bucle de juego,
/// este join acotado (una escritura) es aceptable.
fn flush_settings_persist(ui: &mut Ui) {
    ui.settings_persist_tx = None;
    if let Some(handle) = ui.settings_worker.take() {
        let _ = handle.join();
    }
}

fn apply_menu_combo(
    ui: &mut Ui,
    button: Button,
    now: Instant,
    _userdata: &Path,
    gpu: &mut Option<crate::gpu::Gpu>,
) {
    let (kind, value) = match button {
        Button::Up | Button::Down => {
            let next = if button == Button::Up {
                ui.status.brightness.saturating_add(1)
            } else {
                ui.status.brightness.saturating_sub(1)
            };
            let level = next.min(BRIGHTNESS_MAX);
            // Hardware fuera del hilo de emulación (worker coalescente):
            // el nivel en memoria cambia al instante para el OSD; el ioctl
            // a /dev/disp lo aplica el worker sin robar el frame. Sin worker
            // (tests), llamada directa histórica.
            let queued = ui
                .hw_tx
                .as_ref()
                .map(|tx| tx.send(HwLevelRequest::Brightness(level)).is_ok())
                .unwrap_or(false);
            if queued || ui.hal.set_brightness(level).is_ok() {
                ui.status.brightness = level;
            }
            // NO `UserSettings::load`/`from_nextui`/`save` por evento.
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
            // Estado en memoria + hardware inmediato `set_color_temperature`.
            ui.status.color_temperature = value;
            if let Some(g) = gpu.as_mut() {
                g.set_color_temperature(value);
            }
            (OsdKind::ColorTemperature, value)
        }
        _ => return,
    };
    ui.osd.show(kind, value, now);
    // Marca sucio; se persiste UNA vez cuando el OSD expira / al salir.
    ui.settings_dirty = true;
}

/// Navegación circular de los 8 slots del visor: 1→8 y 8→1.
fn step_slot(slot: u8, direction: i32) -> u8 {
    let current = i32::from(slot.clamp(1, 8));
    (current - 1 + direction).rem_euclid(8) as u8 + 1
}

/// La etiqueta `[X] CONFIRM` sólo es válida durante la ventana de 2 s.
fn delete_confirm_active(armed: Option<Instant>, now: Instant) -> bool {
    armed.is_some_and(|at| now.saturating_duration_since(at) < DELETE_CONFIRM_WINDOW)
}

/// Primer toque de X arma el borrado; el segundo dentro de la ventana lo ejecuta.
/// Devuelve `true` sólo cuando se han eliminado el `.state` y su miniatura.
fn confirm_slot_delete(
    store: &Store,
    slot: u8,
    armed: &mut Option<Instant>,
    now: Instant,
) -> std::io::Result<bool> {
    if !store.state_path(slot).is_file() {
        *armed = None;
        return Ok(false);
    }
    if delete_confirm_active(*armed, now) {
        store.delete_slot(slot)?;
        *armed = None;
        Ok(true)
    } else {
        *armed = Some(now);
        Ok(false)
    }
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
    options_ctx: &OptionsContext,
    gpu: &mut Option<crate::gpu::Gpu>,
    governor_applied: &mut Option<CpuMode>,
    combos: &mut ComboEngine,
    ff: &mut FfState,
    cheat_defaults: &[bool],
) -> PlayerResult<bool> {
    if ui.controls_mode {
        return handle_controls_action(button, ui, pad, now, sdcard, system);
    }
    if ui.settings_mode {
        return handle_settings_action(
            button,
            ui,
            pad,
            now,
            options_ctx,
            gpu,
            governor_applied,
            core,
            combos,
            sdcard,
            None,
            ff,
            cheat_defaults,
        );
    }
    let slots = IN_GAME_ITEMS.len();
    match button {
        // Cualquier cambio de fila o de slot cancela la confirmación pendiente.
        Button::Up => {
            ui.selected = ui.selected.saturating_sub(1);
            ui.delete_armed = None;
        }
        Button::Down => {
            ui.selected = (ui.selected + 1).min(slots - 1);
            ui.delete_armed = None;
        }
        Button::Left if matches!(ui.selected, 0 | 1) => {
            ui.slot = step_slot(ui.slot, -1);
            ui.delete_armed = None;
        }
        Button::Right if matches!(ui.selected, 0 | 1) => {
            ui.slot = step_slot(ui.slot, 1);
            ui.delete_armed = None;
        }
        Button::B | Button::Menu => {
            ui.menu = false;
            ui.delete_armed = None;
            // Salida a partida desde la raíz: `held` ya incluye este B
            // (aplicado antes de despachar al menú en el bucle principal).
            pad.swallow_held_on_resume();
        }
        Button::Y => {
            ui.delete_armed = None;
            return Ok(true);
        } // Quit desde botón físico Y
        Button::X if matches!(ui.selected, 0 | 1) => {
            match confirm_slot_delete(store, ui.slot, &mut ui.delete_armed, now) {
                Ok(true) => {
                    ui.invalidate_preview();
                    ui.set_message(format!("Slot {} eliminado", ui.slot), now);
                }
                Ok(false) if ui.delete_armed.is_some() => {
                    ui.set_message("Pulsa X de nuevo para confirmar", now);
                }
                Ok(false) => {}
                Err(e) => {
                    ui.delete_armed = None;
                    ui.set_message(format!("Error: {e}"), now);
                }
            }
        }
        Button::A => {
            ui.delete_armed = None;
            match ui.selected {
                0 => {
                    if let Err(e) = crate::emu::save_slot_with_thumbnail(
                        core,
                        store,
                        ui.slot,
                        compose_thumbnail_frame(core, ui),
                    ) {
                        ui.set_message(format!("Error: {e}"), now);
                    } else {
                        ui.invalidate_preview();
                        ui.set_message(format!("Guardado en slot {}", ui.slot), now);
                    }
                }
                1 => {
                    if store.state_path(ui.slot).is_file() {
                        if load_slot(core, store, ui.slot) {
                            core.audio_sink().ring().clear();
                            ui.menu = false;
                            // Cargar un estado vuelve a la partida con el
                            // A de esta acción aún mantenido: suprimirlo.
                            pad.swallow_held_on_resume();
                        } else {
                            ui.set_message("Slot incompatible", now);
                        }
                    } else {
                        ui.set_message("Slot vacío", now);
                    }
                }
                2 => {
                    ui.settings_mode = true;
                }
                3 => {
                    core.reset();
                    core.audio_sink().ring().clear();
                    if let Err(e) = store.delete_slot(0) {
                        eprintln!("start-player: restart delete resume failed: {e}");
                    } else {
                        eprintln!(
                            "start-player: restart cleared auto-resume path={}",
                            store.state_path(0).display()
                        );
                    }
                    let _ = std::fs::remove_file(store.sram_path());
                    // Reiniciar es empezar de cero también tras un
                    // apagado posterior: sin marcador ni intentos.
                    clear_auto_resume(sdcard);
                    clear_auto_resume_attempts(sdcard);
                    ui.menu = false;
                    // Reiniciar vuelve a la partida con A mantenido: suprimirlo.
                    pad.swallow_held_on_resume();
                    ui.set_message("Reiniciado", now);
                }
                _ => {}
            }
        }
        Button::VolumeUp | Button::VolumeDown => {
            let next = if button == Button::VolumeUp {
                (ui.status.volume + 1).min(MAX_VOLUME)
            } else {
                ui.status.volume.saturating_sub(1)
            };
            let _ = set_system_volume(next);
            pad.set_volume(next);
            ui.status.volume = next;
            ui.settings_dirty = true;
        }
        _ => {}
    }
    let _ = (sdcard, system);
    Ok(false)
}

/// Periodo turbo del frontend derivado de una opción de cadencia del
/// core (`fceumm_turbo_delay` / `gambatte_turbo_period`, en frames):
/// frames × duración nominal del core, acotado a [1 frame, 1 s]. `None`
/// si la clave no es de cadencia, no parsea, vale 0 o la duración no es
/// válida (se conserva el periodo actual del `Pad`).
fn turbo_period_for_option(key: &str, value: &str, frame: Duration) -> Option<Duration> {
    if !matches!(key, "fceumm_turbo_delay" | "gambatte_turbo_period") {
        return None;
    }
    let frames: u32 = value.trim().parse().ok()?;
    if frames == 0 || frame.is_zero() {
        return None;
    }
    let period = frame.checked_mul(frames)?;
    Some(
        period
            .min(Duration::from_secs(1))
            .max(frame.min(Duration::from_secs(1))),
    )
}

/// Aplica la cadencia turbo del core vigente (mapa ya sembrado) al `Pad`.
fn apply_turbo_period_options(core: &LibretroCore, pad: &mut Pad, frame: Duration) {
    for (key, value) in core.core_option_map() {
        if let Some(period) = turbo_period_for_option(&key, &value, frame) {
            pad.set_turbo_period(period);
        }
    }
}

/// Subpantalla `Settings`. Sólo `Controls` cambia de pantalla; el resto de
/// entradas quedan como espacios reservados y no tocan audio, Pacer ni guardados.
/// Mueve una opción del core al siguiente valor válido. Devuelve `true` si
/// cambió, para marcar `dirty` y activar `GET_VARIABLE_UPDATE`.
fn step_core_option(core: &mut LibretroCore, pad: &mut Pad, key: &str, delta: i32) -> bool {
    let next = core
        .core_options()
        .iter()
        .find(|option| option.key == key)
        .and_then(|option| next_value(option, delta))
        .map(str::to_owned);
    match next {
        Some(value) => {
            core.set_option(key, &value);
            // Si la opción es la cadencia turbo del core, el oscilador del
            // frontend la sigue en caliente (mismo periodo en ambas capas).
            let frame = {
                let av = core.av_info();
                if av.fps.is_finite() && av.fps > 1.0 {
                    Duration::from_secs_f64(1.0 / av.fps)
                } else {
                    Duration::from_micros(16_667)
                }
            };
            if let Some(period) = turbo_period_for_option(key, &value, frame) {
                pad.set_turbo_period(period);
            }
            true
        }
        None => false,
    }
}

/// Subpantalla `Emulator`: categorías V2, filas visibles y selector compartido.
fn handle_emulator_action(
    button: Button,
    ui: &mut Ui,
    pad: &mut Pad,
    core: &mut LibretroCore,
) -> PlayerResult<bool> {
    let rows = visible_rows(
        core.core_options(),
        core.core_categories(),
        ui.options.category.as_deref(),
    );
    // Re-declaración que redujo filas: re-acotar antes de usar `selected`.
    ui.options.clamp_selection(rows.len());
    match button {
        Button::Up => ui.options.move_selection(true, rows.len()),
        Button::Down => ui.options.move_selection(false, rows.len()),
        Button::B | Button::Menu => {
            if ui.options.category.is_some() {
                ui.options.leave_category();
            } else {
                ui.options.go_back(OptionsScreen::Settings);
            }
        }
        // Sin brazo `Y`: salir al juego solo existe en la raíz del menú.
        Button::VolumeUp | Button::VolumeDown => adjust_volume(button, ui, pad),
        Button::A => {
            if let Some(row) = rows.get(ui.options.selected) {
                if row.kind == OptionRowKind::Category {
                    ui.options.enter_category(&row.key);
                } else if step_core_option(core, pad, &row.key, 1) {
                    ui.options.dirty = true;
                }
            }
        }
        Button::Left | Button::Right => {
            if let Some(row) = rows.get(ui.options.selected) {
                if row.kind == OptionRowKind::Value {
                    let delta = if button == Button::Left { -1 } else { 1 };
                    if step_core_option(core, pad, &row.key, delta) {
                        ui.options.dirty = true;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
fn handle_settings_action(
    button: Button,
    ui: &mut Ui,
    pad: &mut Pad,
    now: Instant,
    ctx: &OptionsContext,
    gpu: &mut Option<crate::gpu::Gpu>,
    governor_applied: &mut Option<CpuMode>,
    core: &mut LibretroCore,
    combos: &mut ComboEngine,
    sdcard: &Path,
    system_path: Option<&Path>,
    ff: &mut FfState,
    cheat_defaults: &[bool],
) -> PlayerResult<bool> {
    if ui.options.screen == OptionsScreen::Emulator {
        return handle_emulator_action(button, ui, pad, core);
    }
    if ui.options.screen != OptionsScreen::Settings {
        let len = match ui.options.screen {
            OptionsScreen::Cheats => ui.cheats.cheats.len().max(1),
            OptionsScreen::Frontend => frontend_visible_items(&ctx.system).len(),
            OptionsScreen::Shortcuts => SHORTCUT_ITEMS.len(),
            OptionsScreen::SaveChanges => SAVE_CHANGES_ITEMS.len(),
            OptionsScreen::Shaders if !ui.shader_entries.is_empty() => SHADER_ITEMS.len(),
            OptionsScreen::ShaderParameters => ui.shader_preset.parameter_rows().len().max(1),
            _ => 1,
        };
        match button {
            Button::Up => ui.options.move_selection(true, len),
            Button::Down => ui.options.move_selection(false, len),
            Button::B | Button::Menu => {
                let back = if ui.options.screen == OptionsScreen::ShaderParameters {
                    OptionsScreen::Shaders
                } else {
                    OptionsScreen::Settings
                };
                ui.options.go_back(back);
                ui.settings_mode = true;
            }
            // Sin brazo `Y`: salir al juego solo existe en la raíz del menú.
            Button::VolumeUp | Button::VolumeDown => adjust_volume(button, ui, pad),
            Button::A if ui.options.screen == OptionsScreen::SaveChanges => {
                let action = match ui.options.selected {
                    0 => SaveChangesAction::SaveForConsole,
                    1 => SaveChangesAction::SaveForGame,
                    _ => SaveChangesAction::RestoreDefaults,
                };
                let config = OptionsConfig {
                    frontend: ui.frontend,
                    core: core.core_option_map(),
                    shaders: ui
                        .shader_preset
                        .capture_state(&ui.shaders.file, &ui.shaders),
                    cheats: CheatState::from_file(&ui.cheats),
                    controls: pad.controls().clone(),
                    shortcuts: ui.shortcuts.clone(),
                    save_changes: crate::options::SaveChangesState {
                        last_action: action.label().to_owned(),
                    },
                };
                let result = match action {
                    SaveChangesAction::SaveForConsole => config.save_for_console(
                        &ctx.userdata,
                        &ctx.system,
                        &ctx.core_tag,
                        &ctx.game_stem,
                    ),
                    SaveChangesAction::SaveForGame => {
                        config.save_atomic(&OptionsConfig::game_path(
                            &ctx.userdata,
                            &ctx.system,
                            &ctx.core_tag,
                            &ctx.game_stem,
                        ))
                    }
                    SaveChangesAction::RestoreDefaults => {
                        let removed = OptionsConfig::restore_active(
                            &ctx.userdata,
                            &ctx.system,
                            &ctx.core_tag,
                            &ctx.game_stem,
                            ui.options.loaded_from,
                        );
                        if removed.is_ok() {
                            // Defaults DEL SISTEMA (uniformes en los
                            // siete: Auto/0, Auto/0, High/2), no el global.
                            ui.frontend = OptionsConfig::defaults_for(&ctx.system).frontend;
                            ui.shortcuts = ShortcutValues::default();
                            combos.set_values(ui.shortcuts.clone());
                            ff.enabled = false;
                            ff.hold = false;
                            ff.audio = ui.shortcuts.ff_audio;
                            pad.reset_mappings();
                            for (cheat, enabled) in ui.cheats.cheats.iter_mut().zip(cheat_defaults)
                            {
                                cheat.enabled = *enabled;
                            }
                            core.apply_legacy_cheats(&ui.cheats.cheats);
                            refresh_controls(ui, pad);
                            // Re-siembra los defaults del núcleo y activa
                            // GET_VARIABLE_UPDATE para que el core los lea.
                            core.restore_core_defaults();
                            ui.shaders = crate::options::ShaderState::default();
                            reload_shader_preset(ui, sdcard, system_path);
                            ui.options.loaded_from = ConfigSource::Defaults;
                            ui.options.dirty = false;
                            apply_frontend_live(&ui.frontend, gpu, &ctx.system, governor_applied);
                            core.set_audio_resampling_quality(ui.frontend.audio_resampling);
                            refresh_bezel(ui, gpu);
                            apply_shader_live(ui, gpu, true);
                        }
                        removed
                    }
                };
                match result {
                    Ok(()) => {
                        if action != SaveChangesAction::RestoreDefaults {
                            ui.options.dirty = false;
                            ui.options.loaded_from = if action == SaveChangesAction::SaveForConsole
                            {
                                ConfigSource::Console
                            } else {
                                ConfigSource::Game
                            };
                        }
                        ui.options.confirm(action.confirmation().to_owned(), now);
                    }
                    Err(error) => ui.options.confirm(format!("Error: {error}"), now),
                }
            }
            Button::Left | Button::Right if ui.options.screen == OptionsScreen::Frontend => {
                let visible = frontend_visible_items(&ctx.system);
                let item = visible[ui.options.selected.min(visible.len() - 1)];
                let index = crate::options::navigation::frontend_field_index(item);
                let current = ui.frontend.raw(index);
                let delta = if button == Button::Left { -1 } else { 1 };
                // Overlay (7): posiciones visibles None + ficheros; el
                // valor guardado es 0 (None) o posición+1 (>=2 fichero).
                let (current, count) = if index == 7 {
                    let pos = match ui.frontend.raw(7) {
                        0 | 1 => 0,
                        n => n - 1,
                    };
                    (pos, 1 + ui.overlay_entries.len())
                } else {
                    (current, FRONTEND_LABELS[index].len())
                };
                let next_pos = ui.options.step_value(delta, count, current);
                let stored = if index == 7 && next_pos > 0 {
                    next_pos + 1
                } else {
                    next_pos
                };
                ui.frontend.set(index, stored);
                apply_frontend_live(&ui.frontend, gpu, &ctx.system, governor_applied);
                // Audio Resampling Quality (8): en vivo recreando solo el
                // Resampler; el Sink de ALSA no se toca.
                if index == 8 {
                    core.set_audio_resampling_quality(ui.frontend.audio_resampling);
                }
                refresh_bezel(ui, gpu);
            }
            Button::A | Button::Left | Button::Right
                if ui.options.screen == OptionsScreen::Cheats =>
            {
                let count = ui.cheats.cheats.len();
                if count > 0 {
                    let index = ui.options.selected.min(count - 1);
                    let enabled = match button {
                        Button::Left => false,
                        Button::Right => true,
                        _ => !ui.cheats.cheats[index].enabled,
                    };
                    ui.cheats.cheats[index].enabled = enabled;
                    // Los trucos clásicos se reenvían ya; los RAM se
                    // reescriben antes del próximo `retro_run`.
                    core.apply_legacy_cheats(&ui.cheats.cheats);
                    ui.options.dirty = true;
                    ui.set_message(
                        format!(
                            "{}: {}",
                            cheats_rows(&ui.cheats).0[index],
                            if enabled { VALUE_ON } else { VALUE_OFF }
                        ),
                        now,
                    );
                }
            }
            Button::A | Button::Left | Button::Right
                if ui.options.screen == OptionsScreen::Shaders =>
            {
                let index = ui.options.selected.min(SHADER_ITEMS.len() - 1);
                let delta = if button == Button::Left { -1 } else { 1 };
                match index {
                    0 => {
                        let count = ui.shader_entries.len();
                        if count > 0 {
                            let current = ui
                                .shader_entries
                                .iter()
                                .position(|entry| entry.id() == ui.shaders.file)
                                .map(|position| position as i32)
                                .unwrap_or(-1);
                            let next = (current + delta).rem_euclid(count as i32) as usize;
                            let id = ui.shader_entries[next].id();
                            ui.shaders.select(&id);
                            reload_shader_preset(ui, sdcard, system_path);
                            apply_shader_live(ui, gpu, true);
                            ui.options.dirty = true;
                        }
                    }
                    1 => {
                        let passes = match delta {
                            -1 => ui.shaders.passes.saturating_sub(1),
                            _ => (ui.shaders.passes + 1).min(MAX_SHADER_PASSES as u8),
                        };
                        if passes != ui.shaders.passes {
                            ui.shaders.set_passes(passes);
                            reload_shader_preset(ui, sdcard, system_path);
                            apply_shader_live(ui, gpu, true);
                            ui.options.dirty = true;
                        }
                    }
                    2 => {
                        ui.shaders.cycle_filter(delta);
                        reload_shader_preset(ui, sdcard, system_path);
                        apply_shader_live(ui, gpu, true);
                        ui.options.dirty = true;
                    }
                    3..=5 => {
                        ui.shaders.cycle_scale(index - 3, delta);
                        reload_shader_preset(ui, sdcard, system_path);
                        apply_shader_live(ui, gpu, true);
                        ui.options.dirty = true;
                    }
                    6 => {
                        ui.options.enter(OptionsScreen::ShaderParameters);
                        ui.settings_selected = 2;
                    }
                    _ => {}
                }
            }
            Button::A | Button::Left | Button::Right
                if ui.options.screen == OptionsScreen::ShaderParameters =>
            {
                let delta = if button == Button::Left { -1 } else { 1 };
                let label = ui.shader_preset.parameter_rows();
                if !label.is_empty() {
                    let index = ui.options.selected.min(label.len() - 1);
                    let (text, _, param) = &label[index];
                    let mut updated = param.clone();
                    updated.step(delta);
                    let key =
                        crate::options::shader_preset::ShaderPass::param_key(index, &updated.name);
                    ui.shaders.params.insert(key, updated.value);
                    ui.shader_preset.apply_state(&ui.shaders);
                    apply_shader_live(ui, gpu, false);
                    ui.options.dirty = true;
                    ui.set_message(
                        format!("{text}: {}", crate::options::display_value(updated.value)),
                        now,
                    );
                }
            }
            Button::A if ui.options.screen == OptionsScreen::Shortcuts => {
                // Captura en vivo: la siguiente pulsación se asigna
                // (con M = `M + botón`, sin M = botón directo).
                ui.capturing = true;
                ui.set_message("Press button (hold M for MOD)", now);
            }
            Button::X if ui.options.screen == OptionsScreen::Shortcuts => {
                let index = shortcut_internal_index(ui.options.selected);
                ui.shortcuts.unbind(index);
                combos.set_values(ui.shortcuts.clone());
                ui.options.dirty = true;
            }
            // Izquierda/Derecha no ciclan en Shortcuts: la asignación
            // es por captura en vivo con A (sin flechas < > en pantalla).
            _ => {}
        }
        return Ok(false);
    }

    match button {
        Button::Up => ui.settings_selected = ui.settings_selected.saturating_sub(1),
        Button::Down => {
            ui.settings_selected = (ui.settings_selected + 1).min(SETTINGS_ITEMS.len() - 1)
        }
        Button::B | Button::Menu => {
            ui.settings_mode = false;
            ui.options.leave();
        }
        Button::A => match ui.settings_selected {
            0 => {
                ui.options.enter(OptionsScreen::Frontend);
            }
            2 => {
                reload_shader_preset(ui, sdcard, system_path);
                ui.options.enter(OptionsScreen::Shaders);
                ui.options.loaded_from =
                    OptionsConfig::load(&ctx.userdata, &ctx.system, &ctx.core_tag, &ctx.game_stem)
                        .1;
                ui.settings_selected = 2;
            }
            1 => {
                core.refresh_option_display();
                ui.options.enter(OptionsScreen::Emulator);
                ui.options.loaded_from =
                    OptionsConfig::load(&ctx.userdata, &ctx.system, &ctx.core_tag, &ctx.game_stem)
                        .1;
                ui.settings_selected = 1;
            }
            3 => {
                ui.options.enter(OptionsScreen::Cheats);
                ui.options.loaded_from =
                    OptionsConfig::load(&ctx.userdata, &ctx.system, &ctx.core_tag, &ctx.game_stem)
                        .1;
                ui.settings_selected = 3;
            }
            5 => {
                ui.options.enter(OptionsScreen::Shortcuts);
                ui.shortcuts = combos.values().clone();
                ui.settings_selected = 5;
            }
            4 => {
                ui.settings_mode = false;
                ui.controls_mode = true;
                ui.capturing = false;
                refresh_controls(ui, pad);
                ui.set_message("Controls", now);
            }
            6 => {
                ui.options.enter(OptionsScreen::SaveChanges);
                ui.options.loaded_from =
                    OptionsConfig::load(&ctx.userdata, &ctx.system, &ctx.core_tag, &ctx.game_stem)
                        .1;
                ui.settings_selected = 6;
            }
            _ => {}
        },
        // Sin brazo `Y`: salir al juego solo existe en la raíz del menú.
        Button::VolumeUp | Button::VolumeDown => adjust_volume(button, ui, pad),
        _ => {}
    }
    Ok(false)
}

fn adjust_volume(button: Button, ui: &mut Ui, pad: &mut Pad) {
    let next = if button == Button::VolumeUp {
        (ui.status.volume + 1).min(MAX_VOLUME)
    } else {
        ui.status.volume.saturating_sub(1)
    };
    // Hardware fuera del hilo de emulación: la cola coalescente aplica el
    // último nivel pedido (sin dlopen/mixer por paso en este hilo). Sin
    // worker (tests), llamada directa histórica.
    let queued = ui
        .hw_tx
        .as_ref()
        .map(|tx| tx.send(HwLevelRequest::Volume(next)).is_ok())
        .unwrap_or(false);
    if !queued {
        let _ = set_system_volume(next);
    }
    pad.set_volume(next);
    ui.status.volume = next;
    ui.settings_dirty = true;
}

/// Alterna las opciones no-mapeado de la subpantalla `Controls`.
fn cycle_control_option(controls: &mut ControlValues, label: &str, delta: i32) -> bool {
    let toggle = |value: &mut bool| {
        *value = !*value;
    };
    match label {
        "D-Pad as Left Stick" => toggle(&mut controls.dpad_as_left_stick),
        "Left Stick" => toggle(&mut controls.left_stick),
        "Right Stick" => toggle(&mut controls.right_stick),
        "Deadzone" => {
            controls.deadzone = ((i32::from(controls.deadzone) + delta).rem_euclid(9)) as u8;
        }
        _ => return false,
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn handle_controls_action(
    button: Button,
    ui: &mut Ui,
    pad: &mut Pad,
    now: Instant,
    _sdcard: &std::path::Path,
    _system: &str,
) -> PlayerResult<bool> {
    match button {
        Button::Up => {
            ui.controls_selected = ui.controls_selected.saturating_sub(1);
        }
        Button::Down => {
            ui.controls_selected =
                (ui.controls_selected + 1).min(ui.controls.len().saturating_sub(1));
        }
        Button::B | Button::Menu => {
            ui.controls_mode = false;
            ui.capturing = false;
            ui.settings_mode = true;
        }
        Button::A => {
            if ui.controls_selected >= ui.controls.len() {
                return Ok(false);
            }
            let kind = control_row_kinds(pad.caps(), &ui.system_tag)
                .get(ui.controls_selected)
                .copied();
            match kind {
                Some(ControlRowKind::Reset) => {
                    pad.reset_mappings();
                    ui.options.dirty = true;
                    refresh_controls(ui, pad);
                    ui.set_message("Defaults restored", now);
                }
                Some(ControlRowKind::Option(label)) => {
                    let mut controls = pad.controls().clone();
                    if cycle_control_option(&mut controls, label, 1) {
                        pad.set_controls(controls);
                        ui.options.dirty = true;
                        refresh_controls(ui, pad);
                    }
                }
                Some(ControlRowKind::Mapping(_)) => {
                    ui.capturing = true;
                    ui.set_message("A=Map  L/R=Target  X=Modifier", now);
                }
                Some(ControlRowKind::Turbo(turbo)) => {
                    ui.capturing = true;
                    ui.set_message(format!("{}: press a button", turbo.label()), now);
                }
                None => {}
            }
        }
        Button::Left | Button::Right => {
            let kind = control_row_kinds(pad.caps(), &ui.system_tag)
                .get(ui.controls_selected)
                .copied();
            let delta = if button == Button::Left { -1 } else { 1 };
            match kind {
                Some(ControlRowKind::Mapping(index)) => {
                    let mut controls = pad.controls().clone();
                    let mapping = &mut controls.mappings[index];
                    // as_normal(): un destino Turbo legado cicla desde su
                    // homónimo normal, nunca produce valores Turbo.
                    mapping.logical = mapping.logical.as_normal().cycled(delta);
                    pad.set_controls(controls);
                    ui.options.dirty = true;
                    refresh_controls(ui, pad);
                }
                Some(ControlRowKind::Turbo(turbo)) => {
                    let mut controls = pad.controls().clone();
                    let next = cycle_turbo_trigger(controls.turbo_trigger(turbo), delta);
                    controls.set_turbo_trigger(turbo, next);
                    pad.set_controls(controls);
                    ui.options.dirty = true;
                    refresh_controls(ui, pad);
                }
                Some(ControlRowKind::Option(label)) => {
                    let mut controls = pad.controls().clone();
                    if cycle_control_option(&mut controls, label, delta) {
                        pad.set_controls(controls);
                        ui.options.dirty = true;
                        refresh_controls(ui, pad);
                    }
                }
                Some(ControlRowKind::Reset) | None => {}
            }
        }
        Button::X => {
            // X solo alterna el modificador en filas normales. En filas
            // Turbo (y en opciones/Reset) es un no-op: el disparador no
            // tiene modificador propio; su compuerta es la del mapeo
            // normal del físico disparador en `mapped_mask`.
            let kind = control_row_kinds(pad.caps(), &ui.system_tag)
                .get(ui.controls_selected)
                .copied();
            if let Some(ControlRowKind::Mapping(index)) = kind {
                let mut controls = pad.controls().clone();
                let mapping = &mut controls.mappings[index];
                mapping.modifier = !mapping.modifier;
                pad.set_controls(controls);
                ui.options.dirty = true;
                refresh_controls(ui, pad);
            }
        }
        Button::VolumeUp | Button::VolumeDown => {
            let next = if button == Button::VolumeUp {
                (ui.status.volume + 1).min(MAX_VOLUME)
            } else {
                ui.status.volume.saturating_sub(1)
            };
            let _ = set_system_volume(next);
            pad.set_volume(next);
            ui.status.volume = next;
        }
        _ => {}
    }
    Ok(false)
}

/// Caché de píldora ya construida, con su clave `(kind, value)`.
type OsdOverlayCache = Option<((OsdKind, u8), OsdOverlayOwned)>;

/// Petición al worker persistente de overlays: clave + layout (Copy).
type OsdOverlayJob = ((OsdKind, u8), Layout);

/// Resultado del worker persistente: clave + overlay construido (si hubo).
type OsdOverlayResult = ((OsdKind, u8), Option<OsdOverlayOwned>);

/// Último job de la ráfaga drenada (coalescencia del worker OSD): pasos
/// rápidos de volumen/brillo no encolan construcción por paso, solo el
/// nivel más reciente. Pura y testeable.
pub(crate) fn latest_osd_job<I: IntoIterator<Item = OsdOverlayJob>>(
    jobs: I,
) -> Option<OsdOverlayJob> {
    jobs.into_iter().last()
}

/// Único hilo persistente `startui-osd-overlay`: renderiza siempre el
/// último `(kind, value)` pedido, con las cachés thread-local de
/// blur/anillo calientes entre jobs (sin spawn por paso ni abandonados).
/// Muere en silencio al cerrarse el canal (salida de la sesión).
pub(crate) fn spawn_osd_overlay_worker() -> Option<(
    std::sync::mpsc::Sender<OsdOverlayJob>,
    std::sync::mpsc::Receiver<OsdOverlayResult>,
)> {
    let (job_tx, job_rx) = std::sync::mpsc::channel::<OsdOverlayJob>();
    let (res_tx, res_rx) = std::sync::mpsc::channel::<OsdOverlayResult>();
    let spawned = std::thread::Builder::new()
        .name("startui-osd-overlay".into())
        .spawn(move || {
            while let Ok(first) = job_rx.recv() {
                let mut pending = vec![first];
                while let Ok(job) = job_rx.try_recv() {
                    pending.push(job);
                }
                if let Some(((kind, value), layout)) = latest_osd_job(pending) {
                    let overlay = osd_overlay(kind, value, &layout);
                    if res_tx.send(((kind, value), overlay)).is_err() {
                        break;
                    }
                }
            }
        });
    spawned.ok().map(|_| (job_tx, res_rx))
}

/// Overlay del OSD con propiedad: RGBA extraído por doble pase negro/blanco.
pub struct OsdOverlayOwned {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    /// Orden B,G,R,A porque el shader base invierte R/B.
    pub rgba: Vec<u8>,
}

impl OsdOverlayOwned {
    /// Construye el `OsdOverlay` prestado que consume la GPU.
    pub fn as_overlay(&self) -> OsdOverlay<'_> {
        OsdOverlay {
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
            rgba: &self.rgba,
        }
    }
}

/// Píldora a dibujar este frame para la clave `(kind, value)` pedida.
///
/// Sin parpadeo en cadena: si la clave cacheada coincide se usa tal cual;
/// si hay un job de fondo en vuelo para la clave nueva y la caché es del
/// **mismo kind** (el control sigue activo dentro de su temporizador), se
/// sigue dibujando la píldora anterior hasta que la nueva la reemplace.
/// La caché solo se descarta al expirar el OSD (lo hace el bucle, no esto).
fn osd_overlay_for_draw(
    cache: &OsdOverlayCache,
    job_in_flight: bool,
    key: (OsdKind, u8),
) -> Option<&OsdOverlayOwned> {
    match cache {
        Some((cached_key, overlay)) if *cached_key == key => Some(overlay),
        Some((cached_key, overlay)) if job_in_flight && cached_key.0 == key.0 => Some(overlay),
        _ => None,
    }
}

fn extract_pill_overlay(
    layout: &Layout,
    rect: Rect,
    allow_crop: bool,
    draw: &dyn Fn(&mut Framebuffer, &Layout),
) -> Option<OsdOverlayOwned> {
    // El overlay incluye anillo (3 px) y sombra exterior de tarjeta
    // (`CARD_SHADOW_MARGIN_PX` = 8 px + offset Y 2 = hasta 10 px bajo la
    // píldora): el margen de extracción cubre el contorno completo; sin
    // él quedaría recortado en el overlay GPU.
    const PILL_EXTRACTION_MARGIN_PX: i32 = 10;
    let x = (rect.x - PILL_EXTRACTION_MARGIN_PX).clamp(0, layout.width);
    let y = (rect.y - PILL_EXTRACTION_MARGIN_PX).clamp(0, layout.height);
    let right = (rect.right() + PILL_EXTRACTION_MARGIN_PX).clamp(0, layout.width);
    let bottom = (rect.bottom() + PILL_EXTRACTION_MARGIN_PX).clamp(0, layout.height);
    let (x, y, w, h) = (
        x as u32,
        y as u32,
        (right - x).max(0) as u32,
        (bottom - y).max(0) as u32,
    );
    if w == 0 || h == 0 {
        return None;
    }

    // Técnica de doble pase (negro/blanco) para extraer alpha del OSD.
    // Con `allow_crop` y el rect sin recortes de borde (margen íntegro en
    // los cuatro lados), los pases se dibujan sobre framebuffers del
    // tamaño de la píldora desplazando el layout por (−x, −y): el dibujo
    // produce exactamente los mismos píxeles que a panel completo sin
    // asignar ni limpiar 720×480 dos veces. Si cualquier margen tocó el
    // borde, se mantiene la ruta histórica a panel completo.
    let cropped = allow_crop
        && rect.x - x as i32 == PILL_EXTRACTION_MARGIN_PX
        && rect.y - y as i32 == PILL_EXTRACTION_MARGIN_PX
        && right - rect.right() == PILL_EXTRACTION_MARGIN_PX
        && bottom - rect.bottom() == PILL_EXTRACTION_MARGIN_PX;
    let draw_layout = if cropped {
        let shift = |r: Rect| Rect::new(r.x - x as i32, r.y - y as i32, r.w, r.h);
        let mut shifted = *layout;
        shifted.width = w as i32;
        shifted.height = h as i32;
        shifted.header = shift(layout.header);
        shifted.footer = shift(layout.footer);
        shifted.left = shift(layout.left);
        shifted.right = shift(layout.right);
        shifted.list = shift(layout.list);
        shifted.left_list = shift(layout.left_list);
        shifted.right_list = shift(layout.right_list);
        shifted.menu_list = shift(layout.menu_list);
        shifted
    } else {
        *layout
    };
    let (draw_w, draw_h, src_x, src_y) = if cropped {
        (w, h, 0u32, 0u32)
    } else {
        (layout.width as u32, layout.height as u32, x, y)
    };
    let count = (w * h) as usize;
    let mut rgba = Vec::with_capacity(count * 4);
    // Variante in-game: fondo oscurecido sin sombra exterior (alfa 0
    // fuera del anillo); icono/barra y sus sombras internas intactos.
    let mut fb_black = Framebuffer::new(draw_w, draw_h);
    fb_black.clear(Color::BLACK);
    draw(&mut fb_black, &draw_layout);
    let mut fb_white = Framebuffer::new(draw_w, draw_h);
    fb_white.clear(Color(0xFFFFFF));
    draw(&mut fb_white, &draw_layout);
    let black_full = fb_black.pixels();
    let white_full = fb_white.pixels();
    let stride = draw_w as usize;
    for row in 0..h {
        for col in 0..w {
            let idx = ((src_y + row) as usize * stride) + (src_x + col) as usize;
            let b = black_full[idx];
            let wpx = white_full[idx];
            // Extraer componentes RGB de 24-bit (0xRRGGBB)
            let br = ((b >> 16) & 0xFF) as u16;
            let bg = ((b >> 8) & 0xFF) as u16;
            let bb = (b & 0xFF) as u16;
            let wr = ((wpx >> 16) & 0xFF) as u16;
            let wg = ((wpx >> 8) & 0xFF) as u16;
            let wb = (wpx & 0xFF) as u16;
            // blanco - negro por canal = 255 - A_real (el fondo blanco
            // aporta 255*(1-A/255) y el color se cancela): el alpha real
            // es 255 menos esa diferencia, no la diferencia misma.
            let ar = wr.saturating_sub(br);
            let ag = wg.saturating_sub(bg);
            let ab = wb.saturating_sub(bb);
            let diff = ar.max(ag).max(ab).min(255);
            let alpha = (255 - diff) as u8;
            // Si alpha == 0, color = 0. Si no, color = black * 255 / alpha
            let r = if alpha == 0 {
                0
            } else {
                (br as u32 * 255 / alpha as u32) as u8
            };
            let g = if alpha == 0 {
                0
            } else {
                (bg as u32 * 255 / alpha as u32) as u8
            };
            let b = if alpha == 0 {
                0
            } else {
                (bb as u32 * 255 / alpha as u32) as u8
            };
            // Almacenar en orden B,G,R,A porque el shader base invierte R/B
            rgba.push(b);
            rgba.push(g);
            rgba.push(r);
            rgba.push(alpha);
        }
    }
    Some(OsdOverlayOwned { x, y, w, h, rgba })
}

pub fn osd_overlay(kind: OsdKind, value: u8, layout: &Layout) -> Option<OsdOverlayOwned> {
    extract_pill_overlay(
        layout,
        start_ui::osd::osd_rect(layout),
        true,
        &|fb, layout| start_ui::osd::draw_osd_in_game(fb, layout, kind, value),
    )
}

/// Píldora inferior de notificación (captura de pantalla): misma
/// extracción doble pase que el OSD superior, sobre su rect inferior.
pub fn screenshot_pill_overlay(
    msg: &str,
    text: &TextRenderer,
    layout: &Layout,
) -> Option<OsdOverlayOwned> {
    let rect = start_ui::osd::screenshot_pill_rect(layout, text, msg);
    // La píldora inferior deriva su Y de `layout.height`/`top.y`: el
    // desplazamiento recortado no la reproduce; ruta a panel completo.
    extract_pill_overlay(layout, rect, false, &|fb, layout| {
        start_ui::osd::draw_screenshot_pill_in_game(fb, layout, text, msg)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use start_core::hold_reached;

    #[test]
    fn frontend_overlay_label_lists_none_auto_and_discovered_files() {
        let mut ui = make_test_ui(5);
        ui.overlay_entries = vec![
            PathBuf::from("/x/Roms/NES/Overlays/nes overlay.png"),
            PathBuf::from("/x/Roms/NES/Overlays/snes overlay.png"),
        ];
        ui.frontend.overlay = 0;
        assert_eq!(frontend_value_label(&ui, 7), "None");
        // El antiguo 1 = Auto (eliminado) se muestra/trata como None.
        ui.frontend.overlay = 1;
        assert_eq!(frontend_value_label(&ui, 7), "None");
        ui.frontend.overlay = 2;
        assert_eq!(frontend_value_label(&ui, 7), "nes overlay");
        ui.frontend.overlay = 3;
        assert_eq!(frontend_value_label(&ui, 7), "snes overlay");
        // Índice guardado de un fichero ya borrado: cae a None visible.
        ui.frontend.overlay = 9;
        assert_eq!(frontend_value_label(&ui, 7), "None");
    }

    #[test]
    fn screenshot_stamp_and_civil_conversion() {
        assert_eq!(screenshot_stamp(0, 0), "19700101_000000");
        assert_eq!(screenshot_stamp(0, -300), "19691231_190000");
        assert_eq!(screenshot_stamp(946_684_800, 0), "20000101_000000");
        assert_eq!(screenshot_stamp(1_709_208_000, 60), "20240229_130000");
    }

    #[test]
    fn pill_alpha_scale_fades_in_last_half_second() {
        assert_eq!(
            screenshot_pill_alpha_scale(Duration::from_millis(1800)),
            255
        );
        assert_eq!(screenshot_pill_alpha_scale(Duration::from_millis(501)), 255);
        assert_eq!(
            screenshot_pill_alpha_scale(Duration::from_millis(250)),
            112,
            "mitad del fundido, cuantizado a pasos de 16"
        );
        assert_eq!(screenshot_pill_alpha_scale(Duration::ZERO), 0);
        let mut rgba = vec![10, 20, 30, 200, 40, 50, 60, 255];
        scale_rgba_alpha(&mut rgba, 128);
        assert_eq!(rgba[3], 100);
        assert_eq!(rgba[7], 128);
        assert_eq!(&rgba[..3], &[10, 20, 30], "RGB intacto");
    }

    #[test]
    fn write_screenshot_png_creates_clean_named_file() {
        let dir = tempfile::tempdir().unwrap();
        let pixels = [0x00FF0000u32, 0x0000FF00];
        let path = write_screenshot_png(
            &pixels,
            2,
            1,
            dir.path(),
            "Metroid Zero Mission",
            "20261210_120000",
        )
        .unwrap();
        assert_eq!(
            path,
            dir.path()
                .join("Screenshots/Metroid_Zero_Mission_20261210_120000.png")
        );
        let img = image::ImageReader::open(&path)
            .unwrap()
            .decode()
            .unwrap()
            .to_rgba8();
        assert_eq!(img.dimensions(), (2, 1));
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255], "rojo sin invertir");
        assert_eq!(img.get_pixel(1, 0).0, [0, 255, 0, 255], "verde");
    }

    #[test]
    fn pending_osd_job_keeps_previous_pill_of_same_kind() {
        // Con un job en vuelo para el valor nuevo, la píldora anterior del
        // mismo kind se sigue devolviendo para dibujo (sin parpadeo).
        let previous = OsdOverlayOwned {
            x: 10,
            y: 20,
            w: 30,
            h: 40,
            rgba: vec![7u8; 30 * 40 * 4],
        };
        let cache = Some(((OsdKind::Volume, 10), previous));
        // Job en vuelo para el valor nuevo: se devuelve la píldora anterior.
        let drawn = osd_overlay_for_draw(&cache, true, (OsdKind::Volume, 11))
            .expect("la píldora anterior debe seguir dibujándose con job en vuelo");
        assert_eq!((drawn.x, drawn.y, drawn.w, drawn.h), (10, 20, 30, 40));
        // La clave exacta también se devuelve (resultado ya aplicado).
        assert!(osd_overlay_for_draw(&cache, true, (OsdKind::Volume, 10)).is_some());
        // Retención tras expirar el OSD: la caché no se limpia, así que la
        // siguiente pulsación del mismo valor dibuja desde el primer frame.
        assert!(osd_overlay_for_draw(&cache, false, (OsdKind::Volume, 10)).is_some());
        // Otro kind con job en vuelo: no se dibuja la píldora equivocada
        // (el bucle cae al fallback síncrono de primer frame en ese caso).
        assert!(osd_overlay_for_draw(&cache, true, (OsdKind::Brightness, 5)).is_none());
        // Sin job en vuelo, un valor distinto no reutiliza la caché.
        assert!(osd_overlay_for_draw(&cache, false, (OsdKind::Volume, 11)).is_none());
    }

    #[test]
    fn osd_worker_coalesces_and_persistent_worker_replies() {
        let layout = Layout::new(720, 480);
        // Coalescencia pura: solo el último job de la ráfaga se construye.
        let jobs: Vec<OsdOverlayJob> = vec![
            ((OsdKind::Volume, 10), layout),
            ((OsdKind::Volume, 11), layout),
            ((OsdKind::Brightness, 6), layout),
        ];
        match latest_osd_job(jobs) {
            Some(((kind, value), _)) => {
                assert_eq!((kind, value), (OsdKind::Brightness, 6));
            }
            None => panic!("la coalescencia debe conservar el último job"),
        }
        assert!(latest_osd_job([]).is_none());
        // Worker persistente real: un job aislado devuelve su overlay.
        let (tx, rx) = spawn_osd_overlay_worker().expect("worker OSD debe spawnear");
        tx.send(((OsdKind::Volume, 12), layout)).unwrap();
        let (key, overlay) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("el worker persistente debe responder");
        assert_eq!(key, (OsdKind::Volume, 12));
        assert!(overlay.is_some(), "el worker debe construir el overlay");
    }

    #[test]
    fn cropped_osd_overlay_matches_full_panel_extraction() {
        // El render recortado a la píldora (layout desplazado) debe producir
        // píxeles idénticos a la ruta histórica a panel completo.
        let layout = Layout::new(720, 480);
        let rect = start_ui::osd::osd_rect(&layout);
        for (kind, value) in [
            (OsdKind::Volume, 12),
            (OsdKind::Brightness, 7),
            (OsdKind::ColorTemperature, 65),
        ] {
            let draw = |fb: &mut Framebuffer, layout: &Layout| {
                start_ui::osd::draw_osd_in_game(fb, layout, kind, value)
            };
            let cropped = extract_pill_overlay(&layout, rect, true, &draw).expect("cropped");
            let full = extract_pill_overlay(&layout, rect, false, &draw).expect("full");
            assert_eq!(
                (cropped.x, cropped.y, cropped.w, cropped.h, &cropped.rgba),
                (full.x, full.y, full.w, full.h, &full.rgba),
                "{kind:?}={value}: recortado y completo deben coincidir"
            );
        }
    }

    #[test]
    fn osd_overlay_extracts_pill_with_real_alpha() {
        let layout = Layout::new(720, 480);
        let ov = osd_overlay(OsdKind::Volume, 12, &layout).expect("overlay");
        let px = |x: u32, y: u32| {
            let i = ((y * ov.w + x) * 4) as usize;
            (ov.rgba[i], ov.rgba[i + 1], ov.rgba[i + 2], ov.rgba[i + 3])
        };
        // Centro de la píldora: alpha real (>0) y color visible.
        let center = px(ov.w / 2, ov.h / 2);
        assert!(center.3 > 0, "pill center alpha must be real: {center:?}");
        assert!(
            center.0 > 0 || center.1 > 0 || center.2 > 0,
            "pill center must have visible color: {center:?}"
        );
        // El anillo exterior traslúcido de la portada (3 px sobre el rect)
        // entra en el overlay: con margen de extracción de 10 px la banda
        // del anillo ocupa las filas 7..9; la fila 8 es blanca translúcida.
        let ring = px(ov.w / 2, 8);
        assert!(
            ring.3 > 0 && ring.0 > 100 && ring.1 > 100 && ring.2 > 100,
            "cover ring must be present in the overlay: {ring:?}"
        );
        // Interior oscurecido in-game (tinte 170 + velo 20): sobre el
        // fondo de extracción el alfa compuesto es ~177 y el color
        // desmezclado es el gris del velo (~29), sin sombra exterior.
        let rect = start_ui::osd::osd_rect(&layout);
        let inside = px(
            (rect.x + 70 - ov.x as i32) as u32,
            (rect.y + 6 - ov.y as i32) as u32,
        );
        assert!(
            (170..=185).contains(&inside.3),
            "in-game interior alpha must be the darkened tint (~177): {inside:?}"
        );
        assert!(
            (24..=34).contains(&inside.0)
                && (24..=34).contains(&inside.1)
                && (24..=34).contains(&inside.2),
            "in-game interior color must be the softened veil gray (~29): {inside:?}"
        );
        // Esquinas del overlay con alfa exactamente 0: el margen de
        // extracción (10 px) supera el alcance de la sombra (8 px + offset),
        // así que el marco exterior del overlay queda transparente.
        for (cx, cy) in [(0, 0), (ov.w - 1, 0), (0, ov.h - 1), (ov.w - 1, ov.h - 1)] {
            assert_eq!(
                px(cx, cy).3,
                0,
                "corner ({cx},{cy}) must be fully transparent (outside shadow reach): {:?}",
                px(cx, cy)
            );
        }
    }

    #[test]
    fn space_advance_plus_two_applies_to_in_game_menu_osd_and_hud_styles() {
        // Desde el lado de start-player: el menú in-game (`render_in_game`
        // en start-ui: Title/List/Body), la píldora de captura (Body vía
        // `screenshot_pill_overlay`) y el HUD de debug (`render_debug_hud`:
        // Small vía `draw_plain`) consumen el único `TextRenderer`
        // compartido, sin cálculo de anchos propio. Este test fija que
        // todos esos estilos ven el espacio con el mismo contrato que el
        // launcher: su valor anterior (mitad del avance crudo) más +2 px
        // exactos. Si la ruta compartida volviera a ese valor anterior o
        // al avance crudo del espacio, fallaría.
        let text = TextRenderer::embedded().expect("fuente embebida");
        for (style, espacio_esperado) in [
            (start_gfx::TextStyle::Small, 6),
            (start_gfx::TextStyle::Body, 10),
            (start_gfx::TextStyle::Title, 14),
            (start_gfx::TextStyle::List, 14),
        ] {
            let full = text.measure(style, "A");
            assert!(full > 1, "{style:?}: el glifo lleno debe medir > 1 px");
            // La fuente embebida es de avance uniforme: `B` mide lo mismo
            // que `A`, así que el avance crudo del espacio sería `full`
            // y el almacenado debe ser `(full / 2).max(1) + 2`.
            assert_eq!(text.measure(style, "B"), full, "{style:?}: avance uniforme");
            let space = text.measure(style, " ");
            assert_eq!(
                space,
                (full / 2).max(1) + 2,
                "{style:?}: avance del espacio"
            );
            assert_eq!(space, espacio_esperado, "{style:?}: espacio exacto");
            assert_eq!(
                text.measure(style, "a b"),
                text.measure(style, "a") + space + text.measure(style, "b"),
                "{style:?}: medida de «a b»"
            );
        }
        // Valores numéricos exactos de la fuente embebida: Small (HUD)
        // 8 -> 6, Body (píldora de captura) 16 -> 10, Title y List
        // 24 -> 14 (verificados por estilo en el bucle anterior).
        assert_eq!(text.measure(start_gfx::TextStyle::Small, " "), 6);
        assert_eq!(text.measure(start_gfx::TextStyle::Body, " "), 10);
        assert_eq!(text.measure(start_gfx::TextStyle::Body, "a b"), 42);

        // La pluma de las dos rutas de dibujo que usa start-player
        // (`draw_plain` del HUD y `draw` de menú/píldora) avanza
        // exactamente lo que mide, con el espacio (mitad + 2) incluido.
        let mut fb = Framebuffer::new(220, 48);
        fb.clear(Color::BLACK);
        let expected = 10 + text.measure(start_gfx::TextStyle::Body, "a b");
        assert_eq!(
            text.draw_plain(
                &mut fb,
                start_gfx::TextStyle::Body,
                10,
                8,
                "a b",
                Color::WHITE
            ),
            expected
        );
        assert_eq!(
            text.draw(
                &mut fb,
                start_gfx::TextStyle::Body,
                10,
                8,
                "a b",
                Color::WHITE
            ),
            expected
        );

        // La píldora OSD de captura que construye start-player se
        // encoge con el texto: su ancho crece exactamente el espacio
        // efectivo (mitad + 2) al introducir un espacio entre glifos.
        let layout = Layout::new(720, 480);
        let con_espacio =
            screenshot_pill_overlay("a b", &text, &layout).expect("píldora con espacio");
        let sin_espacio =
            screenshot_pill_overlay("ab", &text, &layout).expect("píldora sin espacio");
        assert_eq!(
            con_espacio.w as i32 - sin_espacio.w as i32,
            text.measure(start_gfx::TextStyle::Body, " ")
        );
    }

    #[test]
    fn transition_step_counts_give_uniform_rhythm() {
        // Las tres transiciones comparten 6 pasos (~100 ms) por fase.
        assert_eq!(ENTRY_UI_EXIT_STEPS, 6);
        assert_eq!(GAME_FADE_STEPS, 6);
        assert_eq!(UI_RETURN_STEPS, 6);
        assert_eq!(UI_RETURN_STEPS, ENTRY_UI_EXIT_STEPS);
    }

    #[test]
    fn exit_save_runs_once_when_save_and_quit_already_saved() {
        // Save & Quit guardó OK en el atajo: la salida no serializa ni
        // escribe el `.state`+`.sav` por segunda vez.
        assert!(!exit_needs_final_save(true));
        // Sin guardado previo (Quit normal, power-off, TERM): la salida
        // guarda exactamente una vez.
        assert!(exit_needs_final_save(false));
    }

    #[test]
    fn power_hold_is_one_and_a_half_seconds() {
        assert_eq!(POWER_HOLD, Duration::from_millis(1500));
        assert!(POWER_HOLD < Duration::from_secs(2));
        let t0 = Instant::now();
        assert!(hold_reached(Some(t0), t0 + POWER_HOLD));
        assert!(!hold_reached(
            Some(t0),
            t0 + POWER_HOLD - Duration::from_millis(1)
        ));
    }

    #[test]
    fn short_power_release_suspends_instead_of_returning_to_the_game() {
        let t0 = Instant::now();
        assert!(is_short_power_release(
            Some(t0),
            t0 + Duration::from_millis(200),
            false
        ));
        assert!(!is_short_power_release(Some(t0), t0 + POWER_HOLD, false));
        assert!(!is_short_power_release(
            Some(t0),
            t0 + Duration::from_millis(200),
            true
        ));
    }

    #[test]
    fn power_countdown_stops_on_reset_and_restarts_on_power_off() {
        let t0 = Instant::now();
        let mut deadline = countdown_for(PowerChoice::PowerOff, t0);
        assert_eq!(countdown_seconds(deadline, t0), 5);
        assert_eq!(countdown_seconds(deadline, t0 + Duration::from_secs(4)), 1);
        assert_eq!(countdown_seconds(deadline, t0 + Duration::from_secs(5)), 0);

        deadline = countdown_for(PowerChoice::Reset, t0 + Duration::from_secs(2));
        assert_eq!(countdown_seconds(deadline, t0 + Duration::from_secs(2)), 0);

        let back = t0 + Duration::from_secs(3);
        deadline = countdown_for(PowerChoice::PowerOff, back);
        assert_eq!(countdown_seconds(deadline, back), 5);
        let mut selected = 0;
        selected = move_selection(selected, false, POWER_ITEMS.len());
        assert_eq!(selected, 1);
        selected = move_selection(selected, false, POWER_ITEMS.len());
        assert_eq!(selected, 0);
        assert_eq!(deadline, countdown_for(PowerChoice::PowerOff, back));
    }

    #[test]
    fn screen_timeout_options_are_the_four_persisted_minutes() {
        for (value, minutes) in [
            (ScreenTimeout::OneMin, 1),
            (ScreenTimeout::TwoMin, 2),
            (ScreenTimeout::FiveMin, 5),
            (ScreenTimeout::TenMin, 10),
        ] {
            assert_eq!(value.minutes(), minutes);
            assert_eq!(value.duration(), Duration::from_secs(minutes as u64 * 60));
        }
        assert_eq!(ScreenTimeout::from_minutes(3), ScreenTimeout::OneMin);
    }

    #[test]
    fn m_plus_y_exits_without_leaving_y_in_the_game_mask() {
        let mut pad = Pad::empty();
        let mut combo_used = false;

        // Y solo es un botón normal del juego cuando M no está pulsado.
        assert!(!apply_or_exit(
            &mut pad,
            false,
            &mut combo_used,
            Button::Y,
            true
        ));
        assert!(pad.mask().has(ButtonMask::Y));
        assert!(!apply_or_exit(
            &mut pad,
            false,
            &mut combo_used,
            Button::Y,
            false
        ));
        assert!(!pad.mask().has(ButtonMask::Y));
        assert!(!combo_used);

        // M sostenido + otros botones siguen llegando al core con normalidad.
        assert!(!apply_or_exit(
            &mut pad,
            true,
            &mut combo_used,
            Button::A,
            true
        ));
        assert!(pad.mask().has(ButtonMask::A));
        assert!(!combo_used);

        // M sostenido + Y dispara la salida, consume M y NO entrega Y al core.
        assert!(apply_or_exit(
            &mut pad,
            true,
            &mut combo_used,
            Button::Y,
            true
        ));
        assert!(
            !pad.mask().has(ButtonMask::Y),
            "the chord Y must not reach the game"
        );
        assert!(combo_used, "M+Y must consume the M modifier");
    }

    #[test]
    fn state_slots_wrap_from_1_to_8_in_both_directions() {
        assert_eq!(step_slot(1, -1), 8);
        assert_eq!(step_slot(8, 1), 1);
        assert_eq!(step_slot(4, 1), 5);
        assert_eq!(step_slot(4, -1), 3);
        assert_eq!(step_slot(0, 1), 2);
        assert_eq!(step_slot(9, -1), 7);
    }

    #[test]
    fn y_quit_is_only_allowed_at_the_menu_root() {
        // Raíz del menú in-game (y partida en curso): Y/Save & Quit salen.
        assert!(quit_allowed_here(false, false));
        // Settings (raíz de ajustes o cualquier submenú suyo): ignorado.
        assert!(!quit_allowed_here(true, false));
        // Controls: ignorado igual que en Settings.
        assert!(!quit_allowed_here(false, true));
        assert!(!quit_allowed_here(true, true));
    }

    #[test]
    fn exit_chord_is_system_agnostic() {
        for tag in ["GBA", "GB", "GBC", "NES", "SNES", "SG", "PS", "ARCADE"] {
            assert!(is_exit_chord(true, Button::Y, true), "{tag}");
            assert!(!is_exit_chord(false, Button::Y, true), "{tag}");
            assert!(!is_exit_chord(true, Button::A, true), "{tag}");
        }
    }

    #[test]
    fn invalidating_preview_clears_both_image_and_key() {
        let mut preview = Some(CoverImage {
            width: 2,
            height: 2,
            rgba: vec![0; 16],
        });
        let mut key = Some((PathBuf::from("slot.thumb.png"), 2, 2));

        clear_preview(&mut preview, &mut key);

        assert!(preview.is_none(), "the stale image must be dropped");
        assert!(key.is_none(), "the stale cache key must be dropped");
    }

    fn delete_test_store(name: &str) -> (std::path::PathBuf, Store) {
        let root = std::env::temp_dir().join(format!("start-ui-delete-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::new(&root, "GBA", "Game");
        (root, store)
    }

    #[test]
    fn slot_delete_needs_two_presses_and_removes_state_and_png() {
        let (root, store) = delete_test_store("two-press");
        store.save_state(1, b"state").unwrap();
        std::fs::write(store.thumb_path(1), b"png").unwrap();
        let t0 = Instant::now();
        let mut armed = None;

        // Primer toque:arma, pero no toca los archivos.
        assert!(!confirm_slot_delete(&store, 1, &mut armed, t0).unwrap());
        assert!(armed.is_some());
        assert!(store.state_path(1).is_file());
        assert!(store.thumb_path(1).is_file());
        assert!(delete_confirm_active(
            armed,
            t0 + Duration::from_millis(1999)
        ));

        // Segundo toque dentro de la ventana: borra .state y .png.
        assert!(
            confirm_slot_delete(&store, 1, &mut armed, t0 + Duration::from_millis(200)).unwrap()
        );
        assert!(armed.is_none());
        assert!(!store.state_path(1).is_file(), ".state must be gone");
        assert!(!store.thumb_path(1).is_file(), ".png must be gone");
        assert!(!delete_confirm_active(
            armed,
            t0 + Duration::from_millis(300)
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn slot_delete_confirmation_expires_after_two_seconds() {
        let (root, store) = delete_test_store("expiry");
        store.save_state(2, b"state").unwrap();
        let t0 = Instant::now();
        let mut armed = None;

        confirm_slot_delete(&store, 2, &mut armed, t0).unwrap();
        assert!(!delete_confirm_active(armed, t0 + DELETE_CONFIRM_WINDOW));

        // Un toque tardío rearma; no borra. El siguiente sí.
        let t1 = t0 + DELETE_CONFIRM_WINDOW;
        assert!(!confirm_slot_delete(&store, 2, &mut armed, t1).unwrap());
        assert!(
            store.state_path(2).is_file(),
            "expired confirmation must not delete"
        );
        assert!(delete_confirm_active(armed, t1));
        assert!(confirm_slot_delete(&store, 2, &mut armed, t1 + Duration::from_millis(1)).unwrap());
        assert!(!store.state_path(2).is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_slot_never_arms_delete() {
        let (root, store) = delete_test_store("empty");
        let now = Instant::now();
        let mut armed = Some(now);
        assert!(!confirm_slot_delete(&store, 3, &mut armed, now).unwrap());
        assert!(armed.is_none(), "an empty slot must not show [X] DELETE");
        assert!(!delete_confirm_active(armed, now));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rg34xx_controls_hide_analog_stick_rows_keep_buttons_remap_turbo() {
        let caps = HardwareCaps::default(); // no sticks/L3/R3 (RG34XX)
        let rows = controls_rows(&ControlValues::default(), caps, "GBA");
        let labels: Vec<&str> = rows.iter().map(|(l, _)| *l).collect();
        // analog rows hidden
        assert!(!labels.contains(&"Left Stick"));
        assert!(!labels.contains(&"Right Stick"));
        assert!(!labels.contains(&"Deadzone"));
        assert!(!labels.contains(&"L3"));
        assert!(!labels.contains(&"R3"));
        // Segmento de botones+turbos en el orden exacto exigido, contiguo:
        // 14 físicos normales + 4 Turbo independientes = 18 filas.
        assert_eq!(
            &labels[..18],
            [
                "Up", "Down", "Left", "Right", "A", "B", "X", "Y", "Turbo A", "Turbo B", "Turbo X",
                "Turbo Y", "Start", "Select", "L1", "R1", "L2", "R2",
            ]
            .as_slice()
        );
        assert_eq!(labels.last().copied(), Some("Reset Defaults"));
        assert_eq!(rows.len(), 19, "18 botones+turbos + Reset Defaults");
        // Por defecto los cuatro Turbo están en None y ningún valor de
        // fila normal es un Turbo.
        for turbo in ["Turbo A", "Turbo B", "Turbo X", "Turbo Y"] {
            let (_, value) = rows.iter().find(|(label, _)| *label == turbo).unwrap();
            assert_eq!(value, "None", "{turbo} por defecto");
        }
    }

    #[test]
    fn controls_rows_follow_detected_analog_hardware() {
        let plain = controls_rows(&ControlValues::default(), HardwareCaps::default(), "PS");
        assert!(plain
            .iter()
            .any(|(label, _)| *label == "D-Pad as Left Stick"));
        assert_eq!(
            plain.last().map(|(label, _)| *label),
            Some("Reset Defaults")
        );
        assert!(!plain
            .iter()
            .any(|(label, _)| *label == "L3" || *label == "R3"));
        assert!(!plain.iter().any(|(label, _)| *label == "Deadzone"));

        let caps = HardwareCaps {
            left_stick: true,
            right_stick: true,
            l3: true,
            r3: true,
        };
        let analog = controls_rows(&ControlValues::default(), caps, "GBA");
        assert!(analog.iter().any(|(label, _)| *label == "L3"));
        assert!(analog.iter().any(|(label, _)| *label == "R3"));
        assert!(analog.iter().any(|(label, _)| *label == "Deadzone"));
        assert!(!analog
            .iter()
            .any(|(label, _)| *label == "D-Pad as Left Stick"));
        // Con analógicos: 16 mapeos + 4 Turbo + 3 opciones de stick +
        // Reset = 24; L3/R3 van tras R2 y antes de las opciones de stick.
        assert_eq!(analog.len(), 24);
        let position = |label: &str| {
            analog
                .iter()
                .position(|(row_label, _)| *row_label == label)
                .unwrap()
        };
        assert!(position("R2") < position("L3"));
        assert!(position("L3") < position("R3"));
        assert!(position("R3") < position("Left Stick"));
        assert!(position("Deadzone") < position("Reset Defaults"));
        // PS sin analógicos: 18 botones+turbos + D-Pad + Reset = 20, con
        // D-Pad tras R2 y Reset último.
        assert_eq!(plain.len(), 20);
        let plain_position = |label: &str| {
            plain
                .iter()
                .position(|(row_label, _)| *row_label == label)
                .unwrap()
        };
        assert!(plain_position("R2") < plain_position("D-Pad as Left Stick"));
        assert!(plain_position("D-Pad as Left Stick") < plain_position("Reset Defaults"));
    }

    #[test]
    fn fast_forward_multiplies_runs_without_touching_the_pacer() {
        let ff = FfState::new(3, false);
        assert_eq!(ff.frames(), 1);
        assert!(!ff.audio);
        assert_eq!(FfState::new(0, false).speed, 1);
        assert_eq!(FfState::new(5, false).speed, 8);
        let ff = FfState {
            enabled: true,
            hold: false,
            speed: 6,
            audio: false,
        };
        assert!(ff.active());
        assert_eq!(ff.frames(), 6);
        let ff = FfState {
            enabled: false,
            hold: true,
            speed: 4,
            audio: false,
        };
        assert_eq!(ff.frames(), 4);
    }

    #[test]
    fn frame_skip_caps_at_one_consecutive_and_recovers_immediately() {
        // Simula el bucle: cada iteración decide con el `missed` del
        // swapped anterior y luego ese missed pasa a ser el previo.
        let mut state = FrameSkipState::new();
        let mut missed_prev = false;
        let mut presented = Vec::new();
        for missed in [true, true, true, true, false, true] {
            let skip = state.decide(missed_prev, false);
            presented.push(!skip);
            missed_prev = missed;
        }
        // P S P S P P: nunca dos saltos seguidos y, tras un salto, el
        // frame siguiente se presenta sí o sí aunque siga llegando missed.
        assert_eq!(presented, [true, false, true, false, true, true]);
        assert!(
            presented.windows(2).all(|pair| pair[0] || pair[1]),
            "tope de 1 frame saltado consecutivo"
        );
        assert!(presented[2], "recuperación inmediata tras el salto");
        assert!(presented[4], "recuperación inmediata tras el 2º salto");
    }

    #[test]
    fn frame_skip_never_skips_on_missed_false_or_when_suppressed() {
        let mut state = FrameSkipState::new();
        for _ in 0..8 {
            assert!(!state.decide(false, false), "missed=0 nunca salta");
        }
        // Suprimido (p. ej. FF activo): ni con missed repetido salta,
        // y el presupuesto no se consume: al dejar de suprimir, el
        // siguiente missed puede saltar una vez.
        let mut state = FrameSkipState::new();
        for _ in 0..4 {
            assert!(!state.decide(true, true));
        }
        assert!(!state.decide(false, false));
        assert!(state.decide(true, false));
        assert!(!state.decide(true, false), "sin segundo salto consecutivo");
    }

    #[test]
    fn cpu_mode_for_speed_maps_frontend_values() {
        assert_eq!(cpu_mode_for_speed(0), CpuMode::Auto);
        assert_eq!(cpu_mode_for_speed(1), CpuMode::Performance);
        assert_eq!(cpu_mode_for_speed(2), CpuMode::Powersave);
        // Valor fuera de tabla (TOML futuro): mismo fallback histórico.
        assert_eq!(cpu_mode_for_speed(99), CpuMode::Performance);
    }

    #[test]
    fn governor_reapply_needed_only_without_previous_or_on_change() {
        assert!(governor_reapply_needed(None, CpuMode::Auto));
        assert!(governor_reapply_needed(None, CpuMode::Performance));
        assert!(governor_reapply_needed(None, CpuMode::Powersave));
        assert!(!governor_reapply_needed(Some(CpuMode::Auto), CpuMode::Auto));
        assert!(!governor_reapply_needed(
            Some(CpuMode::Performance),
            CpuMode::Performance
        ));
        assert!(!governor_reapply_needed(
            Some(CpuMode::Powersave),
            CpuMode::Powersave
        ));
        assert!(governor_reapply_needed(
            Some(CpuMode::Auto),
            CpuMode::Performance
        ));
        assert!(governor_reapply_needed(
            Some(CpuMode::Performance),
            CpuMode::Powersave
        ));
    }

    #[test]
    fn thermal_check_due_only_at_or_after_the_deadline() {
        let start = Instant::now();
        let due = start + THERMAL_GUARD_INTERVAL;
        assert!(!thermal_check_due(start, due));
        assert!(!thermal_check_due(start + Duration::from_millis(1999), due));
        assert!(thermal_check_due(due, due));
        assert!(thermal_check_due(start + Duration::from_secs(5), due));
    }

    #[test]
    fn thermal_guard_applies_only_in_auto_mode() {
        assert!(thermal_guard_applies_to(CpuMode::Auto, "SNES"));
        assert!(!thermal_guard_applies_to(CpuMode::Performance, "SNES"));
        assert!(!thermal_guard_applies_to(CpuMode::Powersave, "SNES"));
        // El modo sale del mismo mapeo que siembra/aplica en vivo.
        assert!(thermal_guard_applies_to(cpu_mode_for_speed(0), "GBA"));
        assert!(!thermal_guard_applies_to(cpu_mode_for_speed(1), "GBA"));
        assert!(!thermal_guard_applies_to(cpu_mode_for_speed(2), "GBA"));
    }

    #[test]
    fn thermal_guard_never_applies_to_playstation() {
        // PS queda excluido de los caps propios (1320/1200 MHz) en
        // cualquier modo, incluido Auto elegido a mano: su perfil por
        // defecto ya es Performance y el throttling del kernel protege
        // el SoC. El resto de sistemas conserva la guardia en Auto.
        for tag in ["PS", "ps", "Ps"] {
            assert!(!thermal_guard_applies_to(CpuMode::Auto, tag));
            assert!(!thermal_guard_applies_to(CpuMode::Performance, tag));
            assert!(!thermal_guard_applies_to(CpuMode::Powersave, tag));
        }
        for tag in ["GB", "GBC", "GBA", "NES", "SNES", "SG", "MD", "XYZ"] {
            assert!(
                thermal_guard_applies_to(CpuMode::Auto, tag),
                "{tag} debe conservar la guardia en Auto"
            );
        }
    }

    #[test]
    fn startup_boost_applies_once_and_restores_at_frame_120_in_auto() {
        assert_eq!(STARTUP_BOOST_FRAMES, 120);
        let mut boost = StartupBoost::new();
        assert_eq!(
            boost.poll(0, CpuMode::Auto),
            Some(BoostAction::Apply),
            "al entrar con Auto aplica una sola vez"
        );
        for frame in 1..120 {
            assert_eq!(boost.poll(frame, CpuMode::Auto), None, "frame {frame}");
        }
        assert_eq!(boost.poll(120, CpuMode::Auto), Some(BoostAction::Restore));
        // Tras restaurar nunca se repite en la sesión.
        assert_eq!(boost.poll(121, CpuMode::Auto), None);
        assert_eq!(boost.poll(1_000, CpuMode::Auto), None);
    }

    #[test]
    fn startup_boost_never_applies_outside_auto_and_expires_at_120() {
        let mut boost = StartupBoost::new();
        assert_eq!(boost.poll(0, CpuMode::Performance), None);
        assert_eq!(boost.poll(1, CpuMode::Powersave), None);
        assert_eq!(boost.poll(119, CpuMode::Performance), None);
        // Con la ventana expirada, llegar a Auto ya no relanza nada.
        assert_eq!(boost.poll(120, CpuMode::Auto), None);
        assert_eq!(boost.poll(121, CpuMode::Auto), None);
    }

    #[test]
    fn startup_boost_applies_if_auto_arrives_within_the_window() {
        // Sesión que arranca fuera de Auto y pasa a Auto antes del
        // frame 120: aplica en ese poll y restaura al 120 igual.
        let mut boost = StartupBoost::new();
        assert_eq!(boost.poll(0, CpuMode::Performance), None);
        assert_eq!(boost.poll(5, CpuMode::Auto), Some(BoostAction::Apply));
        assert_eq!(boost.poll(6, CpuMode::Auto), None);
        assert_eq!(boost.poll(119, CpuMode::Auto), None);
        assert_eq!(boost.poll(120, CpuMode::Auto), Some(BoostAction::Restore));
        assert_eq!(boost.poll(121, CpuMode::Auto), None);
    }

    #[test]
    fn startup_boost_cancels_without_restore_when_mode_leaves_auto() {
        let mut boost = StartupBoost::new();
        assert_eq!(boost.poll(0, CpuMode::Auto), Some(BoostAction::Apply));
        assert_eq!(boost.poll(1, CpuMode::Auto), None);
        // Salir de Auto durante el boost cancela SIN restore posterior
        // (la aplicación del nuevo modo ya fijó su propio suelo).
        assert_eq!(boost.poll(2, CpuMode::Performance), None);
        // Volver a Auto tras cancelar no relanza ni restaura.
        assert_eq!(boost.poll(3, CpuMode::Auto), None);
        assert_eq!(boost.poll(119, CpuMode::Auto), None);
        assert_eq!(boost.poll(120, CpuMode::Auto), None);
        assert_eq!(boost.poll(121, CpuMode::Auto), None);
    }

    #[test]
    fn turbo_period_for_option_maps_core_frames_with_limits() {
        let frame = Duration::from_micros(16_667);
        // 6 frames a ~60 Hz = 100 ms; 4 frames = 4× la duración nominal.
        assert_eq!(
            turbo_period_for_option("fceumm_turbo_delay", "6", frame),
            Some(frame * 6)
        );
        assert_eq!(
            turbo_period_for_option("gambatte_turbo_period", "4", frame),
            Some(frame * 4)
        );
        // Claves ajenas, cero o no numéricas: sin cambio de periodo.
        assert_eq!(turbo_period_for_option("fceumm_region", "6", frame), None);
        assert_eq!(
            turbo_period_for_option("fceumm_turbo_delay", "0", frame),
            None
        );
        assert_eq!(
            turbo_period_for_option("fceumm_turbo_delay", "auto", frame),
            None
        );
        // Techo de seguridad: valores extremos se acotan a 1 s.
        assert_eq!(
            turbo_period_for_option("fceumm_turbo_delay", "9999", frame),
            Some(Duration::from_secs(1))
        );
        // Duración nominal cero: sin mapeo (sin división por cero).
        assert_eq!(
            turbo_period_for_option("fceumm_turbo_delay", "6", Duration::ZERO),
            None
        );
    }

    #[test]
    fn volume_buttons_repeat_every_90ms_and_stop_at_the_limits() {
        // Ambos botones de volumen son repetibles al mantenerlos, con la
        // cadencia propia de volumen (90 ms) frente a la de menú (140 ms).
        assert!(is_repeatable(Button::VolumeUp));
        assert!(is_repeatable(Button::VolumeDown));
        assert_eq!(
            repeat_step_duration(Button::VolumeUp),
            Duration::from_millis(90)
        );
        assert_eq!(
            repeat_step_duration(Button::VolumeDown),
            Duration::from_millis(90)
        );
        assert_eq!(repeat_step_duration(Button::Down), REPEAT_NEXT);
        assert_eq!(VOLUME_REPEAT_NEXT, start_core::input::VOLUME_REPEAT_RATE);
        assert_eq!(REPEAT_FIRST, Duration::from_millis(300));

        // Paso solo si hay margen; en el tope devuelve None (el bucle
        // libera el Repeat y la repetición se detiene hasta soltar).
        assert_eq!(volume_repeat_step(Button::VolumeUp, 12), Some(1));
        assert_eq!(volume_repeat_step(Button::VolumeUp, MAX_VOLUME), None);
        assert_eq!(volume_repeat_step(Button::VolumeDown, 12), Some(-1));
        assert_eq!(volume_repeat_step(Button::VolumeDown, 0), None);
        assert_eq!(volume_repeat_step(Button::Up, 12), None);

        // Línea temporal con el mismo Repeat del bucle: primer paso a los
        // 300 ms y después cada 90 ms mientras el botón sigue pulsado.
        let t0 = Instant::now();
        let mut repeat = Repeat {
            button: Button::VolumeUp,
            next: t0 + REPEAT_FIRST,
            step: repeat_step_duration(Button::VolumeUp),
        };
        assert!(t0 + Duration::from_millis(299) < repeat.next);
        let first = t0 + Duration::from_millis(300);
        assert!(first >= repeat.next);
        repeat.next = first + repeat.step;
        let second = first + Duration::from_millis(90);
        assert!(second >= repeat.next);
        assert_eq!(repeat.next, second);
    }

    #[test]
    fn startup_boost_uses_the_same_cpu_speed_mapping_as_live_apply() {
        let mut boost = StartupBoost::new();
        assert_eq!(
            boost.poll(0, cpu_mode_for_speed(0)),
            Some(BoostAction::Apply)
        );
        let mut boost = StartupBoost::new();
        assert_eq!(boost.poll(0, cpu_mode_for_speed(1)), None);
        assert_eq!(boost.poll(0, cpu_mode_for_speed(2)), None);
    }

    #[test]
    fn startup_boost_activates_for_every_seeded_system_in_auto() {
        // La siembra (`defaults_for`) da cpu_speed 0 (Auto) en todos los
        // sistemas salvo PS (Performance), y con Auto el boost aplica en
        // el frame 0 y restaura al 120 igual que el test agnóstico
        // anterior (`poll` solo recibe el modo).
        for tag in ["GB", "GBC", "GBA", "NES", "SNES", "SG"] {
            let seeded_speed = OptionsConfig::defaults_for(tag).frontend.cpu_speed;
            assert_eq!(seeded_speed, 0, "{tag} debe sembrar Auto");
            let mode = cpu_mode_for_speed(seeded_speed);
            assert_eq!(mode, CpuMode::Auto, "{tag} debe resolver a Auto");
            let mut boost = StartupBoost::new();
            assert_eq!(
                boost.poll(0, mode),
                Some(BoostAction::Apply),
                "{tag}: el boost debe aplicar en Auto"
            );
            assert_eq!(boost.poll(1, mode), None, "{tag}: sin reaplicar");
            assert_eq!(
                boost.poll(STARTUP_BOOST_FRAMES, mode),
                Some(BoostAction::Restore),
                "{tag}: el boost debe restaurar al frame 120"
            );
        }
        // PS siembra Performance: sin startup boost (solo Auto) y con el
        // gobernador ya clavado al máximo desde `apply_frontend_live`.
        let ps_mode = cpu_mode_for_speed(OptionsConfig::defaults_for("PS").frontend.cpu_speed);
        assert_eq!(ps_mode, CpuMode::Performance);
        let mut boost = StartupBoost::new();
        assert_eq!(boost.poll(0, ps_mode), None);
    }

    #[test]
    fn startup_diag_fires_once_at_frames_32_and_120_with_segment_deltas() {
        assert_eq!(STARTUP_DIAG_FIRST_FRAME, 32);
        assert_eq!(STARTUP_DIAG_SECOND_FRAME, 120);
        // Línea base en (5, 7): el frame 32 mide desde ahí y el 120
        // desde los valores de la línea del 32.
        let mut diag = StartupDiag::new(5, 7);
        let mut fired: Vec<(u64, (u64, u64))> = Vec::new();
        for frame in 0..200u64 {
            // Contadores crecientes: underruns = frame+5, overruns = 2*frame+7
            // (en el 32 valen 37/71; en el 120, 125/247).
            let under = frame + 5;
            let over = frame * 2 + 7;
            if let Some(deltas) = diag.poll(frame, under, over) {
                fired.push((frame, deltas));
            }
        }
        assert_eq!(
            fired,
            [(32, (32, 64)), (120, (88, 176))],
            "solo dispara en 32/120, una vez cada uno; deltas por segmento"
        );
        // Una segunda llamada en el mismo frame no vuelve a emitir.
        assert!(!diag.due(32));
        assert!(!diag.due(120));
        assert_eq!(diag.poll(32, 999, 999), None);
        assert_eq!(diag.poll(120, 999, 999), None);
        assert!(!diag.due(31) && !diag.due(33) && !diag.due(119) && !diag.due(121));
    }

    #[test]
    fn perf_context_fields_are_parseable_and_tolerate_missing_sensors() {
        // Formato estable: dos pares clave=valor separados por un
        // espacio inicial, listos para `grep`/parseo de log.
        assert_eq!(
            freq_temp_fields(1_512_000, Some(48_000)),
            " cur_freq=1512000 temp_mc=48000"
        );
        // Lectura fallida: centinela -1 en ambos, nunca pánico.
        assert_eq!(freq_temp_fields(-1, None), " cur_freq=-1 temp_mc=-1");
        for (field, key) in [
            (freq_temp_fields(1_008_000, None), "cur_freq"),
            (freq_temp_fields(1_008_000, Some(52_500)), "temp_mc"),
        ] {
            assert!(
                field
                    .split(' ')
                    .any(|pair| pair.starts_with(&format!("{key}="))),
                "{field} debe contener {key}="
            );
        }
    }

    #[test]
    fn startup_diag_delta_saturates_when_counters_reset() {
        // Delta puro con saturación ante reset (actual < previous).
        assert_eq!(startup_diag_delta(10, 3), 7);
        assert_eq!(startup_diag_delta(3, 10), 0);
        assert_eq!(startup_diag_delta(0, 0), 0);
        // Reset entre la línea base y el frame 32: delta 0 en ese
        // contador; en el 120, otro reset vuelve a saturar a 0.
        let mut diag = StartupDiag::new(100, 100);
        assert_eq!(diag.poll(32, 10, 150), Some((0, 50)));
        assert_eq!(diag.poll(120, 5, 140), Some((0, 0)));
        // `reset_baseline` recaptura la referencia y rearma emisiones.
        diag.reset_baseline(100, 100);
        assert!(diag.due(32));
        assert_eq!(diag.poll(32, 110, 90), Some((10, 0)));
    }

    #[test]
    fn exit_elapsed_ms_measures_from_the_chord() {
        let chord = Instant::now();
        assert_eq!(exit_elapsed_ms(chord, chord), 0);
        assert_eq!(
            exit_elapsed_ms(chord, chord + Duration::from_millis(1500)),
            1500
        );
        // Reloj posterior imposible en la práctica: saturación a 0.
        assert_eq!(exit_elapsed_ms(chord + Duration::from_secs(1), chord), 0);
    }

    #[test]
    fn cheats_rows_cover_empty_and_loaded_states() {
        let (labels, values) = cheats_rows(&CheatFile::default());
        assert_eq!(labels, vec![CHEATS_EMPTY_LABEL.to_owned()]);
        assert!(values.is_empty());

        let file = CheatFile {
            cheats: vec![Cheat {
                description: "Infinite lives".to_owned(),
                enabled: true,
                ..Cheat::default()
            }],
            path: None,
        };
        let (labels, values) = cheats_rows(&file);
        assert_eq!(labels, vec!["Infinite lives".to_owned()]);
        assert_eq!(values, vec![VALUE_ON.to_owned()]);
    }

    #[test]
    fn exit_marker_clears_on_voluntary_quit_even_when_save_fails() {
        assert_eq!(exit_marker_action(true, true), ExitMarkerAction::Clear);
        assert_eq!(exit_marker_action(true, false), ExitMarkerAction::Clear);
        assert_eq!(exit_marker_action(false, true), ExitMarkerAction::Write);
        assert_eq!(exit_marker_action(false, false), ExitMarkerAction::Keep);
    }

    #[test]
    fn auto_resume_attempts_roundtrip_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(read_auto_resume_attempts(root), 0);
        assert_eq!(bump_auto_resume_attempts(root), 1);
        assert_eq!(bump_auto_resume_attempts(root), 2);
        assert_eq!(read_auto_resume_attempts(root), AUTO_RESUME_MAX_ATTEMPTS);
        clear_auto_resume_attempts(root);
        assert_eq!(read_auto_resume_attempts(root), 0);
        assert!(!auto_resume_attempts_path(root).exists());
    }

    #[test]
    fn validate_auto_resume_requires_rom_and_state() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rom = root.join("Game.gba");
        // Sin ROM ni estado: inválido.
        assert!(!validate_auto_resume(root, "GBA", &rom));
        // ROM presente pero sin resume.state: inválido.
        std::fs::write(&rom, b"rom").unwrap();
        assert!(!validate_auto_resume(root, "GBA", &rom));
        // Estado presente pero vacío (0 bytes): inválido.
        let state = Store::resume_state_path(root, "GBA", &rom);
        std::fs::create_dir_all(state.parent().unwrap()).unwrap();
        std::fs::write(&state, b"").unwrap();
        assert!(!validate_auto_resume(root, "GBA", &rom));
        // Estado con contenido: válido.
        std::fs::write(&state, b"state").unwrap();
        assert!(validate_auto_resume(root, "GBA", &rom));
        // clear_auto_resume borra el marcador de disco.
        write_auto_resume(root, "GBA", &rom);
        assert!(auto_resume_path(root).is_file());
        clear_auto_resume(root);
        assert!(!auto_resume_path(root).exists());
    }

    #[test]
    fn controls_rows_hide_stick_buttons_without_analog_axes() {
        let caps = HardwareCaps {
            left_stick: false,
            right_stick: false,
            l3: true,
            r3: true,
        };
        let rows = controls_rows(&ControlValues::default(), caps, "GBA");
        // Sin ejes analógicos (RG34XX): L3/R3 ocultos aunque el driver
        // anuncie los botones; quedan los 14 físicos reales, las 4 filas
        // Turbo independientes y Reset. Ningún valor de fila normal es
        // un Turbo por defecto.
        assert!(!rows.iter().any(|(label, _)| *label == "L3"));
        assert!(!rows.iter().any(|(label, _)| *label == "R3"));
        assert!(!rows.iter().any(|(label, _)| *label == "Deadzone"));
        assert!(!rows.iter().any(|(label, _)| *label == "Left Stick"));
        assert!(!rows.iter().any(|(label, _)| *label == "Right Stick"));
        for turbo in ["Turbo A", "Turbo B", "Turbo X", "Turbo Y"] {
            assert!(
                rows.iter()
                    .any(|(label, value)| *label == turbo && value == "None"),
                "fila independiente {turbo} en None por defecto"
            );
            assert!(
                !rows.iter().any(|(label, value)| {
                    !["Turbo A", "Turbo B", "Turbo X", "Turbo Y"].contains(label) && value == turbo
                }),
                "por defecto ninguna fila normal vale {turbo}"
            );
        }
        assert_eq!(rows.len(), 19, "14 físicos + 4 Turbo + Reset Defaults");
    }

    #[test]
    fn dpad_as_left_stick_row_only_on_ps() {
        let caps = HardwareCaps::default(); // sin analógicos (RG34XX)
        let controls = ControlValues {
            dpad_as_left_stick: true,
            ..ControlValues::default()
        };
        for tag in ["GB", "GBC", "GBA", "NES", "SNES", "SG"] {
            let rows = controls_rows(&controls, caps, tag);
            assert!(
                !rows
                    .iter()
                    .any(|(label, _)| *label == "D-Pad as Left Stick"),
                "{tag} oculta la fila"
            );
        }
        let rows = controls_rows(&controls, caps, "PS");
        assert!(
            rows.iter()
                .any(|(label, value)| *label == "D-Pad as Left Stick" && value == "On"),
            "PS muestra la fila"
        );
        // Con sticks físicos la fila tampoco aparece (está Left Stick).
        let analog = HardwareCaps {
            left_stick: true,
            ..HardwareCaps::default()
        };
        let rows = controls_rows(&controls, analog, "PS");
        assert!(!rows
            .iter()
            .any(|(label, _)| *label == "D-Pad as Left Stick"));
        assert!(rows.iter().any(|(label, _)| *label == "Left Stick"));
    }

    #[test]
    fn controls_rows_show_turbo_as_assignable_target_values() {
        let caps = HardwareCaps::default();
        // Modelo independiente: Turbo A disparado por R2 y Turbo B por
        // L1 en los campos trigger; los mapeos normales de R2/L1 quedan
        // intactos (siguen valiendo R2/L1 en su propia fila).
        let mut controls = ControlValues {
            turbo_a: Some(Button::R2),
            turbo_b: Some(Button::L1),
            ..ControlValues::default()
        };
        let rows = controls_rows(&controls, caps, "GBA");
        let value_of = |label: &str| {
            rows.iter()
                .find(|(row_label, _)| *row_label == label)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(value_of("Turbo A"), Some("R2"));
        assert_eq!(value_of("Turbo B"), Some("L1"));
        assert_eq!(value_of("Turbo X"), Some("None"));
        assert_eq!(value_of("Turbo Y"), Some("None"));
        assert_eq!(value_of("R2"), Some("R2"));
        assert_eq!(value_of("L1"), Some("L1"));
        assert!(!cycle_control_option(&mut controls, "Turbo A", 1));
        assert_eq!(rows.len(), 19, "14 físicos + 4 Turbo + Reset Defaults");
    }

    #[test]
    fn controls_handler_normal_rows_never_cycle_to_turbo_values() {
        // Fila A (índice de fila 4): ◀/▶ solo produce destinos normales.
        let mut ui = make_test_ui(5);
        let mut pad = Pad::empty();
        pad.set_controls(ControlValues::default());
        refresh_controls(&mut ui, &pad);
        ui.controls_selected = 4;
        assert_eq!(ui.controls[4].0, "A");
        let now = Instant::now();
        let sdcard = std::path::Path::new("/tmp");
        for _ in 0..15 {
            handle_controls_action(Button::Right, &mut ui, &mut pad, now, sdcard, "GBA").unwrap();
            let logical = pad.controls().mappings[0].logical;
            assert!(!logical.is_turbo(), "ciclo normal sin Turbo: {logical:?}");
            assert!(
                !ui.controls[4].1.starts_with("Turbo"),
                "valor visible sin Turbo: {}",
                ui.controls[4].1
            );
        }
        // 15 pasos en un ciclo de 15 vuelven a A.
        assert_eq!(
            pad.controls().mappings[0].logical,
            crate::input::BindTarget::A
        );
        // X en fila normal sigue alternando el modificador.
        handle_controls_action(Button::X, &mut ui, &mut pad, now, sdcard, "GBA").unwrap();
        assert!(pad.controls().mappings[0].modifier);
        handle_controls_action(Button::X, &mut ui, &mut pad, now, sdcard, "GBA").unwrap();
        assert!(!pad.controls().mappings[0].modifier);
    }

    #[test]
    fn controls_handler_turbo_row_cycles_trigger_and_deduplicates() {
        let mut ui = make_test_ui(5);
        let mut pad = Pad::empty();
        pad.set_controls(ControlValues::default());
        refresh_controls(&mut ui, &pad);
        let now = Instant::now();
        let sdcard = std::path::Path::new("/tmp");

        // Turbo A (índice de fila 8): ▶ desde None -> A -> B.
        ui.controls_selected = 8;
        assert_eq!(ui.controls[8].0, "Turbo A");
        handle_controls_action(Button::Right, &mut ui, &mut pad, now, sdcard, "GBA").unwrap();
        assert_eq!(pad.controls().turbo_a, Some(Button::A));
        handle_controls_action(Button::Right, &mut ui, &mut pad, now, sdcard, "GBA").unwrap();
        assert_eq!(pad.controls().turbo_a, Some(Button::B));
        // X en fila Turbo: no-op (ni trigger ni modificadores cambian).
        handle_controls_action(Button::X, &mut ui, &mut pad, now, sdcard, "GBA").unwrap();
        assert_eq!(pad.controls().turbo_a, Some(Button::B));
        assert!(pad.controls().mappings.iter().all(|m| !m.modifier));

        // Turbo B (índice 9): asignarle también B limpia Turbo A.
        ui.controls_selected = 9;
        assert_eq!(ui.controls[9].0, "Turbo B");
        handle_controls_action(Button::Right, &mut ui, &mut pad, now, sdcard, "GBA").unwrap();
        handle_controls_action(Button::Right, &mut ui, &mut pad, now, sdcard, "GBA").unwrap();
        assert_eq!(pad.controls().turbo_b, Some(Button::B));
        assert_eq!(pad.controls().turbo_a, None);
        let value_of = |label: &str| {
            ui.controls
                .iter()
                .find(|(row_label, _)| *row_label == label)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(value_of("Turbo A").as_deref(), Some("None"));
        assert_eq!(value_of("Turbo B").as_deref(), Some("B"));

        // ◀ desde None envuelve al último disparador (Right) y A/R2
        // siguen capturando como antes (handler A en fila Turbo).
        ui.controls_selected = 11;
        assert_eq!(ui.controls[11].0, "Turbo Y");
        handle_controls_action(Button::Left, &mut ui, &mut pad, now, sdcard, "GBA").unwrap();
        assert_eq!(pad.controls().turbo_y, Some(Button::Right));
        handle_controls_action(Button::A, &mut ui, &mut pad, now, sdcard, "GBA").unwrap();
        assert!(ui.capturing);
    }

    #[test]
    fn controls_capture_assigns_turbo_trigger_without_swapping_normals() {
        use crate::input::BindTarget;

        let mut controls = ControlValues {
            turbo_b: Some(Button::R2),
            ..ControlValues::default()
        };
        // Captura en fila Turbo A pulsando R2: A lo reclama y B se limpia;
        // ningún mapeo normal cambia (R2 sigue -> R2).
        assert!(apply_controls_capture(
            &mut controls,
            ControlRowKind::Turbo(TurboKind::A),
            Button::R2,
        ));
        assert_eq!(controls.turbo_a, Some(Button::R2));
        assert_eq!(controls.turbo_b, None);
        assert_eq!(controls.mappings[7].logical, BindTarget::R2);
        // Físico fuera de la lista permitida (L3): sin asignación.
        assert!(!apply_controls_capture(
            &mut controls,
            ControlRowKind::Turbo(TurboKind::A),
            Button::L3,
        ));
        assert_eq!(controls.turbo_a, Some(Button::R2));

        // Fila normal: el intercambio histórico se conserva (A<->B).
        let mut controls = ControlValues::default();
        assert!(apply_controls_capture(
            &mut controls,
            ControlRowKind::Mapping(0), // fila A
            Button::B,
        ));
        assert_eq!(controls.mappings[0].logical, BindTarget::B);
        assert_eq!(controls.mappings[1].logical, BindTarget::A);
        assert_eq!(controls.turbo_triggers(), [None, None, None, None]);
    }

    #[test]
    fn suppressed_physical_does_not_satisfy_shortcut_press() {
        // El detector de combos de sesión consume eventos crudos, no la
        // máscara del Pad: la garantía se prueba en el helper puro que el
        // bucle consulta antes de `combos.process` (y en la repetición).
        let mut pad = Pad::empty();
        pad.apply_event(Button::R1, true);
        assert!(pad.mask().has(ButtonMask::R));
        pad.swallow_held_on_resume();
        // Nivel Pad: el bit lógico de R1 ya no llega al core...
        assert!(!pad.mask().has(ButtonMask::R));
        // ...y su flanco de bajada no puede disparar un atajo (p. ej. el
        // `M + R1` de Save State por defecto), aunque siga pulsado.
        assert!(shortcut_press_blocked(&pad, Button::R1, true));
        // La liberación no se bloquea: limpia consumidos/Hold y el bit.
        assert!(!shortcut_press_blocked(&pad, Button::R1, false));
        // Un físico no suprimido no se ve afectado.
        assert!(!shortcut_press_blocked(&pad, Button::A, true));
        // Al soltar, el bit se limpia y la siguiente pulsación pasa.
        pad.apply_event(Button::R1, false);
        assert!(!shortcut_press_blocked(&pad, Button::R1, true));
        pad.apply_event(Button::R1, true);
        assert!(!shortcut_press_blocked(&pad, Button::R1, true));
        assert!(pad.mask().has(ButtonMask::R));
    }

    fn make_test_ui(brightness: u8) -> Ui {
        use start_platform::hal::MockHal;

        let mut hal: Box<dyn Hal> = Box::new(MockHal::new());
        hal.set_brightness(brightness).unwrap();
        Ui {
            menu: false,
            selected: 0,
            slot: 1,
            status: hal.snapshot(),
            osd: Osd::default(),
            hal,
            next_status: Instant::now() + STATUS_INTERVAL,
            message: None,
            message_until: Instant::now(),
            settings_mode: false,
            settings_selected: 0,
            controls_mode: false,
            controls_selected: 0,
            capturing: false,
            controls: controls_rows(&ControlValues::default(), HardwareCaps::default(), ""),
            preview_key: None,
            preview: None,
            delete_armed: None,
            power_modal: None,
            power_countdown: None,
            suspended: false,
            power_down_at_suspend: false,
            resume_tick: None,
            screen_timeout: ScreenTimeout::OneMin,
            saturation: 0,
            contrast: 0,
            last_input_at: Instant::now(),
            menu_backdrop: Vec::new(),
            menu_prefs: None,
            options: InGameOptionsState::default(),
            frontend: FrontendValues::default(),
            bezel: None,
            system_tag: String::new(),
            screenshot_job: None,
            screenshot_pill: None,
            screenshot_pill_seq: 0,
            overlay_entries: Vec::new(),
            shortcuts: ShortcutValues::default(),
            cheats: CheatFile::default(),
            shaders: ShaderState::default(),
            shader_entries: Vec::new(),
            settings_dirty: false,
            settings_persist_tx: None,
            settings_worker: None,
            hw_tx: None,
            shader_preset: ShaderPreset::default(),
            game_led: true,
            led_enabled: None,
        }
    }

    #[test]
    fn hw_level_requests_coalesce_to_last_per_kind() {
        use super::HwLevelRequest::{Brightness, Volume};
        assert_eq!(coalesce_hw_requests([]), (None, None));
        assert_eq!(
            coalesce_hw_requests([Volume(5), Brightness(7), Volume(9), Brightness(3)]),
            (Some(9), Some(3))
        );
        assert_eq!(coalesce_hw_requests([Brightness(10)]), (None, Some(10)));
    }

    #[test]
    fn settings_persist_worker_saves_patch_off_the_game_loop() {
        // El parche viaja por el canal y el hilo escritor lo guarda tras
        // cerrar el emisor (flush de salida): ningún fsync en el bucle.
        let dir = tempfile::tempdir().unwrap();
        let (tx, handle) = spawn_settings_persist_worker();
        tx.send((7, 20, 50, dir.path().to_path_buf())).unwrap();
        drop(tx);
        handle.join().unwrap();
        let saved = UserSettings::load(dir.path()).unwrap();
        assert_eq!(saved.brightness, 7);
        assert_eq!(saved.volume, 20);
        assert_eq!(saved.color_temperature, 50);
    }

    #[test]
    fn resume_save_worker_writes_files_then_clears_marker() {
        // Sin guardado pendiente, el flush es inmediato.
        assert!(flush_pending_saves(Duration::from_millis(1)));

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let store = Store::new(&root, "PS", "Mega Man X4");
        write_auto_resume(&root, "PS", Path::new("/roms/Mega Man X4.chd"));
        assert!(auto_resume_path(&root).exists());

        let captured = crate::emu::CapturedResume {
            sram: Some(vec![7u8; 16]),
            rtc: None,
            state: Ok(vec![9u8; 64]),
            thumbnail: (vec![0u32; 320 * 240], 320, 240, 4.0 / 3.0),
        };
        let options_save = PendingOptionsSave {
            config: OptionsConfig {
                frontend: FrontendValues::default(),
                core: [("fceumm_turbo_delay".to_owned(), "5".to_owned())].into(),
                shaders: ShaderState::default(),
                cheats: CheatState::from_file(&CheatFile::default()),
                controls: ControlValues::default(),
                shortcuts: ShortcutValues::default(),
                save_changes: crate::options::SaveChangesState {
                    last_action: "Save for console".to_owned(),
                },
            },
            userdata: root.clone(),
            system: "PS".to_string(),
            core_tag: "pcsx_rearmed".to_string(),
            game_stem: "Mega Man X4".to_string(),
            to_game: false,
        };
        spawn_resume_save_worker(
            captured,
            store.clone(),
            true,
            root.clone(),
            "PS".to_string(),
            PathBuf::from("/roms/Mega Man X4.chd"),
            Some(options_save),
            Instant::now(),
        );

        assert!(flush_pending_saves(Duration::from_secs(15)));
        assert_eq!(std::fs::read(store.state_path(0)).unwrap(), vec![9u8; 64]);
        assert_eq!(std::fs::read(store.sram_path()).unwrap(), vec![7u8; 16]);
        assert!(
            !auto_resume_path(&root).exists(),
            "la salida voluntaria limpia el marcador tras escribir"
        );
        let console_toml = root
            .join("options")
            .join("PS-pcsx_rearmed")
            .join("console.toml");
        let text = std::fs::read_to_string(&console_toml).unwrap();
        assert!(
            text.contains("fceumm_turbo_delay = \"5\""),
            "el auto-guardado persiste las opciones del core: {text}"
        );
    }

    struct ThumbFakeCore {
        frame: Vec<u32>,
        aspect: f32,
    }

    impl RetroCore for ThumbFakeCore {
        fn load(&mut self, _rom: &Path) -> Result<(), crate::core::CoreError> {
            Ok(())
        }
        fn reset(&mut self) {}
        fn run_frame(&mut self, _input: ButtonMask) {}
        fn set_input(&mut self, _port: u8, _input: ButtonMask) {}
        fn set_option(&mut self, _key: &str, _value: &str) {}
        fn video(&self) -> (&[u32], u32, u32) {
            (&self.frame, 256, 240)
        }
        fn geometry(&self) -> crate::core::Geometry {
            crate::core::Geometry {
                base_width: 256,
                base_height: 240,
                max_width: 256,
                max_height: 240,
                aspect_ratio: self.aspect,
            }
        }
        fn av_info(&self) -> crate::core::AvInfo {
            crate::core::AvInfo::default()
        }
        fn take_audio(&mut self) -> Vec<i16> {
            Vec::new()
        }
        fn serialize(&mut self) -> Result<Vec<u8>, crate::core::CoreError> {
            Ok(vec![1])
        }
        fn unserialize(&mut self, _state: &[u8]) -> Result<(), crate::core::CoreError> {
            Ok(())
        }
        fn save_ram(&mut self) -> Option<Vec<u8>> {
            Some(vec![7, 8])
        }
        fn load_save_ram(&mut self, _data: &[u8]) -> Result<(), crate::core::CoreError> {
            Ok(())
        }
    }

    #[test]
    fn compose_thumbnail_frame_includes_game_and_bezel_without_osd() {
        let game = Color::rgb(0x10, 0x20, 0x30).0;
        let core = ThumbFakeCore {
            frame: vec![game; 256 * 240],
            aspect: 8.0 / 7.0,
        };
        let mut ui = make_test_ui(50);
        // Bezel 720×480 en BGRA con un solo píxel rojo opaco en (10,10).
        let mut bezel_rgba = vec![0u8; 720 * 480 * 4];
        let at = (10 * 720 + 10) * 4;
        bezel_rgba[at + 2] = 255;
        bezel_rgba[at + 3] = 255;
        ui.bezel = Some(crate::options::BezelImage {
            path: PathBuf::from("bezel.png"),
            rgba: bezel_rgba,
        });
        ui.osd.show(OsdKind::Volume, 80, Instant::now());

        let (pixels, w, h, aspect) = compose_thumbnail_frame(&core, &ui).unwrap();
        assert_eq!((w, h), (720, 480));
        assert!((aspect - 1.5).abs() < 1e-6);
        let px = |x: usize, y: usize| pixels[y * 720 + x];
        assert_eq!(px(360, 240), game, "gameplay en el centro, sin deformar");
        assert_eq!(
            px(10, 10),
            Color::rgb(0xFF, 0x00, 0x00).0,
            "el bezel del usuario se compone encima"
        );
        assert_eq!(px(0, 0), Color::BLACK.0, "pillarbox del aspecto 8:7");
    }

    #[test]
    fn quick_exit_clears_every_osd_pill_immediately() {
        // Simula el instante previo a una salida rápida (M+Y): píldora de
        // volumen visible y píldora de captura activa. Al prepararse la
        // salida, ambas deben desaparecer en el acto (sin esperar TTL).
        let mut ui = make_test_ui(50);
        let now = Instant::now();
        ui.osd.show(OsdKind::Volume, 55, now);
        ui.set_message("Guardando...", now);
        ui.screenshot_pill = Some(ScreenshotPillState {
            until: now + Duration::from_secs(2),
            base_rgba: vec![0; 4],
            x: 0,
            y: 0,
            w: 1,
            h: 1,
            last_alpha: 255,
            id_base: 1,
        });
        assert_eq!(ui.osd.visible(now), Some((OsdKind::Volume, 55)));
        assert!(ui.screenshot_pill.is_some());
        assert!(ui.message.is_some());

        clear_osds_for_exit(&mut ui, now);

        assert_eq!(ui.osd.visible(now), None);
        assert_eq!(ui.osd.message(now), None);
        assert!(ui.screenshot_pill.is_none());
        assert!(ui.message.is_none());
    }

    #[test]
    fn work_led_rule_covers_charging_and_low_battery() {
        // Preferencia encendida: siempre encendido.
        assert!(should_enable_work_led(true, false, Some(85)));
        assert!(should_enable_work_led(true, false, Some(10)));
        // Preferencia apagada: cargando siempre enciende.
        assert!(should_enable_work_led(false, true, Some(85)));
        assert!(should_enable_work_led(false, true, Some(50)));
        // Preferencia apagada, sin cargar: < 20 % enciende; >= 20 % no.
        assert!(should_enable_work_led(false, false, Some(19)));
        assert!(should_enable_work_led(false, false, Some(0)));
        assert!(!should_enable_work_led(false, false, Some(20)));
        assert!(!should_enable_work_led(false, false, Some(85)));
        // Porcentaje desconocido no fuerza el encendido.
        assert!(!should_enable_work_led(false, false, None));
        assert!(should_enable_work_led(false, true, None));
    }

    #[test]
    fn synced_brightness_is_preserved_and_menu_up_does_not_jump_to_80_percent() {
        let mut ui = make_test_ui(2);
        let now = Instant::now();
        let userdata = Path::new("/tmp/start-ui-test-userdata");
        let mut gpu = None;

        // Simulate init sync as session::run does after Ui::new.
        ui.status.brightness = 2;
        ui.hal.set_brightness(2).unwrap();

        // Ui::refresh must preserve session-owned brightness, not stale HAL defaults.
        ui.next_status = now;
        ui.refresh(now);
        assert_eq!(ui.status.brightness, 2);

        apply_menu_combo(&mut ui, Button::Up, now, userdata, &mut gpu);

        assert_eq!(ui.status.brightness, 3);
        assert_eq!(
            (ui.status.brightness as u16 * 100 / BRIGHTNESS_MAX as u16) as u8,
            30
        );
        assert_ne!(
            (ui.status.brightness as u16 * 100 / BRIGHTNESS_MAX as u16) as u8,
            80
        );
    }
}
