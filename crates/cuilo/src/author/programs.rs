//! `gh` and `git` for the `pack` commands, found outside the project and run without a shell from a neutral folder,
//! so neither a program the project puts on `PATH` nor the config of the folder cuilo was started in can steer them.

use std::env;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use cuilo_core::process;
use cuilo_core::workspace::user_cache_dir;

/// How long one `gh` or `git` command may run; uploading a release is the slowest.
const TIMEOUT: Duration = Duration::from_mins(15);

/// What a finished command wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Ran {
	/// Whether it exited with 0.
	pub(super) success: bool,
	/// Standard output.
	pub(super) stdout: String,
	/// Standard error.
	pub(super) stderr: String,
}

/// Runs other programs; a trait so tests can answer for them.
pub(super) trait Programs {
	/// Runs `program` with `args`, writing `input` to its stdin, and returns what it wrote; an error only when it
	/// could not run.
	fn run(&self, program: &str, args: &[String], input: &str) -> anyhow::Result<Ran>;
}

/// The programs in the absolute `PATH` folders outside the project, as [`process::locate`] finds them, started in
/// cuilo's cache folder, or the home folder, with the environment cuilo has, so `gh` keeps its login.
#[derive(Clone, Copy, Debug)]
pub(super) struct System;

impl Programs for System {
	fn run(&self, program: &str, args: &[String], input: &str) -> anyhow::Result<Ran> {
		let file = process::locate(program).map_err(|error| {
			if error.not_found() {
				anyhow!("`{program}` is not on PATH outside the project")
			} else {
				anyhow!("could not run `{program}`: {error}")
			}
		})?;
		let folder = process::neutral_dir(user_cache_dir(), env::home_dir())
			.ok_or_else(|| anyhow!("found no cache or home folder to run `{program}` in"))?;
		let windows = [("NoDefaultCurrentDirectoryInExePath", OsStr::new("1"))];
		let extra: &[(&str, &OsStr)] = if cfg!(windows) { &windows } else { &[] };
		let output =
			process::run_in(&file, args, input.as_bytes().to_vec(), TIMEOUT, Some(&folder), extra).map_err(|error| {
				if error.not_found() {
					anyhow!("`{program}` is not installed")
				} else {
					anyhow!("could not run `{program}`: {error}")
				}
			})?;
		Ok(Ran {
			success: output.status.success(),
			stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
			stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
		})
	}
}

/// `program` and `args` as one line for the user to read, quoting arguments with spaces or quotes.
pub(super) fn command_line(program: &str, args: &[String]) -> String {
	args.iter().fold(program.to_owned(), |mut line, arg| {
		if arg.is_empty() || arg.contains([' ', '"', '\'', '\t']) {
			let _ = write!(line, " \"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""));
		} else {
			let _ = write!(line, " {arg}");
		}
		line
	})
}

/// The git repository a pack folder is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Repository {
	/// The work tree's top folder.
	pub(super) top: PathBuf,
	/// Its GitHub repository, as `owner/name`, from the `origin` remote.
	pub(super) github: String,
	/// The commit checked out.
	pub(super) head: String,
}

impl Repository {
	/// The repository of the folder `dir`.
	pub(super) fn open(programs: &dyn Programs, dir: &Path) -> anyhow::Result<Self> {
		let top = git(programs, dir, &["rev-parse", "--show-toplevel"])
			.with_context(|| format!("`{}` is not in a git repository", dir.display()))?;
		let head = git(programs, dir, &["rev-parse", "--verify", "HEAD"]).context("the repository has no commit yet")?;
		let origin = git(programs, dir, &["config", "--get", "remote.origin.url"])
			.context("the repository has no `origin` remote; add the GitHub repository as `origin`")?;
		let github =
			github_repository(&origin).ok_or_else(|| anyhow!("`origin` is `{origin}`, which is not a GitHub repository"))?;
		let top = PathBuf::from(top);
		Ok(Self {
			top: top.canonicalize().unwrap_or(top),
			github,
			head,
		})
	}
}

/// The first line `git -C dir args` prints, trimmed; an error with git's message unless it succeeds.
pub(super) fn git(programs: &dyn Programs, dir: &Path, args: &[&str]) -> anyhow::Result<String> {
	let ran = run_git(programs, dir, args)?;
	if !ran.success {
		bail!("`git {}` failed: {}", args.join(" "), ran.stderr.trim());
	}
	Ok(ran.stdout.lines().next().unwrap_or_default().trim().to_owned())
}

/// Runs `git -C dir args` with git's file-system monitor off, so the repository's config starts no other program.
pub(super) fn run_git(programs: &dyn Programs, dir: &Path, args: &[&str]) -> anyhow::Result<Ran> {
	let dir = dir
		.to_str()
		.ok_or_else(|| anyhow!("`{}` is not a UTF-8 path", dir.display()))?;
	let mut all: Vec<String> = ["-c", "core.fsmonitor=false", "-C", dir]
		.iter()
		.map(ToString::to_string)
		.collect();
	all.extend(args.iter().map(ToString::to_string));
	programs.run("git", &all, "")
}

/// `owner/name` of a GitHub remote URL, e.g. `git@github.com:acme/packs.git` or `https://github.com/acme/packs`.
pub(super) fn github_repository(url: &str) -> Option<String> {
	let rest = [
		"git@github.com:",
		"ssh://git@github.com/",
		"https://github.com/",
		"git://github.com/",
	]
	.iter()
	.find_map(|prefix| url.trim().strip_prefix(prefix))?;
	let rest = rest.trim_end_matches('/');
	let rest = rest.strip_suffix(".git").unwrap_or(rest);
	let (owner, name) = rest.split_once('/')?;
	let valid = |part: &str| {
		!part.is_empty()
			&& !part.starts_with('.')
			&& part
				.chars()
				.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
	};
	(valid(owner) && valid(name)).then(|| format!("{owner}/{name}"))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn github_repository_should_read_ssh_and_https_remotes_only() {
		for url in [
			"git@github.com:acme/packs.git",
			"https://github.com/acme/packs",
			"https://github.com/acme/packs.git/",
			"ssh://git@github.com/acme/packs.git\n",
		] {
			assert_eq!(github_repository(url).as_deref(), Some("acme/packs"), "{url}");
		}
		for url in [
			"https://gitlab.com/acme/packs.git",
			"https://github.com/acme",
			"https://github.com/acme/packs/tree/main",
			"git@github.com:acme/../x.git",
		] {
			assert_eq!(github_repository(url), None, "{url}");
		}
	}

	#[test]
	fn command_line_should_quote_arguments_with_spaces() {
		let args = ["release", "create", "--title", "acme-ui 1.0.0", "--notes-file", "-"].map(str::to_owned);

		assert_eq!(
			command_line("gh", &args),
			r#"gh release create --title "acme-ui 1.0.0" --notes-file -"#
		);
	}
}
