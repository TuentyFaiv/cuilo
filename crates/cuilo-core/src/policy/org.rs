//! The org policy a project's policy extends: read from cuilo's cache by its pinned hash, else downloaded once.

use std::fmt;
use std::fs;
use std::io::Read as _;
use std::path::Path;

use super::PolicyError;
use super::file::{Extends, MAX_POLICY_BYTES};
use crate::model::Digest;

/// Downloads an org policy; `cuilo-packs` provides one over HTTPS, and tests serve their own.
pub trait PolicyFetch: Send + Sync + fmt::Debug {
	/// The body at `url`, an `https://` URL, or why it could not be downloaded.
	fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// The org policy `extends` pins: the cached copy in `cache` when its hash matches, else a download with `fetch`,
/// kept in `cache` once its hash matches. Without `fetch`, only the cache is read.
pub(crate) fn org_policy(
	extends: &Extends,
	cache: Option<&Path>,
	fetch: Option<&dyn PolicyFetch>,
) -> Result<String, PolicyError> {
	let pinned = extends.sha256.to_ascii_lowercase();
	let file = cache.map(|dir| dir.join(format!("{pinned}.toml")));
	if let Some(bytes) = file.as_deref().and_then(read_limited)
		&& Digest::of(&bytes).hex() == pinned
		&& let Ok(text) = String::from_utf8(bytes)
	{
		return Ok(text);
	}
	let url = extends.url.clone();
	let fetch = fetch.ok_or_else(|| PolicyError::NotCached { url: url.clone() })?;
	let bytes = fetch.get(&extends.url).map_err(|reason| PolicyError::Fetch {
		url: url.clone(),
		reason,
	})?;
	if bytes.len() > MAX_POLICY_BYTES {
		return Err(PolicyError::Fetch {
			url,
			reason: format!("it is larger than {MAX_POLICY_BYTES} bytes"),
		});
	}
	let actual = Digest::of(&bytes).hex();
	if actual != pinned {
		return Err(PolicyError::Mismatch {
			url,
			expected: pinned,
			actual,
		});
	}
	let text = String::from_utf8(bytes).map_err(|_| PolicyError::Invalid {
		file: url,
		message: "not valid UTF-8".to_owned(),
	})?;
	if let (Some(dir), Some(file)) = (cache, &file) {
		keep(dir, file, text.as_bytes());
	}
	Ok(text)
}

/// The file at `path` when it is a regular file of at most [`MAX_POLICY_BYTES`].
fn read_limited(path: &Path) -> Option<Vec<u8>> {
	let file = fs::File::open(path).ok()?;
	if !file.metadata().ok()?.is_file() {
		return None;
	}
	let mut bytes = Vec::new();
	file.take(MAX_POLICY_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
	(bytes.len() <= MAX_POLICY_BYTES).then_some(bytes)
}

/// Stores `bytes` at `file` in `dir` through a temporary file, so a reader never sees half of it; a cache that
/// cannot be written only means downloading again next time.
fn keep(dir: &Path, file: &Path, bytes: &[u8]) {
	let temp = dir.join(format!(".{}.{}.tmp", std::process::id(), Digest::of(bytes).hex()));
	let stored = fs::create_dir_all(dir).is_ok() && fs::write(&temp, bytes).is_ok() && fs::rename(&temp, file).is_ok();
	if !stored {
		let _ = fs::remove_file(&temp);
	}
}
