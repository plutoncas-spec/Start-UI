//! Host libretro: callbacks, guardia RAII `Active` y ciclo de vida del core.
//!
//! libretro no pasa `userdata` en sus callbacks; el puntero activo se guarda
//! en un `thread_local!` y se vincula sólo mientras se llama al core.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{c_char, c_uint, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};

use libloading::Library;

use crate::audio::{resample_and_push, Resampler, Sink, OUTPUT_HZ};
use crate::core::{AvInfo, ButtonMask, CoreError, Geometry, PixelFormat, RetroCore};
use crate::ffi::{
    self, Api, AudioBufferStatusCallback, AudioBufferStatusFn, DiskControlInterface, GameGeometry,
    GameInfo, LogCallback, RumbleInterface, SystemAvInfo, Variable,
};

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

unsafe extern "C" fn noop_rumble(_port: c_uint, _id: c_uint, _strength: u16) -> bool {
    false
}

unsafe extern "C" fn noop_disk_count() -> c_uint {
    0
}

unsafe extern "C" fn noop_disk_name(_index: c_uint, _name: *mut c_char, _len: usize) -> bool {
    false
}

unsafe extern "C" fn noop_disk_open(_index: c_uint) -> bool {
    false
}

unsafe extern "C" fn noop_disk_close() -> bool {
    false
}

unsafe extern "C" fn noop_log() {}

impl Default for RumbleInterface {
    fn default() -> Self {
        Self {
            set_rumble_state: noop_rumble,
        }
    }
}

impl Default for DiskControlInterface {
    fn default() -> Self {
        Self {
            get_num_disks: noop_disk_count,
            get_disk_name: noop_disk_name,
            open_disk: noop_disk_open,
            close_disk: noop_disk_close,
        }
    }
}

/// Convierte un pixel del core a `0x00RRGGBB`, ignorando el alpha.
fn pixel_rgb(format: PixelFormat, bytes: &[u8]) -> u32 {
    match format {
        PixelFormat::Xrgb8888 if bytes.len() >= 4 => {
            ((bytes[2] as u32) << 16) | ((bytes[1] as u32) << 8) | bytes[0] as u32
        }
        PixelFormat::Rgb565 if bytes.len() >= 2 => {
            let p = u16::from_le_bytes([bytes[0], bytes[1]]);
            let r = ((p >> 11) & 0x1f) as u32;
            let g = ((p >> 5) & 0x3f) as u32;
            let b = (p & 0x1f) as u32;
            ((r * 255 / 31) << 16) | ((g * 255 / 63) << 8) | (b * 255 / 31)
        }
        PixelFormat::Rgb1555 if bytes.len() >= 2 => {
            let p = u16::from_le_bytes([bytes[0], bytes[1]]);
            let r = ((p >> 10) & 0x1f) as u32;
            let g = ((p >> 5) & 0x1f) as u32;
            let b = (p & 0x1f) as u32;
            ((r * 255 / 31) << 16) | ((g * 255 / 31) << 8) | (b * 255 / 31)
        }
        _ => 0,
    }
}

/// Estado que comparten los callbacks y el hilo que llama al core.
pub struct Host {
    _lib: Library,
    api: Api,
    video: Vec<u32>,
    video_size: (u32, u32),
    format: PixelFormat,
    geometry: Geometry,
    av: AvInfo,
    audio: Vec<i16>,
    inputs: [ButtonMask; 2],
    system_dir: CString,
    save_dir: CString,
    options: HashMap<String, CString>,
    declared: HashMap<String, Vec<String>>,
    options_dirty: bool,
    rumble: RumbleInterface,
    disk: DiskControlInterface,
    audio_status: Option<AudioBufferStatusFn>,
}

impl Host {
    fn new(lib: Library, api: Api, system: &Path, save: &Path) -> Result<Self, CoreError> {
        let c_path = |p: &Path| {
            CString::new(p.to_string_lossy().as_bytes())
                .map_err(|e| CoreError::Load(format!("path: {e}")))
        };
        Ok(Self {
            _lib: lib,
            api,
            video: Vec::new(),
            video_size: (0, 0),
            format: PixelFormat::Xrgb8888,
            geometry: Geometry::default(),
            av: AvInfo::default(),
            audio: Vec::new(),
            inputs: [ButtonMask::default(); 2],
            system_dir: c_path(system)?,
            save_dir: c_path(save)?,
            options: HashMap::new(),
            declared: HashMap::new(),
            options_dirty: false,
            rumble: RumbleInterface::default(),
            disk: DiskControlInterface::default(),
            audio_status: None,
        })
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
        self.video_size = (width, height);
        self.av.width = width;
        self.av.height = height;
    }
}

unsafe extern "C" fn environment(cmd: c_uint, data: *mut c_void) -> bool {
    if data.is_null() {
        return false;
    }
    match cmd {
        ffi::GET_CAN_DUPE => {
            *(data as *mut bool) = true;
            true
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
            let var = &*(data as *const Variable);
            if var.key.is_null() || var.value.is_null() {
                return false;
            }
            let Ok(key) = CStr::from_ptr(var.key).to_str() else {
                return false;
            };
            with_host(|h| match h.options.get(key) {
                Some(value) => {
                    *(var.value as *mut *const c_char) = value.as_ptr();
                    true
                }
                None => {
                    *(var.value as *mut *const c_char) = ptr::null();
                    false
                }
            })
            .unwrap_or(false)
        }
        ffi::SET_VARIABLES => {
            if data.is_null() {
                return with_host(|h| h.declared.clear()).is_some();
            }
            let mut declared = HashMap::new();
            let mut at = data as *const Variable;
            for _ in 0..4096 {
                let var = &*at;
                if var.key.is_null() {
                    break;
                }
                let Ok(key) = CStr::from_ptr(var.key).to_str() else {
                    break;
                };
                let values = if var.value.is_null() {
                    Vec::new()
                } else {
                    CStr::from_ptr(var.value)
                        .to_str()
                        .ok()
                        .and_then(|v| v.split_once(';'))
                        .map(|(_, values)| {
                            values
                                .trim()
                                .split('|')
                                .map(|s| s.trim().to_owned())
                                .collect()
                        })
                        .unwrap_or_default()
                };
                declared.insert(key.to_owned(), values);
                at = at.add(1);
            }
            with_host(|h| h.declared = declared).is_some()
        }
        ffi::GET_VARIABLE_UPDATE => with_host(|h| {
            *(data as *mut bool) = h.options_dirty;
            h.options_dirty = false;
            true
        })
        .unwrap_or(false),
        ffi::GET_RUMBLE_INTERFACE => {
            with_host(|h| ptr::write(data as *mut RumbleInterface, h.rumble)).is_some()
        }
        ffi::GET_LOG_INTERFACE => {
            let log = LogCallback {
                log: noop_log as *const c_void,
            };
            ptr::write(data as *mut LogCallback, log);
            true
        }
        ffi::GET_DISK_CONTROL_INTERFACE_VERSION => {
            *(data as *mut c_uint) = 1;
            true
        }
        ffi::SET_DISK_CONTROL_INTERFACE => {
            with_host(|h| ptr::write(data as *mut DiskControlInterface, h.disk)).is_some()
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
    if port >= 2 || device != ffi::DEVICE_JOYPAD || index != 0 {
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
}

impl LibretroCore {
    /// # Safety
    ///
    /// `path` debe ser un `.so` libretro compatible con la ABI de esta ABI.
    pub unsafe fn open(path: &Path, system: &Path, save: &Path) -> Result<Self, CoreError> {
        if LIVE.swap(true, Ordering::AcqRel) {
            return Err(CoreError::Busy);
        }
        let result = Self::open_inner(path, system, save);
        if result.is_err() {
            LIVE.store(false, Ordering::Release);
        }
        result
    }

    unsafe fn open_inner(path: &Path, system: &Path, save: &Path) -> Result<Self, CoreError> {
        let _ = std::fs::create_dir_all(save);
        let lib = Library::new(path).map_err(|e| CoreError::Load(e.to_string()))?;
        let api = Api::load(&lib)?;
        let version = (api.api_version)();
        if version != ffi::API_VERSION {
            return Err(CoreError::Api(version));
        }
        let mut host = Host::new(lib, api, system, save)?;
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
        })
    }

    /// Abre ALSA a 48 kHz fijo y resamplea desde la tasa exacta del core.
    pub fn start_audio(&mut self) -> Result<(), crate::audio::AudioError> {
        let rate = if self.host.av.sample_rate.is_finite() && self.host.av.sample_rate > 0.0 {
            self.host.av.sample_rate
        } else {
            f64::from(OUTPUT_HZ)
        };
        self.sink.open(OUTPUT_HZ)?;
        self.resampler = Some(Resampler::new(rate, f64::from(OUTPUT_HZ)));
        Ok(())
    }

    /// Drena las muestras del core, aplica DRC y las envía al ring de ALSA.
    pub fn pump_audio(&mut self, volume: u8, dt_scale: f64) {
        let samples = RetroCore::take_audio(self);
        if samples.is_empty() {
            return;
        }
        if let Some(resampler) = self.resampler.as_mut() {
            resample_and_push(&self.sink.ring(), resampler, &samples, volume, dt_scale);
        }
    }

    /// Cierra el hilo ALSA sin tocar el resampler ni el DRC. Se usa antes de
    /// suspender; `start_audio()` vuelve a abrirlo al despertar.
    pub fn stop_audio(&mut self) {
        self.sink.close();
    }

    pub fn audio_sink(&self) -> &Sink {
        &self.sink
    }

    pub fn set_option(&mut self, key: &str, value: &str) {
        if !self.host.declared.is_empty() {
            match self.host.declared.get(key) {
                None => eprintln!("start-player: el core no declara la opción {key:?}"),
                Some(values) if !values.is_empty() && !values.iter().any(|v| v == value) => {
                    eprintln!("start-player: {key:?} admite {values:?}, no {value:?}")
                }
                Some(_) => {}
            }
        }
        let Ok(value) = CString::new(value) else {
            return;
        };
        self.host.options.insert(key.to_owned(), value);
        self.host.options_dirty = true;
    }

    pub fn options(&self) -> Vec<(String, String)> {
        self.host
            .options
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.to_str().ok()?.to_owned())))
            .collect()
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
        let bytes = std::fs::read(rom)?;
        let path = CString::new(rom.to_string_lossy().as_bytes())
            .map_err(|e| CoreError::Rom(e.to_string()))?;
        let info = GameInfo {
            path: path.as_ptr(),
            data: bytes.as_ptr().cast(),
            size: bytes.len(),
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
        for port in 0..2 {
            unsafe { (self.host.api.set_controller_port_device)(port, ffi::DEVICE_JOYPAD) };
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
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        let size = unsafe { (self.host.api.serialize_size)() };
        if size == 0 {
            return Err(CoreError::State);
        }
        let mut state = vec![0u8; size];
        if unsafe { (self.host.api.serialize)(state.as_mut_ptr().cast(), size) } {
            Ok(state)
        } else {
            Err(CoreError::State)
        }
    }

    fn unserialize(&mut self, state: &[u8]) -> Result<(), CoreError> {
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        if unsafe { (self.host.api.unserialize)(state.as_ptr().cast(), state.len()) } {
            Ok(())
        } else {
            Err(CoreError::State)
        }
    }

    fn save_ram(&mut self) -> Option<Vec<u8>> {
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe {
            let ptr = (self.host.api.get_memory_data)(ffi::MEMORY_SAVE_RAM);
            let len = (self.host.api.get_memory_size)(ffi::MEMORY_SAVE_RAM);
            if ptr.is_null() || len == 0 {
                None
            } else {
                Some(slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec())
            }
        }
    }

    fn load_save_ram(&mut self, data: &[u8]) -> Result<(), CoreError> {
        let _active = unsafe { Active::new(&mut self.host as *mut Host) };
        unsafe {
            let ptr = (self.host.api.get_memory_data)(ffi::MEMORY_SAVE_RAM);
            let len = (self.host.api.get_memory_size)(ffi::MEMORY_SAVE_RAM);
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

    #[test]
    fn default_dirs_prefers_bios_folder() {
        let root = Path::new("/mnt/sdcard");
        let (system, saves) = default_dirs(root);
        assert!(system.ends_with("Bios") || system.ends_with("bios"));
        assert_eq!(saves, root.join("Saves"));
    }
}
