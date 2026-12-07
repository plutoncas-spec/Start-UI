//! Detección ligera de partidas guardadas de un juego para la tarjeta de
//! metadatos: se consulta **al cambiar de selección** (cacheado por la
//! Session en `AppState`), nunca en el bucle de render a 60 FPS.
//!
//! Layout reconocido (el mismo de `start-player::persist`):
//! - SRAM: `Saves/<Sistema>/<stem>.sav` (canónico) y legacy `.srm` /
//!   `.<ext-rom>.sav` en `Saves/<Sistema>/` o en la raíz `Saves/`.
//! - Otros frentes: `.mcr` / `.eep` / `.fla` junto al stem en `Saves/`.
//! - Save states: `States/<sistema>/<stem>.state[0..9]` y `.st0`..`.st9`.

use std::fs;
use std::path::Path;

/// Extensiones de SRAM reconocidas (minúsculas, sin punto).
const SRAM_EXTS: [&str; 5] = ["sav", "srm", "mcr", "eep", "fla"];

/// Componente de ruta para `Saves/`: conserva espacios/puntos, elimina
/// separadores y caracteres inválidos en FAT (espejo de
/// `start-player::persist::save_name`).
fn save_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push('_'),
            ch if ch.is_control() => out.push('_'),
            ch => out.push(ch),
        }
    }
    let trimmed = out.trim().trim_end_matches('.');
    let leading_dots = trimmed.chars().take_while(|&c| c == '.').count();
    let core = &trimmed[leading_dots..];
    if core.is_empty() {
        "game".to_owned()
    } else {
        format!("{}{}", "_".repeat(leading_dots), core)
    }
}

/// Componente seguro histórico para `States/` (espejo de `safe_name`).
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

/// Stems candidatos del juego (crudo, para `Saves/` y seguro para `States/`).
fn candidate_stems(rom_path: &Path) -> Vec<String> {
    let stem = rom_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "game".to_owned());
    vec![save_name(&stem), safe_name(&stem)]
}

fn stem_matches_sram(file_name_lower: &str, stems: &[String]) -> bool {
    for stem in stems {
        let stem_lower = stem.to_lowercase();
        if let Some(rest) = file_name_lower.strip_prefix(&format!("{stem_lower}.")) {
            // `stem.sav`, `stem.srm`, `stem.mcr`… y doble extensión
            // histórica `stem.gba.sav` (último segmento = extensión).
            if let Some(ext) = rest.rsplit('.').next() {
                if SRAM_EXTS.contains(&ext) {
                    return true;
                }
            }
        }
    }
    false
}

fn stem_matches_state(file_name_lower: &str, stems: &[String]) -> bool {
    for stem in stems {
        let stem_lower = stem.to_lowercase();
        if let Some(rest) = file_name_lower.strip_prefix(&format!("{stem_lower}.")) {
            let is_rest = |r: &str| {
                r == "state"
                    || (r.starts_with("state")
                        && r.len() == 6
                        && r[5..].bytes().all(|b| b.is_ascii_digit()))
                    || (r.starts_with("st")
                        && r.len() == 3
                        && r[2..].bytes().all(|b| b.is_ascii_digit()))
            };
            if is_rest(rest) {
                return true;
            }
        }
    }
    false
}

fn dir_has_save(dir: &Path, stems: &[String], states: bool) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let matched = if states {
            stem_matches_state(&name, stems)
        } else {
            stem_matches_sram(&name, stems)
        };
        if matched
            && entry
                .metadata()
                .map(|m| m.is_file() && m.len() > 0)
                .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// ¿Tiene el juego (`system_tag`, ruta de la ROM) alguna partida guardada
/// (SRAM `.sav/.srm/.mcr/.eep/.fla` o save state `.state[N]`/`.stN`)
/// bajo la raíz de la tarjeta SD? Pensado para llamarse solo al cambiar
/// de selección (una lectura de directorio por sistema como máximo).
pub fn game_has_saves(sdcard_root: &Path, system_tag: &str, rom_path: &Path) -> bool {
    let stems = candidate_stems(rom_path);
    let sram_dirs = [
        sdcard_root.join("Saves").join(save_name(system_tag)),
        sdcard_root.join("Saves"),
    ];
    if sram_dirs.iter().any(|dir| dir_has_save(dir, &stems, false)) {
        return true;
    }
    let states_dir = sdcard_root.join("States").join(safe_name(system_tag));
    dir_has_save(&states_dir, &stems, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn detects_sram_states_and_legacy_variants() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rom = Path::new("Roms/Game Boy Advance (GBA)/Pokemon.gba");
        assert!(!game_has_saves(root, "GBA", rom));
        write_file(&root.join("Saves/GBA/Pokemon.sav"), b"data");
        assert!(game_has_saves(root, "GBA", rom), "canonical .sav");
        fs::remove_file(root.join("Saves/GBA/Pokemon.sav")).unwrap();
        write_file(&root.join("Saves/Pokemon.srm"), b"data");
        assert!(
            game_has_saves(root, "GBA", rom),
            "legacy .srm in Saves root"
        );
        fs::remove_file(root.join("Saves/Pokemon.srm")).unwrap();
        write_file(&root.join("States/GBA/Pokemon.state2"), b"data");
        assert!(game_has_saves(root, "GBA", rom), "save state slot 2");
        fs::remove_file(root.join("States/GBA/Pokemon.state2")).unwrap();
        write_file(&root.join("States/GBA/Pokemon.st3"), b"data");
        assert!(game_has_saves(root, "GBA", rom), "save state .st3");
        fs::remove_file(root.join("States/GBA/Pokemon.st3")).unwrap();
        write_file(&root.join("Saves/GBA/Pokemon.gba.sav"), b"data");
        assert!(
            game_has_saves(root, "GBA", rom),
            "legacy double-extension .gba.sav"
        );
    }

    #[test]
    fn rejects_other_games_empty_files_and_thumbnails() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rom = Path::new("Roms/Game Boy Advance (GBA)/Pokemon.gba");
        write_file(&root.join("Saves/GBA/Zelda.sav"), b"data");
        assert!(!game_has_saves(root, "GBA", rom), "otro juego");
        write_file(&root.join("Saves/GBA/Pokemon2.sav"), b"data");
        assert!(
            !game_has_saves(root, "GBA", rom),
            "stem con sufijo distinto"
        );
        write_file(&root.join("Saves/GBA/Pokemon.sav"), b"");
        assert!(!game_has_saves(root, "GBA", rom), "fichero vacío no cuenta");
        write_file(&root.join("States/GBA/Pokemon.thumb.png"), b"data");
        assert!(
            !game_has_saves(root, "GBA", rom),
            "miniatura no es guardado"
        );
    }

    #[test]
    fn detects_mcr_and_spaced_stems() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rom = Path::new("Roms/PlayStation (PS)/Gran Turismo.bin");
        write_file(&root.join("Saves/PS/Gran Turismo.mcr"), b"data");
        assert!(game_has_saves(root, "PS", rom));
    }
}
