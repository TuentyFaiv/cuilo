//! Downloaded packs, stored by content hash so pinned packs load offline.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use cuilo_core::Pack;
use cuilo_core::model::Digest;
use cuilo_core::workspace::user_cache_dir;

use crate::SourceError;
use crate::resolver::{MAX_SIGNATURE_SIZE, SIGNATURE_SUFFIX, is_tarball_name};
use crate::transport::MAX_DOWNLOAD;

/// The folder of a pack cache that holds downloaded registry items.
const REGISTRY_DIR: &str = "registry";

/// The folder of a pack cache that keeps the release tarballs of packs loaded where attestations were required, one
/// subfolder per pack digest, so `gh` can check them again without a download.
const RELEASES_DIR: &str = "releases";

/// A release tarball kept in the cache, as stored: nothing vouches for it until `gh` verifies it again.
#[derive(Debug)]
pub(crate) struct CachedRelease {
	/// The tarball's file name, e.g. `acme-ui-1.0.0.tar.gz`.
	pub(crate) file: String,
	/// The tarball.
	pub(crate) tarball: Vec<u8>,
	/// The signature that was served beside it, for a tarball without its own `pack.minisig`.
	pub(crate) signature: Option<Vec<u8>>,
}

/// A folder of downloaded packs, one subfolder per content hash.
#[derive(Clone, Debug)]
pub struct Cache {
	dir: PathBuf,
}

impl Cache {
	/// A cache in `dir`.
	#[must_use]
	pub fn new(dir: impl Into<PathBuf>) -> Self {
		Self { dir: dir.into() }
	}

	/// The `packs` folder of the user's cache: `$CUILO_CACHE_DIR`, else the OS cache folder.
	#[must_use]
	pub fn user() -> Option<Self> {
		Some(Self::new(user_cache_dir()?.join("packs")))
	}

	/// The cache of downloaded registry items, in this cache's `registry` folder, each set stored by the digest that
	/// pins the packs built from it.
	#[must_use]
	pub(crate) fn registry(&self) -> Self {
		Self::new(self.dir.join(REGISTRY_DIR))
	}

	/// The file `name` stored with `digest`, if present, as stored; callers check that it still matches `digest`.
	pub(crate) fn file(&self, digest: &Digest, name: &str) -> Result<Option<Vec<u8>>, SourceError> {
		let file = self.entry(digest).join(name);
		match fs::read(&file) {
			Ok(bytes) => Ok(Some(bytes)),
			Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
			Err(source) => Err(io(&file, source)),
		}
	}

	/// The cached pack with `digest`, if present and intact.
	pub fn get(&self, digest: &Digest) -> Result<Option<Pack>, SourceError> {
		let dir = self.entry(digest);
		if !dir.is_dir() {
			return Ok(None);
		}
		let pack = Pack::load(&dir)?;
		Ok((pack.digest() == *digest).then_some(pack))
	}

	/// Stores `files`, the pack with `digest`; writes to a temporary folder first so readers never see half a pack.
	pub fn put(&self, digest: &Digest, files: &BTreeMap<String, Vec<u8>>) -> Result<(), SourceError> {
		let target = self.entry(digest);
		if target.is_dir() {
			return Ok(());
		}
		fs::create_dir_all(&self.dir).map_err(|source| io(&self.dir, source))?;
		let temp = self.dir.join(format!(".{}.{}", digest.hex(), std::process::id()));
		for (path, bytes) in files {
			let file = temp.join(path);
			if let Some(parent) = file.parent() {
				fs::create_dir_all(parent).map_err(|source| io(parent, source))?;
			}
			fs::write(&file, bytes).map_err(|source| io(&file, source))?;
		}
		match fs::rename(&temp, &target) {
			Ok(()) => Ok(()),
			Err(_) if target.is_dir() => fs::remove_dir_all(&temp).map_err(|source| io(&temp, source)),
			Err(source) => Err(io(&target, source)),
		}
	}

	fn entry(&self, digest: &Digest) -> PathBuf {
		self.dir.join(digest.hex())
	}

	/// The release tarball kept with `digest`, `releases/<digest>/<file>`, when there is exactly one, with the
	/// signature beside it; callers check that it still holds the pack with `digest`, and have `gh` verify it.
	pub(crate) fn release(&self, digest: &Digest) -> Result<Option<CachedRelease>, SourceError> {
		let dir = self.release_dir(digest);
		let entries = match fs::read_dir(&dir) {
			Ok(entries) => entries,
			Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
			Err(source) => return Err(io(&dir, source)),
		};
		let mut tarballs = Vec::new();
		for entry in entries {
			let entry = entry.map_err(|source| io(&dir, source))?;
			if let Some(name) = entry.file_name().to_str().filter(|name| is_tarball_name(name)) {
				tarballs.push(name.to_owned());
			}
		}
		let [file] = tarballs.as_slice() else {
			return Ok(None);
		};
		let Some(tarball) = read_at_most(&dir.join(file), MAX_DOWNLOAD)? else {
			return Ok(None);
		};
		let signature = read_at_most(
			&dir.join(format!("{file}{SIGNATURE_SUFFIX}")),
			MAX_SIGNATURE_SIZE as u64,
		)?;
		Ok(Some(CachedRelease {
			file: file.clone(),
			tarball,
			signature,
		}))
	}

	/// Keeps `tarball`, the release file `file` that held the pack with `digest`, and the `signature` served beside
	/// it, in place of what was kept for that digest.
	pub(crate) fn put_release(
		&self,
		digest: &Digest,
		file: &str,
		tarball: &[u8],
		signature: Option<&[u8]>,
	) -> Result<(), SourceError> {
		if !is_tarball_name(file) {
			return Ok(());
		}
		let releases = self.dir.join(RELEASES_DIR);
		let target = self.release_dir(digest);
		let temp = releases.join(format!(".{}.{}", digest.hex(), std::process::id()));
		let _ = fs::remove_dir_all(&temp);
		fs::create_dir_all(&temp).map_err(|source| io(&temp, source))?;
		let written = fs::write(temp.join(file), tarball).and_then(|()| match signature {
			Some(signature) => fs::write(temp.join(format!("{file}{SIGNATURE_SUFFIX}")), signature),
			None => Ok(()),
		});
		if let Err(source) = written {
			let _ = fs::remove_dir_all(&temp);
			return Err(io(&temp, source));
		}
		match fs::remove_dir_all(&target) {
			Err(error) if error.kind() != ErrorKind::NotFound => {
				let _ = fs::remove_dir_all(&temp);
				return Err(io(&target, error));
			}
			_ => {}
		}
		match fs::rename(&temp, &target) {
			Ok(()) => Ok(()),
			Err(_) if target.is_dir() => fs::remove_dir_all(&temp).map_err(|source| io(&temp, source)),
			Err(source) => Err(io(&target, source)),
		}
	}

	fn release_dir(&self, digest: &Digest) -> PathBuf {
		self.dir.join(RELEASES_DIR).join(digest.hex())
	}
}

/// The file at `path` when it is there and at most `max` bytes long.
fn read_at_most(path: &Path, max: u64) -> Result<Option<Vec<u8>>, SourceError> {
	match fs::metadata(path) {
		Ok(metadata) if metadata.is_file() && metadata.len() <= max => {}
		Ok(_) => return Ok(None),
		Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
		Err(source) => return Err(io(path, source)),
	}
	fs::read(path).map(Some).map_err(|source| io(path, source))
}

fn io(path: &Path, source: std::io::Error) -> SourceError {
	SourceError::Cache {
		path: path.to_path_buf(),
		source,
	}
}
