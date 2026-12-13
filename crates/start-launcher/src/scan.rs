use std::cmp::Ordering;
use std::io;
use std::path::PathBuf;

use start_core::{systems, Catalog, Game, System};

use crate::names;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub roms: PathBuf,
    /// `<sdcard>/Emus/<platform>`.
    pub emus: PathBuf,
    /// `<sdcard>/.system/<platform>`.
    pub system: PathBuf,
    pub platform: String,
    /// Tags in the order written in `[cores]`; controls the Systems list.
    pub system_order: Vec<String>,
    /// Only keep systems that have a matching emulator pak.
    pub strict: bool,
}

/// Scan the ROM tree, mirroring NextUI's folder contract.
pub fn scan(options: &ScanOptions) -> io::Result<Catalog> {
    let mut catalog = Catalog::default();
    if !options.roms.is_dir() {
        return Ok(catalog);
    }

    let mut systems: Vec<System> = Vec::new();
    for entry in std::fs::read_dir(&options.roms)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if names::is_hidden(dir_name) {
            continue;
        }
        // Bezels y portadas viven en `<sistema>/Overlays/` y en
        // `<sistema>/Covers|Imgs/`; nunca son un sistema (ni siquiera
        // con forma `Overlays (TAG)` / `Covers (TAG)`).
        if dir_name.split([' ', '(']).next().is_some_and(|word| {
            word.eq_ignore_ascii_case("overlays")
                || word.eq_ignore_ascii_case("covers")
                || word.eq_ignore_ascii_case("imgs")
        }) {
            continue;
        }
        let Some((display, tag)) = names::split_system(dir_name) else {
            continue;
        };
        // Only the seven configured systems are exposed, whatever else is
        // left on the SD card by an older package.
        let Some(spec) = systems::by_tag(&tag) else {
            continue;
        };
        if options.strict && !emulator_exists(options, &tag) {
            continue;
        }

        let games = read_games(&path, spec.extensions)?;
        // Empty folders stay configured, but only systems with at least one
        // valid ROM are shown on the Systems screen.
        if games.is_empty() {
            continue;
        }

        systems.push(System {
            name: display,
            tag,
            dir: path,
            games,
        });
    }

    // Follow the tag order from `[cores]` rather than sorting alphabetically.
    let rank = |tag: &str| {
        options
            .system_order
            .iter()
            .position(|configured| configured.eq_ignore_ascii_case(tag))
            .unwrap_or(usize::MAX)
    };
    systems.sort_by(|a, b| {
        rank(&a.tag)
            .cmp(&rank(&b.tag))
            .then_with(|| names::natural_cmp(&a.name, &b.name))
    });
    catalog.systems = systems;
    Ok(catalog)
}

fn read_games(dir: &std::path::Path, extensions: &[&str]) -> io::Result<Vec<Game>> {
    let mut games = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        // Subcarpetas auxiliares del sistema (bezels/portadas): jamás un juego.
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            n.eq_ignore_ascii_case("overlays")
                || n.eq_ignore_ascii_case("covers")
                || n.eq_ignore_ascii_case("imgs")
        }) {
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if names::is_hidden(file_name) || !extension_allowed(file_name, extensions) {
            continue;
        }
        games.push(Game {
            name: names::display_name(file_name),
            path,
        });
    }

    games.sort_by(|a, b| match names::natural_cmp(&a.name, &b.name) {
        Ordering::Equal => names::natural_cmp(&a.path.to_string_lossy(), &b.path.to_string_lossy()),
        other => other,
    });
    Ok(games)
}

/// Case-insensitive extension check for the current system's ROM list.
fn extension_allowed(file_name: &str, extensions: &[&str]) -> bool {
    let Some((_, extension)) = file_name.rsplit_once('.') else {
        return false;
    };
    extensions
        .iter()
        .any(|allowed| extension.eq_ignore_ascii_case(allowed))
}

fn emulator_exists(options: &ScanOptions, tag: &str) -> bool {
    let pak = format!("{tag}.pak");
    options.emus.join(&pak).join("launch.sh").is_file()
        || options
            .system
            .join("paks")
            .join("Emus")
            .join(pak)
            .join("launch.sh")
            .is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(path: &std::path::Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"x").unwrap();
    }

    #[test]
    fn scans_and_sorts_roms() {
        let temp = tempfile::tempdir().unwrap();
        let roms = temp.path().join("Roms");
        touch(&roms.join("Game Boy (GB)/Game 10.gb"));
        touch(&roms.join("Game Boy (GB)/Game 2.gb"));
        touch(&roms.join("Game Boy (GB)/.keep"));
        touch(&roms.join("Game Boy (GB)/map.txt"));
        touch(&roms.join("Game Boy (GB)/notes.txt"));
        touch(&roms.join("Nintendo (NES)/Super Mario Bros. (World).nes"));
        touch(&roms.join("Not a system/readme.txt"));

        let catalog = scan(&ScanOptions {
            roms,
            emus: temp.path().join("Emus/h700"),
            system: temp.path().join(".system/h700"),
            platform: "h700".into(),
            system_order: vec![],
            strict: false,
        })
        .unwrap();

        assert_eq!(catalog.systems.len(), 2);
        assert_eq!(catalog.systems[0].name, "Game Boy");
        assert_eq!(catalog.systems[0].games.len(), 2);
        assert_eq!(catalog.systems[0].games[0].name, "Game 2");
        assert_eq!(catalog.systems[1].games[0].name, "Super Mario Bros.");
    }

    #[test]
    fn overlays_folders_are_never_scanned_as_games_or_systems() {
        let temp = tempfile::tempdir().unwrap();
        let roms = temp.path().join("Roms");
        // Bezels dentro del sistema (ambas capitalizaciones) y una
        // carpeta global/trampa con forma de sistema: ninguno cuenta.
        touch(&roms.join("Nintendo (NES)/Game.nes"));
        touch(&roms.join("Nintendo (NES)/Overlays/nes overlay.png"));
        touch(&roms.join("Nintendo (NES)/overlays/lower.png"));
        touch(&roms.join("Overlays (NES)/Fake.nes"));
        touch(&roms.join("Overlays/global.png"));

        let catalog = scan(&ScanOptions {
            roms,
            emus: temp.path().join("Emus/h700"),
            system: temp.path().join(".system/h700"),
            platform: "h700".into(),
            system_order: vec![],
            strict: false,
        })
        .unwrap();

        assert_eq!(catalog.systems.len(), 1);
        assert_eq!(catalog.systems[0].tag, "NES");
        assert_eq!(catalog.systems[0].games.len(), 1);
        assert_eq!(catalog.systems[0].games[0].name, "Game");
    }

    #[test]
    fn covers_folders_are_never_scanned_as_games_or_systems() {
        let temp = tempfile::tempdir().unwrap();
        let roms = temp.path().join("Roms");
        // Portadas visibles dentro del sistema y trampas con forma de
        // sistema (`Covers (NES)`, `Imgs (NES)`): ninguno cuenta jamás.
        touch(&roms.join("Nintendo (NES)/Game.nes"));
        touch(&roms.join("Nintendo (NES)/Covers/Game.png"));
        touch(&roms.join("Nintendo (NES)/covers/Hidden.nes"));
        touch(&roms.join("Nintendo (NES)/Imgs/Other.nes"));
        touch(&roms.join("Covers (NES)/Fake.nes"));
        touch(&roms.join("Imgs (NES)/Fake2.nes"));

        let catalog = scan(&ScanOptions {
            roms,
            emus: temp.path().join("Emus/h700"),
            system: temp.path().join(".system/h700"),
            platform: "h700".into(),
            system_order: vec![],
            strict: false,
        })
        .unwrap();

        assert_eq!(catalog.systems.len(), 1);
        assert_eq!(catalog.systems[0].tag, "NES");
        assert_eq!(catalog.systems[0].games.len(), 1);
        assert_eq!(catalog.systems[0].games[0].name, "Game");
    }

    #[test]
    fn strict_mode_requires_a_pak() {
        let temp = tempfile::tempdir().unwrap();
        let roms = temp.path().join("Roms");
        touch(&roms.join("Game Boy (GB)/Game.gb"));
        touch(&roms.join("Nintendo (NES)/Game.nes"));

        let system = temp.path().join(".system/h700");
        touch(&system.join("paks/Emus/GB.pak/launch.sh"));

        let catalog = scan(&ScanOptions {
            roms,
            emus: temp.path().join("Emus/h700"),
            system,
            platform: "h700".into(),
            system_order: vec![],
            strict: true,
        })
        .unwrap();

        assert_eq!(catalog.systems.len(), 1);
        assert_eq!(catalog.systems[0].tag, "GB");
    }

    #[test]
    fn missing_rom_root_is_an_empty_catalog() {
        let temp = tempfile::tempdir().unwrap();
        let catalog = scan(&ScanOptions {
            roms: temp.path().join("missing"),
            emus: temp.path().to_path_buf(),
            system: temp.path().to_path_buf(),
            platform: "h700".into(),
            system_order: vec![],
            strict: false,
        })
        .unwrap();
        assert!(catalog.is_empty());
    }

    #[test]
    fn only_the_seven_systems_and_their_extensions_are_scanned() {
        let temp = tempfile::tempdir().unwrap();
        let roms = temp.path().join("Roms");
        for spec in systems::SYSTEMS {
            touch(
                &roms
                    .join(spec.folder)
                    .join(format!("Game.{}", spec.extensions[0])),
            );
        }
        touch(&roms.join("Sega Genesis (SG)/Wrong.gba"));
        touch(&roms.join("Play Station (PS)/notes.txt"));
        touch(&roms.join("Neo Geo (NG)/Game.zip"));
        touch(&roms.join("Game Boy Advance (GBA)/Notes.txt"));

        let catalog = scan(&ScanOptions {
            roms,
            emus: temp.path().join("Emus/h700"),
            system: temp.path().join(".system/h700"),
            platform: "h700".into(),
            system_order: vec![],
            strict: false,
        })
        .unwrap();

        assert_eq!(catalog.systems.len(), 7);
        assert!(catalog
            .systems
            .iter()
            .all(|system| systems::by_tag(&system.tag).is_some()));
        assert!(catalog.systems.iter().all(|system| system.games.len() == 1));
    }

    #[test]
    fn empty_system_folders_are_hidden() {
        let temp = tempfile::tempdir().unwrap();
        let roms = temp.path().join("Roms");
        for spec in systems::SYSTEMS {
            fs::create_dir_all(roms.join(spec.folder)).unwrap();
        }
        // Only NES gets a ROM; the other six configured folders stay empty.
        touch(&roms.join("Nintendo (NES)/Game.nes"));

        let catalog = scan(&ScanOptions {
            roms,
            emus: temp.path().join("Emus/h700"),
            system: temp.path().join(".system/h700"),
            platform: "h700".into(),
            system_order: vec![],
            strict: false,
        })
        .unwrap();

        assert_eq!(catalog.systems.len(), 1);
        assert_eq!(catalog.systems[0].tag, "NES");
        assert_eq!(catalog.systems[0].games.len(), 1);
    }

    #[test]
    fn visible_systems_follow_the_configured_tag_order() {
        let temp = tempfile::tempdir().unwrap();
        let roms = temp.path().join("Roms");
        for spec in systems::SYSTEMS {
            touch(
                &roms
                    .join(spec.folder)
                    .join(format!("Game.{}", spec.extensions[0])),
            );
        }

        let catalog = scan(&ScanOptions {
            roms,
            emus: temp.path().join("Emus/h700"),
            system: temp.path().join(".system/h700"),
            platform: "h700".into(),
            system_order: ["SNES", "GBA", "NES", "PS"]
                .iter()
                .map(|tag| tag.to_string())
                .collect(),
            strict: false,
        })
        .unwrap();

        let tags: Vec<&str> = catalog.systems.iter().map(|s| s.tag.as_str()).collect();
        assert_eq!(tags, ["SNES", "GBA", "NES", "PS", "GB", "GBC", "SG"]);
    }
}
