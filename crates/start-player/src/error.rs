//! Errores compartidos por el hilo del core y la sesión del jugador.

use std::error::Error;
use std::fmt;
use std::io;

use start_platform::PlatformError;

use crate::audio::AudioError;
use crate::core::CoreError;

#[derive(Debug)]
pub enum PlayerError {
    Core(CoreError),
    Audio(AudioError),
    Platform(PlatformError),
    Io(io::Error),
    /// El hilo `start-emu` dejó de responder o terminó de forma inesperada.
    Thread(String),
}

impl fmt::Display for PlayerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(error) => write!(f, "{error}"),
            Self::Audio(error) => write!(f, "{error}"),
            Self::Platform(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "io: {error}"),
            Self::Thread(message) => write!(f, "hilo del emulador: {message}"),
        }
    }
}

impl Error for PlayerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Core(error) => Some(error),
            Self::Audio(error) => Some(error),
            Self::Platform(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::Thread(_) => None,
        }
    }
}

impl From<CoreError> for PlayerError {
    fn from(value: CoreError) -> Self {
        Self::Core(value)
    }
}

impl From<AudioError> for PlayerError {
    fn from(value: AudioError) -> Self {
        Self::Audio(value)
    }
}

impl From<PlatformError> for PlayerError {
    fn from(value: PlatformError) -> Self {
        Self::Platform(value)
    }
}

impl From<io::Error> for PlayerError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

pub type PlayerResult<T> = Result<T, PlayerError>;
