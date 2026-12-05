//! Update checks: at most once a day, or an hour after a check that was held, an interactive run
//! starts a detached `cuilo upgrade --background`, which looks for a new release, installs it when
//! the policy and the install allow, and records what it found in `update.json` in the user cache
//! folder for later runs to report. A release counts only when GitHub's releases agree with the
//! channel file.

use std::ffi::OsStr;
use std::io::{self, IsTerminal as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, fs};

use cuilo_core::workspace::{UpdatePolicy, user_cache_dir};
use cuilo_core::{UserConfig, brand};
use cuilo_packs::transport::{Fetch, HttpsFetch};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::cli::Cli;
use crate::ui::printable_line;
use crate::upgrade::{self, Held, Install, Kind};

/// What the last check found, in the user cache folder.
const STATE_FILE: &str = "update.json";

/// Held while a check runs.
const LOCK_FILE: &str = "update.lock";

/// How long a check's findings last, and how long a notice keeps quiet once printed.
const DAY: u64 = 24 * 60 * 60;

/// How soon a check that was held runs again, since GitHub gets a release before the channel files
/// move.
const HELD_RETRY: u64 = 60 * 60;

/// How long the channel file may name an older release than GitHub's newest, as while a release is
/// published, before a notice says so.
const CHANNEL_LAG: u64 = DAY;

/// How old a lock must be before another check takes it over.
const STALE_LOCK: Duration = Duration::from_mins(10);

/// `CUILO_UPDATES`, which overrides the user config's `updates`.
fn updates_var() -> String {
	format!("{}UPDATES", brand::ENV_PREFIX)
}

/// `CUILO_UPDATES` as set.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Requested {
	/// Unset, or empty once trimmed.
	Unset,
	/// A policy, named in any letter case.
	Policy(UpdatePolicy),
	/// A value that names no policy, as set.
	Invalid(String),
}

impl Requested {
	/// What `value` asks for, with surrounding whitespace trimmed.
	fn parse(value: Option<&OsStr>) -> Self {
		let Some(value) = value else {
			return Self::Unset;
		};
		let text = value.to_string_lossy();
		match text.trim().to_ascii_lowercase().as_str() {
			"" => Self::Unset,
			"auto" => Self::Policy(UpdatePolicy::Auto),
			"notify" => Self::Policy(UpdatePolicy::Notify),
			"off" => Self::Policy(UpdatePolicy::Off),
			_ => Self::Invalid(text.into_owned()),
		}
	}
}

/// What decides a process's update policy.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Settings {
	/// `updates` in the user config, or `off` when it cannot be read.
	config: UpdatePolicy,
	/// `CUILO_UPDATES`.
	requested: Requested,
	/// Whether `CI` is set to a value that is not empty.
	ci: bool,
}

impl Settings {
	/// This process's settings.
	fn current() -> Self {
		Self {
			config: UserConfig::load().map_or(UpdatePolicy::Off, |user| user.updates),
			requested: Requested::parse(env::var_os(updates_var()).as_deref()),
			ci: env::var_os("CI").is_some_and(|ci| !ci.is_empty()),
		}
	}

	/// The update policy: `CUILO_UPDATES` when it names one, else the user config's; always `off` in
	/// CI.
	fn policy(&self) -> UpdatePolicy {
		match &self.requested {
			_ if self.ci => UpdatePolicy::Off,
			Requested::Policy(policy) => *policy,
			Requested::Unset | Requested::Invalid(_) => self.config,
		}
	}

	/// The warning for a `CUILO_UPDATES` that names no policy; none in CI, where updates are off.
	fn warning(&self) -> Option<String> {
		let Requested::Invalid(value) = &self.requested else {
			return None;
		};
		(!self.ci).then(|| {
			format!(
				"{}={} is not `auto`, `notify` or `off`; using the config's `{}`.",
				updates_var(),
				printable_line(value),
				policy_name(self.config)
			)
		})
	}
}

/// How `updates` spells `policy`.
fn policy_name(policy: UpdatePolicy) -> &'static str {
	match policy {
		UpdatePolicy::Auto => "auto",
		UpdatePolicy::Notify => "notify",
		UpdatePolicy::Off => "off",
	}
}

/// Whether a run is interactive enough to check for updates: stderr is a terminal, the output is
/// not JSON, and the command is not one whose output other programs read.
fn interactive(cli: &Cli, terminal: bool) -> bool {
	terminal && !cli.json && cli.command.as_ref().is_none_or(crate::cli::Command::checks_for_updates)
}

/// The channel file a build follows: `latest-pre` for a pre-release, else `latest`.
fn channel(current: &Version) -> &'static str {
	upgrade::channel_name(!current.pre.is_empty())
}

/// Seconds since the Unix epoch.
fn seconds(time: SystemTime) -> u64 {
	time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Whether `span` seconds have passed since `then`, or the clock went back past it.
fn passed(span: u64, then: u64, now: u64) -> bool {
	now < then || now - then >= span
}

/// Whether a day has passed since `then`, or the clock went back past it.
fn a_day_since(then: u64, now: u64) -> bool {
	passed(DAY, then, now)
}

/// `update.json`: what the last check found and what was already reported. Times are seconds since
/// the Unix epoch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct State {
	/// When the last check started.
	checked_at: u64,
	/// The channel file it read, `latest` or `latest-pre`.
	channel: Option<String>,
	/// The newest release on that channel, as the last check that read the channel file found it
	/// once GitHub's releases agreed; `None` when they did not.
	latest: Option<Version>,
	/// Why the last check did not take the version the channel file named.
	held: Option<Held>,
	/// When a check first found `held` as it is.
	held_since: u64,
	/// When a notice was last printed.
	noticed_at: u64,
	/// When the warning about an invalid `CUILO_UPDATES` was last printed.
	warned_at: u64,
	/// The update the last check installed, until a run of that binary reports it.
	updated: Option<Updated>,
	/// Why the last check or update failed.
	error: Option<String>,
}

/// An update a background check installed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Updated {
	/// The version replaced.
	from: Version,
	/// The version installed.
	to: Version,
	/// The binary replaced.
	exe: String,
}

impl State {
	/// The state in `dir`, or a fresh one when it is missing or unreadable.
	fn load(dir: &Path) -> Self {
		fs::read(dir.join(STATE_FILE))
			.ok()
			.and_then(|bytes| serde_json::from_slice(&bytes).ok())
			.unwrap_or_default()
	}

	/// Writes the state to `dir` through a temporary file, so readers never see half of it.
	fn save(&self, dir: &Path) -> io::Result<()> {
		let file = dir.join(STATE_FILE);
		let temp = dir.join(format!(".{STATE_FILE}.{}", std::process::id()));
		let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
		fs::write(&temp, format!("{text}\n"))?;
		fs::rename(&temp, &file).inspect_err(|_| {
			let _ = fs::remove_file(&temp);
		})
	}

	/// Whether a build on `channel` should check again at `now`: a day after the last check, or an
	/// hour after one that was held.
	fn due(&self, channel: &str, now: u64) -> bool {
		let wait = if self.held.is_some() { HELD_RETRY } else { DAY };
		self.channel.as_deref() != Some(channel) || passed(wait, self.checked_at, now)
	}
}

/// Changes the state in `dir` as it is now, so writes by another process in between are kept.
fn record(dir: &Path, change: impl FnOnce(&mut State)) -> io::Result<()> {
	let mut state = State::load(dir);
	change(&mut state);
	state.save(dir)
}

/// The lock a check holds, so two never run at once; released on drop.
#[derive(Debug)]
struct Lock(PathBuf);

impl Lock {
	/// Takes the lock in `dir`, unless a check that took it within ten minutes of `now` holds it.
	fn take(dir: &Path, now: SystemTime) -> Option<Self> {
		let path = dir.join(LOCK_FILE);
		for _ in 0..2 {
			match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
				Ok(_) => return Some(Self(path)),
				Err(error) if error.kind() == io::ErrorKind::AlreadyExists && stale(&path, now) => {
					let _ = fs::remove_file(&path);
				}
				Err(_) => return None,
			}
		}
		None
	}
}

impl Drop for Lock {
	fn drop(&mut self) {
		let _ = fs::remove_file(&self.0);
	}
}

/// Whether the lock at `path` was taken at least ten minutes away from `now`, either way since
/// clocks move back, or its age is unknown.
fn stale(path: &Path, now: SystemTime) -> bool {
	fs::metadata(path)
		.and_then(|metadata| metadata.modified())
		.ok()
		.map(|modified| now.duration_since(modified).unwrap_or_else(|later| later.duration()))
		.is_none_or(|age| age >= STALE_LOCK)
}

/// The running binary as the update checks see it.
#[derive(Clone, Debug)]
struct Running {
	/// The user cache folder, which holds the state and the lock.
	dir: PathBuf,
	/// The binary, with links resolved.
	exe: PathBuf,
	/// How it was installed.
	install: Install,
	/// Its version.
	version: Version,
	/// The update policy.
	policy: UpdatePolicy,
}

impl Running {
	/// This process, or `None` without a cache folder or a known binary.
	fn this(policy: UpdatePolicy) -> Option<Self> {
		let exe = upgrade::current_exe().ok()?;
		Some(Self {
			dir: user_cache_dir()?,
			install: Install::of(&exe),
			exe,
			version: Version::parse(env!("CARGO_PKG_VERSION")).ok()?,
			policy,
		})
	}

	/// Whether this copy checks for updates and reports them: not when off, nor for a one-off
	/// runner's copy.
	fn checks(&self) -> bool {
		self.policy != UpdatePolicy::Off && self.install.kind() != Some(Kind::Ephemeral)
	}

	/// Starts `cuilo upgrade --background`, detached and with no stdio, in the cache folder so it
	/// holds no project folder open. It starts the binary by the path this process was started
	/// with, since a resolved Windows path is a `\\?\` one.
	fn spawn(&self) -> io::Result<Child> {
		fs::create_dir_all(&self.dir)?;
		let mut command = Command::new(env::current_exe().unwrap_or_else(|_| self.exe.clone()));
		command
			.args(["upgrade", "--background"])
			.current_dir(&self.dir)
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::null());
		detach(&mut command)
	}

	/// The line to print about updates, if any, noting in `state` that it was printed: once, that
	/// this binary was updated; otherwise, at most once a day, that the channel file and GitHub's
	/// releases disagree about a newer release, or that a newer release is available. A channel file
	/// behind GitHub is reported only once that lasts a day, since every release starts that way.
	/// The version that was replaced leaves the update for the new binary to report, since it may
	/// still be running when its own background check installs that binary.
	fn report(&self, state: &mut State, now: u64) -> Option<String> {
		let exe = self.exe.to_string_lossy();
		if let Some(updated) = state
			.updated
			.take_if(|updated| updated.exe == exe && updated.from != self.version)
			&& updated.to == self.version
		{
			return Some(format!("{} updated {} → {}.", brand::NAME, updated.from, updated.to));
		}
		let current = state.channel.as_deref() == Some(channel(&self.version));
		if let Some(held) = state.held.as_ref().filter(|held| held.matters(&self.version)) {
			let publishing = held.channel_behind() && !passed(CHANNEL_LAG, state.held_since, now);
			if self.policy == UpdatePolicy::Off || !current || publishing || !a_day_since(state.noticed_at, now) {
				return None;
			}
			let line = format!(
				"{} stays at {}: {}.",
				brand::NAME,
				self.version,
				printable_line(&held.to_string())
			);
			state.noticed_at = now;
			return Some(line);
		}
		let notify = match self.policy {
			UpdatePolicy::Notify => true,
			UpdatePolicy::Auto => self.install != Install::Script || state.error.is_some(),
			UpdatePolicy::Off => false,
		};
		let latest = state.latest.as_ref().filter(|latest| **latest > self.version)?;
		if !notify || !current || !a_day_since(state.noticed_at, now) {
			return None;
		}
		let line = format!(
			"{} {latest} is available (you have {}); {}.",
			brand::NAME,
			self.version,
			self.install.hint(latest, true)
		);
		state.noticed_at = now;
		Some(line)
	}
}

/// Update checks, notices and the `CUILO_UPDATES` warning for one interactive run.
#[derive(Debug)]
pub(crate) struct Watch {
	/// The running binary.
	running: Running,
	/// The warning about `CUILO_UPDATES`, when it names no policy.
	warning: Option<String>,
}

impl Watch {
	/// Starts a background check when one is due; `None` when this run neither checks nor warns.
	pub(crate) fn start(cli: &Cli) -> Option<Self> {
		if !interactive(cli, io::stderr().is_terminal()) {
			return None;
		}
		let settings = Settings::current();
		let warning = settings.warning();
		let running = Running::this(settings.policy())?;
		if !running.checks() {
			return warning.map(|warning| Self {
				running,
				warning: Some(warning),
			});
		}
		if State::load(&running.dir).due(channel(&running.version), seconds(SystemTime::now())) {
			let _ = running.spawn();
		}
		Some(Self { running, warning })
	}

	/// Prints on stderr, after the command's own output, the warning and what the background checks
	/// found.
	pub(crate) fn finish(self) {
		for line in self.settle(seconds(SystemTime::now())) {
			eprintln!("{line}");
		}
	}

	/// The lines to print at `now`, noting in the state what they reported.
	fn settle(&self, now: u64) -> Vec<String> {
		let dir = &self.running.dir;
		let mut state = State::load(dir);
		let before = state.clone();
		let mut lines = Vec::new();
		if let Some(warning) = &self.warning
			&& a_day_since(state.warned_at, now)
		{
			state.warned_at = now;
			lines.push(warning.clone());
		}
		if self.running.checks()
			&& let Some(line) = self.running.report(&mut state, now)
		{
			lines.push(line);
		}
		if state != before {
			let reported = state.updated != before.updated;
			let _ = fs::create_dir_all(dir);
			let _ = record(dir, |now| {
				now.noticed_at = state.noticed_at;
				now.warned_at = state.warned_at;
				if reported {
					now.updated = state.updated;
				}
			});
		}
		lines
	}
}

/// `cuilo upgrade --background`: checks for a new release and, when allowed, installs it.
pub(crate) fn background() {
	if let Some(running) = Running::this(Settings::current().policy()) {
		let _ = fs::create_dir_all(&running.dir);
		check(
			&HttpsFetch::default(),
			upgrade::RELEASE_KEY,
			&running,
			SystemTime::now(),
		);
	}
}

/// One check, unless another one runs or one ran too recently for [`State::due`]; it records what
/// it found, and failures, in the state.
fn check(fetch: &dyn Fetch, key: &str, running: &Running, now: SystemTime) {
	if !running.checks() {
		return;
	}
	let Some(_lock) = Lock::take(&running.dir, now) else {
		return;
	};
	let started = seconds(now);
	let channel = channel(&running.version);
	if !State::load(&running.dir).due(channel, started) {
		return;
	}
	let claimed = record(&running.dir, |state| {
		if state.channel.as_deref() != Some(channel) {
			state.latest = None;
			state.held = None;
		}
		state.checked_at = started;
		state.channel = Some(channel.to_owned());
	});
	if claimed.is_err() {
		return;
	}
	let mut found = Found::default();
	let result = update(fetch, key, running, &mut found);
	let _ = record(&running.dir, |state| {
		if found.read {
			if state.held != found.held {
				state.held_since = started;
			}
			state.latest = found.latest;
			state.held = found.held;
		}
		if found.updated.is_some() {
			state.updated = found.updated;
		}
		state.error = result.err().map(|error| format!("{error:#}"));
	});
}

/// What one check found.
#[derive(Debug, Default)]
struct Found {
	/// The newest release, once GitHub's releases agreed with the channel file.
	latest: Option<Version>,
	/// Whether the channel file was read.
	read: bool,
	/// Why its version was not taken.
	held: Option<Held>,
	/// The update it installed.
	updated: Option<Updated>,
}

/// Reads the newest release into `found` once GitHub's releases agree with the channel file and,
/// with policy `auto` for a script install, installs it when newer, after checking its signature
/// and digest. Without that agreement nothing is installed, so an unreachable GitHub holds updates.
fn update(fetch: &dyn Fetch, key: &str, running: &Running, found: &mut Found) -> anyhow::Result<()> {
	let pre = !running.version.pre.is_empty();
	let channel = upgrade::latest(fetch, pre)?;
	found.read = true;
	let newest = match upgrade::confirm(fetch, pre, channel) {
		Ok(newest) => newest,
		Err(held) => {
			found.held = Some(held);
			return Ok(());
		}
	};
	found.latest = Some(newest.clone());
	if running.policy != UpdatePolicy::Auto || running.install != Install::Script || newest <= running.version {
		return Ok(());
	}
	let release = upgrade::release(fetch, key, &newest)?;
	let bytes = upgrade::download(fetch, &release)?;
	upgrade::replace(&running.exe, &bytes, &release.version)?;
	found.updated = Some(Updated {
		from: running.version.clone(),
		to: release.version,
		exe: running.exe.to_string_lossy().into_owned(),
	});
	Ok(())
}

/// Starts `command` in its own process group, so neither Ctrl-C in the terminal nor closing it
/// stops it.
#[cfg(unix)]
fn detach(command: &mut Command) -> io::Result<Child> {
	use std::os::unix::process::CommandExt as _;
	command.process_group(0).spawn()
}

/// Starts `command` without a console, so no window opens, in its own process group, and out of
/// this process's job when the job allows it, so closing the terminal does not end it.
#[cfg(windows)]
fn detach(command: &mut Command) -> io::Result<Child> {
	use std::os::windows::process::CommandExt as _;
	const DETACHED_PROCESS: u32 = 0x0000_0008;
	const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
	const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
	let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
	command
		.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
		.spawn()
		.or_else(|_| command.creation_flags(flags).spawn())
}

#[cfg(not(any(unix, windows)))]
fn detach(command: &mut Command) -> io::Result<Child> {
	command.spawn()
}

#[cfg(test)]
mod tests {
	use clap::Parser as _;

	use super::*;
	use crate::upgrade::tests::{BINARY, GITHUB_LATEST, KEY, Served, channel_url, github, release_server, version};

	const NOW: u64 = 1_800_000_000;

	fn running(dir: &Path, exe: PathBuf, policy: UpdatePolicy, current: &str) -> Running {
		Running {
			dir: dir.to_path_buf(),
			install: Install::of(&exe),
			exe,
			version: version(current),
			policy,
		}
	}

	/// A script install of 2.0.0 in `dir/bin`, with its cache in `dir/cache`.
	fn script_install(dir: &Path, policy: UpdatePolicy) -> anyhow::Result<Running> {
		let exe = dir.join("bin/cuilo");
		fs::create_dir_all(dir.join("bin"))?;
		fs::create_dir_all(dir.join("cache"))?;
		fs::write(&exe, "old")?;
		fs::write(exe.with_file_name(brand::INSTALL_RECEIPT), "{}")?;
		Ok(running(&dir.join("cache"), exe, policy, "2.0.0"))
	}

	/// Release 99.0.0 on the stable channel, with `binary` as this target's binary and GitHub's
	/// latest release `github`.
	fn release_on_github(binary: &[u8], github_latest: Option<&str>) -> Served {
		channel_and_github(binary, "99.0.0", github_latest)
	}

	/// Release 99.0.0, with `binary` as this target's binary, the stable channel naming `channel`
	/// and GitHub's latest release `github_latest`.
	fn channel_and_github(binary: &[u8], channel: &str, github_latest: Option<&str>) -> Served {
		let mut served = release_server(binary);
		served
			.bodies
			.push((channel_url("latest"), format!("{channel}\n").into_bytes()));
		served.bodies.extend(github(github_latest, &[]));
		served
	}

	/// Release 99.0.0 on the stable channel and on GitHub, with `binary` as this target's binary.
	fn newer_release(binary: &[u8]) -> Served {
		release_on_github(binary, Some("99.0.0"))
	}

	/// Whether `fetch` was asked for any file of a release, as opposed to the channels.
	fn downloaded(fetch: &Served) -> bool {
		asked(fetch).iter().any(|url| url.contains("/v99.0.0/"))
	}

	fn asked(fetch: &Served) -> Vec<String> {
		fetch.asked.lock().map(|asked| asked.clone()).unwrap_or_default()
	}

	fn at(seconds: u64) -> SystemTime {
		UNIX_EPOCH + Duration::from_secs(seconds)
	}

	const WARNING: &str = "CUILO_UPDATES=yes is not `auto`, `notify` or `off`; using the config's `auto`.";

	fn settings(config: UpdatePolicy, value: Option<&str>, ci: bool) -> Settings {
		Settings {
			config,
			requested: Requested::parse(value.map(OsStr::new)),
			ci,
		}
	}

	#[test]
	fn requested_should_match_a_policy_in_any_case_and_keep_any_other_value_as_set() {
		let parse = |value: &str| Requested::parse(Some(OsStr::new(value)));

		assert_eq!(Requested::parse(None), Requested::Unset);
		assert_eq!(parse(""), Requested::Unset);
		assert_eq!(parse(" \t"), Requested::Unset);
		assert_eq!(parse("auto"), Requested::Policy(UpdatePolicy::Auto));
		assert_eq!(parse(" AUTO "), Requested::Policy(UpdatePolicy::Auto));
		assert_eq!(parse("Notify\n"), Requested::Policy(UpdatePolicy::Notify));
		assert_eq!(parse("OFF"), Requested::Policy(UpdatePolicy::Off));
		assert_eq!(parse("yes"), Requested::Invalid("yes".to_owned()));
		assert_eq!(parse(" Sometimes "), Requested::Invalid(" Sometimes ".to_owned()));
		#[cfg(unix)]
		{
			use std::os::unix::ffi::OsStrExt as _;
			assert_eq!(
				Requested::parse(Some(OsStr::from_bytes(b"auto\xff"))),
				Requested::Invalid("auto\u{fffd}".to_owned())
			);
		}
	}

	#[test]
	fn policy_should_take_a_valid_environment_value_over_the_config_and_turn_off_in_ci() {
		assert_eq!(settings(UpdatePolicy::Auto, None, false).policy(), UpdatePolicy::Auto);
		assert_eq!(settings(UpdatePolicy::Off, None, false).policy(), UpdatePolicy::Off);
		assert_eq!(
			settings(UpdatePolicy::Auto, Some("notify"), false).policy(),
			UpdatePolicy::Notify
		);
		assert_eq!(
			settings(UpdatePolicy::Off, Some(" AUTO "), false).policy(),
			UpdatePolicy::Auto
		);
		assert_eq!(
			settings(UpdatePolicy::Notify, Some("off"), false).policy(),
			UpdatePolicy::Off
		);
		assert_eq!(
			settings(UpdatePolicy::Notify, Some(""), false).policy(),
			UpdatePolicy::Notify
		);
		assert_eq!(
			settings(UpdatePolicy::Auto, Some("auto"), true).policy(),
			UpdatePolicy::Off
		);
		assert_eq!(settings(UpdatePolicy::Notify, None, true).policy(), UpdatePolicy::Off);
	}

	#[test]
	fn an_invalid_environment_value_should_leave_the_config_in_charge_and_warn() {
		for config in [UpdatePolicy::Auto, UpdatePolicy::Notify, UpdatePolicy::Off] {
			assert_eq!(settings(config, Some("sometimes"), false).policy(), config);
		}
		assert_eq!(
			settings(UpdatePolicy::Auto, Some("yes"), false).warning().as_deref(),
			Some(WARNING)
		);
		assert_eq!(
			settings(UpdatePolicy::Off, Some(" 1 "), false).warning().as_deref(),
			Some("CUILO_UPDATES= 1  is not `auto`, `notify` or `off`; using the config's `off`.")
		);
		assert_eq!(
			settings(UpdatePolicy::Notify, Some("\u{1b}[2Kyes\n"), false)
				.warning()
				.as_deref(),
			Some(r"CUILO_UPDATES=\u{1b}[2Kyes\n is not `auto`, `notify` or `off`; using the config's `notify`.")
		);
		assert_eq!(
			settings(UpdatePolicy::Auto, Some("yes"), true).warning(),
			None,
			"updates are off in CI"
		);
		assert_eq!(settings(UpdatePolicy::Auto, Some("Notify"), false).warning(), None);
		assert_eq!(settings(UpdatePolicy::Auto, Some(""), false).warning(), None);
		assert_eq!(settings(UpdatePolicy::Auto, None, false).warning(), None);
	}

	#[test]
	fn settle_should_warn_about_an_invalid_value_at_most_once_a_day() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let cache = dir.path().join("cache");
		let settings = settings(UpdatePolicy::Auto, Some("yes"), false);
		let watch = Watch {
			running: running(
				&cache,
				PathBuf::from("/usr/local/bin/cuilo"),
				settings.policy(),
				"2.0.0",
			),
			warning: settings.warning(),
		};

		assert_eq!(watch.settle(NOW), [WARNING]);
		assert_eq!(State::load(&cache).warned_at, NOW, "the warning was not recorded");
		assert_eq!(watch.settle(NOW + 3600), Vec::<String>::new());
		assert_eq!(watch.settle(NOW + DAY), [WARNING]);
		Ok(())
	}

	#[test]
	fn settle_should_still_notify_after_a_failed_auto_update_when_the_value_is_invalid() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let settings = settings(UpdatePolicy::Auto, Some("yes"), false);
		let watch = |dir: &Path| -> anyhow::Result<Watch> {
			Ok(Watch {
				running: script_install(dir, settings.policy())?,
				warning: settings.warning(),
			})
		};
		let found = |error: Option<String>| {
			move |state: &mut State| {
				state.checked_at = NOW;
				state.channel = Some("latest".to_owned());
				state.latest = Some(version("2.1.0"));
				state.error = error;
			}
		};
		let failed = watch(&dir.path().join("failed"))?;
		let updated = watch(&dir.path().join("updated"))?;
		record(&failed.running.dir, found(Some("offline".to_owned())))?;
		record(&updated.running.dir, found(None))?;

		assert_eq!(
			failed.settle(NOW),
			[
				WARNING,
				"cuilo 2.1.0 is available (you have 2.0.0); run `cuilo upgrade`."
			]
		);
		let state = State::load(&failed.running.dir);
		assert_eq!((state.warned_at, state.noticed_at), (NOW, NOW));
		assert_eq!(updated.settle(NOW), [WARNING], "auto-update covers it");
		Ok(())
	}

	#[test]
	fn a_one_off_runner_s_copy_should_never_check_or_notify() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let exe = PathBuf::from("/home/me/.npm/_npx/1a4eb60c8f6b0f89/node_modules/@cuilo/cli-linux-x64/bin/cuilo");
		let npx = running(dir.path(), exe, UpdatePolicy::Notify, "2.0.0");
		let fetch = newer_release(BINARY);

		check(&fetch, &KEY, &npx, at(NOW));
		assert!(asked(&fetch).is_empty(), "it looked for a release");
		assert_eq!(State::load(dir.path()), State::default());

		record(dir.path(), |state| {
			state.checked_at = NOW;
			state.channel = Some("latest".to_owned());
			state.latest = Some(version("2.1.0"));
		})?;
		let watch = Watch {
			running: npx,
			warning: None,
		};
		assert_eq!(watch.settle(NOW), Vec::<String>::new(), "it reported on a one-off copy");
		Ok(())
	}

	#[test]
	fn report_should_name_the_project_s_own_command_for_a_project_copy() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		fs::write(dir.path().join("package.json"), "{}")?;
		fs::write(dir.path().join("pnpm-lock.yaml"), "")?;
		let exe = dir
			.path()
			.join("node_modules/.pnpm/@cuilo+cli-linux-x64@2.0.0/node_modules/@cuilo/cli-linux-x64/bin/cuilo");
		let project = running(&dir.path().join("cache"), exe, UpdatePolicy::Auto, "2.0.0");
		let mut state = State {
			checked_at: NOW,
			channel: Some("latest".to_owned()),
			latest: Some(version("2.1.0")),
			..State::default()
		};

		assert_eq!(
			project.report(&mut state, NOW),
			Some(format!(
				"cuilo 2.1.0 is available (you have 2.0.0); this copy is a dependency of the project in {}; run `pnpm add --save-dev @cuilo/cli@2.1.0` there.",
				dir.path().display()
			))
		);
		Ok(())
	}

	#[test]
	fn interactive_should_need_a_terminal_and_leave_out_json_and_machine_commands() -> anyhow::Result<()> {
		let cli = |args: &[&str]| Cli::try_parse_from([brand::BINARY_NAME].iter().chain(args));

		for args in [&[][..], &["status"], &["log"], &["pack", "list"]] {
			assert!(interactive(&cli(args)?, true), "{args:?}");
			assert!(!interactive(&cli(args)?, false), "{args:?}");
		}
		for args in [
			&["--json", "status"][..],
			&["mcp"],
			&["rpc"],
			&["completions", "zsh"],
			&["man"],
			&["upgrade"],
			&["upgrade", "--check"],
			&["upgrade", "--background"],
		] {
			assert!(!interactive(&cli(args)?, true), "{args:?}");
		}
		Ok(())
	}

	#[test]
	fn state_should_be_due_a_day_after_a_check_on_the_same_channel() {
		let state = State {
			checked_at: NOW,
			channel: Some("latest".to_owned()),
			..State::default()
		};

		assert!(State::default().due("latest", NOW));
		assert!(!state.due("latest", NOW + DAY - 1));
		assert!(state.due("latest", NOW + DAY));
		assert!(
			state.due("latest-pre", NOW + 1),
			"another channel's findings do not count"
		);
		assert!(state.due("latest", NOW - 60), "a clock that went back counts as stale");
	}

	#[test]
	fn state_should_be_due_an_hour_after_a_held_check() {
		let held = State {
			checked_at: NOW,
			channel: Some("latest".to_owned()),
			held: Some(Held::Disagree {
				pre: false,
				channel: version("2.0.0"),
				github: Some(version("2.1.0")),
			}),
			..State::default()
		};

		assert!(!held.due("latest", NOW + 60));
		assert!(held.due("latest", NOW + 3600));
	}

	#[test]
	fn state_should_round_trip_and_read_a_broken_file_as_empty() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let state = State {
			checked_at: NOW,
			channel: Some("latest".to_owned()),
			latest: Some(version("2.1.0")),
			error: Some("offline".to_owned()),
			..State::default()
		};

		assert_eq!(State::load(dir.path()), State::default());
		state.save(dir.path())?;
		assert_eq!(State::load(dir.path()), state);
		let text = fs::read_to_string(dir.path().join(STATE_FILE))?;
		assert!(
			text.contains("\"checked_at\": 1800000000") && text.contains("\"latest\": \"2.1.0\""),
			"{text}"
		);
		assert_eq!(
			fs::read_dir(dir.path())?.count(),
			1,
			"the temporary file was left behind"
		);
		fs::write(dir.path().join(STATE_FILE), "{ not json")?;
		assert_eq!(State::load(dir.path()), State::default());
		Ok(())
	}

	#[test]
	fn lock_should_keep_a_second_check_out_until_released_or_stale() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let now = SystemTime::now();

		let held = Lock::take(dir.path(), now);
		assert!(held.is_some());
		assert!(Lock::take(dir.path(), now).is_none());
		drop(held);
		assert!(!dir.path().join(LOCK_FILE).exists(), "the lock outlived its check");
		assert!(Lock::take(dir.path(), now).is_some());

		fs::write(dir.path().join(LOCK_FILE), "")?;
		assert!(Lock::take(dir.path(), now + Duration::from_mins(9)).is_none());
		assert!(
			Lock::take(dir.path(), now - Duration::from_mins(11)).is_some(),
			"a clock that went back keeps the lock for good"
		);
		fs::write(dir.path().join(LOCK_FILE), "")?;
		assert!(
			Lock::take(dir.path(), now + Duration::from_mins(11)).is_some(),
			"a lock left by a check that died blocks forever"
		);
		Ok(())
	}

	#[test]
	fn report_should_say_once_that_this_binary_was_updated() {
		let dir = Path::new("/cache");
		let exe = PathBuf::from("/home/me/.cuilo/bin/cuilo");
		let now = running(dir, exe.clone(), UpdatePolicy::Auto, "2.1.0");
		let updated = |exe: &Path, to: &str| State {
			updated: Some(Updated {
				from: version("2.0.0"),
				to: version(to),
				exe: exe.to_string_lossy().into_owned(),
			}),
			..State::default()
		};

		let mut state = updated(&exe, "2.1.0");
		assert_eq!(
			now.report(&mut state, NOW).as_deref(),
			Some("cuilo updated 2.0.0 → 2.1.0.")
		);
		assert_eq!(state.updated, None);
		assert_eq!(now.report(&mut state, NOW), None);

		let mut other = updated(Path::new("/opt/cuilo/bin/cuilo"), "2.1.0");
		assert_eq!(now.report(&mut other, NOW), None);
		assert!(other.updated.is_some(), "another copy's update was reported here");

		let mut reinstalled = updated(&exe, "2.0.5");
		assert_eq!(now.report(&mut reinstalled, NOW), None);
		assert_eq!(reinstalled.updated, None);

		let replaced = running(dir, exe.clone(), UpdatePolicy::Auto, "2.0.0");
		let mut state = updated(&exe, "2.1.0");
		assert_eq!(replaced.report(&mut state, NOW), None);
		assert!(state.updated.is_some(), "the replaced version took the update");
	}

	#[test]
	fn settle_should_leave_the_update_a_background_check_made_to_the_new_binary() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let old = script_install(dir.path(), UpdatePolicy::Auto)?;
		let new = running(&old.dir, old.exe.clone(), UpdatePolicy::Auto, "99.0.0");
		let watch = |running: Running| Watch { running, warning: None };

		check(&newer_release(BINARY), &KEY, &old, at(NOW));
		let old = watch(old);

		assert_eq!(old.settle(NOW + 1), Vec::<String>::new());
		assert!(
			State::load(&old.running.dir).updated.is_some(),
			"the old process took the update"
		);
		assert_eq!(watch(new).settle(NOW + 60), ["cuilo updated 2.0.0 → 99.0.0."]);
		assert_eq!(State::load(&old.running.dir).updated, None);
		Ok(())
	}

	#[test]
	fn report_should_print_the_notice_at_most_once_a_day() {
		let exe = PathBuf::from("/usr/local/lib/node_modules/@cuilo/cli-linux-x64/bin/cuilo");
		let npm = running(Path::new("/cache"), exe, UpdatePolicy::Auto, "2.0.0");
		let mut state = State {
			checked_at: NOW,
			channel: Some("latest".to_owned()),
			latest: Some(version("2.1.0")),
			..State::default()
		};

		assert_eq!(
			npm.report(&mut state, NOW).as_deref(),
			Some("cuilo 2.1.0 is available (you have 2.0.0); run `cuilo upgrade`.")
		);
		assert_eq!(state.noticed_at, NOW);
		assert_eq!(npm.report(&mut state, NOW + 3600), None);
		assert!(npm.report(&mut state, NOW + DAY).is_some());
	}

	#[test]
	fn report_should_notify_by_policy_and_install() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let script = |policy| script_install(dir.path(), policy);
		let elsewhere = |policy| running(dir.path(), PathBuf::from("/usr/local/bin/cuilo"), policy, "2.0.0");
		let found = |latest: &str, channel: &str, error: Option<&str>| State {
			checked_at: NOW,
			channel: Some(channel.to_owned()),
			latest: Some(version(latest)),
			error: error.map(str::to_owned),
			..State::default()
		};
		let notice = |running: &Running, mut state: State| running.report(&mut state, NOW);

		assert_eq!(
			notice(&script(UpdatePolicy::Auto)?, found("2.1.0", "latest", None)),
			None,
			"auto-update covers it"
		);
		assert!(notice(&script(UpdatePolicy::Auto)?, found("2.1.0", "latest", Some("offline"))).is_some());
		assert!(notice(&script(UpdatePolicy::Notify)?, found("2.1.0", "latest", None)).is_some());
		assert_eq!(
			notice(&elsewhere(UpdatePolicy::Off), found("2.1.0", "latest", None)),
			None
		);
		assert_eq!(
			notice(&elsewhere(UpdatePolicy::Auto), found("2.1.0", "latest", None)).as_deref(),
			Some(
				"cuilo 2.1.0 is available (you have 2.0.0); cuilo did not install this copy; reinstall with the install script at https://dl.cuilo.dev/install.sh."
			)
		);
		assert_eq!(
			notice(&elsewhere(UpdatePolicy::Notify), found("2.0.0", "latest", None)),
			None
		);
		assert_eq!(
			notice(&elsewhere(UpdatePolicy::Notify), found("1.9.0", "latest", None)),
			None
		);
		assert_eq!(
			notice(
				&elsewhere(UpdatePolicy::Notify),
				found("2.1.0-beta.1", "latest-pre", None)
			),
			None,
			"a stable build reported a pre-release"
		);
		Ok(())
	}

	#[test]
	fn check_should_install_a_newer_release_for_a_script_install_and_record_it() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let old = script_install(dir.path(), UpdatePolicy::Auto)?;
		let fetch = newer_release(BINARY);

		check(&fetch, &KEY, &old, at(NOW));

		assert_eq!(fs::read(&old.exe)?, BINARY);
		let state = State::load(&old.dir);
		assert_eq!(state.checked_at, NOW);
		assert_eq!(state.latest, Some(version("99.0.0")));
		assert_eq!(state.error, None);
		assert!(!old.dir.join(LOCK_FILE).exists());
		let mut state = state;
		let new = running(&old.dir, old.exe.clone(), UpdatePolicy::Auto, "99.0.0");
		assert_eq!(
			new.report(&mut state, NOW + 60).as_deref(),
			Some("cuilo updated 2.0.0 → 99.0.0.")
		);
		Ok(())
	}

	#[test]
	fn check_should_only_record_the_release_for_other_installs_and_policies() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let exe = dir.path().join("node_modules/@cuilo/cli-darwin-arm64/bin/cuilo");
		fs::create_dir_all(dir.path().join("node_modules/@cuilo/cli-darwin-arm64/bin"))?;
		fs::write(&exe, "old")?;
		let npm = running(dir.path(), exe.clone(), UpdatePolicy::Auto, "2.0.0");
		let notify = script_install(&dir.path().join("script"), UpdatePolicy::Notify)?;

		for running in [&npm, &notify] {
			let fetch = newer_release(BINARY);

			check(&fetch, &KEY, running, at(NOW));

			assert_eq!(fs::read(&running.exe)?, b"old");
			assert!(!downloaded(&fetch), "it downloaded the release");
			let state = State::load(&running.dir);
			assert_eq!((state.latest, state.updated), (Some(version("99.0.0")), None));
		}
		Ok(())
	}

	#[test]
	fn check_should_refuse_a_pre_release_on_the_stable_channel_and_keep_following_it() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let script = script_install(dir.path(), UpdatePolicy::Auto)?;
		let mut pre = release_server(BINARY);
		pre.bodies.push((channel_url("latest"), b"99.0.0-beta.1\n".to_vec()));

		check(&pre, &KEY, &script, at(NOW));

		assert_eq!(fs::read(&script.exe)?, b"old");
		assert_eq!(asked(&pre).len(), 1, "it went past the channel");
		let state = State::load(&script.dir);
		assert!(
			state
				.error
				.as_deref()
				.is_some_and(|error| error.contains("names the pre-release 99.0.0-beta.1")),
			"{state:?}"
		);
		assert_eq!((state.latest, state.updated), (None, None));

		check(&newer_release(BINARY), &KEY, &script, at(NOW + DAY));
		assert_eq!(fs::read(&script.exe)?, BINARY, "the stable channel stopped working");
		assert_eq!(State::load(&script.dir).error, None);
		Ok(())
	}

	#[test]
	fn check_should_refuse_a_tampered_release_and_retry_the_next_day() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let script = script_install(dir.path(), UpdatePolicy::Auto)?;
		let fetch = newer_release(b"evil");

		check(&fetch, &KEY, &script, at(NOW));
		assert_eq!(fs::read(&script.exe)?, b"old");
		let state = State::load(&script.dir);
		assert!(
			state
				.error
				.as_deref()
				.is_some_and(|error| error.contains("does not match its signed checksum")),
			"{state:?}"
		);
		assert_eq!(state.updated, None);
		let tries = asked(&fetch).len();

		check(&fetch, &KEY, &script, at(NOW + 3600));
		assert_eq!(asked(&fetch).len(), tries, "it checked again within a day");
		check(&fetch, &KEY, &script, at(NOW + DAY));
		assert!(asked(&fetch).len() > tries, "it did not retry the next day");
		Ok(())
	}

	#[test]
	fn check_should_wait_for_a_running_check_and_never_run_when_off() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let script = script_install(dir.path(), UpdatePolicy::Auto)?;
		let off = script_install(&dir.path().join("off"), UpdatePolicy::Off)?;
		let fetch = newer_release(BINARY);
		fs::write(script.dir.join(LOCK_FILE), "")?;

		check(&fetch, &KEY, &script, SystemTime::now());
		check(&fetch, &KEY, &off, SystemTime::now());

		assert_eq!(
			asked(&fetch).len(),
			0,
			"it downloaded while another check ran, or when off"
		);
		assert_eq!(State::load(&script.dir), State::default());
		assert_eq!(fs::read(&script.exe)?, b"old");
		Ok(())
	}

	#[test]
	fn check_should_hold_an_update_github_disagrees_with_and_say_so_once_a_day() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let script = script_install(dir.path(), UpdatePolicy::Auto)?;
		let fetch = release_on_github(BINARY, Some("98.0.0"));
		let watch = |running: &Running| Watch {
			running: running.clone(),
			warning: None,
		};

		check(&fetch, &KEY, &script, at(NOW));

		assert_eq!(fs::read(&script.exe)?, b"old");
		assert!(!downloaded(&fetch), "it downloaded a release GitHub does not name");
		let state = State::load(&script.dir);
		assert_eq!((state.latest, state.error), (None, None));
		assert!(matches!(state.held, Some(Held::Disagree { .. })), "{:?}", state.held);
		let notice =
			"cuilo stays at 2.0.0: dl.cuilo.dev/latest names 99.0.0, but GitHub's newest stable release is 98.0.0.";
		assert_eq!(watch(&script).settle(NOW + 60), [notice]);
		assert_eq!(watch(&script).settle(NOW + 120), Vec::<String>::new());
		let newer = running(&script.dir, script.exe.clone(), UpdatePolicy::Auto, "99.0.0");
		assert_eq!(
			watch(&newer).settle(NOW + DAY),
			Vec::<String>::new(),
			"it held a copy already there"
		);

		check(&newer_release(BINARY), &KEY, &script, at(NOW + DAY));
		assert_eq!(fs::read(&script.exe)?, BINARY, "it stayed held once the sources agreed");
		assert_eq!(State::load(&script.dir).held, None);
		Ok(())
	}

	#[test]
	fn check_should_hold_updates_while_github_cannot_be_asked() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let script = script_install(dir.path(), UpdatePolicy::Auto)?;
		let mut fetch = release_server(BINARY);
		fetch.bodies.push((channel_url("latest"), b"99.0.0\n".to_vec()));
		fetch
			.refused
			.push((GITHUB_LATEST.to_owned(), "the server answered HTTP 403".to_owned()));

		check(&fetch, &KEY, &script, at(NOW));

		assert_eq!(fs::read(&script.exe)?, b"old");
		assert!(!downloaded(&fetch));
		let lines = Watch {
			running: script.clone(),
			warning: None,
		}
		.settle(NOW);
		assert_eq!(lines.len(), 1);
		assert!(
			lines[0].starts_with("cuilo stays at 2.0.0: GitHub could not confirm the 99.0.0 that dl.cuilo.dev/latest names (GitHub's API answered HTTP 403"),
			"{lines:?}"
		);
		Ok(())
	}

	#[test]
	fn check_should_notice_a_channel_frozen_at_this_version_once_it_lasts_a_day() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let notify = script_install(dir.path(), UpdatePolicy::Notify)?;
		let frozen = channel_and_github(BINARY, "2.0.0", Some("2.1.0"));
		let watch = Watch {
			running: notify.clone(),
			warning: None,
		};

		check(&frozen, &KEY, &notify, at(NOW));
		assert_eq!(
			watch.settle(NOW),
			Vec::<String>::new(),
			"it noticed a release still on its way"
		);
		check(&frozen, &KEY, &notify, at(NOW + 3600));
		assert_eq!(watch.settle(NOW + 3600), Vec::<String>::new());

		check(&frozen, &KEY, &notify, at(NOW + DAY));
		assert_eq!(
			watch.settle(NOW + DAY),
			["cuilo stays at 2.0.0: dl.cuilo.dev/latest names 2.0.0, but GitHub's newest stable release is 2.1.0."]
		);
		Ok(())
	}

	#[test]
	fn check_should_hold_quietly_while_a_release_reaches_the_channel_and_retry_within_an_hour() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let script = script_install(dir.path(), UpdatePolicy::Auto)?;
		let publishing = channel_and_github(BINARY, "2.0.0", Some("99.0.0"));

		check(&publishing, &KEY, &script, at(NOW));

		assert_eq!(fs::read(&script.exe)?, b"old");
		assert!(
			!downloaded(&publishing),
			"it downloaded a release the channel does not name"
		);
		let state = State::load(&script.dir);
		assert!(matches!(state.held, Some(Held::Disagree { .. })), "{:?}", state.held);
		let watch = Watch {
			running: script.clone(),
			warning: None,
		};
		assert_eq!(
			watch.settle(NOW + 60),
			Vec::<String>::new(),
			"it said the sources disagree"
		);

		check(&newer_release(BINARY), &KEY, &script, at(NOW + 3600));
		assert_eq!(fs::read(&script.exe)?, BINARY, "it waited a day after a held check");
		Ok(())
	}

	#[test]
	fn check_should_forget_a_release_a_held_check_no_longer_finds() -> anyhow::Result<()> {
		let dir = tempfile::tempdir()?;
		let notify = script_install(dir.path(), UpdatePolicy::Notify)?;
		check(&newer_release(BINARY), &KEY, &notify, at(NOW));
		assert_eq!(State::load(&notify.dir).latest, Some(version("99.0.0")));

		check(&channel_and_github(BINARY, "2.0.0", None), &KEY, &notify, at(NOW + DAY));

		let state = State::load(&notify.dir);
		assert!(matches!(state.held, Some(Held::Disagree { .. })), "{:?}", state.held);
		assert_eq!(state.latest, None);
		let lines = Watch {
			running: notify.clone(),
			warning: None,
		}
		.settle(NOW + DAY);
		assert_eq!(lines, Vec::<String>::new(), "it announced a release that was pulled");
		Ok(())
	}
}
