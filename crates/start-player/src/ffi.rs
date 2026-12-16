//! Enlace dinámico y constantes de la ABI de libretro.
//!
//! Sólo se cargan los símbolos `retro_*` que necesita el frontend. Todas las
//! estructuras son `#[repr(C)]` y coinciden con `libretro.h` (ABI de 64 bits).

use std::ffi::{c_char, c_uint, c_void};
use std::ptr;

use libloading::Library;

use crate::core::CoreError;

pub const API_VERSION: c_uint = 1;

// RETRO_ENVIRONMENT_*
pub const RETRO_ENVIRONMENT_EXPERIMENTAL: c_uint = 0x10000;
pub const SET_ROTATION: c_uint = 1;
pub const GET_OVERSCAN: c_uint = 2;
pub const GET_CAN_DUPE: c_uint = 3;
pub const SET_MESSAGE: c_uint = 6;
pub const SHUTDOWN: c_uint = 7;
pub const SET_SUPPORT_NO_GAME: c_uint = 18;
pub const GET_SYSTEM_DIRECTORY: c_uint = 9;
pub const SET_PIXEL_FORMAT: c_uint = 10;
pub const SET_DISK_CONTROL_INTERFACE: c_uint = 13;
pub const GET_VARIABLE: c_uint = 15;
pub const SET_VARIABLES: c_uint = 16;
pub const GET_VARIABLE_UPDATE: c_uint = 17;
pub const GET_INPUT_DEVICE_CAPABILITIES: c_uint = 24;
pub const SET_CONTROLLER_INFO: c_uint = 35;
pub const GET_RUMBLE_INTERFACE: c_uint = 23;
pub const GET_LOG_INTERFACE: c_uint = 27;
pub const GET_SAVE_DIRECTORY: c_uint = 31;
pub const GET_LANGUAGE: c_uint = 39;
/// `47 | RETRO_ENVIRONMENT_EXPERIMENTAL`: corrige la corrupción de gráficos al
/// cargar save states en FBNeo (ver `ma_environment.c`).
pub const GET_AUDIO_VIDEO_ENABLE: c_uint = 47 | RETRO_ENVIRONMENT_EXPERIMENTAL;
pub const GET_INPUT_BITMASKS: c_uint = 51 | RETRO_ENVIRONMENT_EXPERIMENTAL;
pub const AV_ENABLE_VIDEO: c_uint = 1 << 0;
pub const AV_ENABLE_AUDIO: c_uint = 1 << 1;
pub const SET_SYSTEM_AV_INFO: c_uint = 32;
pub const SET_GEOMETRY: c_uint = 37;
pub const GET_DISK_CONTROL_INTERFACE_VERSION: c_uint = 57;
pub const SET_DISK_CONTROL_EXT_INTERFACE: c_uint = 58;
pub const SET_AUDIO_BUFFER_STATUS_CALLBACK: c_uint = 62;

// Core Options. Se mantienen los números clásicos (45..55) y los modernos
// (52..69) porque los cores embarcados usan ambos; el host distingue los
// solapados según haya consultado antes la versión por el camino clásico.
pub const GET_CORE_OPTIONS_VERSION: c_uint = 45;
pub const SET_CORE_OPTIONS: c_uint = 46;
pub const SET_CORE_OPTIONS_V2: c_uint = 47;
pub const SET_CORE_OPTIONS_INTL: c_uint = 52;
pub const SET_CORE_OPTIONS_V2_INTL: c_uint = 53;
pub const SET_CORE_OPTIONS_DISPLAY: c_uint = 54;
pub const SET_CORE_OPTIONS_UPDATE_DISPLAY_CALLBACK: c_uint = 55;

// Numeración actual de libretro.h (la que usan los cores del SD card).
pub const GET_CORE_OPTIONS_VERSION_MODERN: c_uint = 52;
pub const SET_CORE_OPTIONS_MODERN: c_uint = 53;
pub const SET_CORE_OPTIONS_INTL_MODERN: c_uint = 54;
pub const SET_CORE_OPTIONS_DISPLAY_MODERN: c_uint = 55;
pub const SET_CORE_OPTIONS_V2_MODERN: c_uint = 67;
pub const SET_CORE_OPTIONS_V2_INTL_MODERN: c_uint = 68;
pub const SET_CORE_OPTIONS_UPDATE_DISPLAY_CALLBACK_MODERN: c_uint = 69;

/// Máximo de valores por opción. Las tablas están terminadas por un elemento
/// con `value == NULL`, así que leer 128 entradas nunca cruza una tabla válida.
pub const CORE_OPTION_VALUES_MAX: usize = 128;

// RETRO_PIXEL_FORMAT_*
pub const PIXEL_FORMAT_0RGB1555: c_uint = 0;
pub const PIXEL_FORMAT_XRGB8888: c_uint = 1;
pub const PIXEL_FORMAT_RGB565: c_uint = 2;

// RETRO_DEVICE_*, RETRO_MEMORY_* y RETRO_DEVICE_ID_JOYPAD_*
pub const DEVICE_JOYPAD: c_uint = 1;
/// `RETRO_DEVICE_KEYBOARD`; no se confunde con `RETRO_DEVICE_ANALOG` (= 5).
pub const DEVICE_KEYBOARD: c_uint = 3;
/// `RETRO_DEVICE_ANALOG` en `libretro.h` (el "ID 3" del enunciado corresponde
/// al teclado en la ABI real). Los cores consultan ejes con este valor.
pub const DEVICE_ANALOG: c_uint = 5;
/// Subtipo DualShock que PCSX-ReARMed anuncia en `SET_CONTROLLER_INFO`
/// (0x0205). Es el único tipo de puerto que habilita el motor de
/// vibración en ese core (p. ej. Resident Evil 3): con el mando
/// estándar el core nunca llama a `set_rumble_state`.
pub const DEVICE_DUALSHOCK_PSX: c_uint = 517;
pub const ANALOG_LEFT: c_uint = 0;
pub const ANALOG_RIGHT: c_uint = 1;
pub const ANALOG_X: c_uint = 0;
pub const ANALOG_Y: c_uint = 1;
/// `RETRO_DEVICE_SUBCLASS(base, id)` según `libretro.h`.
pub const fn device_subclass(base: c_uint, id: c_uint) -> c_uint {
    ((id + 1) << 16) | base
}
pub const DEVICE_BASE_MASK: c_uint = 0xffff;
pub const MEMORY_SAVE_RAM: c_uint = 0;
pub const MEMORY_RTC: c_uint = 1;
/// `RETRO_MEMORY_SYSTEM_RAM`, usado por los cheats de parcheo RAM.
pub const MEMORY_SYSTEM_RAM: c_uint = 2;
pub const JOYPAD_MASK: c_uint = 256;

pub const RUMBLE_STRONG: c_uint = 0;
pub const RUMBLE_WEAK: c_uint = 1;

/// `retro_controller_description` (`SET_CONTROLLER_INFO`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ControllerDescription {
    pub desc: *const c_char,
    pub id: c_uint,
}

/// `retro_controller_info`. La tabla termina con `num_types == 0`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ControllerInfo {
    pub types: *const ControllerDescription,
    pub num_types: c_uint,
}

/// `retro_system_info`: ficha técnica del core, leída antes de `retro_init`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SystemInfo {
    pub library_name: *const c_char,
    pub library_version: *const c_char,
    /// Lista de extensiones separadas por `|`, p. ej. `gba|gb|zip`.
    pub valid_extensions: *const c_char,
    pub need_fullpath: bool,
    pub block_extract: bool,
}

#[repr(C)]
pub struct GameInfo {
    pub path: *const c_char,
    pub data: *const c_void,
    pub size: usize,
    pub meta: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct GameGeometry {
    pub base_width: c_uint,
    pub base_height: c_uint,
    pub max_width: c_uint,
    pub max_height: c_uint,
    pub aspect_ratio: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct SystemTiming {
    pub fps: f64,
    pub sample_rate: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct SystemAvInfo {
    pub geometry: GameGeometry,
    pub timing: SystemTiming,
}

#[repr(C)]
pub struct Variable {
    pub key: *const c_char,
    pub value: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CoreOptionValue {
    pub value: *const c_char,
    pub label: *const c_char,
}

/// Core Options V1 (`retro_core_option_definition`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CoreOptionDefinition {
    pub key: *const c_char,
    pub desc: *const c_char,
    pub info: *const c_char,
    pub values: [CoreOptionValue; CORE_OPTION_VALUES_MAX],
    pub default_value: *const c_char,
}

impl Default for CoreOptionDefinition {
    fn default() -> Self {
        Self {
            key: ptr::null(),
            desc: ptr::null(),
            info: ptr::null(),
            values: [CoreOptionValue::default(); CORE_OPTION_VALUES_MAX],
            default_value: ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CoreOptionsIntl {
    pub us: *mut CoreOptionDefinition,
    pub local: *mut CoreOptionDefinition,
}

/// Categoría V2 (`retro_core_option_v2_category`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CoreOptionV2Category {
    pub key: *const c_char,
    pub desc: *const c_char,
    pub info: *const c_char,
}

/// Core Options V2 (`retro_core_option_v2_definition`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CoreOptionV2Definition {
    pub key: *const c_char,
    pub desc: *const c_char,
    pub desc_categorized: *const c_char,
    pub info: *const c_char,
    pub info_categorized: *const c_char,
    pub category_key: *const c_char,
    pub values: [CoreOptionValue; CORE_OPTION_VALUES_MAX],
    pub default_value: *const c_char,
}

impl Default for CoreOptionV2Definition {
    fn default() -> Self {
        Self {
            key: ptr::null(),
            desc: ptr::null(),
            desc_categorized: ptr::null(),
            info: ptr::null(),
            info_categorized: ptr::null(),
            category_key: ptr::null(),
            values: [CoreOptionValue::default(); CORE_OPTION_VALUES_MAX],
            default_value: ptr::null(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CoreOptionsV2 {
    /// Orden idéntico a `retro_core_options_v2` de `libretro.h`.
    pub categories: *mut CoreOptionV2Category,
    pub definitions: *mut CoreOptionV2Definition,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CoreOptionsV2Intl {
    pub us: *mut CoreOptionsV2,
    pub local: *mut CoreOptionsV2,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CoreOptionDisplay {
    pub key: *const c_char,
    pub visible: bool,
}

pub type CoreOptionsUpdateDisplayCallbackFn = unsafe extern "C" fn();

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CoreOptionsUpdateDisplayCallback {
    pub callback: Option<CoreOptionsUpdateDisplayCallbackFn>,
}

pub type SetRumbleStateFn = unsafe extern "C" fn(c_uint, c_uint, u16) -> bool;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RumbleInterface {
    pub set_rumble_state: SetRumbleStateFn,
}

pub type AudioBufferStatusFn =
    unsafe extern "C" fn(active: bool, occupancy: c_uint, underrun_likely: bool);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AudioBufferStatusCallback {
    pub callback: Option<AudioBufferStatusFn>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LogCallback {
    pub log: *const c_void,
}

pub type DiskSetEjectFn = unsafe extern "C" fn(bool) -> bool;
pub type DiskGetEjectFn = unsafe extern "C" fn() -> bool;
pub type DiskGetIndexFn = unsafe extern "C" fn() -> c_uint;
pub type DiskSetIndexFn = unsafe extern "C" fn(c_uint) -> bool;
pub type DiskGetNumImagesFn = unsafe extern "C" fn() -> c_uint;
pub type DiskReplaceImageFn = unsafe extern "C" fn(c_uint, *const c_char) -> bool;
pub type DiskAddImageFn = unsafe extern "C" fn() -> bool;
pub type DiskSetInitialImageFn = unsafe extern "C" fn(c_uint, *const c_char) -> bool;
pub type DiskGetImagePathFn = unsafe extern "C" fn(c_uint, *mut c_char, usize) -> bool;
pub type DiskGetImageLabelFn = unsafe extern "C" fn(c_uint, *mut c_char, usize) -> bool;

/// `retro_disk_control_callback` (ABI clásica, 7 callbacks).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DiskControlInterface {
    pub set_eject_state: DiskSetEjectFn,
    pub get_eject_state: DiskGetEjectFn,
    pub get_image_index: DiskGetIndexFn,
    pub set_image_index: DiskSetIndexFn,
    pub get_num_images: DiskGetNumImagesFn,
    pub replace_image_index: DiskReplaceImageFn,
    pub add_image_index: DiskAddImageFn,
}

/// `retro_disk_control_ext_callback`: los tres últimos callbacks son opcionales.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DiskControlExtInterface {
    pub set_eject_state: DiskSetEjectFn,
    pub get_eject_state: DiskGetEjectFn,
    pub get_image_index: DiskGetIndexFn,
    pub set_image_index: DiskSetIndexFn,
    pub get_num_images: DiskGetNumImagesFn,
    pub replace_image_index: DiskReplaceImageFn,
    pub add_image_index: DiskAddImageFn,
    pub set_initial_image: Option<DiskSetInitialImageFn>,
    pub get_image_path: Option<DiskGetImagePathFn>,
    pub get_image_label: Option<DiskGetImageLabelFn>,
}

impl From<DiskControlInterface> for DiskControlExtInterface {
    fn from(classic: DiskControlInterface) -> Self {
        Self {
            set_eject_state: classic.set_eject_state,
            get_eject_state: classic.get_eject_state,
            get_image_index: classic.get_image_index,
            set_image_index: classic.set_image_index,
            get_num_images: classic.get_num_images,
            replace_image_index: classic.replace_image_index,
            add_image_index: classic.add_image_index,
            set_initial_image: None,
            get_image_path: None,
            get_image_label: None,
        }
    }
}

/// `retro_message` (formato clásico).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Message {
    pub msg: *const c_char,
    pub frames: c_uint,
}

pub type EnvironmentFn = unsafe extern "C" fn(c_uint, *mut c_void) -> bool;
pub type VideoRefreshFn = unsafe extern "C" fn(*const c_void, c_uint, c_uint, usize);
pub type AudioSampleFn = unsafe extern "C" fn(i16, i16);
pub type AudioBatchFn = unsafe extern "C" fn(*const i16, usize) -> usize;
pub type InputPollFn = unsafe extern "C" fn();
pub type InputStateFn = unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint) -> i16;
/// `void retro_cheat_set(unsigned index, bool enabled, const char *code)`.
pub type CheatSetFn = unsafe extern "C" fn(c_uint, bool, *const c_char);

/// Símbolos `retro_*` que usa el frontend. La biblioteca debe vivir mientras se
/// usen estos punteros; `LibretroCore` la mantiene en `Host`.
///
/// Cheats, memoria, información del sistema y guardado de estados son
/// opcionales: la mayoría de cores los exporta, pero un core mínimo puede
/// prescindir de ellos sin impedir la carga del juego.
pub struct Api {
    pub init: unsafe extern "C" fn(),
    pub deinit: unsafe extern "C" fn(),
    pub api_version: unsafe extern "C" fn() -> c_uint,
    /// `None` si el core no expone su ficha técnica; se asume `need_fullpath=false`.
    pub get_system_info: Option<unsafe extern "C" fn(*mut SystemInfo)>,
    pub get_system_av_info: unsafe extern "C" fn(*mut SystemAvInfo),
    pub set_environment: unsafe extern "C" fn(EnvironmentFn),
    pub set_video_refresh: unsafe extern "C" fn(VideoRefreshFn),
    pub set_audio_sample: unsafe extern "C" fn(AudioSampleFn),
    pub set_audio_sample_batch: unsafe extern "C" fn(AudioBatchFn),
    pub set_input_poll: unsafe extern "C" fn(InputPollFn),
    pub set_input_state: unsafe extern "C" fn(InputStateFn),
    pub set_controller_port_device: unsafe extern "C" fn(c_uint, c_uint),
    pub load_game: unsafe extern "C" fn(*const GameInfo) -> bool,
    pub unload_game: unsafe extern "C" fn(),
    pub reset: unsafe extern "C" fn(),
    pub run: unsafe extern "C" fn(),
    /// Save states opcionales: sin ellos el juego arranca, pero no hay `resume.state`.
    pub serialize_size: Option<unsafe extern "C" fn() -> usize>,
    pub serialize: Option<unsafe extern "C" fn(*mut c_void, usize) -> bool>,
    pub unserialize: Option<unsafe extern "C" fn(*const c_void, usize) -> bool>,
    /// `None` cuando el core no implementa cheats (Fase F).
    pub cheat_reset: Option<unsafe extern "C" fn()>,
    pub cheat_set: Option<CheatSetFn>,
    /// Opcionales en la ABI; el player sigue funcionando si no están.
    pub get_memory_data: Option<unsafe extern "C" fn(c_uint) -> *mut c_void>,
    pub get_memory_size: Option<unsafe extern "C" fn(c_uint) -> usize>,
}

impl Api {
    /// # Safety
    ///
    /// `lib` debe haber sido cargado desde un core libretro válido y debe
    /// permanecer vivo mientras se usen los punteros devueltos.
    pub unsafe fn load(lib: &Library) -> Result<Self, CoreError> {
        macro_rules! get {
            ($name:literal) => {
                *lib.get(concat!($name, "\0").as_bytes())
                    .map_err(|e| CoreError::Load(format!("{}: {e}", $name)))?
            };
        }
        macro_rules! optional {
            ($name:literal) => {
                lib.get(concat!($name, "\0").as_bytes())
                    .ok()
                    .map(|symbol| *symbol)
            };
        }
        Ok(Self {
            init: get!("retro_init"),
            deinit: get!("retro_deinit"),
            api_version: get!("retro_api_version"),
            get_system_info: optional!("retro_get_system_info"),
            get_system_av_info: get!("retro_get_system_av_info"),
            set_environment: get!("retro_set_environment"),
            set_video_refresh: get!("retro_set_video_refresh"),
            set_audio_sample: get!("retro_set_audio_sample"),
            set_audio_sample_batch: get!("retro_set_audio_sample_batch"),
            set_input_poll: get!("retro_set_input_poll"),
            set_input_state: get!("retro_set_input_state"),
            set_controller_port_device: get!("retro_set_controller_port_device"),
            load_game: get!("retro_load_game"),
            unload_game: get!("retro_unload_game"),
            reset: get!("retro_reset"),
            run: get!("retro_run"),
            serialize_size: optional!("retro_serialize_size"),
            serialize: optional!("retro_serialize"),
            unserialize: optional!("retro_unserialize"),
            get_memory_data: optional!("retro_get_memory_data"),
            get_memory_size: optional!("retro_get_memory_size"),
            cheat_reset: optional!("retro_cheat_reset"),
            cheat_set: optional!("retro_cheat_set"),
        })
    }
}
