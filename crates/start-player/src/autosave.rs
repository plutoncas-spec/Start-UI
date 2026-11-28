//! Guardado en segundo plano para no bloquear el bucle de 60 FPS.
//! La serialización ocurre en el hilo del core; la escritura atómica+sync en worker.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;

pub struct SaveJob {
    pub state_path: PathBuf,
    pub state: Vec<u8>,
    pub sram_path: PathBuf,
    pub sram: Option<Vec<u8>>,
}

pub struct SaveWorker {
    tx: Option<Sender<SaveJob>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl SaveWorker {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<SaveJob>();
        let handle = thread::Builder::new()
            .name("start-autosave".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    if let Err(e) = crate::persist::atomic_write(&job.state_path, &job.state) {
                        eprintln!("start-player: autosave state failed: {e}");
                    }
                    if let Some(sram) = job.sram {
                        if let Err(e) = crate::persist::atomic_write(&job.sram_path, &sram) {
                            eprintln!("start-player: autosave sram failed: {e}");
                        }
                    }
                }
            })
            .expect("spawn autosave");
        Self { tx: Some(tx), handle: Some(handle) }
    }

    pub fn submit(&self, job: SaveJob) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(job);
        }
    }

    /// Espera a que terminen las escrituras en vuelo sin consumir el worker,
    /// para poder reutilizarlo si la acción se cancela.
    pub fn flush(&mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for SaveWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
