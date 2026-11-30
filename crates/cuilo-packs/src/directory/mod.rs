//! The community pack directory: reading its published index, kept in cuilo's cache, and fetching and verifying the
//! versions a listing points to, for `cuilo directory check` and `cuilo directory index`.

mod verify;

use std::fmt;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cuilo_core::directory::{INDEX_URL, Index, MAX_INDEX_BYTES, Tier};
use cuilo_core::model::Digest;
use cuilo_core::policy::ReviewedPacks;
use cuilo_core::workspace::user_cache_dir;

pub use verify::{Skipped, Verified, release_url, tag_prefix, verify_listing};

use crate::SourceError;
use crate::transport::{Fetch, Offline};

/// The environment variable that points cuilo at another index: an `https://` URL, or the full path of a file.
pub const DIRECTORY_URL_VAR: &str = "CUILO_DIRECTORY_URL";

/// How long a downloaded index is used before cuilo downloads it again.
const FRESH: Duration = Duration::from_hours(1);

/// How long a downloaded index stands in when a new one cannot be downloaded.
const STALE: Duration = Duration::from_hours(24 * 7);

/// How many hex digits of its location's SHA-256 a cached index's file name has.
const CACHE_HASH_LEN: usize = 16;

/// Where the directory's index is read from, and where a downloaded copy is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Directory {
	/// An `https://` URL, or the full path of a local file.
	location: String,
	/// The folder downloaded indexes are kept in, each in a file named after the URL it came from.
	cache: Option<PathBuf>,
}

impl Default for Directory {
	fn default() -> Self {
		Self::official()
	}
}

impl Directory {
	/// The index at `location`, an `https://` URL or the full path of a local file, kept in the folder `cache` when
	/// downloaded, in a file of its own, so a copy from one location never stands in for another's.
	#[must_use]
	pub fn new(location: impl Into<String>, cache: Option<PathBuf>) -> Self {
		Self {
			location: location.into(),
			cache,
		}
	}

	/// The community directory's index, or the one `CUILO_DIRECTORY_URL` names, kept in the `directory` folder of the
	/// user's cache.
	#[must_use]
	pub fn official() -> Self {
		let location = std::env::var(DIRECTORY_URL_VAR)
			.ok()
			.filter(|value| !value.trim().is_empty())
			.unwrap_or_else(|| INDEX_URL.to_owned());
		Self::new(location, user_cache_dir().map(|dir| dir.join("directory")))
	}

	/// Where the index is read from.
	#[must_use]
	pub fn location(&self) -> &str {
		&self.location
	}

	/// The file a download from this location is kept in: `index-<hash>.json`, after the SHA-256 of the location.
	fn cache_file(&self) -> Option<PathBuf> {
		let hash = Digest::of(self.location.as_bytes()).hex();
		let name = format!("index-{}.json", &hash[..CACHE_HASH_LEN]);
		self.cache.as_ref().map(|dir| dir.join(name))
	}

	/// The index: a copy downloaded within the last hour, else a new download with `fetch`, else a copy downloaded
	/// within the last week.
	pub fn index(&self, fetch: &dyn Fetch) -> Result<Index, SourceError> {
		let invalid =
			|reason: String| SourceError::Directory(format!("the pack directory at `{}`: {reason}", self.location));
		if !self.location.starts_with("https://") {
			let path = Path::new(&self.location);
			if !path.is_absolute() {
				return Err(invalid(format!(
					"`{DIRECTORY_URL_VAR}` must be an `https://` URL or the full path of a file"
				)));
			}
			let bytes = read_limited(path).ok_or_else(|| invalid("could not read the file".to_owned()))?;
			return Index::parse(&bytes).map_err(invalid);
		}
		let cache = self.cache_file();
		let cached = cache.as_deref().and_then(|file| {
			let age = fs::metadata(file).ok()?.modified().ok()?.elapsed().unwrap_or_default();
			Some((Index::parse(&read_limited(file)?).ok()?, age))
		});
		if let Some((index, age)) = &cached
			&& *age <= FRESH
		{
			return Ok(index.clone());
		}
		match fetch.get(&self.location, &[]) {
			Ok(bytes) => {
				let index = Index::parse(&bytes).map_err(invalid)?;
				if let Some(file) = &cache {
					keep(file, &bytes);
				}
				Ok(index)
			}
			Err(error) => match cached {
				Some((index, age)) if age <= STALE => Ok(index),
				_ => Err(SourceError::Directory(format!(
					"could not read the pack directory: {error}; cuilo has no copy from the last week"
				))),
			},
		}
	}
}

/// Reads the directory's index for `packs.reviewed_only`, as `cuilo-core` asks, with the same HTTPS client as packs.
#[derive(Clone)]
pub struct DirectoryDownload {
	directory: Directory,
	fetch: Arc<dyn Fetch>,
}

impl DirectoryDownload {
	/// Reads `directory` with `fetch`.
	#[must_use]
	pub fn new(directory: Directory, fetch: Arc<dyn Fetch>) -> Self {
		Self { directory, fetch }
	}

	/// The community directory over HTTPS; without the `remote` feature, only the cached copy.
	#[must_use]
	pub fn https() -> Self {
		#[cfg(feature = "remote")]
		let fetch: Arc<dyn Fetch> = Arc::new(crate::transport::HttpsFetch::default());
		#[cfg(not(feature = "remote"))]
		let fetch: Arc<dyn Fetch> = Arc::new(Offline);
		Self::new(Directory::official(), fetch)
	}

	/// The community directory's cached copy only, for sessions that download nothing.
	#[must_use]
	pub fn cached() -> Self {
		Self::new(Directory::official(), Arc::new(Offline))
	}
}

impl fmt::Debug for DirectoryDownload {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("DirectoryDownload")
			.field("directory", &self.directory)
			.finish_non_exhaustive()
	}
}

impl ReviewedPacks for DirectoryDownload {
	fn reviewed(&self) -> Result<std::collections::BTreeMap<String, String>, String> {
		let index = self.directory.index(&*self.fetch).map_err(|error| error.to_string())?;
		Ok(
			index
				.packs
				.into_iter()
				.filter(|pack| pack.tier == Tier::Reviewed)
				.map(|pack| (pack.name.to_string(), pack.signer.key))
				.collect(),
		)
	}
}

/// The file at `path` when it is a regular file of at most [`MAX_INDEX_BYTES`].
fn read_limited(path: &Path) -> Option<Vec<u8>> {
	let file = fs::File::open(path).ok()?;
	if !file.metadata().ok()?.is_file() {
		return None;
	}
	let mut bytes = Vec::new();
	file.take(MAX_INDEX_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
	(bytes.len() <= MAX_INDEX_BYTES).then_some(bytes)
}

/// Stores `bytes` at `file` through a temporary file, so a reader never sees half of it; a cache that cannot be
/// written only means downloading again next time.
fn keep(file: &Path, bytes: &[u8]) {
	let Some(dir) = file.parent() else {
		return;
	};
	let temp = dir.join(format!(".{}.{}.tmp", std::process::id(), Digest::of(bytes).hex()));
	let stored = fs::create_dir_all(dir).is_ok() && fs::write(&temp, bytes).is_ok() && fs::rename(&temp, file).is_ok();
	if !stored {
		let _ = fs::remove_file(&temp);
	}
}

/// Sets the modification time of the cached index, so tests can age it.
#[cfg(test)]
pub(crate) fn age(file: &Path, by: Duration) {
	if let Ok(handle) = fs::File::options().write(true).open(file) {
		let _ = handle.set_modified(std::time::SystemTime::now() - by);
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Mutex;

	use super::*;
	use crate::transport::{FetchError, Header};

	const EMPTY: &str = "{\"schema_version\": 1, \"repository\": \"TuentyFaiv/cuilo-directory\", \"packs\": []}";
	const URL: &str = "https://raw.githubusercontent.com/TuentyFaiv/cuilo-directory/index/index.json";

	/// Serves `body`, or fails when it is `None`, and counts the downloads.
	#[derive(Debug, Default)]
	struct Served {
		body: Mutex<Option<String>>,
		asked: Mutex<usize>,
	}

	impl Fetch for Served {
		fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
			if let Ok(mut asked) = self.asked.lock() {
				*asked += 1;
			}
			self
				.body
				.lock()
				.ok()
				.and_then(|body| body.clone())
				.map(String::into_bytes)
				.ok_or_else(|| FetchError {
					url: url.to_owned(),
					reason: "the server answered HTTP 503".to_owned(),
				})
		}
	}

	fn served(body: Option<&str>) -> Served {
		Served {
			body: Mutex::new(body.map(str::to_owned)),
			asked: Mutex::new(0),
		}
	}

	#[test]
	fn index_should_download_once_an_hour_and_fall_back_to_a_copy_from_the_last_week() {
		let dir = tempfile::tempdir().unwrap();
		let directory = Directory::new(URL, Some(dir.path().join("directory")));
		let file = directory.cache_file().unwrap();
		let fetch = served(Some(EMPTY));

		directory.index(&fetch).unwrap();
		directory.index(&fetch).unwrap();
		let downloads = *fetch.asked.lock().unwrap();
		age(&file, Duration::from_hours(2));
		let down = served(None);
		let stale = directory.index(&down);
		age(&file, Duration::from_hours(24 * 8));
		let too_old = directory.index(&down).unwrap_err().to_string();

		assert_eq!(downloads, 1);
		assert!(stale.is_ok());
		assert!(too_old.contains("cuilo has no copy from the last week"), "{too_old}");
	}

	#[test]
	fn index_should_refuse_an_invalid_index_and_keep_the_last_good_one() {
		let dir = tempfile::tempdir().unwrap();
		let directory = Directory::new(URL, Some(dir.path().to_path_buf()));
		let file = directory.cache_file().unwrap();
		directory.index(&served(Some(EMPTY))).unwrap();
		age(&file, Duration::from_hours(2));

		let error = directory
			.index(&served(Some("{\"schema_version\": 1}")))
			.unwrap_err()
			.to_string();

		assert!(error.starts_with("the pack directory at `https://"), "{error}");
		assert_eq!(fs::read_to_string(&file).unwrap(), EMPTY);
	}

	#[test]
	fn an_index_from_another_location_should_never_stand_in_for_this_one() {
		let dir = tempfile::tempdir().unwrap();
		let mirror = Directory::new("https://mirror.example.dev/index.json", Some(dir.path().to_path_buf()));
		let official = Directory::new(URL, Some(dir.path().to_path_buf()));
		let listed = EMPTY.replace(
			"\"packs\": []",
			"\"commit\": \"0123456789abcdef0123456789abcdef01234567\", \"packs\": []",
		);
		mirror.index(&served(Some(&listed))).unwrap();

		let offline = official.index(&served(None)).unwrap_err().to_string();
		let fetch = served(Some(EMPTY));
		let online = official.index(&fetch).unwrap();
		let again = mirror.index(&served(None)).unwrap();

		assert!(offline.contains("cuilo has no copy from the last week"), "{offline}");
		assert_eq!(*fetch.asked.lock().unwrap(), 1, "it took the mirror's copy as fresh");
		assert_eq!(online.commit, None);
		assert!(again.commit.is_some(), "the mirror's copy was overwritten");
	}

	#[test]
	fn a_local_index_should_need_a_full_path() {
		let dir = tempfile::tempdir().unwrap();
		let file = dir.path().join("index.json");
		fs::write(&file, EMPTY).unwrap();

		let local = Directory::new(file.display().to_string(), None).index(&Offline);
		let relative = Directory::new("index.json", None)
			.index(&Offline)
			.unwrap_err()
			.to_string();

		assert!(local.is_ok());
		assert!(
			relative.contains("must be an `https://` URL or the full path"),
			"{relative}"
		);
	}
}
