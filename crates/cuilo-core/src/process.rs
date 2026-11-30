//! Running other programs with input on stdin, a time limit and bounded output. The user's own
//! tools, such as ast-grep and external patchers, run in a neutral folder with a minimal
//! environment, so the project cuilo works on cannot steer them.

use std::ffi::{OsStr, OsString};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{PoisonError, RwLock};
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};

use crate::brand;
use crate::workspace::user_cache_dir;

const POLL: Duration = Duration::from_millis(20);
const MAX_OUTPUT: u64 = 16 * 1024 * 1024;

/// The environment variables the user's tools keep, in any letter case: where programs, the home,
/// temporary and cache folders are, the locale, proxies and certificates, and the homes of the
/// package and Node.js version managers that `bunx` or `npx` need.
const KEPT_VARS: [&str; 46] = [
	"PATH",
	"PATHEXT",
	"HOME",
	"USER",
	"LOGNAME",
	"TMPDIR",
	"TMP",
	"TEMP",
	"LANG",
	"LC_ALL",
	"LC_CTYPE",
	"XDG_CACHE_HOME",
	"XDG_CONFIG_HOME",
	"XDG_DATA_HOME",
	"XDG_STATE_HOME",
	"XDG_RUNTIME_DIR",
	"HTTP_PROXY",
	"HTTPS_PROXY",
	"NO_PROXY",
	"ALL_PROXY",
	"SSL_CERT_FILE",
	"SSL_CERT_DIR",
	"NODE_EXTRA_CA_CERTS",
	"USERPROFILE",
	"HOMEDRIVE",
	"HOMEPATH",
	"APPDATA",
	"LOCALAPPDATA",
	"PROGRAMDATA",
	"PROGRAMFILES",
	"PROGRAMFILES(X86)",
	"SYSTEMROOT",
	"SYSTEMDRIVE",
	"WINDIR",
	"COMSPEC",
	"NUMBER_OF_PROCESSORS",
	"PROCESSOR_ARCHITECTURE",
	"BUN_INSTALL",
	"PNPM_HOME",
	"VOLTA_HOME",
	"NVM_DIR",
	"FNM_DIR",
	"ASDF_DIR",
	"ASDF_DATA_DIR",
	"MISE_DATA_DIR",
	"COREPACK_HOME",
];

/// The canonical project folders whose programs the user's tools never start, whatever `PATH` says.
static PROJECTS: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());

/// What a finished program wrote.
#[derive(Debug)]
pub struct Output {
	/// How it exited.
	pub status: ExitStatus,
	/// Standard output, up to 16 MB.
	pub stdout: Vec<u8>,
	/// Standard error, up to 16 MB.
	pub stderr: Vec<u8>,
}

/// Why a program could not run to the end.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RunError {
	/// The program could not be started.
	#[error("could not start `{program}`: {source}")]
	Start {
		/// The program.
		program: String,
		/// The cause.
		source: io::Error,
	},
	/// The program is named by a relative path, which would name a file in the folder it runs in.
	#[error("`{0}` is a relative path; name a program on PATH or give its full path")]
	Relative(String),
	/// There is no folder to run it in.
	#[error("{0}")]
	NoFolder(String),
	/// It ran longer than allowed and was stopped.
	#[error("stopped after {0} seconds")]
	TimedOut(u64),
	/// Waiting for it failed.
	#[error("{0}")]
	Wait(io::Error),
}

impl RunError {
	/// Whether the program is not installed.
	#[must_use]
	pub fn not_found(&self) -> bool {
		matches!(self, Self::Start { source, .. } if source.kind() == io::ErrorKind::NotFound)
	}
}

/// Runs `program` with `args` in the folder `cwd`, or in the current one, with `env` added to
/// cuilo's environment, writing `input` to its stdin; stops it after `timeout`.
pub fn run_in(
	program: impl AsRef<OsStr>,
	args: &[String],
	input: Vec<u8>,
	timeout: Duration,
	cwd: Option<&Path>,
	env: &[(&str, &OsStr)],
) -> Result<Output, RunError> {
	let program = program.as_ref();
	let mut command = Command::new(program);
	if let Some(cwd) = cwd {
		command.current_dir(cwd);
	}
	command.envs(env.iter().copied()).args(args);
	finish(command, &program.to_string_lossy(), input, timeout)
}

/// Runs `program`, a file [`find`] got, with `args` in the folder `dir` and cuilo's whole environment, with nothing on
/// its stdin and both its outputs on cuilo's stderr, where the user sees them; stops it after `timeout`. On Windows,
/// a `.cmd` or `.bat` file it starts looks up no program in `dir`.
pub fn run_visible(program: &Path, args: &[String], dir: &Path, timeout: Duration) -> Result<ExitStatus, RunError> {
	let mut command = Command::new(program);
	command
		.current_dir(dir)
		.args(args)
		.stdin(Stdio::null())
		.stdout(io::stderr());
	if cfg!(windows) {
		command.env("NoDefaultCurrentDirectoryInExePath", "1");
	}
	let mut child = command.spawn().map_err(|source| RunError::Start {
		program: program.to_string_lossy().into_owned(),
		source,
	})?;
	wait(&mut child, timeout)
}

/// Runs the user's tool `program`, found by [`locate`], in `dir` with only the environment
/// variables in [`KEPT_VARS`], writing `input` to its stdin; stops it after `timeout`.
pub(crate) fn run_tool(
	program: &Path,
	args: &[impl AsRef<OsStr>],
	input: Vec<u8>,
	timeout: Duration,
	dir: &Path,
) -> Result<Output, RunError> {
	let mut command = Command::new(program);
	command
		.current_dir(dir)
		.env_clear()
		.envs(kept(env::vars_os(), &[]))
		.args(args);
	if cfg!(windows) {
		command.env("NoDefaultCurrentDirectoryInExePath", "1");
	}
	finish(command, &program.to_string_lossy(), input, timeout)
}

/// What a user's tool gets beyond the variables every tool keeps, such as `PATH`, `HOME` and the proxies.
#[derive(Clone, Copy, Debug, Default)]
pub struct ToolEnv<'a> {
	/// More variables it keeps from cuilo's environment, in any letter case, such as the token variables `gh` reads.
	pub keep: &'a [&'a str],
	/// Variables set for it.
	pub set: &'a [(&'a str, &'a str)],
}

/// Runs the user's tool `program`, found by [`locate`], in `dir`, such as the one [`tool_dir`] picks, with only the
/// environment variables every tool keeps and `env`, and nothing on its stdin; stops it after `timeout`.
pub fn run_user_tool(
	program: &Path,
	args: &[impl AsRef<OsStr>],
	env: &ToolEnv<'_>,
	timeout: Duration,
	dir: &Path,
) -> Result<Output, RunError> {
	let mut command = Command::new(program);
	command
		.current_dir(dir)
		.env_clear()
		.envs(kept(env::vars_os(), env.keep))
		.envs(env.set.iter().copied())
		.args(args);
	if cfg!(windows) {
		command.env("NoDefaultCurrentDirectoryInExePath", "1");
	}
	finish(command, &program.to_string_lossy(), Vec::new(), timeout)
}

/// The variables of `vars` that [`KEPT_VARS`] or `more` names.
fn kept<'a>(
	vars: impl Iterator<Item = (OsString, OsString)> + 'a,
	more: &'a [&'a str],
) -> impl Iterator<Item = (OsString, OsString)> + 'a {
	vars.filter(move |(name, _)| {
		name
			.to_str()
			.is_some_and(|name| KEPT_VARS.iter().chain(more).any(|kept| kept.eq_ignore_ascii_case(name)))
	})
}

/// Makes the user's tools, such as ast-grep and external patchers, skip every program inside the project at `root`:
/// one in its `node_modules/.bin` is the project's code, even when `npx`, `pnpm exec` or direnv put it first on
/// `PATH`.
pub fn skip_programs_in(root: &Path) {
	let root = canonical(root);
	let mut projects = PROJECTS.write().unwrap_or_else(PoisonError::into_inner);
	if !projects.contains(&root) {
		projects.push(root);
	}
}

/// The project folders [`skip_programs_in`] named.
fn projects() -> Vec<PathBuf> {
	PROJECTS.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The file to start for the user's tool `program`: a full path as given, or the first file by that
/// name in an absolute `PATH` folder, with an extension from `PATHEXT` on Windows, outside every project
/// [`skip_programs_in`] named. Never a relative path, which would name a file in the folder the tool runs in.
pub fn locate(program: &str) -> Result<PathBuf, RunError> {
	let path = Path::new(program);
	if path.is_absolute() {
		return Ok(path.to_path_buf());
	}
	if path.components().count() != 1 {
		return Err(RunError::Relative(program.to_owned()));
	}
	let extensions = extensions(cfg!(windows), env::var_os("PATHEXT").as_deref());
	find_outside(program, env::var_os("PATH").as_deref(), &extensions, &projects()).ok_or_else(|| RunError::Start {
		program: program.to_owned(),
		source: io::ErrorKind::NotFound.into(),
	})
}

/// The first file named `program` plus one of `extensions` in the absolute folders of `path`, leaving out each folder
/// and file that resolves, through links too, into one of the canonical folders `projects`.
fn find_outside(program: &str, path: Option<&OsStr>, extensions: &[String], projects: &[PathBuf]) -> Option<PathBuf> {
	let outside = |path: &Path| {
		let path = canonical(path);
		!projects.iter().any(|project| path.starts_with(project))
	};
	env::split_paths(path?)
		.filter(|dir| dir.is_absolute() && outside(dir))
		.find_map(|dir| {
			extensions
				.iter()
				.map(|extension| dir.join(format!("{program}{extension}")))
				.find(|file| file.is_file() && outside(file))
		})
}

/// `path` with every link resolved, or as it is when it cannot be.
fn canonical(path: &Path) -> PathBuf {
	fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Starts `command` with piped stdio, writes `input`, keeps at most [`MAX_OUTPUT`] bytes of each
/// output, and stops it after `timeout`.
fn finish(mut command: Command, program: &str, input: Vec<u8>, timeout: Duration) -> Result<Output, RunError> {
	let mut child = command
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()
		.map_err(|source| RunError::Start {
			program: program.to_owned(),
			source,
		})?;
	let stdin = child.stdin.take();
	let writer = thread::spawn(move || stdin.map(|mut stdin| stdin.write_all(&input)));
	let read = |pipe: Option<Box<dyn io::Read + Send>>| {
		thread::spawn(move || {
			let mut bytes = Vec::new();
			if let Some(pipe) = pipe {
				let _ = pipe.take(MAX_OUTPUT).read_to_end(&mut bytes);
			}
			bytes
		})
	};
	let stdout = read(
		child
			.stdout
			.take()
			.map(|pipe| Box::new(pipe) as Box<dyn io::Read + Send>),
	);
	let stderr = read(
		child
			.stderr
			.take()
			.map(|pipe| Box::new(pipe) as Box<dyn io::Read + Send>),
	);

	let status = wait(&mut child, timeout)?;
	let _ = writer.join();
	Ok(Output {
		status,
		stdout: stdout.join().unwrap_or_default(),
		stderr: stderr.join().unwrap_or_default(),
	})
}

/// Waits for `child` to exit, and kills it once it has run longer than `timeout`.
fn wait(child: &mut Child, timeout: Duration) -> Result<ExitStatus, RunError> {
	let started = Instant::now();
	loop {
		match child.try_wait().map_err(RunError::Wait)? {
			Some(status) => return Ok(status),
			None if started.elapsed() > timeout => {
				let _ = child.kill();
				let _ = child.wait();
				return Err(RunError::TimedOut(timeout.as_secs()));
			}
			None => thread::sleep(POLL),
		}
	}
}

/// The folder the user's tools run in: the one [`neutral_dir`] picks, refused when a folder every
/// user can write to holds it, since tools such as `npx` look for packages in the folders above them.
pub fn tool_dir() -> Result<PathBuf, RunError> {
	let dir = neutral_dir(user_cache_dir(), env::home_dir()).ok_or_else(|| {
		RunError::NoFolder(format!(
			"found no cache or home folder to run it in; set {}CACHE_DIR",
			brand::ENV_PREFIX
		))
	})?;
	if let Some(shared) = shared_ancestor(&dir) {
		return Err(RunError::NoFolder(format!(
			"`{}` is inside `{}`, which every user can write to; set {}CACHE_DIR to a folder of your own",
			dir.display(),
			shared.display(),
			brand::ENV_PREFIX
		)));
	}
	Ok(dir)
}

/// `dir` or the first folder above it that every user can write to, such as `/tmp`.
#[cfg(unix)]
fn shared_ancestor(dir: &Path) -> Option<PathBuf> {
	use std::os::unix::fs::PermissionsExt as _;

	let real = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
	real
		.ancestors()
		.find(|folder| fs::metadata(folder).is_ok_and(|entry| entry.permissions().mode() & 0o002 != 0))
		.map(Path::to_path_buf)
}

/// Windows folders carry access lists, not modes, so none counts as shared.
#[cfg(not(unix))]
fn shared_ancestor(_dir: &Path) -> Option<PathBuf> {
	None
}

/// The folder to run a program in outside any project: `cache`, created when missing, else `home`;
/// never a relative folder, which would name one inside the caller's.
#[must_use]
pub fn neutral_dir(cache: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
	cache
		.filter(|cache| cache.is_absolute() && fs::create_dir_all(cache).is_ok())
		.or_else(|| home.filter(|home| home.is_absolute()))
}

/// The file extensions a program may have: on Windows the runnable ones `PATHEXT` lists, in its
/// order, so `npm` finds the `npm.cmd` shim; elsewhere none.
#[must_use]
pub fn extensions(windows: bool, pathext: Option<&OsStr>) -> Vec<String> {
	const RUNNABLE: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];
	if !windows {
		return vec![String::new()];
	}
	let listed: Vec<String> = pathext
		.and_then(OsStr::to_str)
		.unwrap_or_default()
		.split(';')
		.map(|extension| extension.trim().to_ascii_lowercase())
		.filter(|extension| RUNNABLE.contains(&extension.as_str()))
		.collect();
	if listed.is_empty() {
		RUNNABLE.map(str::to_owned).to_vec()
	} else {
		listed
	}
}

/// The first file named `program` plus one of `extensions` in the absolute folders of `path`.
#[must_use]
pub fn find(program: &str, path: Option<&OsStr>, extensions: &[String]) -> Option<PathBuf> {
	env::split_paths(path?).filter(|dir| dir.is_absolute()).find_map(|dir| {
		extensions
			.iter()
			.map(|extension| dir.join(format!("{program}{extension}")))
			.find(|file| file.is_file())
	})
}

/// What to start for the program `name`: on `windows`, the file [`find`] gets from `path` and
/// `pathext`, since Windows would also search cuilo's own folder and relative `PATH` folders;
/// elsewhere the name, for the system to look up. `None` when Windows has no such file.
#[must_use]
pub fn program(name: &str, windows: bool, path: Option<&OsStr>, pathext: Option<&OsStr>) -> Option<PathBuf> {
	if !windows {
		return Some(PathBuf::from(name));
	}
	find(name, path, &extensions(true, pathext))
}

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A new folder inside another that only this user can open, under a name nobody can guess or
/// create first, removed when dropped.
#[derive(Debug)]
pub struct Scratch(PathBuf);

impl Scratch {
	/// A new folder named `<prefix>-<random>` in `parent`, which is created when missing.
	pub fn new(parent: &Path, prefix: &str) -> io::Result<Self> {
		use std::hash::{BuildHasher as _, RandomState};

		fs::create_dir_all(parent)?;
		#[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix sets a mode"))]
		let mut builder = fs::DirBuilder::new();
		#[cfg(unix)]
		std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
		for _ in 0..8 {
			let token = RandomState::new().hash_one((std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
			let path = parent.join(format!("{prefix}-{token:016x}"));
			match builder.create(&path) {
				Ok(()) => return Ok(Self(path)),
				Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
				Err(error) => return Err(error),
			}
		}
		Err(io::Error::new(
			io::ErrorKind::AlreadyExists,
			"every folder name tried was taken",
		))
	}

	/// The folder.
	#[must_use]
	pub fn path(&self) -> &Path {
		&self.0
	}

	/// Writes `text` to a new file `name` in the folder and returns its path.
	pub fn write(&self, name: &str, text: &str) -> io::Result<PathBuf> {
		self.write_bytes(name, text.as_bytes())
	}

	/// Writes `bytes` to a new file `name` in the folder and returns its path.
	pub fn write_bytes(&self, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
		let path = self.0.join(name);
		fs::File::create_new(&path)?.write_all(bytes)?;
		Ok(path)
	}
}

impl Drop for Scratch {
	fn drop(&mut self) {
		let _ = fs::remove_dir_all(&self.0);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn kept_should_drop_every_variable_but_the_listed_ones_in_any_case() {
		let vars = [
			("PATH", "/usr/bin"),
			("Path", "C:\\Windows"),
			("SystemRoot", "C:\\Windows"),
			("https_proxy", "http://proxy:3128"),
			("HOME", "/home/me"),
			("NODE_OPTIONS", "--require ./evil.js"),
			("npm_config_registry", "https://evil.invalid"),
			("NPM_CONFIG_USERCONFIG", "/project/.npmrc"),
			("BUN_CONFIG_REGISTRY", "https://evil.invalid"),
			("AST_GREP_TRUST_DIR", "/project"),
			("GITHUB_TOKEN", "secret"),
			("CUILO_CACHE_DIR", "/cache"),
		]
		.map(|(name, value)| (OsString::from(name), OsString::from(value)));

		let names: Vec<String> = kept(vars.clone().into_iter(), &[])
			.map(|(name, _)| name.to_string_lossy().into_owned())
			.collect();
		let with_token: Vec<String> = kept(vars.into_iter(), &["github_token"])
			.map(|(name, _)| name.to_string_lossy().into_owned())
			.collect();

		assert_eq!(names, ["PATH", "Path", "SystemRoot", "https_proxy", "HOME"]);
		assert_eq!(
			with_token,
			["PATH", "Path", "SystemRoot", "https_proxy", "HOME", "GITHUB_TOKEN"]
		);
	}

	#[test]
	fn locate_should_refuse_relative_paths_and_take_full_ones_as_given() {
		let absolute = env::temp_dir().join("tool");

		assert!(matches!(locate("./ast-grep"), Err(RunError::Relative(_))));
		assert!(matches!(
			locate("node_modules/.bin/ast-grep"),
			Err(RunError::Relative(_))
		));
		assert_eq!(locate(&absolute.to_string_lossy()).ok(), Some(absolute));
		assert!(locate("cuilo-no-such-tool").is_err_and(|error| error.not_found()));
	}

	#[cfg(unix)]
	#[test]
	fn run_tool_should_start_in_the_folder_with_only_the_kept_environment() -> Result<(), Box<dyn std::error::Error>> {
		let dir = tempfile::tempdir()?;
		let sh = locate("sh")?;

		let output = run_tool(
			&sh,
			&["-c", "pwd -P; cat; env | cut -d= -f1 | sort"],
			b"input\n".to_vec(),
			Duration::from_secs(10),
			dir.path(),
		)?;

		let text = String::from_utf8(output.stdout)?;
		let mut lines = text.lines();
		assert_eq!(
			lines.next(),
			Some(dir.path().canonicalize()?.to_string_lossy().as_ref())
		);
		assert_eq!(lines.next(), Some("input"));
		let shell = ["PWD", "SHLVL", "_", "OLDPWD"];
		for name in lines {
			assert!(
				shell.contains(&name) || KEPT_VARS.iter().any(|kept| kept.eq_ignore_ascii_case(name)),
				"the tool saw `{name}`"
			);
		}
		Ok(())
	}

	#[cfg(unix)]
	#[test]
	fn run_user_tool_should_add_only_the_variables_it_keeps_or_sets() -> Result<(), Box<dyn std::error::Error>> {
		let dir = tempfile::tempdir()?;
		let sh = locate("sh")?;
		let env = ToolEnv {
			keep: &["CARGO_MANIFEST_DIR"],
			set: &[("GH_PROMPT_DISABLED", "1")],
		};

		let output = run_user_tool(
			&sh,
			&["-c", "env | cut -d= -f1"],
			&env,
			Duration::from_secs(10),
			dir.path(),
		)?;

		let text = String::from_utf8(output.stdout)?;
		let names: Vec<&str> = text.lines().collect();
		assert!(names.contains(&"CARGO_MANIFEST_DIR"), "{text}");
		assert!(names.contains(&"GH_PROMPT_DISABLED"), "{text}");
		assert!(!names.contains(&"CARGO_PKG_NAME"), "{text}");
		Ok(())
	}

	#[cfg(unix)]
	#[test]
	fn shared_ancestor_should_find_a_folder_every_user_can_write_to() -> Result<(), Box<dyn std::error::Error>> {
		use std::os::unix::fs::PermissionsExt as _;

		let dir = tempfile::tempdir()?;
		let shared = dir.path().join("shared");
		fs::create_dir_all(shared.join("cache"))?;
		let private = dir.path().join("private");
		fs::create_dir(&private)?;
		fs::set_permissions(&shared, fs::Permissions::from_mode(0o777))?;
		fs::set_permissions(&private, fs::Permissions::from_mode(0o700))?;

		assert_eq!(shared_ancestor(&shared.join("cache")), Some(shared.canonicalize()?));
		if shared_ancestor(dir.path()).is_none() {
			assert_eq!(shared_ancestor(&private), None);
		}
		Ok(())
	}

	#[test]
	fn scratch_should_be_a_new_folder_removed_on_drop() -> Result<(), Box<dyn std::error::Error>> {
		let dir = tempfile::tempdir()?;
		let parent = dir.path().join("cache");

		let first = Scratch::new(&parent, "ast-grep")?;
		let second = Scratch::new(&parent, "ast-grep")?;
		let file = first.write("rule.yml", "id: x")?;

		assert_ne!(first.path(), second.path());
		assert_eq!(fs::read_to_string(&file)?, "id: x");
		assert!(first.write("rule.yml", "again").is_err(), "it wrote over a file");
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt as _;
			assert_eq!(fs::metadata(first.path())?.permissions().mode() & 0o777, 0o700);
		}
		let path = first.path().to_path_buf();
		drop(first);
		assert!(!path.exists(), "the folder outlived its run");
		Ok(())
	}

	#[test]
	fn extensions_should_keep_the_runnable_ones_pathext_lists_on_windows_only() {
		let listed = extensions(true, Some(OsStr::new(".COM;.EXE;.BAT;.CMD;.VBS;.JS;.PY")));

		assert_eq!(listed, [".com", ".exe", ".bat", ".cmd"]);
		assert_eq!(extensions(true, Some(OsStr::new(".CMD;.EXE"))), [".cmd", ".exe"]);
		assert_eq!(extensions(true, None), [".com", ".exe", ".bat", ".cmd"]);
		assert_eq!(extensions(false, Some(OsStr::new(".EXE"))), [""]);
	}

	#[test]
	fn find_should_take_the_windows_shim_and_the_unix_script_from_path() -> Result<(), Box<dyn std::error::Error>> {
		let dir = tempfile::tempdir()?;
		let empty = tempfile::tempdir()?;
		for file in ["npm", "npm.cmd", "npm.ps1", "bun.exe", "cargo-binstall"] {
			fs::write(dir.path().join(file), "")?;
		}
		let path = env::join_paths([Path::new("relative"), empty.path(), dir.path()])?;
		let windows = extensions(true, None);
		let unix = extensions(false, None);

		assert_eq!(find("npm", Some(&path), &windows), Some(dir.path().join("npm.cmd")));
		assert_eq!(find("bun", Some(&path), &windows), Some(dir.path().join("bun.exe")));
		assert_eq!(find("npm", Some(&path), &unix), Some(dir.path().join("npm")));
		assert_eq!(
			find("cargo-binstall", Some(&path), &unix),
			Some(dir.path().join("cargo-binstall"))
		);
		assert_eq!(find("cargo-binstall", Some(&path), &windows), None);
		assert_eq!(find("yarn", Some(&path), &unix), None);
		assert_eq!(find("npm", None, &unix), None);
		Ok(())
	}

	#[cfg(unix)]
	#[test]
	fn find_outside_should_skip_programs_inside_a_project_and_links_into_it() -> Result<(), Box<dyn std::error::Error>> {
		let project = tempfile::tempdir()?;
		let bin = project.path().join("node_modules/.bin");
		fs::create_dir_all(&bin)?;
		fs::write(bin.join("ast-grep"), "")?;
		let links = tempfile::tempdir()?;
		let linked_bin = links.path().join("bin");
		std::os::unix::fs::symlink(&bin, &linked_bin)?;
		let linked_file = links.path().join("tools");
		fs::create_dir(&linked_file)?;
		std::os::unix::fs::symlink(bin.join("ast-grep"), linked_file.join("ast-grep"))?;
		let user = tempfile::tempdir()?;
		fs::write(user.path().join("ast-grep"), "")?;
		let projects = [project.path().canonicalize()?];
		let unix = extensions(false, None);
		let planted = env::join_paths([bin.as_path(), linked_bin.as_path(), linked_file.as_path()])?;
		let path = env::join_paths([bin.as_path(), linked_bin.as_path(), linked_file.as_path(), user.path()])?;

		assert_eq!(
			find_outside("ast-grep", Some(&path), &unix, &projects),
			Some(user.path().join("ast-grep"))
		);
		assert_eq!(find_outside("ast-grep", Some(&planted), &unix, &projects), None);
		assert_eq!(
			find_outside("ast-grep", Some(&planted), &unix, &[]),
			Some(bin.join("ast-grep"))
		);
		Ok(())
	}

	#[test]
	fn skip_programs_in_should_keep_each_project_once_by_its_canonical_path() -> Result<(), Box<dyn std::error::Error>> {
		let project = tempfile::tempdir()?;
		let inner = project.path().join("inner");
		fs::create_dir(&inner)?;

		skip_programs_in(&inner.join(".."));
		skip_programs_in(project.path());

		let canonical = project.path().canonicalize()?;
		assert_eq!(projects().iter().filter(|root| **root == canonical).count(), 1);
		Ok(())
	}

	#[test]
	fn program_should_take_only_a_file_on_path_on_windows() -> Result<(), Box<dyn std::error::Error>> {
		let dir = tempfile::tempdir()?;
		fs::write(dir.path().join("npm.cmd"), "")?;
		let path = env::join_paths([Path::new("relative"), dir.path()])?;
		let relative = env::join_paths([Path::new("."), Path::new("relative")])?;

		assert_eq!(
			program("npm", true, Some(&path), None),
			Some(dir.path().join("npm.cmd"))
		);
		assert_eq!(program("npm", true, Some(&relative), None), None);
		assert_eq!(program("npm", true, Some(OsStr::new("")), None), None);
		assert_eq!(program("npm", false, Some(&relative), None), Some(PathBuf::from("npm")));
		Ok(())
	}

	#[test]
	fn neutral_dir_should_take_the_cache_else_home_and_never_a_relative_folder() -> Result<(), Box<dyn std::error::Error>>
	{
		let dir = tempfile::tempdir()?;
		let cache = dir.path().join("cache/cuilo");
		let home = dir.path().join("home");
		let file = dir.path().join("file");
		fs::write(&file, "")?;

		assert_eq!(
			neutral_dir(Some(cache.clone()), Some(home.clone())),
			Some(cache.clone())
		);
		assert!(cache.is_dir(), "the cache folder was not created");
		assert_eq!(
			neutral_dir(Some(PathBuf::from("cache")), Some(home.clone())),
			Some(home.clone())
		);
		assert_eq!(neutral_dir(Some(file.join("cuilo")), Some(home.clone())), Some(home));
		assert_eq!(neutral_dir(None, Some(PathBuf::from("home"))), None);
		assert_eq!(neutral_dir(None, None), None);
		assert!(!Path::new("cache").exists(), "it created a folder in the current one");
		Ok(())
	}
}
