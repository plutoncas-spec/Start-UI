//! Tipos compartidos del frontend libretro.

use std::error::Error;
use std::fmt;
use std::path::Path;

/// Formato de pixels que el core entrega a `retro_video_refresh`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgb1555,
    Xrgb8888,
    Rgb565,
}

impl PixelFormat {
    /// Bytes por pixel en memoria.
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgb1555 | Self::Rgb565 => 2,
            Self::Xrgb8888 => 4,
        }
    }
}

/// Geometría declarada por el core. `aspect_ratio <= 0.0` significa "usar 4:3".
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Geometry {
    pub base_width: u32,
    pub base_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub aspect_ratio: f32,
}

/// Reloj y tamaño de la última imagen informados por el core.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AvInfo {
    pub fps: f64,
    pub sample_rate: f64,
    pub width: u32,
    pub height: u32,
}

/// Botones de libretro en un `u16` (RETRO_DEVICE_ID_JOYPAD_*).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ButtonMask(pub u16);

impl ButtonMask {
    pub const B: Self = Self(1 << 0);
    pub const Y: Self = Self(1 << 1);
    pub const SELECT: Self = Self(1 << 2);
    pub const START: Self = Self(1 << 3);
    pub const UP: Self = Self(1 << 4);
    pub const DOWN: Self = Self(1 << 5);
    pub const LEFT: Self = Self(1 << 6);
    pub const RIGHT: Self = Self(1 << 7);
    pub const A: Self = Self(1 << 8);
    pub const X: Self = Self(1 << 9);
    pub const L: Self = Self(1 << 10);
    pub const R: Self = Self(1 << 11);
    pub const L2: Self = Self(1 << 12);
    pub const R2: Self = Self(1 << 13);
    pub const L3: Self = Self(1 << 14);
    pub const R3: Self = Self(1 << 15);

    /// Unión de dos máscaras.
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Comprueba si están pulsados todos los bits de `other`.
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// Errores al abrir o ejecutar un core.
#[derive(Debug)]
pub enum CoreError {
    Load(String),
    Api(u32),
    Busy,
    Init,
    Rom(String),
    State,
    Io(std::io::Error),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(m) => write!(f, "libretro load: {m}"),
            Self::Api(v) => write!(f, "libretro API version {v}, expected 1"),
            Self::Busy => write!(f, "a libretro core is already open"),
            Self::Init => write!(f, "retro_init failed"),
            Self::Rom(m) => write!(f, "retro_load_game: {m}"),
            Self::State => write!(f, "the core refused a save state"),
            Self::Io(e) => write!(f, "io: {e}"),
        }
    }
}

impl Error for CoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for CoreError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Contrato mínimo que el resto del player usa sobre un core libretro.
pub trait RetroCore: Send {
    fn load(&mut self, rom: &Path) -> Result<(), CoreError>;
    fn reset(&mut self);
    fn run_frame(&mut self, input: ButtonMask);
    fn set_input(&mut self, port: u8, input: ButtonMask);
    fn set_option(&mut self, key: &str, value: &str);

    /// Última imagen en `0x00RRGGBB`, con su ancho y alto reales.
    fn video(&self) -> (&[u32], u32, u32);
    fn geometry(&self) -> Geometry;
    fn av_info(&self) -> AvInfo;
    fn take_audio(&mut self) -> Vec<i16>;

    fn serialize(&mut self) -> Result<Vec<u8>, CoreError>;
    fn unserialize(&mut self, state: &[u8]) -> Result<(), CoreError>;
    fn save_ram(&mut self) -> Option<Vec<u8>>;
    fn load_save_ram(&mut self, data: &[u8]) -> Result<(), CoreError>;
    /// Memoria RTC (`RETRO_MEMORY_RTC`): `None` si el core no expone RTC
    /// (tamaño cero); el default deja todos los demás frontends/fakes igual.
    fn save_rtc(&mut self) -> Option<Vec<u8>> {
        None
    }
    fn load_rtc(&mut self, _data: &[u8]) -> Result<(), CoreError> {
        Ok(())
    }
}
