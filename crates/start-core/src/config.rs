use std::fmt;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::systems::SYSTEMS;

/// Root configuration file (`config.toml`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub paths: Paths,
    pub launcher: Launcher,
    pub ui: Ui,
    /// Folder tag to libretro core file, e.g. `GBA = "mgba_libretro.so"`.
    /// Insertion order is preserved so `SYSTEMS` follows the order written in
    /// `[cores]`. Defaults to the seven supported systems; a `[cores]` table
    /// in the file replaces the whole mapping.
    pub cores: IndexMap<String, String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            paths: Paths::default(),
            launcher: Launcher::default(),
            ui: Ui::default(),
            cores: SYSTEMS
                .iter()
                .map(|spec| (spec.tag.to_string(), spec.core.to_string()))
                .collect(),
        }
    }
}

impl Config {
    /// Look up a core by ROM-folder tag. Matching is case-insensitive so both
    /// `GBA` and `gba` work with a single `[cores]` entry.
    pub fn core_for_tag(&self, tag: &str) -> Option<&str> {
        self.cores
            .get(tag)
            .or_else(|| {
                self.cores
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(tag))
                    .map(|(_, value)| value)
            })
            .map(String::as_str)
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(&raw, path)
    }

    pub fn parse(raw: &str, path: &Path) -> Result<Self, ConfigError> {
        let cfg: Config = toml::from_str(raw).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.ui.width < 320 || self.ui.width > 4096 {
            return Err(ConfigError::Invalid(format!(
                "ui.width must be between 320 and 4096 (got {})",
                self.ui.width
            )));
        }
        if self.ui.height < 240 || self.ui.height > 4096 {
            return Err(ConfigError::Invalid(format!(
                "ui.height must be between 240 and 4096 (got {})",
                self.ui.height
            )));
        }
        if self.paths.platform.trim().is_empty() {
            return Err(ConfigError::Invalid("paths.platform is empty".into()));
        }
        for (tag, core) in &self.cores {
            if tag.trim().is_empty() || core.trim().is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "cores.{tag} must have a non-empty core name"
                )));
            }
        }
        Ok(())
    }

    /// Resolve every path used by the launcher and the child process.
    ///
    /// `SDCARD_PATH` in the environment wins over the configuration file, so
    /// the same binary works when launched by the stock shell or by hand.
    pub fn resolved(&self) -> ResolvedPaths {
        let sdcard = std::env::var_os("SDCARD_PATH")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| {
                if self.paths.sdcard.as_os_str().is_empty() {
                    PathBuf::from("/mnt/sdcard")
                } else {
                    self.paths.sdcard.clone()
                }
            });

        let platform = self.paths.platform.clone();
        let system = sdcard.join(".system").join(&platform);

        let pick = |explicit: &PathBuf, fallback: PathBuf| {
            if explicit.as_os_str().is_empty() {
                fallback
            } else {
                explicit.clone()
            }
        };
        let userdata = pick(&self.paths.userdata, system.join("userdata"));

        ResolvedPaths {
            sdcard: sdcard.clone(),
            roms: pick(&self.paths.roms, sdcard.join("Roms")),
            emus: pick(&self.paths.emus, sdcard.join("Emus").join(&platform)),
            cores: pick(&self.paths.cores, system.join("cores")),
            bios: sdcard.join("Bios"),
            saves: sdcard.join("Saves"),
            cheats: sdcard.join("Cheats"),
            system,
            shared_userdata: userdata.join("shared"),
            logs: pick(&self.paths.logs, sdcard.join("logs")),
            userdata,
            platform,
            device: self.paths.device.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Paths {
    /// SD card root. Empty means `/mnt/sdcard` (or `$SDCARD_PATH`).
    pub sdcard: PathBuf,
    /// ROM root. Empty means `<sdcard>/Roms`.
    pub roms: PathBuf,
    /// Emulator pak root. Empty means `<sdcard>/Emus/<platform>`.
    pub emus: PathBuf,
    /// Libretro core directory. Empty means `<sdcard>/.system/<platform>/cores`.
    pub cores: PathBuf,
    /// Writable user data. Empty means `<sdcard>/userdata`.
    pub userdata: PathBuf,
    /// Log directory. Empty means `<sdcard>/logs`.
    pub logs: PathBuf,
    /// NextUI platform tag (`h700`).
    pub platform: String,
    /// Device identifier (`rg34xx`, `rg34xxsp`, ...).
    pub device: String,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            sdcard: PathBuf::from("/mnt/sdcard"),
            roms: PathBuf::new(),
            emus: PathBuf::new(),
            cores: PathBuf::new(),
            userdata: PathBuf::new(),
            logs: PathBuf::new(),
            platform: "h700".into(),
            device: "rg34xx".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Launcher {
    pub mode: LaunchMode,
    /// On the device, hide systems that have no matching emulator pak.
    pub strict_systems: bool,
    /// Command used by `mode = "mock"` (run through `/bin/sh -c`).
    pub mock_command: String,
    /// Redirect the child's stdout/stderr to `<logs>/launch.log`.
    pub log: bool,
    /// Core name (without `_libretro.so`) for native player launches.
    pub core: String,
    /// Explicit command for `mode = "command"`. First item is the program.
    /// Placeholders: `{rom}`, `{system}`, `{core}`, `{sdcard}`, `{name}`.
    pub command: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
}

impl Default for Launcher {
    fn default() -> Self {
        Self {
            mode: LaunchMode::Auto,
            strict_systems: false,
            mock_command: "sleep 1".into(),
            log: true,
            core: String::new(),
            command: Vec::new(),
            env: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LaunchMode {
    /// Pak if available, otherwise the in-process native player.
    #[default]
    Auto,
    /// Always run `<tag>.pak/launch.sh`.
    Pak,
    /// Run the in-process `start-player` (native Rust libretro frontend).
    /// Legacy `mode = "minarch"` configs deserialize to this variant.
    #[serde(alias = "minarch")]
    Player,
    /// Simulated launch, useful on a desktop.
    Mock,
    /// Explicit command configured by the user.
    Command,
}

impl fmt::Display for LaunchMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            LaunchMode::Auto => "auto",
            LaunchMode::Pak => "pak",
            LaunchMode::Player => "player",
            LaunchMode::Mock => "mock",
            LaunchMode::Command => "command",
        };
        f.write_str(name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Ui {
    pub width: u32,
    pub height: u32,
    /// Path to a TTF font. Empty uses the embedded Noto Sans.
    pub font: PathBuf,
    /// Repaint every frame instead of only when dirty.
    pub always_redraw: bool,
    /// Draw a subtle marker on the selected row.
    pub animate_selection: bool,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            width: 720,
            height: 480,
            font: PathBuf::new(),
            always_redraw: false,
            animate_selection: true,
        }
    }
}

/// Absolute paths derived from [`Config`] and the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPaths {
    pub sdcard: PathBuf,
    pub roms: PathBuf,
    pub emus: PathBuf,
    pub cores: PathBuf,
    pub bios: PathBuf,
    pub saves: PathBuf,
    pub cheats: PathBuf,
    pub system: PathBuf,
    pub userdata: PathBuf,
    pub shared_userdata: PathBuf,
    pub logs: PathBuf,
    pub platform: String,
    pub device: String,
}

impl ResolvedPaths {
    /// Environment exported to the emulator process, mirroring NextUI.
    pub fn child_env(&self) -> Vec<(String, String)> {
        let mut env = vec![
            ("SDCARD_PATH".into(), path_string(&self.sdcard)),
            ("PLATFORM".into(), self.platform.clone()),
            ("DEVICE".into(), self.device.clone()),
            ("BIOS_PATH".into(), path_string(&self.bios)),
            ("ROMS_PATH".into(), path_string(&self.roms)),
            ("SAVES_PATH".into(), path_string(&self.saves)),
            ("CHEATS_PATH".into(), path_string(&self.cheats)),
            ("SYSTEM_PATH".into(), path_string(&self.system)),
            ("CORES_PATH".into(), path_string(&self.cores)),
            ("USERDATA_PATH".into(), path_string(&self.userdata)),
            (
                "SHARED_USERDATA_PATH".into(),
                path_string(&self.shared_userdata),
            ),
            ("LOGS_PATH".into(), path_string(&self.logs)),
            ("HOME".into(), path_string(&self.userdata)),
            ("SDL_VIDEODRIVER".into(), "mali".into()),
            ("SDL_ROTATION".into(), "0".into()),
        ];
        if let Some(path) = std::env::var_os("PATH") {
            env.push(("PATH".into(), path.to_string_lossy().into_owned()));
        }
        if let Some(ld) = std::env::var_os("LD_LIBRARY_PATH") {
            env.push(("LD_LIBRARY_PATH".into(), ld.to_string_lossy().into_owned()));
        }
        env
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid TOML in {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("invalid configuration: {0}")]
    Invalid(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        let cfg = Config::default();
        cfg.validate().unwrap();
        assert_eq!(cfg.ui.width, 720);
        assert_eq!(cfg.ui.height, 480);
        assert_eq!(cfg.launcher.mode, LaunchMode::Auto);
        assert_eq!(cfg.cores.len(), 7);
        assert_eq!(cfg.core_for_tag("NES"), Some("fceumm_libretro.so"));
        assert_eq!(cfg.core_for_tag("SG"), Some("picodrive_libretro.so"));
        assert_eq!(cfg.core_for_tag("FC"), None);
    }

    #[test]
    fn parses_partial_config() {
        let cfg = Config::parse(
            r#"
[ui]
width = 640
height = 480

[launcher]
mode = "mock"
mock_command = "true"
"#,
            Path::new("test.toml"),
        )
        .unwrap();
        assert_eq!(cfg.ui.width, 640);
        assert_eq!(cfg.launcher.mode, LaunchMode::Mock);
        assert_eq!(cfg.paths.platform, "h700");
    }

    #[test]
    fn legacy_minarch_config_still_deserializes_as_native_player() {
        // Ancient config.toml files may carry `mode = "minarch"` and a
        // `launcher.minarch` path. Neither may break loading: both are treated
        // as the native Rust player and the obsolete key is ignored.
        let cfg = Config::parse(
            r#"
[launcher]
mode = "minarch"
minarch = "/mnt/sdcard/.system/h700/bin/minarch.elf"
"#,
            Path::new("legacy.toml"),
        )
        .unwrap();
        assert_eq!(cfg.launcher.mode, LaunchMode::Player);
        assert_eq!(cfg.launcher.mode.to_string(), "player");
    }

    #[test]
    fn rejects_tiny_screen() {
        let mut cfg = Config::default();
        cfg.ui.width = 100;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn resolves_paths_from_sdcard() {
        let mut cfg = Config::default();
        cfg.paths.sdcard = PathBuf::from("/sdcard");
        cfg.paths.roms = PathBuf::new();
        let paths = cfg.resolved();
        assert_eq!(paths.roms, PathBuf::from("/sdcard/Roms"));
        assert_eq!(paths.cores, PathBuf::from("/sdcard/.system/h700/cores"));
        assert_eq!(paths.emus, PathBuf::from("/sdcard/Emus/h700"));
    }

    #[test]
    fn child_env_contains_nextui_contract() {
        let cfg = Config::default();
        let env = cfg.resolved().child_env();
        let has = |key: &str| env.iter().any(|(k, _)| k == key);
        assert!(has("SDCARD_PATH"));
        assert!(has("CORES_PATH"));
        assert!(has("SDL_VIDEODRIVER"));
    }

    #[test]
    fn core_mapping_is_case_insensitive() {
        let cfg = Config::parse(
            r#"
[cores]
GBA = "mgba_libretro.so"
PS = "pcsx_rearmed_libretro.so"
"#,
            Path::new("test.toml"),
        )
        .unwrap();
        assert_eq!(cfg.core_for_tag("GBA"), Some("mgba_libretro.so"));
        assert_eq!(cfg.core_for_tag("gba"), Some("mgba_libretro.so"));
        assert_eq!(cfg.core_for_tag("PS"), Some("pcsx_rearmed_libretro.so"));
        assert_eq!(cfg.core_for_tag("SNES"), None);
    }

    #[test]
    fn core_order_is_preserved_from_the_config_file() {
        let cfg = Config::parse(
            r#"
[cores]
SNES = "snes9x_libretro.so"
GBA = "mgba_libretro.so"
NES = "fceumm_libretro.so"
"#,
            Path::new("test.toml"),
        )
        .unwrap();
        assert_eq!(
            cfg.cores.keys().map(String::as_str).collect::<Vec<_>>(),
            ["SNES", "GBA", "NES"]
        );
    }

    #[test]
    fn rejects_empty_core_mapping() {
        let cfg = Config::parse("[cores]\nGBA = \"\"\n", Path::new("test.toml"));
        assert!(cfg.is_err());
    }

    #[test]
    fn resolves_paths_without_nextui_folders() {
        let mut cfg = Config::default();
        cfg.paths.sdcard = PathBuf::from("/sdcard");
        let paths = cfg.resolved();
        assert_eq!(paths.bios, PathBuf::from("/sdcard/Bios"));
        assert_eq!(paths.saves, PathBuf::from("/sdcard/Saves"));
        assert_eq!(paths.logs, PathBuf::from("/sdcard/logs"));
        assert_eq!(
            paths.userdata,
            PathBuf::from("/sdcard/.system/h700/userdata")
        );
        assert_eq!(
            paths.shared_userdata,
            PathBuf::from("/sdcard/.system/h700/userdata/shared")
        );
    }
}
