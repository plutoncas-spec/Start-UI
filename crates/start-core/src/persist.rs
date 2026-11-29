//! Escritura atómica de los TOML de usuario, con respaldo de la última
//! versión válida. Complementa al persistente del player sin cambiar ningún
//! formato de guardado: aquí sólo se escriben archivos de configuración.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn tmp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".to_owned());
    path.with_file_name(format!("{name}.{}.tmp", std::process::id()))
}

fn backup_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".to_owned());
    path.with_file_name(format!("{name}.bak"))
}

fn sync_dir(dir: &Path) {
    if let Err(error) = File::open(dir).and_then(|dir| dir.sync_all()) {
        eprintln!("start-core: sync_all failed dir={}: {error}", dir.display());
    }
}

fn write_file_atomically(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = tmp_path(path);
    {
        let mut file = File::create(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Some(parent) = path.parent() {
        sync_dir(parent);
    }
    Ok(())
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
}
