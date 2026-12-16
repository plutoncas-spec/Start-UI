//! Escritura atómica compartida y única para todo el proyecto
//! (configuración de la UI, persistencia del player, instalador y
//! opciones): temporal único (PID + secuencia) + `sync` de archivo +
//! `rename` + `sync` del directorio. Los TOML de usuario conservan
//! además el respaldo de la última versión válida (`.bak`).

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Ruta temporal única para una escritura atómica: dos guardados
/// solapados (hilos distintos o reintentos) nunca comparten el mismo
/// `.tmp`, ni siquiera entre procesos.
pub fn tmp_path_for(path: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".to_owned());
    path.with_file_name(format!("{name}.{}.{seq}.tmp", std::process::id()))
}

fn backup_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".to_owned());
    path.with_file_name(format!("{name}.bak"))
}

/// Sincroniza un directorio (para que un `rename` sobreviva a un corte
/// de energía). Devuelve el error al llamante: esta librería no imprime.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

fn atomic_write_inner(
    path: &Path,
    data: &[u8],
    data_only: bool,
    sync_parent: bool,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = tmp_path_for(path);
    {
        let mut file = File::create(&tmp)?;
        file.write_all(data)?;
        if data_only {
            file.sync_data()?;
        } else {
            file.sync_all()?;
        }
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if sync_parent {
        if let Some(parent) = path.parent() {
            // Best-effort al igual que antes: el rename ya es visible; si
            // el sync del directorio falla, el SO volcará a su ritmo.
            let _ = sync_dir(parent);
        }
    }
    Ok(())
}

/// Escribe `data` en `path` atómicamente (temporal único + `sync_all` +
/// `rename` + sync del directorio). Crea el directorio padre si falta y
/// nunca deja un destino a medias.
pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, data, false, true)
}

/// Como [`atomic_write`] pero el flush del archivo es `sync_data` (solo
/// los datos de *este* archivo, nunca un `sync` global de la tarjeta):
/// es el que usan guardados frecuentes (SRAM, auto-resume).
pub fn atomic_write_data(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, data, true, true)
}

/// Como [`atomic_write_data`] pero SIN sincronizar el directorio padre:
/// lo difiere al `sync_dir` único final del guardado completo.
pub fn atomic_write_deferred(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, data, true, false)
}

fn write_file_atomically(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write(path, data)
}

/// Escribe `text` con `.tmp` + `sync_all` + `rename` y conserva la versión
/// válida anterior en `<archivo>.bak` antes de sustituirla.
pub(crate) fn atomic_write_toml(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Ok(current) = fs::read_to_string(path) {
        if current != text && toml::from_str::<toml::Value>(&current).is_ok() {
            let backup = backup_path(path);
            if let Err(error) = write_file_atomically(&backup, current.as_bytes()) {
                eprintln!(
                    "start-core: could not back up {} to {}: {error}",
                    path.display(),
                    backup.display()
                );
            }
        }
    }
    write_file_atomically(path, text.as_bytes())
}

/// Lee un TOML, degradando al respaldo cuando el archivo principal está
/// ausente, truncado o mal formado. Los campos ausentes se resuelven con los
/// `#[serde(default)]` de cada estructura.
pub(crate) fn read_toml_with_backup(path: &Path) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(text) if toml::from_str::<toml::Value>(&text).is_ok() => return Some(text),
        Ok(_) => eprintln!(
            "start-core: invalid TOML {}, falling back to .bak",
            path.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => eprintln!(
            "start-core: cannot read {}: {error}; falling back to .bak",
            path.display()
        ),
    }
    let backup = backup_path(path);
    match fs::read_to_string(&backup) {
        Ok(text) if toml::from_str::<toml::Value>(&text).is_ok() => Some(text),
        Ok(_) => {
            eprintln!("start-core: invalid backup {}", backup.display());
            None
        }
        Err(error) => {
            eprintln!(
                "start-core: cannot read backup {}: {error}",
                backup.display()
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_keeps_backup_and_falls_back_when_main_is_corrupt() {
        let dir = std::env::temp_dir().join(format!(
            "start-core-persist-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("settings.toml");

        atomic_write_toml(&path, "volume = 12\n").unwrap();
        atomic_write_toml(&path, "volume = 7\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "volume = 7\n");
        assert_eq!(
            fs::read_to_string(backup_path(&path)).unwrap(),
            "volume = 12\n"
        );

        fs::write(&path, "volume = [").unwrap();
        assert_eq!(
            read_toml_with_backup(&path).as_deref(),
            Some("volume = 12\n")
        );
        assert!(fs::read_dir(&dir).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tmp_paths_are_unique_and_atomic_write_roundtrips() {
        let a = tmp_path_for(Path::new("/tmp/x/settings.toml"));
        let b = tmp_path_for(Path::new("/tmp/x/settings.toml"));
        assert_ne!(a, b, "cada escritura atómica usa su propio temporal");
        assert!(a.to_string_lossy().ends_with(".tmp"), "{a:?}");

        let dir = std::env::temp_dir().join(format!(
            "start-core-persist-write-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("nested").join("data.bin");
        atomic_write(&path, b"completo").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"completo");
        atomic_write_data(&path, b"data-only").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"data-only");
        atomic_write_deferred(&path, b"diferido").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"diferido");
        sync_dir(path.parent().unwrap()).unwrap();
        assert!(fs::read_dir(path.parent().unwrap()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
        fs::remove_dir_all(dir).unwrap();
    }
}
