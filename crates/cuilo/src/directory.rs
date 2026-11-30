//! `cuilo directory check` and `cuilo directory index`: the community directory's CI runs them in a checkout of its
//! repository, to decide whether a listing pull request merges on its own and to build the `index.json` it publishes.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path};
use std::sync::Arc;

use anyhow::{Context as _, anyhow, bail};
use cuilo_core::UserConfig;
use cuilo_core::directory::{
	self, Finding, Index, IndexedPack, LISTINGS_DIR, Listing, ListingChange, ListingId, MAX_LISTING_BYTES, REVIEWED_FILE,
	ReviewedFile, Tier, Verdict, name_clashes, other_file, review_change, review_head,
};
use cuilo_core::model::Digest;
use cuilo_packs::directory::{Skipped, verify_listing};
use cuilo_packs::transport::Fetch;
use cuilo_packs::{Credentials, Library, Resolver, signer_id};
use serde_json::json;

use crate::cli::{DirectoryCheckArgs, DirectoryCommand, DirectoryIndexArgs};
use crate::ui::{Output, printable_line};
use crate::{Exit, FAILED, REJECTED};

/// The most files a checkout may hold, so a pull request cannot make the check walk forever.
const MAX_FILES: usize = 20_000;

/// The host whose API answers organization membership.
const GITHUB_HOST: &str = "github.com";

/// Runs a `directory` command in the checkout at `root`.
pub(crate) fn run(command: &DirectoryCommand, root: &Path, json: bool) -> anyhow::Result<()> {
	let fetch: Arc<dyn Fetch> = Arc::new(cuilo_packs::transport::HttpsFetch::default());
	let credentials = Credentials::new(UserConfig::load()?.auth);
	match command {
		DirectoryCommand::Check(args) => check(args, root, json, &fetch, &credentials),
		DirectoryCommand::Index(args) => index(args, root, json, &fetch, &credentials),
	}
}

/// What `directory check` found in one listing.
struct Checked {
	path: String,
	id: Option<ListingId>,
	/// The versions that verified, newest first.
	versions: Vec<String>,
	findings: Vec<Finding>,
}

/// What `directory check` found: each listing checked, the findings on other files, and the verdict.
struct Checks {
	checked: Vec<Checked>,
	findings: Vec<Finding>,
	verdict: Verdict,
}

/// Runs `directory check`: exits with [`REJECTED`] when a change cannot merge.
fn check(
	args: &DirectoryCheckArgs,
	root: &Path,
	json: bool,
	fetch: &Arc<dyn Fetch>,
	credentials: &Credentials,
) -> anyhow::Result<()> {
	let Checks {
		checked,
		findings,
		verdict,
	} = checks(args, root, fetch, credentials)?;
	if json {
		let mut all: Vec<&Finding> = findings.iter().collect();
		all.extend(checked.iter().flat_map(|one| &one.findings));
		Output::json(&json!({
			"verdict": verdict,
			"listings": checked.iter().map(|one| json!({
				"path": one.path,
				"id": one.id.as_ref().map(ToString::to_string),
				"versions": one.versions,
			})).collect::<Vec<_>>(),
			"findings": all,
		}));
	} else {
		print!("{}", report(&checked, &findings, verdict));
	}
	if verdict == Verdict::Reject {
		return Err(Exit(REJECTED).into());
	}
	Ok(())
}

/// Checks the listings `args` names in the checkout at `root`, downloading with `fetch`.
fn checks(
	args: &DirectoryCheckArgs,
	root: &Path,
	fetch: &Arc<dyn Fetch>,
	credentials: &Credentials,
) -> anyhow::Result<Checks> {
	let head = Tree::read(root)?;
	let base = args.base.as_deref().map(Tree::read).transpose()?;
	let mut findings: Vec<Finding> = args
		.head_repo
		.as_deref()
		.and_then(|repository| review_head(repository, args.author.as_deref()))
		.into_iter()
		.collect();
	let paths: Vec<String> = if args.files.is_empty() {
		match &base {
			Some(base) => {
				let changed = head.changed(base);
				findings.extend(
					changed
						.iter()
						.filter(|path| ListingId::from_path(path).is_none())
						.map(|path| other_file(path)),
				);
				changed
					.into_iter()
					.filter(|path| ListingId::from_path(path).is_some())
					.collect()
			}
			None => head.listings().map(str::to_owned).collect(),
		}
	} else {
		args
			.files
			.iter()
			.map(|file| relative(root, file))
			.collect::<anyhow::Result<_>>()?
	};
	let listings = head.parsed();
	let mut base_listings = base.as_ref().map(Tree::parsed).unwrap_or_default();
	let others: Vec<&Listing> = listings.values().filter_map(|listing| listing.as_ref().ok()).collect();
	let official: Vec<String> = Library::official()?
		.iter()
		.map(|pack| pack.manifest().name.to_string())
		.collect();
	let official: Vec<&str> = official.iter().map(String::as_str).collect();
	let resolver = Resolver::new(root)
		.fetch(fetch.clone())
		.credentials(credentials.clone());
	let member = |owner: &str, login: &str| public_member(&**fetch, credentials, owner, login);
	let mut checked = Vec::new();
	for path in paths {
		let Some(id) = ListingId::from_path(&path) else {
			findings.push(other_file(&path));
			continue;
		};
		let base_listing = base_listings.remove(&path).and_then(Result::ok);
		let head_listing = match listings.get(&path) {
			None => None,
			Some(Ok(listing)) => Some(listing),
			Some(Err(error)) => {
				findings.push(Finding::new(&path, Verdict::Reject, error.message.clone()));
				continue;
			}
		};
		let change = ListingChange {
			path: &path,
			base: base_listing.as_ref(),
			head: head_listing,
		};
		let mut found = if base.is_some() || args.author.is_some() {
			review_change(&change, args.author.as_deref(), &member)
		} else {
			Vec::new()
		};
		let mut versions = Vec::new();
		if let Some(listing) = head_listing {
			found.extend(name_clashes(listing, &others, &official));
			let (verified, problems) = verify(&resolver, listing);
			found.extend(problems);
			versions = verified;
		}
		checked.push(Checked {
			path,
			id: Some(id),
			versions,
			findings: found,
		});
	}
	let verdict = checked
		.iter()
		.flat_map(|one| &one.findings)
		.chain(&findings)
		.map(|finding| finding.verdict)
		.max()
		.unwrap_or(Verdict::Merge);
	Ok(Checks {
		checked,
		findings,
		verdict,
	})
}

/// Fetches and verifies the versions of `listing`, as the index would take them: the versions that verified, newest
/// first, and why the listing cannot merge, if it cannot.
fn verify(resolver: &Resolver, listing: &Listing) -> (Vec<String>, Vec<Finding>) {
	let path = listing.id().path();
	let reject = |message: String| Finding::new(&path, Verdict::Reject, message);
	let (verified, skipped) = match verify_listing(resolver, listing) {
		Ok(found) => found,
		Err(error) => {
			return (
				Vec::new(),
				vec![reject(format!("could not list its versions: {error}"))],
			);
		}
	};
	let mut findings = Vec::new();
	for skip in &skipped {
		let message = skipped_message(skip);
		if skip.transient {
			findings.push(reject(format!("{message}; run the check again later")));
		} else if listing.source.github.is_none() {
			findings.push(reject(message));
		} else if !skip.missing {
			findings.push(Finding::new(
				&path,
				Verdict::Merge,
				format!("{message}; the index leaves it out"),
			));
		}
	}
	let Some(newest) = verified
		.iter()
		.max_by(|a, b| a.pack.manifest().version.cmp(&b.pack.manifest().version))
	else {
		findings.push(reject(
			"no version verified: each must be a tarball signed by `signer`, as `cuilo pack build --sign` and `cuilo pack publish` make it".to_owned(),
		));
		return (Vec::new(), findings);
	};
	for problem in crate::author::pack_problems(&newest.pack) {
		findings.push(reject(format!("{}: {problem}", newest.source)));
	}
	let key_id = signer_id(&listing.signer).unwrap_or_default();
	let pairs: Vec<(cuilo_core::Pack, String)> = verified
		.iter()
		.map(|one| (one.pack.clone(), one.source.clone()))
		.collect();
	let mut versions = Vec::new();
	match IndexedPack::new(listing, Tier::Signed, &key_id, &pairs) {
		Ok(entry) => versions.extend(entry.versions.iter().map(|version| version.version.to_string())),
		Err(error) => findings.push(reject(format!("the directory cannot show it: {error}"))),
	}
	(versions, findings)
}

/// Why a version was left out, for people.
fn skipped_message(skip: &Skipped) -> String {
	format!("`{}`: {}", skip.source, skip.reason)
}

/// What `directory check` prints.
fn report(checked: &[Checked], findings: &[Finding], verdict: Verdict) -> String {
	let mut text = String::new();
	for one in checked {
		let id = one.id.as_ref().map(ToString::to_string).unwrap_or_default();
		if one.versions.is_empty() {
			let _ = writeln!(text, "{}: {id}", one.path);
		} else {
			let _ = writeln!(text, "{}: {id} {} verified", one.path, one.versions.join(", "));
		}
		for finding in &one.findings {
			let _ = writeln!(text, "  {}: {}", finding.verdict, printable_line(&finding.message));
		}
	}
	for finding in findings {
		let _ = writeln!(
			text,
			"{}\n  {}: {}",
			finding.path,
			finding.verdict,
			printable_line(&finding.message)
		);
	}
	let _ = writeln!(
		text,
		"Verdict: {verdict}: {}",
		match verdict {
			Verdict::Merge => "every change passed the automatic checks, so it can merge on its own",
			Verdict::Review => "the changes are valid, and the directory's maintainer reviews them before they merge",
			Verdict::Reject => "a change cannot merge as it is",
		}
	);
	text
}

/// Runs `directory index`: every listing with a verified version, at its tier, as `index.json`. Fails, writing
/// nothing, when a download failed in a way that may pass later, so an outage never empties the published index.
fn index(
	args: &DirectoryIndexArgs,
	root: &Path,
	json: bool,
	fetch: &Arc<dyn Fetch>,
	credentials: &Credentials,
) -> anyhow::Result<()> {
	if let Some(commit) = &args.commit
		&& !(commit.len() == 40 && commit.chars().all(|c| c.is_ascii_hexdigit()))
	{
		bail!("--commit `{}` is not a git commit id", printable_line(commit));
	}
	let Built {
		packs,
		left_out,
		transient,
	} = build(root, fetch, credentials)?;
	for message in &left_out {
		eprintln!("left out {}", printable_line(message));
	}
	if !transient.is_empty() {
		for message in &transient {
			eprintln!("error: {}", printable_line(message));
		}
		eprintln!(
			"The index was not written: some downloads may pass later, and leaving those packs out would drop them from the directory."
		);
		return Err(Exit(FAILED).into());
	}
	let index = Index::new(directory::REPOSITORY, args.commit.clone(), packs);
	let text = index.to_json();
	Index::parse(text.as_bytes()).map_err(|error| anyhow!("the index cuilo built does not read back: {error}"))?;
	match &args.out {
		Some(out) => {
			let out = if out.is_absolute() { out.clone() } else { root.join(out) };
			fs::write(&out, &text).with_context(|| format!("could not write `{}`", out.display()))?;
			if json {
				Output::json(&json!({ "packs": index.packs.len(), "left_out": left_out, "out": out }));
			} else {
				println!("Wrote {} with {} packs", out.display(), index.packs.len());
			}
		}
		None => print!("{text}"),
	}
	Ok(())
}

/// The index's packs, built from the checkout at `root`.
struct Built {
	packs: Vec<IndexedPack>,
	/// Why each listing or version left out is.
	left_out: Vec<String>,
	/// Downloads that failed in a way that may pass later.
	transient: Vec<String>,
}

/// Builds the index's packs from every listing in the checkout at `root`, downloading with `fetch`.
fn build(root: &Path, fetch: &Arc<dyn Fetch>, credentials: &Credentials) -> anyhow::Result<Built> {
	let tree = Tree::read(root)?;
	let reviewed = match fs::read_to_string(root.join(REVIEWED_FILE)) {
		Ok(text) => ReviewedFile::parse(&text)?,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => ReviewedFile::default(),
		Err(error) => return Err(error).with_context(|| format!("could not read `{REVIEWED_FILE}`")),
	};
	let resolver = Resolver::new(root)
		.fetch(fetch.clone())
		.credentials(credentials.clone());
	let parsed = tree.parsed();
	let listings: Vec<&Listing> = parsed.values().filter_map(|listing| listing.as_ref().ok()).collect();
	let official: Vec<String> = Library::official()?
		.iter()
		.map(|pack| pack.manifest().name.to_string())
		.collect();
	let official: Vec<&str> = official.iter().map(String::as_str).collect();
	let mut left_out = Vec::new();
	let mut transient = Vec::new();
	let mut packs = Vec::new();
	for (path, listing) in &parsed {
		let listing = match listing {
			Ok(listing) => listing,
			Err(error) => {
				left_out.push(error.to_string());
				continue;
			}
		};
		if let Some(clash) = name_clashes(listing, &listings, &official).first() {
			left_out.push(format!("`{path}`: {}", clash.message));
			continue;
		}
		let (verified, skipped) = match verify_listing(&resolver, listing) {
			Ok(found) => found,
			Err(error) => {
				transient.push(format!("`{path}`: could not list its versions: {error}"));
				continue;
			}
		};
		for skip in skipped.iter().filter(|skip| !skip.missing) {
			let message = format!("`{path}`: {}", skipped_message(skip));
			if skip.transient {
				transient.push(message);
			} else {
				left_out.push(message);
			}
		}
		let tier = if reviewed.reviewed(listing) {
			Tier::Reviewed
		} else {
			Tier::Signed
		};
		let key_id = signer_id(&listing.signer).unwrap_or_default();
		let pairs: Vec<(cuilo_core::Pack, String)> = verified.into_iter().map(|one| (one.pack, one.source)).collect();
		if pairs.is_empty() {
			left_out.push(format!("`{path}`: no version verified"));
			continue;
		}
		match IndexedPack::new(listing, tier, &key_id, &pairs) {
			Ok(entry) => packs.push(entry),
			Err(error) => left_out.push(format!("`{path}`: {error}")),
		}
	}
	Ok(Built {
		packs,
		left_out,
		transient,
	})
}

/// Whether `login` is a public member of the GitHub organization `owner`, as the GitHub API answers.
fn public_member(fetch: &dyn Fetch, credentials: &Credentials, owner: &str, login: &str) -> bool {
	let headers = credentials.headers(GITHUB_HOST).unwrap_or_default();
	fetch
		.get(
			&format!("https://api.github.com/orgs/{owner}/public_members/{login}"),
			&headers,
		)
		.is_ok()
}

/// `file`, relative to the checkout at `root`, `/`-separated.
fn relative(root: &Path, file: &Path) -> anyhow::Result<String> {
	let full = if file.is_absolute() {
		file.to_path_buf()
	} else {
		root.join(file)
	};
	let inside = full
		.strip_prefix(root)
		.map_err(|_| anyhow!("`{}` is outside the checkout", file.display()))?;
	let parts: Vec<String> = inside
		.components()
		.filter(|component| !matches!(component, Component::CurDir))
		.map(|component| match component {
			Component::Normal(part) => Ok(part.to_string_lossy().into_owned()),
			_ => Err(anyhow!("`{}` is outside the checkout", file.display())),
		})
		.collect::<anyhow::Result<_>>()?;
	Ok(parts.join("/"))
}

/// The files of a checkout, by `/`-separated path, with their hashes; listings keep their text too.
struct Tree {
	files: BTreeMap<String, Digest>,
	listings: BTreeMap<String, Vec<u8>>,
}

impl Tree {
	/// Reads the checkout at `root`, leaving out `.git`; a symlink or a listing too large is an error.
	fn read(root: &Path) -> anyhow::Result<Self> {
		let mut tree = Self {
			files: BTreeMap::new(),
			listings: BTreeMap::new(),
		};
		tree.walk(root, "")?;
		Ok(tree)
	}

	fn walk(&mut self, dir: &Path, prefix: &str) -> anyhow::Result<()> {
		let mut entries: Vec<_> = fs::read_dir(dir)
			.with_context(|| format!("could not read `{}`", dir.display()))?
			.collect::<Result<_, _>>()?;
		entries.sort_by_key(fs::DirEntry::file_name);
		for entry in entries {
			let name = entry.file_name().to_string_lossy().into_owned();
			if prefix.is_empty() && name == ".git" {
				continue;
			}
			let path = format!("{prefix}{name}");
			let kind = entry.file_type()?;
			if kind.is_symlink() {
				bail!("`{path}` is a symlink, which the directory does not take");
			}
			if kind.is_dir() {
				self.walk(&entry.path(), &format!("{path}/"))?;
				continue;
			}
			if self.files.len() >= MAX_FILES {
				bail!("the checkout has more than {MAX_FILES} files");
			}
			let mut bytes = Vec::new();
			let limit = if path.starts_with(&format!("{LISTINGS_DIR}/")) {
				MAX_LISTING_BYTES as u64 + 1
			} else {
				u64::MAX
			};
			fs::File::open(entry.path())?.take(limit).read_to_end(&mut bytes)?;
			self.files.insert(path.clone(), Digest::of(&bytes));
			if path.starts_with(&format!("{LISTINGS_DIR}/")) {
				self.listings.insert(path, bytes);
			}
		}
		Ok(())
	}

	/// The paths of the listings it holds.
	fn listings(&self) -> impl Iterator<Item = &str> {
		self
			.listings
			.keys()
			.map(String::as_str)
			.filter(|path| ListingId::from_path(path).is_some())
	}

	/// Each listing it holds, parsed.
	fn parsed(&self) -> BTreeMap<String, Result<Listing, directory::ListingError>> {
		self
			.listings()
			.map(|path| {
				let text = String::from_utf8_lossy(&self.listings[path]);
				(path.to_owned(), Listing::parse(path, &text))
			})
			.collect()
	}

	/// Every path that `base` lacks, has with other contents, or has and this tree lacks.
	fn changed(&self, base: &Self) -> Vec<String> {
		let mut changed: Vec<String> = self
			.files
			.iter()
			.filter(|(path, digest)| base.files.get(*path) != Some(*digest))
			.map(|(path, _)| path.clone())
			.collect();
		changed.extend(
			base
				.files
				.keys()
				.filter(|path| !self.files.contains_key(*path))
				.cloned(),
		);
		changed.sort();
		changed
	}
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap;
	use std::path::PathBuf;
	use std::sync::Mutex;

	use cuilo_core::Pack;
	use cuilo_packs::transport::{FetchError, Header};
	use cuilo_packs::write_archive;

	use super::*;

	const RELEASES: &str = "https://github.com/acme/packs/releases/download";

	/// Serves files by URL, or an HTTP status for some, and 404 for every other URL.
	#[derive(Debug, Default)]
	struct Served(Mutex<BTreeMap<String, Result<Vec<u8>, u16>>>);

	impl Served {
		fn put(&self, url: &str, answer: Result<Vec<u8>, u16>) {
			self.0.lock().unwrap().insert(url.to_owned(), answer);
		}
	}

	impl Fetch for Served {
		fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
			let answer = self.0.lock().unwrap().get(url).cloned().unwrap_or(Err(404));
			answer.map_err(|status| FetchError {
				url: url.to_owned(),
				reason: format!("the server answered HTTP {status}"),
			})
		}
	}

	struct Key(minisign::KeyPair);

	impl Key {
		fn new() -> Self {
			Self(minisign::KeyPair::generate_unencrypted_keypair().unwrap())
		}

		fn public(&self) -> String {
			self.0.pk.to_base64()
		}
	}

	fn url(name: &str, version: &str) -> String {
		format!("{RELEASES}/v{version}/{name}-{version}.tar.gz")
	}

	/// Serves `name` at `version` as a release tarball signed by `key`.
	fn release(served: &Served, name: &str, version: &str, key: &Key, description: &str) {
		let files = BTreeMap::from([
			(
				"pack.toml".to_owned(),
				format!("schema_version = 1\nname = \"{name}\"\nversion = \"{version}\"\ndescription = \"Cards.\"\nkinds = [\"ui\"]\nlicense = \"MIT\"\n\n[permissions]\nwrite = [\"src/**\"]\n").into_bytes(),
			),
			(
				"pieces/card/piece.toml".to_owned(),
				format!("schema_version = 1\nname = \"card\"\ndescription = \"{description}\"\ntarget = \"src\"\n").into_bytes(),
			),
			("pieces/card/files/card.ts".to_owned(), b"export {};\n".to_vec()),
		]);
		let pack = Pack::from_files(files.clone()).unwrap();
		let message = pack.signed_message();
		let signature = minisign::sign(
			Some(&key.0.pk),
			&key.0.sk,
			message.as_bytes(),
			Some(message.trim_end()),
			None,
		)
		.unwrap()
		.into_string();
		served.put(
			&url(name, version),
			Ok(write_archive(&format!("{name}-{version}"), &files).unwrap()),
		);
		served.put(&format!("{}.minisig", url(name, version)), Ok(signature.into_bytes()));
	}

	/// A listing of `name` in `namespace` with the tarball of `version`, kept by `maintainers`.
	fn listing(namespace: &str, name: &str, version: &str, key: &Key, maintainers: &str) -> String {
		format!(
			"schema_version = 1\nnamespace = \"{namespace}\"\nname = \"{name}\"\ndescription = \"Cards for Svelte.\"\nlicense = \"MIT\"\nmaintainers = [{maintainers}]\nsigner = \"{}\"\n\n[source]\ntarballs = [\"{}\"]\n",
			key.public(),
			url(name, version)
		)
	}

	fn checkout(files: &[(&str, &str)]) -> tempfile::TempDir {
		let dir = tempfile::tempdir().unwrap();
		for (path, text) in files {
			let file = dir.path().join(path);
			fs::create_dir_all(file.parent().unwrap()).unwrap();
			fs::write(file, text).unwrap();
		}
		dir
	}

	fn run_check(head: &Path, base: &Path, author: &str, served: &Arc<Served>) -> Checks {
		run_check_from(head, base, author, None, served)
	}

	fn run_check_from(head: &Path, base: &Path, author: &str, head_repo: Option<&str>, served: &Arc<Served>) -> Checks {
		let args = DirectoryCheckArgs {
			files: Vec::new(),
			base: Some(base.to_path_buf()),
			author: Some(author.to_owned()),
			head_repo: head_repo.map(str::to_owned),
		};
		let fetch: Arc<dyn Fetch> = served.clone();
		checks(&args, head, &fetch, &Credentials::default()).unwrap()
	}

	fn messages(checks: &Checks) -> Vec<(Verdict, String)> {
		checks
			.findings
			.iter()
			.chain(checks.checked.iter().flat_map(|one| &one.findings))
			.map(|finding| (finding.verdict, finding.message.clone()))
			.collect()
	}

	const PATH: &str = "listings/acme/acme-ui.toml";

	#[test]
	fn a_new_listing_from_its_owner_should_merge_and_a_strangers_should_need_review() {
		let served = Arc::new(Served::default());
		let key = Key::new();
		release(&served, "acme-ui", "1.0.0", &key, "A card.");
		let base = checkout(&[("README.md", "# Directory\n")]);
		let head = checkout(&[
			("README.md", "# Directory\n"),
			(PATH, &listing("acme", "acme-ui", "1.0.0", &key, "\"acme\"")),
		]);

		let owner = run_check(head.path(), base.path(), "acme", &served);
		let stranger = run_check(head.path(), base.path(), "mallory", &served);

		assert_eq!(messages(&owner), []);
		assert_eq!(owner.verdict, Verdict::Merge);
		assert_eq!(owner.checked[0].versions, ["1.0.0"]);
		assert_eq!(stranger.verdict, Verdict::Review);
		assert_eq!(messages(&stranger).len(), 2, "{:?}", messages(&stranger));
	}

	#[test]
	fn a_pull_request_from_a_repository_its_author_does_not_own_should_need_review() {
		let served = Arc::new(Served::default());
		let key = Key::new();
		release(&served, "acme-ui", "1.0.0", &key, "A card.");
		let base = checkout(&[]);
		let head = checkout(&[(PATH, &listing("acme", "acme-ui", "1.0.0", &key, "\"acme\""))]);

		let own_fork = run_check_from(head.path(), base.path(), "acme", Some("acme/cuilo-directory"), &served);
		let directory = run_check_from(head.path(), base.path(), "acme", Some(directory::REPOSITORY), &served);
		let foreign = run_check_from(
			head.path(),
			base.path(),
			"acme",
			Some("mallory/cuilo-directory"),
			&served,
		);

		assert_eq!(own_fork.verdict, Verdict::Merge, "{:?}", messages(&own_fork));
		assert_eq!(directory.verdict, Verdict::Merge, "{:?}", messages(&directory));
		assert_eq!(foreign.verdict, Verdict::Review);
		assert_eq!(foreign.findings[0].path, "mallory/cuilo-directory");
	}

	#[test]
	fn a_tarball_another_key_signed_or_with_markup_should_be_refused() {
		let served = Arc::new(Served::default());
		let key = Key::new();
		let other = Key::new();
		release(&served, "acme-ui", "1.0.0", &other, "A card.");
		release(&served, "beta-ui", "1.0.0", &key, "<script>alert(1)</script>");
		let base = checkout(&[]);
		let head = checkout(&[
			(PATH, &listing("acme", "acme-ui", "1.0.0", &key, "\"acme\"")),
			(
				"listings/acme/beta-ui.toml",
				&listing("acme", "beta-ui", "1.0.0", &key, "\"acme\""),
			),
		]);

		let checks = run_check(head.path(), base.path(), "acme", &served);

		assert_eq!(checks.verdict, Verdict::Reject);
		let found = messages(&checks);
		assert!(
			found
				.iter()
				.any(|(_, message)| message.contains("could open an HTML tag")),
			"{found:?}"
		);
		assert!(
			found
				.iter()
				.any(|(_, message)| message.contains("not trusted") || message.contains("not signed")),
			"{found:?}"
		);
	}

	#[test]
	fn a_name_another_listing_has_should_be_refused() {
		let served = Arc::new(Served::default());
		let key = Key::new();
		release(&served, "acme-ui", "1.0.0", &key, "A card.");
		let taken = listing("beta", "acme-ui", "1.0.0", &key, "\"beta\"");
		let base = checkout(&[("listings/beta/acme-ui.toml", &taken)]);
		let head = checkout(&[
			("listings/beta/acme-ui.toml", &taken),
			(PATH, &listing("acme", "acme-ui", "1.0.0", &key, "\"acme\"")),
		]);

		let checks = run_check(head.path(), base.path(), "acme", &served);

		assert_eq!(checks.verdict, Verdict::Reject);
		assert_eq!(checks.checked.len(), 1);
		assert!(
			checks.checked[0].findings[0]
				.message
				.contains("already lists a pack named `acme-ui`")
		);
	}

	#[test]
	fn an_update_from_another_login_with_a_new_key_or_beyond_listings_should_need_review() {
		let served = Arc::new(Served::default());
		let key = Key::new();
		let new_key = Key::new();
		release(&served, "acme-ui", "1.0.0", &key, "A card.");
		let base = checkout(&[(PATH, &listing("acme", "acme-ui", "1.0.0", &key, "\"acme\""))]);
		let added = checkout(&[(
			PATH,
			&listing("acme", "acme-ui", "1.0.0", &key, "\"acme\", \"mallory\""),
		)]);
		let rekeyed = checkout(&[(PATH, &listing("acme", "acme-ui", "1.0.0", &new_key, "\"acme\""))]);
		let workflow = checkout(&[
			(PATH, &listing("acme", "acme-ui", "1.0.0", &key, "\"acme\"")),
			(".github/workflows/check.yml", "on: push\n"),
		]);

		let by_mallory = run_check(added.path(), base.path(), "mallory", &served);
		let by_owner = run_check(added.path(), base.path(), "acme", &served);
		let new_signer = run_check(rekeyed.path(), base.path(), "acme", &served);
		let beyond = run_check(workflow.path(), base.path(), "acme", &served);

		assert_eq!(by_mallory.verdict, Verdict::Review);
		assert!(
			messages(&by_mallory)[0]
				.1
				.starts_with("`mallory` changes it but is not one of its maintainers")
		);
		assert_eq!(by_owner.verdict, Verdict::Merge);
		assert!(
			messages(&new_signer)
				.iter()
				.any(|(verdict, message)| *verdict == Verdict::Review && message.starts_with("it changes `signer`"))
		);
		assert_eq!(beyond.verdict, Verdict::Review);
		assert_eq!(beyond.findings[0].path, ".github/workflows/check.yml");
	}

	fn run_build(root: &Path, served: &Arc<Served>) -> Built {
		let fetch: Arc<dyn Fetch> = served.clone();
		build(root, &fetch, &Credentials::default()).unwrap()
	}

	#[test]
	fn the_index_should_take_tiers_from_reviewed_toml_and_be_the_same_on_every_build() {
		let served = Arc::new(Served::default());
		let key = Key::new();
		release(&served, "acme-ui", "1.0.0", &key, "A card.");
		release(&served, "beta-ui", "1.0.0", &key, "A card.");
		let reviewed = format!(
			"schema_version = 1\n\n[[packs]]\nid = \"acme/acme-ui\"\nsigner = \"{}\"\n",
			key.public()
		);
		let root = checkout(&[
			(PATH, &listing("acme", "acme-ui", "1.0.0", &key, "\"acme\"")),
			(
				"listings/acme/beta-ui.toml",
				&listing("acme", "beta-ui", "1.0.0", &key, "\"acme\""),
			),
			(
				"listings/acme/gone-ui.toml",
				&listing("acme", "gone-ui", "1.0.0", &key, "\"acme\""),
			),
			(REVIEWED_FILE, &reviewed),
		]);

		let first = run_build(root.path(), &served);
		let second = run_build(root.path(), &served);

		let tiers: Vec<(&str, Tier)> = first.packs.iter().map(|pack| (pack.id.as_str(), pack.tier)).collect();
		assert_eq!(
			tiers,
			[("acme/acme-ui", Tier::Reviewed), ("acme/beta-ui", Tier::Signed)]
		);
		assert_eq!(
			Index::new(directory::REPOSITORY, None, first.packs).to_json(),
			Index::new(directory::REPOSITORY, None, second.packs).to_json()
		);
		assert!(
			first.left_out.iter().any(|message| message.contains("gone-ui")),
			"{:?}",
			first.left_out
		);
		assert_eq!(first.transient.len(), 0);
	}

	#[test]
	fn the_index_should_not_be_written_when_a_download_may_pass_later() {
		let served = Arc::new(Served::default());
		let key = Key::new();
		release(&served, "acme-ui", "1.0.0", &key, "A card.");
		served.put(&url("acme-ui", "1.0.0"), Err(503));
		let root = checkout(&[(PATH, &listing("acme", "acme-ui", "1.0.0", &key, "\"acme\""))]);

		let built = run_build(root.path(), &served);

		assert_eq!(built.packs.len(), 0);
		assert_eq!(built.transient.len(), 1, "{:?}", built.transient);
	}

	#[test]
	fn relative_should_keep_listing_paths_inside_the_checkout() {
		let root = PathBuf::from("/repo");

		assert_eq!(
			relative(&root, Path::new("listings/acme/ui.toml")).unwrap(),
			"listings/acme/ui.toml"
		);
		assert_eq!(
			relative(&root, Path::new("/repo/./listings/a.toml")).unwrap(),
			"listings/a.toml"
		);
		assert!(relative(&root, Path::new("../x.toml")).is_err());
		assert!(relative(&root, Path::new("/elsewhere/x.toml")).is_err());
	}
}
