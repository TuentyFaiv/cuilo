//! Reads `.tar.gz` and `.tar` archives in memory, keeping only regular files, and writes reproducible ones.

use std::collections::BTreeMap;
use std::io::{self, Read};

use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use tar::{Archive, EntryType, Header};

use crate::transport::MAX_DOWNLOAD;

const MAX_ENTRIES: usize = 20_000;
/// The gzip header's code for an unknown operating system, so the archive is the same on every platform.
const ANY_SYSTEM: u8 = 255;

/// Why an archive could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
	/// Not a valid gzip-compressed tar archive.
	#[error("invalid archive: {0}")]
	Invalid(String),
	/// Too many entries or too much content.
	#[error("archive exceeds a limit: {0}")]
	Limit(String),
}

/// Every regular file in `bytes` by `/`-separated path, without the single top folder when `strip_root`;
/// links and special files are skipped, never followed.
pub fn unpack(bytes: &[u8], strip_root: bool) -> Result<BTreeMap<String, Vec<u8>>, ArchiveError> {
	read(Archive::new(GzDecoder::new(bytes)), strip_root)
}

/// Like [`unpack`], for an uncompressed tar such as `git archive` writes.
pub fn unpack_tar(bytes: &[u8], strip_root: bool) -> Result<BTreeMap<String, Vec<u8>>, ArchiveError> {
	read(Archive::new(bytes), strip_root)
}

fn read<R: Read>(mut archive: Archive<R>, strip_root: bool) -> Result<BTreeMap<String, Vec<u8>>, ArchiveError> {
	let invalid = |error: std::io::Error| ArchiveError::Invalid(error.to_string());
	let mut files = BTreeMap::new();
	let mut total: u64 = 0;
	for (count, entry) in archive.entries().map_err(invalid)?.enumerate() {
		if count >= MAX_ENTRIES {
			return Err(ArchiveError::Limit(format!("more than {MAX_ENTRIES} entries")));
		}
		let mut entry = entry.map_err(invalid)?;
		if entry.header().entry_type() != EntryType::Regular {
			continue;
		}
		let path = entry.path().map_err(invalid)?.to_string_lossy().replace('\\', "/");
		let path = if strip_root {
			match path.split_once('/') {
				Some((_, rest)) => rest.to_owned(),
				None => continue,
			}
		} else {
			path
		};
		total += entry.size();
		if total > MAX_DOWNLOAD {
			return Err(ArchiveError::Limit(format!("more than {MAX_DOWNLOAD} bytes unpacked")));
		}
		let mut contents = Vec::new();
		entry.read_to_end(&mut contents).map_err(invalid)?;
		files.insert(path, contents);
	}
	Ok(files)
}

/// A `.tar.gz` of `files` inside the folder `root`, the same bytes for the same files on every machine: entries
/// sorted by path, each a regular file with mode `0644`, owner and group `0` without names, and modification time
/// `0`, in a gzip stream without a timestamp or file name.
pub fn write(root: &str, files: &BTreeMap<String, Vec<u8>>) -> io::Result<Vec<u8>> {
	let gzip = GzBuilder::new()
		.mtime(0)
		.operating_system(ANY_SYSTEM)
		.write(Vec::new(), Compression::best());
	let mut builder = tar::Builder::new(gzip);
	for (path, bytes) in files {
		let mut header = Header::new_gnu();
		header.set_entry_type(EntryType::Regular);
		header.set_size(bytes.len() as u64);
		header.set_mode(0o644);
		header.set_uid(0);
		header.set_gid(0);
		header.set_mtime(0);
		builder.append_data(&mut header, format!("{root}/{path}"), bytes.as_slice())?;
	}
	builder.into_inner()?.finish()
}

/// The files under `dir/`, with that prefix removed.
#[must_use]
pub fn subtree(files: BTreeMap<String, Vec<u8>>, dir: &str) -> BTreeMap<String, Vec<u8>> {
	let prefix = format!("{}/", dir.trim_end_matches('/'));
	files
		.into_iter()
		.filter_map(|(path, bytes)| path.strip_prefix(&prefix).map(|rest| (rest.to_owned(), bytes)))
		.collect()
}

#[cfg(test)]
pub(crate) mod tests {
	use flate2::Compression;
	use flate2::write::GzEncoder;

	use super::*;

	/// A `.tar.gz` with `files`, plus a symlink that must be ignored.
	pub(crate) fn tarball(files: &[(&str, &str)]) -> Vec<u8> {
		let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
		for (path, text) in files {
			let mut header = tar::Header::new_gnu();
			header.set_size(text.len() as u64);
			header.set_mode(0o644);
			header.set_cksum();
			builder.append_data(&mut header, path, text.as_bytes()).unwrap();
		}
		let mut link = tar::Header::new_gnu();
		link.set_entry_type(EntryType::Symlink);
		link.set_size(0);
		link.set_cksum();
		builder.append_link(&mut link, "root/evil", "/etc/passwd").unwrap();
		builder.into_inner().unwrap().finish().unwrap()
	}

	#[test]
	fn unpack_should_strip_the_root_and_skip_links() {
		let files = unpack(&tarball(&[("root/pack.toml", "x"), ("root/a/b.txt", "y")]), true).unwrap();

		assert_eq!(files.keys().collect::<Vec<_>>(), ["a/b.txt", "pack.toml"]);
	}

	#[test]
	fn subtree_should_keep_one_folder() {
		let files = unpack(
			&tarball(&[("root/packs/ui/pack.toml", "x"), ("root/other.txt", "y")]),
			true,
		)
		.unwrap();

		assert_eq!(subtree(files, "packs/ui").keys().collect::<Vec<_>>(), ["pack.toml"]);
	}

	#[test]
	fn unpack_should_reject_garbage() {
		assert!(matches!(unpack(b"not an archive", true), Err(ArchiveError::Invalid(_))));
	}

	fn files(entries: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
		entries
			.iter()
			.map(|(path, text)| ((*path).to_owned(), text.as_bytes().to_vec()))
			.collect()
	}

	#[test]
	fn write_should_give_the_same_bytes_for_the_same_files() {
		let long = format!("pieces/{}/piece.toml", "deep/".repeat(30));
		let first = write("acme-1.0.0", &files(&[("pack.toml", "x"), (&long, "y")])).unwrap();
		let second = write("acme-1.0.0", &files(&[(&long, "y"), ("pack.toml", "x")])).unwrap();

		assert_eq!(first, second);
		assert_eq!(
			&first[4..10],
			&[0, 0, 0, 0, 2, ANY_SYSTEM],
			"gzip mtime, flags and system"
		);
		assert_ne!(
			first,
			write("acme-1.0.1", &files(&[("pack.toml", "x"), (&long, "y")])).unwrap()
		);
	}

	#[test]
	fn write_should_store_sorted_regular_files_with_normalized_headers() {
		let bytes = write("acme-1.0.0", &files(&[("b.txt", "b"), ("a/c.txt", "c")])).unwrap();
		let mut archive = Archive::new(GzDecoder::new(bytes.as_slice()));
		let mut seen = Vec::new();
		for entry in archive.entries().unwrap() {
			let entry = entry.unwrap();
			let header = entry.header();
			assert_eq!(header.entry_type(), EntryType::Regular);
			assert_eq!(header.mode().unwrap(), 0o644);
			assert_eq!(
				(header.uid().unwrap(), header.gid().unwrap(), header.mtime().unwrap()),
				(0, 0, 0)
			);
			assert_eq!(header.username().unwrap(), Some(""));
			seen.push(entry.path().unwrap().to_string_lossy().into_owned());
		}

		assert_eq!(seen, ["acme-1.0.0/a/c.txt", "acme-1.0.0/b.txt"]);
		assert_eq!(
			unpack(&bytes, true).unwrap(),
			files(&[("a/c.txt", "c"), ("b.txt", "b")])
		);
	}
}
