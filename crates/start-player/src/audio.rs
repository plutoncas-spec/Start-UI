//! Audio ALSA directo, ring buffer SPSC y resampling policifásico con DRC.
//!
//! No hay crates de audio: `libasound.so.2` se carga con `libloading` y el
//! reloj lo marca el hilo de presentación, estirando la tasa del core con DRC.

use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use libloading::Library;

/// Tasa de salida fija del panel H700.
pub const OUTPUT_HZ: u32 = 48_000;

const CHANNELS: usize = 2;
const PERIOD_FRAMES: usize = 512;
/// Capacidad del anillo en frames, única fuente para el objetivo DRC
/// y para el watermark de arranque (hoy 6400 frames; objetivo 3200).
const RING_CAPACITY_FRAMES: usize = OUTPUT_HZ as usize * 8 / 60;
/// Frames encolados a esperar antes de abrir el PCM en el arranque:
/// el objetivo COMPLETO del DRC (`drc_target` del anillo, 3200), no
/// la mitad. Abrir a mitad dejaba ~33 ms de colchón y el anillo podía
/// volver a vaciarse durante el transitorio de arranque (underruns
/// reales ya medidos en dispositivo); abrir contra el anillo vacío
/// además rellenaba el primer periodo con ceros contando underruns
/// falsos. El watermark completo cuesta hasta ~66 ms de
/// latencia/silencio al abrir el audio, a cambio de colchón pleno.
const START_WATERMARK_FRAMES: usize = drc_target(RING_CAPACITY_FRAMES);
/// Fallback de apertura para cores que entregan poco audio: periodos
/// consecutivos inspeccionados CON datos (sin consumir) antes de
/// abrir por debajo del watermark. El span entre inspecciones es el
/// de un periodo (512/48000 ≈ 10,7 ms), así que 10 ≈ 107 ms: para
/// entonces un core normal ya entregó ≥3200 frames (~66 ms a 1×) y
/// gana el watermark; solo un core realmente lento (entrega muy por
/// debajo del tiempo real) abre por esta vía, sin esperar para
/// siempre con el PCM cerrado.
const START_OPEN_FALLBACK_PERIODS: usize = 10;
const LATENCY_US: c_uint = 40_000;
/// Espera máxima al hilo de audio al cerrar el Sink. Tras
/// `snd_pcm_drop` el hilo debería salir al instante; si sigue bloqueado
/// más allá de este límite se deja desacoplado (con log) en vez de
/// colgar la salida de la sesión para siempre.
pub const AUDIO_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
const DEVICES: [&str; 4] = ["plug:default", "default", "plughw:0,0", "hw:0,0"];

/// Candidatos PCM en orden: la ruta BT (`bluealsa:…`) primero si el juego
/// se lanzó con audífonos conectados, luego la cadena de cable de siempre.
pub fn pcm_candidates(bt_pcm: Option<&str>) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::with_capacity(DEVICES.len() + 1);
    if let Some(bt) = bt_pcm.filter(|s| !s.is_empty()) {
        names.push(bt);
    }
    names.extend(DEVICES);
    names
}

const SND_PCM_STREAM_PLAYBACK: c_int = 0;
const SND_PCM_FORMAT_S16_LE: c_int = 2;
const SND_PCM_ACCESS_RW_INTERLEAVED: c_int = 3;

type PcmOpen = unsafe extern "C" fn(*mut *mut c_void, *const c_char, c_int, c_int) -> c_int;
type PcmSetParams =
    unsafe extern "C" fn(*mut c_void, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int;
type PcmWritei = unsafe extern "C" fn(*mut c_void, *const c_void, u64) -> i64;
type PcmRecover = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
type PcmDrop = unsafe extern "C" fn(*mut c_void) -> c_int;
type PcmClose = unsafe extern "C" fn(*mut c_void) -> c_int;
type StrError = unsafe extern "C" fn(c_int) -> *const c_char;

#[derive(Debug)]
pub enum AudioError {
    NoDevice,
    Config(String),
    Device(String),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDevice => write!(f, "no hay dispositivo de salida"),
            Self::Config(m) => write!(f, "configuración de audio inválida: {m}"),
            Self::Device(m) => write!(f, "dispositivo de audio: {m}"),
        }
    }
}

impl std::error::Error for AudioError {}

/// Ring SPSC con espera de espacio: el productor se bloquea cuando el buffer
/// está lleno para que ALSA marque el ritmo real del hardware.
pub struct Ring {
    buf: Vec<AtomicI16>,
    head: AtomicU64,
    tail: AtomicU64,
    muted: AtomicBool,
    overruns: AtomicU64,
    underruns: AtomicU64,
    xruns: AtomicU64,
    space: std::sync::Mutex<()>,
    room: std::sync::Condvar,
}

impl Ring {
    pub fn new(capacity_frames: usize) -> Self {
        let len = capacity_frames.max(1) * CHANNELS;
        Self {
            buf: (0..len).map(|_| AtomicI16::new(0)).collect(),
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            muted: AtomicBool::new(false),
            overruns: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
            space: std::sync::Mutex::new(()),
            room: std::sync::Condvar::new(),
        }
    }

    /// Reinicia el ring antes de abrir la salida (sin consumidor concurrentemente).
    pub fn clear(&self) {
        for sample in &self.buf {
            sample.store(0, Ordering::Relaxed);
        }
        self.head.store(0, Ordering::Relaxed);
        self.tail.store(0, Ordering::Relaxed);
    }

    pub fn push(&self, samples: &[i16]) {
        if self.muted.load(Ordering::Relaxed) {
            return;
        }
        let cap = self.buf.len() as u64;
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        let free = (cap - tail.saturating_sub(head)) as usize;
        let n = samples.len().min(free);
        for (i, sample) in samples[..n].iter().enumerate() {
            let at = ((tail + i as u64) % cap) as usize;
            self.buf[at].store(*sample, Ordering::Relaxed);
        }
        self.tail.store(tail + n as u64, Ordering::Release);
        if n < samples.len() {
            self.overruns
                .fetch_add((samples.len() - n) as u64, Ordering::Relaxed);
        }
        self.room.notify_all();
    }

    /// Bloquea al productor cuando el ring está lleno para que ALSA marque el
    /// ritmo real del hardware y no haya deriva/tirones periódicos.
    pub fn push_blocking(&self, samples: &[i16]) {
        if self.muted.load(Ordering::Relaxed) || self.buf.is_empty() {
            return;
        }
        let cap = self.buf.len() as u64;
        let mut src = samples;
        while !src.is_empty() {
            let tail = self.tail.load(Ordering::Relaxed);
            let head = self.head.load(Ordering::Acquire);
            let free = (cap - tail.saturating_sub(head)) as usize;
            if free == 0 {
                let guard = self.space.lock().unwrap_or_else(|e| e.into_inner());
                let head2 = self.head.load(Ordering::Acquire);
                let tail2 = self.tail.load(Ordering::Relaxed);
                if cap.saturating_sub(tail2.saturating_sub(head2)) == 0 {
                    let _ = self
                        .room
                        .wait_timeout(guard, Duration::from_millis(20))
                        .unwrap_or_else(|e| e.into_inner());
                }
                continue;
            }
            let take = src.len().min(free);
            for (i, sample) in src[..take].iter().enumerate() {
                let at = ((tail + i as u64) % cap) as usize;
                self.buf[at].store(*sample, Ordering::Relaxed);
            }
            self.tail.store(tail + take as u64, Ordering::Release);
            self.room.notify_all();
            src = &src[take..];
        }
    }

    /// Copia hasta `out.len()` muestras; rellena con silencio si faltan.
    pub fn fill(&self, out: &mut [i16]) {
        let cap = self.buf.len() as u64;
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let n = out.len().min(tail.saturating_sub(head) as usize);
        for (i, slot) in out[..n].iter_mut().enumerate() {
            let at = ((head + i as u64) % cap) as usize;
            *slot = self.buf[at].load(Ordering::Relaxed);
        }
        self.head.store(head + n as u64, Ordering::Release);
        if n > 0 {
            self.room.notify_all();
        }
        let short = out.len() - n;
        if short > 0 {
            out[n..].fill(0);
            if !self.muted.load(Ordering::Relaxed) {
                self.underruns.fetch_add(short as u64, Ordering::Relaxed);
            }
        }
    }

    pub fn queued_frames(&self) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Relaxed);
        tail.saturating_sub(head) as usize / CHANNELS
    }

    pub fn capacity_frames(&self) -> usize {
        self.buf.len() / CHANNELS
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn note_xrun(&self) {
        self.xruns.fetch_add(1, Ordering::Relaxed);
    }

    pub fn overruns(&self) -> u64 {
        self.overruns.load(Ordering::Relaxed)
    }

    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    pub fn xruns(&self) -> u64 {
        self.xruns.load(Ordering::Relaxed)
    }
}

/// Corrección máxima del 0,5 %: suficiente para 59,72/60,09 Hz sin audible drift.
const MAX_CORRECTION: f64 = 0.005;

pub fn drc_ratio(queued_frames: usize, target_frames: usize) -> f64 {
    if target_frames == 0 {
        return 1.0;
    }
    let error = target_frames as f64 - queued_frames as f64;
    let ratio = 1.0 + MAX_CORRECTION * error / target_frames as f64;
    ratio.clamp(1.0 - MAX_CORRECTION, 1.0 + MAX_CORRECTION)
}

pub const fn drc_target(capacity_frames: usize) -> usize {
    capacity_frames / 2
}

/// ¿Debe abrirse el PCM con `queued_frames` encolados y
/// `nonzero_periods` inspecciones consecutivas con datos disponibles
/// (sin consumir)? Puro: basta alcanzar el watermark (el objetivo DRC
/// completo en el arranque) o el fallback de
/// `START_OPEN_FALLBACK_PERIODS` inspecciones con datos, pensado para
/// que en un arranque normal gane siempre el watermark (ver la
/// constante) y solo abra antes de tiempo un core que entrega poco.
pub fn should_open_pcm(
    queued_frames: usize,
    watermark_frames: usize,
    nonzero_periods: usize,
) -> bool {
    queued_frames >= watermark_frames || nonzero_periods >= START_OPEN_FALLBACK_PERIODS
}

/// Contador de periodos consecutivos con datos disponibles en una
/// inspección sin consumir: con datos sube (saturando), con el anillo
/// vacío vuelve a 0. Puro.
pub fn advance_nonzero_periods(current: usize, queued_frames: usize) -> usize {
    if queued_frames > 0 {
        current.saturating_add(1)
    } else {
        0
    }
}

/// Transición a `primed` del DRC: `true` si ya lo estaba o si el
/// anillo ya alcanzó el objetivo (`queued_before_push >= target`,
/// p. ej. 3200 con `drc_target(6400)`). Pegajosa dentro de la sesión:
/// una vez `true` no vuelve a `false` cuando el nivel baja; el único
/// reset es `start_audio` en el host (arranque y reanudación tras
/// suspensión). Pura y testeable.
pub fn primed_after_push(
    primed_now: bool,
    queued_before_push: usize,
    target_frames: usize,
) -> bool {
    primed_now || queued_before_push >= target_frames
}

/// Ratio efectivo de resampleo. Sin `primed` es solo `dt_scale` (que
/// ya nace convergido: el periodo del Pacer se siembra en el objetivo
/// de panel, así que `dt_scale` no necesita el empuje inicial): con
/// el anillo vacío el término DRC sumaba un +0,5 % desde el primer
/// frame (~9 cents grave al inicio) sin necesidad. Con `primed` es el
/// histórico `dt_scale * drc_ratio(...)`, con su clamp ±0,5 %. El
/// clamp exterior de `resample_and_push` ((0,5, 2,0) → 1,0) se
/// conserva intacto antes de llegar aquí.
pub fn startup_ratio(
    queued_frames: usize,
    target_frames: usize,
    dt_scale: f64,
    primed: bool,
) -> f64 {
    if primed {
        dt_scale * drc_ratio(queued_frames, target_frames)
    } else {
        dt_scale
    }
}

const TAPS: usize = 48;
const PHASES: usize = 256;
const CUTOFF: f64 = 22_000.0 / 24_000.0;
const BETA: f64 = 7.0;

/// Calidad de resampling elegida en `Frontend` (índice persistido).
/// `0`=Low (lineal), `1`=Medium (16 taps/64 fases), `2`=High
/// (32 taps/128 fases), `3`=Max (48 taps/256 fases, el histórico).
pub const RESAMPLER_QUALITY_LOW: u8 = 0;
pub const RESAMPLER_QUALITY_MEDIUM: u8 = 1;
pub const RESAMPLER_QUALITY_HIGH: u8 = 2;
pub const RESAMPLER_QUALITY_MAX: u8 = 3;

/// `(taps, fases)` policifásicos por calidad; Low no usa taps (lineal).
fn quality_shape(quality: u8) -> (usize, usize) {
    match quality {
        RESAMPLER_QUALITY_MEDIUM => (16, 64),
        RESAMPLER_QUALITY_HIGH => (32, 128),
        _ => (TAPS, PHASES),
    }
}

/// Resampler de audio: sinc policifásico Kaiser por calidad, o
/// interpolación lineal sin taps en Low. `new` conserva el histórico
/// Max (48 taps, 256 fases) para no cambiar a los llamantes antiguos.
pub struct Resampler {
    step: f64,
    scaled: f64,
    pos: f64,
    kernel: Vec<f32>,
    history: Vec<f32>,
    quality: u8,
    taps: usize,
    phases: usize,
    linear: bool,
}

impl Resampler {
    pub fn new(src_hz: f64, dst_hz: f64) -> Self {
        Self::with_quality(src_hz, dst_hz, RESAMPLER_QUALITY_MAX)
    }

    /// Constructor por calidad (`0..=3`; valores mayores caen a Max).
    pub fn with_quality(src_hz: f64, dst_hz: f64, quality: u8) -> Self {
        let usable = |hz: f64| hz.is_finite() && hz > 0.0;
        let step = if usable(src_hz) && usable(dst_hz) {
            src_hz / dst_hz
        } else {
            1.0
        };
        let quality = quality.min(RESAMPLER_QUALITY_MAX);
        if quality == RESAMPLER_QUALITY_LOW {
            return Self {
                step,
                scaled: step,
                pos: 0.0,
                kernel: Vec::new(),
                history: Vec::new(),
                quality,
                taps: 0,
                phases: 0,
                linear: true,
            };
        }
        let (taps, phases) = quality_shape(quality);
        Self {
            step,
            scaled: step,
            pos: (taps / 2) as f64,
            kernel: kernel(CUTOFF * (1.0 / step).min(1.0), taps, phases),
            history: vec![0.0; taps * 2],
            quality,
            taps,
            phases,
            linear: false,
        }
    }

    /// Calidad efectiva con la que se construyó (`0..=3`).
    pub fn quality(&self) -> u8 {
        self.quality
    }

    /// Taps del kernel policifásico (0 en Low: interpolación lineal).
    pub fn taps(&self) -> usize {
        self.taps
    }

    /// Fases del kernel policifásico (0 en Low).
    pub fn phases(&self) -> usize {
        self.phases
    }

    /// `true` si interpola linealmente (calidad Low).
    pub fn is_linear(&self) -> bool {
        self.linear
    }

    /// Factor de DRC: >1 acelera el core cuando el ring se llena.
    pub fn set_ratio(&mut self, ratio: f64) {
        if ratio > 0.0 {
            self.scaled = self.step / ratio;
        }
    }

    pub fn ratio(&self) -> f64 {
        self.step / self.scaled
    }

    /// Convierte `src` (i16 estéreo entrelazado) en `out`.
    pub fn process(&mut self, src: &[i16], out: &mut Vec<i16>) {
        out.clear();
        if src.len() < 2 {
            return;
        }
        self.history
            .extend(src[..src.len() / 2 * 2].iter().map(|&s| f32::from(s)));
        if self.linear {
            self.process_linear(out);
        } else {
            self.process_polyphase(out);
        }
    }

    /// Low: interpolación lineal entre muestras consecutivas, sin taps.
    /// Conserva la misma semántica de `pos`/`history` que la vía
    /// policifásica (ratio in/out y continuidad entre llamadas).
    fn process_linear(&mut self, out: &mut Vec<i16>) {
        let frames = self.history.len() / 2;
        while self.pos + 1.0 < frames as f64 {
            let i = self.pos as usize;
            let frac = (self.pos - i as f64) as f32;
            let a = i * 2;
            let left = self.history[a] * (1.0 - frac) + self.history[a + 2] * frac;
            let right = self.history[a + 1] * (1.0 - frac) + self.history[a + 3] * frac;
            out.push(left.round().clamp(-32768.0, 32767.0) as i16);
            out.push(right.round().clamp(-32768.0, 32767.0) as i16);
            self.pos += self.scaled;
        }
        // Se conserva desde la muestra suelo de `pos` (hace falta el par
        // siguiente para la primera salida de la próxima llamada).
        let drop = self.pos as usize;
        if drop > 0 && drop * 2 <= self.history.len() {
            self.history.drain(..drop * 2);
            self.pos -= drop as f64;
        }
    }

    fn process_polyphase(&mut self, out: &mut Vec<i16>) {
        let (taps, phases) = (self.taps, self.phases);
        let half = taps / 2;
        let frames = self.history.len() / 2;
        while self.pos + (half as f64) < frames as f64 {
            let i = self.pos as usize;
            let at = (self.pos - i as f64) * phases as f64;
            let phase = at as usize;
            let blend = (at - phase as f64) as f32;
            let a = &self.kernel[phase * taps..(phase + 1) * taps];
            let b = &self.kernel[(phase + 1) * taps..(phase + 2) * taps];
            let window = &self.history[(i + 1 - half) * 2..(i + 1 + half) * 2];
            let (mut left, mut right) = (0.0f32, 0.0f32);
            for tap in 0..taps {
                let weight = a[tap] + (b[tap] - a[tap]) * blend;
                left += window[tap * 2] * weight;
                right += window[tap * 2 + 1] * weight;
            }
            out.push(left.round().clamp(-32768.0, 32767.0) as i16);
            out.push(right.round().clamp(-32768.0, 32767.0) as i16);
            self.pos += self.scaled;
        }
        let drop = self.pos as usize + 1 - half;
        self.history.drain(..drop * 2);
        self.pos -= drop as f64;
    }
}

/// Núcleo de `resample_and_push` con el estado `primed` explícito:
/// sin primed el ratio es solo `dt_scale`; con primed incluye el
/// término DRC de ocupación (ver `startup_ratio`).
fn resample_and_push_impl(
    ring: &Ring,
    resampler: &mut Resampler,
    src: &[i16],
    _volume: u8,
    dt_scale: f64,
    primed: bool,
) {
    let scale = if dt_scale.is_finite() && dt_scale > 0.5 && dt_scale < 2.0 {
        dt_scale
    } else {
        1.0
    };
    resampler.set_ratio(startup_ratio(
        ring.queued_frames(),
        drc_target(ring.capacity_frames()),
        scale,
        primed,
    ));
    let mut out = Vec::with_capacity(src.len() + resampler.taps() * CHANNELS);
    resampler.process(src, &mut out);
    clamp_samples(&mut out);
    ring.push(&out);
}

/// Resamplea y empuja al ring con DRC. `dt_scale` compensa la diferencia
/// entre el periodo real de present (vsync) y el periodo nominal del core
/// (ej. 60Hz panel vs 59.7275Hz GBA).
///
/// Firma y comportamiento históricos conservados: esta vía pública
/// delega con `primed = true` (DRC activo desde el primer push). La
/// sesión usa la vía del host (`pump_audio`), que suprime el término
/// DRC hasta que el anillo alcanza su objetivo.
pub fn resample_and_push(
    ring: &Ring,
    resampler: &mut Resampler,
    src: &[i16],
    volume: u8,
    dt_scale: f64,
) {
    resample_and_push_impl(ring, resampler, src, volume, dt_scale, true);
}

/// Mantiene escala digital limpia 1:1. El volumen 0..20 se controla solo por
/// el mixer hardware ALSA; aquí solo aseguramos rango i16 válido.
pub fn clamp_samples(samples: &mut [i16]) {
    for sample in samples.iter_mut() {
        *sample = (*sample).clamp(i16::MIN, i16::MAX);
    }
}

fn kernel(cutoff: f64, taps: usize, phases: usize) -> Vec<f32> {
    let half = taps / 2;
    let mut k = vec![0.0f32; (phases + 1) * taps];
    for phase in 0..=phases {
        let frac = phase as f64 / phases as f64;
        let row = &mut k[phase * taps..(phase + 1) * taps];
        let mut taps_buf = vec![0.0f64; taps];
        let mut sum = 0.0;
        for (tap, slot) in taps_buf.iter_mut().enumerate() {
            let x = tap as f64 + 1.0 - half as f64 - frac;
            let window = bessel_i0(BETA * (1.0 - (x / half as f64).powi(2)).max(0.0).sqrt())
                / bessel_i0(BETA);
            *slot = cutoff * sinc(cutoff * x) * window;
            sum += *slot;
        }
        for (dst, tap) in row.iter_mut().zip(taps_buf) {
            *dst = (tap / sum) as f32;
        }
    }
    k
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        px.sin() / px
    }
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..32 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
    }
    sum
}

struct Alsa {
    _lib: Library,
    open: PcmOpen,
    set_params: PcmSetParams,
    writei: PcmWritei,
    recover: PcmRecover,
    drop: PcmDrop,
    close: PcmClose,
    strerror: StrError,
}

impl Alsa {
    fn load() -> Result<Self, AudioError> {
        let lib = unsafe { Library::new("libasound.so.2") }
            .or_else(|_| unsafe { Library::new("libasound.so") })
            .map_err(|e| AudioError::Device(format!("libasound: {e}")))?;
        macro_rules! get {
            ($name:literal) => {
                *lib.get(concat!($name, "\0").as_bytes())
                    .map_err(|e| AudioError::Device(format!("{}: {e}", $name)))?
            };
        }
        unsafe {
            Ok(Self {
                open: get!("snd_pcm_open"),
                set_params: get!("snd_pcm_set_params"),
                writei: get!("snd_pcm_writei"),
                recover: get!("snd_pcm_recover"),
                drop: get!("snd_pcm_drop"),
                close: get!("snd_pcm_close"),
                strerror: get!("snd_strerror"),
                _lib: lib,
            })
        }
    }

    fn message(&self, err: c_int) -> String {
        let text = unsafe { (self.strerror)(err) };
        if text.is_null() {
            format!("error {err}")
        } else {
            unsafe { CStr::from_ptr(text) }
                .to_string_lossy()
                .into_owned()
        }
    }

    fn open_pcm(&self, rate: u32, bt_pcm: Option<&str>) -> Result<*mut c_void, AudioError> {
        let mut last = AudioError::NoDevice;
        for name in pcm_candidates(bt_pcm) {
            let Ok(c_name) = CString::new(name) else {
                continue;
            };
            let mut pcm: *mut c_void = std::ptr::null_mut();
            let err = unsafe { (self.open)(&mut pcm, c_name.as_ptr(), SND_PCM_STREAM_PLAYBACK, 0) };
            if err < 0 || pcm.is_null() {
                last = AudioError::Device(format!("{name}: {}", self.message(err)));
                continue;
            }
            let err = unsafe {
                (self.set_params)(
                    pcm,
                    SND_PCM_FORMAT_S16_LE,
                    SND_PCM_ACCESS_RW_INTERLEAVED,
                    CHANNELS as c_uint,
                    rate,
                    1,
                    LATENCY_US,
                )
            };
            if err < 0 {
                unsafe { (self.close)(pcm) };
                last = AudioError::Config(format!("{name}: {}", self.message(err)));
                continue;
            }
            eprintln!("start-player: audio {name} a {rate} Hz");
            return Ok(pcm);
        }
        Err(last)
    }
}

struct Playback {
    alsa: Alsa,
    pcm: Option<*mut c_void>,
    rate: u32,
    failing: bool,
    bt_pcm: Option<String>,
    slot: Arc<PcmSlot>,
}

fn play(
    ring: &Ring,
    rate: u32,
    bt_pcm: Option<String>,
    slot: Arc<PcmSlot>,
) -> Result<Playback, AudioError> {
    let alsa = Alsa::load()?;
    ring.clear();
    Ok(Playback {
        alsa,
        pcm: None,
        rate,
        failing: false,
        bt_pcm,
        slot,
    })
}

struct PcmSlotEntry {
    /// Dirección del handle ALSA como entero: nunca se envía el puntero
    /// entre hilos, solo se reconvierte al llamar a `snd_pcm_drop` bajo
    /// el mismo mutex que protege el cierre en el hilo de audio.
    addr: usize,
    drop_fn: PcmDrop,
}

/// Handle ALSA compartido para desbloquear el hilo de audio al cerrar:
/// `Sink::close` (hilo principal) llama a `snd_pcm_drop` para que un
/// `snd_pcm_writei` bloqueante retorne, mientras el hilo de audio hace
/// el `drop`+`close` definitivos en `release`. Todas las operaciones
/// sobre el handle se serializan con el mismo mutex, así el drop
/// externo nunca puede correr en paralelo a un cierre.
struct PcmSlot {
    inner: std::sync::Mutex<Option<PcmSlotEntry>>,
}

impl PcmSlot {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(None),
        }
    }

    fn set(&self, pcm: *mut c_void, drop_fn: PcmDrop) {
        if pcm.is_null() {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(PcmSlotEntry {
            addr: pcm as usize,
            drop_fn,
        });
    }

    /// `snd_pcm_drop` desde otro hilo, sin cerrar: detiene el PCM y
    /// hace retornar cualquier escritura bloqueante en curso. El
    /// cierre (`snd_pcm_close`) queda en el hilo dueño (`release_pcm`).
    fn drop_pcm(&self) {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.as_ref() {
            // SAFETY: la entrada solo existe mientras el hilo de audio
            // mantiene el PCM abierto; se limpia bajo este mismo mutex
            // en `release_pcm` antes de cualquier `snd_pcm_close`.
            unsafe {
                (entry.drop_fn)(entry.addr as *mut c_void);
            }
        }
    }

    /// `drop` + `close` definitivos desde el hilo de audio, bajo el
    /// mismo mutex que `drop_pcm`: ninguna de las dos llamadas puede
    /// solapar a la otra ni a un cierre concurrente.
    fn release_pcm(&self, pcm: *mut c_void, drop_fn: PcmDrop, close_fn: PcmClose) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .as_ref()
            .is_some_and(|entry| entry.addr == pcm as usize)
        {
            *guard = None;
        }
        // SAFETY: `pcm` es el handle que este `Playback` abrió y aún no
        // ha cerrado; el mutex serializa frente a `drop_pcm` externo.
        unsafe {
            (drop_fn)(pcm);
            (close_fn)(pcm);
        }
        drop(guard);
    }
}

impl Playback {
    fn run(&mut self, ring: &Ring, stop: &AtomicBool) {
        let mut buf = vec![0i16; PERIOD_FRAMES * CHANNELS];
        let span = Duration::from_secs_f64(PERIOD_FRAMES as f64 / self.rate as f64);
        let mut next = Instant::now();
        let mut nonzero_periods = 0usize;
        while !stop.load(Ordering::Relaxed) {
            // Watermark: con el PCM cerrado no se consume el anillo ni
            // se cuentan underruns; se duerme el span de un periodo y
            // se vuelve a mirar hasta reunir el watermark completo o
            // el fallback de inspecciones con datos (ver
            // `should_open_pcm`/`START_OPEN_FALLBACK_PERIODS`).
            if self.pcm.is_none() {
                let queued = ring.queued_frames();
                nonzero_periods = advance_nonzero_periods(nonzero_periods, queued);
                if !should_open_pcm(queued, START_WATERMARK_FRAMES, nonzero_periods) {
                    let now = Instant::now();
                    if now < next {
                        thread::sleep(next - now);
                    }
                    next += span;
                    continue;
                }
                match self.alsa.open_pcm(self.rate, self.bt_pcm.as_deref()) {
                    Ok(pcm) => {
                        self.slot.set(pcm, self.alsa.drop);
                        self.pcm = Some(pcm);
                        self.failing = false;
                        nonzero_periods = 0;
                        // El PCM queda abierto toda la sesión (sin
                        // auto-suspensión por silencio, como en
                        // NextUI/minarch): solo se libera al parar el Sink
                        // o si una escritura ALSA falla sin recuperación.
                        // Cerrarlo tras unos segundos de silencio apagaba
                        // y reencendía el codec con un pop cíclico audible
                        // en las pantallas silenciosas (verificado en
                        // device: reaperturas continuas en el log).
                    }
                    Err(e) => {
                        if !self.failing {
                            eprintln!("start-player: audio: {e}, reintentando");
                            self.failing = true;
                        }
                        let now = Instant::now();
                        if now < next {
                            thread::sleep(next - now);
                        }
                        next += span;
                        continue;
                    }
                }
            }
            ring.fill(&mut buf);
            // Con el anillo vacío `buf` se escribe a cero y el stream no
            // se detiene nunca en silencio: el codec permanece encendido
            // sin ciclos de apagado/encendido ni pops.
            if let Some(pcm) = self.pcm {
                if !self.write(pcm, &buf, ring) {
                    self.release();
                }
            } else {
                let now = Instant::now();
                if now < next {
                    thread::sleep(next - now);
                }
                next += span;
            }
        }
    }

    fn write(&self, pcm: *mut c_void, buf: &[i16], ring: &Ring) -> bool {
        let mut written = 0;
        let mut stalls = 0;
        while written < PERIOD_FRAMES {
            let at = written * CHANNELS;
            let frames = unsafe {
                (self.alsa.writei)(
                    pcm,
                    buf[at..].as_ptr().cast::<c_void>(),
                    (PERIOD_FRAMES - written) as u64,
                )
            };
            if frames < 0 {
                ring.note_xrun();
                let err = unsafe { (self.alsa.recover)(pcm, frames as c_int, 1) };
                if err < 0 {
                    eprintln!("start-player: audio: {}", self.alsa.message(err));
                    return false;
                }
                stalls += 1;
                if stalls > 16 {
                    return false;
                }
                continue;
            }
            if frames == 0 {
                stalls += 1;
                if stalls > 16 {
                    return false;
                }
                thread::yield_now();
                continue;
            }
            stalls = 0;
            written += frames as usize;
        }
        true
    }

    fn release(&mut self) {
        if let Some(pcm) = self.pcm.take() {
            self.slot.release_pcm(pcm, self.alsa.drop, self.alsa.close);
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.release();
    }
}

/// Espera acotada a un hilo ya lanzado: un watcher lo une y avisa por
/// un canal; si el aviso no llega en `timeout`, el watcher queda
/// desacoplado (terminará cuando el hilo lo haga) y se devuelve
/// `false` con log, en vez de bloquear al caller para siempre.
fn join_with_timeout(join: JoinHandle<()>, timeout: Duration) -> bool {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        match join.join() {
            Ok(()) => {}
            Err(_) => eprintln!("start-player: audio: panic en el hilo de audio al unirlo"),
        }
        // Si el receptor ya colgó por timeout, este hilo tardío no
        // tiene a quién avisar: se descarta el aviso a propósito.
        let _ = tx.send(());
    });
    match rx.recv_timeout(timeout) {
        Ok(()) => true,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            eprintln!(
                "start-player: audio: el hilo no terminó en {timeout:?} tras snd_pcm_drop; se deja desacoplado"
            );
            false
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            eprintln!("start-player: audio: canal de fin del hilo de audio cerrado");
            false
        }
    }
}

/// Sumidero ALSA: el PCM se abre perezosamente cuando llega sonido.
pub struct Sink {
    ring: Arc<Ring>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    bt_pcm: Option<String>,
    pcm_slot: Arc<PcmSlot>,
}

impl Sink {
    pub fn new() -> Self {
        Self {
            ring: Arc::new(Ring::new(RING_CAPACITY_FRAMES)),
            stop: Arc::new(AtomicBool::new(false)),
            join: None,
            bt_pcm: None,
            pcm_slot: Arc::new(PcmSlot::new()),
        }
    }

    /// Ruta PCM BT a intentar primero (`bluealsa:…`) si hay audífonos.
    pub fn set_bt_pcm(&mut self, bt_pcm: Option<String>) {
        self.bt_pcm = bt_pcm;
    }

    pub fn open(&mut self, rate: u32) -> Result<(), AudioError> {
        self.close();
        let bt_pcm = self.bt_pcm.clone();
        let ring = self.ring.clone();
        // Slot nuevo por apertura: si un cierre anterior dejó un hilo
        // desacoplado (timeout), su handle ya no comparte slot con este.
        let pcm_slot = Arc::new(PcmSlot::new());
        self.pcm_slot = pcm_slot.clone();
        let flag = Arc::new(AtomicBool::new(false));
        let stop = flag.clone();
        let (tx, rx) = mpsc::channel();
        let join = thread::Builder::new()
            .name("start-audio".into())
            .spawn(move || match play(&ring, rate, bt_pcm, pcm_slot) {
                Ok(mut playback) => {
                    let _ = tx.send(Ok(()));
                    playback.run(&ring, &flag);
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            })
            .map_err(|e| AudioError::Device(e.to_string()))?;
        match rx.recv() {
            Ok(Ok(())) => {
                // El hilo `start-audio` nace después de `place_host` en
                // la sesión, así que su política (Rest, CPUs 0-1 en la
                // RG34XX, nice -10, sin RT) se le aplica ahora, una sola
                // vez y dirigida por su `comm` real. Llamar tras este
                // handshake garantiza que el nombre ya está fijado en
                // `/proc/self/task` (el hilo sólo envía `Ok` corriendo
                // ya con nombre); cualquier error de afinidad/nice se
                // loguea dentro de `cpus` y nunca interrumpe la apertura.
                #[cfg(target_os = "linux")]
                crate::cpus::place_named_thread("start-audio");
                self.stop = stop;
                self.join = Some(join);
                Ok(())
            }
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                let _ = join.join();
                Err(AudioError::Device("hilo de audio detenido".into()))
            }
        }
    }

    pub fn ring(&self) -> Arc<Ring> {
        self.ring.clone()
    }

    pub fn close(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Desbloquea un eventual `snd_pcm_writei` bloqueante en el hilo
        // de audio antes de esperarlo; el cierre del handle lo hace ese
        // mismo hilo (`Playback::release`).
        self.pcm_slot.drop_pcm();
        if let Some(join) = self.join.take() {
            let joined = join_with_timeout(join, AUDIO_CLOSE_TIMEOUT);
            if !joined {
                // Ya quedó registrado en `join_with_timeout`; el hilo
                // desacoplado terminará por sí solo tras el drop.
            }
        }
    }
}

impl Default for Sink {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.close();
    }
}

/// Vía con `primed` explícito para el host: mismo `Level` vestigial
/// (retorno descartado, sin tocar `drc.rs`) y mismo resampleo, pero
/// el término DRC solo entra si `primed` ya es `true` (ver
/// `primed_after_push`). La sesión actualiza el flag antes de llamar.
pub(crate) fn resample_and_push_level_primed(
    ring: &Ring,
    resampler: &mut Resampler,
    level: &mut crate::drc::Level,
    src: &[i16],
    dt: f64,
    dt_scale: f64,
    primed: bool,
) {
    let _ = level.push(dt, ring.queued_frames(), drc_target(ring.capacity_frames()));
    resample_and_push_impl(ring, resampler, src, 20, dt_scale, primed);
}

/// Firma histórica conservada: delega con `primed = true`, igual que
/// `resample_and_push`.
pub fn resample_and_push_level(
    ring: &Ring,
    resampler: &mut Resampler,
    level: &mut crate::drc::Level,
    src: &[i16],
    dt: f64,
    dt_scale: f64,
) {
    resample_and_push_level_primed(ring, resampler, level, src, dt, dt_scale, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drc_is_clamped_and_balanced() {
        assert_eq!(drc_ratio(100, 100), 1.0);
        assert!((drc_ratio(0, 100) - 1.005).abs() < 1e-9);
        assert!((drc_ratio(200, 100) - 0.995).abs() < 1e-9);
        assert_eq!(drc_ratio(0, 0), 1.0);
        assert_eq!(drc_target(1000), 500);
    }

    #[test]
    fn should_open_pcm_waits_for_full_watermark_or_fallback_periods() {
        // Watermark = objetivo DRC completo del anillo (3200), una sola
        // fuente de verdad vía `drc_target(RING_CAPACITY_FRAMES)`.
        assert_eq!(RING_CAPACITY_FRAMES, 6_400);
        assert_eq!(START_WATERMARK_FRAMES, 3_200);
        assert_eq!(START_WATERMARK_FRAMES, drc_target(RING_CAPACITY_FRAMES));
        assert_eq!(START_OPEN_FALLBACK_PERIODS, 10);
        assert!(!should_open_pcm(0, 3_200, 0));
        // Por debajo del watermark con pocos periodos: no abre; ni
        // siquiera el antiguo umbral de 3 periodos abre ya.
        assert!(!should_open_pcm(3_199, 3_200, 0));
        assert!(!should_open_pcm(1_600, 3_200, 3));
        assert!(!should_open_pcm(10, 3_200, 9));
        // En el watermark abre siempre, sin necesitar periodos.
        assert!(should_open_pcm(3_200, 3_200, 0));
        // El fallback solo abre al alcanzar el nuevo umbral mayor que 3.
        assert!(should_open_pcm(10, 3_200, 10));
        assert!(should_open_pcm(10, 3_200, 11));
    }

    // --- ALSA falso para el bucle de reproducción ---
    // Contadores de las funciones fake (ningún otro test usa estos
    // símbolos; los tests corren en paralelo entre sí).
    static FAKE_OPENS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static FAKE_WRITES_FRAMES: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);
    static FAKE_NONZERO: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static FAKE_DROPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static FAKE_CLOSES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    unsafe extern "C" fn fake_open(
        pcm: *mut *mut c_void,
        _name: *const c_char,
        _stream: c_int,
        _mode: c_int,
    ) -> c_int {
        FAKE_OPENS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `pcm` es el puntero de salida que ALSA debe rellenar.
        unsafe { *pcm = std::ptr::dangling_mut::<c_void>() };
        0
    }

    unsafe extern "C" fn fake_set_params(
        _pcm: *mut c_void,
        _format: c_int,
        _access: c_int,
        _channels: c_uint,
        _rate: c_uint,
        _soft: c_int,
        _buffer_time: c_uint,
    ) -> c_int {
        0
    }

    unsafe extern "C" fn fake_writei(_pcm: *mut c_void, buf: *const c_void, frames: u64) -> i64 {
        // SAFETY: el llamante pasa `frames * CHANNELS` muestras i16
        // válidas en `buf`.
        let samples =
            unsafe { std::slice::from_raw_parts(buf.cast::<i16>(), (frames as usize) * CHANNELS) };
        FAKE_NONZERO.fetch_add(
            samples.iter().filter(|&&s| s != 0).count(),
            Ordering::Relaxed,
        );
        FAKE_WRITES_FRAMES.fetch_add(frames as usize, Ordering::Relaxed);
        frames as i64
    }

    unsafe extern "C" fn fake_recover(_pcm: *mut c_void, _err: c_int, _silent: c_int) -> c_int {
        0
    }

    unsafe extern "C" fn fake_drop(_pcm: *mut c_void) -> c_int {
        FAKE_DROPS.fetch_add(1, Ordering::Relaxed);
        0
    }

    unsafe extern "C" fn fake_close(_pcm: *mut c_void) -> c_int {
        FAKE_CLOSES.fetch_add(1, Ordering::Relaxed);
        0
    }

    unsafe extern "C" fn fake_strerror(_err: c_int) -> *const c_char {
        c"fake".as_ptr()
    }

    #[test]
    fn prolonged_silence_never_releases_the_open_pcm() {
        for counter in [
            &FAKE_OPENS,
            &FAKE_WRITES_FRAMES,
            &FAKE_NONZERO,
            &FAKE_DROPS,
            &FAKE_CLOSES,
        ] {
            counter.store(0, Ordering::Relaxed);
        }
        let ring = Arc::new(Ring::new(RING_CAPACITY_FRAMES));
        // Watermark completo de ceros: el PCM abre como en una pantalla
        // silenciosa del juego; el anillo no vuelve a recibir nada.
        ring.push(&vec![0i16; START_WATERMARK_FRAMES * CHANNELS]);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_ring = Arc::clone(&ring);
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let mut playback = Playback {
                alsa: Alsa {
                    // SAFETY: `libc.so.6` es la libc del propio proceso; el
                    // handle solo mantiene la biblioteca cargada.
                    _lib: unsafe { Library::new("libc.so.6") }.unwrap(),
                    open: fake_open,
                    set_params: fake_set_params,
                    writei: fake_writei,
                    recover: fake_recover,
                    drop: fake_drop,
                    close: fake_close,
                    strerror: fake_strerror,
                },
                pcm: None,
                failing: false,
                // Span ficticio minúsculo por periodo: recorrer el
                // antiguo umbral de liberación por silencio (3 s =
                // 28000 periodos a 48000 Hz) equivale a 30000 periodos.
                rate: 4_800_000,
                bt_pcm: None,
                slot: Arc::new(PcmSlot::new()),
            };
            playback.run(&thread_ring, &thread_stop);
        });
        let target = 30_000 * PERIOD_FRAMES;
        let deadline = Instant::now() + Duration::from_secs(20);
        while FAKE_WRITES_FRAMES.load(Ordering::Relaxed) < target {
            assert!(Instant::now() < deadline, "el bucle de audio no avanzó");
            std::thread::sleep(Duration::from_millis(1));
        }
        // Una sola apertura, ninguna liberación por silencio, y todos
        // los periodos escritos a cero limpio.
        assert_eq!(FAKE_OPENS.load(Ordering::Relaxed), 1);
        assert_eq!(FAKE_DROPS.load(Ordering::Relaxed), 0);
        assert_eq!(FAKE_CLOSES.load(Ordering::Relaxed), 0);
        assert_eq!(FAKE_NONZERO.load(Ordering::Relaxed), 0);
        // Al parar, el hilo sale y `Playback` libera el PCM una sola vez.
        stop.store(true, Ordering::Relaxed);
        handle.join().unwrap();
        assert_eq!(FAKE_DROPS.load(Ordering::Relaxed), 1);
        assert_eq!(FAKE_CLOSES.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn nonzero_periods_counter_rises_with_data_and_resets_when_empty() {
        assert_eq!(advance_nonzero_periods(0, 0), 0);
        assert_eq!(advance_nonzero_periods(0, 5), 1);
        assert_eq!(advance_nonzero_periods(1, 5), 2);
        assert_eq!(advance_nonzero_periods(2, 5), 3);
        assert_eq!(advance_nonzero_periods(3, 0), 0);
        assert_eq!(advance_nonzero_periods(usize::MAX, 5), usize::MAX);
    }

    #[test]
    fn startup_ratio_without_primed_is_only_dt_scale_and_with_primed_includes_drc() {
        let dt_scale = 1.0098;
        // Sin primed ya no hay empuje DRC desde el frame 0: con el
        // anillo vacío, a mitad o lleno, el ratio es solo `dt_scale`
        // (antes queued=0 daba `dt_scale * 1.005`).
        for queued in [0usize, 1_600, 3_199, 3_200, 6_400] {
            assert!(
                (startup_ratio(queued, 3_200, dt_scale, false) - dt_scale).abs() < 1e-12,
                "sin primed queued={queued} debe ser solo dt_scale"
            );
        }
        // Con primed se conserva el comportamiento histórico completo:
        // con queued=0 el empuje DRC (+0,5 %) va sobre `dt_scale`.
        let expected_empty = dt_scale * 1.005;
        assert!((startup_ratio(0, 3_200, dt_scale, true) - expected_empty).abs() < 1e-12);
        assert!((drc_ratio(0, 3_200) - 1.005).abs() < 1e-12);
        // Bajo la mitad y en la mitad también manda el término DRC.
        for queued in [1usize, 1_599, 1_600, 3_199] {
            let expected = dt_scale * drc_ratio(queued, 3_200);
            assert!(
                (startup_ratio(queued, 3_200, dt_scale, true) - expected).abs() < 1e-12,
                "con primed queued={queued}"
            );
        }
        // En el objetivo `drc_ratio` es exactamente 1.0: converge a dt_scale.
        assert!((drc_ratio(3_200, 3_200) - 1.0).abs() < 1e-12);
        assert!((startup_ratio(3_200, 3_200, dt_scale, true) - dt_scale).abs() < 1e-12);
        // Por encima del objetivo el DRC frena (clamp -0,5 %).
        let expected_full = dt_scale * 0.995;
        assert!((startup_ratio(6_400, 3_200, dt_scale, true) - expected_full).abs() < 1e-12);
    }

    #[test]
    fn primed_after_push_sticks_once_queued_reaches_target() {
        // Objetivo del anillo real: `drc_target(6400) = 3200`.
        let target = drc_target(RING_CAPACITY_FRAMES);
        assert_eq!(target, 3_200);
        assert!(!primed_after_push(false, 0, target));
        assert!(!primed_after_push(false, 1_600, target));
        assert!(!primed_after_push(false, 3_199, target));
        assert!(primed_after_push(false, 3_200, target));
        assert!(primed_after_push(false, 6_400, target));
        // Pegajosa: una vez primed no vuelve a false aunque el nivel
        // baje a 0 dentro de la sesión (el reset es `start_audio`).
        assert!(primed_after_push(true, 0, target));
        assert!(primed_after_push(true, 3_199, target));
        // Genérico sobre otro objetivo.
        assert!(!primed_after_push(false, 99, 100));
        assert!(primed_after_push(false, 100, 100));
    }

    #[test]
    fn resample_push_impl_without_primed_applies_only_dt_scale() {
        // Vía interna de la sesión: anillo vacío y sin primed, el
        // resampler queda en `dt_scale` pelado (sin el +0,5 % DRC).
        let ring = Ring::new(RING_CAPACITY_FRAMES);
        let mut resampler = Resampler::new(48_000.0, OUTPUT_HZ as f64);
        let dt_scale = 1.0098;
        let src: Vec<i16> = (0..512).flat_map(|i| [i as i16, i as i16]).collect();
        resample_and_push_impl(&ring, &mut resampler, &src, 20, dt_scale, false);
        assert!(
            (resampler.ratio() - dt_scale).abs() < 1e-12,
            "sin primed ratio={}",
            resampler.ratio()
        );
        // Vía pública histórica (`primed = true` por defecto): con el
        // anillo recién llenado por debajo del objetivo el DRC empuja.
        let ring = Ring::new(RING_CAPACITY_FRAMES);
        let mut resampler = Resampler::new(48_000.0, OUTPUT_HZ as f64);
        resample_and_push(&ring, &mut resampler, &src, 20, dt_scale);
        assert!(
            (resampler.ratio() - dt_scale * 1.005).abs() < 1e-12,
            "vía pública primed ratio={}",
            resampler.ratio()
        );
    }

    #[test]
    fn pcm_candidates_put_the_bt_route_first() {
        let bt = "bluealsa:DEV=AA:BB:CC:DD:EE:FF,PROFILE=a2dp";
        let with_bt = pcm_candidates(Some(bt));
        assert_eq!(with_bt[0], bt);
        assert_eq!(with_bt[1..], DEVICES);
        assert_eq!(pcm_candidates(None), DEVICES.to_vec());
        assert_eq!(pcm_candidates(Some("")), DEVICES.to_vec());
    }

    #[test]
    fn ring_preserves_stereo_order_and_reports_xruns() {
        let ring = Ring::new(4);
        ring.push(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        assert_eq!(ring.queued_frames(), 4);
        assert_eq!(ring.overruns(), 2);
        let mut out = [0i16; 8];
        ring.fill(&mut out);
        assert_eq!(out, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(ring.queued_frames(), 0);
        ring.fill(&mut out);
        assert_eq!(out, [0i16; 8]);
        assert_eq!(ring.underruns(), 8);
    }

    #[test]
    fn resampler_keeps_rate_and_applies_drc() {
        let mut resampler = Resampler::new(59_720.0, OUTPUT_HZ as f64);
        assert!((resampler.ratio() - 1.0).abs() < 1e-12);
        resampler.set_ratio(1.005);
        assert!((resampler.ratio() - 1.005).abs() < 1e-12);
        let src: Vec<i16> = (0..512).flat_map(|i| [i as i16, i as i16]).collect();
        let mut out = Vec::new();
        resampler.process(&src, &mut out);
        assert!(out.len() > 512);
        assert_eq!(out.len() % CHANNELS, 0);
    }

    #[test]
    fn resampler_shapes_per_quality_level() {
        // Low: lineal sin taps; Medium 16/64; High 32/128; Max 48/256.
        let low = Resampler::with_quality(48_000.0, 48_000.0, 0);
        assert_eq!(low.quality(), 0);
        assert!(low.is_linear());
        assert_eq!(low.taps(), 0);
        assert_eq!(low.phases(), 0);
        let medium = Resampler::with_quality(48_000.0, 48_000.0, 1);
        assert_eq!((medium.taps(), medium.phases()), (16, 64));
        let high = Resampler::with_quality(48_000.0, 48_000.0, 2);
        assert_eq!((high.taps(), high.phases()), (32, 128));
        let max = Resampler::with_quality(48_000.0, 48_000.0, 3);
        assert_eq!((max.taps(), max.phases()), (48, 256));
        // `new` conserva el Max histórico; >3 clampea a Max.
        assert_eq!(Resampler::new(48_000.0, 48_000.0).quality(), 3);
        assert_eq!(Resampler::with_quality(48_000.0, 48_000.0, 99).quality(), 3);
    }

    #[test]
    fn resampler_every_quality_keeps_output_rate() {
        // Con ratio 1 y ratio != 1 (DRC), cada calidad conserva la tasa:
        // la salida de un bloque grande se acerca a in/(src/dst*ratio^-1)
        // salvo el transitorio de borde (<= taps o un par lineal).
        let input_frames = 8192usize;
        let src: Vec<i16> = (0..input_frames)
            .flat_map(|i| [(i % 997) as i16, (i % 991) as i16])
            .collect();
        for quality in 0..=3u8 {
            for (src_hz, ratio) in [(48_000.0f64, 1.0f64), (44_100.0, 1.0), (44_100.0, 1.005)] {
                let mut r = Resampler::with_quality(src_hz, OUTPUT_HZ as f64, quality);
                r.set_ratio(ratio);
                let mut out = Vec::new();
                r.process(&src, &mut out);
                assert_eq!(out.len() % CHANNELS, 0, "q={quality} stereo");
                let expected = input_frames as f64 * (OUTPUT_HZ as f64 / src_hz) * ratio;
                let got = (out.len() / CHANNELS) as f64;
                let tol = (r.taps().max(2) + 4) as f64;
                assert!(
                    (got - expected).abs() <= tol,
                    "q={quality} src={src_hz} ratio={ratio}: got {got} expected {expected} tol {tol}"
                );
                assert!((r.ratio() - ratio).abs() < 1e-9, "q={quality} ratio");
            }
        }
    }

    #[test]
    fn resampler_linear_low_interpolates_between_samples() {
        // src a mitad de tasa que dst: la salida lineal promedia vecinos.
        let mut r = Resampler::with_quality(24_000.0, 48_000.0, 0);
        let src: Vec<i16> = [0i16, 1000, 0, 1000, 0, 1000, 0, 1000]
            .iter()
            .flat_map(|&v| [v, v])
            .collect();
        let mut out = Vec::new();
        r.process(&src, &mut out);
        // 8 frames de entrada -> ~15 de salida (interpola el punto medio).
        assert!(out.len() / CHANNELS >= 13 && out.len() / CHANNELS <= 16);
        // El punto medio entre 0 y 1000 es 500 (solo posible lineal).
        assert!(
            out.contains(&500),
            "salida lineal debe contener 500: {out:?}"
        );
    }

    #[test]
    fn digital_path_keeps_unity_scale() {
        let mut samples = [100i16, -200, i16::MAX, i16::MIN];
        clamp_samples(&mut samples);
        assert_eq!(samples, [100, -200, i16::MAX, i16::MIN]);
    }

    #[test]
    fn join_with_timeout_bounds_a_blocked_thread() {
        // Hilo simulado detenido en una espera sin fin (como un
        // `snd_pcm_writei` atascado): el cierre acotado retorna dentro
        // del timeout en vez de bloquear para siempre.
        let (tx, rx) = mpsc::channel::<()>();
        let blocked = thread::spawn(move || {
            let _ = rx.recv();
        });
        let start = Instant::now();
        assert!(!join_with_timeout(blocked, Duration::from_millis(50)));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "close acotado debe retornar muy por debajo de 2 s"
        );
        drop(tx); // libera al hilo simulado y al watcher desacoplado
    }

    #[test]
    fn join_with_timeout_succeeds_for_a_finished_thread() {
        let done = thread::spawn(|| {});
        assert!(join_with_timeout(done, Duration::from_secs(1)));
    }

    static STUB_DROPS: AtomicU64 = AtomicU64::new(0);
    static STUB_CLOSES: AtomicU64 = AtomicU64::new(0);

    unsafe extern "C" fn stub_pcm_drop(_pcm: *mut c_void) -> c_int {
        STUB_DROPS.fetch_add(1, Ordering::Relaxed);
        0
    }

    unsafe extern "C" fn stub_pcm_close(_pcm: *mut c_void) -> c_int {
        STUB_CLOSES.fetch_add(1, Ordering::Relaxed);
        0
    }

    #[test]
    fn pcm_slot_drop_then_release_clears_the_handle() {
        // Sin ALSA: stubs cuentan las llamadas. El drop externo (hilo
        // principal) no cierra; el release del hilo dueño hace
        // drop+close y limpia el slot para drops posteriores.
        let drops0 = STUB_DROPS.load(Ordering::Relaxed);
        let closes0 = STUB_CLOSES.load(Ordering::Relaxed);
        let slot = PcmSlot::new();
        let fake = 0x1234usize as *mut c_void;
        slot.set(fake, stub_pcm_drop);
        slot.drop_pcm();
        assert_eq!(STUB_DROPS.load(Ordering::Relaxed), drops0 + 1);
        assert_eq!(STUB_CLOSES.load(Ordering::Relaxed), closes0);
        slot.release_pcm(fake, stub_pcm_drop, stub_pcm_close);
        assert_eq!(STUB_DROPS.load(Ordering::Relaxed), drops0 + 2);
        assert_eq!(STUB_CLOSES.load(Ordering::Relaxed), closes0 + 1);
        slot.drop_pcm();
        assert_eq!(
            STUB_DROPS.load(Ordering::Relaxed),
            drops0 + 2,
            "tras release el slot ya no debe llamar a drop"
        );
    }

    #[test]
    fn sink_close_without_open_returns_immediately() {
        let mut sink = Sink::new();
        let start = Instant::now();
        sink.close();
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}
