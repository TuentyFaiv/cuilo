//! The revocation list's release tasks, which read the list with cuilo's own parser, so the workflows that sign it
//! refuse exactly what cuilo refuses.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use cuilo_packs::revocations::{Day, List};

/// The list in `path`, read as cuilo reads it.
fn read(path: &Path) -> Result<List, String> {
	let text = fs::read_to_string(path).map_err(|error| format!("could not read {}: {error}", path.display()))?;
	List::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
}

/// The published list in `path`; none when the file is missing or empty, as before the first upload.
fn published(path: &Path) -> Result<Option<List>, String> {
	match fs::read_to_string(path) {
		Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
		Err(error) => Err(format!("could not read {}: {error}", path.display())),
		Ok(text) if text.trim().is_empty() => Ok(None),
		Ok(text) => List::parse(&text)
			.map(Some)
			.map_err(|error| format!("the published list {}: {error}", path.display())),
	}
}

/// The comment that signs the list in `path` on `day`, refused when it goes back from the list published in
/// `published`, if any.
pub(crate) fn comment(path: &Path, published_at: Option<&Path>, day: Day) -> Result<String, String> {
	let list = read(path)?;
	if let Some(published_at) = published_at
		&& let Some(published) = published(published_at)?
		&& let Some(rollback) = list.goes_back_from(&published)
	{
		return Err(format!(
			"{} would take back a revocation of the published list: {rollback}; raise the serial and keep every key",
			path.display()
		));
	}
	Ok(list.signed_comment(day))
}

/// Whichever of the lists in `ours` and `published_at` the other does not go back from, `ours` when they agree;
/// refused when each would take back a revocation of the other.
pub(crate) fn newest<'a>(ours: &'a Path, published_at: &'a Path) -> Result<&'a Path, String> {
	let list = read(ours)?;
	let Some(published) = published(published_at)? else {
		return Ok(ours);
	};
	match (list.goes_back_from(&published), published.goes_back_from(&list)) {
		(None, _) => Ok(ours),
		(Some(_), None) => Ok(published_at),
		(Some(_), Some(rollback)) => Err(format!(
			"neither {} nor the published list {} keeps what the other revokes: {rollback}; merge the two into a list with a higher serial",
			ours.display(),
			published_at.display()
		)),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const ONE: &str = "1c507a396c8260a0d1e2f3a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8";
	const TWO: &str = "4f16435ded533568bcd1c9a8e0f7d2b6a3c5e4f1029384756afbecd1203948a7";

	/// A folder with `name` holding `text` for each of `files`.
	fn lists(files: &[(&str, &str)]) -> tempfile::TempDir {
		let dir = tempfile::tempdir().unwrap();
		for (name, text) in files {
			fs::write(dir.path().join(name), text).unwrap();
		}
		dir
	}

	#[test]
	fn comment_should_name_the_serial_and_the_day_for_a_list_cuilo_reads() {
		let dir = lists(&[("list.txt", &format!("# keys\nserial 3 # third\n{ONE} # leaked\n"))]);
		let day = Day::parse("2026-11-28").unwrap();

		assert_eq!(
			comment(&dir.path().join("list.txt"), None, day).unwrap(),
			"cuilo revoked-keys 3 2026-11-28"
		);
	}

	#[test]
	fn comment_should_refuse_what_cuilo_refuses_to_read() {
		let dir = lists(&[
			("zeros.txt", "serial 007\n"),
			("tab.txt", "serial\t7\n"),
			("key.txt", "serial 7\nnot-a-key\n"),
		]);
		let day = Day::parse("2026-11-28").unwrap();

		for name in ["zeros.txt", "tab.txt", "key.txt"] {
			let error = comment(&dir.path().join(name), None, day).unwrap_err();
			assert!(error.contains(name), "{error}");
		}
		let zeros = comment(&dir.path().join("zeros.txt"), None, day).unwrap_err();
		assert!(
			zeros.ends_with("a whole number above 0 without leading zeros, before any key"),
			"{zeros}"
		);
	}

	#[test]
	fn comment_should_refuse_a_list_that_goes_back_from_the_published_one() {
		let dir = lists(&[
			("published.txt", &format!("serial 3\n{ONE}\n")),
			("lower.txt", &format!("serial 2\n{ONE}\n")),
			("dropped.txt", &format!("serial 4\n{TWO}\n")),
			("other.txt", &format!("serial 3\n{ONE}\n{TWO}\n")),
			("same.txt", &format!("# signed again\nserial 3\n{ONE}\n")),
			("empty.txt", ""),
		]);
		let path = |name: &str| dir.path().join(name);
		let published = path("published.txt");
		let day = Day::parse("2026-11-28").unwrap();

		for (name, reason) in [
			("lower.txt", "serial 2 is lower than serial 3"),
			(
				"dropped.txt",
				"serial 4 leaves out 1c507a396c8260a0d1e2f3a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8 that serial 3 revokes",
			),
			("other.txt", "it revokes other keys under the same serial 3"),
		] {
			let error = comment(&path(name), Some(&published), day).unwrap_err();
			assert!(error.contains(reason), "{error}");
		}
		assert_eq!(
			comment(&path("same.txt"), Some(&published), day).unwrap(),
			"cuilo revoked-keys 3 2026-11-28"
		);
		for nothing in [path("empty.txt"), path("missing.txt")] {
			assert!(comment(&path("lower.txt"), Some(&nothing), day).is_ok());
		}
	}

	#[test]
	fn newest_should_pick_the_list_the_other_does_not_go_back_from() {
		let dir = lists(&[
			("ours.txt", &format!("serial 3\n{ONE}\n")),
			("newer.txt", &format!("serial 4\n{ONE}\n{TWO}\n")),
			("older.txt", "serial 2\n"),
			("conflict.txt", &format!("serial 4\n{TWO}\n")),
		]);
		let path = |name: &str| dir.path().join(name);
		let ours = path("ours.txt");

		assert_eq!(newest(&ours, &path("newer.txt")).unwrap(), path("newer.txt"));
		assert_eq!(newest(&ours, &path("older.txt")).unwrap(), ours);
		assert_eq!(newest(&ours, &ours).unwrap(), ours);
		assert_eq!(newest(&ours, &path("missing.txt")).unwrap(), ours);
		assert!(newest(&ours, &path("conflict.txt")).unwrap_err().contains(
			"serial 4 leaves out 1c507a396c8260a0d1e2f3a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8 that serial 3 revokes"
		));
	}
}
