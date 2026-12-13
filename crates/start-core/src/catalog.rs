use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::OnceLock;

/// One game file inside a system directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    /// Human readable name, without extension or trailing tags.
    pub name: String,
    pub path: PathBuf,
}

/// Nombre largo limpio de un sistema: sin el código entre paréntesis del
/// directorio (`Game Boy Advance (GBA)` -> `Game Boy Advance`). Si no hay
/// sufijo entre paréntesis, devuelve el nombre recortado por la derecha.
pub fn clean_system_name(name: &str) -> &str {
    let trimmed = name.trim_end();
    if trimmed.ends_with(')') {
        if let Some(idx) = trimmed.rfind(" (") {
            let clean = trimmed[..idx].trim_end();
            if !clean.is_empty() {
                return clean;
            }
        }
    }
    trimmed
}

/// One system directory (`Roms/Game Boy Advance (GBA)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct System {
    pub name: String,
    pub tag: String,
    pub dir: PathBuf,
    pub games: Vec<Game>,
}

/// Everything discovered at startup.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub systems: Vec<System>,
    /// True when the catalog is an in-memory demo instead of real ROMs.
    pub demo: bool,
    /// Flat global order (system index, game index), sorted alphabetically by
    /// game name. Built lazily once because the catalog is immutable after
    /// the initial scan; the render path must not sort or allocate per frame.
    all_games: OnceLock<Vec<(usize, usize)>>,
}

fn cmp_game_names(a: &str, b: &str) -> Ordering {
    let mut left = a.chars().flat_map(char::to_lowercase);
    let mut right = b.chars().flat_map(char::to_lowercase);
    loop {
        match (left.next(), right.next()) {
            (Some(x), Some(y)) => match x.cmp(&y) {
                Ordering::Equal => continue,
                other => return other,
            },
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

impl Catalog {
    pub fn system(&self, index: usize) -> Option<&System> {
        self.systems.get(index)
    }

    pub fn games(&self, index: usize) -> &[Game] {
        self.systems
            .get(index)
            .map(|s| s.games.as_slice())
            .unwrap_or(&[])
    }

    pub fn game_count(&self, index: usize) -> usize {
        self.games(index).len()
    }

    pub fn total_games(&self) -> usize {
        self.systems.iter().map(|s| s.games.len()).sum()
    }

    /// Global list of every game, sorted alphabetically by name. The indices
    /// point back into `systems`, so the launch path can recover the owning
    /// system and its ROM path without duplicating either one.
    pub fn all_games(&self) -> &[(usize, usize)] {
        self.all_games.get_or_init(|| {
            let mut flat = Vec::with_capacity(self.total_games());
            for (system_index, system) in self.systems.iter().enumerate() {
                for game_index in 0..system.games.len() {
                    flat.push((system_index, game_index));
                }
            }
            flat.sort_by(|&(sa, ga), &(sb, gb)| {
                let a = &self.systems[sa].games[ga].name;
                let b = &self.systems[sb].games[gb].name;
                cmp_game_names(a, b)
            });
            flat
        })
    }

    /// Resolve one entry of the global list back to its system and game.
    pub fn all_game(&self, index: usize) -> Option<(&System, &Game)> {
        let &(system_index, game_index) = self.all_games().get(index)?;
        Some((
            self.system(system_index)?,
            self.games(system_index).get(game_index)?,
        ))
    }

    pub fn is_empty(&self) -> bool {
        self.systems.is_empty()
    }

    /// Replace the systems (hot rescan after ROMs change on disk) and drop
    /// the lazily built flat index, whose (system, game) pairs would point
    /// at the old lists.
    pub fn set_systems(&mut self, systems: Vec<System>) {
        self.systems = systems;
        self.all_games = OnceLock::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        let mut catalog = Catalog::default();
        for (name, tag, games) in [
            ("Nintendo (NES)", "NES", ["zeta", "Alpha"]),
            ("Super Nintendo (SNES)", "SNES", ["beta", "alpha"]),
        ] {
            catalog.systems.push(System {
                name: name.into(),
                tag: tag.into(),
                dir: PathBuf::from(name),
                games: games
                    .iter()
                    .map(|game| Game {
                        name: (*game).into(),
                        path: PathBuf::from(format!("{name}/{game}.rom")),
                    })
                    .collect(),
            });
        }
        catalog
    }

    #[test]
    fn clean_system_name_strips_the_parenthesized_code() {
        assert_eq!(
            clean_system_name("Game Boy Advance (GBA)"),
            "Game Boy Advance"
        );
        assert_eq!(clean_system_name("Super Nintendo (SNES)"), "Super Nintendo");
        assert_eq!(clean_system_name("NES"), "NES");
        assert_eq!(clean_system_name("Amiga (500)  "), "Amiga");
        assert_eq!(clean_system_name(""), "");
    }

    #[test]
    fn all_games_is_sorted_alphabetically_across_systems() {
        let catalog = catalog();
        let names: Vec<_> = catalog
            .all_games()
            .iter()
            .map(|&(system, game)| catalog.systems[system].games[game].name.as_str())
            .collect();
        assert_eq!(names, ["Alpha", "alpha", "beta", "zeta"]);
    }

    #[test]
    fn all_game_resolves_the_owning_system_and_path() {
        let catalog = catalog();
        let (system, game) = catalog.all_game(2).unwrap();
        assert_eq!(system.tag, "SNES");
        assert_eq!(game.name, "beta");
        assert_eq!(game.path, PathBuf::from("Super Nintendo (SNES)/beta.rom"));
        assert!(catalog.all_game(99).is_none());
    }
}
