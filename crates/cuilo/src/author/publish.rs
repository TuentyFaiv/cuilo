//! `pack publish`: a GitHub Release of the pack's own repository with the built tarball, its SHA-256 and its
//! signature, created with `gh` after showing exactly what it will do, on a new tag or, with `--tag`, on the tag that
//! exists at the commit; with `--list`, also the pull request that lists it in the community directory. Only signed
//! builds are published.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, anyhow, bail, ensure};
use cuilo_core::Pack;
use cuilo_core::model::Name;
use serde_json::{Value, json};

use super::build::{self, Built, DIST};
use super::keys;
use super::listing::{self, Change};
use super::programs::{Programs, Ran, Repository, System, command_line, git, run_git};
use super::{Talk, absolute, shown};
use crate::cli::PublishArgs;
use crate::ui::{Output, confirm, printable, printable_line};
use crate::{Exit, USAGE};

/// The host `gh` must be signed in to.
const GITHUB_HOST: &str = "github.com";

/// The release `pack publish` creates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Release {
	/// The GitHub repository, as `owner/name`.
	pub(super) repository: String,
	/// The tag.
	pub(super) tag: String,
	/// Whether the tag exists already, at the commit, and only its release is new.
	pub(super) existing: bool,
	/// The URL of the tag's release, when it exists already and only the listing is new.
	pub(super) released: Option<String>,
	/// The commit the tag points to.
	pub(super) commit: String,
	/// The tarball's download URL, the source users load the pack with.
	pub(super) source: String,
}

/// The built files `pack publish` uploads.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Assets {
	tarball: PathBuf,
	sha256: PathBuf,
	signature: PathBuf,
	/// The signature file's text.
	signature_text: String,
	/// The id of the key that made the signature.
	key_id: String,
}

impl Assets {
	fn files(&self) -> impl Iterator<Item = &PathBuf> {
		[&self.tarball, &self.sha256, &self.signature].into_iter()
	}
}

/// Runs `pack publish`.
pub(super) fn command(args: &PublishArgs, root: &Path, talk: Talk) -> anyhow::Result<()> {
	publish(args, root, talk, &System, &mut confirm)
}

/// Publishes the pack `args` names, running `gh` and `git` with `programs` and asking with `confirm`.
pub(super) fn publish(
	args: &PublishArgs,
	root: &Path,
	talk: Talk,
	programs: &dyn Programs,
	confirm: &mut dyn FnMut(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
	let Checked {
		built,
		assets,
		release,
		folder,
		key,
	} = checked(args, root, programs)?;
	if let Some(url) = &release.released
		&& !args.list
	{
		bail!(
			"tag `{}` already has a release, {}; raise `version` in `pack.toml` for a new one, or pass --list to list this one in the community directory",
			release.tag,
			printable_line(url)
		);
	}
	let proposal = if args.list {
		Some(listing::propose(
			programs,
			&built.pack,
			&release.repository,
			&folder,
			&release.source,
			&key,
		)?)
	} else {
		None
	};
	let version = built.pack.manifest().version.to_string();
	let opens = proposal
		.as_ref()
		.is_some_and(|proposal| proposal.change != Change::Unchanged);
	if release.released.is_some() && !opens {
		if talk.json {
			Output::json(&json!({ "release": report(&release, &assets, release.released.as_deref()), "created": false }));
		} else {
			println!(
				"{} is released and listed in the community directory already; there is nothing to do.",
				release.tag
			);
		}
		return Ok(());
	}
	let (gh_args, notes) = release_command(&built, &assets, &release)?;
	if !talk.json {
		match &release.released {
			Some(url) => println!("The release of {} exists: {}", release.tag, printable_line(url)),
			None => print!("{}", plan(root, &built, &assets, &release, &gh_args, &notes)),
		}
		if let Some(proposal) = &proposal {
			print!("{}", listing::plan(proposal, &version));
		}
	}
	let question = match (release.released.is_some(), opens) {
		(true, _) => "Open the listing pull request?",
		(false, true) => "Publish this release and open the listing pull request?",
		(false, false) => "Publish this release?",
	};
	if !(args.yes || (talk.interactive && confirm(question)?)) {
		if talk.json {
			Output::json(&json!({ "error": "pass --yes to publish", "release": report(&release, &assets, None) }));
		} else if talk.interactive {
			println!("Nothing was published.");
			return Ok(());
		} else {
			eprintln!("Nothing was published; pass --yes to publish without asking.");
		}
		return Err(Exit(USAGE).into());
	}
	let url = match &release.released {
		Some(url) => url.clone(),
		None => create_release(programs, talk, &gh_args, &notes)?.unwrap_or_else(|| release.source.clone()),
	};
	let pull_request = match proposal.as_ref().filter(|_| opens) {
		Some(proposal) => Some(open_listing(programs, talk, proposal, &version, &url)?),
		None => None,
	};
	finished(
		talk,
		&built,
		&release,
		&assets,
		&url,
		proposal.as_ref(),
		pull_request.as_deref(),
	);
	Ok(())
}

/// What `pack publish` checked before it shows its plan.
struct Checked {
	/// The build, as the pack folder gives it.
	built: Built,
	/// The built files it uploads.
	assets: Assets,
	/// The release.
	release: Release,
	/// The pack folder in its repository.
	folder: String,
	/// The public key the build's signature verifies with.
	key: String,
}

/// Checks the pack folder, its build and signature, its repository and GitHub before publishing what `args` names.
fn checked(args: &PublishArgs, root: &Path, programs: &dyn Programs) -> anyhow::Result<Checked> {
	let dir = absolute(root, &args.path);
	let out = args
		.out
		.as_ref()
		.map_or_else(|| dir.join(DIST), |out| absolute(root, out));
	let built = build::check(&dir, &out)?;
	let real = dir.canonicalize()?;
	let repository = Repository::open(programs, &real)?;
	let folder = folder_in(&repository, &real)?;
	let tag = tag(&folder, &built.pack);
	if let Some(given) = &args.tag
		&& *given != tag
	{
		let manifest = built.pack.manifest();
		bail!(
			"`{}` is not the tag of {} {}, which is released as `{tag}`; tag the commit whose `pack.toml` has the version you mean",
			printable_line(given),
			manifest.name,
			manifest.version
		);
	}
	let existing = args.tag.is_some();
	refuse_unready(
		programs,
		&real,
		&folder,
		&out,
		&tag,
		existing.then_some(repository.head.as_str()),
	)?;
	let assets = assets(&built, &out)?;
	let key = verified_key(root, args, &built, &assets)?;
	let mut release = Release {
		source: download_url(&repository.github, &tag, &built.file_name),
		repository: repository.github,
		tag,
		existing,
		released: None,
		commit: repository.head,
	};
	release.released = check_github(programs, &release)?;
	Ok(Checked {
		built,
		assets,
		release,
		folder,
		key,
	})
}

/// Runs `gh release create` with `args` and `notes`, and gives the release's URL that it prints.
fn create_release(programs: &dyn Programs, talk: Talk, args: &[String], notes: &str) -> anyhow::Result<Option<String>> {
	if !talk.json {
		eprintln!("Publishing…");
	}
	let ran = programs.run("gh", args, notes)?;
	ensure!(ran.success, "`gh release create` failed: {}", ran.stderr.trim());
	Ok(
		ran
			.stdout
			.lines()
			.map(str::trim)
			.find(|line| !line.is_empty())
			.map(str::to_owned),
	)
}

/// Refuses to publish the pack folder `dir`, at `folder` in its repository and built into `out`, when it has changes
/// that are not committed, or when its tag `tag` exists, unless `existing` names the commit the tag points at.
fn refuse_unready(
	programs: &dyn Programs,
	dir: &Path,
	folder: &str,
	out: &Path,
	tag: &str,
	existing: Option<&str>,
) -> anyhow::Result<()> {
	let changed = changes(programs, dir, folder, out)?;
	if !changed.is_empty() {
		bail!(
			"the pack folder has changes that are not committed: {}; commit them first, so the release matches its tag",
			changed
				.iter()
				.map(|path| format!("`{path}`"))
				.collect::<Vec<_>>()
				.join(", ")
		);
	}
	let local = git(
		programs,
		dir,
		&[
			"rev-parse",
			"--quiet",
			"--verify",
			&format!("refs/tags/{tag}^{{commit}}"),
		],
	)
	.ok();
	match (local, existing) {
		(Some(_), None) => bail!(
			"tag `{tag}` already exists in this repository; raise `version` in `pack.toml` and build again, or pass `--tag {tag}` to publish the release of that tag"
		),
		(Some(commit), Some(head)) if commit != head => bail!(
			"tag `{tag}` points at commit {}, not at {}, the commit checked out; check out the tag to publish its release",
			short(&commit),
			short(head)
		),
		_ => Ok(()),
	}
}

/// The public key the build's signature names, checked to verify it.
fn verified_key(root: &Path, args: &PublishArgs, built: &Built, assets: &Assets) -> anyhow::Result<String> {
	let key = keys::public_key(root, args.key.as_deref(), &assets.key_id)?;
	build::verify(built, &assets.signature_text, &key).map_err(|error| {
		anyhow!(
			"`{}` does not verify with the key {}: {error}; sign this build again with `cuilo pack build --sign <key>`",
			assets.signature.display(),
			assets.key_id
		)
	})?;
	Ok(key)
}

/// Opens the listing pull request `proposal` describes for the release at `release`, and gives its URL.
fn open_listing(
	programs: &dyn Programs,
	talk: Talk,
	proposal: &listing::Proposal,
	version: &str,
	release: &str,
) -> anyhow::Result<String> {
	if !talk.json {
		eprintln!("Opening the listing pull request…");
	}
	listing::open(programs, proposal, version, release).with_context(|| {
		format!(
			"the release is published, but the listing pull request could not be opened; list `{}` by hand, as https://cuilo.dev/packs/directory/ shows",
			proposal.id
		)
	})
}

/// Says what was published, at `url`, and the listing pull request it opened, if any.
fn finished(
	talk: Talk,
	built: &Built,
	release: &Release,
	assets: &Assets,
	url: &str,
	proposal: Option<&listing::Proposal>,
	pull_request: Option<&str>,
) {
	if talk.json {
		let mut report = report(release, assets, Some(url));
		report["created"] = json!(release.released.is_none());
		if let Some(proposal) = proposal {
			report["listing"] = json!({
				"id": proposal.id.to_string(),
				"path": proposal.id.path(),
				"text": proposal.text,
				"pull_request": pull_request,
				"notes": proposal.notes,
			});
		}
		Output::json(&report);
	} else {
		let manifest = built.pack.manifest();
		if release.released.is_none() {
			println!(
				"Published {} {}: {}",
				manifest.name,
				manifest.version,
				printable_line(url)
			);
		}
		println!("Users load it with:\n  cuilo pack add {}", release.source);
		if let (Some(pull_request), Some(proposal)) = (pull_request, proposal) {
			println!(
				"Opened the listing pull request: {}\nOnce it merges, users can add it with `cuilo pack add {}`.",
				printable_line(pull_request),
				proposal.id
			);
		}
	}
}

/// The source users would load `built` with once `pack publish` releases it from the repository of `dir`; `None`
/// when that is not a git repository with a GitHub `origin`.
pub(super) fn release_source(programs: &dyn Programs, dir: &Path, built: &Built) -> Option<String> {
	let real = dir.canonicalize().ok()?;
	let repository = Repository::open(programs, &real).ok()?;
	let folder = folder_in(&repository, &real).ok()?;
	Some(download_url(
		&repository.github,
		&tag(&folder, &built.pack),
		&built.file_name,
	))
}

/// The URL GitHub serves the release file `file` of `tag` at.
fn download_url(repository: &str, tag: &str, file: &str) -> String {
	format!("https://github.com/{repository}/releases/download/{tag}/{file}")
}

/// Where the pack folder `dir` is in `repository`, `/`-separated; empty at its top.
fn folder_in(repository: &Repository, dir: &Path) -> anyhow::Result<String> {
	let relative = dir.strip_prefix(&repository.top).map_err(|_| {
		anyhow!(
			"`{}` is outside the repository at `{}`",
			dir.display(),
			repository.top.display()
		)
	})?;
	Ok(relative.to_string_lossy().replace('\\', "/"))
}

/// The tag of `pack` at `folder` in its repository, `<prefix>v<version>` with the [`tag_prefix`].
pub(super) fn tag(folder: &str, pack: &Pack) -> String {
	let manifest = pack.manifest();
	format!("{}v{}", tag_prefix(folder, &manifest.name), manifest.version)
}

/// What the version tags of the pack `name` at `folder` in its repository start with, as cuilo reads them: nothing
/// for a pack at the top, `<folder>/` for a pack of a collection in `packs/<folder>`, and `<name>/` anywhere else.
pub(super) fn tag_prefix(folder: &str, name: &Name) -> String {
	if folder.is_empty() {
		return String::new();
	}
	match folder.strip_prefix("packs/").filter(|member| !member.contains('/')) {
		Some(member) => format!("{member}/"),
		None => format!("{name}/"),
	}
}

/// The built files in `out` for `built`, refused when they are missing, from another version or stale.
fn assets(built: &Built, out: &Path) -> anyhow::Result<Assets> {
	let tarball = out.join(&built.file_name);
	let version = &built.pack.manifest().version;
	let on_disk = match fs::read(&tarball) {
		Ok(bytes) => bytes,
		Err(error) if error.kind() == io::ErrorKind::NotFound => {
			let others = other_builds(out, &built.pack);
			if others.is_empty() {
				bail!(
					"`{}` does not exist; build it with `cuilo pack build`",
					tarball.display()
				);
			}
			bail!(
				"`pack.toml` says version {version}, but `{}` has {}; build this version with `cuilo pack build`",
				out.display(),
				others.join(", ")
			);
		}
		Err(error) => return Err(error).with_context(|| format!("could not read `{}`", tarball.display())),
	};
	ensure!(
		on_disk == built.tarball,
		"`{}` does not match the pack folder; build it again with `cuilo pack build`",
		tarball.display()
	);
	let sha256 = out.join(format!("{}.sha256", built.file_name));
	ensure!(
		fs::read_to_string(&sha256).is_ok_and(|text| text == built.sha256_file()),
		"`{}` is missing or does not match the tarball; build again with `cuilo pack build`",
		sha256.display()
	);
	let minisig = out.join(format!("{}.minisig", built.file_name));
	let Ok(signature_text) = fs::read_to_string(&minisig) else {
		bail!(
			"`{}` is not signed: `{}` does not exist. `cuilo pack publish` publishes only signed packs, so users can check who published them; sign the build with `cuilo pack build --sign <key>`",
			tarball.display(),
			minisig.display()
		);
	};
	let stale = || {
		anyhow!(
			"`{}` signs other files; sign this build with `cuilo pack build --sign <key>`",
			minisig.display()
		)
	};
	let signature = minisign::SignatureBox::from_string(&signature_text).map_err(|_| stale())?;
	let comment = signature.trusted_comment().map_err(|_| stale())?;
	ensure!(comment == built.pack.signed_message().trim_end(), stale());
	let key_id = <[u8; 8]>::try_from(signature.keynum())
		.map(|keynum| format!("{:016X}", u64::from_le_bytes(keynum)))
		.map_err(|_| stale())?;
	let real = |path: PathBuf| path.canonicalize().unwrap_or(path);
	let assets = Assets {
		tarball: real(tarball),
		sha256: real(sha256),
		signature: real(minisig),
		signature_text,
		key_id,
	};
	if let Some(file) = assets.files().find(|file| file.to_string_lossy().contains('#')) {
		bail!(
			"`{}` has a `#` in its path, which `gh` reads as a label; build into another --out",
			file.display()
		);
	}
	Ok(assets)
}

/// The tarballs in `out` of other versions of `pack`.
fn other_builds(out: &Path, pack: &Pack) -> Vec<String> {
	let prefix = format!("{}-", pack.manifest().name);
	let mut names: Vec<String> = fs::read_dir(out)
		.into_iter()
		.flatten()
		.flatten()
		.filter_map(|entry| entry.file_name().into_string().ok())
		.filter(|name| name.starts_with(&prefix) && name.ends_with(".tar.gz"))
		.collect();
	names.sort();
	names.iter().map(|name| format!("`{name}`")).collect()
}

/// The files of the pack folder `dir`, at `folder` in its repository, that differ from the commit checked out, and
/// the ignored ones its tarball would hold; the output folder `out` and `.DS_Store` files do not count.
fn changes(programs: &dyn Programs, dir: &Path, folder: &str, out: &Path) -> anyhow::Result<Vec<String>> {
	let ran = run_git(
		programs,
		dir,
		&[
			"status",
			"--porcelain=v1",
			"-z",
			"--untracked-files=all",
			"--ignored=matching",
			"--",
			".",
		],
	)?;
	ensure!(ran.success, "`git status` failed: {}", ran.stderr.trim());
	let output = out
		.canonicalize()
		.ok()
		.and_then(|out| Some(out.strip_prefix(dir).ok()?.to_string_lossy().replace('\\', "/")));
	let prefix = if folder.is_empty() {
		String::new()
	} else {
		format!("{folder}/")
	};
	let mut entries = ran.stdout.split('\0');
	let mut changed = Vec::new();
	while let Some(entry) = entries.next() {
		let Some((code, path)) = entry.split_at_checked(3) else {
			continue;
		};
		if code.starts_with(['R', 'C']) {
			entries.next();
		}
		let Some(path) = path.strip_prefix(&prefix).map(|path| path.trim_end_matches('/')) else {
			continue;
		};
		let in_output = output
			.as_deref()
			.is_some_and(|output| path == output || path.starts_with(&format!("{output}/")));
		let top = path.split('/').next().unwrap_or(path);
		let packed = !top.starts_with('.') && top != DIST && path != cuilo_core::pack::SIGNATURE_FILE;
		if in_output || path.rsplit('/').next() == Some(".DS_Store") || (code == "!! " && !packed) {
			continue;
		}
		changed.push(path.to_owned());
	}
	Ok(changed)
}

/// Refuses to publish unless `gh` is signed in, the commit is on GitHub and the tag is new there, or, for an existing
/// tag, there at the commit; gives the URL of the existing tag's release, if it has one.
fn check_github(programs: &dyn Programs, release: &Release) -> anyhow::Result<Option<String>> {
	let gh = |args: &[&str]| {
		let args: Vec<String> = args.iter().map(ToString::to_string).collect();
		programs.run("gh", &args, "").map_err(|error| {
			if error.to_string().contains("not installed") || error.to_string().contains("not on PATH") {
				anyhow!("publishing needs the GitHub CLI, `gh`: https://cli.github.com")
			} else {
				error
			}
		})
	};
	let auth = gh(&["auth", "status", "--hostname", GITHUB_HOST])?;
	ensure!(
		auth.success,
		"`gh` is not signed in to {GITHUB_HOST}; run `gh auth login`, then publish again"
	);
	let repository = &release.repository;
	let tags = gh(&[
		"api",
		&format!("repos/{repository}/git/matching-refs/tags/{}", release.tag),
	])?;
	ensure!(
		tags.success,
		"could not list the tags of {repository}: {}",
		tags.stderr.trim()
	);
	let refs: Vec<Value> = serde_json::from_str(&tags.stdout).context("`gh api` did not list tags")?;
	let wanted = format!("refs/tags/{}", release.tag);
	let tag = &release.tag;
	match (
		refs.iter().find(|entry| entry["ref"].as_str() == Some(wanted.as_str())),
		release.existing,
	) {
		(Some(_), false) => bail!(
			"tag `{tag}` already exists in {repository}; raise `version` in `pack.toml` and build again, or pass `--tag {tag}` to publish the release of that tag"
		),
		(None, true) => bail!("tag `{tag}` is not on GitHub; push it first with `git push origin {tag}`"),
		(Some(entry), true) => {
			let released = check_existing_tag(&gh, release, &entry["object"])?;
			check_commit(&gh, release)?;
			return Ok(released);
		}
		(None, false) => {}
	}
	check_commit(&gh, release)?;
	Ok(None)
}

/// Refuses to publish unless the commit of `release` is on GitHub.
fn check_commit(gh: &dyn Fn(&[&str]) -> anyhow::Result<Ran>, release: &Release) -> anyhow::Result<()> {
	let repository = &release.repository;
	let commit = gh(&[
		"api",
		&format!("repos/{repository}/commits/{}", release.commit),
		"--jq",
		".sha",
	])?;
	ensure!(
		commit.success,
		"commit {} is not on GitHub; push it first",
		short(&release.commit)
	);
	Ok(())
}

/// Refuses the existing tag of `release`, whose ref on GitHub points at `object`, unless it leads to the release's
/// commit; gives the URL of the tag's release, if it has one.
fn check_existing_tag(
	gh: &dyn Fn(&[&str]) -> anyhow::Result<Ran>,
	release: &Release,
	object: &Value,
) -> anyhow::Result<Option<String>> {
	let repository = &release.repository;
	let tag = &release.tag;
	let mut object = object.clone();
	for _ in 0..4 {
		let Some(sha) = object["sha"].as_str().filter(|_| object["type"] == "tag") else {
			break;
		};
		let ran = gh(&["api", &format!("repos/{repository}/git/tags/{sha}"), "--jq", ".object"])?;
		ensure!(
			ran.success,
			"could not read the tag `{tag}` of {repository}: {}",
			ran.stderr.trim()
		);
		object = serde_json::from_str(&ran.stdout).context("`gh api` did not give the object of a tag")?;
	}
	let commit = object["sha"]
		.as_str()
		.filter(|_| object["type"] == "commit")
		.ok_or_else(|| anyhow!("tag `{tag}` on GitHub does not point at a commit"))?;
	ensure!(
		commit == release.commit,
		"tag `{tag}` on GitHub points at commit {}, not at {}, the commit checked out",
		short(commit),
		short(&release.commit)
	);
	let view = gh(&[
		"release", "view", tag, "--repo", repository, "--json", "url", "--jq", ".url",
	])?;
	if view.success {
		return Ok(Some(view.stdout.trim().to_owned()));
	}
	ensure!(
		view.stderr.contains("release not found"),
		"could not check whether tag `{tag}` has a release: {}",
		view.stderr.trim()
	);
	Ok(None)
}

/// The arguments of `gh release create` and the release notes it reads from stdin.
fn release_command(built: &Built, assets: &Assets, release: &Release) -> anyhow::Result<(Vec<String>, String)> {
	let manifest = built.pack.manifest();
	let mut args = vec!["release".to_owned(), "create".to_owned(), release.tag.clone()];
	for file in assets.files() {
		args.push(
			file
				.to_str()
				.ok_or_else(|| anyhow!("`{}` is not a UTF-8 path", file.display()))?
				.to_owned(),
		);
	}
	args.extend(["--repo".to_owned(), release.repository.clone()]);
	if release.existing {
		args.push("--verify-tag".to_owned());
	} else {
		args.extend(["--target".to_owned(), release.commit.clone()]);
	}
	args.extend(
		[
			"--title",
			&format!("{} {}", manifest.name, manifest.version),
			"--notes-file",
			"-",
		]
		.map(str::to_owned),
	);
	if !manifest.version.pre.is_empty() {
		args.push("--prerelease".to_owned());
	}
	let signed = format!(
		"signed with the minisign key {}; the signature is `{}.minisig`",
		assets.key_id, built.file_name
	);
	let notes = format!(
		"Load it with [cuilo](https://cuilo.dev):\n\n```sh\ncuilo pack add {}\n```\n\n- Digest, as `cuilo.lock` pins it: `{}`\n- SHA-256 of `{}`: `{}`\n- {signed}\n",
		release.source,
		built.pack.digest(),
		built.file_name,
		built.sha256
	);
	Ok((args, notes))
}

/// What `pack publish` shows before it asks.
fn plan(root: &Path, built: &Built, assets: &Assets, release: &Release, args: &[String], notes: &str) -> String {
	let manifest = built.pack.manifest();
	let mut files = assets.files().map(|file| shown(root, file));
	let mut text = format!(
		"cuilo pack publish will create this GitHub Release:\n  repository  {}\n  tag         {}, {}, at commit {}\n  title       {} {}{}\n  files       {}\n",
		release.repository,
		release.tag,
		if release.existing { "on GitHub" } else { "new" },
		short(&release.commit),
		manifest.name,
		manifest.version,
		if manifest.version.pre.is_empty() {
			""
		} else {
			" (pre-release)"
		},
		files.next().unwrap_or_default()
	);
	for file in files {
		let _ = writeln!(text, "              {file}");
	}
	let _ = writeln!(
		text,
		"  signed      with the key {}, which the signature verifies with",
		assets.key_id
	);
	let _ = writeln!(
		text,
		"with this command, run from a neutral folder:\n  {}\nand these release notes:",
		printable_line(&command_line("gh", args))
	);
	for line in notes.lines() {
		let _ = writeln!(text, "  {}", printable(line));
	}
	text
}

/// The release as `--json` reports it.
fn report(release: &Release, assets: &Assets, url: Option<&str>) -> Value {
	json!({
		"repository": release.repository,
		"tag": release.tag,
		"commit": release.commit,
		"files": assets.files().collect::<Vec<_>>(),
		"source": release.source,
		"url": url,
	})
}

/// The first 12 characters of a commit id.
fn short(commit: &str) -> &str {
	commit.get(..12).unwrap_or(commit)
}

#[cfg(test)]
mod tests {
	use std::cell::RefCell;
	use std::collections::BTreeMap;

	use super::*;

	fn pack(version: &str) -> Pack {
		let toml = format!("schema_version = 1\nname = \"acme-ui\"\nversion = \"{version}\"\n");
		Pack::from_files(BTreeMap::from([("pack.toml".to_owned(), toml.into_bytes())])).unwrap()
	}

	#[test]
	fn tag_should_follow_the_tags_cuilo_reads() {
		assert_eq!(tag("", &pack("1.2.0")), "v1.2.0");
		assert_eq!(tag("packs/ui", &pack("1.2.0")), "ui/v1.2.0");
		assert_eq!(tag("tools/acme", &pack("2.0.0-beta.1")), "acme-ui/v2.0.0-beta.1");
	}

	/// A clean repository with its top at `top` and `acme/packs` as its `origin`, and no tags anywhere; records each
	/// command.
	struct Fake {
		top: String,
		ran: RefCell<Vec<String>>,
	}

	impl Programs for Fake {
		fn run(&self, program: &str, args: &[String], _input: &str) -> anyhow::Result<Ran> {
			let line = command_line(program, args);
			self.ran.borrow_mut().push(line.clone());
			Ok(if line.contains("--show-toplevel") {
				ok(&format!("{}\n", self.top))
			} else if line.contains("rev-parse --verify HEAD") {
				ok("1a2b3c4d5e6f7a8b9c0d\n")
			} else if line.contains("remote.origin.url") {
				ok("git@github.com:acme/packs.git\n")
			} else if line.starts_with("git") && line.contains("refs/tags/") {
				Ran::default()
			} else if line.contains("matching-refs") {
				ok("[]")
			} else if line == "gh api user --jq .login" {
				ok("acme\n")
			} else if line.contains("contents/listings/acme/acme-ui.toml?ref=main") {
				Ran {
					success: false,
					stdout: String::new(),
					stderr: "gh: Not Found (HTTP 404)".to_owned(),
				}
			} else if line.contains("/forks") {
				ok("acme/cuilo-directory\n")
			} else if line.contains("git/ref/heads/main") {
				ok(&format!("{}\n", "c".repeat(40)))
			} else if line.starts_with("gh pr create") {
				ok("https://github.com/TuentyFaiv/cuilo-directory/pull/1\n")
			} else {
				ok("")
			})
		}
	}

	fn ok(stdout: &str) -> Ran {
		Ran {
			success: true,
			stdout: stdout.to_owned(),
			stderr: String::new(),
		}
	}

	/// A built pack folder, at the top of the repository [`Fake`] stands for, signed by a new key whose public key
	/// it returns; unsigned with `signed` false.
	fn signed_pack(signed: bool) -> (tempfile::TempDir, Fake, String) {
		let (dir, fake) = built_pack();
		let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
		if signed {
			let out = dir.path().join(DIST);
			let built = build::check(dir.path(), &out).unwrap();
			let signature = build::sign(&built, &pair.sk, &pair.pk).unwrap();
			fs::write(out.join(format!("{}.minisig", built.file_name)), signature).unwrap();
		}
		(dir, fake, pair.pk.to_base64())
	}

	fn args(key: &str, list: bool) -> PublishArgs {
		PublishArgs {
			path: PathBuf::from("."),
			out: None,
			yes: false,
			list,
			key: Some(key.to_owned()),
			tag: None,
		}
	}

	/// A built pack folder, at the top of the repository [`Fake`] stands for.
	fn built_pack() -> (tempfile::TempDir, Fake) {
		let dir = tempfile::tempdir().unwrap();
		let pack = dir.path();
		fs::create_dir_all(pack.join("pieces/card/files")).unwrap();
		fs::write(
			pack.join("pack.toml"),
			"schema_version = 1\nname = \"acme-ui\"\nversion = \"0.1.0\"\ndescription = \"Cards.\"\nlicense = \"MIT\"\n\n[permissions]\nwrite = [\"src/**\"]\n",
		)
		.unwrap();
		fs::write(
			pack.join("pieces/card/piece.toml"),
			"schema_version = 1\nname = \"card\"\ntarget = \"src\"\n",
		)
		.unwrap();
		fs::write(pack.join("pieces/card/files/card.ts"), "export {};\n").unwrap();
		let built = build::check(pack, &pack.join(DIST)).unwrap();
		fs::create_dir(pack.join(DIST)).unwrap();
		fs::write(pack.join(DIST).join(&built.file_name), &built.tarball).unwrap();
		fs::write(
			pack.join(DIST).join(format!("{}.sha256", built.file_name)),
			built.sha256_file(),
		)
		.unwrap();
		let fake = Fake {
			top: pack.canonicalize().unwrap().display().to_string(),
			ran: RefCell::new(Vec::new()),
		};
		(dir, fake)
	}

	#[test]
	fn publish_should_create_the_release_only_after_a_yes() {
		let talk = Talk {
			json: false,
			interactive: true,
		};
		let run = |answer: bool| {
			let (dir, fake, key) = signed_pack(true);
			let mut asked = Vec::new();
			let result = publish(&args(&key, false), dir.path(), talk, &fake, &mut |question| {
				asked.push(question.to_owned());
				Ok(answer)
			});
			let tarball = Path::new(&fake.top).join(DIST).join("acme-ui-0.1.0.tar.gz");
			(
				result.map_err(|error| error.to_string()),
				asked,
				fake.ran.into_inner(),
				tarball,
			)
		};

		let (declined, asked, ran, _) = run(false);
		let (accepted, _, published, tarball) = run(true);

		assert_eq!(declined, Ok(()));
		assert_eq!(asked, ["Publish this release?"]);
		assert!(ran.iter().all(|line| !line.starts_with("gh release")), "{ran:?}");
		assert_eq!(accepted, Ok(()));
		assert!(
			published
				.last()
				.is_some_and(|line| line.starts_with(&format!("gh release create v0.1.0 {} ", tarball.display()))),
			"{published:?}"
		);
	}

	#[test]
	fn assets_should_refuse_a_stale_sha256_or_a_signature_of_other_files() {
		let (dir, _) = built_pack();
		let out = dir.path().join(DIST);
		let built = build::check(dir.path(), &out).unwrap();
		let keys = tempfile::tempdir().unwrap();
		let created = super::super::keys::create(&keys.path().join("keys"), "pack", Some("pw".to_owned()), None).unwrap();
		let (secret, public) = super::super::keys::open(&created.secret, Some("pw".to_owned()), None).unwrap();
		let signature = build::sign(&built, &secret, &public).unwrap();
		let minisig = out.join(format!("{}.minisig", built.file_name));
		fs::write(&minisig, &signature).unwrap();

		let signed = assets(&built, &out).unwrap();
		fs::write(
			&minisig,
			signature.replace("cuilo pack acme-ui 0.1.0", "cuilo pack acme-ui 0.0.9"),
		)
		.unwrap();
		let stale_signature = assets(&built, &out).unwrap_err().to_string();
		fs::remove_file(&minisig).unwrap();
		fs::write(
			out.join(format!("{}.sha256", built.file_name)),
			"0000  acme-ui-0.1.0.tar.gz\n",
		)
		.unwrap();
		let stale_sha256 = assets(&built, &out).unwrap_err().to_string();

		assert_eq!(Some(signed.key_id), cuilo_packs::signer_id(&public.to_base64()));
		assert!(
			stale_signature.ends_with("signs other files; sign this build with `cuilo pack build --sign <key>`"),
			"{stale_signature}"
		);
		assert!(
			stale_sha256.ends_with("is missing or does not match the tarball; build again with `cuilo pack build`"),
			"{stale_sha256}"
		);
	}

	#[test]
	fn publish_should_refuse_an_unsigned_build_or_a_signature_its_key_does_not_verify() {
		let talk = Talk {
			json: false,
			interactive: false,
		};
		let (dir, fake, key) = signed_pack(false);
		let unsigned = publish(&args(&key, false), dir.path(), talk, &fake, &mut |_| Ok(true))
			.unwrap_err()
			.to_string();
		let (dir, fake, _) = signed_pack(true);
		let other = minisign::KeyPair::generate_unencrypted_keypair()
			.unwrap()
			.pk
			.to_base64();
		let wrong = publish(&args(&other, false), dir.path(), talk, &fake, &mut |_| Ok(true))
			.unwrap_err()
			.to_string();

		assert!(unsigned.contains("is not signed"), "{unsigned}");
		assert!(
			unsigned.ends_with("sign the build with `cuilo pack build --sign <key>`"),
			"{unsigned}"
		);
		assert!(wrong.starts_with("--key is the key"), "{wrong}");
		assert!(fake.ran.into_inner().iter().all(|line| !line.starts_with("gh")));
	}

	#[test]
	fn publish_with_list_should_open_the_listing_pull_request_after_the_release() {
		let talk = Talk {
			json: false,
			interactive: true,
		};
		let (dir, fake, key) = signed_pack(true);
		let mut asked = Vec::new();

		publish(&args(&key, true), dir.path(), talk, &fake, &mut |question| {
			asked.push(question.to_owned());
			Ok(true)
		})
		.unwrap();

		assert_eq!(asked, ["Publish this release and open the listing pull request?"]);
		let ran = fake.ran.into_inner();
		let release = ran
			.iter()
			.position(|line| line.starts_with("gh release create"))
			.unwrap();
		let fork = ran.iter().position(|line| line.contains("/forks")).unwrap();
		let pull = ran.iter().position(|line| line.starts_with("gh pr create")).unwrap();
		assert!(release < fork && fork < pull, "{ran:?}");
		assert!(ran[pull].contains("--head acme:list-acme-ui-0.1.0"), "{}", ran[pull]);
	}

	/// `git status` of a collection with changes in and around the pack `packs/ui`.
	struct Status;

	impl Programs for Status {
		fn run(&self, _program: &str, _args: &[String], _input: &str) -> anyhow::Result<Ran> {
			let entries = [
				" M packs/ui/pack.toml",
				"R  packs/ui/pieces/new.ts",
				"packs/ui/pieces/old.ts",
				"?? packs/ui/notes.txt",
				"!! packs/ui/dist/",
				"!! packs/ui/.env",
				"!! packs/ui/pieces/card/files/node_modules/x.js",
				"?? packs/ui/pieces/.DS_Store",
			];
			Ok(ok(&(entries.join("\0") + "\0")))
		}
	}

	#[test]
	fn changes_should_count_changed_untracked_and_packed_ignored_files_in_the_pack_only() {
		let dir = tempfile::tempdir().unwrap();
		fs::create_dir(dir.path().join("dist")).unwrap();
		let dir = dir.path().canonicalize().unwrap();

		let changed = changes(&Status, &dir, "packs/ui", &dir.join("dist")).unwrap();

		assert_eq!(
			changed,
			[
				"pack.toml",
				"pieces/new.ts",
				"notes.txt",
				"pieces/card/files/node_modules/x.js"
			]
		);
	}
}
