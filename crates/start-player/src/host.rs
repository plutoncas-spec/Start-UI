//! Host libretro: callbacks, guardia RAII `Active` y ciclo de vida del core.
//!
//! libretro no pasa `userdata` en sus callbacks; el puntero activo se guarda
//! en un `thread_local!` y se vincula sólo mientras se llama al core.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::{c_char, c_uint, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::Duration;

use libloading::Library;

use crate::audio::{
    drc_target, primed_after_push, resample_and_push_level_primed, Resampler, Sink, OUTPUT_HZ,
};
use crate::core::{AvInfo, ButtonMask, CoreError, Geometry, PixelFormat, RetroCore};
use crate::drc::Level;
use crate::ffi::{
    self, Api, AudioBufferStatusCallback, AudioBufferStatusFn, ControllerInfo,
    CoreOptionDefinition, CoreOptionDisplay, CoreOptionV2Category, CoreOptionV2Definition,
    CoreOptionsIntl, CoreOptionsUpdateDisplayCallback, CoreOptionsUpdateDisplayCallbackFn,
    CoreOptionsV2, CoreOptionsV2Intl, DiskControlExtInterface, DiskControlInterface, GameGeometry,
    GameInfo, LogCallback, Message, RumbleInterface, SystemAvInfo, Variable,
};
use crate::options::{legacy_codes, Cheat, CoreCategory, CoreOption, CoreOptionTable};

static LIVE: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ACTIVE: Cell<*mut Host> = const { Cell::new(ptr::null_mut()) };
}

/// Vincula `host` con los callbacks del hilo actual y lo desvincula al caer.
struct Active;

impl Active {
    /// # Safety
    ///
    /// `host` debe apuntar a un `Host` vivo durante toda la llamada al core.
    unsafe fn new(host: *mut Host) -> Self {
        ACTIVE.with(|slot| slot.set(host));
        Self
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        ACTIVE.with(|slot| slot.set(ptr::null_mut()));
    }
}

fn with_host<R>(f: impl FnOnce(&mut Host) -> R) -> Option<R> {
    ACTIVE.with(|slot| {
        let host = slot.get();
        if host.is_null() {
            None
        } else {
            Some(f(unsafe { &mut *host }))
        }
    })
}

/// Directorios por convención Start-UI: BIOS en `Bios` o en `.system/h700/bios`.
pub fn default_dirs(sdcard: &Path) -> (PathBuf, PathBuf) {
    let bios = sdcard.join("Bios");
    let system = if bios.is_dir() {
        bios
    } else {
        sdcard.join(".system/h700/bios")
    };
    (system, sdcard.join("Saves"))
}

/// Fuerza encolada por el core: la última llamada a `set_rumble_state`
/// gana siempre, sin filtrar por puerto ni efecto (STRONG/WEAK), igual
/// que `VIB_setStrength(strength)` de NextUI ignorando sus otros args.
static QUEUED_STRENGTH: AtomicU16 = AtomicU16::new(0);

/// `retro_rumble_interface.set_rumble_state` real: encola la fuerza y
/// acepta (el hilo `RumbleSync` la aplica al motor físico como el
/// `VIB_thread` de NextUI).
unsafe extern "C" fn core_set_rumble_state(_port: c_uint, _effect: c_uint, strength: u16) -> bool {
    QUEUED_STRENGTH.store(strength, Ordering::Relaxed);
    true
}

/// Ticks que el paso a `0` se pospone antes de aplicar (anti-vacilación
/// 0↔valor del motor, que no tolera ese parpadeo). Igual que
/// `DEFER_FRAMES` en el `VIB_thread` de NextUI.
const RUMBLE_DEFER_FRAMES: u16 = 3;

/// Un tick del hilo de vibración, regla exacta de `VIB_thread` (NextUI):
/// si `queued != applied`, aplicar el nuevo valor — salvo pasar a `0`,
/// que se difiere hasta `RUMBLE_DEFER_FRAMES` ticks. Devuelve
/// `(applied', defer', motor)`; `motor = Some(on)` solo cuando hay que
/// escribir al nodo físico (umbral `strength > 0` de `PLAT_setRumble`).
pub fn rumble_tick(applied: u16, queued: u16, defer: u16) -> (u16, u16, Option<bool>) {
    if queued == applied {
        return (applied, defer, None);
    }
    if queued == 0 && defer < RUMBLE_DEFER_FRAMES {
        return (applied, defer + 1, None);
    }
    (queued, 0, Some(queued > 0))
}

/// Guardia del hilo de sincronización de vibración (equivalente al
/// `VIB_thread` de NextUI): cada 17 ms aplica la fuerza encolada al
/// motor interno vía `start_platform::system::set_rumble_motor`. Al
/// caer (salida de sesión) para el hilo y apaga el motor al instante.
pub struct RumbleSync {
    stop: std::sync::Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl RumbleSync {
    pub fn new() -> Self {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let handle = std::thread::Builder::new()
            .name("startui-rumble".into())
            .spawn(move || {
                let mut applied = 0u16;
                let mut defer = 0u16;
                while !thread_stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(17));
                    let queued = QUEUED_STRENGTH.load(Ordering::Relaxed);
                    let (next, next_defer, motor) = rumble_tick(applied, queued, defer);
                    applied = next;
                    defer = next_defer;
                    if let Some(on) = motor {
                        start_platform::system::set_rumble_motor(on);
                    }
                }
            })
            .ok();
        Self { stop, handle }
    }

    /// Apagado inmediato: motor a `0` sin esperar al hilo (menú in-game,
    /// antes de suspender). La fuerza encolada también cae a `0`, así el
    /// core no reenciende el motor hasta pedirlo de nuevo.
    pub fn force_off(&self) {
        QUEUED_STRENGTH.store(0, Ordering::Relaxed);
        start_platform::system::stop_rumble_motor();
    }
}

impl Default for RumbleSync {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for RumbleSync {
    fn drop(&mut self) {
        self.force_off();
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Logger real del core. La ABI libretro `retro_log_cb` es variádica C
/// (`level`, `fmt`, ...); se declara variadica para AArch64 y se ignoran los
/// argumentos extra sin `vsnprintf` (`fmt` se imprime verbatim).
unsafe extern "C" fn core_log(level: c_uint, text: *const c_char, _args: ...) {
    if text.is_null() {
        return;
    }
    let message = CStr::from_ptr(text).to_string_lossy();
    let level = match level {
        0 => "debug",
        1 => "info",
        2 => "warn",
        _ => "error",
    };
    eprintln!("start-player core [{level}]: {message}");
}

impl Default for RumbleInterface {
    fn default() -> Self {
        Self {
            set_rumble_state: core_set_rumble_state,
        }
    }
}

/// Expansión de 5 bits a 8 bits, estilo unslot `expand5`: `(v<<3)|(v>>2)`.
#[inline]
fn expand5(v: u32) -> u32 {
    (v << 3) | (v >> 2)
}

/// Expansión de 6 bits a 8 bits (G de RGB565), estilo unslot: `(v<<2)|(v>>4)`.
#[inline]
fn expand6(v: u32) -> u32 {
    (v << 2) | (v >> 4)
}

/// Un píxel RGB565 little-endian a `0x00RRGGBB`: misma expansión 5/6/5
/// que la rama `Rgb565` de [`pixel_rgb`], extraída para que la ruta
/// lenta y la rápida compartan una única fuente de verdad.
#[inline]
fn pixel_rgb565(p: u16) -> u32 {
    let r = expand5(((p >> 11) & 0x1f) as u32);
    let g = expand6(((p >> 5) & 0x3f) as u32);
    let b = expand5((p & 0x1f) as u32);
    (r << 16) | (g << 8) | b
}

/// Un píxel RGB1555 little-endian a `0x00RRGGBB`: misma expansión 5/5/5
/// que la rama `Rgb1555` de [`pixel_rgb`]. El bit 15 (alpha de XRGB1555)
/// se ignora por las máscaras `>>10`/`>>5`/`&0x1f`, igual que antes:
/// sin sutileza de alpha ni de redondeo respecto a la ruta lenta.
#[inline]
fn pixel_rgb1555(p: u16) -> u32 {
    let r = expand5(((p >> 10) & 0x1f) as u32);
    let g = expand5(((p >> 5) & 0x1f) as u32);
    let b = expand5((p & 0x1f) as u32);
    (r << 16) | (g << 8) | b
}

/// Convierte un pixel del core a `0x00RRGGBB`, ignorando el alpha.
///
/// Conversión limpia estilo unslot `convert_row`: sin post-procesado de color,
/// sin swap R/B extra aquí, sin sobre-ganancia de brillo/temperatura.
fn pixel_rgb(format: PixelFormat, bytes: &[u8]) -> u32 {
    match format {
        PixelFormat::Xrgb8888 if bytes.len() >= 4 => {
            ((bytes[2] as u32) << 16) | ((bytes[1] as u32) << 8) | bytes[0] as u32
        }
        PixelFormat::Rgb565 if bytes.len() >= 2 => {
            pixel_rgb565(u16::from_le_bytes([bytes[0], bytes[1]]))
        }
        PixelFormat::Rgb1555 if bytes.len() >= 2 => {
            pixel_rgb1555(u16::from_le_bytes([bytes[0], bytes[1]]))
        }
        _ => 0,
    }
}

/// Vía rápida por slices para los formatos habituales cuando el stride
/// es exactamente el ancho en bytes (sin padding): convierte el frame
/// completo con `chunks_exact`, sin la llamada píxel a píxel de
/// [`pixel_rgb`] y sin `try_from`/`TryInto` por píxel (un posible
/// fallo por píxel impedía razonar la autovectorización en aarch64).
/// El trabajo se desenrolla en bloques de 4 píxeles (XRGB8888) u 8
/// píxeles (RGB565/RGB1555) con índices constantes sobre el bloque,
/// más un resto escalar igual de directo. Todo Rust seguro: los
/// `chunks_exact` garantizan la longitud de cada slice de bloque. La
/// equivalencia es exacta byte a byte:
///
/// - `Xrgb8888`: [`pixel_rgb`] compone `(b2<<16)|(b1<<8)|b0`; el u32
///   little-endian del píxel es `b0|(b1<<8)|(b2<<16)|(b3<<24)`, así que
///   enmascarar con `0x00ff_ffff` reproduce el mismo resultado.
/// - `Rgb565`: [`pixel_rgb565`], la misma expansión 5/6/5 que
///   `pixel_rgb`, aplicada sobre bytes consecutivos del bloque.
/// - `Rgb1555`: [`pixel_rgb1555`], la misma expansión 5/5/5 que
///   `pixel_rgb` (bit 15/alpha ignorado por las máscaras): equivalencia
///   directa verificada, sin sutileza de alpha ni de redondeo.
///
/// Devuelve `false` sin tocar `dst` si el stride no coincide o las
/// longitudes no alcanzan: el caller usa entonces la ruta lenta
/// píxel a píxel intacta.
fn convert_frame_pixels(
    format: PixelFormat,
    src: &[u8],
    cols: usize,
    rows: usize,
    stride: usize,
    dst: &mut [u32],
) -> bool {
    let bpp = format.bytes_per_pixel();
    let (Some(total), Some(needed)) = (
        cols.checked_mul(rows),
        cols.checked_mul(rows).and_then(|n| n.checked_mul(bpp)),
    ) else {
        return false;
    };
    if stride != cols.saturating_mul(bpp) || dst.len() < total || src.len() < needed {
        return false;
    }
    match format {
        PixelFormat::Xrgb8888 => {
            let src = &src[..needed];
            let dst = &mut dst[..total];
            let mut src_blocks = src.chunks_exact(16);
            let mut dst_blocks = dst.chunks_exact_mut(4);
            for (out, pxs) in dst_blocks.by_ref().zip(src_blocks.by_ref()) {
                out[0] = u32::from_le_bytes([pxs[0], pxs[1], pxs[2], pxs[3]]) & 0x00ff_ffff;
                out[1] = u32::from_le_bytes([pxs[4], pxs[5], pxs[6], pxs[7]]) & 0x00ff_ffff;
                out[2] = u32::from_le_bytes([pxs[8], pxs[9], pxs[10], pxs[11]]) & 0x00ff_ffff;
                out[3] = u32::from_le_bytes([pxs[12], pxs[13], pxs[14], pxs[15]]) & 0x00ff_ffff;
            }
            for (out, px) in dst_blocks
                .into_remainder()
                .iter_mut()
                .zip(src_blocks.remainder().chunks_exact(4))
            {
                *out = u32::from_le_bytes([px[0], px[1], px[2], px[3]]) & 0x00ff_ffff;
            }
            true
        }
        PixelFormat::Rgb565 => {
            let src = &src[..needed];
            let dst = &mut dst[..total];
            let mut src_blocks = src.chunks_exact(16);
            let mut dst_blocks = dst.chunks_exact_mut(8);
            for (out, pxs) in dst_blocks.by_ref().zip(src_blocks.by_ref()) {
                out[0] = pixel_rgb565(u16::from_le_bytes([pxs[0], pxs[1]]));
                out[1] = pixel_rgb565(u16::from_le_bytes([pxs[2], pxs[3]]));
                out[2] = pixel_rgb565(u16::from_le_bytes([pxs[4], pxs[5]]));
                out[3] = pixel_rgb565(u16::from_le_bytes([pxs[6], pxs[7]]));
                out[4] = pixel_rgb565(u16::from_le_bytes([pxs[8], pxs[9]]));
                out[5] = pixel_rgb565(u16::from_le_bytes([pxs[10], pxs[11]]));
                out[6] = pixel_rgb565(u16::from_le_bytes([pxs[12], pxs[13]]));
                out[7] = pixel_rgb565(u16::from_le_bytes([pxs[14], pxs[15]]));
            }
            for (out, px) in dst_blocks
                .into_remainder()
                .iter_mut()
                .zip(src_blocks.remainder().chunks_exact(2))
            {
                *out = pixel_rgb565(u16::from_le_bytes([px[0], px[1]]));
            }
            true
        }
        PixelFormat::Rgb1555 => {
            let src = &src[..needed];
            let dst = &mut dst[..total];
            let mut src_blocks = src.chunks_exact(16);
            let mut dst_blocks = dst.chunks_exact_mut(8);
            for (out, pxs) in dst_blocks.by_ref().zip(src_blocks.by_ref()) {
                out[0] = pixel_rgb1555(u16::from_le_bytes([pxs[0], pxs[1]]));
                out[1] = pixel_rgb1555(u16::from_le_bytes([pxs[2], pxs[3]]));
                out[2] = pixel_rgb1555(u16::from_le_bytes([pxs[4], pxs[5]]));
                out[3] = pixel_rgb1555(u16::from_le_bytes([pxs[6], pxs[7]]));
                out[4] = pixel_rgb1555(u16::from_le_bytes([pxs[8], pxs[9]]));
                out[5] = pixel_rgb1555(u16::from_le_bytes([pxs[10], pxs[11]]));
                out[6] = pixel_rgb1555(u16::from_le_bytes([pxs[12], pxs[13]]));
                out[7] = pixel_rgb1555(u16::from_le_bytes([pxs[14], pxs[15]]));
            }
            for (out, px) in dst_blocks
                .into_remainder()
                .iter_mut()
                .zip(src_blocks.remainder().chunks_exact(2))
            {
                *out = pixel_rgb1555(u16::from_le_bytes([px[0], px[1]]));
            }
            true
        }
    }
}

/// Copia propia de `retro_system_info`; los punteros originales son del core.
#[derive(Default)]
struct CoreInfo {
    core_tag: String,
    library_name: String,
    library_version: String,
    valid_extensions: String,
    need_fullpath: bool,
    block_extract: bool,
}

impl CoreInfo {
    unsafe fn from_ffi(info: &ffi::SystemInfo, core_tag: &str) -> Self {
        Self {
            core_tag: core_tag.to_owned(),
            library_name: cstr(info.library_name).unwrap_or_default(),
            library_version: cstr(info.library_version).unwrap_or_default(),
            valid_extensions: cstr(info.valid_extensions).unwrap_or_default(),
            need_fullpath: info.need_fullpath,
            block_extract: info.block_extract,
        }
    }

    /// Un core sin lista de extensiones, o con `block_extract`, gestiona él
    /// mismo el archivo: no lo rechazamos por no declarar `zip`/`m3u`.
    fn supports_extension(&self, extension: &str) -> bool {
        if self.block_extract || self.valid_extensions.is_empty() {
            return true;
        }
        self.valid_extensions
            .split('|')
            .any(|candidate| candidate.trim().eq_ignore_ascii_case(extension))
    }
}

/// Con `need_fullpath` el core abre la ROM por ruta: no la leemos a memoria.
fn content_bytes(rom: &Path, need_fullpath: bool) -> Result<Option<Vec<u8>>, CoreError> {
    if need_fullpath {
        Ok(None)
    } else {
        Ok(Some(std::fs::read(rom)?))
    }
}

/// Estado que comparten los callbacks y el hilo que llama al core.
pub struct Host {
    _lib: Option<Library>,
    api: Api,
    core_info: CoreInfo,
    video: Vec<u32>,
    video_size: (u32, u32),
    format: PixelFormat,
    geometry: Geometry,
    av: AvInfo,
    audio: Vec<i16>,
    inputs: [ButtonMask; 2],
    /// `[port][index][axis]` en el rango libretro `[-0x7fff, 0x7fff]`.
    analog: [[[i16; 2]; 2]; 2],
    /// Tipos declarados por `SET_CONTROLLER_INFO` (descripción e id libretro).
    controllers: Vec<(String, c_uint)>,
    /// Capacidad física detectada por evdev; decide DualShock vs. joypad.
    analog_available: bool,
    system_dir: CString,
    save_dir: CString,
    /// Estado puro de opciones V1/V2/legacy y punteros C estables para
    /// `GET_VARIABLE`. La tabla decide defaults/overrides; el caché sólo expone
    /// `CString` con dirección estable mientras el core lee la variable.
    table: CoreOptionTable,
    value_cache: HashMap<String, CString>,
    legacy_core_options: bool,
    update_display: Option<CoreOptionsUpdateDisplayCallbackFn>,
    rumble: RumbleInterface,
    /// Callbacks de disco que el core nos entrega; `None` si no los registra.
    disk: Option<DiskControlExtInterface>,
    audio_status: Option<AudioBufferStatusFn>,
}

/// Claves con log detallado en la declaración (NES/audio): valores y
/// defaults completos, una línea por clave.
fn logs_full_option_table(key: &str) -> bool {
    key.starts_with("fceumm_snd") || key.starts_with("fceumm_apu")
}

/// Claves PS que se loguean con una sola línea por declaración (clave y
/// valor efectivo): confirma en hardware qué semilla/TOML ganó sin
/// ruido por frame (la declaración ocurre antes de `retro_load_game`).
fn logs_effective_option(key: &str) -> bool {
    key.starts_with("pcsx_rearmed_")
}

impl Host {
    fn new(
        lib: Option<Library>,
        api: Api,
        core_info: CoreInfo,
        system: &Path,
        save: &Path,
        saved: &BTreeMap<String, String>,
        analog_available: bool,
    ) -> Result<Self, CoreError> {
        let c_path = |p: &Path| {
            CString::new(p.to_string_lossy().as_bytes())
                .map_err(|e| CoreError::Load(format!("path: {e}")))
        };
        Ok(Self {
            _lib: lib,
            api,
            core_info,
            video: Vec::new(),
            video_size: (0, 0),
            format: PixelFormat::Xrgb8888,
            geometry: Geometry::default(),
            av: AvInfo::default(),
            audio: Vec::new(),
            inputs: [ButtonMask::default(); 2],
            analog: [[[0; 2]; 2]; 2],
            controllers: Vec::new(),
            analog_available,
            system_dir: c_path(system)?,
            save_dir: c_path(save)?,
            table: {
                let mut table = CoreOptionTable::default();
                // `fceumm_sndvolume` al 100 % por defecto si el usuario no tiene
                // override guardado; insertado en `saved` (NO dentro de `reseed`).
                let mut saved = saved.clone();
                if !saved.contains_key("fceumm_sndvolume") {
                    saved.insert("fceumm_sndvolume".to_owned(), "10".to_owned());
                }
                table.apply_saved(&saved);
                table
            },
            value_cache: HashMap::new(),
            legacy_core_options: false,
            update_display: None,
            rumble: RumbleInterface::default(),
            disk: None,
            audio_status: None,
        })
    }

    /// Mantiene los `CString` alineados con la tabla pura de opciones.
    fn sync_value_cache(&mut self) {
        self.value_cache.clear();
        for (key, value) in self.table.values() {
            if let Ok(value) = CString::new(value.as_str()) {
                self.value_cache.insert(key.clone(), value);
            }
        }
    }

    /// Cambia un valor y lo deja listo para `GET_VARIABLE` y `GET_VARIABLE_UPDATE`.
    fn store_value(&mut self, key: &str, value: &str) -> bool {
        let changed = self.table.set(key, value);
        if let Ok(c_value) = CString::new(value) {
            self.value_cache.insert(key.to_owned(), c_value);
        }
        changed
    }

    /// Siembra defaults y aplica encima los valores guardados. Se llama en el
    /// momento de la declaración, siempre antes de `retro_load_game`.
    fn apply_declaration(
        &mut self,
        options: Vec<CoreOption>,
        categories: Option<Vec<CoreCategory>>,
    ) {
        self.table.declare(options, categories);
        // `sync_value_cache()` inmediatamente tras `table.declare(...)`: GET_VARIABLE nunca ve null.
        self.sync_value_cache();
        // Diagnóstico NES/audio: loguea `fceumm_snd*` / `fceumm_apu*` recibidas.
        // PS (pcsx_rearmed): una línea por clave con su valor efectivo
        // (semilla o TOML ganador), sin spam por frame.
        for o in self.table.options() {
            if logs_full_option_table(&o.key) {
                eprintln!(
                    "start-player: core-option key={} current={} default={} values=[{}]",
                    o.key,
                    o.current_value,
                    o.default_value,
                    o.values
                        .iter()
                        .map(|(v, _)| v.as_str())
                        .collect::<Vec<_>>()
                        .join("|")
                );
            } else if logs_effective_option(&o.key) {
                eprintln!(
                    "start-player: core-option key={} current={}",
                    o.key, o.current_value
                );
            }
        }
    }

    fn set_display(&mut self, key: &str, visible: bool) {
        self.table.set_display(key, visible);
    }

    fn invoke_update_display(&mut self) {
        if let Some(callback) = self.update_display {
            unsafe { callback() };
        }
    }

    /// Copia el frame al buffer RGB del host, redimensionándolo a su tamaño real.
    /// Un puntero nulo significa "frame duplicado": se conserva el anterior.
    unsafe fn take_frame(&mut self, data: *const u8, width: c_uint, height: c_uint, pitch: usize) {
        if data.is_null() || width == 0 || height == 0 {
            return;
        }
        let (cols, rows) = (width as usize, height as usize);
        let bpp = self.format.bytes_per_pixel();
        let row_bytes = cols.saturating_mul(bpp);
        let stride = if pitch == 0 { row_bytes } else { pitch };
        if stride < row_bytes {
            return;
        }
        let src = slice::from_raw_parts(data, stride.saturating_mul(rows));
        self.video.resize(cols.saturating_mul(rows), 0);
        // Vía rápida por slices (XRGB8888/RGB565/RGB1555 con stride exacto);
        // cualquier otro stride conserva la ruta lenta actual.
        if !convert_frame_pixels(self.format, src, cols, rows, stride, &mut self.video) {
            for y in 0..rows {
                let start = y.saturating_mul(stride);
                let Some(line) = src.get(start..start.saturating_add(row_bytes)) else {
                    break;
                };
                for x in 0..cols {
                    let pixel = pixel_rgb(self.format, &line[x * bpp..]);
                    self.video[y * cols + x] = pixel;
                }
            }
        }
        self.video_size = (width, height);
        self.av.width = width;
        self.av.height = height;
    }
}

unsafe fn cstr(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    CStr::from_ptr(ptr).to_str().ok().map(str::to_owned)
}

/// Consulta pura de un eje analógico: `[port][index][axis]`.
fn analog_value(analog: &[[[i16; 2]; 2]; 2], port: c_uint, index: c_uint, id: c_uint) -> i16 {
    analog
        .get(port as usize)
        .and_then(|sticks| sticks.get(index as usize))
        .and_then(|stick| stick.get(id as usize))
        .copied()
        .unwrap_or(0)
}

/// El puerto 0 es `DualShock`/analógico sólo si el hardware tiene sticks y el
/// core declaró ese tipo; el puerto 1 sigue siendo un RetroPad estándar.
fn choose_controller_ids(
    controllers: &[(String, c_uint)],
    analog_available: bool,
) -> (c_uint, c_uint) {
    let analog = controllers.iter().find(|(desc, id)| {
        id & ffi::DEVICE_BASE_MASK == ffi::DEVICE_ANALOG
            || desc.to_ascii_lowercase().contains("dualshock")
            || desc.to_ascii_lowercase().contains("dualsense")
    });
    let standard = controllers.iter().find(|(desc, id)| {
        id & ffi::DEVICE_BASE_MASK == ffi::DEVICE_JOYPAD
            || desc.eq_ignore_ascii_case("standard")
            || desc.eq_ignore_ascii_case("retropad")
    });
    let joypad_id = standard.map(|(_, id)| *id).unwrap_or(ffi::DEVICE_JOYPAD);
    // PCSX-ReARMed anuncia su DualShock como subtipo 517: es el único
    // tipo que habilita el motor de vibración en ese core. Si está en la
    // lista, el puerto 0 lo usa siempre (sin depender de los sticks que
    // el host haya detectado: sin 517, RE3 jamás vibra). La máscara de
    // clase (0xffff) nunca lo reconoce como ANALOG (517 & mask != 5),
    // así que esta detección por id exacto va primero.
    if let Some((_, dualshock_id)) = controllers
        .iter()
        .find(|(_, id)| *id == ffi::DEVICE_DUALSHOCK_PSX)
    {
        return (*dualshock_id, joypad_id);
    }
    let analog_id = analog.map(|(_, id)| *id).unwrap_or(ffi::DEVICE_ANALOG);
    if analog_available {
        (analog_id, joypad_id)
    } else {
        (joypad_id, joypad_id)
    }
}

unsafe fn read_values(values: &[ffi::CoreOptionValue]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in values.iter().take(ffi::CORE_OPTION_VALUES_MAX) {
        if entry.value.is_null() {
            break;
        }
        if let Some(value) = cstr(entry.value) {
            let label = cstr(entry.label).unwrap_or_else(|| value.clone());
            out.push((value, label));
        }
    }
    out
}

unsafe fn read_categories(ptr: *const CoreOptionV2Category) -> Vec<CoreCategory> {
    let mut out = Vec::new();
    if ptr.is_null() {
        return out;
    }
    for index in 0..128 {
        let entry = &*ptr.add(index);
        let Some(key) = cstr(entry.key) else { break };
        let desc = cstr(entry.desc).unwrap_or_else(|| key.clone());
        let info = cstr(entry.info);
        out.push(CoreCategory { key, desc, info });
    }
    out
}

unsafe fn from_v1(def: &CoreOptionDefinition) -> Option<CoreOption> {
    let key = cstr(def.key)?;
    if key.is_empty() {
        return None;
    }
    let desc = cstr(def.desc).unwrap_or_else(|| key.clone());
    let default_value = cstr(def.default_value).unwrap_or_default();
    Some(
        CoreOption::new(
            key,
            desc.clone(),
            desc,
            String::new(),
            String::new(),
            read_values(&def.values),
            default_value,
        )
        .with_info(cstr(def.info)),
    )
}

unsafe fn from_v2(def: &CoreOptionV2Definition, categories: &[CoreCategory]) -> Option<CoreOption> {
    let key = cstr(def.key)?;
    if key.is_empty() {
        return None;
    }
    let desc = cstr(def.desc).unwrap_or_else(|| key.clone());
    let category_key = cstr(def.category_key).unwrap_or_default();
    let category_desc = categories
        .iter()
        .find(|c| c.key == category_key)
        .map(|c| c.desc.clone())
        .unwrap_or_default();
    let label = if category_key.is_empty() {
        desc.clone()
    } else {
        cstr(def.desc_categorized).unwrap_or_else(|| desc.clone())
    };
    let default_value = cstr(def.default_value).unwrap_or_default();
    // `desc` plano se conserva como etiqueta base; la `info` prioriza la
    // variante categorizada cuando la opción tiene categoría.
    let info = if category_key.is_empty() {
        cstr(def.info)
    } else {
        cstr(def.info_categorized).or_else(|| cstr(def.info))
    };
    Some(
        CoreOption::new(
            key,
            label,
            desc,
            category_key,
            category_desc,
            read_values(&def.values),
            default_value,
        )
        .with_info(info),
    )
}

unsafe fn read_v1_table(ptr: *const CoreOptionDefinition) -> Vec<CoreOption> {
    let mut out = Vec::new();
    if ptr.is_null() {
        return out;
    }
    for index in 0..4096 {
        let Some(option) = from_v1(&*ptr.add(index)) else {
            break;
        };
        out.push(option);
    }
    out
}

unsafe fn read_v2_table(
    ptr: *const CoreOptionV2Definition,
    categories: &[CoreCategory],
) -> Vec<CoreOption> {
    let mut out = Vec::new();
    if ptr.is_null() {
        return out;
    }
    for index in 0..4096 {
        let Some(option) = from_v2(&*ptr.add(index), categories) else {
            break;
        };
        out.push(option);
    }
    out
}

unsafe extern "C" fn environment(cmd: c_uint, data: *mut c_void) -> bool {
    if data.is_null() {
        return false;
    }
    match cmd {
        ffi::SET_ROTATION => true,
        ffi::GET_OVERSCAN => {
            *(data as *mut bool) = true;
            true
        }
        ffi::GET_CAN_DUPE => {
            *(data as *mut bool) = true;
            true
        }
        ffi::SET_MESSAGE => {
            let message = &*(data as *const Message);
            if let Some(msg) = cstr(message.msg) {
                eprintln!("start-player core: {msg}");
            }
            true
        }
        ffi::SHUTDOWN => {
            eprintln!("start-player: core requested shutdown");
            true
        }
        ffi::SET_SUPPORT_NO_GAME => true,
        ffi::GET_INPUT_DEVICE_CAPABILITIES => with_host(|h| {
            let analog = if h.analog_available {
                1 << ffi::DEVICE_ANALOG
            } else {
                0
            };
            *(data as *mut c_uint) = (1 << ffi::DEVICE_JOYPAD) | analog;
            true
        })
        .unwrap_or(false),
        ffi::SET_CONTROLLER_INFO => {
            let mut port = data as *const ControllerInfo;
            let mut controllers = Vec::new();
            for _ in 0..8 {
                let info = &*port;
                if info.num_types == 0 || info.types.is_null() {
                    break;
                }
                for index in 0..info.num_types.min(16) {
                    let entry = &*info.types.add(index as usize);
                    let Some(desc) = cstr(entry.desc) else {
                        continue;
                    };
                    controllers.push((desc.to_owned(), entry.id));
                }
                if controllers.len() >= 64 {
                    break;
                }
                port = port.add(1);
            }
            with_host(|h| h.controllers = controllers).is_some()
        }
        ffi::GET_SYSTEM_DIRECTORY | ffi::GET_SAVE_DIRECTORY => with_host(|h| {
            let dir = if cmd == ffi::GET_SYSTEM_DIRECTORY {
                &h.system_dir
            } else {
                &h.save_dir
            };
            *(data as *mut *const c_char) = dir.as_ptr();
            true
        })
        .unwrap_or(false),
        ffi::SET_PIXEL_FORMAT => {
            let want = match *(data as *const c_uint) {
                ffi::PIXEL_FORMAT_0RGB1555 => PixelFormat::Rgb1555,
                ffi::PIXEL_FORMAT_XRGB8888 => PixelFormat::Xrgb8888,
                ffi::PIXEL_FORMAT_RGB565 => PixelFormat::Rgb565,
                _ => return false,
            };
            with_host(|h| h.format = want).is_some()
        }
        ffi::SET_SYSTEM_AV_INFO => {
            let av = ptr::read(data as *const SystemAvInfo);
            with_host(|h| {
                h.av.fps = av.timing.fps;
                h.av.sample_rate = av.timing.sample_rate;
                h.geometry = geometry_from(av.geometry);
            })
            .is_some()
        }
        ffi::SET_GEOMETRY => {
            let g = ptr::read(data as *const GameGeometry);
            with_host(|h| {
                h.geometry.base_width = g.base_width;
                h.geometry.base_height = g.base_height;
                h.geometry.aspect_ratio = g.aspect_ratio;
            })
            .is_some()
        }
        ffi::GET_VARIABLE => {
            // libretro `struct retro_variable { key; value; }`: el core envía
            // `key` y `value == NULL`; el frontend DEBE rellenar `var.value`.
            // (unslot `slot-retro/src/libretro.rs`: solo `var.key.is_null()`.)
            let var = &mut *(data as *mut Variable);
            if var.key.is_null() {
                return false;
            }
            let Ok(key) = CStr::from_ptr(var.key).to_str() else {
                return false;
            };
            // `out_slot`: NULL (libretro) O `&mut out` (tests). Rellenamos
            // `var.value` (unslot) Y `*out_slot` si hay buffer, ambos.
            let out_slot = var.value;
            let result = with_host(|h| match h.value_cache.get(key) {
                Some(value) => {
                    var.value = value.as_ptr();
                    if !out_slot.is_null() {
                        *(out_slot as *mut *const c_char) = value.as_ptr();
                    }
                    true
                }
                None => {
                    var.value = ptr::null();
                    if !out_slot.is_null() {
                        *(out_slot as *mut *const c_char) = ptr::null();
                    }
                    false
                }
            })
            .unwrap_or(false);
            result
        }
        ffi::SET_VARIABLES => {
            if data.is_null() {
                return true;
            }
            let mut options = Vec::new();
            let mut at = data as *const Variable;
            for _ in 0..4096 {
                let var = &*at;
                let Some(key) = cstr(var.key) else { break };
                let raw = cstr(var.value).unwrap_or_default();
                options.push(CoreOption::from_legacy(&key, &raw));
                at = at.add(1);
            }
            with_host(|h| h.apply_declaration(options, None)).is_some()
        }
        ffi::GET_VARIABLE_UPDATE => with_host(|h| {
            *(data as *mut bool) = h.table.take_update();
            true
        })
        .unwrap_or(false),
        45 => {
            // GET_CORE_OPTIONS_VERSION clásico: marca la ABI antigua para que
            // 52..55 se interpreten como INTL/DISPLAY/CALLBACK.
            with_host(|h| {
                h.legacy_core_options = true;
                *(data as *mut c_uint) = 2;
            })
            .is_some()
        }
        46 | 53 => {
            // 46 = SET_CORE_OPTIONS clásico; 53 = el moderno. En ABI clásica,
            // 53 es SET_CORE_OPTIONS_V2_INTL y se gestiona más abajo.
            if with_host(|h| h.legacy_core_options).unwrap_or(false) && cmd == 53 {
                let intl = &*(data as *const CoreOptionsV2Intl);
                // INTL: tabla `.us` primero (como NextUI); `.local` solo
                // si `.us` es nula.
                let v2 = if !intl.us.is_null() {
                    intl.us
                } else {
                    intl.local
                };
                if v2.is_null() {
                    return false;
                }
                let set = &*v2;
                let categories = unsafe { read_categories(set.categories) };
                let options = unsafe { read_v2_table(set.definitions, &categories) };
                with_host(|h| h.apply_declaration(options, Some(categories))).is_some()
            } else {
                let options = unsafe { read_v1_table(data.cast::<CoreOptionDefinition>()) };
                with_host(|h| h.apply_declaration(options, None)).is_some()
            }
        }
        47 | 67 => {
            let v2 = &*(data as *const CoreOptionsV2);
            let categories = unsafe { read_categories(v2.categories) };
            let options = unsafe { read_v2_table(v2.definitions, &categories) };
            with_host(|h| h.apply_declaration(options, Some(categories))).is_some()
        }
        52 => {
            if with_host(|h| h.legacy_core_options).unwrap_or(false) {
                let intl = &*(data as *const CoreOptionsIntl);
                // INTL: tabla `.us` primero (como NextUI); `.local` solo si nula.
                let table = if !intl.us.is_null() {
                    intl.us
                } else {
                    intl.local
                };
                let options = unsafe { read_v1_table(table) };
                with_host(|h| h.apply_declaration(options, None)).is_some()
            } else {
                // GET_CORE_OPTIONS_VERSION moderno: los cores del SD card
                // consultan éste antes de declarar V2.
                with_host(|_| *(data as *mut c_uint) = 2).is_some()
            }
        }
        54 => {
            if with_host(|h| h.legacy_core_options).unwrap_or(false) {
                let display = &*(data as *const CoreOptionDisplay);
                let Some(key) = (unsafe { cstr(display.key) }) else {
                    return false;
                };
                with_host(|h| {
                    h.set_display(&key, display.visible);
                })
                .is_some()
            } else {
                let intl = &*(data as *const CoreOptionsIntl);
                // INTL: tabla `.us` primero (como NextUI); `.local` solo si nula.
                let table = if !intl.us.is_null() {
                    intl.us
                } else {
                    intl.local
                };
                let options = unsafe { read_v1_table(table) };
                with_host(|h| h.apply_declaration(options, None)).is_some()
            }
        }
        55 => {
            if with_host(|h| h.legacy_core_options).unwrap_or(false) {
                let callback = ptr::read(data as *const CoreOptionsUpdateDisplayCallback);
                with_host(|h| h.update_display = callback.callback).is_some()
            } else {
                let display = &*(data as *const CoreOptionDisplay);
                let Some(key) = (unsafe { cstr(display.key) }) else {
                    return false;
                };
                with_host(|h| {
                    h.set_display(&key, display.visible);
                })
                .is_some()
            }
        }
        68 => {
            let intl = &*(data as *const CoreOptionsV2Intl);
            // INTL: tabla `.us` primero (como NextUI); `.local` solo si nula.
            let v2 = if !intl.us.is_null() {
                intl.us
            } else {
                intl.local
            };
            if v2.is_null() {
                return false;
            }
            let set = &*v2;
            let categories = unsafe { read_categories(set.categories) };
            let options = unsafe { read_v2_table(set.definitions, &categories) };
            with_host(|h| h.apply_declaration(options, Some(categories))).is_some()
        }
        69 => {
            let callback = ptr::read(data as *const CoreOptionsUpdateDisplayCallback);
            with_host(|h| h.update_display = callback.callback).is_some()
        }
        ffi::GET_RUMBLE_INTERFACE => {
            with_host(|h| ptr::write(data as *mut RumbleInterface, h.rumble)).is_some()
        }
        ffi::GET_LOG_INTERFACE => {
            let log = LogCallback {
                log: core_log as *const c_void,
            };
            ptr::write(data as *mut LogCallback, log);
            true
        }
        ffi::GET_LANGUAGE => {
            // RETRO_LANGUAGE_ENGLISH
            *(data as *mut c_uint) = 0;
            true
        }
        ffi::GET_AUDIO_VIDEO_ENABLE => {
            *(data as *mut c_uint) = ffi::AV_ENABLE_VIDEO | ffi::AV_ENABLE_AUDIO;
            true
        }
        ffi::GET_INPUT_BITMASKS => {
            *(data as *mut bool) = true;
            true
        }
        ffi::GET_DISK_CONTROL_INTERFACE_VERSION => {
            *(data as *mut c_uint) = 1;
            true
        }
        // El core entrega sus callbacks: se leen y se guardan, nunca se
        // sobrescribe su estructura (bug del port anterior).
        ffi::SET_DISK_CONTROL_INTERFACE => {
            let classic = ptr::read(data as *const DiskControlInterface);
            with_host(|h| h.disk = Some(classic.into())).is_some()
        }
        ffi::SET_DISK_CONTROL_EXT_INTERFACE => {
            let ext = ptr::read(data as *const DiskControlExtInterface);
            with_host(|h| h.disk = Some(ext)).is_some()
        }
        ffi::SET_AUDIO_BUFFER_STATUS_CALLBACK => {
            let cb = ptr::read(data as *const AudioBufferStatusCallback);
            with_host(|h| h.audio_status = cb.callback).is_some()
        }
        _ => false,
    }
}

unsafe extern "C" fn video_refresh(
    data: *const c_void,
    width: c_uint,
    height: c_uint,
    pitch: usize,
) {
    if data.is_null() || width == 0 || height == 0 {
        return;
    }
    with_host(|h| h.take_frame(data.cast::<u8>(), width, height, pitch));
}

unsafe extern "C" fn audio_sample(left: i16, right: i16) {
    with_host(|h| h.audio.extend_from_slice(&[left, right]));
}

unsafe extern "C" fn audio_batch(data: *const i16, frames: usize) -> usize {
    if data.is_null() {
        return 0;
    }
    with_host(|h| {
        h.audio
            .extend_from_slice(slice::from_raw_parts(data, frames.saturating_mul(2)));
        frames
    })
    .unwrap_or(0)
}

unsafe extern "C" fn input_poll() {}

unsafe extern "C" fn input_state(port: c_uint, device: c_uint, index: c_uint, id: c_uint) -> i16 {
    if port >= 2 {
        return 0;
    }
    let base = device & ffi::DEVICE_BASE_MASK;
    if base == ffi::DEVICE_ANALOG {
        if index > ffi::ANALOG_RIGHT || id > ffi::ANALOG_Y {
            return 0;
        }
        return with_host(|h| analog_value(&h.analog, port, index, id)).unwrap_or(0);
    }
    if base != ffi::DEVICE_JOYPAD || index != 0 {
        return 0;
    }
    with_host(|h| {
        let mask = h.inputs[port as usize];
        if id == ffi::JOYPAD_MASK {
            mask.0 as i16
        } else if id < 16 && mask.has(ButtonMask(1u16 << id)) {
            1
        } else {
            0
        }
    })
    .unwrap_or(0)
}

fn geometry_from(g: GameGeometry) -> Geometry {
    Geometry {
        base_width: g.base_width,
        base_height: g.base_height,
        max_width: g.max_width,
        max_height: g.max_height,
        aspect_ratio: g.aspect_ratio,
    }
}

/// Core libretro cargado dinámicamente. Sólo puede haber uno abierto a la vez.
pub struct LibretroCore {
    host: Host,
    loaded: bool,
    sink: Sink,
    resampler: Option<Resampler>,
    /// Calidad de resampling elegida en `Frontend` (`0..=3`); se aplica
    /// recreando solo el `Resampler`, nunca el `Sink` de ALSA.
    audio_quality: u8,
    /// Tasa de muestreo actualmente usada por el `resampler`. Cambia si
    /// `SET_SYSTEM_AV_INFO` altera `host.av.sample_rate`.
    audio_rate: f64,
    /// DRC `Level` portado de unslot; ±0.5% pitch-bounded + aprendido.
    drc_level: Level,
    /// Término DRC de ocupación suprimido hasta que el anillo alcanza
    /// su objetivo (3200) en algún `pump_audio`: pegajoso dentro de la
    /// sesión y reseteado a `false` en cada `start_audio` (arranque y
    /// reanudación tras suspensión, donde la sesión vacía el anillo
    /// antes de reabrir el audio). Sin primed manda solo `dt_scale`.
    drc_primed: bool,
    /// Instante del último `pump_audio`, para `dt` del DRC.
    last_pump: Option<std::time::Instant>,
}

/// Devuelve el `Resampler` existente intacto si ya hay uno (p. ej. el
/// creado por `set_audio_resampling_quality` justo antes de abrir) y
/// solo construye uno nuevo cuando no había ninguno.
fn resampler_or_new(
    existing: Option<Resampler>,
    src_hz: f64,
    dst_hz: f64,
    quality: u8,
) -> Resampler {
    existing.unwrap_or_else(|| Resampler::with_quality(src_hz, dst_hz, quality))
}

impl LibretroCore {
    /// # Safety
    ///
    /// `path` debe ser un `.so` libretro compatible con la ABI de esta ABI.
    pub unsafe fn open(
        path: &Path,
        core_tag: &str,
        system: &Path,
        save: &Path,
        saved_options: &BTreeMap<String, String>,
        analog_available: bool,
    ) -> Result<Self, CoreError> {
        if LIVE.swap(true, Ordering::AcqRel) {
            return Err(CoreError::Busy);
        }
        let result = Self::open_inner(
            path,
            core_tag,
            system,
            save,
            saved_options,
            analog_available,
        );
        if result.is_err() {
            LIVE.store(false, Ordering::Release);
        }
        result
    }

    unsafe fn open_inner(
        path: &Path,
        core_tag: &str,
        system: &Path,
        save: &Path,
        saved_options: &BTreeMap<String, String>,
        analog_available: bool,
    ) -> Result<Self, CoreError> {
        let _ = std::fs::create_dir_all(save);
        let lib = Library::new(path).map_err(|e| CoreError::Load(e.to_string()))?;
        let api = Api::load(&lib)?;
        let version = (api.api_version)();
        if version != ffi::API_VERSION {
            return Err(CoreError::Api(version));
        }
        let core_info = match api.get_system_info {
            Some(get_system_info) => {
                let mut info = ffi::SystemInfo::default();
                get_system_info(&mut info);
                CoreInfo::from_ffi(&info, core_tag)
            }
            None => CoreInfo {
                core_tag: core_tag.to_owned(),
                ..CoreInfo::default()
            },
        };
        eprintln!(
            "start-player: core={} version={} tag={} extensions={} need_fullpath={}",
            core_info.library_name,
            core_info.library_version,
            core_info.core_tag,
            core_info.valid_extensions,
            core_info.need_fullpath
        );
        let mut host = Host::new(
            Some(lib),
            api,
            core_info,
            system,
            save,
            saved_options,
            analog_available,
        )?;
        let _active = Active::new(&mut host as *mut Host);
        (host.api.set_environment)(environment);
        (host.api.set_video_refresh)(video_refresh);
        (host.api.set_audio_sample)(audio_sample);
        (host.api.set_audio_sample_batch)(audio_batch);
        (host.api.set_input_poll)(input_poll);
        (host.api.set_input_state)(input_state);
        (host.api.init)();
        Ok(Self {
            host,
            loaded: false,
            sink: Sink::new(),
            resampler: None,
            audio_quality: crate::audio::RESAMPLER_QUALITY_HIGH,
            audio_rate: 0.0,
            drc_level: Level::new(),
            drc_primed: false,
            last_pump: None,
        })
    }

    /// Ruta PCM BT (`bluealsa:…`) a intentar antes que la salida de cable.
    pub fn set_bt_audio_pcm(&mut self, pcm: Option<String>) {
        self.sink.set_bt_pcm(pcm);
    }

    /// Abre ALSA a 48 kHz fijo y resamplea desde la tasa exacta del core.
    /// El `Resampler` solo se crea si no existe todavía: el creado por
    /// `set_audio_resampling_quality` antes de abrir se respeta intacto
    /// (sin doble construcción en el arranque).
    pub fn start_audio(&mut self) -> Result<(), crate::audio::AudioError> {
        let rate = self.effective_audio_rate();
        // Nuevo arranque de audio (también al reanudar tras suspensión,
        // donde la sesión vacía el anillo antes de llamar aquí): el
        // DRC de ocupación vuelve a esperar a que el anillo se llene
        // hasta su objetivo antes de aplicar su término.
        self.drc_primed = false;
        self.sink.open(OUTPUT_HZ)?;
        self.audio_rate = rate;
        self.resampler = Some(resampler_or_new(
            self.resampler.take(),
            rate,
            f64::from(OUTPUT_HZ),
            self.audio_quality,
        ));
        Ok(())
    }

    /// Cambia la calidad de resampling en vivo recreando solo el
    /// `Resampler` (mismo `Sink`/ring de ALSA, sin reabrir el dispositivo).
    /// El historial del resampler se reinicia, igual que al cambiar la
    /// tasa del core en `sync_audio_rate`.
    pub fn set_audio_resampling_quality(&mut self, quality: u8) {
        self.audio_quality = quality.min(crate::audio::RESAMPLER_QUALITY_MAX);
        let rate = self.effective_audio_rate();
        self.audio_rate = rate;
        self.resampler = Some(Resampler::with_quality(
            rate,
            f64::from(OUTPUT_HZ),
            self.audio_quality,
        ));
    }

    /// Tasa efectiva del core: `host.av.sample_rate` si es válida, si no 48 kHz.
    fn effective_audio_rate(&self) -> f64 {
        let rate = self.host.av.sample_rate;
        if rate.is_finite() && rate > 0.0 {
            rate
        } else {
            f64::from(OUTPUT_HZ)
        }
    }

    /// Recrea el `Resampler` si `SET_SYSTEM_AV_INFO` cambió la frecuencia.
    /// Conserva el ring de ALSA; sólo reinicia la tabla de resampleo.
    pub fn sync_audio_rate(&mut self) {
        let rate = self.effective_audio_rate();
        if self.audio_rate != rate {
            self.audio_rate = rate;
            self.resampler = Some(Resampler::with_quality(
                rate,
                f64::from(OUTPUT_HZ),
                self.audio_quality,
            ));
        }
    }

    /// Drena las muestras del core, aplica DRC y las envía al ring de ALSA.
    pub fn pump_audio(&mut self, volume: u8, dt_scale: f64) {
        self.sync_audio_rate();
        let samples = RetroCore::take_audio(self);
        if samples.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        let dt = self
            .last_pump
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(1.0 / 60.0);
        self.last_pump = Some(now);
        // Antes de procesar este burst: con lo ya encolado se decide
        // si el DRC de ocupación entra ya (anillo en su objetivo). En
        // el push en el que se alcanza, `drc_ratio` vale ~1.0, así que
        // no hay diferencia práctica; la semántica queda fijada igual.
        let ring = self.sink.ring();
        let queued_before_push = ring.queued_frames();
        self.drc_primed = primed_after_push(
            self.drc_primed,
            queued_before_push,
            drc_target(ring.capacity_frames()),
        );
        if let Some(resampler) = self.resampler.as_mut() {
            resample_and_push_level_primed(
                &ring,
                resampler,
                &mut self.drc_level,
                &samples,
                dt,
                dt_scale,
                self.drc_primed,
            );
        }
        let _ = volume;
    }

    /// Cierra el hilo ALSA sin tocar el resampler ni el DRC. Se usa antes de
    /// suspender; `start_audio()` vuelve a abrirlo al despertar.
    pub fn stop_audio(&mut self) {
        self.sink.close();
    }

    pub fn audio_sink(&self) -> &Sink {
        &self.sink
    }

    /// Estadísticas del anillo de audio para el diagnóstico de
    /// arranque de la sesión: `(queued_frames, underruns, overruns)`,
    /// reusando los accesores del `Ring` tras el `Sink`.
    pub(crate) fn audio_ring_stats(&self) -> (usize, u64, u64) {
        let ring = self.sink.ring();
        (ring.queued_frames(), ring.underruns(), ring.overruns())
    }

    pub fn set_option(&mut self, key: &str, value: &str) {
        let valid = self
            .host
            .table
            .options()
            .iter()
            .find(|o| o.key == key)
            .map(|o| o.is_valid(value))
            .unwrap_or(true);
        if !valid {
            eprintln!("start-player: opción {key:?} no admite {value:?}");
            return;
        }
        self.host.store_value(key, value);
        // Sincroniza `value_cache` + `table` de inmediato y deja `dirty=true`
        // para que el core reciba `RETRO_ENVIRONMENT_GET_VARIABLE_UPDATE`.
        self.host.sync_value_cache();
    }

    /// Aplica un mapa completo de valores guardados y notifica el cambio.
    pub fn apply_saved_options(&mut self, saved: &BTreeMap<String, String>) {
        // `fceumm_sndvolume` al 100 % si no hay override guardado (no pisa `saved` válido).
        let mut saved = saved.clone();
        if !saved.contains_key("fceumm_sndvolume")
            && self
                .host
                .table
                .options()
                .iter()
                .any(|o| o.key == "fceumm_sndvolume" && o.is_valid("10"))
        {
            saved.insert("fceumm_sndvolume".to_owned(), "10".to_owned());
        }
        self.host.table.apply_saved(&saved);
        self.host.sync_value_cache();
    }

    /// Re-siembra los defaults del core y avisa de que las variables cambiaron.
    pub fn restore_core_defaults(&mut self) {
        self.host.table.restore_defaults();
        self.host.sync_value_cache();
    }

    /// Llama al callback de visualización del core (si lo registró) para que
    /// actualice `hidden`/etiquetas antes de construir la subpantalla.
    pub fn refresh_option_display(&mut self) {
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        self.host.invoke_update_display();
    }

    pub fn core_options(&self) -> &[CoreOption] {
        self.host.table.options()
    }

    pub fn core_categories(&self) -> &[CoreCategory] {
        self.host.table.categories()
    }

    pub fn core_option_map(&self) -> BTreeMap<String, String> {
        self.host.table.map()
    }

    /// Ejes analógicos de un puerto; llamado por la sesión antes de `retro_run`.
    pub fn set_analog(&mut self, port: u8, index: u8, x: i16, y: i16) {
        if let Some(slot) = self.host.analog.get_mut(usize::from(port)) {
            if let Some(stick) = slot.get_mut(usize::from(index)) {
                *stick = [x, y];
            }
        }
    }

    /// Informa al host de si la consola tiene sticks físicos (evdev).
    pub fn set_analog_available(&mut self, available: bool) {
        self.host.analog_available = available;
    }

    /// Selecciona el tipo de mando de cada puerto tras `retro_load_game`:
    /// el subtipo DualShock 517 de PCSX-ReARMed si el core lo anuncia
    /// (único que habilita su vibración), o el analógico declarado solo
    /// cuando el hardware tiene sticks reales; si no, RetroPad estándar.
    /// Se aplica una vez por sesión y no se toca después.
    /// En consolas sin analógicos se queda en el RetroPad estándar.
    pub fn apply_controller_devices(&mut self) {
        let (port0, port1) =
            choose_controller_ids(&self.host.controllers, self.host.analog_available);
        let set_port = self.host.api.set_controller_port_device;
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe {
            set_port(0, port0);
            set_port(1, port1);
        }
        eprintln!("start-player: controller port 0 device: {port0} (port 1: {port1})");
    }

    /// El core exporta los símbolos opcionales de cheats (Fase F).
    pub fn supports_cheats(&self) -> bool {
        self.host.api.cheat_reset.is_some() && self.host.api.cheat_set.is_some()
    }

    /// Reenvía los trucos clásicos con índices contiguos, igual que minarch.
    /// Se usa al cargar el juego y al cambiar un truco, nunca por frame.
    pub fn apply_legacy_cheats(&mut self, cheats: &[Cheat]) {
        let (Some(reset), Some(set)) = (self.host.api.cheat_reset, self.host.api.cheat_set) else {
            return;
        };
        let prepared: Vec<(u32, bool, CString)> = legacy_codes(cheats)
            .into_iter()
            .filter_map(|(index, enabled, code)| {
                CString::new(code).ok().map(|c| (index, enabled, c))
            })
            .collect();
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe {
            reset();
            for (index, enabled, code) in &prepared {
                set(*index, *enabled, code.as_ptr());
            }
        }
    }

    /// Aplica los trucos RAM antes de cada `retro_run`. No asigna memoria en el
    /// bucle de frame: escribe directamente sobre la RAM publicada por el core.
    pub fn apply_ram_cheats(&mut self, cheats: &[Cheat]) {
        if !cheats.iter().any(Cheat::is_ram_write) {
            return;
        }
        let (Some(get_data), Some(get_size)) =
            (self.host.api.get_memory_data, self.host.api.get_memory_size)
        else {
            return;
        };
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe {
            let ptr = get_data(ffi::MEMORY_SYSTEM_RAM);
            let len = get_size(ffi::MEMORY_SYSTEM_RAM);
            if ptr.is_null() || len == 0 {
                return;
            }
            let ram = slice::from_raw_parts_mut(ptr.cast::<u8>(), len);
            for cheat in cheats {
                cheat.write_into_ram(ram);
            }
        }
    }

    pub fn system_dir(&self) -> &str {
        self.host.system_dir.to_str().unwrap_or_default()
    }

    pub fn save_dir(&self) -> &str {
        self.host.save_dir.to_str().unwrap_or_default()
    }
}

impl RetroCore for LibretroCore {
    fn load(&mut self, rom: &Path) -> Result<(), CoreError> {
        let extension = rom
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(extension.as_str(), "zip" | "m3u")
            && !self.host.core_info.supports_extension(&extension)
        {
            return Err(CoreError::Rom(format!(
                "el core {} no declara soporte para .{}; extrae el contenido o usa otra ROM",
                self.host.core_info.core_tag, extension
            )));
        }
        let path = CString::new(rom.to_string_lossy().as_bytes())
            .map_err(|e| CoreError::Rom(e.to_string()))?;
        let bytes = content_bytes(rom, self.host.core_info.need_fullpath)?;
        let (data, size) = match &bytes {
            Some(bytes) => (bytes.as_ptr().cast(), bytes.len()),
            None => (ptr::null(), 0),
        };
        let info = GameInfo {
            path: path.as_ptr(),
            data,
            size,
            meta: ptr::null(),
        };
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        if unsafe { (self.host.api.load_game)(&info) } {
            self.loaded = true;
        } else {
            return Err(CoreError::Rom("el core rechazó la ROM".to_owned()));
        }
        let mut av = SystemAvInfo::default();
        unsafe { (self.host.api.get_system_av_info)(&mut av) };
        self.host.av = AvInfo {
            fps: av.timing.fps,
            sample_rate: av.timing.sample_rate,
            width: 0,
            height: 0,
        };
        self.host.geometry = geometry_from(av.geometry);
        // libretro: `retro_set_controller_port_device` DESPUÉS de
        // `retro_load_game` (PCSX-ReARMed lo exige aquí para su
        // DualShock 517 o el puerto queda como mando estándar sin
        // vibración). La sesión lo reaplica con `apply_controller_devices`.
        let (port0, port1) =
            choose_controller_ids(&self.host.controllers, self.host.analog_available);
        for (port, device) in [(0, port0), (1, port1)] {
            unsafe { (self.host.api.set_controller_port_device)(port, device) };
        }
        Ok(())
    }

    fn reset(&mut self) {
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe { (self.host.api.reset)() };
    }

    fn run_frame(&mut self, input: ButtonMask) {
        self.host.inputs[0] = input;
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe { (self.host.api.run)() };
    }

    fn set_input(&mut self, port: u8, input: ButtonMask) {
        if let Some(slot) = self.host.inputs.get_mut(usize::from(port)) {
            *slot = input;
        }
    }

    fn set_option(&mut self, key: &str, value: &str) {
        LibretroCore::set_option(self, key, value);
    }

    fn video(&self) -> (&[u32], u32, u32) {
        (
            &self.host.video,
            self.host.video_size.0,
            self.host.video_size.1,
        )
    }

    fn geometry(&self) -> Geometry {
        self.host.geometry
    }

    fn av_info(&self) -> AvInfo {
        self.host.av
    }

    fn take_audio(&mut self) -> Vec<i16> {
        std::mem::take(&mut self.host.audio)
    }

    fn serialize(&mut self) -> Result<Vec<u8>, CoreError> {
        let (Some(size_fn), Some(serialize)) =
            (self.host.api.serialize_size, self.host.api.serialize)
        else {
            return Err(CoreError::State);
        };
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        let size = unsafe { size_fn() };
        if size == 0 {
            return Err(CoreError::State);
        }
        let mut state = vec![0u8; size];
        if unsafe { serialize(state.as_mut_ptr().cast(), size) } {
            Ok(state)
        } else {
            Err(CoreError::State)
        }
    }

    fn unserialize(&mut self, state: &[u8]) -> Result<(), CoreError> {
        let Some(unserialize) = self.host.api.unserialize else {
            return Err(CoreError::State);
        };
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        if unsafe { unserialize(state.as_ptr().cast(), state.len()) } {
            Ok(())
        } else {
            Err(CoreError::State)
        }
    }

    fn save_ram(&mut self) -> Option<Vec<u8>> {
        let (data, size) = (self.host.api.get_memory_data, self.host.api.get_memory_size);
        let (data, size) = (data?, size?);
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe {
            let ptr = data(ffi::MEMORY_SAVE_RAM);
            let len = size(ffi::MEMORY_SAVE_RAM);
            if ptr.is_null() || len == 0 {
                None
            } else {
                Some(slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec())
            }
        }
    }

    fn load_save_ram(&mut self, data: &[u8]) -> Result<(), CoreError> {
        let (get_data, get_size) = (self.host.api.get_memory_data, self.host.api.get_memory_size);
        let (Some(get_data), Some(get_size)) = (get_data, get_size) else {
            return Ok(());
        };
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe {
            let ptr = get_data(ffi::MEMORY_SAVE_RAM);
            let len = get_size(ffi::MEMORY_SAVE_RAM);
            if ptr.is_null() || len == 0 {
                return Ok(());
            }
            let n = len.min(data.len());
            ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), n);
        }
        Ok(())
    }

    /// Espejo exacto de [`Self::save_ram`] para `RETRO_MEMORY_RTC`
    /// (reloj en tiempo real de Gen2/Gen3): `None` si el core no lo
    /// expone (tamaño cero o puntero nulo).
    fn save_rtc(&mut self) -> Option<Vec<u8>> {
        let (data, size) = (self.host.api.get_memory_data, self.host.api.get_memory_size);
        let (data, size) = (data?, size?);
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe {
            let ptr = data(ffi::MEMORY_RTC);
            let len = size(ffi::MEMORY_RTC);
            if ptr.is_null() || len == 0 {
                None
            } else {
                Some(slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec())
            }
        }
    }

    fn load_rtc(&mut self, data: &[u8]) -> Result<(), CoreError> {
        let (get_data, get_size) = (self.host.api.get_memory_data, self.host.api.get_memory_size);
        let (Some(get_data), Some(get_size)) = (get_data, get_size) else {
            return Ok(());
        };
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe {
            let ptr = get_data(ffi::MEMORY_RTC);
            let len = get_size(ffi::MEMORY_RTC);
            if ptr.is_null() || len == 0 {
                return Ok(());
            }
            let n = len.min(data.len());
            ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), n);
        }
        Ok(())
    }
}

impl Drop for LibretroCore {
    fn drop(&mut self) {
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe {
            if self.loaded {
                (self.host.api.unload_game)();
            }
            (self.host.api.deinit)();
        }
        LIVE.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::CoreOptionValue;

    #[test]
    fn declared_option_logging_groups_nes_and_ps_without_crossing() {
        // NES/audio: log detallado; PS: una línea por clave efectiva.
        assert!(logs_full_option_table("fceumm_sndvolume"));
        assert!(logs_full_option_table("fceumm_apu_1"));
        assert!(!logs_full_option_table("pcsx_rearmed_frameskip_type"));
        assert!(logs_effective_option("pcsx_rearmed_frameskip_type"));
        assert!(logs_effective_option("pcsx_rearmed_drc"));
        assert!(!logs_effective_option("fceumm_sndvolume"));
        assert!(!logs_effective_option("mgba_audio_low_pass_filter"));
        // Ninguna clave ajena entra en ninguno de los dos logs.
        for key in ["gambatte_log", "snes9x_region", "picodrive_drc"] {
            assert!(!logs_full_option_table(key));
            assert!(!logs_effective_option(key));
        }
    }

    // libretro rumble effects: 0 = STRONG, 1 = WEAK (retro_rumble_effect).
    const EFFECT_STRONG: c_uint = 0;
    const EFFECT_WEAK: c_uint = 1;

    #[test]
    fn rumble_callback_last_writer_wins_like_nextui() {
        // Mismo fotograma: STRONG(65535) y luego WEAK(0) => queda 0, como
        // `VIB_setStrength` de NextUI (sin filtrar por efecto ni puerto).
        let accepted = unsafe { core_set_rumble_state(0, EFFECT_STRONG, 65535) };
        assert!(accepted, "el callback real acepta (NextUI devuelve true)");
        assert_eq!(QUEUED_STRENGTH.load(Ordering::Relaxed), 65535);
        let accepted = unsafe { core_set_rumble_state(0, EFFECT_WEAK, 0) };
        assert!(accepted);
        assert_eq!(
            QUEUED_STRENGTH.load(Ordering::Relaxed),
            0,
            "la última llamada manda"
        );
        // Otro puerto también encola (port ignorado, como en NextUI).
        let _ = unsafe { core_set_rumble_state(1, EFFECT_STRONG, 32768) };
        assert_eq!(QUEUED_STRENGTH.load(Ordering::Relaxed), 32768);
        QUEUED_STRENGTH.store(0, Ordering::Relaxed);
    }

    #[test]
    fn rumble_tick_applies_nextui_vib_thread_rule() {
        // Sin cambio: nada que escribir.
        assert_eq!(rumble_tick(0, 0, 0), (0, 0, None));
        assert_eq!(rumble_tick(400, 400, 0), (400, 0, None));
        // Subir a >0 aplica al instante (umbral strength > 0).
        assert_eq!(rumble_tick(0, 400, 0), (400, 0, Some(true)));
        // Bajar a 0 se pospone exactamente DEFER_FRAMES=3 ticks...
        assert_eq!(rumble_tick(400, 0, 0), (400, 1, None));
        assert_eq!(rumble_tick(400, 0, 1), (400, 2, None));
        assert_eq!(rumble_tick(400, 0, 2), (400, 3, None));
        // ...y al cuarto aplica el 0.
        assert_eq!(rumble_tick(400, 0, 3), (0, 0, Some(false)));
        // Si durante el defer la fuerza vuelve a subir, aplica al instante.
        assert_eq!(rumble_tick(400, 800, 2), (800, 0, Some(true)));
        // Cambio entre valores >0: aplica al instante, sin defer.
        assert_eq!(rumble_tick(400, 800, 0), (800, 0, Some(true)));
    }

    #[test]
    fn rumble_force_off_zeroes_queue_and_motor_immediately() {
        QUEUED_STRENGTH.store(65535, Ordering::Relaxed);
        let sync = RumbleSync::new();
        sync.force_off();
        assert_eq!(
            QUEUED_STRENGTH.load(Ordering::Relaxed),
            0,
            "menú/suspender/salir: 0 al instante"
        );
        assert!(!start_platform::system::rumble_motor_is_on());
        drop(sync);
        assert!(!start_platform::system::rumble_motor_is_on());
    }

    #[test]
    fn xrgb8888_becomes_start_gfx_rgb() {
        // XRGB8888 little-endian: B, G, R, X.
        assert_eq!(
            pixel_rgb(PixelFormat::Xrgb8888, &[0x34, 0x12, 0x56, 0xff]),
            0x561234
        );
    }

    #[test]
    fn rgb565_and_rgb1555_expand_to_eight_bits() {
        assert_eq!(pixel_rgb(PixelFormat::Rgb565, &[0x1f, 0x00]), 0x0000ff);
        assert_eq!(pixel_rgb(PixelFormat::Rgb1555, &[0x1f, 0x00]), 0x0000ff);
        assert_eq!(pixel_rgb(PixelFormat::Rgb565, &[0x00, 0xf8]), 0xff0000);
    }

    /// Referencia píxel a píxel: la misma lógica de la ruta lenta.
    fn reference_frame(format: PixelFormat, src: &[u8], cols: usize, rows: usize) -> Vec<u32> {
        let bpp = format.bytes_per_pixel();
        let stride = cols * bpp;
        let mut out = vec![0u32; cols * rows];
        for y in 0..rows {
            let line = &src[y * stride..(y + 1) * stride];
            for x in 0..cols {
                out[y * cols + x] = pixel_rgb(format, &line[x * bpp..]);
            }
        }
        out
    }

    #[test]
    fn fast_path_xrgb8888_matches_pixel_rgb_byte_exactly() {
        // Imagen sintética 5x3 con bordes (primero/último píxel en
        // extremos 0x00/0xff) y valores variados por byte.
        let (cols, rows) = (5usize, 3usize);
        let mut src: Vec<u8> = (0..cols * rows * 4)
            .map(|i| (i as u32).wrapping_mul(37).wrapping_add(11) as u8)
            .collect();
        src[0..4].copy_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        let last = src.len() - 4;
        src[last..].copy_from_slice(&[0xff, 0x80, 0x01, 0x7e]);
        let expected = reference_frame(PixelFormat::Xrgb8888, &src, cols, rows);
        let mut dst = vec![0xdead_beefu32; cols * rows];
        assert!(convert_frame_pixels(
            PixelFormat::Xrgb8888,
            &src,
            cols,
            rows,
            cols * 4,
            &mut dst
        ));
        assert_eq!(dst, expected);
        assert_eq!(dst[0], 0x000000);
        assert_eq!(dst[cols * rows - 1], 0x0180ff);
    }

    #[test]
    fn fast_path_rgb565_matches_pixel_rgb_exactly() {
        // Valores 565 de borde (negro/blanco/primarios) + patrón fijo.
        let pixels: [u16; 12] = [
            0x0000, 0xffff, 0xf800, 0x07e0, 0x001f, 0xffe0, 0x1234, 0xabcd, 0x8001, 0x4208, 0x0001,
            0xf7df,
        ];
        let (cols, rows) = (6usize, 2usize);
        let mut src = Vec::with_capacity(cols * rows * 2);
        for p in pixels {
            src.extend_from_slice(&p.to_le_bytes());
        }
        let expected = reference_frame(PixelFormat::Rgb565, &src, cols, rows);
        let mut dst = vec![0xdead_beefu32; cols * rows];
        assert!(convert_frame_pixels(
            PixelFormat::Rgb565,
            &src,
            cols,
            rows,
            cols * 2,
            &mut dst
        ));
        assert_eq!(dst, expected);
        assert_eq!(dst[0], 0x000000);
        assert_eq!(dst[1], 0xffffff);
        assert_eq!(dst[2], 0xff0000);
    }

    #[test]
    fn fast_path_rgb1555_matches_pixel_rgb_and_ignores_alpha_bit() {
        // 13 píxeles: un bloque desenrollado de 8 + resto escalar de 5.
        // El bit 15 no aporta nada: 0xffff (con alpha) es blanco y
        // 0x8000 (sólo alpha) es negro, exactamente como `pixel_rgb`.
        let pixels: [u16; 13] = [
            0x0000, 0xffff, 0x8000, 0x7c00, 0x03e0, 0x001f, 0x1234, 0xabcd, 0x8001, 0x4208, 0x0001,
            0xf7df, 0x55aa,
        ];
        let (cols, rows) = (13usize, 1usize);
        let mut src = Vec::with_capacity(cols * rows * 2);
        for p in pixels {
            src.extend_from_slice(&p.to_le_bytes());
        }
        let expected = reference_frame(PixelFormat::Rgb1555, &src, cols, rows);
        let mut dst = vec![0xdead_beefu32; cols * rows];
        assert!(convert_frame_pixels(
            PixelFormat::Rgb1555,
            &src,
            cols,
            rows,
            cols * 2,
            &mut dst
        ));
        assert_eq!(dst, expected);
        assert_eq!(dst[0], 0x000000);
        assert_eq!(dst[1], 0xffffff, "bit 15 fijado: sigue blanco");
        assert_eq!(dst[2], 0x000000, "sólo el bit de alpha: negro");
        assert_eq!(dst[3], 0xff0000);
        assert_eq!(dst[4], 0x00ff00);
        assert_eq!(dst[5], 0x0000ff);
    }

    /// Bytes sintéticos deterministas (LCG) con bordes: primer píxel a
    /// cero y último a `0xff`, que en los tres formatos dan `0x000000`
    /// y `0xffffff` respectivamente.
    fn synthetic_frame_bytes(format: PixelFormat, cols: usize, rows: usize) -> Vec<u8> {
        let bpp = format.bytes_per_pixel();
        let mut state = 0x9e37_79b9u32;
        let mut src = Vec::with_capacity(cols * rows * bpp);
        for _ in 0..cols * rows * bpp {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            src.push((state >> 24) as u8);
        }
        src[..bpp].fill(0);
        let last = src.len() - bpp;
        src[last..].fill(0xff);
        src
    }

    #[test]
    fn fast_path_512_wide_matches_pixel_rgb_for_all_formats() {
        // Equivalencia byte a byte contra la referencia lenta a ancho
        // 512 (típico de consola) en varias alturas y los tres formatos.
        let cols = 512usize;
        for format in [
            PixelFormat::Xrgb8888,
            PixelFormat::Rgb565,
            PixelFormat::Rgb1555,
        ] {
            for rows in [1usize, 2, 3, 7] {
                let src = synthetic_frame_bytes(format, cols, rows);
                let expected = reference_frame(format, &src, cols, rows);
                let mut dst = vec![0xdead_beefu32; cols * rows];
                assert!(
                    convert_frame_pixels(
                        format,
                        &src,
                        cols,
                        rows,
                        cols * format.bytes_per_pixel(),
                        &mut dst
                    ),
                    "{format:?} {cols}x{rows} debe usar la vía rápida"
                );
                assert_eq!(dst, expected, "{format:?} {cols}x{rows}");
                assert_eq!(dst[0], 0x000000, "{format:?} {cols}x{rows}");
                assert_eq!(
                    dst[cols * rows - 1],
                    0x00ff_ffff,
                    "{format:?} {cols}x{rows}"
                );
            }
        }
    }

    #[test]
    fn fast_path_rejects_other_formats_strides_and_short_buffers() {
        // Stride con padding y buffer corto devuelven false sin tocar
        // dst: manda la ruta lenta. Los tres formatos tienen vía
        // rápida, así que el rechazo ya no es por formato sino por
        // stride/longitud (también para RGB1555).
        let src = vec![0xabu8; 64];
        let mut dst = vec![0x1122_3344u32; 16];
        assert!(!convert_frame_pixels(
            PixelFormat::Rgb1555,
            &src,
            4,
            4,
            9,
            &mut dst
        ));
        assert!(!convert_frame_pixels(
            PixelFormat::Rgb1555,
            &src[..10],
            4,
            4,
            8,
            &mut dst
        ));
        assert!(!convert_frame_pixels(
            PixelFormat::Xrgb8888,
            &src,
            4,
            4,
            20,
            &mut dst
        ));
        assert!(!convert_frame_pixels(
            PixelFormat::Rgb565,
            &src[..10],
            4,
            4,
            8,
            &mut dst
        ));
        assert!(dst.iter().all(|p| *p == 0x1122_3344));
    }

    #[test]
    fn default_dirs_prefers_bios_folder() {
        let root = Path::new("/mnt/sdcard");
        let (system, saves) = default_dirs(root);
        assert!(system.ends_with("Bios") || system.ends_with("bios"));
        assert_eq!(saves, root.join("Saves"));
    }

    // Environment ABI de prueba: ninguna función se llama, sólo se entregan
    // punteros válidos al `Host` sintético que exercita los callbacks.
    unsafe extern "C" fn stub_void() {}
    unsafe extern "C" fn stub_version() -> c_uint {
        1
    }
    unsafe extern "C" fn stub_av(_: *mut crate::ffi::SystemAvInfo) {}
    unsafe extern "C" fn stub_env(_: crate::ffi::EnvironmentFn) {}
    unsafe extern "C" fn stub_video(_: crate::ffi::VideoRefreshFn) {}
    unsafe extern "C" fn stub_sample(_: crate::ffi::AudioSampleFn) {}
    unsafe extern "C" fn stub_batch(_: crate::ffi::AudioBatchFn) {}
    unsafe extern "C" fn stub_poll(_: crate::ffi::InputPollFn) {}
    unsafe extern "C" fn stub_state(_: crate::ffi::InputStateFn) {}
    unsafe extern "C" fn stub_port(_: c_uint, _: c_uint) {}
    unsafe extern "C" fn stub_load(_: *const crate::ffi::GameInfo) -> bool {
        true
    }
    unsafe extern "C" fn stub_unload() {}
    unsafe extern "C" fn stub_reset() {}
    unsafe extern "C" fn stub_run() {}
    unsafe extern "C" fn stub_size() -> usize {
        0
    }
    unsafe extern "C" fn stub_serialize(_: *mut c_void, _: usize) -> bool {
        true
    }
    unsafe extern "C" fn stub_unserialize(_: *const c_void, _: usize) -> bool {
        true
    }
    unsafe extern "C" fn stub_memory(_: c_uint) -> *mut c_void {
        ptr::null_mut()
    }
    unsafe extern "C" fn stub_memory_size(_: c_uint) -> usize {
        0
    }

    fn stub_api() -> Api {
        Api {
            init: stub_void,
            deinit: stub_void,
            api_version: stub_version,
            get_system_info: None,
            get_system_av_info: stub_av,
            set_environment: stub_env,
            set_video_refresh: stub_video,
            set_audio_sample: stub_sample,
            set_audio_sample_batch: stub_batch,
            set_input_poll: stub_poll,
            set_input_state: stub_state,
            set_controller_port_device: stub_port,
            load_game: stub_load,
            unload_game: stub_unload,
            reset: stub_reset,
            run: stub_run,
            serialize_size: Some(stub_size),
            serialize: Some(stub_serialize),
            unserialize: Some(stub_unserialize),
            get_memory_data: Some(stub_memory),
            get_memory_size: Some(stub_memory_size),
            cheat_reset: None,
            cheat_set: None,
        }
    }

    fn stub_host(saved: &BTreeMap<String, String>) -> Host {
        Host::new(
            None,
            stub_api(),
            CoreInfo::default(),
            Path::new("/tmp/system"),
            Path::new("/tmp/saves"),
            saved,
            false,
        )
        .unwrap()
    }

    fn stub_libretro_core(sample_rate: f64) -> LibretroCore {
        let mut host = stub_host(&BTreeMap::new());
        host.av.sample_rate = sample_rate;
        LibretroCore {
            host,
            loaded: false,
            sink: Sink::new(),
            resampler: Some(Resampler::new(sample_rate, f64::from(OUTPUT_HZ))),
            audio_quality: crate::audio::RESAMPLER_QUALITY_MAX,
            audio_rate: sample_rate,
            drc_level: Level::new(),
            drc_primed: false,
            last_pump: None,
        }
    }

    #[test]
    fn sync_audio_rate_recreates_resampler_on_frequency_change() {
        let mut core = stub_libretro_core(44100.0);
        assert_eq!(core.audio_rate, 44100.0);
        assert!(core.resampler.is_some());

        // `SET_SYSTEM_AV_INFO` altera la frecuencia del core.
        core.host.av.sample_rate = 48000.0;
        core.sync_audio_rate();
        assert_eq!(core.audio_rate, 48000.0);
        assert!(core.resampler.is_some());

        // Sin cambio de frecuencia no se recrea (audio_rate ya coincide).
        core.sync_audio_rate();
        assert_eq!(core.audio_rate, 48000.0);
        assert!(core.resampler.is_some());
    }

    #[test]
    fn sync_audio_rate_falls_back_to_output_hz_for_invalid_rate() {
        let mut core = stub_libretro_core(44100.0);
        core.host.av.sample_rate = f64::NAN;
        core.sync_audio_rate();
        assert_eq!(core.audio_rate, f64::from(OUTPUT_HZ));
        assert!(core.resampler.is_some());

        core.host.av.sample_rate = -1.0;
        core.audio_rate = 44100.0;
        core.sync_audio_rate();
        assert_eq!(core.audio_rate, f64::from(OUTPUT_HZ));
    }

    unsafe extern "C" fn test_set_eject(_ejected: bool) -> bool {
        true
    }
    unsafe extern "C" fn test_get_eject() -> bool {
        true
    }
    unsafe extern "C" fn test_get_index() -> c_uint {
        7
    }
    unsafe extern "C" fn test_set_index(_index: c_uint) -> bool {
        true
    }
    unsafe extern "C" fn test_get_num_images() -> c_uint {
        3
    }
    unsafe extern "C" fn test_replace_image(_index: c_uint, _path: *const c_char) -> bool {
        true
    }
    unsafe extern "C" fn test_add_image() -> bool {
        true
    }
    unsafe extern "C" fn test_get_image_path(_index: c_uint, _s: *mut c_char, _len: usize) -> bool {
        true
    }

    #[test]
    fn environment_reports_av_bitmasks_language_and_overscan() {
        let mut host = stub_host(&BTreeMap::new());
        let _active = unsafe { Active::new(&mut host as *mut Host) };

        let mut av: c_uint = 0;
        assert!(unsafe {
            environment(
                ffi::GET_AUDIO_VIDEO_ENABLE,
                (&mut av as *mut c_uint).cast::<c_void>(),
            )
        });
        assert_eq!(av, ffi::AV_ENABLE_VIDEO | ffi::AV_ENABLE_AUDIO);

        let mut masks = false;
        assert!(unsafe {
            environment(
                ffi::GET_INPUT_BITMASKS,
                (&mut masks as *mut bool).cast::<c_void>(),
            )
        });
        assert!(masks);

        let mut language: c_uint = 99;
        assert!(unsafe {
            environment(
                ffi::GET_LANGUAGE,
                (&mut language as *mut c_uint).cast::<c_void>(),
            )
        });
        assert_eq!(language, 0);

        let mut overscan = false;
        assert!(unsafe {
            environment(
                ffi::GET_OVERSCAN,
                (&mut overscan as *mut bool).cast::<c_void>(),
            )
        });
        assert!(overscan);
        assert!(unsafe {
            environment(
                ffi::SET_ROTATION,
                (&mut language as *mut c_uint).cast::<c_void>(),
            )
        });
        assert!(unsafe {
            environment(
                ffi::SET_SUPPORT_NO_GAME,
                (&mut overscan as *mut bool).cast::<c_void>(),
            )
        });

        let mut log = LogCallback { log: ptr::null() };
        assert!(unsafe {
            environment(
                ffi::GET_LOG_INTERFACE,
                (&mut log as *mut LogCallback).cast(),
            )
        });
        assert!(!log.log.is_null());
    }

    #[test]
    fn disk_control_callbacks_are_read_from_the_core() {
        let mut host = stub_host(&BTreeMap::new());
        let classic = DiskControlInterface {
            set_eject_state: test_set_eject,
            get_eject_state: test_get_eject,
            get_image_index: test_get_index,
            set_image_index: test_set_index,
            get_num_images: test_get_num_images,
            replace_image_index: test_replace_image,
            add_image_index: test_add_image,
        };
        let mut buffer = classic;
        {
            let _active = unsafe { Active::new(&mut host as *mut Host) };
            assert!(unsafe {
                environment(
                    ffi::SET_DISK_CONTROL_INTERFACE,
                    (&mut buffer as *mut DiskControlInterface).cast::<c_void>(),
                )
            });
        }
        let stored = host.disk.unwrap();
        assert_eq!(
            stored.get_num_images as usize,
            test_get_num_images as *const () as usize
        );
        assert!(stored.set_initial_image.is_none());

        let ext = DiskControlExtInterface {
            get_image_path: Some(test_get_image_path),
            ..stored
        };
        let mut buffer = ext;
        {
            let _active = unsafe { Active::new(&mut host as *mut Host) };
            assert!(unsafe {
                environment(
                    ffi::SET_DISK_CONTROL_EXT_INTERFACE,
                    (&mut buffer as *mut DiskControlExtInterface).cast::<c_void>(),
                )
            });
        }
        assert_eq!(
            host.disk.unwrap().get_image_path.map(|f| f as usize),
            Some(test_get_image_path as *const () as usize)
        );
    }

    #[test]
    fn need_fullpath_does_not_read_the_rom_into_memory() {
        let missing = Path::new("/tmp/start-player-need-fullpath-no-such-rom");
        assert!(content_bytes(missing, true).unwrap().is_none());

        let root = tempfile::tempdir().unwrap();
        let rom = root.path().join("game.gba");
        std::fs::write(&rom, b"rom").unwrap();
        assert_eq!(content_bytes(&rom, false).unwrap(), Some(b"rom".to_vec()));
    }

    #[test]
    fn declared_extensions_and_block_extract_gate_archives() {
        let mut info = CoreInfo {
            valid_extensions: "gba|zip".to_owned(),
            ..CoreInfo::default()
        };
        assert!(info.supports_extension("zip"));
        assert!(info.supports_extension("GBA"));
        assert!(!info.supports_extension("m3u"));
        info.valid_extensions.clear();
        assert!(info.supports_extension("m3u"));
        info.valid_extensions = "gba".to_owned();
        info.block_extract = true;
        assert!(info.supports_extension("m3u"));
    }

    #[test]
    fn cores_without_save_states_still_open_but_report_state_error() {
        let mut api = stub_api();
        api.serialize_size = None;
        api.serialize = None;
        api.unserialize = None;
        let mut core = stub_core(api);
        assert!(matches!(
            RetroCore::serialize(&mut core),
            Err(CoreError::State)
        ));
        assert!(matches!(
            RetroCore::unserialize(&mut core, &[1]),
            Err(CoreError::State)
        ));
    }

    unsafe fn get_variable(_host: &Host, key: &CStr) -> Option<String> {
        let mut out: *const c_char = ptr::null();
        let mut var = Variable {
            key: key.as_ptr(),
            value: (&mut out as *mut *const c_char).cast::<c_char>(),
        };
        let ok = environment(
            ffi::GET_VARIABLE,
            (&mut var as *mut Variable).cast::<c_void>(),
        );
        if !ok || out.is_null() {
            return None;
        }
        CStr::from_ptr(out).to_str().ok().map(str::to_owned)
    }

    unsafe fn variable_update(_host: &Host) -> bool {
        let mut update = false;
        environment(
            ffi::GET_VARIABLE_UPDATE,
            (&mut update as *mut bool).cast::<c_void>(),
        );
        update
    }

    #[test]
    fn legacy_variables_are_seeded_before_load_and_get_variable_responds() {
        let mut host = stub_host(&BTreeMap::new());
        let _active = unsafe { Active::new(&mut host as *mut Host) };
        unsafe { variable_update(&host) }; // consume la siembra inicial

        let key = CString::new("mode").unwrap();
        let raw = CString::new("Mode; fast|slow").unwrap();
        // Terminador NULL: la ABI legacy lee hasta `key == NULL`.
        let variables = [
            Variable {
                key: key.as_ptr(),
                value: raw.as_ptr(),
            },
            Variable {
                key: ptr::null(),
                value: ptr::null(),
            },
        ];
        assert!(unsafe { environment(ffi::SET_VARIABLES, variables.as_ptr() as *mut c_void,) });
        assert_eq!(
            unsafe { get_variable(&host, &key) }.as_deref(),
            Some("fast")
        );
        assert!(unsafe { variable_update(&host) });
        assert!(!unsafe { variable_update(&host) });
    }

    #[test]
    fn v1_core_options_normalize_defaults_and_saved_overrides() {
        let mut saved = BTreeMap::new();
        saved.insert("mode".to_owned(), "slow".to_owned());
        let mut host = stub_host(&saved);
        let _active = unsafe { Active::new(&mut host as *mut Host) };
        unsafe { variable_update(&host) };

        let key = CString::new("mode").unwrap();
        let desc = CString::new("Mode").unwrap();
        let fast = CString::new("fast").unwrap();
        let slow = CString::new("slow").unwrap();
        let label_fast = CString::new("Fast").unwrap();
        let label_slow = CString::new("Slow").unwrap();
        let mut definition = CoreOptionDefinition {
            key: key.as_ptr(),
            desc: desc.as_ptr(),
            default_value: fast.as_ptr(),
            ..CoreOptionDefinition::default()
        };
        definition.values[0] = CoreOptionValue {
            value: fast.as_ptr(),
            label: label_fast.as_ptr(),
        };
        definition.values[1] = CoreOptionValue {
            value: slow.as_ptr(),
            label: label_slow.as_ptr(),
        };
        let definitions = [definition, CoreOptionDefinition::default()];

        assert!(unsafe { environment(ffi::SET_CORE_OPTIONS, definitions.as_ptr() as *mut c_void) });
        assert_eq!(
            unsafe { get_variable(&host, &key) }.as_deref(),
            Some("slow")
        );
        assert_eq!(host.table.options()[0].label_for("fast"), "Fast");
        assert_eq!(host.table.options()[0].label_for("slow"), "Slow");
        assert!(unsafe { variable_update(&host) });
    }

    #[test]
    fn v2_core_options_keep_categories_and_display_visibility() {
        let mut host = stub_host(&BTreeMap::new());
        let _active = unsafe { Active::new(&mut host as *mut Host) };
        unsafe { variable_update(&host) };

        // Los cores V2 modernos consultan la versión por 52 antes de declarar.
        let mut version: c_uint = 0;
        assert!(unsafe {
            environment(
                ffi::GET_CORE_OPTIONS_VERSION_MODERN,
                (&mut version as *mut c_uint).cast::<c_void>(),
            )
        });
        assert_eq!(version, 2);

        let cat_key = CString::new("video").unwrap();
        let cat_desc = CString::new("Video").unwrap();
        let category = CoreOptionV2Category {
            key: cat_key.as_ptr(),
            desc: cat_desc.as_ptr(),
            ..CoreOptionV2Category::default()
        };
        let mut categories = [category, CoreOptionV2Category::default()];

        let key = CString::new("scale").unwrap();
        let desc = CString::new("Scaling").unwrap();
        let desc_cat = CString::new("Internal scaling").unwrap();
        let one = CString::new("1x").unwrap();
        let two = CString::new("2x").unwrap();
        let mut definition = CoreOptionV2Definition {
            key: key.as_ptr(),
            desc: desc.as_ptr(),
            desc_categorized: desc_cat.as_ptr(),
            category_key: cat_key.as_ptr(),
            default_value: one.as_ptr(),
            ..CoreOptionV2Definition::default()
        };
        definition.values[0] = CoreOptionValue {
            value: one.as_ptr(),
            label: one.as_ptr(),
        };
        definition.values[1] = CoreOptionValue {
            value: two.as_ptr(),
            label: two.as_ptr(),
        };
        let mut definitions = [definition, CoreOptionV2Definition::default()];
        let v2 = CoreOptionsV2 {
            definitions: definitions.as_mut_ptr(),
            categories: categories.as_mut_ptr(),
        };

        assert!(unsafe {
            environment(
                ffi::SET_CORE_OPTIONS_V2,
                (&v2 as *const CoreOptionsV2).cast_mut().cast::<c_void>(),
            )
        });
        assert_eq!(unsafe { get_variable(&host, &key) }.as_deref(), Some("1x"));
        assert_eq!(host.table.options()[0].category_key, "video");
        let rows =
            crate::options::visible_rows(host.table.options(), host.table.categories(), None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, crate::options::OptionRowKind::Category);

        let display = CoreOptionDisplay {
            key: key.as_ptr(),
            visible: false,
        };
        assert!(unsafe {
            environment(
                ffi::SET_CORE_OPTIONS_DISPLAY_MODERN,
                (&display as *const CoreOptionDisplay)
                    .cast_mut()
                    .cast::<c_void>(),
            )
        });
        assert!(host.table.options()[0].hidden);
        assert_eq!(unsafe { get_variable(&host, &key) }.as_deref(), Some("1x"));
        assert!(crate::options::visible_rows(
            host.table.options(),
            host.table.categories(),
            Some("video"),
        )
        .is_empty());
    }

    #[test]
    fn v1_info_is_copied_to_the_option() {
        let key = CString::new("mode").unwrap();
        let desc = CString::new("Mode").unwrap();
        let info = CString::new("Info de la opcion V1").unwrap();
        let fast = CString::new("fast").unwrap();
        let mut definition = CoreOptionDefinition {
            key: key.as_ptr(),
            desc: desc.as_ptr(),
            info: info.as_ptr(),
            default_value: fast.as_ptr(),
            ..CoreOptionDefinition::default()
        };
        definition.values[0] = CoreOptionValue {
            value: fast.as_ptr(),
            label: fast.as_ptr(),
        };
        let option = unsafe { from_v1(&definition) }.unwrap();
        assert_eq!(option.info.as_deref(), Some("Info de la opcion V1"));
        assert_eq!(option.desc, "Mode");
    }

    #[test]
    fn v2_info_prioritizes_categorized_and_category_info_is_copied() {
        let cat_key = CString::new("video").unwrap();
        let cat_desc = CString::new("Video").unwrap();
        let cat_info = CString::new("Info de la categoria").unwrap();
        let category = CoreOptionV2Category {
            key: cat_key.as_ptr(),
            desc: cat_desc.as_ptr(),
            info: cat_info.as_ptr(),
        };
        let categories = [category, CoreOptionV2Category::default()];
        let cats = unsafe { read_categories(categories.as_ptr()) };
        assert_eq!(cats.len(), 1);
        assert_eq!(cats[0].info.as_deref(), Some("Info de la categoria"));

        let key = CString::new("scale").unwrap();
        let desc = CString::new("Scaling").unwrap();
        let desc_cat = CString::new("Internal scaling").unwrap();
        let info = CString::new("Info plana").unwrap();
        let info_cat = CString::new("Info categorizada").unwrap();
        let one = CString::new("1x").unwrap();
        let mut definition = CoreOptionV2Definition {
            key: key.as_ptr(),
            desc: desc.as_ptr(),
            desc_categorized: desc_cat.as_ptr(),
            info: info.as_ptr(),
            info_categorized: info_cat.as_ptr(),
            category_key: cat_key.as_ptr(),
            default_value: one.as_ptr(),
            ..CoreOptionV2Definition::default()
        };
        definition.values[0] = CoreOptionValue {
            value: one.as_ptr(),
            label: one.as_ptr(),
        };
        let option = unsafe { from_v2(&definition, &cats) }.unwrap();
        assert_eq!(option.info.as_deref(), Some("Info categorizada"));
        assert_eq!(option.desc, "Scaling", "desc plano como etiqueta base");

        // Sin categoria: manda info plana aunque haya info_categorized.
        let mut free_def = definition;
        free_def.category_key = ptr::null();
        let free = unsafe { from_v2(&free_def, &cats) }.unwrap();
        assert_eq!(free.info.as_deref(), Some("Info plana"));
    }

    #[test]
    fn intl_prefers_us_table_over_local() {
        // CMD 54 moderno (INTL V1): con .us y .local no nulas, gana .us.
        let mut host = stub_host(&BTreeMap::new());
        let _active = unsafe { Active::new(&mut host as *mut Host) };
        unsafe { variable_update(&host) };
        let key = CString::new("mode").unwrap();
        let desc_us = CString::new("US mode").unwrap();
        let desc_local = CString::new("Local mode").unwrap();
        let fast = CString::new("fast").unwrap();
        let slow = CString::new("slow").unwrap();
        let make_def = |desc: &CString, default: &CString| {
            let mut definition = CoreOptionDefinition {
                key: key.as_ptr(),
                desc: desc.as_ptr(),
                default_value: default.as_ptr(),
                ..CoreOptionDefinition::default()
            };
            definition.values[0] = CoreOptionValue {
                value: fast.as_ptr(),
                label: fast.as_ptr(),
            };
            definition.values[1] = CoreOptionValue {
                value: slow.as_ptr(),
                label: slow.as_ptr(),
            };
            definition
        };
        let mut us_defs = [make_def(&desc_us, &fast), CoreOptionDefinition::default()];
        let mut local_defs = [
            make_def(&desc_local, &slow),
            CoreOptionDefinition::default(),
        ];
        let intl = CoreOptionsIntl {
            us: us_defs.as_mut_ptr(),
            local: local_defs.as_mut_ptr(),
        };
        assert!(unsafe {
            environment(
                ffi::SET_CORE_OPTIONS_INTL_MODERN,
                (&intl as *const CoreOptionsIntl)
                    .cast_mut()
                    .cast::<c_void>(),
            )
        });
        assert_eq!(host.table.options()[0].desc, "US mode");
        assert_eq!(
            unsafe { get_variable(&host, &key) }.as_deref(),
            Some("fast")
        );
    }

    #[test]
    fn set_variables_redeclare_preserves_current_value() {
        // Re-declaracion legacy en runtime: el valor corriente (cambiado
        // por el usuario, aun sin guardar) no vuelve al default.
        let mut host = stub_host(&BTreeMap::new());
        let _active = unsafe { Active::new(&mut host as *mut Host) };
        unsafe { variable_update(&host) };
        let key = CString::new("mode").unwrap();
        let raw = CString::new("Mode; fast|slow").unwrap();
        // Terminador NULL: la ABI legacy lee hasta `key == NULL`.
        let variables = [
            Variable {
                key: key.as_ptr(),
                value: raw.as_ptr(),
            },
            Variable {
                key: ptr::null(),
                value: ptr::null(),
            },
        ];
        assert!(unsafe { environment(ffi::SET_VARIABLES, variables.as_ptr() as *mut c_void) });
        assert_eq!(
            unsafe { get_variable(&host, &key) }.as_deref(),
            Some("fast")
        );
        // El usuario cambia el valor en el menu...
        host.store_value("mode", "slow");
        // ...y el core re-declara las mismas variables.
        assert!(unsafe { environment(ffi::SET_VARIABLES, variables.as_ptr() as *mut c_void) });
        assert_eq!(
            unsafe { get_variable(&host, &key) }.as_deref(),
            Some("slow")
        );
        // La informacion legacy sigue siendo None (sin info en la ABI vieja).
        assert_eq!(host.table.options()[0].info, None);
    }

    #[test]
    fn set_audio_resampling_quality_recreates_only_the_resampler() {
        let mut core = stub_libretro_core(44_100.0);
        assert_eq!(core.resampler.as_ref().unwrap().quality(), 3);
        core.set_audio_resampling_quality(0);
        let r = core.resampler.as_ref().unwrap();
        assert_eq!(r.quality(), 0);
        assert!(r.is_linear());
        assert_eq!(core.audio_rate, 44_100.0);
        // Un cambio de tasa posterior conserva la calidad elegida.
        core.host.av.sample_rate = 48_000.0;
        core.sync_audio_rate();
        assert_eq!(core.resampler.as_ref().unwrap().quality(), 0);
        assert_eq!(core.audio_rate, 48_000.0);
        // Valores fuera de rango clamplen a Max.
        core.set_audio_resampling_quality(99);
        assert_eq!(core.resampler.as_ref().unwrap().quality(), 3);
    }

    #[test]
    fn resampler_or_new_preserves_existing_and_creates_only_when_absent() {
        // Existente Low ya usado (ratio aplicado e historial avanzado):
        // debe sobrevivir intacto aunque se pida otra calidad/tasa.
        let mut existing = Resampler::with_quality(44_100.0, f64::from(OUTPUT_HZ), 0);
        existing.set_ratio(1.003);
        let src: Vec<i16> = (0..256).flat_map(|i| [i, i]).collect();
        let mut out = Vec::new();
        existing.process(&src, &mut out);
        let kept = resampler_or_new(Some(existing), 48_000.0, f64::from(OUTPUT_HZ), 3);
        assert_eq!(kept.quality(), 0);
        assert!(kept.is_linear());
        assert!((kept.ratio() - 1.003).abs() < 1e-9);
        // Sin existente se crea uno nuevo con la calidad/tasa pedidas.
        let created = resampler_or_new(None, 44_100.0, f64::from(OUTPUT_HZ), 2);
        assert_eq!(created.quality(), 2);
        assert_eq!(created.taps(), 32);
        assert!((created.ratio() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn pump_audio_primes_drc_only_when_ring_reaches_target_and_sticks() {
        // Integración sin ALSA: el `Sink` de stub solo aporta su ring
        // en memoria; `pump_audio` decide `drc_primed` con lo encolado
        // ANTES de cada burst, como en la sesión real.
        let mut core = stub_libretro_core(48_000.0);
        assert!(!core.drc_primed, "recién abierto: sin primed");
        assert_eq!(core.audio_ring_stats(), (0, 0, 0));
        let burst = vec![0i16; 512 * 2];
        let push_frames = |core: &LibretroCore, frames: usize| {
            core.sink.ring().push(&vec![0i16; frames * 2]);
        };

        // Anillo vacío: sin primed y ratio solo `dt_scale`.
        core.host.audio = burst.clone();
        core.pump_audio(20, 1.01);
        assert!(!core.drc_primed, "queued=0 no prima");
        let ratio = core.resampler.as_ref().unwrap().ratio();
        assert!((ratio - 1.01).abs() < 1e-12, "sin primed ratio={ratio}");

        // Justo bajo el objetivo (3199 < 3200): sigue sin primar.
        core.sink.ring().clear();
        push_frames(&core, 3_199);
        core.host.audio = burst.clone();
        core.pump_audio(20, 1.01);
        assert!(!core.drc_primed, "queued=3199 no prima");

        // En el objetivo: prima antes de procesar este burst.
        core.sink.ring().clear();
        push_frames(&core, 3_200);
        core.host.audio = burst.clone();
        core.pump_audio(20, 1.01);
        assert!(core.drc_primed, "queued=3200 prima");

        // Pegajosa en la sesión: vaciar el anillo no la desarma (el
        // único reset es `start_audio`, no unit-testeable sin ALSA).
        core.sink.ring().clear();
        core.host.audio = burst;
        core.pump_audio(20, 1.01);
        assert!(core.drc_primed, "primed se mantiene aunque queued baje a 0");
    }

    #[test]
    fn analog_state_uses_libretro_port_index_and_axis_order() {
        let analog = [[[10, -20], [30, -40]], [[0, 0], [0, 0]]];
        assert_eq!(analog_value(&analog, 0, 0, ffi::ANALOG_X), 10);
        assert_eq!(analog_value(&analog, 0, 0, ffi::ANALOG_Y), -20);
        assert_eq!(analog_value(&analog, 0, 1, ffi::ANALOG_X), 30);
        assert_eq!(analog_value(&analog, 0, 1, ffi::ANALOG_Y), -40);
        assert_eq!(analog_value(&analog, 1, 0, ffi::ANALOG_X), 0);
        assert_eq!(analog_value(&analog, 9, 0, 0), 0);
    }

    #[test]
    fn controller_devices_respect_hardware_capabilities() {
        let controllers = vec![
            ("Standard".to_owned(), ffi::DEVICE_JOYPAD),
            ("DualShock 4".to_owned(), ffi::DEVICE_ANALOG),
        ];
        assert_eq!(
            choose_controller_ids(&controllers, true),
            (ffi::DEVICE_ANALOG, ffi::DEVICE_JOYPAD)
        );
        assert_eq!(
            choose_controller_ids(&controllers, false),
            (ffi::DEVICE_JOYPAD, ffi::DEVICE_JOYPAD)
        );
    }

    thread_local! {
        static CHEAT_CALLS: std::cell::RefCell<Vec<(u32, bool, String)>> =
            const { std::cell::RefCell::new(Vec::new()) };
        static FAKE_RAM: std::cell::RefCell<Vec<u8>> = std::cell::RefCell::new(vec![0; 64]);
    }

    unsafe extern "C" fn stub_cheat_reset() {
        CHEAT_CALLS.with(|calls| calls.borrow_mut().clear());
    }

    unsafe extern "C" fn stub_cheat_set(index: c_uint, enabled: bool, code: *const c_char) {
        let code = if code.is_null() {
            String::new()
        } else {
            CStr::from_ptr(code).to_string_lossy().into_owned()
        };
        CHEAT_CALLS.with(|calls| calls.borrow_mut().push((index, enabled, code)));
    }

    unsafe extern "C" fn fake_ram_data(id: c_uint) -> *mut c_void {
        assert_eq!(id, ffi::MEMORY_SYSTEM_RAM);
        FAKE_RAM.with(|ram| ram.borrow_mut().as_mut_ptr().cast())
    }

    unsafe extern "C" fn fake_ram_size(id: c_uint) -> usize {
        assert_eq!(id, ffi::MEMORY_SYSTEM_RAM);
        FAKE_RAM.with(|ram| ram.borrow().len())
    }

    fn stub_core(api: Api) -> LibretroCore {
        LibretroCore {
            host: Host::new(
                None,
                api,
                CoreInfo::default(),
                Path::new("/tmp/system"),
                Path::new("/tmp/saves"),
                &BTreeMap::new(),
                false,
            )
            .unwrap(),
            loaded: false,
            sink: Sink::new(),
            resampler: None,
            audio_quality: crate::audio::RESAMPLER_QUALITY_HIGH,
            audio_rate: 0.0,
            drc_level: Level::new(),
            drc_primed: false,
            last_pump: None,
        }
    }

    #[test]
    fn fceumm_sndvolume_is_10_before_first_run_unless_saved_override() {
        // `apply_declaration` → `apply_saved_options` → sync → `GET_VARIABLE_UPDATE`.
        let mut core = stub_core(stub_api());
        core.host.apply_declaration(
            vec![crate::options::CoreOption::from_legacy(
                "fceumm_sndvolume",
                "Master Volume; 0|1|2|3|4|5|6|7|8|9|10",
            )],
            None,
        );
        // `apply_declaration` tiene `default=0` en from_legacy; `apply_saved_options` injecta 10.
        core.apply_saved_options(&BTreeMap::new());
        assert_eq!(
            core.host
                .value_cache
                .get("fceumm_sndvolume")
                .and_then(|c| c.to_str().ok()),
            Some("10")
        );
        assert_eq!(
            core.host
                .table
                .values()
                .get("fceumm_sndvolume")
                .map(String::as_str),
            Some("10")
        );
        // `dirty` queda para el primer `retro_run` / `GET_VARIABLE_UPDATE`.
        assert!(core.host.table.take_update());
        // `GET_VARIABLE` devuelve "10" desde el primer frame.
        let key = std::ffi::CString::new("fceumm_sndvolume").unwrap();
        let mut var = Variable {
            key: key.as_ptr(),
            value: std::ptr::null(),
        };
        let _active = unsafe { Active::new(&mut core.host as *mut Host) };
        let ok =
            unsafe { environment(ffi::GET_VARIABLE, &mut var as *mut Variable as *mut c_void) };
        assert!(ok);
        assert_eq!(unsafe { CStr::from_ptr(var.value) }.to_str().unwrap(), "10");
        // override guardado válido gana
        let mut saved = BTreeMap::new();
        saved.insert("fceumm_sndvolume".to_owned(), "3".to_owned());
        core.apply_saved_options(&saved);
        assert_eq!(
            core.host
                .value_cache
                .get("fceumm_sndvolume")
                .and_then(|c| c.to_str().ok()),
            Some("3")
        );
    }

    #[test]
    fn get_variable_fills_value_when_input_value_is_null() {
        let mut core = stub_core(stub_api());
        core.host.apply_declaration(
            vec![crate::options::CoreOption::from_legacy(
                "fceumm_palette",
                "Palette; default|nes-classic|smooth-fbx|sony-cxa2025as-us",
            )],
            None,
        );
        core.set_option("fceumm_palette", "nes-classic");
        // Drena `dirty`.
        assert!(core.host.table.take_update());

        // libretro: `key` seteado, `value` llega NULL de entrada.
        let key = std::ffi::CString::new("fceumm_palette").unwrap();
        let mut var = Variable {
            key: key.as_ptr(),
            value: std::ptr::null(),
        };
        let _active = unsafe { Active::new(&mut core.host as *mut Host) };
        let ok =
            unsafe { environment(ffi::GET_VARIABLE, &mut var as *mut Variable as *mut c_void) };
        assert!(ok, "GET_VARIABLE debe tener éxito con var.value==NULL");
        assert!(!var.value.is_null(), "frontend debe rellenar var.value");
        let got = unsafe { CStr::from_ptr(var.value) }.to_str().unwrap();
        assert_eq!(got, "nes-classic");
        // `value_cache`/`table` siguen apuntando al mismo `CString`.
        assert_eq!(
            core.host
                .value_cache
                .get("fceumm_palette")
                .map(|c| c.to_str().unwrap()),
            Some("nes-classic")
        );
    }

    #[test]
    fn set_option_updates_value_cache_and_notifies_get_variable_update() {
        let mut core = stub_core(stub_api());
        // FCEUmm declara `fceumm_palette`; default sembrado; sin inyectar nada.
        core.host.apply_declaration(
            vec![crate::options::CoreOption::from_legacy(
                "fceumm_palette",
                "Palette; default|nes-classic|smooth-fbx|sony-cxa2025as-us",
            )],
            None,
        );
        // Drena el `dirty` inicial de la declaración.
        assert!(core.host.table.take_update());

        // Por defecto se sirve el valor declarado por el core (no uno lavado inyectado).
        assert_eq!(
            core.host
                .value_cache
                .get("fceumm_palette")
                .and_then(|s| s.to_str().ok()),
            Some("default")
        );

        // Cambiar la opción en el menú:
        core.set_option("fceumm_palette", "nes-classic");

        // `value_cache` se sincroniza de inmediato...
        assert_eq!(
            core.host
                .value_cache
                .get("fceumm_palette")
                .and_then(|s| s.to_str().ok()),
            Some("nes-classic")
        );
        assert_eq!(
            core.host
                .table
                .values()
                .get("fceumm_palette")
                .map(String::as_str),
            Some("nes-classic")
        );
        // ...y `RETRO_ENVIRONMENT_GET_VARIABLE_UPDATE` notifica al core una vez.
        assert!(
            core.host.table.take_update(),
            "GET_VARIABLE_UPDATE debe ser true"
        );
        assert!(!core.host.table.take_update(), "la señal es consumible");

        // Valor inválido no cambia nada ni notifica.
        core.set_option("fceumm_palette", "no-existe");
        assert_eq!(
            core.host
                .value_cache
                .get("fceumm_palette")
                .and_then(|s| s.to_str().ok()),
            Some("nes-classic")
        );
        assert!(!core.host.table.take_update());
    }

    #[test]
    fn missing_cheat_symbols_are_harmless() {
        let mut core = stub_core(stub_api());
        assert!(!core.supports_cheats());
        core.apply_legacy_cheats(&[Cheat {
            code: Some("AA".to_owned()),
            enabled: true,
            ..Cheat::default()
        }]);
        core.apply_ram_cheats(&[Cheat {
            address: Some(0),
            value: Some(1),
            cheat_type: crate::options::CHEAT_TYPE_SET_TO_VALUE,
            size: 8,
            enabled: true,
            ..Cheat::default()
        }]);
    }

    #[test]
    fn legacy_cheats_are_sent_with_contiguous_indices() {
        let mut api = stub_api();
        api.cheat_reset = Some(stub_cheat_reset);
        api.cheat_set = Some(stub_cheat_set);
        let mut core = stub_core(api);
        assert!(core.supports_cheats());

        core.apply_legacy_cheats(&[
            Cheat {
                code: Some("AA".to_owned()),
                enabled: true,
                ..Cheat::default()
            },
            Cheat {
                address: Some(0x10),
                value: Some(2),
                cheat_type: crate::options::CHEAT_TYPE_SET_TO_VALUE,
                size: 8,
                enabled: true,
                ..Cheat::default()
            },
            Cheat {
                code: Some("BB".to_owned()),
                enabled: false,
                ..Cheat::default()
            },
        ]);
        CHEAT_CALLS.with(|calls| {
            assert_eq!(
                *calls.borrow(),
                vec![(0, true, "AA".to_owned()), (1, false, "BB".to_owned())]
            );
        });

        core.apply_legacy_cheats(&[]);
        CHEAT_CALLS.with(|calls| assert!(calls.borrow().is_empty()));
    }

    #[test]
    fn core_ram_cheats_are_written_before_frames() {
        let mut api = stub_api();
        api.get_memory_data = Some(fake_ram_data);
        api.get_memory_size = Some(fake_ram_size);
        let mut core = stub_core(api);
        core.apply_ram_cheats(&[Cheat {
            address: Some(4),
            value: Some(0x1234),
            cheat_type: crate::options::CHEAT_TYPE_SET_TO_VALUE,
            size: 16,
            big_endian: true,
            enabled: true,
            ..Cheat::default()
        }]);
        FAKE_RAM.with(|ram| assert_eq!(&ram.borrow()[4..6], &[0x12, 0x34]));
    }
}
