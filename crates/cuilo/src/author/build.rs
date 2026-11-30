//! `pack build`: checks a pack folder, then writes a reproducible tarball, its SHA-256 and, with `--sign`, the
//! minisign signature cuilo reads beside a tarball.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, anyhow, bail, ensure};
use cuilo_core::model::Digest;
use cuilo_core::pack::SIGNATURE_FILE;
use cuilo_core::policy;
use cuilo_core::workspace::SigningConfig;
use cuilo_core::{Pack, brand};
use cuilo_packs::Trust;
use minisign::{PublicKey, SecretKey};
use serde_json::json;

use super::keys::{self, Ask, PASSWORD_VAR};
use super::programs::System;
use super::{Talk, absolute, publish, shown};
use crate::cli::BuildArgs;
use crate::ui::{Output, printable_line};
use crate::{Exit, FAILED};

/// The folder in the pack that `pack build` writes to by default.
pub(super) const DIST: &str = "dist";

/// The untrusted comment of a pack signature.
const UNTRUSTED_COMMENT: &str = "signature from cuilo pack build";

/// A checked pack and its tarball.
pub(super) struct Built {
	/// The pack.
	pub(super) pack: Pack,
	/// Its files, as the tarball holds them inside its top folder.
	pub(super) files: BTreeMap<String, Vec<u8>>,
	/// The tarball's file name, `<name>-<version>.tar.gz`.
	pub(super) file_name: String,
	/// The tarball.
	pub(super) tarball: Vec<u8>,
	/// The tarball's SHA-256, in lowercase hex.
	pub(super) sha256: String,
}

impl Built {
	/// What the `.sha256` file beside the tarball holds, in the format `sha256sum --check` reads.
	pub(super) fn sha256_file(&self) -> String {
		format!("{}  {}\n", self.sha256, self.file_name)
	}
}

/// Every problem that keeps a pack folder from being built.
#[derive(Debug, thiserror::Error)]
pub(super) struct Problems {
	/// The pack name.
	pub(super) pack: String,
	/// What is wrong, one problem each.
	pub(super) problems: Vec<String>,
}

impl fmt::Display for Problems {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "`{}` cannot be built:", self.pack)?;
		for problem in &self.problems {
			write!(f, "\n  - {problem}")?;
		}
		Ok(())
	}
}

/// Runs `pack build`.
pub(super) fn command(args: &BuildArgs, root: &Path, talk: Talk) -> anyhow::Result<()> {
	let dir = absolute(root, &args.path);
	let out = args
		.out
		.as_ref()
		.map_or_else(|| dir.join(DIST), |out| absolute(root, out));
	let built = match refuse_linked_output(root, &dir, &out).and_then(|()| check(&dir, &out)) {
		Ok(built) => built,
		Err(error) if talk.json => {
			let problems = error.downcast_ref::<Problems>().map(|problems| &problems.problems);
			Output::json(&json!({ "error": format!("{error:#}"), "problems": problems }));
			return Err(Exit(FAILED).into());
		}
		Err(error) => return Err(error),
	};
	let signature = match &args.sign {
		Some(key) => {
			let file = keys::secret_key_file(root, key)?;
			let mut prompt = |question: &str| rpassword::prompt_password(question);
			let ask: Ask<'_> = if talk.interactive { Some(&mut prompt) } else { None };
			let (secret, public) = keys::open(&file, std::env::var(PASSWORD_VAR).ok(), ask)?;
			Some((sign(&built, &secret, &public)?, public.to_base64()))
		}
		None => None,
	};
	let written = write(&built, &out, signature.as_ref().map(|(text, _)| text.as_str()))?;
	let source = publish::release_source(&System, &dir, &built);
	report(
		root,
		talk,
		&built,
		&written,
		signature.as_ref().map(|(_, key)| key.as_str()),
		source.as_deref(),
	);
	Ok(())
}

/// Checks the pack folder `dir` and builds its tarball, which leaves out the entries at the folder's root whose
/// names start with `.`, its `dist` folder, `pack.minisig`, and `out` when inside it.
pub(super) fn check(dir: &Path, out: &Path) -> anyhow::Result<Built> {
	ensure!(
		dir.join("pack.toml").is_file(),
		"`{}` has no `pack.toml`; pass the pack folder",
		dir.display()
	);
	let real = dir
		.canonicalize()
		.with_context(|| format!("could not open `{}`", dir.display()))?;
	let out = resolved(out);
	ensure!(out != real, "--out cannot be the pack folder itself");
	let output = out
		.strip_prefix(&real)
		.ok()
		.map(|relative| relative.to_string_lossy().replace('\\', "/"));
	let files = Pack::read_files(&real, &|path| {
		let top = !path.contains('/');
		(top && (path.starts_with('.') || path == SIGNATURE_FILE || path == DIST)) || output.as_deref() == Some(path)
	})
	.with_context(|| format!("cannot read the pack at `{}`", dir.display()))?;
	let pack = Pack::from_files(files.clone()).with_context(|| format!("`{}` is not a valid pack", dir.display()))?;
	let problems = problems(&pack, &files);
	if !problems.is_empty() {
		return Err(
			Problems {
				pack: pack.manifest().name.to_string(),
				problems,
			}
			.into(),
		);
	}
	let manifest = pack.manifest();
	let folder = format!("{}-{}", manifest.name, manifest.version);
	let tarball = cuilo_packs::write_archive(&folder, &files).context("could not write the tarball")?;
	Ok(Built {
		file_name: format!("{folder}.tar.gz"),
		sha256: Digest::of(&tarball).hex(),
		tarball,
		files,
		pack,
	})
}

/// What keeps `pack` from being built, beyond what loading it checks: its license, the `#:schema` lines of its
/// manifests, and every piece rendering in every variant with example inputs.
pub(super) fn problems(pack: &Pack, files: &BTreeMap<String, Vec<u8>>) -> Vec<String> {
	let mut problems = Vec::new();
	match pack.manifest().license.as_deref().map(str::trim) {
		None | Some("") => problems
			.push("`pack.toml` has no `license`; add an SPDX license expression, such as `license = \"MIT\"`".to_owned()),
		Some(license) => {
			if let Err(reason) = policy::check_expression(license) {
				problems.push(format!(
					"`pack.toml`: `license = \"{}\"` is not a valid SPDX license expression: {reason}",
					printable_line(license)
				));
			}
		}
	}
	for (path, bytes) in files {
		let schema = if path == "pack.toml" {
			"pack.schema.json"
		} else if path.starts_with("pieces/") && path.ends_with("/piece.toml") && path.matches('/').count() == 2 {
			"piece.schema.json"
		} else {
			continue;
		};
		problems.extend(schema_problem(path, bytes, schema));
	}
	if let Err(errors) = pack.render_examples() {
		problems.extend(errors.iter().map(ToString::to_string));
	}
	problems
}

/// What is wrong with the `#:schema` line of the manifest at `path`, if it names another file than `schema` on the
/// docs site.
fn schema_problem(path: &str, bytes: &[u8], schema: &str) -> Option<String> {
	let text = std::str::from_utf8(bytes).ok()?;
	let url = text
		.lines()
		.find_map(|line| line.trim().strip_prefix("#:schema"))?
		.trim();
	let prefix = format!("{}/schemas/", brand::DOCS_URL);
	let known = url
		.strip_prefix(&prefix)
		.and_then(|rest| rest.strip_suffix(&format!("/{schema}")))
		.is_some_and(|version| !version.is_empty() && !version.contains('/'));
	(!known).then(|| {
		format!(
			"`{path}`: its `#:schema` line names `{}`; use `#:schema {}`",
			printable_line(url),
			brand::schema_url(schema)
		)
	})
}

/// Whether `path` itself is a symbolic link.
pub(super) fn is_link(path: &Path) -> bool {
	fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

/// Refuses the output folder `out` of the pack folder `dir` when it, or a folder on the way to it inside the pack
/// folder, is a symbolic link, so a link committed to a pack's repository cannot send the build somewhere else. The
/// way is followed as the system follows it: links outside the pack folder, such as `/tmp` on macOS, are resolved,
/// and `..` leaves the folder a link led to.
fn refuse_linked_output(root: &Path, dir: &Path, out: &Path) -> anyhow::Result<()> {
	if is_link(out) {
		bail!(
			"the output folder `{}` is a symbolic link, and `cuilo pack build` writes only into a real folder; remove the link, or pass a real folder with --out",
			shown(root, out)
		);
	}
	let real = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
	let mut path = PathBuf::new();
	for component in out.components() {
		match component {
			Component::Normal(name) => path.push(name),
			Component::ParentDir => {
				path.pop();
				continue;
			}
			Component::CurDir => continue,
			Component::Prefix(_) | Component::RootDir => {
				path.push(component);
				continue;
			}
		}
		if !is_link(&path) {
			continue;
		}
		if let Ok(inside) = path.strip_prefix(&real).or_else(|_| path.strip_prefix(dir)) {
			bail!(
				"`{}` is a symbolic link on the way to the output folder `{}`, and `cuilo pack build` writes only into real folders; pass a real folder with --out",
				shown(root, &dir.join(inside)),
				shown(root, out)
			);
		}
		match path.canonicalize() {
			Ok(target) => path = target,
			Err(_) => break,
		}
	}
	Ok(())
}

/// `path` with symbolic links resolved in the part that exists.
fn resolved(path: &Path) -> PathBuf {
	let mut missing = Vec::new();
	let mut existing = path;
	while !existing.exists() {
		match (existing.parent(), existing.file_name()) {
			(Some(parent), Some(name)) => {
				missing.push(name.to_owned());
				existing = parent;
			}
			_ => break,
		}
	}
	let mut real = existing.canonicalize().unwrap_or_else(|_| existing.to_path_buf());
	for name in missing.iter().rev() {
		real.push(name);
	}
	real
		.components()
		.filter(|component| !matches!(component, Component::CurDir))
		.collect()
}

/// The signature of `built` by `secret`, checked with cuilo's own verifier: it signs the line `cuilo pack <name>
/// <version> <digest>`, which is also its trusted comment.
pub(super) fn sign(built: &Built, secret: &SecretKey, public: &PublicKey) -> anyhow::Result<String> {
	let message = built.pack.signed_message();
	let signature = minisign::sign(
		Some(public),
		secret,
		message.as_bytes(),
		Some(message.trim_end()),
		Some(UNTRUSTED_COMMENT),
	)
	.map_err(|error| anyhow!("could not sign: {error}"))?
	.into_string();
	verify(built, &signature, &public.to_base64())?;
	Ok(signature)
}

/// Checks `signature` on `built` as `pack add` checks a tarball signed by the trusted key `key`.
pub(super) fn verify(built: &Built, signature: &str, key: &str) -> anyhow::Result<()> {
	let mut files = built.files.clone();
	files.insert(SIGNATURE_FILE.to_owned(), signature.as_bytes().to_vec());
	let trust = Trust::new(&SigningConfig {
		require: true,
		keys: BTreeMap::from([("author".to_owned(), key.to_owned())]),
		revoked: Vec::new(),
		attestations: false,
	})?;
	let pack = trust.verify(Pack::from_files(files)?)?;
	ensure!(
		pack.signer() == Some(key),
		"the signature does not verify with its own key"
	);
	Ok(())
}

/// The files `pack build` wrote.
struct Written {
	tarball: PathBuf,
	sha256: PathBuf,
	signature: Option<PathBuf>,
	/// A signature from an earlier build that was removed, since it no longer matched.
	removed: Option<PathBuf>,
}

/// Writes the tarball, its `.sha256` and `signature` as its `.minisig` into `out`; without a signature, removes the
/// `.minisig` an earlier build left.
fn write(built: &Built, out: &Path, signature: Option<&str>) -> anyhow::Result<Written> {
	fs::create_dir_all(out).with_context(|| format!("could not create `{}`", out.display()))?;
	let tarball = out.join(&built.file_name);
	let sha256 = out.join(format!("{}.sha256", built.file_name));
	let minisig = out.join(format!("{}.minisig", built.file_name));
	replace(&tarball, &built.tarball)?;
	replace(&sha256, built.sha256_file().as_bytes())?;
	let (signature, removed) = match signature {
		Some(text) => {
			replace(&minisig, text.as_bytes())?;
			(Some(minisig), None)
		}
		None if minisig.exists() => {
			fs::remove_file(&minisig).with_context(|| format!("could not remove `{}`", minisig.display()))?;
			(None, Some(minisig))
		}
		None => (None, None),
	};
	Ok(Written {
		tarball,
		sha256,
		signature,
		removed,
	})
}

/// Writes `bytes` to `file` through a temporary file, so readers never see half of it. The temporary file gets a
/// random name and must not exist yet, so nothing planted there, such as a link, is written through.
pub(super) fn replace(file: &Path, bytes: &[u8]) -> anyhow::Result<()> {
	use std::io::Write as _;

	let failed = || format!("could not write `{}`", file.display());
	let name = file.file_name().unwrap_or_default().to_string_lossy();
	let mut attempts = 0;
	let (temp, mut handle) = loop {
		let temp = file.with_file_name(format!(".{name}.{:016x}.tmp", random()));
		match fs::OpenOptions::new().write(true).create_new(true).open(&temp) {
			Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempts < 8 => attempts += 1,
			opened => break (temp, opened.with_context(failed)?),
		}
	};
	let written = handle.write_all(bytes);
	drop(handle);
	written
		.and_then(|()| fs::rename(&temp, file))
		.inspect_err(|_| {
			let _ = fs::remove_file(&temp);
		})
		.with_context(failed)
}

/// A random number, from the keys std seeds each `HashMap` with.
fn random() -> u64 {
	use std::hash::{BuildHasher as _, Hasher as _, RandomState};

	RandomState::new().build_hasher().finish()
}

/// Prints what was built, the key it was signed with, and the lines users need.
fn report(root: &Path, talk: Talk, built: &Built, written: &Written, key: Option<&str>, source: Option<&str>) {
	let manifest = built.pack.manifest();
	let key_id = key.and_then(cuilo_packs::signer_id);
	if talk.json {
		Output::json(&json!({
			"name": manifest.name,
			"version": manifest.version.to_string(),
			"tarball": written.tarball,
			"sha256": built.sha256,
			"digest": built.pack.digest(),
			"signature": written.signature,
			"key_id": key_id,
			"public_key": key,
			"source": source,
		}));
		return;
	}
	println!("Built {} {}", manifest.name, manifest.version);
	println!("  tarball    {}", shown(root, &written.tarball));
	println!("  sha256     {}  ({})", built.sha256, shown(root, &written.sha256));
	println!("  digest     {}  (what cuilo.lock pins)", built.pack.digest());
	match (&written.signature, key, &key_id) {
		(Some(file), Some(key), Some(id)) => {
			println!("  signature  {}  (key {id})", shown(root, file));
			println!("\nPublic key: {key}");
			println!(
				"Users trust it by adding it to their user config:\n  [signing.keys]\n  {} = \"{key}\"",
				manifest.name
			);
		}
		_ => println!("  signature  none; sign with --sign <key>"),
	}
	if let Some(removed) = &written.removed {
		println!("Removed {}, which an earlier build signed.", shown(root, removed));
	}
	match source {
		Some(source) => println!(
			"\nOnce `cuilo pack publish` releases it, users load it with the source:\n  {}",
			printable_line(source)
		),
		None => println!(
			"\nOnce it is published, users load it with the tarball's HTTPS URL as the source, e.g. `cuilo pack add <URL>`."
		),
	}
	let tarball = written
		.tarball
		.canonicalize()
		.unwrap_or_else(|_| written.tarball.clone());
	println!(
		"Try it in a project first with:\n  cuilo pack add {}",
		printable_line(&tarball.display().to_string())
	);
}

#[cfg(test)]
mod tests {
	use super::*;

	const PACK: &str = "#:schema https://cuilo.dev/schemas/v2.0.0/pack.schema.json\nschema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\n\n[permissions]\nwrite = [\"src/**\"]\n";
	const PIECE: &str = "schema_version = 1\nname = \"card\"\ntarget = \"src\"\n\n[inputs.name]\ntype = \"string\"\nexample = \"ExampleCard\"\n";

	/// A pack folder with `files` besides `pack.toml` and the `card` piece.
	fn folder(pack: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
		let dir = tempfile::tempdir().unwrap();
		let all = [
			("pack.toml", pack),
			("pieces/card/piece.toml", PIECE),
			("pieces/card/files/example-card.ts", "export const exampleCard = 1;\n"),
		];
		for (path, text) in all.iter().chain(files) {
			let file = dir.path().join(path);
			fs::create_dir_all(file.parent().unwrap()).unwrap();
			fs::write(file, text).unwrap();
		}
		dir
	}

	fn problems_of(dir: &Path) -> Vec<String> {
		match check(dir, &dir.join(DIST)) {
			Ok(_) => Vec::new(),
			Err(error) => error.downcast::<Problems>().unwrap().problems,
		}
	}

	#[test]
	fn check_should_leave_out_root_dotfiles_the_output_and_a_signature() {
		let dir = folder(
			PACK,
			&[
				(".gitignore", "/dist/\n"),
				(".github/workflows/build.yml", "on: push\n"),
				("pack.minisig", "old"),
				("dist/acme-ui-0.9.0.tar.gz", "old"),
				("build/acme-ui-1.0.0.tar.gz", "old"),
				("README.md", "# acme-ui\n"),
				("pieces/card/files/.env.example", "KEY=1\n"),
			],
		);

		let built = check(dir.path(), &dir.path().join("build")).unwrap();

		assert_eq!(
			built.files.keys().collect::<Vec<_>>(),
			[
				"README.md",
				"pack.toml",
				"pieces/card/files/.env.example",
				"pieces/card/files/example-card.ts",
				"pieces/card/piece.toml"
			]
		);
		assert_eq!(built.file_name, "acme-ui-1.0.0.tar.gz");
		assert_eq!(built.sha256, Digest::of(&built.tarball).hex());
		assert_eq!(built.sha256_file(), format!("{}  acme-ui-1.0.0.tar.gz\n", built.sha256));
	}

	#[test]
	fn check_should_give_the_same_tarball_twice() {
		let dir = folder(PACK, &[]);

		let first = check(dir.path(), &dir.path().join(DIST)).unwrap();
		fs::write(dir.path().join("dist.txt"), "").unwrap();
		fs::remove_file(dir.path().join("dist.txt")).unwrap();
		let second = check(dir.path(), &dir.path().join(DIST)).unwrap();

		assert_eq!(first.tarball, second.tarball);
	}

	#[test]
	fn check_should_list_every_problem() {
		let pack = PACK
			.replace("license = \"MIT\"\n", "")
			.replace("v2.0.0/pack.schema.json", "v2.0.0/piece.schema.json")
			.replace("src/**", "lib/**");
		let dir = folder(&pack, &[]);

		assert_eq!(
			problems_of(dir.path()),
			[
				"`pack.toml` has no `license`; add an SPDX license expression, such as `license = \"MIT\"`".to_owned(),
				format!(
					"`pack.toml`: its `#:schema` line names `https://cuilo.dev/schemas/v2.0.0/piece.schema.json`; use `#:schema {}`",
					brand::schema_url("pack.schema.json")
				),
				"piece `card` fails with example inputs: it writes `src/example-card.ts`, which `permissions.write` in `pack.toml` does not allow".to_owned(),
			]
		);
	}

	#[test]
	fn check_should_refuse_a_license_that_is_not_an_expression() {
		let dir = folder(&PACK.replace("\"MIT\"", "\"the MIT license\""), &[]);

		assert_eq!(
			problems_of(dir.path()),
			[
				"`pack.toml`: `license = \"the MIT license\"` is not a valid SPDX license expression: `the` is not a license identifier, as the SPDX license list writes them"
			]
		);
	}

	#[test]
	fn check_should_refuse_identifiers_spdx_does_not_list_as_written() {
		let problems = |license: &str| problems_of(folder(&PACK.replace("\"MIT\"", license), &[]).path());

		assert_eq!(
			problems("\"MIT OR GPL-2.0\""),
			[
				"`pack.toml`: `license = \"MIT OR GPL-2.0\"` is not a valid SPDX license expression: `GPL-2.0` is deprecated in the SPDX license list; did you mean `MIT OR GPL-2.0-only`?"
			]
		);
		assert_eq!(
			problems("\"Apache-2.0 WITH Made-Up-exception\""),
			[
				"`pack.toml`: `license = \"Apache-2.0 WITH Made-Up-exception\"` is not a valid SPDX license expression: `Made-Up-exception` is not a license identifier, as the SPDX license list writes them"
			]
		);
		assert_eq!(
			problems("\"apache-2.0\""),
			[
				"`pack.toml`: `license = \"apache-2.0\"` is not a valid SPDX license expression: `apache-2.0` is not a license identifier, as the SPDX license list writes them"
			]
		);
		assert_eq!(
			problems("\"(MIT OR Apache-2.0) AND LicenseRef-Acme\""),
			Vec::<String>::new()
		);
	}

	#[test]
	fn check_should_refuse_invalid_requires_with_the_parser_s_message() {
		let dir = folder(&format!("{PACK}\n[requires]\n\"acme/base\" = \"^1\"\n"), &[]);

		let error = check(dir.path(), &dir.path().join(DIST)).err().unwrap();

		assert!(
			format!("{error:#}").contains("is not a valid pack: `pack.toml`: "),
			"{error:#}"
		);
		assert!(format!("{error:#}").contains("acme/base"), "{error:#}");
	}

	#[cfg(unix)]
	#[test]
	fn write_should_never_write_through_a_link_planted_in_the_output() {
		let dir = folder(PACK, &[]);
		let outside = tempfile::tempdir().unwrap();
		let target = outside.path().join("target");
		fs::write(&target, "mine\n").unwrap();
		let out = dir.path().join(DIST);
		fs::create_dir_all(&out).unwrap();
		for name in ["acme-ui-1.0.0.tar.gz", "acme-ui-1.0.0.tar.gz.sha256"] {
			let temp = format!(".{name}.{}.tmp", std::process::id());
			std::os::unix::fs::symlink(&target, out.join(temp)).unwrap();
		}
		std::os::unix::fs::symlink(&target, out.join("acme-ui-1.0.0.tar.gz.sha256")).unwrap();
		let built = check(dir.path(), &out).unwrap();

		let written = write(&built, &out, None).unwrap();

		assert_eq!(fs::read_to_string(&target).unwrap(), "mine\n");
		for file in [&written.tarball, &written.sha256] {
			assert!(fs::symlink_metadata(file).unwrap().is_file(), "{}", file.display());
		}
		assert_eq!(fs::read(&written.tarball).unwrap(), built.tarball);
		assert_eq!(fs::read_to_string(&written.sha256).unwrap(), built.sha256_file());
	}

	#[cfg(unix)]
	#[test]
	fn refuse_linked_output_should_refuse_a_linked_output_or_a_link_on_the_way_inside_the_pack() {
		use std::os::unix::fs::symlink;

		let dir = folder(PACK, &[]);
		let pack = dir.path();
		let outside = tempfile::tempdir().unwrap();
		fs::create_dir_all(outside.path().join("real")).unwrap();
		symlink(outside.path().join("real"), outside.path().join("link")).unwrap();
		let refused = |out: &Path| {
			refuse_linked_output(pack, pack, out)
				.err()
				.map(|error| error.to_string())
		};

		assert_eq!(refused(&pack.join(DIST)), None);
		assert_eq!(refused(&pack.join("../elsewhere")), None);
		assert_eq!(refused(&outside.path().join("link/dist")), None);
		symlink(outside.path().join("real"), pack.join(DIST)).unwrap();
		assert_eq!(
			refused(&pack.join(DIST)).as_deref(),
			Some(
				"the output folder `dist` is a symbolic link, and `cuilo pack build` writes only into a real folder; remove the link, or pass a real folder with --out"
			)
		);
		assert_eq!(
			refused(&pack.join("dist/sub")).as_deref(),
			Some(
				"`dist` is a symbolic link on the way to the output folder `dist/sub`, and `cuilo pack build` writes only into real folders; pass a real folder with --out"
			)
		);
		assert!(refused(&pack.canonicalize().unwrap().join("dist/sub")).is_some());
		assert!(refused(&pack.join("pieces/../dist/sub")).is_some());
		assert!(refused(&outside.path().join("link")).is_some());
	}

	#[cfg(unix)]
	#[test]
	fn refuse_linked_output_should_find_a_link_in_the_pack_however_the_path_reaches_it() {
		use std::os::unix::fs::symlink;

		let dir = folder(PACK, &[]);
		let pack = dir.path();
		let name = pack.file_name().unwrap();
		let outside = tempfile::tempdir().unwrap();
		fs::create_dir_all(outside.path().join("real")).unwrap();
		symlink(outside.path().join("real"), pack.join("evil")).unwrap();
		symlink(pack, outside.path().join("shortcut")).unwrap();
		symlink(outside.path().join("real"), outside.path().join("link")).unwrap();
		let refused = |out: &Path| {
			refuse_linked_output(pack, pack, out)
				.err()
				.map(|error| error.to_string())
		};

		assert_eq!(
			refused(&pack.join("..").join(name).join("evil/dist")).as_deref(),
			Some(
				format!(
					"`evil` is a symbolic link on the way to the output folder `../{}/evil/dist`, and `cuilo pack build` writes only into real folders; pass a real folder with --out",
					name.to_string_lossy()
				)
				.as_str()
			)
		);
		assert!(refused(&outside.path().join("shortcut/evil/dist")).is_some());
		assert!(refused(&pack.join("evil/../evil/dist")).is_some());
		assert_eq!(refused(&outside.path().join("shortcut/../real/dist")), None);
		assert_eq!(refused(&outside.path().join("link/dist")), None);
		assert_eq!(refused(&pack.join("../elsewhere/dist")), None);
	}

	#[test]
	fn sign_should_make_a_signature_cuilo_verifies_and_that_names_the_pack() {
		let dir = folder(PACK, &[]);
		let keys = tempfile::tempdir().unwrap();
		let created = keys::create(&keys.path().join("keys"), "pack", Some("pw".to_owned()), None).unwrap();
		let (secret, public) = keys::open(&created.secret, Some("pw".to_owned()), None).unwrap();
		let built = check(dir.path(), &dir.path().join(DIST)).unwrap();

		let signature = sign(&built, &secret, &public).unwrap();
		let boxed = minisign::SignatureBox::from_string(&signature).unwrap();
		let other = keys::create(&keys.path().join("other"), "pack", Some("pw".to_owned()), None).unwrap();

		assert_eq!(boxed.trusted_comment().unwrap(), built.pack.signed_message().trim_end());
		assert!(verify(&built, &signature, &public.to_base64()).is_ok());
		assert!(verify(&built, &signature, &other.public.to_base64()).is_err());
	}
}
