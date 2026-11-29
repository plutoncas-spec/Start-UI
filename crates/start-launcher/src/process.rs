use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use crate::plan::LaunchPlan;

/// Render an externally spawned plan as a POSIX shell command. Native player
/// plans are described but never handed to a shell: they run in-process.
pub fn command_line(plan: &LaunchPlan) -> String {
    match plan {
        LaunchPlan::Pak { script, rom, .. } => format!(
            "{} {} {}",
            shell_quote("/bin/sh"),
            quote_path(script),
            quote_path(rom)
        ),
        LaunchPlan::Player { core, .. } => {
            format!("native player {}", quote_path(core))
        }
        LaunchPlan::Mock { command } => command.clone(),
        LaunchPlan::Command { program, args } => {
            let mut parts = vec![quote_path(program)];
            parts.extend(args.iter().map(|arg| shell_quote(arg)));
            parts.join(" ")
        }
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn quote_path(path: &Path) -> String {
    shell_quote(&path.to_string_lossy())
}

/// Spawn an external plan, optionally redirecting output to a log file.
///
/// Native player plans are rejected here: the device backend calls
/// `start_player::run` directly and never forks a shell or a handoff binary.
pub fn spawn(plan: &LaunchPlan, env: &[(String, String)], log: Option<&Path>) -> io::Result<Child> {
    let mut command = command_for(plan)?;
    for (key, value) in env {
        command.env(key, value);
    }

    if let Some((_, home)) = env.iter().find(|(key, _)| key == "HOME") {
        if Path::new(home).is_dir() {
            command.current_dir(home);
        }
    }

    command.stdin(Stdio::null());

    if let Some(path) = log {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        let errors = file.try_clone()?;
        command
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(errors));
    } else {
        command.stdout(Stdio::null()).stderr(Stdio::null());
    }

    command.spawn()
}

pub fn run_blocking(
    plan: &LaunchPlan,
    env: &[(String, String)],
    log: Option<&Path>,
) -> io::Result<std::process::ExitStatus> {
    let mut child = spawn(plan, env, log)?;
    child.wait()
}

fn command_for(plan: &LaunchPlan) -> io::Result<Command> {
    match plan {
        LaunchPlan::Pak { script, rom, .. } => {
            let mut command = Command::new("/bin/sh");
            command.arg(script).arg(rom);
            Ok(command)
        }
        LaunchPlan::Player { .. } => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the native player runs in-process; use start_player::run",
        )),
        LaunchPlan::Mock { command } => {
            let mut process = Command::new("/bin/sh");
            process.arg("-c").arg(command);
            Ok(process)
        }
        LaunchPlan::Command { program, args } => {
            let mut command = Command::new(program);
            command.args(args);
            Ok(command)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_command_runs_and_exits() {
        let plan = LaunchPlan::Mock {
            command: "true".into(),
        };
        let status = run_blocking(&plan, &[], None).unwrap();
        assert!(status.success());
    }

    #[test]
    fn mock_command_receives_environment() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("marker");
        let plan = LaunchPlan::Mock {
            command: "printf '%s' \"$START_UI_TEST\" > \"$MARKER\"".into(),
        };
        let env = vec![
            ("START_UI_TEST".into(), "hello".into()),
            ("MARKER".into(), marker.to_string_lossy().into_owned()),
        ];
        let status = run_blocking(&plan, &env, None).unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "hello");
    }

    #[test]
    fn shell_quote_escapes_single_quotes() {
        assert_eq!(shell_quote("plain"), "'plain'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn command_line_quotes_external_paths() {
        let plan = LaunchPlan::Command {
            program: Path::new("/sd/bin/emu").into(),
            args: vec!["Mario's Game.gba".into()],
        };
        assert_eq!(command_line(&plan), "'/sd/bin/emu' 'Mario'\\''s Game.gba'");
    }

    #[test]
    fn native_player_is_described_but_never_spawned() {
        let plan = LaunchPlan::Player {
            core: Path::new("/sd/cores/mgba_libretro.so").into(),
            rom: Path::new("/sd/Roms/GBA/Test.gba").into(),
        };
        assert_eq!(
            command_line(&plan),
            "native player '/sd/cores/mgba_libretro.so'"
        );
        let error = spawn(&plan, &[], None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    }
}
