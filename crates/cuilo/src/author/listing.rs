//! `pack publish --list`: the pull request that lists a release in the community directory, opened with `gh` from a
//! fork of the directory after `pack publish` shows exactly what it will do.

use std::fmt::Write as _;

use anyhow::{Context as _, anyhow, bail, ensure};
use cuilo_core::directory::{self, LISTING_SCHEMA_VERSION, Listing, ListingId, ListingSource};
use cuilo_core::{Pack, brand};
use serde_json::{Value, json};

use super::programs::{Programs, command_line};
use crate::ui::{printable, printable_line};

/// The repository that holds the community directory's listings.
pub(super) const DIRECTORY: &str = directory::REPOSITORY;

/// The directory's branch that pull requests go to.
const BASE: &str = "main";

/// What a listing pull request does to the listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Change {
	/// Adds a new listing.
	New,
	/// Changes the listing.
	Updated,
	/// Leaves it as it is: its repository's tags already reach the new version.
	Unchanged,
}

/// The listing change `pack publish --list` proposes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Proposal {
	/// The listing's id.
	pub(super) id: ListingId,
	/// The listing as proposed.
	pub(super) listing: Listing,
	/// The listing file as proposed.
	pub(super) text: String,
	/// What it changes.
	pub(super) change: Change,
	/// The GitHub login `gh` is signed in as.
	pub(super) login: String,
	/// What the directory's maintainer will review, if anything.
	pub(super) notes: Vec<String>,
}

/// The listing of `pack`, released from `repository` at `folder` with its tarball at `source` and signed by `signer`:
/// a new one, or the directory's current listing with the release added, read with `gh`.
pub(super) fn propose(
	programs: &dyn Programs,
	pack: &Pack,
	repository: &str,
	folder: &str,
	source: &str,
	signer: &str,
) -> anyhow::Result<Proposal> {
	let manifest = pack.manifest();
	let login = gh(programs, &["api", "user", "--jq", ".login"], "")?.trim().to_owned();
	ensure!(
		!login.is_empty() && login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
		"`gh api user` did not give a GitHub login"
	);
	let owner = repository.split('/').next().unwrap_or_default();
	let id: ListingId = format!("{}/{}", owner.to_ascii_lowercase(), manifest.name)
		.parse()
		.map_err(|_| anyhow!("`{owner}` cannot be a directory namespace"))?;
	let path = id.path();
	let current = current(programs, &path)?;
	let license = manifest
		.license
		.clone()
		.ok_or_else(|| anyhow!("`pack.toml` has no `license`, which a listing needs"))?;
	let github_source = ListingSource {
		github: Some(repository.to_owned()),
		folder: (!folder.is_empty()).then(|| folder.to_owned()),
		tarballs: Vec::new(),
	};
	let mut notes = Vec::new();
	let (listing, change) = match current {
		None => {
			let description = manifest
				.description
				.as_deref()
				.map(str::trim)
				.filter(|description| !description.is_empty())
				.ok_or_else(|| {
					anyhow!("`pack.toml` has no `description`, which a listing needs; add one line about the pack")
				})?;
			let listing = Listing {
				schema_version: LISTING_SCHEMA_VERSION,
				namespace: id.namespace.clone(),
				name: id.name.clone(),
				description: description.to_owned(),
				homepage: Some(format!("https://github.com/{repository}")),
				license,
				maintainers: vec![login.clone()],
				signer: signer.to_owned(),
				source: github_source,
			};
			if !login.eq_ignore_ascii_case(owner) {
				notes.push(format!(
					"you are signed in as `{login}`, not `{owner}`: the directory merges it on its own only when `{login}` is a public member of `{owner}`, else its maintainer reviews it"
				));
			}
			(listing, Change::New)
		}
		Some(current) => {
			let mut listing = current.clone();
			listing.license = license;
			signer.clone_into(&mut listing.signer);
			if listing.source.tarballs.is_empty() {
				listing.source = github_source;
			} else if !listing.source.tarballs.iter().any(|url| url == source) {
				listing.source.tarballs.push(source.to_owned());
			}
			if !current.maintained_by(&login) {
				notes.push(format!(
					"`{login}` is not one of its maintainers ({}), so the directory's maintainer reviews the change",
					current.maintainers.join(", ")
				));
			}
			if current.signer != signer {
				notes.push(
					"the build is signed with another key than the listing's `signer`; a new key needs the directory maintainer's review"
						.to_owned(),
				);
			}
			let change = if listing == current {
				Change::Unchanged
			} else {
				Change::Updated
			};
			(listing, change)
		}
	};
	let text = format!(
		"#:schema {}\n{}",
		brand::schema_url("listing.schema.json"),
		toml::to_string(&listing).context("could not write the listing")?
	);
	Listing::parse(&path, &text).map_err(|error| anyhow!("the listing would be refused: {}", error.message))?;
	Ok(Proposal {
		id,
		listing,
		text,
		change,
		login,
		notes,
	})
}

/// The directory's listing at `path` on its `main` branch; `None` when it has none.
fn current(programs: &dyn Programs, path: &str) -> anyhow::Result<Option<Listing>> {
	let args = [
		"api",
		"-H",
		"Accept: application/vnd.github.raw+json",
		&format!("repos/{DIRECTORY}/contents/{path}?ref={BASE}"),
	]
	.map(str::to_owned);
	let ran = programs.run("gh", &args, "")?;
	if !ran.success {
		if ran.stderr.contains("404") || ran.stderr.contains("Not Found") {
			return Ok(None);
		}
		bail!("could not read `{path}` from {DIRECTORY}: {}", ran.stderr.trim());
	}
	Listing::parse(path, &ran.stdout)
		.map(Some)
		.map_err(|error| anyhow!("the directory's `{path}` is invalid: {}", error.message))
}

/// What `pack publish --list` shows before it asks.
pub(super) fn plan(proposal: &Proposal, version: &str) -> String {
	let (head, branch) = head(proposal, version);
	let mut text = match proposal.change {
		Change::Unchanged => format!(
			"`{}` is already listed in the community directory ({DIRECTORY}), and its tags reach {version}; no pull request is needed.\n",
			proposal.id
		),
		change => {
			let verb = if change == Change::New { "adds" } else { "changes" };
			let mut text = format!(
				"Then it opens a pull request on {DIRECTORY} that {verb} `{}`, from the branch `{branch}` of `{head}`:\n",
				proposal.id.path()
			);
			for line in proposal.text.lines() {
				let _ = writeln!(text, "  {}", printable(line));
			}
			text
		}
	};
	for note in &proposal.notes {
		let _ = writeln!(text, "  note: {}", printable_line(note));
	}
	text
}

/// Opens the pull request `proposal` describes for `version`, from a fork of the directory unless `gh` is signed in
/// as its owner, and returns its URL.
pub(super) fn open(
	programs: &dyn Programs,
	proposal: &Proposal,
	version: &str,
	release: &str,
) -> anyhow::Result<String> {
	let (head, branch) = head(proposal, version);
	if head != DIRECTORY {
		let fork = gh(
			programs,
			&[
				"api",
				"--method",
				"POST",
				&format!("repos/{DIRECTORY}/forks"),
				"--jq",
				".full_name",
			],
			"",
		)?;
		ensure!(
			fork.trim().eq_ignore_ascii_case(&head),
			"`gh` forked the directory as `{}`, not `{head}`",
			fork.trim()
		);
	}
	let base = gh(
		programs,
		&[
			"api",
			&format!("repos/{DIRECTORY}/git/ref/heads/{BASE}"),
			"--jq",
			".object.sha",
		],
		"",
	)?;
	let base = base.trim();
	ensure!(
		base.len() == 40 && base.chars().all(|c| c.is_ascii_hexdigit()),
		"`gh api` did not give the commit of {DIRECTORY}'s `{BASE}`"
	);
	let new_ref = [format!("ref=refs/heads/{branch}"), format!("sha={base}")];
	gh(
		programs,
		&[
			"api",
			"--method",
			"POST",
			&format!("repos/{head}/git/refs"),
			"-f",
			&new_ref[0],
			"-f",
			&new_ref[1],
		],
		"",
	)?;
	commit_listing(programs, proposal, &head, &branch, version)?;
	pull_request(programs, proposal, &head, &branch, version, release)
}

/// Commits the listing `proposal` proposes to `branch` of the repository `head`.
fn commit_listing(
	programs: &dyn Programs,
	proposal: &Proposal,
	head: &str,
	branch: &str,
	version: &str,
) -> anyhow::Result<()> {
	let path = proposal.id.path();
	let mut body = json!({
		"message": format!("List {} {version}", proposal.id),
		"content": base64(proposal.text.as_bytes()),
		"branch": branch,
	});
	if proposal.change == Change::Updated {
		let sha = gh(
			programs,
			&[
				"api",
				&format!("repos/{head}/contents/{path}?ref={branch}"),
				"--jq",
				".sha",
			],
			"",
		)?;
		body["sha"] = Value::String(sha.trim().to_owned());
	}
	let contents = format!("repos/{head}/contents/{path}");
	gh(
		programs,
		&[
			"api",
			"--method",
			"PUT",
			&contents,
			"--input",
			"-",
			"--jq",
			".commit.sha",
		],
		&body.to_string(),
	)?;
	Ok(())
}

/// Opens the pull request from `branch` of `head` for `version`, released at `release`, and gives its URL.
fn pull_request(
	programs: &dyn Programs,
	proposal: &Proposal,
	head: &str,
	branch: &str,
	version: &str,
	release: &str,
) -> anyhow::Result<String> {
	let head_ref = if head == DIRECTORY {
		branch.to_owned()
	} else {
		format!("{}:{branch}", proposal.login)
	};
	let title = format!("List {} {version}", proposal.id);
	let mut notes = format!(
		"Lists `{}` {version}, released at {release}.\n\nOpened by `cuilo pack publish --list`. The directory's CI checks that every version is signed by the listing's `signer` and loads as a pack; see https://cuilo.dev/packs/directory/.\n",
		proposal.id
	);
	for note in &proposal.notes {
		let _ = write!(notes, "\n- {note}");
	}
	let args = [
		"pr",
		"create",
		"--repo",
		DIRECTORY,
		"--base",
		BASE,
		"--head",
		&head_ref,
		"--title",
		&title,
		"--body-file",
		"-",
	];
	let url = gh(programs, &args, &notes)?;
	url
		.lines()
		.map(str::trim)
		.find(|line| line.starts_with("https://"))
		.map(str::to_owned)
		.ok_or_else(|| anyhow!("`gh pr create` printed no pull request URL"))
}

/// The repository and branch the pull request comes from: `<login>/cuilo-directory`, or the directory itself for its
/// owner, and `list-<name>-<version>`.
fn head(proposal: &Proposal, version: &str) -> (String, String) {
	let (owner, name) = DIRECTORY.split_once('/').unwrap_or((DIRECTORY, ""));
	let repository = if proposal.login.eq_ignore_ascii_case(owner) {
		DIRECTORY.to_owned()
	} else {
		format!("{}/{name}", proposal.login)
	};
	(repository, format!("list-{}-{version}", proposal.id.name))
}

/// Runs `gh args` with `input` and gives what it printed; an error with its message unless it succeeds.
pub(super) fn gh(programs: &dyn Programs, args: &[&str], input: &str) -> anyhow::Result<String> {
	let args: Vec<String> = args.iter().map(ToString::to_string).collect();
	let ran = programs.run("gh", &args, input)?;
	ensure!(
		ran.success,
		"`{}` failed: {}",
		command_line("gh", &args),
		ran.stderr.trim()
	);
	Ok(ran.stdout)
}

/// Standard base64 with padding, as the GitHub contents API takes file contents.
pub(super) fn base64(bytes: &[u8]) -> String {
	const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
	let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
	for chunk in bytes.chunks(3) {
		let group = chunk.iter().enumerate().fold(0_u32, |group, (index, byte)| {
			group | u32::from(*byte) << (16 - 8 * index)
		});
		for index in 0..4 {
			if index <= chunk.len() {
				text.push(char::from(ALPHABET[(group >> (18 - 6 * index) & 0x3F) as usize]));
			} else {
				text.push('=');
			}
		}
	}
	text
}

#[cfg(test)]
mod tests {
	use std::cell::RefCell;
	use std::collections::BTreeMap;

	use super::super::programs::Ran;
	use super::*;

	const KEY: &str = "4f16435ded533568bcd1c9a8e0f7d2b6a3c5e4f1029384756afbecd1203948a7";
	const SOURCE: &str = "https://github.com/acme/packs/releases/download/v1.2.0/acme-ui-1.2.0.tar.gz";

	fn pack() -> Pack {
		let files = BTreeMap::from([(
			"pack.toml".to_owned(),
			b"schema_version = 1\nname = \"acme-ui\"\nversion = \"1.2.0\"\ndescription = \"Cards.\"\nkinds = [\"ui\"]\nlicense = \"MIT\"\n".to_vec(),
		)]);
		Pack::from_files(files).unwrap()
	}

	/// `gh`, signed in as `login`, with `listing` on the directory's `main`; records each command and its input.
	struct Gh {
		login: &'static str,
		listing: Option<String>,
		ran: RefCell<Vec<(String, String)>>,
	}

	impl Programs for Gh {
		fn run(&self, program: &str, args: &[String], input: &str) -> anyhow::Result<Ran> {
			let line = command_line(program, args);
			self.ran.borrow_mut().push((line.clone(), input.to_owned()));
			let ok = |stdout: &str| Ran {
				success: true,
				stdout: stdout.to_owned(),
				stderr: String::new(),
			};
			Ok(if line == "gh api user --jq .login" {
				ok(&format!("{}\n", self.login))
			} else if line.contains("/contents/listings/acme/acme-ui.toml?ref=main") {
				match &self.listing {
					Some(text) => ok(text),
					None => Ran {
						success: false,
						stdout: String::new(),
						stderr: "gh: Not Found (HTTP 404)".to_owned(),
					},
				}
			} else if line.contains("/forks") {
				ok(&format!("{}/cuilo-directory\n", self.login))
			} else if line.contains("git/ref/heads/main") {
				ok(&format!("{}\n", "a".repeat(40)))
			} else if line.contains("?ref=list-") {
				ok("b1\n")
			} else if line.starts_with("gh pr create") {
				ok("https://github.com/TuentyFaiv/cuilo-directory/pull/7\n")
			} else {
				ok("")
			})
		}
	}

	fn gh_as(login: &'static str, listing: Option<String>) -> Gh {
		Gh {
			login,
			listing,
			ran: RefCell::new(Vec::new()),
		}
	}

	#[test]
	fn a_new_listing_should_come_from_a_fork_with_the_release_and_the_key() {
		let gh = gh_as("acme-dev", None);

		let proposal = propose(&gh, &pack(), "acme/packs", "packs/ui", SOURCE, KEY).unwrap();
		let url = open(&gh, &proposal, "1.2.0", SOURCE).unwrap();

		assert_eq!(proposal.change, Change::New);
		assert_eq!(proposal.listing.maintainers, ["acme-dev"]);
		assert_eq!(proposal.listing.source.github.as_deref(), Some("acme/packs"));
		assert_eq!(proposal.listing.source.folder.as_deref(), Some("packs/ui"));
		assert!(proposal.notes[0].contains("not `acme`"), "{:?}", proposal.notes);
		assert_eq!(url, "https://github.com/TuentyFaiv/cuilo-directory/pull/7");
		let ran = gh.ran.into_inner();
		let lines: Vec<&str> = ran.iter().map(|(line, _)| line.as_str()).collect();
		assert_eq!(
			lines,
			[
				"gh api user --jq .login",
				"gh api -H \"Accept: application/vnd.github.raw+json\" repos/TuentyFaiv/cuilo-directory/contents/listings/acme/acme-ui.toml?ref=main",
				"gh api --method POST repos/TuentyFaiv/cuilo-directory/forks --jq .full_name",
				"gh api repos/TuentyFaiv/cuilo-directory/git/ref/heads/main --jq .object.sha",
				&format!(
					"gh api --method POST repos/acme-dev/cuilo-directory/git/refs -f ref=refs/heads/list-acme-ui-1.2.0 -f sha={}",
					"a".repeat(40)
				),
				"gh api --method PUT repos/acme-dev/cuilo-directory/contents/listings/acme/acme-ui.toml --input - --jq .commit.sha",
				"gh pr create --repo TuentyFaiv/cuilo-directory --base main --head acme-dev:list-acme-ui-1.2.0 --title \"List acme/acme-ui 1.2.0\" --body-file -",
			]
		);
		let put: Value = serde_json::from_str(&ran[5].1).unwrap();
		assert_eq!(put["content"], base64(proposal.text.as_bytes()));
		assert!(put.get("sha").is_none());
		assert!(
			proposal.text.contains(&format!("signer = \"{KEY}\"")),
			"{}",
			proposal.text
		);
		assert!(ran[6].1.contains(SOURCE));
	}

	#[test]
	fn a_listing_of_tarballs_should_get_the_new_tarball_and_keep_its_maintainers() {
		let listed = format!(
			"schema_version = 1\nnamespace = \"acme\"\nname = \"acme-ui\"\ndescription = \"Cards for Svelte.\"\nlicense = \"MIT\"\nmaintainers = [\"acme-dev\", \"jdoe\"]\nsigner = \"{KEY}\"\n\n[source]\ntarballs = [\"https://github.com/acme/packs/releases/download/v1.1.0/acme-ui-1.1.0.tar.gz\"]\n"
		);
		let gh = gh_as("jdoe", Some(listed));

		let proposal = propose(&gh, &pack(), "acme/packs", "", SOURCE, KEY).unwrap();
		open(&gh, &proposal, "1.2.0", SOURCE).unwrap();

		assert_eq!(proposal.change, Change::Updated);
		assert_eq!(proposal.listing.maintainers, ["acme-dev", "jdoe"]);
		assert_eq!(proposal.listing.source.tarballs.len(), 2);
		assert_eq!(proposal.listing.description, "Cards for Svelte.");
		assert!(proposal.notes.is_empty(), "{:?}", proposal.notes);
		let ran = gh.ran.into_inner();
		let put = ran.iter().find(|(line, _)| line.contains("--method PUT")).unwrap();
		let body: Value = serde_json::from_str(&put.1).unwrap();
		assert_eq!(body["sha"], "b1");
	}

	#[test]
	fn a_listing_of_the_same_repository_should_need_no_pull_request_but_a_new_key_should_say_it_needs_review() {
		let listed = |key: &str| {
			format!(
				"schema_version = 1\nnamespace = \"acme\"\nname = \"acme-ui\"\ndescription = \"Cards.\"\nhomepage = \"https://github.com/acme/packs\"\nlicense = \"MIT\"\nmaintainers = [\"acme\"]\nsigner = \"{key}\"\n\n[source]\ngithub = \"acme/packs\"\n"
			)
		};
		let same = propose(
			&gh_as("acme", Some(listed(KEY))),
			&pack(),
			"acme/packs",
			"",
			SOURCE,
			KEY,
		)
		.unwrap();
		let rekeyed = propose(
			&gh_as(
				"acme",
				Some(listed(
					"9d3c2b1a0f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a392817061f2e",
				)),
			),
			&pack(),
			"acme/packs",
			"",
			SOURCE,
			KEY,
		)
		.unwrap();

		assert_eq!(same.change, Change::Unchanged);
		assert!(plan(&same, "1.2.0").contains("no pull request is needed"));
		assert_eq!(rekeyed.change, Change::Updated);
		assert!(rekeyed.notes[0].contains("needs the directory maintainer's review"));
		assert_eq!(
			head(&rekeyed, "1.2.0"),
			("acme/cuilo-directory".to_owned(), "list-acme-ui-1.2.0".to_owned())
		);
		let maintainer = Proposal {
			login: "TuentyFaiv".to_owned(),
			..rekeyed
		};
		assert_eq!(head(&maintainer, "1.2.0").0, DIRECTORY);
	}

	#[test]
	fn base64_should_pad_like_the_standard_alphabet() {
		assert_eq!(base64(b""), "");
		assert_eq!(base64(b"f"), "Zg==");
		assert_eq!(base64(b"fo"), "Zm8=");
		assert_eq!(base64(b"foo"), "Zm9v");
		assert_eq!(
			base64("schema_version = 1\n".as_bytes()),
			"c2NoZW1hX3ZlcnNpb24gPSAxCg=="
		);
	}
}
