use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use crate::plan::LaunchPlan;

/// Handoff file used by the self-contained `MinUI.pak/launch.sh`.
pub const NEXT_PATH: &str = "/tmp/next";

/// Write the command that the boot script must run after Start-UI exits.
pub fn queue_next(command: &str) -> io::Result<()> {
    write_command(Path::new(NEXT_PATH), command)
}

fn write_command(path: &Path, command: &str) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(command.as_bytes())?;
    file.sync_all()
}

/// Render a plan as a POSIX shell command with safely quoted paths.
pub fn command_line(plan: &LaunchPlan) -> String {
    match plan {
        LaunchPlan::Pak { script, rom, .. } => format!(
            "{} {} {}",
            shell_quote("/bin/sh"),
            quote_path(script),
            quote_path(rom)
        ),
        LaunchPlan::Minarch {
            minarch, core, rom, ..
        } => format!(
            "{} {} {}",
            quote_path(minarch),
            quote_path(core),
            quote_path(rom)
        ),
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

/// Spawn the plan, optionally redirecting output to a log file.
///
/// The child inherits the NextUI environment and runs from `$HOME` when that
/// directory exists, exactly like the stock `launch.sh` scripts.
pub fn spawn(plan: &LaunchPlan, env: &[(String, String)], log: Option<&Path>) -> io::Result<Child> {
    let mut command = command_for(plan);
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

fn command_for(plan: &LaunchPlan) -> Command {
    match plan {
        LaunchPlan::Pak { script, rom, .. } => {
            let mut command = Command::new("/bin/sh");
            command.arg(script).arg(rom);
            command
        }
        LaunchPlan::Minarch {
            minarch, core, rom, ..
        } => {
            let mut command = Command::new(minarch);
            command.arg(core).arg(rom);
            command
        }
        LaunchPlan::Mock { command } => {
            let mut process = Command::new("/bin/sh");
            process.arg("-c").arg(command);
            process
        }
        LaunchPlan::Command { program, args } => {
            let mut command = Command::new(program);
            command.args(args);
            command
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
    fn command_line_quotes_minarch_paths() {
        let plan = LaunchPlan::Minarch {
            minarch: Path::new("/sd/cores/minarch.elf").into(),
            core: Path::new("/sd/cores/mgba_libretro.so").into(),
            rom: Path::new("/sd/Roms/GBA/Mario's Game.gba").into(),
        };
        assert_eq!(
            command_line(&plan),
            "'/sd/cores/minarch.elf' '/sd/cores/mgba_libretro.so' '/sd/Roms/GBA/Mario'\\''s Game.gba'"
        );
    }

    #[test]
    fn write_command_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("next");
        write_command(&path, "'/bin/true'").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "'/bin/true'");
    }
}
