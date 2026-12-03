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
use std::time::Duration;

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

/// Guarda un slot con miniatura del frame que tiene el core en este instante.
pub fn save_slot(core: &mut impl RetroCore, store: &Store, slot: u8) -> PlayerResult<()> {
    let state = core.serialize()?;
    let (pixels, width, height) = {
        let (pixels, width, height) = core.video();
        (pixels.to_vec(), width, height)
    };
    store.save_state_with_thumb(slot, &state, &pixels, width, height)?;
    Ok(())
}

/// Guarda la SRAM (`.sav`) primero y de forma independiente, y después
/// `resume.state`. Los fallos se acumulan para que un problema en la miniatura
/// no descarte un guardado correcto ni impida intentar el resto de archivos.
pub fn save_resume(core: &mut impl RetroCore, store: &Store) -> PlayerResult<()> {
    let mut failures: Vec<String> = Vec::new();

    // SRAM primero: es el guardado canónico y no depende de `serialize()`.
    if let Some(sram) = core.save_ram() {
        let sram_path = store.sram_path();
        match store.save_sram(&sram) {
            Ok(()) => match std::fs::metadata(&sram_path) {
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
            },
            Err(e) => {
                eprintln!(
                    "start-player: auto-resume sram save failed path={}: {e}",
                    sram_path.display()
                );
                failures.push(format!(".sav: {e}"));
            }
        }
    }

    let state = match core.serialize() {
        Ok(state) => state,
        Err(error) => {
            failures.push(format!("serialize: {error}"));
            return Err(io::Error::other(failures.join("; ")).into());
        }
    };
    let resume_path = store.state_path(0);
    match store.save_state(0, &state) {
        Ok(()) => match std::fs::metadata(&resume_path) {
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
        },
        Err(e) => {
            eprintln!(
                "start-player: auto-resume state save failed path={}: {e}",
                resume_path.display()
            );
            failures.push(format!("resume.state: {e}"));
        }
    }

    let (pixels, width, height) = {
        let (pixels, width, height) = core.video();
        (pixels.to_vec(), width, height)
    };
    if let Err(error) = store.save_thumb(0, &pixels, width, height) {
        eprintln!(
            "start-player: auto-resume thumbnail failed (non-fatal) path={}: {error}",
            store.thumb_path(0).display()
        );
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(failures.join("; ")).into())
    }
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
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread_shared = shared.clone();
        let thread_mask = mask.clone();
        let thread_volume = volume.clone();
        let thread = thread::Builder::new()
            .name("start-emu".to_owned())
            .spawn(move || {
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
            .expect("no se pudo crear el hilo start-emu");

        Self {
            tx,
            thread: Some(thread),
            shared,
            mask,
            volume,
        }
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
            (&[], 0, 0)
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
            Ok(self.state.clone())
        }
        fn unserialize(&mut self, state: &[u8]) -> Result<(), crate::core::CoreError> {
            self.state = state.to_vec();
            Ok(())
        }
        fn save_ram(&mut self) -> Option<Vec<u8>> {
            Some(vec![7, 8])
        }
        fn load_save_ram(&mut self, _data: &[u8]) -> Result<(), crate::core::CoreError> {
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
        let mut core = MockCore {
            state: vec![1, 2, 3],
            reset: false,
        };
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
    fn shared_publishes_a_fresh_sequence() {
        let shared = Shared::new(720, 480);
        assert_eq!(shared.sequence(), 0);
        shared.publish(&[0x00ff0000u32], 1, 1, 0.0);
        assert_eq!(shared.sequence(), 1);
        let frame = shared.frame();
        assert_eq!((frame.width(), frame.height()), (720, 480));
        assert!(frame.pixels().iter().any(|pixel| *pixel != 0));
    }
}
