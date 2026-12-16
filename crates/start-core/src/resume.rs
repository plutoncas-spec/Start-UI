use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use crate::saves::safe_name;

/// Ruta canónica de `resume.state` (slot 0), misma convención que
/// `start_player::persist::Store::new(root, system, stem).state_path(0)`.
pub fn resume_state_path(root: impl AsRef<Path>, system: &str, rom: &Path) -> PathBuf {
    let stem = rom
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "game".to_owned());
    root.as_ref()
        .join("States")
        .join(safe_name(system))
        .join(format!("{}.state", safe_name(&stem)))
}

/// Clave de caché para `has_resume`: (raiz_sd, system_tag, stem del ROM).
/// La raíz SD diferencia los directorios de prueba (START_SD) entre sí.
type ResumeCacheKey = (PathBuf, String, String);

/// Entrada de caché: (mtime del archivo, resultado).
type ResumeCacheEntry = (SystemTime, bool);

/// Caché global de resultados de `has_resume` validada por `mtime`.
/// Se invalida cuando el archivo `resume.state` cambia de `mtime`.
fn resume_cache() -> &'static Mutex<std::collections::HashMap<ResumeCacheKey, ResumeCacheEntry>> {
    static CACHE: OnceLock<Mutex<std::collections::HashMap<ResumeCacheKey, ResumeCacheEntry>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Devuelve la raíz SD efectiva usada para resolver `resume.state`.
fn sd_root() -> PathBuf {
    std::env::var_os("START_SD")
        .or_else(|| std::env::var_os("SDCARD_PATH"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard"))
}

/// Invalida la entrada de caché para un juego específico.
/// Se llama tras guardar/cargar partida o borrar un estado.
pub fn invalidate_has_resume(system: &str, rom: &Path) {
    let stem = rom
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "game".to_owned());
    let key = (sd_root(), system.to_string(), safe_name(&stem));
    if let Ok(mut cache) = resume_cache().lock() {
        cache.remove(&key);
    }
}

/// Indica si existe `resume.state` válido (>0 bytes) para ese sistema/ROM.
/// Usa `START_SD`, luego `SDCARD_PATH`, luego `/mnt/sdcard`.
/// Cacheado en memoria con validación por `mtime` para evitar `metadata`
/// repetido al navegar entre juegos/pestañas.
pub fn has_resume(system: &str, rom: &Path) -> bool {
    let stem = rom
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "game".to_owned());
    let root = sd_root();
    let key = (root.clone(), system.to_string(), safe_name(&stem));
    let path = resume_state_path(root, system, rom);

    // Fast path: comprobar caché.
    let cached = resume_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&key).cloned());
    if let Some((cached_mtime, result)) = cached {
        match std::fs::metadata(&path) {
            Ok(meta) => {
                if meta.modified().ok() == Some(cached_mtime) {
                    return result;
                }
            }
            Err(_) => {
                // El archivo desapareció del disco: invalidar la entrada
                // cacheada y responder `false` en lugar del valor antiguo.
                if let Ok(mut cache) = resume_cache().lock() {
                    cache.remove(&key);
                }
                return false;
            }
        }
    }

    // Slow path: leer del sistema de archivos y actualizar caché.
    let result = std::fs::metadata(&path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false);

    if let Ok(meta) = std::fs::metadata(&path) {
        if let Ok(mtime) = meta.modified() {
            if let Ok(mut cache) = resume_cache().lock() {
                cache.insert(key, (mtime, result));
            }
        }
    }

    result
}

/// Borra solo `resume.state` (slot 0) y su `.thumb.png`. Conserva `.sav` y slots 1..=9.
pub fn clear_resume(system: &str, rom: &Path) -> std::io::Result<()> {
    let root = std::env::var_os("START_SD")
        .or_else(|| std::env::var_os("SDCARD_PATH"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard"));
    let state = resume_state_path(root, system, rom);
    let thumb = state.with_extension("thumb.png");
    for path in [state, thumb] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    // Invalidar caché tras borrar.
    invalidate_has_resume(system, rom);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::thread;
    use std::time::Duration;

    /// Serializa las pruebas de este módulo: comparten `START_SD`
    /// (variable de entorno global) y la caché global de `has_resume`,
    /// por lo que en paralelo se pisan entre sí.
    static TEST_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn setup_test_dir() -> (tempfile::TempDir, std::sync::MutexGuard<'static, ()>) {
        let serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        // Establecer START_SD para que las pruebas encuentren el estado en el
        // directorio temporal creado, en lugar de en /mnt/sdcard por defecto.
        std::env::set_var("START_SD", dir.path());
        // `OnceLock` vive mientras el proceso: limpiar cualquier entrada heredada
        // de pruebas anteriores para no contaminar el acierto de caché.
        if let Ok(mut cache) = resume_cache().lock() {
            cache.clear();
        }
        // Crear estructura States/<tag>/
        fs::create_dir_all(dir.path().join("States/GBA")).unwrap();
        (dir, serial)
    }

    #[test]
    fn has_resume_caches_result_and_invalidates_on_mtime_change() {
        let (dir, _serial) = setup_test_dir();
        let rom = Path::new("game.gba");
        let state_path = dir.path().join("States/GBA/game.state");

        // Sin archivo: false
        assert!(!has_resume("GBA", rom));

        // Crear archivo: true
        fs::write(&state_path, b"data").unwrap();
        assert!(has_resume("GBA", rom));

        // Segunda llamada: acierto de caché (no metadata)
        assert!(has_resume("GBA", rom));

        // Borrar archivo: false (caché invalidada por mtime)
        fs::remove_file(&state_path).unwrap();
        invalidate_has_resume("GBA", rom);
        assert!(!has_resume("GBA", rom));
    }

    #[test]
    fn invalidate_has_resume_clears_cache_immediately() {
        let (dir, _serial) = setup_test_dir();
        let rom = Path::new("game.gba");
        let state_path = dir.path().join("States/GBA/game.state");

        fs::write(&state_path, b"data").unwrap();
        assert!(has_resume("GBA", rom));

        // Invalidar sin borrar archivo: la siguiente llamada relee del disco
        invalidate_has_resume("GBA", rom);
        assert!(has_resume("GBA", rom));

        // Ahora borrar y invalidar: false inmediato
        fs::remove_file(&state_path).unwrap();
        invalidate_has_resume("GBA", rom);
        assert!(!has_resume("GBA", rom));
    }

    #[test]
    fn clear_resume_removes_files_and_invalidates_cache() {
        let (dir, _serial) = setup_test_dir();
        let rom = Path::new("game.gba");
        let state_path = dir.path().join("States/GBA/game.state");
        let thumb_path = state_path.with_extension("thumb.png");

        fs::write(&state_path, b"data").unwrap();
        fs::write(&thumb_path, b"thumb").unwrap();
        assert!(has_resume("GBA", rom));

        clear_resume("GBA", rom).unwrap();
        assert!(!state_path.exists());
        assert!(!thumb_path.exists());
        assert!(!has_resume("GBA", rom));
    }

    #[test]
    fn has_resume_uses_safe_name_for_stem() {
        let (dir, _serial) = setup_test_dir();
        // ROM con caracteres especiales en el nombre
        let rom = Path::new("Juego (Europa) [v1.0].gba");
        // El estado debe usar safe_name para el nombre del archivo.
        // safe_name("Juego (Europa) [v1.0]") == "Juego__Europa___v1_0_"
        let state_path = dir.path().join("States/GBA/Juego__Europa___v1_0_.state");

        fs::write(&state_path, b"data").unwrap();
        assert!(has_resume("GBA", rom));

        // clear_resume también debe usar safe_name
        clear_resume("GBA", rom).unwrap();
        assert!(!has_resume("GBA", rom));
    }

    #[test]
    fn has_resume_removes_cache_entry_when_file_deleted_without_manual_invalidate() {
        let (dir, _serial) = setup_test_dir();
        let rom = Path::new("game.gba");
        let state_path = dir.path().join("States/GBA/game.state");

        fs::write(&state_path, b"data").unwrap();
        assert!(has_resume("GBA", rom));

        // Borrar sin invalidar manualmente: `has_resume` debe detectar el
        // `Err` de `metadata`, retirar la clave de la caché y dar `false`.
        fs::remove_file(&state_path).unwrap();
        assert!(!has_resume("GBA", rom));
        let key = (sd_root(), "GBA".to_owned(), safe_name("game"));
        assert!(!resume_cache().lock().unwrap().contains_key(&key));
    }

    #[test]
    fn cache_shared_across_calls_same_key() {
        let (dir, _serial) = setup_test_dir();
        let rom = Path::new("game.gba");
        let state_path = dir.path().join("States/GBA/game.state");

        fs::write(&state_path, b"data").unwrap();
        // Primera llamada popula la caché
        assert!(has_resume("GBA", rom));
        // Segunda llamada usa la caché (no metadata extra)
        assert!(has_resume("GBA", rom));

        // Modificar archivo (cambia mtime) -> cache miss y relectura
        thread::sleep(Duration::from_millis(50));
        fs::write(&state_path, b"new data").unwrap();
        assert!(has_resume("GBA", rom));
    }
}
