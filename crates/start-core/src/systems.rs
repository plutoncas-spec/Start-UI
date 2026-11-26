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
    /// ROM extensions accepted for this system (case-insensitive).
    pub extensions: &'static [&'static str],
}

pub const SYSTEMS: [SystemSpec; 7] = [
    SystemSpec {
        folder: "Game Boy Advance (GBA)",
        name: "Game Boy Advance",
        tag: "GBA",
        core: "mgba_libretro.so",
        extensions: &["gba", "zip"],
    },
    SystemSpec {
        folder: "Game Boy Color (GBC)",
        name: "Game Boy Color",
        tag: "GBC",
        core: "gambatte_libretro.so",
        extensions: &["gbc", "zip"],
    },
    SystemSpec {
        folder: "Game Boy (GB)",
        name: "Game Boy",
        tag: "GB",
        core: "gambatte_libretro.so",
        extensions: &["gb", "zip"],
    },
    SystemSpec {
        folder: "Nintendo (NES)",
        name: "Nintendo",
        tag: "NES",
        core: "fceumm_libretro.so",
        extensions: &["nes", "zip"],
    },
    SystemSpec {
        folder: "Super Nintendo (SNES)",
        name: "Super Nintendo",
        tag: "SNES",
        core: "snes9x_libretro.so",
        extensions: &["sfc", "smc", "zip"],
    },
    SystemSpec {
        folder: "Play Station (PS)",
        name: "Play Station",
        tag: "PS",
        core: "pcsx_rearmed_libretro.so",
        extensions: &["chd", "pbp", "cue", "bin", "iso", "m3u"],
    },
    SystemSpec {
        folder: "Sega Genesis (SG)",
        name: "Sega Genesis",
        tag: "SG",
        core: "picodrive_libretro.so",
        extensions: &["md", "gen", "bin", "smd", "sms", "zip"],
    },
];

/// Find a system by its ROM-folder tag, case-insensitively.
pub fn by_tag(tag: &str) -> Option<&'static SystemSpec> {
    SYSTEMS
        .iter()
        .find(|spec| spec.tag.eq_ignore_ascii_case(tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_seven_systems_and_six_cores() {
        assert_eq!(SYSTEMS.len(), 7);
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
