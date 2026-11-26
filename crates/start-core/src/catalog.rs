use std::path::PathBuf;

/// One game file inside a system directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    /// Human readable name, without extension or trailing tags.
    pub name: String,
    pub path: PathBuf,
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

    pub fn is_empty(&self) -> bool {
        self.systems.is_empty()
    }
}
