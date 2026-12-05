//! `pack sign`: signs a pack folder in place as `pack.sig`, for a pack that users load from a git tag rather than from
//! a release tarball.

use std::fs;
use std::path::Path;

use cuilo_core::pack::SIGNATURE_FILE;
use serde_json::json;

use super::build::{self, DIST, Problems};
use super::keys::{self, Ask, PASSWORD_VAR};
use super::{Talk, absolute, shown};
use crate::cli::SignArgs;
use crate::ui::Output;
use crate::{Exit, FAILED};

/// Runs `pack sign`.
pub(super) fn command(args: &SignArgs, root: &Path, talk: Talk) -> anyhow::Result<()> {
	let dir = absolute(root, &args.path);
	let built = match build::check(&dir, &dir.join(DIST)) {
		Ok(built) => built,
		Err(error) if talk.json => {
			let problems = error.downcast_ref::<Problems>().map(|problems| &problems.problems);
			Output::json(&json!({ "error": format!("{error:#}"), "problems": problems }));
			return Err(Exit(FAILED).into());
		}
		Err(error) => return Err(error),
	};
	let file = keys::secret_key_file(root, &args.key)?;
	let mut prompt = |question: &str| rpassword::prompt_password(question);
	let ask: Ask<'_> = if talk.interactive { Some(&mut prompt) } else { None };
	let key = keys::open(&file, std::env::var(PASSWORD_VAR).ok(), ask)?;
	let signature = build::sign(&built, &key)?;
	let target = dir.join(SIGNATURE_FILE);
	build::replace(&target, signature.as_bytes())?;
	let id = key.public().id();
	let manifest = built.pack.manifest();
	let unsigned_by_path = left_out(&dir);
	if talk.json {
		Output::json(&json!({
			"name": manifest.name,
			"version": manifest.version.to_string(),
			"digest": built.pack.digest(),
			"signature": target,
			"key_id": id,
			"left_out": unsigned_by_path,
		}));
		return Ok(());
	}
	println!("Signed {} {} with the key {id}", manifest.name, manifest.version);
	println!("  signature  {}", shown(root, &target));
	println!("  digest     {}  (what cuilo.lock pins)", built.pack.digest());
	println!("\nCommit `{SIGNATURE_FILE}` and tag that commit; a `gh:` or `git:` source of the tag loads it signed.");
	if !unsigned_by_path.is_empty() {
		println!(
			"Loaded by its path, this folder also holds {}, which a tag leaves out, so the signature won't match it there.",
			unsigned_by_path.join(", ")
		);
	}
	Ok(())
}

/// The entries at the root of `dir` that a tag's source and the tarball leave out but the folder loaded by its path
/// keeps: names that start with `.`, except `.git` and `.DS_Store`, and `dist`.
fn left_out(dir: &Path) -> Vec<String> {
	let mut names: Vec<String> = fs::read_dir(dir)
		.into_iter()
		.flatten()
		.flatten()
		.map(|entry| entry.file_name().to_string_lossy().into_owned())
		.filter(|name| (name.starts_with('.') && name != ".git" && name != ".DS_Store") || name == DIST)
		.collect();
	names.sort();
	names
}
