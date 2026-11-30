//! `pack ci`: the GitHub Actions workflow that builds, signs, attests and publishes a pack when its version tag is
//! pushed, with cuilo pinned to this version and to the SHA-256 of the install script it is released with.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail, ensure};
use cuilo_core::brand;
use cuilo_core::model::{Digest, Name, PackManifest};
use serde_json::json;

use super::programs::{Programs, System, git};
use super::{Talk, absolute, build, publish, shown};
use crate::cli::CiArgs;
use crate::ui::{Output, confirm, printable, printable_line};
use crate::{Exit, USAGE};

/// `install/install.sh` as this version of cuilo is built from it, which its release serves unchanged at
/// `<download host>/v<version>/install.sh`.
const INSTALL_SH: &[u8] = include_bytes!(env!("CUILO_INSTALL_SH"));

/// The workflow, with the `@name@` placeholders [`fill`] replaces.
const TEMPLATE: &str = include_str!("release.yml");

/// The workflow file of a pack at the top of its repository.
pub(super) const WORKFLOW_FILE: &str = ".github/workflows/release.yml";

/// The secrets the workflow signs with.
const SECRETS: &str = "CUILO_PACK_KEY and CUILO_KEY_PASSWORD";

/// Runs `pack ci`.
pub(super) fn command(args: &CiArgs, root: &Path, talk: Talk) -> anyhow::Result<()> {
	add(args, root, talk, &System, &mut confirm)
}

/// Writes the workflow for the pack `args` names, after showing it, finding its repository with `programs` and asking
/// with `confirm`.
fn add(
	args: &CiArgs,
	root: &Path,
	talk: Talk,
	programs: &dyn Programs,
	confirm: &mut dyn FnMut(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
	let dir = absolute(root, &args.path);
	let manifest = manifest(&dir)?;
	let placement = Placement::of(programs, &dir);
	let text = render(&manifest.name, &placement.folder)?;
	let file = placement.file(&manifest.name);
	refuse_linked_folders(root, &placement.top, &file)?;
	let path = shown(root, &file);
	let exists = fs::symlink_metadata(&file).is_ok();
	let tag = format!(
		"{}v{}",
		publish::tag_prefix(&placement.folder, &manifest.name),
		manifest.version
	);
	if exists && fs::read_to_string(&file).is_ok_and(|current| current == text) {
		if talk.json {
			Output::json(&json!({ "file": file, "written": false, "unchanged": true }));
		} else {
			println!(
				"{path} is already the release workflow of cuilo {}.",
				env!("CARGO_PKG_VERSION")
			);
		}
		return Ok(());
	}
	if !talk.json {
		println!(
			"cuilo pack ci will {} {path}:\n",
			if exists { "replace" } else { "create" }
		);
		for line in text.lines() {
			println!("    {}", printable(line));
		}
		println!(
			"\nOn each tag like `{tag}`, it builds {} with the secrets {SECRETS}, attests the tarball and publishes it with `cuilo pack publish`.",
			manifest.name
		);
		if !placement.repository {
			println!("The pack folder is in no git repository yet; GitHub runs the workflow once it is the top of one.");
		}
	}
	let refuse = |error: &str, line: &str| -> anyhow::Error {
		if talk.json {
			Output::json(&json!({ "error": error, "file": file, "workflow": text }));
		} else {
			eprintln!("{}", printable_line(line));
		}
		Exit(USAGE).into()
	};
	if exists && !args.force {
		let error = format!("`{path}` exists; pass --force to replace it with this workflow");
		return Err(refuse(&error, &format!("error: {error}")));
	}
	let question = format!("{} {path}?", if exists { "Replace" } else { "Write" });
	if !(args.yes || (talk.interactive && confirm(&question)?)) {
		if talk.interactive {
			println!("Nothing was written.");
			return Ok(());
		}
		return Err(refuse(
			"pass --yes to write it",
			"Nothing was written; pass --yes to write it without asking.",
		));
	}
	if let Some(parent) = file.parent() {
		fs::create_dir_all(parent).with_context(|| format!("could not create `{}`", parent.display()))?;
	}
	build::replace(&file, text.as_bytes())?;
	if talk.json {
		Output::json(&json!({ "file": file, "written": true, "replaced": exists, "tag": tag }));
	} else {
		println!(
			"{} {path}.\n\n{}",
			if exists { "Replaced" } else { "Wrote" },
			next_steps(&tag)
		);
	}
	Ok(())
}

/// Refuses the workflow `file` when a folder on the way to it from the repository's top `top`, such as `.github`, is
/// a symbolic link, so a link committed to the repository cannot send the workflow somewhere else.
fn refuse_linked_folders(root: &Path, top: &Path, file: &Path) -> anyhow::Result<()> {
	let folders = file.parent().and_then(|parent| parent.strip_prefix(top).ok());
	let mut path = top.to_path_buf();
	for folder in folders.into_iter().flat_map(Path::components) {
		path.push(folder);
		if build::is_link(&path) {
			bail!(
				"`{}` is a symbolic link on the way to the workflow `{}`, and `cuilo pack ci` writes only into real folders; replace the link with a real folder",
				shown(root, &path),
				shown(root, file)
			);
		}
	}
	Ok(())
}

/// The `pack.toml` of the pack folder `dir`.
fn manifest(dir: &Path) -> anyhow::Result<PackManifest> {
	let file = dir.join("pack.toml");
	ensure!(
		file.is_file(),
		"`{}` has no `pack.toml`; pass the pack folder",
		dir.display()
	);
	let text = fs::read_to_string(&file).with_context(|| format!("could not read `{}`", file.display()))?;
	toml::from_str(&text).with_context(|| format!("`{}` is not a valid `pack.toml`", file.display()))
}

/// What to do once the workflow is written, with `tag` as the example version tag.
pub(super) fn next_steps(tag: &str) -> String {
	format!(
		"Before the first release, add the secrets {SECRETS} to the `release` environment of the repository on GitHub, set the repository variable CUILO_PUBLIC_KEY to your public key, then commit and push the workflow. Each version tag you push then releases that version:\n  git tag {tag} && git push origin {tag}\nSee {}/packs/publish/#publish-from-ci",
		brand::DOCS_URL
	)
}

/// Where a pack folder is in its git repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Placement {
	/// The repository's top folder, where GitHub reads workflows; the pack folder itself outside a repository.
	pub(super) top: PathBuf,
	/// The pack folder in the repository, `/`-separated; empty at its top.
	pub(super) folder: String,
	/// Whether the pack folder is in a git repository.
	pub(super) repository: bool,
}

impl Placement {
	/// Where the pack folder `dir`, which need not exist yet, is: in the git repository of its nearest existing
	/// folder, else at the top of a repository of its own.
	pub(super) fn of(programs: &dyn Programs, dir: &Path) -> Self {
		let existing = dir.ancestors().find(|ancestor| ancestor.is_dir()).unwrap_or(dir);
		let real = existing.canonicalize().unwrap_or_else(|_| existing.to_path_buf());
		let real_dir = dir
			.strip_prefix(existing)
			.map_or_else(|_| real.clone(), |rest| real.join(rest));
		let top = git(programs, &real, &["rev-parse", "--show-toplevel"])
			.ok()
			.map(PathBuf::from)
			.map(|top| top.canonicalize().unwrap_or(top))
			.filter(|top| real_dir.starts_with(top));
		match top {
			Some(top) => Self {
				folder: real_dir
					.strip_prefix(&top)
					.unwrap_or(Path::new(""))
					.to_string_lossy()
					.replace('\\', "/"),
				top,
				repository: true,
			},
			None => Self {
				top: real_dir,
				folder: String::new(),
				repository: false,
			},
		}
	}

	/// The workflow file of the pack `name`: [`WORKFLOW_FILE`] at the top, else `release-<tag prefix>.yml` beside it,
	/// so each pack of a collection has its own.
	pub(super) fn file(&self, name: &Name) -> PathBuf {
		let prefix = publish::tag_prefix(&self.folder, name);
		match prefix.strip_suffix('/') {
			Some(member) => self.top.join(format!(".github/workflows/release-{member}.yml")),
			None => self.top.join(WORKFLOW_FILE),
		}
	}
}

/// The workflow for the pack `name` at `folder` in its repository; refused when the folder's name cannot be part of a
/// tag pattern and a path in the workflow as it is.
pub(super) fn render(name: &Name, folder: &str) -> anyhow::Result<String> {
	let plain = |part: &str| {
		part
			.chars()
			.next()
			.is_some_and(|first| first.is_ascii_alphanumeric() || first == '_')
			&& part
				.chars()
				.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
	};
	if !folder.is_empty() && !folder.split('/').all(plain) {
		bail!(
			"the pack folder `{}` has a name the workflow cannot use in its tags and paths; use folders whose names have only letters, digits, `.`, `_` and `-`, and start with a letter, digit or `_`",
			printable_line(folder)
		);
	}
	Ok(fill(name, folder))
}

/// The workflow for the pack `name` at the top of its repository.
pub(super) fn render_top(name: &Name) -> String {
	fill(name, "")
}

/// [`TEMPLATE`] with every placeholder filled for the pack `name` at `folder`.
fn fill(name: &Name, folder: &str) -> String {
	let prefix = publish::tag_prefix(folder, name);
	let pack_dir = if folder.is_empty() { "." } else { folder };
	placeholders(name, &prefix, pack_dir)
		.iter()
		.fold(TEMPLATE.to_owned(), |text, (key, value)| {
			text.replace(&format!("@{key}@"), value)
		})
}

/// Each placeholder of [`TEMPLATE`] and its value.
fn placeholders(name: &Name, prefix: &str, pack_dir: &str) -> [(&'static str, String); 9] {
	[
		("pack", name.to_string()),
		("tag_pattern", format!("{prefix}v*")),
		("tag_prefix", prefix.to_owned()),
		("pack_dir", pack_dir.to_owned()),
		("cuilo_version", env!("CARGO_PKG_VERSION").to_owned()),
		("download_url", brand::DOWNLOAD_URL.to_owned()),
		("install_sh_sha256", install_sh_sha256()),
		("repository", brand::REPOSITORY.to_owned()),
		("docs_url", brand::DOCS_URL.to_owned()),
	]
}

/// The SHA-256 of [`INSTALL_SH`], in lowercase hex.
fn install_sh_sha256() -> String {
	Digest::of(INSTALL_SH).hex()
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeSet;

	use super::super::programs::Ran;
	use super::*;

	/// The `@name@` placeholders in `text`.
	fn names_in(text: &str) -> BTreeSet<&str> {
		let mut names = BTreeSet::new();
		let mut rest = text;
		while let Some(start) = rest.find('@') {
			let after = &rest[start + 1..];
			let length = after
				.find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
				.unwrap_or(after.len());
			let placeholder = after.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
			if placeholder && after[length..].starts_with('@') {
				names.insert(&after[..length]);
				rest = &after[length + 1..];
			} else {
				rest = after;
			}
		}
		names
	}

	fn name(text: &str) -> Name {
		Name::new(text).unwrap()
	}

	#[test]
	fn render_should_fill_every_placeholder_of_the_template() {
		let known: BTreeSet<&str> = placeholders(&name("acme-ui"), "", ".")
			.iter()
			.map(|(key, _)| *key)
			.collect();

		for folder in ["", "packs/ui", "tools/acme"] {
			let text = render(&name("acme-ui"), folder).unwrap();

			assert_eq!(names_in(&text), BTreeSet::new(), "{folder}");
		}
		assert_eq!(names_in(TEMPLATE), known);
	}

	#[test]
	fn render_should_pin_this_version_and_its_install_script() {
		let text = render_top(&name("acme-ui"));
		let installed = std::fs::read(env!("CUILO_INSTALL_SH")).unwrap();

		assert!(text.contains(&format!("CUILO_VERSION: \"{}\"\n", env!("CARGO_PKG_VERSION"))));
		assert!(text.contains(&format!("INSTALL_SH_SHA256: \"{}\"\n", Digest::of(&installed).hex())));
		assert_eq!(install_sh_sha256().len(), 64);
	}

	#[test]
	fn render_should_trigger_on_the_tags_publish_uses() {
		let tags = |folder: &str| {
			let text = render(&name("acme-ui"), folder).unwrap();
			let line = text.lines().find(|line| line.trim().starts_with("tags:")).unwrap();
			let dir = text.lines().find(|line| line.trim().starts_with("PACK_DIR:")).unwrap();
			(line.trim().to_owned(), dir.trim().to_owned())
		};

		assert_eq!(tags(""), ("tags: [\"v*\"]".to_owned(), "PACK_DIR: \".\"".to_owned()));
		assert_eq!(
			tags("packs/ui"),
			("tags: [\"ui/v*\"]".to_owned(), "PACK_DIR: \"packs/ui\"".to_owned())
		);
		assert_eq!(
			tags("tools/acme"),
			(
				"tags: [\"acme-ui/v*\"]".to_owned(),
				"PACK_DIR: \"tools/acme\"".to_owned()
			)
		);
	}

	#[test]
	fn render_should_refuse_a_folder_the_workflow_cannot_name() {
		for folder in [
			"packs/a b",
			"packs/*",
			"packs/.hidden",
			"packs/-x",
			"packs/\"x",
			"packs/x\ny",
		] {
			assert!(render(&name("acme-ui"), folder).is_err(), "{folder:?}");
		}
		assert!(render(&name("acme-ui"), "packs/acme_ui-2.x").is_ok());
	}

	/// The `run:` scripts of `text`, one string each.
	fn scripts(text: &str) -> Vec<String> {
		let mut scripts = Vec::new();
		let mut lines = text.lines().peekable();
		while let Some(line) = lines.next() {
			if line.trim() != "run: |" {
				continue;
			}
			let indent = line.len() - line.trim_start().len();
			let mut script = String::new();
			while let Some(next) =
				lines.next_if(|next| next.trim().is_empty() || next.len() - next.trim_start().len() > indent)
			{
				script.push_str(next.trim());
				script.push('\n');
			}
			scripts.push(script);
		}
		scripts
	}

	#[test]
	fn render_should_attest_and_keep_only_the_tarball_the_build_reports() {
		let text = render_top(&name("acme-ui"));

		assert!(
			text.contains("      tarball: ${{ steps.build.outputs.tarball }}\n"),
			"{text}"
		);
		assert!(
			text.contains(concat!(
				"          path: |\n",
				"            ${{ steps.build.outputs.tarball-path }}\n",
				"            ${{ steps.build.outputs.tarball-path }}.sha256\n",
				"            ${{ steps.build.outputs.tarball-path }}.minisig\n",
			)),
			"{text}"
		);
		assert!(
			text.contains("          subject-path: ${{ runner.temp }}/dist/${{ needs.build.outputs.tarball }}\n"),
			"{text}"
		);
		assert!(!text.contains("*.tar.gz"), "{text}");
		assert!(!text.contains("/dist/\n"), "{text}");
	}

	#[test]
	fn render_should_give_the_build_and_publish_steps_the_key_variable_through_the_environment() {
		let text = render_top(&name("acme-ui"));
		let scripts = scripts(&text);

		assert_eq!(
			text
				.matches("          CUILO_PUBLIC_KEY: ${{ vars.CUILO_PUBLIC_KEY }}\n")
				.count(),
			2,
			"{text}"
		);
		assert_eq!(scripts.len(), 4);
		assert!(scripts.iter().all(|script| !script.contains("${{")), "{scripts:#?}");
		assert!(scripts[1].contains("\"$CUILO_PUBLIC_KEY\""), "{}", scripts[1]);
		assert!(
			scripts[3].contains("--key \"${CUILO_PUBLIC_KEY:-$PUBLIC_KEY}\""),
			"{}",
			scripts[3]
		);
	}

	#[test]
	fn render_should_match_the_snapshot() {
		let text = render(&name("acme-ui"), "packs/ui")
			.unwrap()
			.replace(env!("CARGO_PKG_VERSION"), "[version]")
			.replace(&install_sh_sha256(), "[sha256]");

		insta::assert_snapshot!(text);
	}

	/// A `git` that answers `--show-toplevel` with the repository's top, or fails without one.
	struct Git(Option<PathBuf>);

	impl Programs for Git {
		fn run(&self, _program: &str, _args: &[String], _input: &str) -> anyhow::Result<Ran> {
			Ok(match &self.0 {
				Some(top) => Ran {
					success: true,
					stdout: format!("{}\n", top.display()),
					stderr: String::new(),
				},
				None => Ran {
					success: false,
					stdout: String::new(),
					stderr: "fatal: not a git repository".to_owned(),
				},
			})
		}
	}

	#[test]
	fn placement_should_put_the_workflow_at_the_top_of_the_repository() {
		let dir = tempfile::tempdir().unwrap();
		let top = dir.path().canonicalize().unwrap();
		fs::create_dir_all(top.join("packs/ui")).unwrap();
		let member = Placement::of(&Git(Some(top.clone())), &top.join("packs/ui"));
		let elsewhere = Placement::of(&Git(Some(top.clone())), &top.join("tools/acme"));
		let alone = Placement::of(&Git(None), &top.join("packs/ui"));

		assert_eq!(member.folder, "packs/ui");
		assert_eq!(
			member.file(&name("acme-ui")),
			top.join(".github/workflows/release-ui.yml")
		);
		assert_eq!(elsewhere.folder, "tools/acme");
		assert_eq!(
			elsewhere.file(&name("acme-ui")),
			top.join(".github/workflows/release-acme-ui.yml")
		);
		assert!(!alone.repository);
		assert_eq!(alone.folder, "");
		assert_eq!(alone.file(&name("acme-ui")), top.join("packs/ui").join(WORKFLOW_FILE));
	}

	fn ci(force: bool, yes: bool) -> CiArgs {
		CiArgs {
			path: PathBuf::from("."),
			force,
			yes,
		}
	}

	/// A pack folder at the top of its own repository.
	fn pack_folder() -> (tempfile::TempDir, PathBuf) {
		let dir = tempfile::tempdir().unwrap();
		let pack = dir.path().canonicalize().unwrap();
		fs::write(
			pack.join("pack.toml"),
			"schema_version = 1\nname = \"acme-ui\"\nversion = \"1.2.0\"\n",
		)
		.unwrap();
		(dir, pack)
	}

	#[test]
	fn add_should_write_only_after_a_yes_and_replace_only_with_force() {
		let (_dir, pack) = pack_folder();
		let git = Git(Some(pack.clone()));
		let talk = Talk {
			json: false,
			interactive: true,
		};
		let file = pack.join(WORKFLOW_FILE);
		let mut asked = Vec::new();

		add(&ci(false, false), &pack, talk, &git, &mut |question| {
			asked.push(question.to_owned());
			Ok(false)
		})
		.unwrap();
		assert!(!file.exists());
		add(&ci(false, false), &pack, talk, &git, &mut |_| Ok(true)).unwrap();
		let written = fs::read_to_string(&file).unwrap();
		fs::write(&file, "name: mine\n").unwrap();
		let refused = add(&ci(false, true), &pack, talk, &git, &mut |_| Ok(true)).unwrap_err();
		let kept = fs::read_to_string(&file).unwrap();
		add(&ci(true, true), &pack, talk, &git, &mut |_| Ok(false)).unwrap();

		let shown_file: PathBuf = [".github", "workflows", "release.yml"].iter().collect();
		assert_eq!(asked, [format!("Write {}?", shown_file.display())]);
		assert_eq!(written, render_top(&name("acme-ui")));
		assert!(refused.downcast_ref::<Exit>().is_some_and(|exit| exit.0 == USAGE));
		assert_eq!(kept, "name: mine\n");
		assert_eq!(fs::read_to_string(&file).unwrap(), written);
	}

	#[test]
	fn add_without_a_terminal_should_need_yes() {
		let (_dir, pack) = pack_folder();
		let git = Git(None);
		let talk = Talk {
			json: false,
			interactive: false,
		};

		let refused = add(&ci(false, false), &pack, talk, &git, &mut |_| Ok(true)).unwrap_err();
		assert!(!pack.join(WORKFLOW_FILE).exists());
		add(&ci(false, true), &pack, talk, &git, &mut |_| Ok(false)).unwrap();

		assert!(refused.downcast_ref::<Exit>().is_some_and(|exit| exit.0 == USAGE));
		assert_eq!(
			fs::read_to_string(pack.join(WORKFLOW_FILE)).unwrap(),
			render_top(&name("acme-ui"))
		);
	}
}
