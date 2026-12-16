//! Hilo `start-emu`: bucle del core, ritmo de frames y estado compartido.
//!
//! El hilo del core es el único que llama a `retro_run`. La sesión pública
//! envía comandos por `mpsc` y lee el último frame ya escalado a 720×480 desde
//! un `Mutex` compartido; así el menú puede congelar la imagen sin detener ni
//! descargar el core prematuramente.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use start_gfx::Framebuffer;

use crate::core::{ButtonMask, RetroCore};
use crate::host::LibretroCore;
use crate::persist::Store;
use crate::video::blit_nearest;
use crate::{PlayerError, PlayerResult};

/// Comandos acceptados por el hilo del emulador.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmuCommand {
    Resume,
    Pause,
    SaveSlot(u8),
    LoadSlot(u8),
    Restart,
    Quit,
}

/// Estado que comparten el hilo del core y el hilo que presenta imágenes.
#[derive(Clone)]
pub struct Shared {
    frame: Arc<Mutex<Framebuffer>>,
    seq: Arc<AtomicU64>,
    paused: Arc<AtomicBool>,
}

impl Default for Shared {
    fn default() -> Self {
        Self::new(720, 480)
    }
}

impl Shared {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            frame: Arc::new(Mutex::new(Framebuffer::new(width, height))),
            seq: Arc::new(AtomicU64::new(0)),
            paused: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Copia del último frame compuesto. El menú dibuja sobre esta copia para
    /// no acumular velos ni texto superpuesto sobre la imagen del juego.
    pub fn frame(&self) -> Framebuffer {
        self.frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn sequence(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn publish(&self, pixels: &[u32], width: u32, height: u32, aspect: f32) {
        let mut out = self
            .frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        blit_nearest(pixels, width, height, aspect, &mut out);
        drop(out);
        self.seq.fetch_add(1, Ordering::Release);
    }
}

/// Relación de aspecto de visualización que reporta el core para la
/// miniatura (la misma del gameplay); fallback a los píxeles cuadrados
/// del buffer si el core no declara una válida.
fn capture_aspect(core: &impl RetroCore, width: u32, height: u32) -> f32 {
    let aspect = core.geometry().aspect_ratio;
    if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else if height > 0 {
        width as f32 / height as f32
    } else {
        4.0 / 3.0
    }
}

/// Guarda un slot con miniatura del frame que tiene el core en este instante.
pub fn save_slot(core: &mut impl RetroCore, store: &Store, slot: u8) -> PlayerResult<()> {
    save_slot_with_thumbnail(core, store, slot, None)
}

/// Como [`save_slot`] pero con la miniatura ya compuesta por la sesión
/// (gameplay tal como se ve en pantalla, sin menú ni píldoras OSD). Sin
/// frame compuesto (`None`) se captura el buffer crudo del core con su
/// aspecto declarado: el fallback para rutas sin composición disponible
/// (p. ej. el hilo `start-emu` en tests headless).
pub fn save_slot_with_thumbnail(
    core: &mut impl RetroCore,
    store: &Store,
    slot: u8,
    thumbnail: Option<(Vec<u32>, u32, u32, f32)>,
) -> PlayerResult<()> {
    let state = core.serialize()?;
    let (pixels, width, height, aspect) = match thumbnail {
        Some(frame) => frame,
        None => {
            let (pixels, width, height) = {
                let (pixels, width, height) = core.video();
                (pixels.to_vec(), width, height)
            };
            let aspect = capture_aspect(core, width, height);
            (pixels, width, height, aspect)
        }
    };
    store.save_state_with_thumb(slot, &state, &pixels, width, height, aspect)?;
    Ok(())
}

/// Guarda la SRAM (`.sav`) primero y de forma independiente, y después
/// `resume.state`. Los fallos se acumulan para que un problema en la miniatura
/// no descarte un guardado correcto ni impida intentar el resto de archivos.
/// Al terminar sincroniza cada directorio afectado una sola vez
/// (`Store::sync_resume_dirs`); la ruta de salida M+Y usa la variante
/// diferida para compartir ese sync final con la limpieza de marcadores.
pub fn save_resume(core: &mut impl RetroCore, store: &Store) -> PlayerResult<()> {
    save_resume_inner(core, store, false, None)
}

/// Como [`save_resume`] pero SIN sincronizar los directorios al terminar:
/// cada archivo ya quedó atómico (`sync_data` + `rename`); quien llama
/// ejecuta el sync_dir único final tras escribir todo y limpiar los
/// marcadores de auto-resume (`Store::sync_resume_dirs`). `chord_at` es
/// el instante del acorde M+Y para las marcas `exit+<ms>` por subpaso.
/// Solo tests: la salida real captura con [`capture_resume`] y escribe
/// en segundo plano con [`write_captured_resume`].
#[cfg(test)]
pub(crate) fn save_resume_deferred_dir_sync(
    core: &mut impl RetroCore,
    store: &Store,
    chord_at: Option<Instant>,
) -> PlayerResult<()> {
    save_resume_inner(core, store, true, chord_at)
}

/// Estado capturado en RAM al salir: lo único que necesita al core vivo.
/// La escritura a disco (`write_captured_resume`) ya no toca el core y
/// puede correr en un hilo trabajador tras devolver el control a la UI.
pub(crate) struct CapturedResume {
    pub sram: Option<Vec<u8>>,
    /// Memoria RTC del core (`None` si no expone RTC); se escribe y
    /// recarga con la misma disciplina que la SRAM.
    pub rtc: Option<Vec<u8>>,
    pub state: Result<Vec<u8>, String>,
    pub thumbnail: (Vec<u32>, u32, u32, f32),
}

fn resume_log_mark(chord_at: Option<Instant>, label: &str) {
    if let Some(origin) = chord_at {
        eprintln!(
            "start-player: exit+{}ms {}",
            origin.elapsed().as_millis(),
            label
        );
    }
}

/// Captura síncrona (core vivo): SRAM y `serialize()` a RAM más el frame
/// de la miniatura. La marca `serialize completada` solo sale si la
/// serialización tuvo éxito, como en la ruta síncrona clásica.
pub(crate) fn capture_resume(
    core: &mut impl RetroCore,
    chord_at: Option<Instant>,
    thumbnail_override: Option<(Vec<u32>, u32, u32, f32)>,
) -> CapturedResume {
    let sram = core.save_ram();
    let rtc = core.save_rtc();
    let state = core.serialize().map_err(|error| error.to_string());
    if state.is_ok() {
        resume_log_mark(chord_at, "serialize completada");
    }
    let thumbnail = match thumbnail_override {
        Some(frame) => frame,
        None => {
            let (pixels, width, height) = {
                let (pixels, width, height) = core.video();
                (pixels.to_vec(), width, height)
            };
            let aspect = capture_aspect(core, width, height);
            (pixels, width, height, aspect)
        }
    };
    CapturedResume {
        sram,
        rtc,
        state,
        thumbnail,
    }
}

/// Escribe un `CapturedResume` en disco: SRAM, `.state` y miniatura con
/// la misma atomicidad por archivo de siempre (`sync_data` + `rename`).
/// No toca el core: seguro en un hilo trabajador.
pub(crate) fn write_captured_resume(
    captured: CapturedResume,
    store: &Store,
    defer_dir_sync: bool,
    chord_at: Option<Instant>,
) -> PlayerResult<()> {
    let mut failures: Vec<String> = Vec::new();
    let mut sram_saved = false;

    // SRAM primero: es el guardado canónico e independiente del estado.
    if let Some(sram) = captured.sram.as_deref() {
        let sram_path = store.sram_path();
        let result = if defer_dir_sync {
            store.save_sram_deferred_dir_sync(sram)
        } else {
            store.save_sram(sram)
        };
        match result {
            Ok(()) => {
                sram_saved = true;
                match std::fs::metadata(&sram_path) {
                    Ok(m) => eprintln!(
                        "start-player: auto-resume sram saved ({} bytes) path={} disk_bytes={}",
                        sram.len(),
                        sram_path.display(),
                        m.len()
                    ),
                    Err(e) => eprintln!(
                        "start-player: auto-resume sram saved but metadata failed path={}: {e}",
                        sram_path.display()
                    ),
                }
            }
            Err(e) => {
                eprintln!(
                    "start-player: auto-resume sram save failed path={}: {e}",
                    sram_path.display()
                );
                failures.push(format!(".sav: {e}"));
            }
        }
    }
    if sram_saved {
        resume_log_mark(chord_at, "sram guardada (.sav)");
    }

    // RTC junto a la SRAM: mismo patrón (independiente, errores a la
    // lista sin abortar el resto del guardado).
    if let Some(rtc) = captured.rtc.as_deref() {
        let rtc_result = if defer_dir_sync {
            store.save_rtc_deferred_dir_sync(rtc)
        } else {
            store.save_rtc(rtc)
        };
        match rtc_result {
            Ok(()) => resume_log_mark(chord_at, "rtc saved (.rtc)"),
            Err(e) => {
                eprintln!(
                    "start-player: auto-resume rtc save failed path={}: {e}",
                    store.rtc_path().display()
                );
                failures.push(format!(".rtc: {e}"));
            }
        }
    }

    let state = match captured.state {
        Ok(state) => state,
        Err(error) => {
            failures.push(format!("serialize: {error}"));
            if !defer_dir_sync {
                // La SRAM pudo renombrarse ya: su directorio se sincroniza
                // aquí antes de salir por error (ruta diferida: el caller
                // lo hace en su sync final único).
                store.sync_resume_dirs(None);
            }
            return Err(io::Error::other(failures.join("; ")).into());
        }
    };
    let mut state_saved = false;
    let resume_path = store.state_path(0);
    let state_result = if defer_dir_sync {
        store.save_state_deferred_dir_sync(0, &state)
    } else {
        store.save_state(0, &state)
    };
    match state_result {
        Ok(()) => {
            state_saved = true;
            match std::fs::metadata(&resume_path) {
                Ok(m) => eprintln!(
                    "start-player: auto-resume saved ({} bytes) path={} disk_bytes={}",
                    state.len(),
                    resume_path.display(),
                    m.len()
                ),
                Err(e) => eprintln!(
                    "start-player: auto-resume saved but metadata failed path={}: {e}",
                    resume_path.display()
                ),
            }
        }
        Err(e) => {
            eprintln!(
                "start-player: auto-resume state save failed path={}: {e}",
                resume_path.display()
            );
            failures.push(format!("resume.state: {e}"));
        }
    }
    if state_saved {
        resume_log_mark(chord_at, "resume.state guardado");
    }

    let (pixels, width, height, aspect) = captured.thumbnail;
    let thumb_result = if defer_dir_sync {
        store.save_thumb_deferred_dir_sync(0, &pixels, width, height, aspect)
    } else {
        store.save_thumb(0, &pixels, width, height, aspect)
    };
    match thumb_result {
        Ok(()) => resume_log_mark(chord_at, "miniatura guardada"),
        Err(error) => {
            eprintln!(
                "start-player: auto-resume thumbnail failed (non-fatal) path={}: {error}",
                store.thumb_path(0).display()
            );
            resume_log_mark(chord_at, "miniatura falló (no fatal)");
        }
    }

    if !defer_dir_sync {
        store.sync_resume_dirs(None);
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(failures.join("; ")).into())
    }
}

fn save_resume_inner(
    core: &mut impl RetroCore,
    store: &Store,
    defer_dir_sync: bool,
    chord_at: Option<Instant>,
) -> PlayerResult<()> {
    let captured = capture_resume(core, chord_at, None);
    write_captured_resume(captured, store, defer_dir_sync, chord_at)
}

/// Carga un slot; devuelve `false` si no existe o el core lo rechaza.
pub fn load_slot(core: &mut impl RetroCore, store: &Store, slot: u8) -> bool {
    let path = store.state_path(slot);
    let Some(state) = store.load_state(slot) else {
        if slot == 0 {
            eprintln!(
                "start-player: auto-resume not found path={}",
                path.display()
            );
        }
        return false;
    };
    match core.unserialize(&state) {
        Ok(()) => {
            if slot == 0 {
                eprintln!(
                    "start-player: auto-resume loaded ({} bytes) path={}",
                    state.len(),
                    path.display()
                );
            }
            true
        }
        Err(error) => {
            eprintln!(
                "start-player: slot {slot} load failed ({} bytes) path={}: {error}",
                state.len(),
                path.display()
            );
            false
        }
    }
}

/// Duración de un frame a partir de los `av_info` del core.
pub fn frame_duration(fps: f64) -> Duration {
    if fps.is_finite() && fps > 1.0 && fps < 1_000.0 {
        Duration::from_secs_f64(1.0 / fps)
    } else {
        Duration::from_millis(1_000 / 60)
    }
}

fn drain_commands(
    rx: &Receiver<EmuCommand>,
    core: &mut LibretroCore,
    store: &Store,
    shared: &Shared,
) -> bool {
    loop {
        match rx.try_recv() {
            Ok(EmuCommand::Resume) => shared.paused.store(false, Ordering::Release),
            Ok(EmuCommand::Pause) => shared.paused.store(true, Ordering::Release),
            Ok(EmuCommand::SaveSlot(slot)) => {
                if let Err(error) = save_slot(core, store, slot) {
                    eprintln!("start-player: no se pudo guardar el slot {slot}: {error}");
                }
            }
            Ok(EmuCommand::LoadSlot(slot)) => {
                if load_slot(core, store, slot) {
                    core.audio_sink().ring().clear();
                }
            }
            Ok(EmuCommand::Restart) => {
                core.reset();
                core.audio_sink().ring().clear();
                if let Err(error) = store.delete_slot(0) {
                    eprintln!("start-player: no se pudo borrar resume.state: {error}");
                }
            }
            Ok(EmuCommand::Quit) => return false,
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => return false,
        }
    }
}

/// Manejador del hilo `start-emu`. Al caer, envía `Quit` y espera a que el
/// core guarde el estado automático antes de descargarse.
pub struct Emu {
    tx: Sender<EmuCommand>,
    thread: Option<JoinHandle<PlayerResult<()>>>,
    shared: Shared,
    mask: Arc<AtomicU16>,
    volume: Arc<AtomicU8>,
}

impl Emu {
    pub fn spawn(
        mut core: LibretroCore,
        store: Store,
        shared: Shared,
        mask: Arc<AtomicU16>,
        volume: Arc<AtomicU8>,
    ) -> PlayerResult<Self> {
        let (tx, rx) = mpsc::channel();
        let thread_shared = shared.clone();
        let thread_mask = mask.clone();
        let thread_volume = volume.clone();
        let thread = thread::Builder::new()
            .name("start-emu".to_owned())
            .spawn(move || {
                // Recolocarse a sí mismo sobre todos los CPUs online antes
                // del primer `retro_run`: este hilo nace con la máscara
                // confinada a un solo CPU del hilo principal que lo crea, y
                // los hilos auxiliares del core (dynarec, GPU) creados
                // dentro de `retro_run` heredan esa máscara. Confinados se
                // serializaban en ese núcleo (RUN de pcsx_rearmed al límite
                // incluso a 1512 MHz); con la máscara ancha Linux los
                // reparte como en NextUI/minarch.
                #[cfg(target_os = "linux")]
                crate::cpus::place_current_on_all_cpus("start-emu");
                while drain_commands(&rx, &mut core, &store, &thread_shared) {
                    if thread_shared.paused() {
                        thread::sleep(Duration::from_millis(8));
                        continue;
                    }

                    let bits = thread_mask.load(Ordering::Relaxed);
                    let input = ButtonMask(bits);
                    core.set_input(0, input);
                    core.run_frame(input);
                    core.pump_audio(thread_volume.load(Ordering::Relaxed), 1.0);

                    let (pixels, width, height) = core.video();
                    let aspect = core.geometry().aspect_ratio;
                    thread_shared.publish(pixels, width, height, aspect);
                }

                save_resume(&mut core, &store)
            })
            .map_err(|error| {
                PlayerError::Thread(format!("no se pudo crear el hilo start-emu: {error}"))
            })?;

        Ok(Self {
            tx,
            thread: Some(thread),
            shared,
            mask,
            volume,
        })
    }

    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    pub fn send(&mut self, command: EmuCommand) -> PlayerResult<()> {
        self.tx
            .send(command)
            .map_err(|_| PlayerError::Thread("el hilo ya terminó".to_owned()))
    }

    pub fn set_input(&self, mask: ButtonMask) {
        self.mask.store(mask.0, Ordering::Relaxed);
    }

    pub fn set_volume(&self, volume: u8) {
        self.volume.store(volume, Ordering::Relaxed);
    }

    /// Termina el bucle y espera a que se persista el estado automático.
    pub fn wait(mut self) -> PlayerResult<()> {
        self.send(EmuCommand::Quit)?;
        let thread = self
            .thread
            .take()
            .ok_or_else(|| PlayerError::Thread("hilo ya detenido".to_owned()))?;
        thread
            .join()
            .map_err(|_| PlayerError::Thread("panic en start-emu".to_owned()))?
    }
}

impl Drop for Emu {
    fn drop(&mut self) {
        let _ = self.send(EmuCommand::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{AvInfo, Geometry};
    use std::path::Path;

    struct MockCore {
        state: Vec<u8>,
        reset: bool,
        frame: Vec<u32>,
        frame_w: u32,
        frame_h: u32,
        serialize_calls: u32,
        save_ram_calls: u32,
        /// Memoria RTC simulada; vacía = core sin RTC (tamaño cero).
        rtc: Vec<u8>,
    }

    impl MockCore {
        fn new(state: Vec<u8>) -> Self {
            Self {
                state,
                reset: false,
                frame: Vec::new(),
                frame_w: 0,
                frame_h: 0,
                serialize_calls: 0,
                save_ram_calls: 0,
                rtc: Vec::new(),
            }
        }

        fn with_frame(state: Vec<u8>, frame: Vec<u32>, width: u32, height: u32) -> Self {
            Self {
                frame_w: width,
                frame_h: height,
                frame,
                ..Self::new(state)
            }
        }
    }

    impl RetroCore for MockCore {
        fn load(&mut self, _rom: &Path) -> Result<(), crate::core::CoreError> {
            Ok(())
        }
        fn reset(&mut self) {
            self.reset = true;
        }
        fn run_frame(&mut self, _input: ButtonMask) {}
        fn set_input(&mut self, _port: u8, _input: ButtonMask) {}
        fn set_option(&mut self, _key: &str, _value: &str) {}
        fn video(&self) -> (&[u32], u32, u32) {
            (&self.frame, self.frame_w, self.frame_h)
        }
        fn geometry(&self) -> Geometry {
            Geometry::default()
        }
        fn av_info(&self) -> AvInfo {
            AvInfo::default()
        }
        fn take_audio(&mut self) -> Vec<i16> {
            Vec::new()
        }
        fn serialize(&mut self) -> Result<Vec<u8>, crate::core::CoreError> {
            self.serialize_calls += 1;
            Ok(self.state.clone())
        }
        fn unserialize(&mut self, state: &[u8]) -> Result<(), crate::core::CoreError> {
            self.state = state.to_vec();
            Ok(())
        }
        fn save_ram(&mut self) -> Option<Vec<u8>> {
            self.save_ram_calls += 1;
            Some(vec![7, 8])
        }
        fn load_save_ram(&mut self, _data: &[u8]) -> Result<(), crate::core::CoreError> {
            Ok(())
        }
        fn save_rtc(&mut self) -> Option<Vec<u8>> {
            if self.rtc.is_empty() {
                None
            } else {
                Some(self.rtc.clone())
            }
        }
        fn load_rtc(&mut self, data: &[u8]) -> Result<(), crate::core::CoreError> {
            self.rtc = data.to_vec();
            Ok(())
        }
    }

    #[test]
    fn frame_duration_falls_back_to_sixty_hz() {
        assert_eq!(frame_duration(59.72), Duration::from_secs_f64(1.0 / 59.72));
        assert_eq!(frame_duration(0.0), Duration::from_millis(16));
        assert_eq!(frame_duration(f64::NAN), Duration::from_millis(16));
    }

    #[test]
    fn resume_and_slot_roundtrip_through_the_store() {
        let root = std::env::temp_dir().join(format!(
            "start-player-emu-{}-{}",
            std::process::id(),
            crate::persist::MAX_SLOTS
        ));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::new(&root, "GB", "Test");
        let mut core = MockCore::new(vec![1, 2, 3]);
        save_slot(&mut core, &store, 3).unwrap();
        core.state.clear();
        assert!(load_slot(&mut core, &store, 3));
        assert_eq!(core.state, vec![1, 2, 3]);
        assert!(!load_slot(&mut core, &store, 9));
        save_resume(&mut core, &store).unwrap();
        assert_eq!(store.load_sram(), Some(vec![7, 8]));
        assert_eq!(store.load_state(0), Some(vec![1, 2, 3]));
        assert!(!core.reset);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rtc_roundtrips_through_store_and_zero_size_is_a_clean_noop() {
        let root = std::env::temp_dir().join(format!(
            "start-player-emu-rtc-{}-{}",
            std::process::id(),
            crate::persist::MAX_SLOTS
        ));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::new(&root, "GBA", "Pokemon Esmeralda");
        // Ida: guardar resume con RTC poblado escribe el hermano `.rtc`.
        let mut core = MockCore::new(vec![1, 2, 3]);
        core.rtc = vec![0x47, 0x11, 0x59, 0x23, 0x12, 0x31];
        save_resume(&mut core, &store).unwrap();
        assert_eq!(
            store.load_rtc(),
            Some(vec![0x47, 0x11, 0x59, 0x23, 0x12, 0x31])
        );
        assert!(store.rtc_path().exists());
        // Vuelta: sesión nueva carga los bytes exactos en el core.
        let mut core2 = MockCore::new(vec![9]);
        let rtc = store.load_rtc().unwrap();
        core2.load_rtc(&rtc).unwrap();
        assert_eq!(core2.rtc, vec![0x47, 0x11, 0x59, 0x23, 0x12, 0x31]);
        // Sin RTC (tamaño cero): ninguno de los dos lados toca disco.
        let store3 = Store::new(&root, "GBA", "Sin Reloj");
        let mut core3 = MockCore::new(vec![5]);
        save_resume(&mut core3, &store3).unwrap();
        assert!(!store3.rtc_path().exists());
        assert_eq!(store3.load_rtc(), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_publishes_a_fresh_sequence() {
        let shared = Shared::new(720, 480);
        assert_eq!(shared.sequence(), 0);
        shared.publish(&[0x00ff0000u32], 1, 1, 0.0);
        assert_eq!(shared.sequence(), 1);
        let frame = shared.frame();
        assert_eq!((frame.width(), frame.height()), (720, 480));
        assert!(frame.pixels().iter().any(|pixel| *pixel != 0));
    }

    #[test]
    fn save_resume_tolerates_thumbnail_failure_without_losing_sram_or_state() {
        // Un fallo al escribir la miniatura (destino ocupado por un
        // directorio: el rename atómico falla) es no fatal: SRAM y estado
        // se guardan una sola vez y no quedan temporales.
        let root = std::env::temp_dir().join(format!(
            "start-player-emu-thumb-fail-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::new(&root, "GB", "ThumbFail");
        std::fs::create_dir_all(store.thumb_path(0)).unwrap();
        let mut core = MockCore::with_frame(vec![4, 5, 6], vec![0x00ff_00ff; 16], 4, 4);

        save_resume(&mut core, &store).unwrap();

        assert_eq!(core.save_ram_calls, 1);
        assert_eq!(core.serialize_calls, 1);
        assert_eq!(store.load_sram(), Some(vec![7, 8]));
        assert_eq!(store.load_state(0), Some(vec![4, 5, 6]));
        assert!(store.thumb_path(0).is_dir());
        let state_dir = store.state_path(0).parent().unwrap().to_path_buf();
        assert!(std::fs::read_dir(&state_dir).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_resume_deferred_dir_sync_writes_sram_state_and_thumbnail() {
        // La ruta diferida (salida M+Y) escribe los tres archivos con la
        // misma atomicidad por archivo; el sync_dir único lo ejecuta el
        // caller después (`sync_resume_dirs`, incl. dir de marcadores).
        let root =
            std::env::temp_dir().join(format!("start-player-emu-deferred-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::new(&root, "GBA", "Deferred");
        let marker_dir = root.join(".system").join("h700");
        std::fs::create_dir_all(&marker_dir).unwrap();
        let mut core = MockCore::with_frame(vec![9, 9, 9], vec![0x0011_2233; 16], 4, 4);

        save_resume_deferred_dir_sync(&mut core, &store, Some(Instant::now())).unwrap();
        store.sync_resume_dirs(Some(&marker_dir));

        assert_eq!(core.serialize_calls, 1);
        assert_eq!(store.load_sram(), Some(vec![7, 8]));
        assert_eq!(store.load_state(0), Some(vec![9, 9, 9]));
        let thumb = store.load_thumb(0).unwrap();
        assert_eq!(
            &thumb[..8],
            &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
