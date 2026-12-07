//! Running the package-manager commands that add the packages an applied plan lists, in the project.

use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, ensure};
use cuilo_core::engine::InstallCommand;
use cuilo_core::process::{self, RunError};

/// How long one package-manager command may run before cuilo stops it.
const TIMEOUT: Duration = Duration::from_mins(15);

/// What every failure adds: the plan is already applied.
const APPLIED: &str = "the generated files are applied, so add the packages yourself";

/// Runs `commands` one after another in the project at `root`, printing each first, with the user's whole
/// environment, which holds the package registries' configuration.
pub(super) fn run(commands: &[InstallCommand], root: &Path) -> anyhow::Result<()> {
	let (path, pathext) = (env::var_os("PATH"), env::var_os("PATHEXT"));
	for command in commands {
		eprintln!("$ {command}");
		let program = program(command, cfg!(windows), path.as_deref(), pathext.as_deref())?;
		run_one(command, &program, root, TIMEOUT)?;
	}
	Ok(())
}

/// The file to start for `command`: the first one in an absolute folder of `path`, with an extension from `pathext`
/// on `windows`, so `npm`, `pnpm` and `yarn` find their `.cmd` shims there.
fn program(
	command: &InstallCommand,
	windows: bool,
	path: Option<&OsStr>,
	pathext: Option<&OsStr>,
) -> anyhow::Result<PathBuf> {
	process::find(&command.program, path, &process::extensions(windows, pathext)).ok_or_else(|| {
		anyhow!(
			"`{}` is not on PATH, so `{command}` did not run; {APPLIED}",
			command.program
		)
	})
}

/// Runs `command` from the file `program` in `root`, stopping it after `timeout`.
fn run_one(command: &InstallCommand, program: &Path, root: &Path, timeout: Duration) -> anyhow::Result<()> {
	let status = process::run_visible(program, &command.args, root, timeout).map_err(|error| match error {
		RunError::TimedOut(_) => anyhow!(
			"`{command}` was still running after {}, so cuilo stopped it; {APPLIED}",
			spoken(timeout)
		),
		error => anyhow!("could not run `{command}`: {error}; {APPLIED}"),
	})?;
	ensure!(status.success(), "`{command}` failed ({status}); {APPLIED}");
	Ok(())
}

/// `limit` in words: `15 minutes`, or `90 seconds` when it is not whole minutes.
fn spoken(limit: Duration) -> String {
	let seconds = limit.as_secs();
	let (count, unit) = if seconds >= 60 && seconds.is_multiple_of(60) {
		(seconds / 60, "minute")
	} else {
		(seconds, "second")
	};
	let plural = if count == 1 { "" } else { "s" };
	format!("{count} {unit}{plural}")
}

#[cfg(test)]
mod tests {
	use std::fs;

	use super::*;

	fn command(program: &str, args: &[&str]) -> InstallCommand {
		InstallCommand {
			program: program.to_owned(),
			args: args.iter().map(|arg| (*arg).to_owned()).collect(),
		}
	}

	#[test]
	fn program_should_find_the_cmd_shims_on_windows_in_absolute_path_folders() -> Result<(), Box<dyn std::error::Error>> {
		let shims = tempfile::tempdir()?;
		for file in ["npm", "npm.cmd", "npm.ps1", "pnpm.cmd", "yarn.cmd", "bun.exe"] {
			fs::write(shims.path().join(file), "")?;
		}
		let path = env::join_paths([Path::new("."), Path::new("relative"), shims.path()])?;
		let windows = |name: &str| program(&command(name, &["add", "zod"]), true, Some(&path), None);

		assert_eq!(windows("npm")?, shims.path().join("npm.cmd"));
		assert_eq!(windows("pnpm")?, shims.path().join("pnpm.cmd"));
		assert_eq!(windows("yarn")?, shims.path().join("yarn.cmd"));
		assert_eq!(windows("bun")?, shims.path().join("bun.exe"));
		assert_eq!(
			program(&command("npm", &[]), true, Some(&path), Some(OsStr::new(".EXE"))).ok(),
			None
		);
		assert_eq!(
			program(&command("npm", &[]), false, Some(&path), None)?,
			shims.path().join("npm")
		);
		assert_eq!(
			windows("deno").map_err(|error| error.to_string()),
			Err(
				"`deno` is not on PATH, so `deno add zod` did not run; the generated files are applied, so add the packages yourself"
					.to_owned()
			)
		);
		Ok(())
	}

	#[test]
	fn spoken_should_name_whole_minutes_and_else_seconds() {
		assert_eq!(spoken(TIMEOUT), "15 minutes");
		assert_eq!(spoken(Duration::from_mins(1)), "1 minute");
		assert_eq!(spoken(Duration::from_secs(90)), "90 seconds");
		assert_eq!(spoken(Duration::from_secs(1)), "1 second");
	}

	/// Writes `script` as the executable `name` in `dir`. A child process writes it, so this multi-threaded test
	/// process never holds it open for writing: on Linux, a process another test forks meanwhile would keep it busy
	/// (`ETXTBSY`).
	#[cfg(unix)]
	fn fake_manager(dir: &Path, name: &str, script: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
		use std::io::Write as _;

		let file = dir.join(name);
		let mut child = std::process::Command::new("/bin/sh")
			.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
			.arg(&file)
			.stdin(std::process::Stdio::piped())
			.spawn()?;
		child.stdin.take().ok_or("no stdin")?.write_all(script.as_bytes())?;
		if child.wait()?.success() {
			Ok(file)
		} else {
			Err(format!("could not write {}", file.display()).into())
		}
	}

	#[cfg(unix)]
	#[test]
	fn a_manager_should_run_in_the_project_with_the_user_environment() -> Result<(), Box<dyn std::error::Error>> {
		let (bin, project) = (tempfile::tempdir()?, tempfile::tempdir()?);
		let manager = fake_manager(
			bin.path(),
			"pnpm",
			"#!/bin/sh\npwd -P > ran.txt\nprintf '%s\\n' \"$CARGO_PKG_NAME\" \"$@\" >> ran.txt\n",
		)?;

		run_one(&command("pnpm", &["add", "zod@^4"]), &manager, project.path(), TIMEOUT)?;

		let ran = fs::read_to_string(project.path().join("ran.txt"))?;
		let package = env::var("CARGO_PKG_NAME").unwrap_or_default();
		let expected = format!("{}\n{package}\nadd\nzod@^4\n", project.path().canonicalize()?.display());
		assert_eq!(ran, expected);
		Ok(())
	}

	#[cfg(unix)]
	#[test]
	fn a_manager_that_runs_too_long_should_be_stopped() -> Result<(), Box<dyn std::error::Error>> {
		let (bin, project) = (tempfile::tempdir()?, tempfile::tempdir()?);
		let manager = fake_manager(bin.path(), "pnpm", "#!/bin/sh\nexec sleep 30\n")?;
		let started = std::time::Instant::now();

		let error = run_one(
			&command("pnpm", &["add", "zod"]),
			&manager,
			project.path(),
			Duration::from_secs(1),
		)
		.map_err(|error| error.to_string());

		assert_eq!(
			error,
			Err(
				"`pnpm add zod` was still running after 1 second, so cuilo stopped it; the generated files are applied, so add the packages yourself"
					.to_owned()
			)
		);
		assert!(
			started.elapsed() < Duration::from_secs(20),
			"it waited {:?}",
			started.elapsed()
		);
		Ok(())
	}

	#[cfg(unix)]
	#[test]
	fn a_manager_that_fails_should_say_the_plan_is_applied() -> Result<(), Box<dyn std::error::Error>> {
		let (bin, project) = (tempfile::tempdir()?, tempfile::tempdir()?);
		let manager = fake_manager(bin.path(), "npm", "#!/bin/sh\nexit 3\n")?;

		let error = run_one(&command("npm", &["install", "zod"]), &manager, project.path(), TIMEOUT)
			.map_err(|error| error.to_string());

		assert!(
			error
				.as_ref()
				.is_err_and(|error| error.starts_with("`npm install zod` failed (exit status: 3)")),
			"{error:?}"
		);
		Ok(())
	}
}
