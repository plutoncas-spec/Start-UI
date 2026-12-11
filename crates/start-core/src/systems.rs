//! The seven supported systems and the six libretro cores they use.
//!
//! This is the single source of truth shared by the default configuration,
//! the demo catalog and the ROM scanner. Folder names are the exact NextUI
//! convention `Roms/<Name (TAG)>/`.

/// One supported ROM folder and its fixed core/extension mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemSpec {
    /// Exact folder name inside `Roms/`.
    pub folder: &'static str,
    /// Name shown in the Systems list.
    pub name: &'static str,
    /// Tag in parentheses used to look up the core.
    pub tag: &'static str,
    /// Core filename inside `.system/h700/cores/`.
    pub core: &'static str,
    /// Alternative cores for this system (empty by default). Only those
    /// physically present in the cores directory are offered in the
    /// stats-card panel's Core row.
    pub alt_cores: &'static [&'static str],
    /// ROM extensions accepted for this system (case-insensitive).
    pub extensions: &'static [&'static str],
}

pub const SYSTEMS: [SystemSpec; 7] = [
    SystemSpec {
        folder: "Game Boy Advance (GBA)",
        name: "Game Boy Advance",
        tag: "GBA",
        core: "mgba_libretro.so",
        alt_cores: &[],
        extensions: &["gba", "zip"],
    },
    SystemSpec {
        folder: "Game Boy Color (GBC)",
        name: "Game Boy Color",
        tag: "GBC",
        core: "gambatte_libretro.so",
        alt_cores: &[],
        extensions: &["gbc", "zip"],
    },
    SystemSpec {
        folder: "Game Boy (GB)",
        name: "Game Boy",
        tag: "GB",
        core: "gambatte_libretro.so",
        alt_cores: &[],
        extensions: &["gb", "zip"],
    },
    SystemSpec {
        folder: "Nintendo (NES)",
        name: "Nintendo",
        tag: "NES",
        core: "fceumm_libretro.so",
        alt_cores: &[],
        extensions: &["nes", "zip"],
    },
    SystemSpec {
        folder: "Super Nintendo (SNES)",
        name: "Super Nintendo",
        tag: "SNES",
        core: "snes9x_libretro.so",
        alt_cores: &[],
        extensions: &["sfc", "smc", "zip"],
    },
    SystemSpec {
        folder: "Play Station (PS)",
        name: "Play Station",
        tag: "PS",
        core: "pcsx_rearmed_libretro.so",
        alt_cores: &[],
        extensions: &["chd", "pbp", "cue", "bin", "iso", "m3u"],
    },
    SystemSpec {
        folder: "Sega Genesis (SG)",
        name: "Sega Genesis",
        tag: "SG",
        core: "picodrive_libretro.so",
        alt_cores: &[],
        extensions: &["md", "gen", "bin", "smd", "sms", "zip"],
    },
];

/// Carpetas base que se crean idempotentemente en la raíz de la SD al
/// instalar y al arrancar (primer arranque en una tarjeta vacía):
/// `Bios`/`Saves`/`States`. Las carpetas de sistema son solo las largas
/// NextUI de [`SYSTEMS`] (`Roms/Nintendo (NES)`, …) que usa el escáner;
/// las cortas `Roms/<TAG>` ya no se crean (quedaban vacías e invisibles
/// para el catálogo).
pub const BASE_SD_FOLDERS: &[&str] = &["Bios", "Saves", "States"];

/// Crea [`BASE_SD_FOLDERS`] bajo `sdcard` sin sobrescribir nada existente
/// (`create_dir_all` es idempotente). Si la raíz no existe (p. ej. una
/// preview en un host sin SD montada) no hace nada. Intenta todas las
/// carpetas y devuelve el primer error encontrado, si lo hubo.
pub fn ensure_base_folders(sdcard: &std::path::Path) -> std::io::Result<()> {
    if !sdcard.is_dir() {
        return Ok(());
    }
    let mut first_error: Option<std::io::Error> = None;
    for folder in BASE_SD_FOLDERS {
        if let Err(error) = std::fs::create_dir_all(sdcard.join(folder)) {
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Cores realmente disponibles para `tag`: el del sistema, el mapeado
/// en `[cores]` (`config_core`) y los `alt_cores` declarados, solo si
/// el fichero existe en `cores_dir`, sin duplicados y en ese orden.
pub fn available_cores(
    tag: &str,
    config_core: Option<&str>,
    cores_dir: &std::path::Path,
) -> Vec<std::path::PathBuf> {
    let mut names: Vec<&str> = Vec::new();
    if let Some(spec) = by_tag(tag) {
        names.push(spec.core);
    }
    if let Some(core) = config_core.map(str::trim).filter(|c| !c.is_empty()) {
        names.push(core);
    }
    if let Some(spec) = by_tag(tag) {
        names.extend(spec.alt_cores.iter().copied());
    }
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    for name in names {
        let file = if name.ends_with(".so") {
            name.to_string()
        } else {
            format!("{name}_libretro.so")
        };
        let path = cores_dir.join(&file);
        if path.is_file() && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// Find a system by its ROM-folder tag, case-insensitively.
pub fn by_tag(tag: &str) -> Option<&'static SystemSpec> {
    SYSTEMS
        .iter()
        .find(|spec| spec.tag.eq_ignore_ascii_case(tag))
}

/// Altura total del visor de estados del Menú In-Game y grosor de su marco.
pub const STATE_VIEW_HEIGHT: i32 = 250;
pub const STATE_VIEW_BORDER: i32 = 10;
pub const STATE_VIEW_BOTTOM_BORDER: i32 = 20;
/// `250 - 10 - 20`: altura exacta del área de captura.
pub const STATE_VIEW_INNER_HEIGHT: i32 =
    STATE_VIEW_HEIGHT - STATE_VIEW_BORDER - STATE_VIEW_BOTTOM_BORDER;

/// Relación de aspecto nativa usada por el visor de estados.
///
/// GBA es 3:2, GB/GBC son 10:9 y el resto de sistemas (NES/SNES/PS/SG) 4:3.
/// Se deriva del tag para no depender del core ni de la ROM cargada.
pub fn state_view_aspect(tag: &str) -> (i32, i32) {
    match tag.to_ascii_uppercase().as_str() {
        "GBA" => (3, 2),
        "GB" | "GBC" => (10, 9),
        _ => (4, 3),
    }
}

/// Ancho del área interior para la altura fija de 220 px, sin antialiasing.
pub fn state_view_inner_width(tag: &str) -> i32 {
    let (num, den) = state_view_aspect(tag);
    (f64::from(STATE_VIEW_INNER_HEIGHT) * f64::from(num) / f64::from(den)).round() as i32
}

/// Tamaño exacto de la miniatura guardada junto al `.state`.
///
/// Se guarda ya al tamaño interior del visor para que no haya un segundo
/// escalado con `nearest` ni un estiramiento de aspecto al mostrarla.
pub fn state_thumb_size(tag: &str) -> (u32, u32) {
    (
        state_view_inner_width(tag).max(1) as u32,
        STATE_VIEW_INNER_HEIGHT as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_seven_systems_and_six_cores() {
        assert_eq!(SYSTEMS.len(), 7);
        // Curaduría oficial: solo clásicas 2D/32-bit hasta PS1. Nada por
        // encima (N64/Dreamcast/PSP/NDS) ni sistemas no soportados.
        let tags: Vec<&str> = SYSTEMS.iter().map(|spec| spec.tag).collect();
        assert_eq!(tags, ["GBA", "GBC", "GB", "NES", "SNES", "PS", "SG"]);
        for heavy in ["N64", "PSP", "DC", "DREAMCAST", "NDS", "ARCADE"] {
            assert!(!tags.contains(&heavy), "{heavy} fuera de la lista oficial");
        }
        let mut cores: Vec<&str> = SYSTEMS.iter().map(|spec| spec.core).collect();
        cores.sort_unstable();
        cores.dedup();
        assert_eq!(
            cores,
            [
                "fceumm_libretro.so",
                "gambatte_libretro.so",
                "mgba_libretro.so",
                "pcsx_rearmed_libretro.so",
                "picodrive_libretro.so",
                "snes9x_libretro.so",
            ]
        );
    }

    #[test]
    fn ensure_base_folders_creates_every_base_dir_idempotently() {
        let tmp = tempfile::tempdir().unwrap();
        let sdcard = tmp.path().join("sdcard");
        std::fs::create_dir_all(&sdcard).unwrap();
        // Contenido previo: nunca se sobrescribe ni se borra nada.
        let rom = sdcard.join("Roms/Game Boy (GB)");
        std::fs::create_dir_all(&rom).unwrap();
        std::fs::write(rom.join("keep.gb"), b"ROM").unwrap();

        ensure_base_folders(&sdcard).unwrap();
        ensure_base_folders(&sdcard).unwrap();
        for folder in BASE_SD_FOLDERS {
            assert!(sdcard.join(folder).is_dir(), "{folder} creado");
        }
        assert_eq!(std::fs::read(rom.join("keep.gb")).unwrap(), b"ROM");
        // Las carpetas cortas Roms/<TAG> ya no se crean nunca.
        for tag in ["GB", "GBC", "GBA", "NES", "SNES", "MD", "PS"] {
            assert!(
                !sdcard.join("Roms").join(tag).exists(),
                "Roms/{tag} no debe crearse"
            );
        }

        // Sin raíz montada (host sin SD) es un no-op sin error.
        ensure_base_folders(&tmp.path().join("ausente")).unwrap();
    }

    #[test]
    fn tags_and_folders_are_unique() {
        let mut tags: Vec<&str> = SYSTEMS.iter().map(|spec| spec.tag).collect();
        tags.sort_unstable();
        let mut sorted = tags.clone();
        sorted.dedup();
        assert_eq!(tags.len(), sorted.len());

        for spec in &SYSTEMS {
            assert_eq!(by_tag(spec.tag), Some(spec));
            assert!(by_tag(&spec.tag.to_ascii_lowercase()) == Some(spec));
            assert!(spec.folder.ends_with(&format!("({})", spec.tag)));
        }
    }

    #[test]
    fn state_view_uses_native_system_aspects() {
        assert_eq!(state_view_aspect("GBA"), (3, 2));
        assert_eq!(state_view_aspect("GB"), (10, 9));
        assert_eq!(state_view_aspect("gbc"), (10, 9));
        for tag in ["NES", "SNES", "PS", "SG"] {
            assert_eq!(state_view_aspect(tag), (4, 3), "{tag}");
        }
        assert_eq!(STATE_VIEW_INNER_HEIGHT, 220);
        assert_eq!(state_view_inner_width("GBA"), 330);
        assert_eq!(state_view_inner_width("PS"), 293);
        assert_eq!(state_view_inner_width("SNES"), 293);
        assert_eq!(state_view_inner_width("NES"), 293);
        assert_eq!(state_view_inner_width("SG"), 293);
        assert_eq!(state_view_inner_width("GB"), 244);
        assert_eq!(state_view_inner_width("GBC"), 244);
        assert_eq!(state_thumb_size("GBA"), (330, 220));
        assert_eq!(state_thumb_size("PS"), (293, 220));
        assert_eq!(state_thumb_size("GB"), (244, 220));
    }

    #[test]
    fn mapping_matches_the_requested_consoles() {
        let core = |tag: &str| by_tag(tag).unwrap().core;
        assert_eq!(core("GBA"), "mgba_libretro.so");
        assert_eq!(core("GBC"), "gambatte_libretro.so");
        assert_eq!(core("GB"), "gambatte_libretro.so");
        assert_eq!(core("NES"), "fceumm_libretro.so");
        assert_eq!(core("SNES"), "snes9x_libretro.so");
        assert_eq!(core("PS"), "pcsx_rearmed_libretro.so");
        assert_eq!(core("SG"), "picodrive_libretro.so");
        assert_eq!(by_tag("FC"), None);
        assert_eq!(by_tag("MD"), None);
    }
}
