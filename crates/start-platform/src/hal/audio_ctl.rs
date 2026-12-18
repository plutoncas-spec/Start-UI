//! Control nativo del mezclador ALSA de H700 (sin `amixer`).
//!
//! Sólo toca los controles de hardware que ya usaba NextUI:
//! `digital volume` fijo al 100 % (raw 63, el mismo que los hooks de
//! `/etc/asound.conf` imponen al abrir el PCM), `lineout volume` con curva
//! progresiva y los switches `SPK`/`LINEOUT`. El pipeline PCM y el DRC
//! viven en `start-player::audio`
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

/// Valores derivados de un nivel 0..=20.
///
/// Staging de ganancia orientado a SNR (antes se copiaba el mapeo de los
/// antiguos `amixer` de NextUI: `lineout` directo y `digital` invertido):
/// atenuar en digital ANTES del DAC solo puede empeorar la relación
/// señal/ruido a igual loudness —el ruido analógico del DAC+amplificador
/// escala con la ganancia analógica, no con la digital—, y además los
/// hooks de `/etc/asound.conf` reescriben `digital volume=63` al abrir el
/// PCM, así que el mapeo invertido ni siquiera era el que gobernaba la
/// partida (y sí causaba saltos al cambiar de volumen en sesión). Ahora
/// `digital` queda fijo al 100 % (raw 63, sin atenuación previa al DAC) y
/// todo el control de nivel es analógico, con una curva progresiva suave
/// en `lineout` que reparte mejor los pasos bajos/medios sin perder el
/// máximo útil del nivel 20.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MixerLevels {
    /// Porcentaje de `lineout volume` (ganancia analógica) del nivel.
    pub percent: u8,
    /// Porcentaje de `digital volume`: siempre 100 (sin atenuación).
    pub digital: u8,
    pub switch_on: bool,
}

pub fn levels_for(level: u8) -> MixerLevels {
    let percent = percent_for_level(level.min(MAX_VOLUME));
    MixerLevels {
        percent,
        digital: 100,
        switch_on: level.min(MAX_VOLUME) > 0,
    }
}

/// Porcentaje de `lineout volume` para un nivel 0..=20: curva progresiva
/// suave (exponente 1,25) del 0 % al 100 %, con el primer nivel ya audible
/// (mínimo 2 %, suficiente para el primer paso del registro 0..31).
fn percent_for_level(level: u8) -> u8 {
    let level = level.min(MAX_VOLUME);
    if level == 0 {
        return 0;
    }
    let percent = 100.0 * (f32::from(level) / f32::from(MAX_VOLUME)).powf(1.25);
    percent.round().clamp(2.0, 100.0) as u8
}

/// Inversa de [`percent_for_level`]: nivel 0..=20 desde un porcentaje de
/// `lineout volume` (para leer el nivel vigente del mixer en `system_volume`).
#[cfg(any(feature = "device", test))]
fn level_for_percent(percent: u8) -> u8 {
    if percent == 0 {
        return 0;
    }
    let level = 20.0 * (f32::from(percent) / 100.0).powf(0.8);
    level.round().clamp(1.0, 20.0) as u8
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
    use std::sync::{Mutex, OnceLock};

    use libloading::Library;

    use super::{level_for_percent, levels_for, HalError, OUTPUT_SWITCHES};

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

    // SAFETY: el handle solo se usa a través de la caché `Mutex` del mixer
    // (toda llamada pasa por `lock_mixer`), así que nunca hay accesos
    // concurrentes al mismo handle entre hilos.
    unsafe impl Send for MixerGuard<'_> {}
    // SAFETY: ídem — el `Sync` solo permite compartir el `&MixerGuard` para
    // volver a bloquear el mismo mutex; el puntero no se toca sin el lock.
    unsafe impl Sync for MixerGuard<'_> {}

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

    /// Libasound cargada una sola vez por proceso: el `dlopen` + 14 `dlsym`
    /// por llamada de volumen costaban varios ms en el hilo de emulación al
    /// mantener pulsado Vol+/Vol− (pasos cada 90 ms). Un fallo queda cacheado
    /// como `None` (la presencia de libasound no cambia en caliente).
    fn cached_alsa() -> Option<&'static Alsa> {
        static CACHE: OnceLock<Option<&'static Alsa>> = OnceLock::new();
        *CACHE.get_or_init(|| {
            Alsa::load()
                .ok()
                .map(|alsa| Box::leak(Box::new(alsa)) as &'static Alsa)
        })
    }

    /// Mixer abierto una sola vez por proceso y serializado con `Mutex`:
    /// cambiar de volumen solo fija controles sobre el mixer ya abierto,
    /// sin reaperturas. Nunca se cierra (fuga intencional de proceso).
    fn cached_mixer() -> Option<&'static Mutex<MixerGuard<'static>>> {
        static CACHE: OnceLock<Option<Mutex<MixerGuard<'static>>>> = OnceLock::new();
        CACHE
            .get_or_init(|| {
                let alsa = cached_alsa()?;
                open_mixer(alsa).ok().map(Mutex::new)
            })
            .as_ref()
    }

    fn lock_mixer() -> Option<std::sync::MutexGuard<'static, MixerGuard<'static>>> {
        Some(
            cached_mixer()?
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    pub(super) fn enable_output_switches() {
        let Some(mixer) = lock_mixer() else {
            return;
        };
        let alsa = mixer.alsa;
        for control in OUTPUT_SWITCHES {
            if let Some(element) = find_element(alsa, mixer.ptr, control) {
                if !set_switch(alsa, element, true) {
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
        let Some(mixer) = lock_mixer() else {
            log::debug!("audio_ctl: ALSA mixer unavailable, volume {level} skipped");
            return Ok(());
        };
        let alsa = mixer.alsa;

        for control in ["SPK", "LINEOUT"] {
            if let Some(element) = find_element(alsa, mixer.ptr, control) {
                if !set_switch(alsa, element, levels.switch_on) {
                    log::debug!("audio_ctl: cannot set switch {control}");
                }
            } else {
                log::debug!("audio_ctl: switch {control} is absent");
            }
        }
        if let Some(element) = find_element(alsa, mixer.ptr, "digital volume") {
            if !set_volume_percent(alsa, element, levels.digital) {
                log::debug!("audio_ctl: cannot set digital volume");
            }
        }
        if let Some(element) = find_element(alsa, mixer.ptr, "lineout volume") {
            if !set_volume_percent(alsa, element, levels.percent) {
                log::debug!("audio_ctl: cannot set lineout volume");
            }
        }
        Ok(())
    }

    pub(super) fn system_volume() -> Option<u8> {
        let mixer = lock_mixer()?;
        let alsa = mixer.alsa;
        let element = find_element(alsa, mixer.ptr, "lineout volume")?;
        let percent = read_volume_percent(alsa, element)?;
        Some(level_for_percent(percent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_keep_digital_at_full_scale_and_silence_everything_at_zero() {
        // Nivel 0: silencio completo (lineout al 0 % y switches off).
        assert_eq!(
            levels_for(0),
            MixerLevels {
                percent: 0,
                digital: 100,
                switch_on: false,
            }
        );
        // Nivel 12 (el habitual): curva progresiva suave → 53 % analógico,
        // digital siempre al 100 % (sin atenuación previa al DAC).
        assert_eq!(
            levels_for(12),
            MixerLevels {
                percent: 53,
                digital: 100,
                switch_on: true,
            }
        );
        // Nivel 20: máximo útil intacto (lineout 100 %, digital 100 %).
        assert_eq!(
            levels_for(20),
            MixerLevels {
                percent: 100,
                digital: 100,
                switch_on: true,
            }
        );
        // Invariante en todo el rango audible: sin atenuación digital.
        for level in 1..=MAX_VOLUME {
            let levels = levels_for(level);
            assert_eq!(levels.digital, 100, "nivel {level}: digital debe ser 100");
            assert!(levels.switch_on, "nivel {level}: switches encendidos");
            assert!(levels.percent >= 2, "nivel {level}: primer paso audible");
        }
        // La curva analógica es monótona creciente 0 % → 100 %.
        for level in 0..MAX_VOLUME {
            assert!(
                levels_for(level).percent <= levels_for(level + 1).percent,
                "percent debe crecer con el nivel ({level})"
            );
        }
    }

    #[test]
    fn percent_for_level_round_trips_through_level_for_percent() {
        // `system_volume()` lee el % de lineout y debe recuperar el nivel
        // que `levels_for` escribió, en todo el rango 0..=20.
        for level in 0..=MAX_VOLUME {
            assert_eq!(
                level_for_percent(levels_for(level).percent),
                level,
                "ida y vuelta nivel {level}"
            );
        }
        assert_eq!(level_for_percent(0), 0);
        assert_eq!(level_for_percent(100), MAX_VOLUME);
    }

    #[test]
    fn levels_clamp_to_the_twenty_steps() {
        assert_eq!(levels_for(21), levels_for(20));
        assert_eq!(levels_for(255), levels_for(20));
        assert_eq!(MAX_VOLUME, 20);
    }
}
