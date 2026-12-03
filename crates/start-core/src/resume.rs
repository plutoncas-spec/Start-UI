use std::path::{Path, PathBuf};

fn safe_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "game".to_owned()
    } else {
        clean
    }
}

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

/// Indica si existe `resume.state` válido (>0 bytes) para ese sistema/ROM.
/// Usa `START_SD`, luego `SDCARD_PATH`, luego `/mnt/sdcard`.
pub fn has_resume(system: &str, rom: &Path) -> bool {
    let root = std::env::var_os("START_SD")
        .or_else(|| std::env::var_os("SDCARD_PATH"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard"));
    let path = resume_state_path(root, system, rom);
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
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
    Ok(())
}
