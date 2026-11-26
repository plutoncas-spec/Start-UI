use std::path::PathBuf;

use start_core::{systems, Catalog, Game, System};

/// In-memory catalog used when no ROMs are found (desktop demo mode). It
/// mirrors the exact seven systems configured for the device.
pub fn demo() -> Catalog {
    let mut catalog = Catalog::default();
    for spec in systems::SYSTEMS {
        let dir = PathBuf::from("/demo/Roms").join(spec.folder);
        let extension = spec.extensions[0];
        catalog.systems.push(System {
            name: spec.name.to_string(),
            tag: spec.tag.to_string(),
            dir: dir.clone(),
            games: ["Demo Game 1", "Demo Game 2"]
                .iter()
                .map(|title| Game {
                    name: (*title).to_string(),
                    path: dir.join(format!("{title}.{extension}")),
                })
                .collect(),
        });
    }
    catalog.demo = true;
    catalog
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_has_exactly_the_configured_systems() {
        let catalog = demo();
        assert!(catalog.demo);
        assert_eq!(catalog.systems.len(), systems::SYSTEMS.len());
        for (system, spec) in catalog.systems.iter().zip(systems::SYSTEMS.iter()) {
            assert_eq!(system.name, spec.name);
            assert_eq!(system.tag, spec.tag);
            assert_eq!(system.games.len(), 2);
        }
        assert_eq!(catalog.total_games(), 14);
    }
}
