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
const LATENCY_US: c_uint = 40_000;
const RELEASE_AFTER: Duration = Duration::from_secs(3);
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

pub fn drc_target(capacity_frames: usize) -> usize {
    capacity_frames / 2
}

const TAPS: usize = 48;
const HALF: usize = TAPS / 2;
const PHASES: usize = 256;
const CUTOFF: f64 = 22_000.0 / 24_000.0;
const BETA: f64 = 7.0;

/// Resampler sinc policifásico (48 taps, 256 fases, ventana Kaiser).
pub struct Resampler {
    step: f64,
    scaled: f64,
    pos: f64,
    kernel: Vec<f32>,
    history: Vec<f32>,
}

impl Resampler {
    pub fn new(src_hz: f64, dst_hz: f64) -> Self {
        let usable = |hz: f64| hz.is_finite() && hz > 0.0;
        let step = if usable(src_hz) && usable(dst_hz) {
            src_hz / dst_hz
        } else {
            1.0
        };
        Self {
            step,
            scaled: step,
            pos: HALF as f64,
            kernel: kernel(CUTOFF * (1.0 / step).min(1.0)),
            history: vec![0.0; TAPS * 2],
        }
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
        let frames = self.history.len() / 2;
        while self.pos + (HALF as f64) < frames as f64 {
            let i = self.pos as usize;
            let at = (self.pos - i as f64) * PHASES as f64;
            let phase = at as usize;
            let blend = (at - phase as f64) as f32;
            let a = &self.kernel[phase * TAPS..(phase + 1) * TAPS];
            let b = &self.kernel[(phase + 1) * TAPS..(phase + 2) * TAPS];
            let window = &self.history[(i + 1 - HALF) * 2..(i + 1 + HALF) * 2];
            let (mut left, mut right) = (0.0f32, 0.0f32);
            for tap in 0..TAPS {
                let weight = a[tap] + (b[tap] - a[tap]) * blend;
                left += window[tap * 2] * weight;
                right += window[tap * 2 + 1] * weight;
            }
            out.push(left.round().clamp(-32768.0, 32767.0) as i16);
            out.push(right.round().clamp(-32768.0, 32767.0) as i16);
            self.pos += self.scaled;
        }
        let drop = self.pos as usize + 1 - HALF;
        self.history.drain(..drop * 2);
        self.pos -= drop as f64;
    }
}

/// Resamplea y empuja al ring con DRC. `dt_scale` compensa la diferencia
/// entre el periodo real de present (vsync) y el periodo nominal del core
/// (ej. 60Hz panel vs 59.7275Hz GBA).
pub fn resample_and_push(
    ring: &Ring,
    resampler: &mut Resampler,
    src: &[i16],
    _volume: u8,
    dt_scale: f64,
) {
    let scale = if dt_scale.is_finite() && dt_scale > 0.5 && dt_scale < 2.0 {
        dt_scale
    } else {
        1.0
    };
    resampler
        .set_ratio(drc_ratio(ring.queued_frames(), drc_target(ring.capacity_frames())) * scale);
    let mut out = Vec::with_capacity(src.len() + TAPS * CHANNELS);
    resampler.process(src, &mut out);
    clamp_samples(&mut out);
    ring.push(&out);
}

/// Mantiene escala digital limpia 1:1. El volumen 0..20 se controla solo por
/// el mixer hardware ALSA; aquí solo aseguramos rango i16 válido.
pub fn clamp_samples(samples: &mut [i16]) {
    for sample in samples.iter_mut() {
        *sample = (*sample).clamp(i16::MIN, i16::MAX);
    }
}

fn kernel(cutoff: f64) -> Vec<f32> {
    let mut k = vec![0.0f32; (PHASES + 1) * TAPS];
    for phase in 0..=PHASES {
        let frac = phase as f64 / PHASES as f64;
        let row = &mut k[phase * TAPS..(phase + 1) * TAPS];
        let mut taps = [0.0f64; TAPS];
        let mut sum = 0.0;
        for (tap, slot) in taps.iter_mut().enumerate() {
            let x = tap as f64 + 1.0 - HALF as f64 - frac;
            let window = bessel_i0(BETA * (1.0 - (x / HALF as f64).powi(2)).max(0.0).sqrt())
                / bessel_i0(BETA);
            *slot = cutoff * sinc(cutoff * x) * window;
            sum += *slot;
        }
        for (dst, tap) in row.iter_mut().zip(taps) {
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

struct Silence {
    heard: Duration,
    after: Duration,
}

impl Silence {
    fn quiet(after: Duration) -> Self {
        Self {
            heard: after,
            after,
        }
    }

    fn hear(&mut self, samples: &[i16], span: Duration) -> bool {
        if samples.iter().all(|&s| s == 0) {
            self.heard = self.heard.saturating_add(span);
        } else {
            self.heard = Duration::ZERO;
        }
        self.heard < self.after
    }
}

struct Playback {
    alsa: Alsa,
    pcm: Option<*mut c_void>,
    rate: u32,
    failing: bool,
    bt_pcm: Option<String>,
}

fn play(ring: &Ring, rate: u32, bt_pcm: Option<String>) -> Result<Playback, AudioError> {
    let alsa = Alsa::load()?;
    ring.clear();
    Ok(Playback {
        alsa,
        pcm: None,
        rate,
        failing: false,
        bt_pcm,
    })
}

impl Playback {
    fn run(&mut self, ring: &Ring, stop: &AtomicBool) {
        let mut buf = vec![0i16; PERIOD_FRAMES * CHANNELS];
        let span = Duration::from_secs_f64(PERIOD_FRAMES as f64 / self.rate as f64);
        let mut silence = Silence::quiet(RELEASE_AFTER);
        let mut next = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            ring.fill(&mut buf);
            let hold = silence.hear(&buf, span);
            match (self.pcm, hold) {
                (None, true) => match self.alsa.open_pcm(self.rate, self.bt_pcm.as_deref()) {
                    Ok(pcm) => {
                        self.pcm = Some(pcm);
                        self.failing = false;
                    }
                    Err(e) => {
                        if !self.failing {
                            eprintln!("start-player: audio: {e}, reintentando");
                            self.failing = true;
                        }
                    }
                },
                (Some(_), false) => self.release(),
                _ => {}
            }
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
            unsafe {
                (self.alsa.drop)(pcm);
                (self.alsa.close)(pcm);
            }
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.release();
    }
}

/// Sumidero ALSA: el PCM se abre perezosamente cuando llega sonido.
pub struct Sink {
    ring: Arc<Ring>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    bt_pcm: Option<String>,
}

impl Sink {
    pub fn new() -> Self {
        Self {
            ring: Arc::new(Ring::new(OUTPUT_HZ as usize * 8 / 60)),
            stop: Arc::new(AtomicBool::new(false)),
            join: None,
            bt_pcm: None,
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
        let flag = Arc::new(AtomicBool::new(false));
        let stop = flag.clone();
        let (tx, rx) = mpsc::channel();
        let join = thread::Builder::new()
            .name("start-audio".into())
            .spawn(move || match play(&ring, rate, bt_pcm) {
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
        if let Some(join) = self.join.take() {
            let _ = join.join();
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
    fn digital_path_keeps_unity_scale() {
        let mut samples = [100i16, -200, i16::MAX, i16::MIN];
        clamp_samples(&mut samples);
        assert_eq!(samples, [100, -200, i16::MAX, i16::MIN]);
    }
}

pub fn resample_and_push_level(
    ring: &Ring,
    resampler: &mut Resampler,
    level: &mut crate::drc::Level,
    src: &[i16],
    dt: f64,
    dt_scale: f64,
) {
    let _ = level.push(dt, ring.queued_frames(), drc_target(ring.capacity_frames()));
    resample_and_push(ring, resampler, src, 20, dt_scale);
}
