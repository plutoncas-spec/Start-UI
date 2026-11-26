use std::path::PathBuf;

use start_core::{Config, Game, LaunchMode, ResolvedPaths, System};

/// Fully resolved description of what to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchPlan {
    Pak {
        script: PathBuf,
        rom: PathBuf,
        tag: String,
    },
    Minarch {
        minarch: PathBuf,
        core: PathBuf,
        rom: PathBuf,
    },
    Mock {
        command: String,
    },
    Command {
        program: PathBuf,
        args: Vec<String>,
    },
}

impl LaunchPlan {
    pub fn describe(&self) -> String {
        match self {
            LaunchPlan::Pak { script, .. } => format!("pak {}", script.display()),
            LaunchPlan::Minarch { core, .. } => {
                format!(
                    "minarch {}",
                    core.file_name().unwrap_or_default().to_string_lossy()
                )
            }
            LaunchPlan::Mock { command } => format!("mock `{command}`"),
            LaunchPlan::Command { program, .. } => format!("command {}", program.display()),
        }
    }
}

/// Pick the emulator entry point for a game.
///
/// `auto` prefers a NextUI-compatible pak, then a configured `minarch`, and
/// finally a mock command so the handoff can be exercised on a desktop.
pub fn resolve(
    config: &Config,
    paths: &ResolvedPaths,
    system: &System,
    game: &Game,
) -> Result<LaunchPlan, LaunchError> {
    let pak = pak_script(paths, &system.tag);

    match config.launcher.mode {
        LaunchMode::Pak => pak
            .map(|script| LaunchPlan::Pak {
                script,
                rom: game.path.clone(),
                tag: system.tag.clone(),
            })
            .ok_or_else(|| LaunchError::MissingPak(system.tag.clone())),
        // The device backend runs this plan through start-player; other
        // backends hand the same core/ROM pair to minarch.
        LaunchMode::Player | LaunchMode::Minarch => Ok(minarch_plan(config, paths, system, game)),
        LaunchMode::Mock => mock_plan(config),
        LaunchMode::Command => command_plan(config, paths, system, game),
        LaunchMode::Auto => {
            if let Some(script) = pak {
                Ok(LaunchPlan::Pak {
                    script,
                    rom: game.path.clone(),
                    tag: system.tag.clone(),
                })
            } else if !config.launcher.minarch.as_os_str().is_empty() {
                Ok(minarch_plan(config, paths, system, game))
            } else {
                mock_plan(config)
            }
        }
    }
}

/// NextUI lookup order: external paks first, then built-in system paks.
pub fn pak_script(paths: &ResolvedPaths, tag: &str) -> Option<PathBuf> {
    let pak = format!("{tag}.pak");
    let external = paths.emus.join(&pak).join("launch.sh");
    if external.is_file() {
        return Some(external);
    }
    let internal = paths
        .system
        .join("paks")
        .join("Emus")
        .join(pak)
        .join("launch.sh");
    internal.is_file().then_some(internal)
}

fn minarch_plan(
    config: &Config,
    paths: &ResolvedPaths,
    system: &System,
    game: &Game,
) -> LaunchPlan {
    let minarch = if config.launcher.minarch.as_os_str().is_empty() {
        PathBuf::from("minarch.elf")
    } else {
        config.launcher.minarch.clone()
    };
    // `[cores]` is the primary source. `launcher.core` remains a global
    // fallback, and the tag-derived name keeps older configurations working.
    let core_name = config
        .core_for_tag(&system.tag)
        .map(str::trim)
        .filter(|core| !core.is_empty())
        .or_else(|| {
            let global = config.launcher.core.trim();
            (!global.is_empty()).then_some(global)
        })
        .map(str::to_string)
        .unwrap_or_else(|| system.tag.to_ascii_lowercase());
    let core_file = if core_name.ends_with(".so") {
        core_name
    } else {
        format!("{core_name}_libretro.so")
    };
    LaunchPlan::Minarch {
        minarch,
        core: paths.cores.join(core_file),
        rom: game.path.clone(),
    }
}

fn mock_plan(config: &Config) -> Result<LaunchPlan, LaunchError> {
    let command = config.launcher.mock_command.trim();
    if command.is_empty() {
        return Err(LaunchError::MissingCommand);
    }
    Ok(LaunchPlan::Mock {
        command: command.to_string(),
    })
}

fn command_plan(
    config: &Config,
    paths: &ResolvedPaths,
    system: &System,
    game: &Game,
) -> Result<LaunchPlan, LaunchError> {
    let mut parts = config.launcher.command.iter();
    let program = parts.next().ok_or(LaunchError::MissingCommand)?;
    let program = expand(program, paths, system, game);
    let args = parts
        .map(|part| expand(part, paths, system, game))
        .collect();
    Ok(LaunchPlan::Command {
        program: PathBuf::from(program),
        args,
    })
}

fn expand(template: &str, paths: &ResolvedPaths, system: &System, game: &Game) -> String {
    template
        .replace("{rom}", &game.path.to_string_lossy())
        .replace("{system}", &system.tag)
        .replace("{sdcard}", &paths.sdcard.to_string_lossy())
        .replace("{name}", &game.name)
        .replace("{core}", &paths.cores.to_string_lossy())
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LaunchError {
    #[error("no emulator pak found for system {0}")]
    MissingPak(String),
    #[error("launcher.command is empty or launcher.mock_command is empty")]
    MissingCommand,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, Config, ResolvedPaths, System, Game) {
        let temp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.sdcard = temp.path().to_path_buf();
        config.paths.roms = temp.path().join("Roms");
        let paths = config.resolved();

        let system = System {
            name: "Game Boy Advance".into(),
            tag: "GBA".into(),
            dir: paths.roms.join("Game Boy Advance (GBA)"),
            games: Vec::new(),
        };
        let game = Game {
            name: "Test".into(),
            path: system.dir.join("Test.gba"),
        };
        (temp, config, paths, system, game)
    }

    #[test]
    fn auto_prefers_pak() {
        let (temp, config, paths, system, game) = fixture();
        let script = temp.path().join("Emus/h700/GBA.pak/launch.sh");
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&script, b"#!/bin/sh\n").unwrap();

        let plan = resolve(&config, &paths, &system, &game).unwrap();
        assert_eq!(
            plan,
            LaunchPlan::Pak {
                script,
                rom: game.path.clone(),
                tag: "GBA".into()
            }
        );
    }

    #[test]
    fn auto_falls_back_to_mock() {
        let (_temp, config, paths, system, game) = fixture();
        let plan = resolve(&config, &paths, &system, &game).unwrap();
        assert!(matches!(plan, LaunchPlan::Mock { .. }));
    }

    #[test]
    fn player_resolves_the_same_core_and_rom() {
        let (_temp, mut config, paths, system, game) = fixture();
        config.launcher.mode = LaunchMode::Player;
        let plan = resolve(&config, &paths, &system, &game).unwrap();
        assert_eq!(
            plan,
            LaunchPlan::Minarch {
                minarch: PathBuf::from("minarch.elf"),
                core: paths.cores.join("mgba_libretro.so"),
                rom: game.path.clone(),
            }
        );
    }

    #[test]
    fn minarch_uses_the_default_core_for_the_tag() {
        let (_temp, mut config, paths, system, game) = fixture();
        config.launcher.mode = LaunchMode::Minarch;
        config.launcher.minarch = PathBuf::from("/bin/true");
        let plan = resolve(&config, &paths, &system, &game).unwrap();
        match plan {
            LaunchPlan::Minarch { core, .. } => {
                assert!(core.ends_with("mgba_libretro.so"));
            }
            other => panic!("unexpected plan: {other:?}"),
        }
    }

    #[test]
    fn configured_core_overrides_tag_and_global_fallback() {
        let (_temp, mut config, paths, system, game) = fixture();
        config.launcher.mode = LaunchMode::Minarch;
        config.launcher.core = "default_libretro.so".into();
        config.cores.insert("GBA".into(), "mgba_libretro.so".into());
        let plan = resolve(&config, &paths, &system, &game).unwrap();
        match plan {
            LaunchPlan::Minarch { core, .. } => {
                assert!(core.ends_with("mgba_libretro.so"));
            }
            other => panic!("unexpected plan: {other:?}"),
        }
    }

    #[test]
    fn configured_core_matches_tag_case_insensitively() {
        let (_temp, mut config, paths, system, game) = fixture();
        config.launcher.mode = LaunchMode::Minarch;
        config.cores.insert("GBA".into(), "mgba_libretro.so".into());
        let lowercase_tag = System {
            tag: "gba".into(),
            ..system
        };
        let plan = resolve(&config, &paths, &lowercase_tag, &game).unwrap();
        match plan {
            LaunchPlan::Minarch { core, .. } => {
                assert!(core.ends_with("mgba_libretro.so"));
            }
            other => panic!("unexpected plan: {other:?}"),
        }
    }

    #[test]
    fn command_expands_placeholders() {
        let (_temp, mut config, paths, system, game) = fixture();
        config.launcher.mode = LaunchMode::Command;
        config.launcher.command = vec![
            "/bin/echo".into(),
            "{system}".into(),
            "{name}".into(),
            "{rom}".into(),
        ];
        let plan = resolve(&config, &paths, &system, &game).unwrap();
        match plan {
            LaunchPlan::Command { program, args } => {
                assert_eq!(program, PathBuf::from("/bin/echo"));
                assert_eq!(args[0], "GBA");
                assert_eq!(args[1], "Test");
                assert!(args[2].ends_with("Test.gba"));
            }
            other => panic!("unexpected plan: {other:?}"),
        }
    }

    #[test]
    fn explicit_pak_mode_errors_when_missing() {
        let (_temp, mut config, paths, system, game) = fixture();
        config.launcher.mode = LaunchMode::Pak;
        assert_eq!(
            resolve(&config, &paths, &system, &game),
            Err(LaunchError::MissingPak("GBA".into()))
        );
    }
}
