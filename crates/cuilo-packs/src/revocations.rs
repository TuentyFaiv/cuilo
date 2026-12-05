//! The signing keys the cuilo project revokes: the list built into cuilo, and the newer one it downloads from the
//! download host at most once a day, signed by the release key, so a key revoked after a release is refused too.
//! `CUILO_REVOCATIONS_URL` adds a list of its own, which can only revoke more keys.
//!
//! Lists go by serial, then by the day their signature names. A downloaded list replaces the cached one only when its
//! signature verifies, it is not older and it keeps every key the cached one revokes; a list the release key signs must
//! not go back from the built-in one either. So replaying an older signed list cannot take a revocation back.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use cuilo_core::brand;
use cuilo_core::model::Digest;
use cuilo_core::workspace::user_cache_dir;
use serde::{Deserialize, Serialize};

use crate::signing::{PublicKey, Signature, is_key_id};
use crate::transport::{Fetch, Offline};

/// The list built into this cuilo.
const BUILT_IN: &str = include_str!("../revoked-keys.txt");

/// The ML-DSA-87 public key that signs cuilo's releases and the revocation list; a copy of the one `cuilo upgrade`
/// checks releases with.
pub const RELEASE_KEY: &str = include_str!("../release-key.pub");

/// The id of [`RELEASE_KEY`]; empty if it is not a public key, so nothing verifies.
#[must_use]
pub fn release_key_id() -> String {
	PublicKey::parse(RELEASE_KEY).map(|key| key.id()).unwrap_or_default()
}

/// The environment variable that names another revocation list for cuilo to add to the official one: an `https://`
/// URL, or the full path of a file, with its signature beside it at the same place with `.sig` added.
pub const REVOCATIONS_URL_VAR: &str = "CUILO_REVOCATIONS_URL";

/// The environment variable with the id of the key that signs the list `CUILO_REVOCATIONS_URL` names; the release key
/// when unset.
pub const REVOCATIONS_KEY_VAR: &str = "CUILO_REVOCATIONS_KEY";

/// The environment variable that, set to `1` in a debug build, keeps cuilo from downloading the official list, so
/// tests never reach the network. Its cached copy and the list `CUILO_REVOCATIONS_URL` names still load as usual.
/// Release builds ignore it.
pub const TEST_OFFLINE_VAR: &str = "CUILO_TEST_REVOCATIONS_OFFLINE";

/// How many days after the day its signature names the newest verified list may be before cuilo warns that its host
/// may be serving an old copy; the cuilo project signs its list again with every release.
pub const MAX_AGE_DAYS: u64 = 90;

/// The list's file name on the download host.
const FILE_NAME: &str = "revoked-keys.txt";

/// What the signature's file name adds to the list's.
const SIGNATURE_SUFFIX: &str = ".sig";

/// The largest list cuilo reads.
const MAX_LIST_BYTES: usize = 1024 * 1024;

/// The largest signature cuilo reads.
const MAX_SIGNATURE_BYTES: usize = crate::signing::MAX_SIGNATURE_BYTES;

/// How long a check lasts: cuilo downloads the list at most this often.
const DAY: u64 = 24 * 60 * 60;

/// How old the newest verified list may be before cuilo warns that it cannot refresh it.
const STALE: u64 = 7 * DAY;

/// How many hex digits of the SHA-256 the cache file's name has.
const CACHE_HASH_LEN: usize = 16;

/// What the comment of the list's signature says before the serial and the day, so no other file the release key signs
/// passes for the list.
const SIGNED_COMMENT: &str = concat!(cuilo_core::brand_name!(), " revoked-keys");

/// A revocation list: its serial and the key ids it revokes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct List {
	/// Raised with every change of the keys.
	pub serial: u64,
	/// Key ids, 64 lowercase hex digits each.
	pub keys: BTreeSet<String>,
}

impl List {
	/// Reads a list: `#` starts a comment, the first other line is `serial <N>`, a whole number above 0 without
	/// leading zeros, and every other line is a key id of 64 hex digits, optionally followed by a comment.
	pub fn parse(text: &str) -> Result<Self, String> {
		let mut serial = None;
		let mut keys = BTreeSet::new();
		for (index, line) in text.lines().enumerate() {
			let line = line.split_once('#').map_or(line, |(line, _)| line).trim();
			if line.is_empty() {
				continue;
			}
			let number = index + 1;
			match serial {
				None => {
					let value = line
						.strip_prefix("serial ")
						.map(str::trim)
						.and_then(parse_serial)
						.ok_or_else(|| {
							format!(
								"line {number}: expected `serial <N>`, a whole number above 0 without leading zeros, before any key"
							)
						})?;
					serial = Some(value);
				}
				Some(_) if is_key_id(line) => {
					keys.insert(line.to_ascii_lowercase());
				}
				Some(_) => {
					return Err(format!(
						"line {number}: `{}` is not a key id of 64 hex digits",
						line.escape_debug()
					));
				}
			}
		}
		let serial = serial.ok_or_else(|| "it has no `serial <N>` line".to_owned())?;
		Ok(Self { serial, keys })
	}

	/// The list built into this cuilo; should it not parse, every line that is a key id still counts.
	#[must_use]
	pub fn built_in() -> Self {
		Self::parse(BUILT_IN).unwrap_or_else(|_| Self {
			serial: 0,
			keys: BUILT_IN
				.lines()
				.map(str::trim)
				.filter(|line| is_key_id(line))
				.map(str::to_ascii_lowercase)
				.collect(),
		})
	}

	/// The comment that signs this list on `day`, which cuilo checks exactly:
	/// `cuilo revoked-keys <serial> <YYYY-MM-DD>`.
	#[must_use]
	pub fn signed_comment(&self, day: Day) -> String {
		format!("{SIGNED_COMMENT} {} {day}", self.serial)
	}

	/// How this list would take back a revocation of `other` if it replaced it: a lower serial, a key `other` revokes
	/// left out, or other keys under the same serial.
	#[must_use]
	pub fn goes_back_from(&self, other: &Self) -> Option<Rollback> {
		if self.serial < other.serial {
			return Some(Rollback::Lower {
				serial: self.serial,
				than: other.serial,
			});
		}
		let dropped: Vec<String> = other.keys.difference(&self.keys).cloned().collect();
		if !dropped.is_empty() {
			return Some(Rollback::Dropped {
				serial: self.serial,
				keys: dropped,
				by: other.serial,
			});
		}
		(self.serial == other.serial && self.keys != other.keys).then_some(Rollback::OtherKeys { serial: self.serial })
	}
}

/// How a list would take back what another one revokes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rollback {
	/// Its serial is lower than the other's.
	Lower {
		/// Its serial.
		serial: u64,
		/// The other list's serial.
		than: u64,
	},
	/// It leaves out keys the other revokes.
	Dropped {
		/// Its serial.
		serial: u64,
		/// The keys it leaves out.
		keys: Vec<String>,
		/// The other list's serial.
		by: u64,
	},
	/// It has the other's serial, but revokes other keys.
	OtherKeys {
		/// The serial both have.
		serial: u64,
	},
}

impl fmt::Display for Rollback {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Lower { serial, than } => write!(f, "serial {serial} is lower than serial {than}"),
			Self::Dropped { serial, keys, by } => {
				write!(
					f,
					"serial {serial} leaves out {} that serial {by} revokes",
					keys.join(", ")
				)
			}
			Self::OtherKeys { serial } => write!(f, "it revokes other keys under the same serial {serial}"),
		}
	}
}

/// A day in UTC, as the signed comment of a list names it: `YYYY-MM-DD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Day(u64);

impl Day {
	/// The day `seconds` after the Unix epoch falls on.
	#[must_use]
	pub const fn of(seconds: u64) -> Self {
		Self(seconds / DAY)
	}

	/// Today, by this machine's clock.
	#[must_use]
	pub fn today() -> Self {
		Self::of(now())
	}

	/// `text` as a day: a date from 1970 on that exists, written exactly as `YYYY-MM-DD`.
	#[must_use]
	pub fn parse(text: &str) -> Option<Self> {
		let bytes = text.as_bytes();
		if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
			return None;
		}
		let number = |part: &str| {
			part
				.bytes()
				.all(|byte| byte.is_ascii_digit())
				.then(|| part.parse::<u64>().ok())
				.flatten()
		};
		let (year, month, day) = (number(&text[..4])?, number(&text[5..7])?, number(&text[8..])?);
		if year < 1970 || !(1..=12).contains(&month) || day == 0 {
			return None;
		}
		let parsed = Self(days_from_civil(year, month, day));
		(parsed.civil() == (year, month, day)).then_some(parsed)
	}

	/// Its year, month and day of the month.
	const fn civil(self) -> (u64, u64, u64) {
		let days = self.0 + 719_468;
		let era = days / 146_097;
		let day_of_era = days - era * 146_097;
		let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
		let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
		let shifted_month = (5 * day_of_year + 2) / 153;
		let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
		let month = if shifted_month < 10 {
			shifted_month + 3
		} else {
			shifted_month - 9
		};
		let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
		(year, month, day)
	}

	/// The second since the Unix epoch at which it starts.
	const fn start(self) -> u64 {
		self.0.saturating_mul(DAY)
	}

	/// Whole days from `earlier` to this day; none when `earlier` is later.
	const fn since(self, earlier: Self) -> u64 {
		self.0.saturating_sub(earlier.0)
	}
}

impl fmt::Display for Day {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let (year, month, day) = self.civil();
		write!(f, "{year:04}-{month:02}-{day:02}")
	}
}

/// Days since the Unix epoch of a date from 1970 on.
const fn days_from_civil(year: u64, month: u64, day: u64) -> u64 {
	let year = if month <= 2 { year - 1 } else { year };
	let era = year / 400;
	let year_of_era = year - era * 400;
	let shifted_month = if month > 2 { month - 3 } else { month + 9 };
	let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
	let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
	era * 146_097 + day_of_era - 719_468
}

/// `text` as a serial: a whole number above 0, in digits only and without leading zeros, as the signed comment
/// spells it.
fn parse_serial(text: &str) -> Option<u64> {
	if text.is_empty() || text.starts_with('0') || !text.bytes().all(|byte| byte.is_ascii_digit()) {
		return None;
	}
	text.parse().ok()
}

/// A list whose signature verified, and the day its signed comment names.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Signed {
	list: List,
	day: Day,
}

impl Signed {
	/// The list in `text` when `signature` is its signature by the key with the id `key`, with the comment
	/// `cuilo revoked-keys <serial> <YYYY-MM-DD>` naming the list's serial and the day it was signed.
	fn verified(text: &[u8], signature: &[u8], key: &str) -> Result<Self, String> {
		if text.len() > MAX_LIST_BYTES {
			return Err(format!("the list is larger than {MAX_LIST_BYTES} bytes"));
		}
		if signature.len() > MAX_SIGNATURE_BYTES {
			return Err(format!("the signature is larger than {MAX_SIGNATURE_BYTES} bytes"));
		}
		let signature = std::str::from_utf8(signature)
			.ok()
			.and_then(Signature::parse)
			.ok_or_else(|| format!("`{FILE_NAME}{SIGNATURE_SUFFIX}` is not a cuilo signature"))?;
		if signature.key_id() != key {
			return Err(format!("it is signed by the key {}", signature.key_id()));
		}
		if !signature.verifies(text) {
			return Err("its signature does not match it".to_owned());
		}
		let text = std::str::from_utf8(text).map_err(|_| "it is not UTF-8 text".to_owned())?;
		let list = List::parse(text)?;
		let comment = signature.comment();
		let day = comment
			.strip_prefix(&format!("{SIGNED_COMMENT} {} ", list.serial))
			.and_then(Day::parse);
		match day {
			Some(day) => Ok(Self { list, day }),
			None => Err(format!(
				"its signed comment is `{}`, not `{SIGNED_COMMENT} {} <YYYY-MM-DD>` with the day it was signed",
				comment.escape_debug(),
				list.serial
			)),
		}
	}

	/// Whether it comes before `other`: a lower serial, or the same one signed on an earlier day.
	fn older_than(&self, other: &Self) -> bool {
		(self.list.serial, self.day) < (other.list.serial, other.day)
	}
}

/// The list a downloaded one is held against, as warnings name it.
#[derive(Clone, Copy)]
enum Against {
	/// The newest verified list cuilo kept.
	Copy,
	/// The list built into cuilo.
	BuiltIn,
}

impl Against {
	/// Why cuilo ignored the list downloaded as `at`, which would take back what this list revokes.
	fn refusal(self, at: &str, rollback: &Rollback) -> String {
		match rollback {
			Rollback::Lower { serial, than } => {
				let whose = match self {
					Self::Copy => "that cuilo already has",
					Self::BuiltIn => "of the list built into cuilo",
				};
				format!(
					"{at} has serial {serial}, lower than serial {than} {whose}, so cuilo ignored it: an older list could take back a revocation"
				)
			}
			Rollback::OtherKeys { serial } => {
				let whose = match self {
					Self::Copy => "cuilo's copy",
					Self::BuiltIn => "the list built into cuilo",
				};
				format!("{at} has serial {serial}, as {whose} does, but revokes other keys, so cuilo ignored it")
			}
			Rollback::Dropped { serial, keys, by } => {
				let whose = match self {
					Self::Copy => format!("serial {by}"),
					Self::BuiltIn => format!("serial {by}, built into cuilo,"),
				};
				format!(
					"{at}, serial {serial}, leaves out {} that {whose} revokes, so cuilo ignored it: a revoked key stays revoked",
					keys.join(", ")
				)
			}
		}
	}
}

/// Where a revocation list is downloaded from, and where the newest verified one is kept.
#[derive(Clone)]
struct Remote {
	/// An `https://` URL, or the full path of a file.
	location: String,
	/// The id of the key the list must be signed with, in lowercase.
	key: String,
	/// How warnings name that key.
	key_label: String,
	/// Whether the list built into cuilo is its floor, as for every list the release key signs.
	floored: bool,
	/// The file the newest verified list is kept in, with when cuilo last checked and downloaded it.
	cache: Option<PathBuf>,
	fetch: Arc<dyn Fetch>,
	/// Never downloads and never writes the cache, as in a read-only session.
	offline: bool,
}

/// The cache file: the newest verified list with its signature, and when cuilo checked and downloaded it, in seconds
/// since the Unix epoch.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
	/// When cuilo last tried to download the list.
	checked_at: u64,
	/// When cuilo first tried, so a list never downloaded counts as old from then.
	first_checked_at: u64,
	/// When cuilo last downloaded a list it kept, this one or one just like it; a download it ignored leaves this as
	/// it was.
	fetched_at: u64,
	/// Why the last try did not refresh the list.
	error: Option<String>,
	/// The newest verified list, as downloaded.
	list: Option<String>,
	/// Its signature.
	signature: Option<String>,
}

impl State {
	/// The state in `file`, or a fresh one when it is missing or unreadable.
	fn read(file: &Path) -> Self {
		let Ok(handle) = fs::File::open(file) else {
			return Self::default();
		};
		let mut bytes = Vec::new();
		if handle
			.take((MAX_LIST_BYTES * 2) as u64)
			.read_to_end(&mut bytes)
			.is_err()
		{
			return Self::default();
		}
		serde_json::from_slice(&bytes).unwrap_or_default()
	}

	/// Writes the state to `file` through a temporary file, so a reader never sees half of it; a cache that cannot be
	/// written only means checking again next time.
	fn write(&self, file: &Path) {
		let (Some(dir), Ok(bytes)) = (file.parent(), serde_json::to_vec_pretty(self)) else {
			return;
		};
		let temp = file.with_extension(format!("{}.tmp", std::process::id()));
		let stored = fs::create_dir_all(dir).is_ok() && fs::write(&temp, bytes).is_ok() && fs::rename(&temp, file).is_ok();
		if !stored {
			let _ = fs::remove_file(&temp);
		}
	}

	/// Writes the state to `file` while holding its lock file, over what another cuilo wrote meanwhile: of the two
	/// lists, the newer one stays. Returns what was written.
	fn store(self, file: &Path, key: &str, floor: Option<&List>, now: u64) -> Self {
		if let Some(dir) = file.parent() {
			let _ = fs::create_dir_all(dir);
		}
		let lock = fs::OpenOptions::new()
			.create(true)
			.truncate(false)
			.write(true)
			.open(file.with_extension("lock"));
		if let Ok(lock) = &lock {
			let _ = lock.lock();
		}
		let state = self.merged(Self::read(file), key, floor, now);
		state.write(file);
		drop(lock);
		state
	}

	/// This state with the list of `disk`, which another cuilo wrote, when that one is newer and keeps every key this
	/// one's revokes.
	fn merged(mut self, disk: Self, key: &str, floor: Option<&List>, now: u64) -> Self {
		let Some(theirs) = disk.list(key, floor) else {
			return self;
		};
		let newer = self
			.list(key, floor)
			.is_none_or(|ours| ours.older_than(&theirs) && theirs.list.goes_back_from(&ours.list).is_none());
		if newer {
			self.list = disk.list;
			self.signature = disk.signature;
			self.fetched_at = disk.fetched_at.min(now);
			self.error = disk.error;
		}
		self
	}

	/// The kept list, when its signature still verifies with `key` and it does not go back from `floor`.
	fn list(&self, key: &str, floor: Option<&List>) -> Option<Signed> {
		let signed = Signed::verified(self.list.as_ref()?.as_bytes(), self.signature.as_ref()?.as_bytes(), key).ok()?;
		floor
			.is_none_or(|floor| signed.list.goes_back_from(floor).is_none())
			.then_some(signed)
	}

	/// Whether it says cuilo checked or downloaded the list later than `now`.
	const fn after(&self, now: u64) -> bool {
		self.checked_at > now || self.first_checked_at > now || self.fetched_at > now
	}

	/// Forgets the times later than `now`, which a clock that went back or a changed file leaves: the list is due for a
	/// check, and `copy` counts as downloaded the day it was signed, before which it cannot have been.
	fn forget_future(&mut self, now: u64, copy: Option<&Signed>) {
		self.checked_at = 0;
		if self.first_checked_at > now {
			self.first_checked_at = 0;
		}
		if self.fetched_at > now {
			self.fetched_at = copy.map_or(0, |copy| copy.day.start().min(now));
		}
	}

	/// Keeps `text` and its `signature`, downloaded at `now`.
	fn keep(&mut self, text: Vec<u8>, signature: Vec<u8>, now: u64) {
		self.list = String::from_utf8(text).ok();
		self.signature = String::from_utf8(signature).ok();
		self.fetched_at = now;
		self.error = None;
	}
}

impl Remote {
	/// The list at `location` signed by `key`, kept in the folder `cache_dir` in a file named by [`cache_file_name`].
	fn new(
		location: String,
		key: &str,
		key_label: String,
		floored: bool,
		cache_dir: Option<&Path>,
		fetch: Arc<dyn Fetch>,
	) -> Self {
		let key = key.trim().to_ascii_lowercase();
		let cache = cache_dir.map(|dir| dir.join(cache_file_name(&location, &key)));
		Self {
			location,
			key,
			key_label,
			floored,
			cache,
			fetch,
			offline: false,
		}
	}

	/// The newest verified list: the kept one, replaced by a download when a day has passed since the last check.
	/// Says through `notify` why a download was refused, and when the list is old.
	fn load(&self, now: u64, built_in: &List, notify: &dyn Fn(&str)) -> Option<List> {
		let key = self.key.as_str();
		if !is_key_id(key) {
			notify(&format!(
				"{} is not a key id, so cuilo checks packs only against the list of revoked signing keys built into it",
				self.key_label
			));
			return None;
		}
		let floor = self.floored.then_some(built_in);
		let mut state = self.cache.as_deref().map(State::read).unwrap_or_default();
		let mut current = state.list(key, floor);
		if let Some(file) = &self.cache
			&& state.after(now)
		{
			notify(&format!(
				"`{}` says cuilo checked the list of revoked signing keys from {} later than now, so cuilo counts its copy as stale and checks for a new one: the clock went back, or someone changed that file",
				file.display(),
				self.location
			));
			state.forget_future(now, current.as_ref());
		}
		if !self.offline && passed(DAY, state.checked_at, now) {
			state.checked_at = now;
			if state.first_checked_at == 0 {
				state.first_checked_at = now;
			}
			match self.refresh(key, floor, current.as_ref(), &state, now, notify) {
				Ok((fresh, text, signature)) => {
					state.keep(text, signature, now);
					current = Some(fresh);
				}
				Err(reason) => state.error = Some(reason),
			}
			if let Some(file) = &self.cache {
				state = state.store(file, key, floor, now);
				current = state.list(key, floor);
			}
		}
		let warnings = [
			self.stale(&state, now),
			current.as_ref().and_then(|copy| self.old(copy, now)),
		];
		for warning in warnings.iter().flatten() {
			notify(warning);
		}
		current.map(|signed| signed.list)
	}

	/// The list downloaded now with its text and signature, when it verifies and goes back from neither `floor` nor
	/// `current`; otherwise why not, also said through `notify` when a list came but cuilo ignored it.
	fn refresh(
		&self,
		key: &str,
		floor: Option<&List>,
		current: Option<&Signed>,
		state: &State,
		now: u64,
		notify: &dyn Fn(&str),
	) -> Result<(Signed, Vec<u8>, Vec<u8>), String> {
		let (text, signature) = self.download()?;
		let fresh = Signed::verified(&text, &signature, key).map_err(|reason| {
			notify(&format!(
				"the list of revoked signing keys downloaded from {} does not verify with {} ({reason}), so cuilo ignored it and keeps checking packs against {}",
				self.location,
				self.key_label,
				keeps(current, state, now)
			));
			reason
		})?;
		if let Some(refusal) = self.refusal(&fresh, floor, current) {
			notify(&refusal);
			return Err(refusal);
		}
		Ok((fresh, text, signature))
	}

	/// Why `fresh`, downloaded from here, cannot replace `current`: it goes back from `floor`, the list built into
	/// cuilo, or from `current`, or it has `current`'s serial but was signed on an earlier day.
	fn refusal(&self, fresh: &Signed, floor: Option<&List>, current: Option<&Signed>) -> Option<String> {
		let at = format!("the list of revoked signing keys downloaded from {}", self.location);
		if let Some(rollback) = floor.and_then(|floor| fresh.list.goes_back_from(floor)) {
			return Some(Against::BuiltIn.refusal(&at, &rollback));
		}
		let current = current?;
		if let Some(rollback) = fresh.list.goes_back_from(&current.list) {
			return Some(Against::Copy.refusal(&at, &rollback));
		}
		fresh.older_than(current).then(|| {
			format!(
				"{at}, serial {}, was signed on {}, before cuilo's copy of that serial, signed on {}, so cuilo ignored it and keeps checking packs against its copy",
				fresh.list.serial, fresh.day, current.day
			)
		})
	}

	/// The warning for a list not refreshed in a week, if it is that old.
	fn stale(&self, state: &State, now: u64) -> Option<String> {
		let since = if state.fetched_at > 0 {
			state.fetched_at
		} else {
			state.first_checked_at
		};
		let age = now.saturating_sub(since);
		if since == 0 || age <= STALE {
			return None;
		}
		let why = state
			.error
			.as_deref()
			.map_or_else(String::new, |error| format!(" (the last try: {error})"));
		Some(if state.fetched_at > 0 {
			format!(
				"cuilo last downloaded the list of revoked signing keys from {} {} and could not refresh it since{why}, so a key revoked after that still verifies; it checks packs against that copy and the list built into it",
				self.location,
				ago(age)
			)
		} else {
			format!(
				"cuilo has not downloaded the list of revoked signing keys from {} since it first tried, {}{why}, so it checks packs only against the list built into it",
				self.location,
				ago(age)
			)
		})
	}

	/// The warning for a list signed more than [`MAX_AGE_DAYS`] days ago, which a host that keeps serving an old copy
	/// leaves, however often cuilo downloads it.
	fn old(&self, copy: &Signed, now: u64) -> Option<String> {
		let days = Day::of(now).since(copy.day);
		(days > MAX_AGE_DAYS).then(|| {
			format!(
				"the newest list of revoked signing keys cuilo has from {}, serial {}, was signed on {}, {}, so a key revoked since then may still verify: a list kept up to date is signed again sooner, so its host may be serving an old copy",
				self.location,
				copy.list.serial,
				copy.day,
				ago(days * DAY)
			)
		})
	}

	/// The list and its signature, from the URL or the file and the same place with `.sig` added.
	fn download(&self) -> Result<(Vec<u8>, Vec<u8>), String> {
		let signature = format!("{}{SIGNATURE_SUFFIX}", self.location);
		if self.location.starts_with("https://") {
			let get = |url: &str| self.fetch.get(url, &[]).map_err(|error| error.to_string());
			return Ok((get(&self.location)?, get(&signature)?));
		}
		if !Path::new(&self.location).is_absolute() {
			return Err(format!(
				"`{REVOCATIONS_URL_VAR}` must be an `https://` URL or the full path of a file"
			));
		}
		let read = |path: &str| {
			let mut bytes = Vec::new();
			fs::File::open(path)
				.and_then(|file| file.take(MAX_LIST_BYTES as u64 + 1).read_to_end(&mut bytes))
				.map_err(|error| format!("could not read `{path}`: {error}"))?;
			Ok::<_, String>(bytes)
		};
		Ok((read(&self.location)?, read(&signature)?))
	}
}

/// The name of the file in cuilo's cache folder that keeps the list at `location` signed by `key`, so a list signed by
/// one key, or downloaded from one place, never stands in for another's.
#[must_use]
pub fn cache_file_name(location: &str, key: &str) -> String {
	let hash = Digest::of(format!("{}\n{location}", key.trim()).as_bytes()).hex();
	format!("revoked-keys-{}.json", &hash[..CACHE_HASH_LEN])
}

/// Where the cuilo project publishes its list: `https://dl.cuilo.dev/revoked-keys.txt`.
#[must_use]
pub fn official_location() -> String {
	format!("{}/{FILE_NAME}", brand::DOWNLOAD_URL)
}

/// What cuilo keeps checking packs against when it ignores a download, for warnings.
fn keeps(current: Option<&Signed>, state: &State, now: u64) -> String {
	match current {
		Some(copy) if state.fetched_at > 0 => format!(
			"its copy, serial {}, downloaded {}, and the list built into it",
			copy.list.serial,
			ago(now.saturating_sub(state.fetched_at))
		),
		Some(copy) => format!("its copy, serial {}, and the list built into it", copy.list.serial),
		None => "the list built into it".to_owned(),
	}
}

/// `seconds` as warnings say how long ago something was, e.g. `8 days ago`.
fn ago(seconds: u64) -> String {
	match seconds / DAY {
		0 => "less than a day ago".to_owned(),
		1 => "1 day ago".to_owned(),
		days => format!("{days} days ago"),
	}
}

/// Whether `span` seconds have passed since `then`, or `then` never was, or the clock went back past it.
fn passed(span: u64, then: u64, now: u64) -> bool {
	then == 0 || now < then || now - then >= span
}

/// Whether this is a debug build started with [`TEST_OFFLINE_VAR`] set to `1`.
fn skips_official_download() -> bool {
	cfg!(debug_assertions) && std::env::var_os(TEST_OFFLINE_VAR).is_some_and(|value| value == "1")
}

/// Seconds since the Unix epoch.
fn now() -> u64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map_or(0, |since| since.as_secs())
}

thread_local! {
	/// What cuilo warned about on this thread while [`capture_warnings`] runs.
	static CAPTURED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// Puts back the warnings an outer [`capture_warnings`] collected, even when the inner one unwinds.
struct Restore(Option<Vec<String>>);

impl Drop for Restore {
	fn drop(&mut self) {
		let outer = self.0.take();
		CAPTURED.with(|captured| *captured.borrow_mut() = outer);
	}
}

/// Runs `run` and returns, with what it returns, what cuilo warned about revocation lists meanwhile on this thread,
/// instead of printing it on stderr; for servers, which send warnings to their client.
pub fn capture_warnings<T>(run: impl FnOnce() -> T) -> (T, Vec<String>) {
	let restore = Restore(CAPTURED.with(|captured| captured.replace(Some(Vec::new()))));
	let value = run();
	let warnings = CAPTURED
		.with(|captured| captured.borrow_mut().take())
		.unwrap_or_default();
	drop(restore);
	(value, warnings)
}

/// Prints `message` as a warning on stderr, with control characters left out, or keeps it for
/// [`capture_warnings`].
fn warn(message: &str) {
	let message: String = message.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
	let unclaimed = CAPTURED.with(|captured| match captured.borrow_mut().as_mut() {
		Some(warnings) => {
			warnings.push(message.clone());
			false
		}
		None => true,
	});
	if unclaimed {
		eprintln!("warning: {message}");
	}
}

/// The key ids that are revoked: the list built into cuilo, and, once a signed non-official pack needs them, the
/// newest verified list from the download host and the one `CUILO_REVOCATIONS_URL` adds. Clones share what they load;
/// a long-running session loads them again a day later.
#[derive(Clone)]
pub struct Revocations {
	built_in: Arc<List>,
	/// The official list first, then the one `CUILO_REVOCATIONS_URL` adds, if any.
	remotes: Vec<Arc<Remote>>,
	/// Whether this is [`Self::official`], whose offline form is shared too.
	official: bool,
	clock: Arc<dyn Fn() -> u64 + Send + Sync>,
	notify: Arc<dyn Fn(&str) + Send + Sync>,
	loaded: Arc<Mutex<Loaded>>,
}

/// When the remote lists were last loaded, and every key they revoked then.
type Loaded = Option<(u64, BTreeSet<String>)>;

impl fmt::Debug for Revocations {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Revocations")
			.field("built_in", &self.built_in)
			.field(
				"locations",
				&self.remotes.iter().map(|remote| &remote.location).collect::<Vec<_>>(),
			)
			.finish_non_exhaustive()
	}
}

impl Default for Revocations {
	fn default() -> Self {
		Self::built_in()
	}
}

impl Revocations {
	/// Only the list built into cuilo.
	#[must_use]
	pub fn built_in() -> Self {
		Self {
			built_in: Arc::new(List::built_in()),
			remotes: Vec::new(),
			official: false,
			clock: Arc::new(now),
			notify: Arc::new(warn),
			loaded: Arc::new(Mutex::new(None)),
		}
	}

	/// The list built into cuilo and the one at `location`, an `https://` URL or the full path of a file, signed by
	/// `key` in place of the release key, downloaded with `fetch` and kept in the folder `cache`.
	#[cfg(test)]
	pub(crate) fn new(
		location: impl Into<String>,
		key: impl Into<String>,
		cache: Option<&Path>,
		fetch: Arc<dyn Fetch>,
	) -> Self {
		let remote = Remote::new(
			location.into(),
			&key.into(),
			"the cuilo release key".to_owned(),
			true,
			cache,
			fetch,
		);
		Self {
			remotes: vec![Arc::new(remote)],
			..Self::built_in()
		}
	}

	/// Also the list at `location`, signed by `key`, or by the official list's key when `None`, kept in a cache file of
	/// its own: it adds the keys it revokes and takes none away.
	fn with_override(mut self, location: String, key: Option<String>) -> Self {
		let Some(official) = self.remotes.first().cloned() else {
			return self;
		};
		let (key, key_label) = match key {
			Some(key) => (key, format!("the key in `{REVOCATIONS_KEY_VAR}`")),
			None => (official.key.clone(), official.key_label.clone()),
		};
		let floored = key.trim().eq_ignore_ascii_case(&official.key);
		if floored && location == official.location {
			return self;
		}
		let remote = Remote {
			offline: official.offline,
			..Remote::new(
				location,
				&key,
				key_label,
				floored,
				official.cache.as_deref().and_then(Path::parent),
				official.fetch.clone(),
			)
		};
		self.remotes.push(Arc::new(remote));
		self
	}

	/// The list the cuilo project publishes at `https://dl.cuilo.dev/revoked-keys.txt`, signed by the release key,
	/// and the one `CUILO_REVOCATIONS_URL` adds, signed by `CUILO_REVOCATIONS_KEY`, each kept in the user's cache
	/// folder; one for the whole process, so they load once.
	#[must_use]
	pub fn official() -> Self {
		static OFFICIAL: OnceLock<Revocations> = OnceLock::new();
		OFFICIAL.get_or_init(|| Self::from_env(false)).clone()
	}

	/// [`Self::official`] for a read-only session: only the cached copies are read, nothing downloads or is written.
	#[must_use]
	pub fn official_offline() -> Self {
		static OFFLINE: OnceLock<Revocations> = OnceLock::new();
		OFFLINE.get_or_init(|| Self::from_env(true)).clone()
	}

	fn from_env(offline: bool) -> Self {
		let var = |name: &str| std::env::var(name).ok().filter(|value| !value.trim().is_empty());
		let official = Remote::new(
			official_location(),
			&release_key_id(),
			"the cuilo release key".to_owned(),
			true,
			user_cache_dir().as_deref(),
			default_fetch(),
		);
		let revocations = Self {
			official: true,
			remotes: vec![Arc::new(official)],
			..Self::built_in()
		};
		let revocations = match var(REVOCATIONS_URL_VAR) {
			Some(location) => revocations.with_override(location, var(REVOCATIONS_KEY_VAR)),
			None => revocations,
		};
		if offline {
			revocations.unshared_offline()
		} else if skips_official_download() {
			revocations.official_cached_only()
		} else {
			revocations
		}
	}

	/// The same lists, with the official one read only from its cached copy; the list `CUILO_REVOCATIONS_URL` names
	/// still downloads.
	fn official_cached_only(mut self) -> Self {
		if let Some(official) = self.remotes.first_mut() {
			*official = Arc::new(Remote {
				fetch: Arc::new(Offline),
				offline: true,
				..(**official).clone()
			});
		}
		self
	}

	/// The same lists, without downloading or writing anything: only the cached copies are read.
	#[must_use]
	pub fn offline(self) -> Self {
		if self.official && self.remotes.iter().any(|remote| !remote.offline) {
			Self::official_offline()
		} else {
			self.unshared_offline()
		}
	}

	/// [`Self::offline`], loading on its own rather than sharing the process's official offline lists.
	fn unshared_offline(self) -> Self {
		let remotes = self
			.remotes
			.iter()
			.map(|remote| {
				Arc::new(Remote {
					fetch: Arc::new(Offline),
					offline: true,
					..(**remote).clone()
				})
			})
			.collect();
		Self {
			remotes,
			loaded: Arc::new(Mutex::new(None)),
			..self
		}
	}

	/// Says what cuilo warns about, such as a download it ignored or a list it could not refresh in a week, with
	/// `notify` instead of on stderr.
	#[must_use]
	pub fn notify(mut self, notify: impl Fn(&str) + Send + Sync + 'static) -> Self {
		self.notify = Arc::new(notify);
		self.loaded = Arc::new(Mutex::new(None));
		self
	}

	/// Tells the time, in seconds since the Unix epoch, with `clock`.
	#[cfg(test)]
	pub(crate) fn clock(mut self, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
		self.clock = Arc::new(clock);
		self.loaded = Arc::new(Mutex::new(None));
		self
	}

	/// Uses `list` as the list built into cuilo.
	#[cfg(test)]
	pub(crate) fn with_built_in(mut self, list: List) -> Self {
		self.built_in = Arc::new(list);
		self
	}

	/// Whether the key with the id `id` is revoked; the first call that the built-in list does not answer loads the
	/// remote lists.
	#[must_use]
	pub fn revokes(&self, id: &str) -> bool {
		let id = id.trim().to_ascii_lowercase();
		if self.built_in.keys.contains(&id) {
			return true;
		}
		if self.remotes.is_empty() {
			return false;
		}
		let now = (self.clock)();
		let mut loaded = self.loaded.lock().unwrap_or_else(PoisonError::into_inner);
		if let Some((at, keys)) = loaded.as_ref()
			&& !passed(DAY, *at, now)
		{
			return keys.contains(&id);
		}
		let keys: BTreeSet<String> = self
			.remotes
			.iter()
			.filter_map(|remote| remote.load(now, &self.built_in, &*self.notify))
			.flat_map(|list| list.keys)
			.collect();
		let revoked = keys.contains(&id);
		*loaded = Some((now, keys));
		revoked
	}
}

#[cfg(feature = "remote")]
fn default_fetch() -> Arc<dyn Fetch> {
	Arc::new(crate::transport::HttpsFetch::default())
}

#[cfg(not(feature = "remote"))]
fn default_fetch() -> Arc<dyn Fetch> {
	Arc::new(Offline)
}

#[cfg(test)]
pub(crate) mod tests {
	use std::collections::BTreeMap;
	use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

	use super::*;
	use crate::transport::{FetchError, Header};

	pub(crate) const URL: &str = "https://dl.example.dev/revoked-keys.txt";
	const MIRROR: &str = "https://mirror.example.dev/revoked-keys.txt";
	const START: u64 = 1_800_000_000;

	/// A release key made for one test run, which signs lists the way the revocations workflow does.
	pub(crate) struct ListKey(crate::signing::SigningKey);

	impl ListKey {
		pub(crate) fn new() -> Self {
			Self(crate::signing::SigningKey::generate().unwrap())
		}

		/// Its key id.
		pub(crate) fn public(&self) -> String {
			self.0.public().id()
		}

		/// `text` and its signature, with `comment`.
		pub(crate) fn sign_as(&self, text: &str, comment: &str) -> (String, String) {
			let signature = self.0.sign(comment, text.as_bytes()).unwrap().to_text();
			(text.to_owned(), signature)
		}

		/// The list with `serial` and `keys`, signed on the tests' first day as the workflow signs it.
		pub(crate) fn list(&self, serial: u64, keys: &[&str]) -> (String, String) {
			self.list_on(serial, keys, Day::of(START))
		}

		/// The list with `serial` and `keys`, signed on `day`.
		fn list_on(&self, serial: u64, keys: &[&str], day: Day) -> (String, String) {
			let text = format!("# test list\nserial {serial}\n{}\n", keys.join("\n"));
			self.sign_as(&text, &format!("cuilo revoked-keys {serial} {day}"))
		}
	}

	type Hook = Box<dyn Fn() + Send + Sync>;

	/// Serves files by URL, counting requests; a missing URL fails as a server that cannot be reached, after running
	/// the hook, if any, as another cuilo working meanwhile.
	#[derive(Default)]
	pub(crate) struct Served {
		files: Mutex<BTreeMap<String, Vec<u8>>>,
		asked: AtomicUsize,
		meanwhile: Mutex<Option<Hook>>,
	}

	impl fmt::Debug for Served {
		fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
			f.debug_struct("Served")
				.field("asked", &self.asked)
				.finish_non_exhaustive()
		}
	}

	impl Served {
		pub(crate) fn serve(&self, list: &(String, String)) {
			self.serve_at(URL, list);
		}

		fn serve_at(&self, url: &str, (list, signature): &(String, String)) {
			let mut files = self.files.lock().unwrap();
			files.insert(url.to_owned(), list.clone().into_bytes());
			files.insert(format!("{url}.sig"), signature.clone().into_bytes());
		}

		fn unplug(&self) {
			self.files.lock().unwrap().clear();
		}

		pub(crate) fn asked(&self) -> usize {
			self.asked.load(Ordering::SeqCst)
		}
	}

	impl Fetch for Served {
		fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
			self.asked.fetch_add(1, Ordering::SeqCst);
			let served = self.files.lock().unwrap().get(url).cloned();
			if served.is_none() {
				let meanwhile = self.meanwhile.lock().unwrap().take();
				if let Some(meanwhile) = meanwhile {
					meanwhile();
				}
			}
			served.ok_or_else(|| FetchError {
				url: url.to_owned(),
				reason: "could not connect".to_owned(),
			})
		}
	}

	/// A test clock that the test moves.
	#[derive(Clone)]
	struct Clock(Arc<AtomicU64>);

	impl Clock {
		fn new() -> Self {
			Self(Arc::new(AtomicU64::new(START)))
		}

		fn advance(&self, seconds: u64) {
			self.0.fetch_add(seconds, Ordering::SeqCst);
		}

		fn now(&self) -> u64 {
			self.0.load(Ordering::SeqCst)
		}
	}

	/// What a test sets up: the served files, the clock, the cache folder and the warnings so far.
	struct Setup {
		served: Arc<Served>,
		clock: Clock,
		cache: tempfile::TempDir,
		key: ListKey,
		warnings: Arc<Mutex<Vec<String>>>,
	}

	impl Setup {
		fn new() -> Self {
			Self {
				served: Arc::new(Served::default()),
				clock: Clock::new(),
				cache: tempfile::tempdir().unwrap(),
				key: ListKey::new(),
				warnings: Arc::new(Mutex::new(Vec::new())),
			}
		}

		/// A fresh session's revocations, as each cuilo command starts one.
		fn session(&self) -> Revocations {
			let clock = self.clock.clone();
			let warnings = self.warnings.clone();
			Revocations::new(URL, self.key.public(), Some(self.cache.path()), self.served.clone())
				.clock(move || clock.now())
				.notify(move |message| warnings.lock().unwrap().push(message.to_owned()))
		}

		fn warnings(&self) -> Vec<String> {
			std::mem::take(&mut *self.warnings.lock().unwrap())
		}

		/// The cache file of the list at `URL`.
		fn cache_file(&self) -> PathBuf {
			self.cache.path().join(cache_file_name(URL, &self.key.public()))
		}

		/// Writes the cache file of the list at `URL` as `state`.
		fn cache_as(&self, state: &serde_json::Value) {
			fs::write(self.cache_file(), state.to_string()).unwrap();
		}

		/// The serial of the list in the cache file of `URL`.
		fn cached_serial(&self) -> Option<u64> {
			State::read(&self.cache_file())
				.list(&self.key.public(), None)
				.map(|signed| signed.list.serial)
		}
	}

	const ONE: &str = "1c507a396c8260a0d1e2f3a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8";
	const TWO: &str = "4f16435ded533568bcd1c9a8e0f7d2b6a3c5e4f1029384756afbecd1203948a7";

	#[test]
	fn the_built_in_revocation_list_should_parse() {
		let list = List::parse(BUILT_IN).unwrap();

		assert!(list.serial >= 1);
		assert_eq!(List::built_in(), list);
	}

	#[test]
	fn parse_should_read_the_serial_then_key_ids_with_comments() {
		let list = List::parse(&format!(
			"# revoked\n\nserial 7 # a comment\n{ONE} # leaked\n{}\n",
			TWO.to_ascii_uppercase()
		))
		.unwrap();

		assert_eq!(list.serial, 7);
		assert_eq!(list.keys, BTreeSet::from([ONE.to_owned(), TWO.to_owned()]));
		let no_serial = "line 1: expected `serial <N>`, a whole number above 0 without leading zeros, before any key";
		assert_eq!(List::parse(&format!("{ONE}\n")).unwrap_err(), no_serial);
		assert_eq!(List::parse("serial 0\n").unwrap_err(), no_serial);
		assert_eq!(
			List::parse("serial 1\nRWQ\n").unwrap_err(),
			"line 2: `RWQ` is not a key id of 64 hex digits"
		);
		assert_eq!(List::parse("# nothing\n").unwrap_err(), "it has no `serial <N>` line");
	}

	#[test]
	fn parse_should_refuse_a_serial_with_leading_zeros_or_signs() {
		let refused = "line 1: expected `serial <N>`, a whole number above 0 without leading zeros, before any key";

		for serial in [
			"serial 007",
			"serial 00",
			"serial +7",
			"serial 7a",
			"serial 99999999999999999999",
		] {
			assert_eq!(List::parse(serial).unwrap_err(), refused, "{serial}");
		}
		assert_eq!(List::parse("serial 70").unwrap().serial, 70);
	}

	#[test]
	fn day_should_read_and_write_only_real_dates_from_1970_on() {
		for (text, days) in [("1970-01-01", 0), ("2000-02-29", 11_016), ("2027-01-15", 20_833)] {
			let day = Day::parse(text).unwrap();
			assert_eq!(day, Day(days), "{text}");
			assert_eq!(day.to_string(), text);
		}
		assert_eq!(Day::of(START).to_string(), "2027-01-15");
		for text in [
			"2026-02-29",
			"1900-02-29",
			"2026-13-01",
			"2026-00-10",
			"2026-04-31",
			"1969-12-31",
			"2026-1-05",
			"2026-01-05 ",
			"+026-01-05",
			"2026/01/05",
		] {
			assert_eq!(Day::parse(text), None, "{text}");
		}
	}

	#[test]
	fn a_fresh_list_should_revoke_its_keys_and_be_downloaded_at_most_once_a_day() {
		let setup = Setup::new();
		setup.served.serve(&setup.key.list(2, &[ONE]));

		assert!(setup.session().revokes(ONE));
		assert!(!setup.session().revokes(TWO));
		setup.clock.advance(DAY - 1);
		assert!(setup.session().revokes(ONE));

		assert_eq!(setup.served.asked(), 2, "the list and its signature, once");
		setup.clock.advance(1);
		assert!(setup.session().revokes(ONE));
		assert_eq!(setup.served.asked(), 4);
		assert_eq!(setup.warnings(), Vec::<String>::new());
	}

	#[test]
	fn the_cached_list_should_revoke_offline_and_warn_once_it_is_a_week_old() {
		let setup = Setup::new();
		setup.served.serve(&setup.key.list(2, &[ONE]));
		assert!(setup.session().revokes(ONE));
		setup.served.unplug();

		setup.clock.advance(3 * DAY);
		assert!(setup.session().revokes(ONE), "offline, the cached list still applies");
		assert_eq!(setup.warnings(), Vec::<String>::new());
		setup.clock.advance(5 * DAY);
		let session = setup.session();
		assert!(session.revokes(ONE));
		assert!(!session.revokes(TWO));

		assert_eq!(
			setup.warnings(),
			[format!(
				"cuilo last downloaded the list of revoked signing keys from {URL} 8 days ago and could not refresh it since (the last try: could not download `{URL}`: could not connect), so a key revoked after that still verifies; it checks packs against that copy and the list built into it"
			)],
			"one warning per session"
		);
	}

	#[test]
	fn a_list_never_downloaded_should_warn_a_week_after_the_first_try() {
		let setup = Setup::new();

		assert!(!setup.session().revokes(ONE));
		setup.clock.advance(8 * DAY);
		assert!(!setup.session().revokes(ONE));

		assert_eq!(
			setup.warnings(),
			[format!(
				"cuilo has not downloaded the list of revoked signing keys from {URL} since it first tried, 8 days ago (the last try: could not download `{URL}`: could not connect), so it checks packs only against the list built into it"
			)]
		);
	}

	#[test]
	fn a_cache_that_says_it_was_checked_later_than_now_should_count_as_stale_and_be_checked_again() {
		let setup = Setup::new();
		let (list, signature) = setup.key.list_on(2, &[ONE], Day::of(START - 10 * DAY));
		let later = START + 30 * DAY;
		setup.cache_as(&serde_json::json!({
			"checked_at": later,
			"first_checked_at": later,
			"fetched_at": later,
			"list": list,
			"signature": signature,
		}));

		let session = setup.session();

		assert!(session.revokes(ONE), "the copy still applies");
		let future = format!(
			"`{}` says cuilo checked the list of revoked signing keys from {URL} later than now, so cuilo counts its copy as stale and checks for a new one: the clock went back, or someone changed that file",
			setup.cache_file().display()
		);
		assert_eq!(
			setup.warnings(),
			[
				future.clone(),
				format!(
					"cuilo last downloaded the list of revoked signing keys from {URL} 10 days ago and could not refresh it since (the last try: could not download `{URL}`: could not connect), so a key revoked after that still verifies; it checks packs against that copy and the list built into it"
				)
			]
		);
		assert_eq!(setup.served.asked(), 1, "checked again at once");
		setup.served.serve(&setup.key.list(3, &[ONE, TWO]));
		setup.clock.advance(DAY);
		assert!(setup.session().revokes(TWO));
		assert_eq!(setup.warnings(), Vec::<String>::new(), "the time is right again");
	}

	#[test]
	fn an_unverified_list_should_never_replace_the_cache_and_should_be_warned_about() {
		let setup = Setup::new();
		setup.served.serve(&setup.key.list(2, &[ONE]));
		assert!(setup.session().revokes(ONE));
		let forger = ListKey::new();
		setup.served.serve(&forger.list(3, &[]));
		setup.clock.advance(DAY);

		assert!(setup.session().revokes(ONE), "the cached list still applies");
		let (text, _) = setup.key.list(4, &[]);
		let (_, other) = setup.key.list(5, &[ONE]);
		setup.served.serve(&(text, other));
		setup.clock.advance(DAY);
		assert!(setup.session().revokes(ONE));
		setup.served.serve(&setup.key.sign_as("serial 6\n", "cuilo 2.0.0"));
		setup.clock.advance(DAY);
		assert!(setup.session().revokes(ONE));

		let warnings = setup.warnings();
		assert_eq!(warnings.len(), 3, "{warnings:?}");
		assert_eq!(
			warnings[0],
			format!(
				"the list of revoked signing keys downloaded from {URL} does not verify with the cuilo release key (it is signed by the key {}), so cuilo ignored it and keeps checking packs against its copy, serial 2, downloaded 1 day ago, and the list built into it",
				forger.public()
			)
		);
		assert!(
			warnings[1].contains("(its signature does not match it)"),
			"{}",
			warnings[1]
		);
		assert!(
			warnings[2].contains(
				"(its signed comment is `cuilo 2.0.0`, not `cuilo revoked-keys 6 <YYYY-MM-DD>` with the day it was signed)"
			),
			"{}",
			warnings[2]
		);
	}

	#[test]
	fn the_signed_comment_should_name_the_serial_and_the_day_exactly() {
		let key = ListKey::new();
		let public = key.public();
		let text = "serial 6\n";

		for comment in [
			"cuilo revoked-keys 6",
			"cuilo revoked-keys 006 2027-01-15",
			"cuilo revoked-keys 6 2027-1-15",
			"cuilo revoked-keys 6 2027-01-15 ",
			"cuilo revoked-keys 6  2027-01-15",
			"cuilo revoked-keys 6 2027-02-30",
			"cuilo revoked-keys 7 2027-01-15",
		] {
			let (list, signature) = key.sign_as(text, comment);
			assert!(
				Signed::verified(list.as_bytes(), signature.as_bytes(), &public).is_err(),
				"{comment:?}"
			);
		}
		let (list, signature) = key.sign_as(text, &List::parse(text).unwrap().signed_comment(Day::of(START)));
		let signed = Signed::verified(list.as_bytes(), signature.as_bytes(), &public).unwrap();
		assert_eq!(
			(signed.list.serial, signed.day.to_string()),
			(6, "2027-01-15".to_owned())
		);
	}

	#[test]
	fn an_older_list_should_be_refused_so_a_revocation_cannot_be_taken_back() {
		let setup = Setup::new();
		let old = setup.key.list(2, &[]);
		setup.served.serve(&setup.key.list(3, &[ONE]));
		assert!(setup.session().revokes(ONE));
		setup.served.serve(&old);
		setup.clock.advance(DAY);

		assert!(setup.session().revokes(ONE));
		assert_eq!(
			setup.warnings(),
			[format!(
				"the list of revoked signing keys downloaded from {URL} has serial 2, lower than serial 3 that cuilo already has, so cuilo ignored it: an older list could take back a revocation"
			)]
		);
	}

	#[test]
	fn a_list_signed_again_should_replace_the_copy_only_on_a_later_day() {
		let setup = Setup::new();
		let first = Day::of(START);
		setup.served.serve(&setup.key.list_on(3, &[ONE], first));
		assert!(setup.session().revokes(ONE));
		let later = Day(first.0 + 1);
		setup.served.serve(&setup.key.list_on(3, &[ONE], later));
		setup.clock.advance(DAY);
		assert!(setup.session().revokes(ONE));
		assert_eq!(setup.warnings(), Vec::<String>::new());

		setup.served.serve(&setup.key.list_on(3, &[ONE], first));
		setup.clock.advance(DAY);

		assert!(setup.session().revokes(ONE));
		assert_eq!(
			setup.warnings(),
			[format!(
				"the list of revoked signing keys downloaded from {URL}, serial 3, was signed on {first}, before cuilo's copy of that serial, signed on {later}, so cuilo ignored it and keeps checking packs against its copy"
			)]
		);
	}

	#[test]
	fn a_newer_list_should_keep_every_key_and_add_new_ones() {
		let setup = Setup::new();
		setup.served.serve(&setup.key.list(3, &[ONE]));
		assert!(setup.session().revokes(ONE));
		setup.served.serve(&setup.key.list(4, &[TWO]));
		setup.clock.advance(DAY);

		assert!(setup.session().revokes(ONE), "a newer list that drops a key is refused");
		assert_eq!(
			setup.warnings(),
			[format!(
				"the list of revoked signing keys downloaded from {URL}, serial 4, leaves out {ONE} that serial 3 revokes, so cuilo ignored it: a revoked key stays revoked"
			)]
		);
		setup.served.serve(&setup.key.list(5, &[ONE, TWO]));
		setup.clock.advance(DAY);
		let session = setup.session();
		assert!(session.revokes(ONE) && session.revokes(TWO));
		assert_eq!(setup.warnings(), Vec::<String>::new());
	}

	#[test]
	fn without_a_copy_a_list_that_goes_back_from_the_built_in_one_should_be_refused() {
		let setup = Setup::new();
		let built_in = List {
			serial: 3,
			keys: BTreeSet::from([ONE.to_owned()]),
		};
		let session = || setup.session().with_built_in(built_in.clone());
		setup.served.serve(&setup.key.list(2, &[TWO]));

		assert!(!session().revokes(TWO), "serial 2 is older than the built-in serial 3");
		setup.served.serve(&setup.key.list(3, &[ONE, TWO]));
		setup.clock.advance(DAY);
		assert!(!session().revokes(TWO), "the built-in serial 3 revokes only ONE");
		setup.served.serve(&setup.key.list(4, &[TWO]));
		setup.clock.advance(DAY);
		assert!(!session().revokes(TWO), "serial 4 leaves ONE out");

		assert_eq!(
			setup.warnings(),
			[
				format!(
					"the list of revoked signing keys downloaded from {URL} has serial 2, lower than serial 3 of the list built into cuilo, so cuilo ignored it: an older list could take back a revocation"
				),
				format!(
					"the list of revoked signing keys downloaded from {URL} has serial 3, as the list built into cuilo does, but revokes other keys, so cuilo ignored it"
				),
				format!(
					"the list of revoked signing keys downloaded from {URL}, serial 4, leaves out {ONE} that serial 3, built into cuilo, revokes, so cuilo ignored it: a revoked key stays revoked"
				),
			]
		);
		assert_eq!(
			setup.cached_serial(),
			None,
			"nothing older than the built-in list is kept"
		);
		setup.served.serve(&setup.key.list(4, &[ONE, TWO]));
		setup.clock.advance(DAY);
		assert!(session().revokes(TWO));
		assert_eq!(setup.cached_serial(), Some(4));
	}

	#[test]
	fn a_cached_list_older_than_the_built_in_one_should_not_count() {
		let setup = Setup::new();
		let (list, signature) = setup.key.list(1, &[TWO]);
		setup.cache_as(&serde_json::json!({
			"checked_at": START,
			"first_checked_at": START,
			"fetched_at": START,
			"list": list,
			"signature": signature,
		}));
		let built_in = List {
			serial: 2,
			keys: BTreeSet::from([ONE.to_owned()]),
		};

		let session = setup.session().with_built_in(built_in);

		assert!(session.revokes(ONE));
		assert!(!session.revokes(TWO));
		assert_eq!(setup.served.asked(), 0, "checked less than a day ago");
	}

	#[test]
	fn an_override_should_only_add_keys_to_the_official_list() {
		let setup = Setup::new();
		let mirror = ListKey::new();
		setup.served.serve(&setup.key.list(2, &[ONE]));
		setup.served.serve_at(MIRROR, &mirror.list(1, &[]));
		let session = || setup.session().with_override(MIRROR.to_owned(), Some(mirror.public()));

		assert!(session().revokes(ONE), "the official list still applies");
		setup.served.serve_at(MIRROR, &mirror.list(2, &[TWO]));
		setup.clock.advance(DAY);
		let both = session();
		assert!(both.revokes(ONE) && both.revokes(TWO));

		setup.served.unplug();
		setup.clock.advance(DAY);
		let cached = session();
		assert!(
			cached.revokes(ONE) && cached.revokes(TWO),
			"each list keeps its own copy"
		);
		assert_eq!(setup.warnings(), Vec::<String>::new());
		assert_eq!(
			fs::read_dir(setup.cache.path()).unwrap().count(),
			4,
			"two lists and their locks"
		);
	}

	#[test]
	fn the_official_list_cached_only_should_still_revoke_from_its_copy_while_the_override_downloads() {
		let setup = Setup::new();
		let mirror = ListKey::new();
		setup.served.serve(&setup.key.list(2, &[ONE]));
		assert!(setup.session().revokes(ONE));
		let asked = setup.served.asked();
		setup.served.serve(&setup.key.list(3, &[ONE]));
		setup.served.serve_at(MIRROR, &mirror.list(1, &[TWO]));
		setup.clock.advance(DAY);

		let session = setup
			.session()
			.with_override(MIRROR.to_owned(), Some(mirror.public()))
			.official_cached_only();

		assert!(session.revokes(ONE), "the official copy still applies");
		assert!(session.revokes(TWO), "the override still downloads");
		assert_eq!(
			setup.served.asked(),
			asked + 2,
			"only the override's list and signature"
		);
		assert_eq!(
			setup.cached_serial(),
			Some(2),
			"the official copy is neither refreshed nor rewritten"
		);
		assert_eq!(setup.warnings(), Vec::<String>::new());
	}

	#[test]
	fn an_override_signed_by_the_release_key_should_not_go_back_from_the_built_in_list() {
		let setup = Setup::new();
		let built_in = List {
			serial: 3,
			keys: BTreeSet::from([ONE.to_owned()]),
		};
		setup.served.serve(&setup.key.list(3, &[ONE]));
		setup.served.serve_at(MIRROR, &setup.key.list(2, &[TWO]));

		let session = setup
			.session()
			.with_built_in(built_in)
			.with_override(MIRROR.to_owned(), None);

		assert!(!session.revokes(TWO));
		assert_eq!(
			setup.warnings(),
			[format!(
				"the list of revoked signing keys downloaded from {MIRROR} has serial 2, lower than serial 3 of the list built into cuilo, so cuilo ignored it: an older list could take back a revocation"
			)]
		);
	}

	#[test]
	fn a_list_signed_more_than_90_days_ago_should_warn_that_its_host_may_serve_an_old_copy() {
		let setup = Setup::new();
		let today = Day::of(START);
		setup.served.serve(&setup.key.list_on(2, &[ONE], Day(today.0 - 90)));
		assert!(setup.session().revokes(ONE));
		assert_eq!(setup.warnings(), Vec::<String>::new());

		let signed = Day(today.0 - 91);
		setup.served.serve(&setup.key.list_on(3, &[ONE], signed));
		setup.clock.advance(DAY);
		assert!(setup.session().revokes(ONE));

		assert_eq!(
			setup.warnings(),
			[format!(
				"the newest list of revoked signing keys cuilo has from {URL}, serial 3, was signed on {signed}, 92 days ago, so a key revoked since then may still verify: a list kept up to date is signed again sooner, so its host may be serving an old copy"
			)]
		);
		assert_eq!(signed.to_string(), "2026-10-16");
	}

	#[test]
	fn a_concurrent_writer_should_never_lower_the_serial() {
		let setup = Setup::new();
		setup.served.serve(&setup.key.list(3, &[ONE]));
		assert!(setup.session().revokes(ONE));
		setup.served.unplug();
		setup.clock.advance(DAY);
		let other = Arc::new(Served::default());
		other.serve(&setup.key.list(4, &[ONE, TWO]));
		let (clock, key, cache) = (
			setup.clock.clone(),
			setup.key.public(),
			setup.cache.path().to_path_buf(),
		);
		*setup.served.meanwhile.lock().unwrap() = Some(Box::new(move || {
			let other = Revocations::new(URL, key.clone(), Some(&cache), other.clone())
				.clock({
					let clock = clock.clone();
					move || clock.now()
				})
				.notify(|_| {});
			assert!(other.revokes(TWO), "the other cuilo downloads serial 4");
		}));

		let session = setup.session();

		assert!(session.revokes(TWO), "it takes the newer list the other cuilo wrote");
		assert_eq!(setup.cached_serial(), Some(4));
	}

	#[test]
	fn the_built_in_list_should_always_apply_and_be_read_without_downloading() {
		let setup = Setup::new();
		let built_in = List {
			serial: 1,
			keys: BTreeSet::from([TWO.to_owned()]),
		};

		let session = setup.session().with_built_in(built_in.clone());

		assert!(session.revokes(&TWO.to_ascii_lowercase()));
		assert_eq!(setup.served.asked(), 0);
		assert!(Revocations::built_in().with_built_in(built_in).revokes(TWO));
	}

	#[test]
	fn an_offline_session_should_read_the_cache_and_never_download_or_write() {
		let setup = Setup::new();
		setup.served.serve(&setup.key.list(2, &[ONE]));
		assert!(setup.session().revokes(ONE));
		let file = setup.cache_file();
		let before = fs::read(&file).unwrap();
		setup.clock.advance(2 * DAY);

		assert!(setup.session().offline().revokes(ONE));
		assert_eq!(setup.served.asked(), 2);
		assert_eq!(fs::read(&file).unwrap(), before);
	}

	#[test]
	fn the_official_lists_should_initialize_without_waiting_on_themselves() {
		let (sent, received) = std::sync::mpsc::channel();
		std::thread::spawn(move || {
			let offline = Revocations::official_offline();
			let online = Revocations::official();
			let switched = online.clone().offline();
			let again = Revocations::official_offline().offline();
			let _ = sent.send([
				offline.remotes.iter().all(|remote| remote.offline),
				online.remotes.iter().all(|remote| !remote.offline),
				switched.remotes.iter().all(|remote| remote.offline),
				again.remotes.iter().all(|remote| remote.offline),
				online
					.remotes
					.first()
					.is_some_and(|remote| remote.location == official_location()),
			]);
		});

		let answers = received
			.recv_timeout(std::time::Duration::from_secs(10))
			.expect("making the official lists hung");

		assert_eq!(answers, [true; 5]);
	}

	#[test]
	fn a_list_from_a_file_should_load_with_its_signature_beside_it() {
		let setup = Setup::new();
		let dir = tempfile::tempdir().unwrap();
		let (text, signature) = setup.key.list(2, &[ONE]);
		let file = dir.path().join("revoked-keys.txt");
		fs::write(&file, text).unwrap();
		fs::write(dir.path().join("revoked-keys.txt.sig"), signature).unwrap();
		let session = Revocations::new(file.to_string_lossy(), setup.key.public(), None, Arc::new(Offline));

		assert!(session.revokes(ONE));
	}

	#[test]
	fn captured_warnings_should_be_returned_instead_of_printed() {
		let ((), outer) = capture_warnings(|| {
			warn("outer");
			let ((), inner) = capture_warnings(|| warn("inner\nline"));
			assert_eq!(inner, ["inner line"]);
			warn("after");
		});

		assert_eq!(outer, ["outer", "after"]);
		assert!(CAPTURED.with(|captured| captured.borrow().is_none()));
	}

	#[test]
	fn a_list_should_go_back_from_another_with_a_lower_serial_a_key_left_out_or_other_keys() {
		let list = |serial, keys: &[&str]| List {
			serial,
			keys: keys.iter().map(|key| (*key).to_owned()).collect(),
		};

		assert_eq!(list(3, &[ONE]).goes_back_from(&list(3, &[ONE])), None);
		assert_eq!(list(4, &[ONE, TWO]).goes_back_from(&list(3, &[ONE])), None);
		assert_eq!(
			list(2, &[ONE]).goes_back_from(&list(3, &[ONE])).unwrap().to_string(),
			"serial 2 is lower than serial 3"
		);
		assert_eq!(
			list(4, &[TWO]).goes_back_from(&list(3, &[ONE])).unwrap().to_string(),
			format!("serial 4 leaves out {ONE} that serial 3 revokes")
		);
		assert_eq!(
			list(3, &[ONE, TWO])
				.goes_back_from(&list(3, &[ONE]))
				.unwrap()
				.to_string(),
			"it revokes other keys under the same serial 3"
		);
	}
}
