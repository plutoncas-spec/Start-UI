//! Control nativo del mezclador ALSA de H700 (sin `amixer`).
//!
//! Sólo toca los controles de hardware que ya usaba NextUI:
//! `digital volume` invertido, `lineout volume` directo y los switches
//! `SPK`/`LINEOUT`. El pipeline PCM y el DRC viven en `start-player::audio`
//! y no se modifican aquí. En escritorio, sin `libasound`, todo es no-op.

use super::HalError;

/// Mismo rango que `start_platform::Hal::set_volume`.
pub const MAX_VOLUME: u8 = 20;

/// Switches que NextUI habilita al iniciar el codec H700.
pub const OUTPUT_SWITCHES: [&str; 3] = [
    "OutputL Mixer DACL",
    "OutputL Mixer DACR",
    "OutputR Mixer DACR",
];

/// Valores derivados de un nivel 0..=20, idénticos a los antiguos `amixer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MixerLevels {
    pub percent: u8,
    /// `digital volume` va invertido en RG34XX.
    pub digital: u8,
    pub switch_on: bool,
}

pub fn levels_for(level: u8) -> MixerLevels {
    let percent = level.min(MAX_VOLUME) * 5;
    MixerLevels {
        percent,
        digital: 100 - percent,
        switch_on: percent > 0,
    }
}

#[cfg(feature = "device")]
pub fn enable_output_switches() {
    alsa::enable_output_switches();
}

#[cfg(not(feature = "device"))]
pub fn enable_output_switches() {
    log::debug!("audio_ctl: desktop build, no H700 mixer to enable");
}

#[cfg(feature = "device")]
pub fn set_system_volume(level: u8) -> Result<(), HalError> {
    alsa::set_system_volume(level)
}

#[cfg(not(feature = "device"))]
pub fn set_system_volume(level: u8) -> Result<(), HalError> {
    let _ = levels_for(level);
    log::debug!("audio_ctl: desktop build, volume {level} is a no-op");
    Ok(())
}

/// Nivel 0..=20 leído de `lineout volume`, o `None` si ALSA no está presente.
#[cfg(feature = "device")]
pub fn system_volume() -> Option<u8> {
    alsa::system_volume()
}

#[cfg(not(feature = "device"))]
pub fn system_volume() -> Option<u8> {
    None
}

#[cfg(feature = "device")]
mod alsa {
    use std::ffi::{c_char, c_int, c_long, c_uint, c_void, CString};
    use std::ptr;

    use libloading::Library;

    use super::{levels_for, HalError, MAX_VOLUME, OUTPUT_SWITCHES};

    type Open = unsafe extern "C" fn(*mut *mut c_void, c_int) -> c_int;
    type Attach = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
    type Register = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> c_int;
    type Load = unsafe extern "C" fn(*mut c_void) -> c_int;
    type Close = unsafe extern "C" fn(*mut c_void) -> c_int;
    type IdSizeof = unsafe extern "C" fn() -> usize;
    type IdSetIndex = unsafe extern "C" fn(*mut c_void, c_uint);
    type IdSetName = unsafe extern "C" fn(*mut c_void, *const c_char);
    type FindSelem = unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void;
    type HasSwitch = unsafe extern "C" fn(*mut c_void) -> c_int;
    type SetSwitch = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
    type HasVolume = unsafe extern "C" fn(*mut c_void) -> c_int;
    type SetVolume = unsafe extern "C" fn(*mut c_void, c_long) -> c_int;
    type GetVolume = unsafe extern "C" fn(*mut c_void, c_int, *mut c_long) -> c_int;
    type GetRange = unsafe extern "C" fn(*mut c_void, *mut c_long, *mut c_long) -> c_int;

    const FRONT_LEFT: c_int = 0;

    struct Alsa {
        _lib: Library,
        open: Open,
        attach: Attach,
        register: Register,
        load: Load,
        close: Close,
        id_sizeof: IdSizeof,
        id_set_index: IdSetIndex,
        id_set_name: IdSetName,
        find_selem: FindSelem,
        has_switch: HasSwitch,
        set_switch: SetSwitch,
        has_volume: HasVolume,
        set_volume: SetVolume,
        get_volume: GetVolume,
        get_range: GetRange,
    }

    impl Alsa {
        fn load() -> Result<Self, HalError> {
            let lib = unsafe { Library::new("libasound.so.2") }
                .or_else(|_| unsafe { Library::new("libasound.so") })
                .map_err(|error| HalError::Device(format!("libasound: {error}")))?;
            macro_rules! sym {
                ($name:literal, $ty:ty) => {
                    *unsafe { lib.get::<$ty>(concat!($name, "\0").as_bytes()) }
                        .map_err(|error| HalError::Device(format!("{}: {error}", $name)))?
                };
            }
            Ok(Self {
                open: sym!("snd_mixer_open", Open),
                attach: sym!("snd_mixer_attach", Attach),
                register: sym!("snd_mixer_selem_register", Register),
                load: sym!("snd_mixer_load", Load),
                close: sym!("snd_mixer_close", Close),
                id_sizeof: sym!("snd_mixer_selem_id_sizeof", IdSizeof),
                id_set_index: sym!("snd_mixer_selem_id_set_index", IdSetIndex),
                id_set_name: sym!("snd_mixer_selem_id_set_name", IdSetName),
                find_selem: sym!("snd_mixer_find_selem", FindSelem),
                has_switch: sym!("snd_mixer_selem_has_playback_switch", HasSwitch),
                set_switch: sym!("snd_mixer_selem_set_playback_switch_all", SetSwitch),
                has_volume: sym!("snd_mixer_selem_has_playback_volume", HasVolume),
                set_volume: sym!("snd_mixer_selem_set_playback_volume_all", SetVolume),
                get_volume: sym!("snd_mixer_selem_get_playback_volume", GetVolume),
                get_range: sym!("snd_mixer_selem_get_playback_volume_range", GetRange),
                _lib: lib,
            })
        }
    }

    struct MixerGuard<'a> {
        alsa: &'a Alsa,
        ptr: *mut c_void,
    }

    impl Drop for MixerGuard<'_> {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `ptr` was returned by snd_mixer_open and is closed once.
                unsafe {
                    (self.alsa.close)(self.ptr);
                }
            }
        }
    }

    fn check(name: &str, status: c_int) -> Result<(), HalError> {
        if status == 0 {
            Ok(())
        } else {
            Err(HalError::Device(format!("{name}: error {status}")))
        }
    }

    fn open_mixer(alsa: &Alsa) -> Result<MixerGuard<'_>, HalError> {
        let card = CString::new("default").unwrap();
        let mut ptr: *mut c_void = ptr::null_mut();
        // SAFETY: all pointers are valid for the duration of the calls and the
        // mixer is closed by the guard on every path.
        unsafe {
            let status = (alsa.open)(&mut ptr, 0);
            let guard = MixerGuard { alsa, ptr };
            check("snd_mixer_open", status)?;
            check("snd_mixer_attach", (alsa.attach)(ptr, card.as_ptr()))?;
            check(
                "snd_mixer_selem_register",
                (alsa.register)(ptr, ptr::null_mut(), ptr::null_mut()),
            )?;
            check("snd_mixer_load", (alsa.load)(ptr))?;
            Ok(guard)
        }
    }

    fn find_element(alsa: &Alsa, mixer: *mut c_void, name: &str) -> Option<*mut c_void> {
        let name = CString::new(name).ok()?;
        let size = unsafe { (alsa.id_sizeof)() };
        if size == 0 {
            return None;
        }
        let mut id = vec![0u8; size];
        // SAFETY: `id` has the size reported by ALSA and stays alive while the
        // element handle is looked up.
        unsafe {
            (alsa.id_set_index)(id.as_mut_ptr().cast::<c_void>(), 0);
            (alsa.id_set_name)(id.as_mut_ptr().cast::<c_void>(), name.as_ptr());
            let element = (alsa.find_selem)(mixer, id.as_ptr().cast::<c_void>());
            (!element.is_null()).then_some(element)
        }
    }

    fn set_switch(alsa: &Alsa, element: *mut c_void, on: bool) -> bool {
        // SAFETY: `element` came from snd_mixer_find_selem on the open mixer.
        unsafe {
            if (alsa.has_switch)(element) == 0 {
                return false;
            }
            (alsa.set_switch)(element, if on { 1 } else { 0 }) == 0
        }
    }

    fn set_volume_percent(alsa: &Alsa, element: *mut c_void, percent: u8) -> bool {
        // SAFETY: `element` came from snd_mixer_find_selem on the open mixer.
        unsafe {
            if (alsa.has_volume)(element) == 0 {
                return false;
            }
            let mut min: c_long = 0;
            let mut max: c_long = 0;
            if (alsa.get_range)(element, &mut min, &mut max) != 0 || max <= min {
                return false;
            }
            let span = max - min;
            let raw = min + (span * c_long::from(percent.min(100)) + 50) / 100;
            (alsa.set_volume)(element, raw) == 0
        }
    }

    fn read_volume_percent(alsa: &Alsa, element: *mut c_void) -> Option<u8> {
        // SAFETY: `element` came from snd_mixer_find_selem on the open mixer.
        unsafe {
            let mut min: c_long = 0;
            let mut max: c_long = 0;
            if (alsa.get_range)(element, &mut min, &mut max) != 0 || max <= min {
                return None;
            }
            let mut raw: c_long = 0;
            if (alsa.get_volume)(element, FRONT_LEFT, &mut raw) != 0 {
                return None;
            }
            let span = max - min;
            let percent = ((raw - min) * 100 / span).clamp(0, 100) as u8;
            Some(percent)
        }
    }

    pub(super) fn enable_output_switches() {
        let Ok(alsa) = Alsa::load() else {
            return;
        };
        let Ok(mixer) = open_mixer(&alsa) else {
            return;
        };
        for control in OUTPUT_SWITCHES {
            if let Some(element) = find_element(&alsa, mixer.ptr, control) {
                if !set_switch(&alsa, element, true) {
                    log::debug!("audio_ctl: cannot enable output switch {control}");
                }
            } else {
                log::debug!("audio_ctl: output switch {control} is absent");
            }
        }
    }

    pub(super) fn set_system_volume(level: u8) -> Result<(), HalError> {
        let levels = levels_for(level);
        // Un mezclador fallido no debe bloquear la UI: el anterior `amixer`
        // también ignoraba su código de salida.
        let Ok(alsa) = Alsa::load() else {
            log::debug!("audio_ctl: libasound unavailable, volume {level} skipped");
            return Ok(());
        };
        let Ok(mixer) = open_mixer(&alsa) else {
            log::debug!("audio_ctl: ALSA mixer unavailable, volume {level} skipped");
            return Ok(());
        };

        for control in ["SPK", "LINEOUT"] {
            if let Some(element) = find_element(&alsa, mixer.ptr, control) {
                if !set_switch(&alsa, element, levels.switch_on) {
                    log::debug!("audio_ctl: cannot set switch {control}");
                }
            } else {
                log::debug!("audio_ctl: switch {control} is absent");
            }
        }
        if let Some(element) = find_element(&alsa, mixer.ptr, "digital volume") {
            if !set_volume_percent(&alsa, element, levels.digital) {
                log::debug!("audio_ctl: cannot set digital volume");
            }
        }
        if let Some(element) = find_element(&alsa, mixer.ptr, "lineout volume") {
            if !set_volume_percent(&alsa, element, levels.percent) {
                log::debug!("audio_ctl: cannot set lineout volume");
            }
        }
        Ok(())
    }

    pub(super) fn system_volume() -> Option<u8> {
        let alsa = Alsa::load().ok()?;
        let mixer = open_mixer(&alsa).ok()?;
        let element = find_element(&alsa, mixer.ptr, "lineout volume")?;
        let percent = read_volume_percent(&alsa, element)?;
        Some((u16::from(percent) / 5).min(u16::from(MAX_VOLUME)) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_match_nextui_h700_mapping() {
        assert_eq!(
            levels_for(0),
            MixerLevels {
                percent: 0,
                digital: 100,
                switch_on: false,
            }
        );
        assert_eq!(
            levels_for(12),
            MixerLevels {
                percent: 60,
                digital: 40,
                switch_on: true,
            }
        );
        assert_eq!(
            levels_for(20),
            MixerLevels {
                percent: 100,
                digital: 0,
                switch_on: true,
            }
        );
    }

    #[test]
    fn levels_clamp_to_the_twenty_steps() {
        assert_eq!(levels_for(21), levels_for(20));
        assert_eq!(levels_for(255), levels_for(20));
        assert_eq!(MAX_VOLUME, 20);
    }
}
