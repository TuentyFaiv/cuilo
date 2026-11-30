//! `pack propose`: the edits a project made to the files of generated pieces, mapped onto the templates of the pack
//! version it pinned and written as a patch; with `--pr`, opened as a pull request on the pack's GitHub repository
//! with `gh`, from a fork, after a check that upstream still has the pinned templates and a look at the patch.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;

use anyhow::{Context as _, anyhow, ensure};
use cuilo_core::brand;
use cuilo_core::directory::ListingSource;
use cuilo_core::engine::{Proposal, RemoveTarget, TemplateChange};
use cuilo_core::model::Digest;
use cuilo_packs::PackSpec;
use serde_json::{Value, json};

use super::listing::{base64, gh};
use super::programs::{Programs, System, github_repository};
use super::{Talk, absolute, shown};
use crate::cli::ProposeArgs;
use crate::context::Context;
use crate::ui::{Output, confirm, printable, printable_line};
use crate::{Exit, FAILED, USAGE};

/// The question `--pr` asks in a terminal.
const QUESTION: &str = "Open this pull request?";

/// Where a pull request for a pack's templates goes: a GitHub repository, and the folders the pack may be in there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Upstream {
	/// `owner/name`.
	pub(super) repository: String,
	/// The folders the pack may be in, the first that holds a `pack.toml` winning; `""` for the repository's root.
	pub(super) folders: Vec<String>,
}

/// A template upstream no longer has as the project pinned it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LeftOut {
	/// Its path in the pack's folder.
	pub(super) path: String,
	/// Why.
	pub(super) reason: String,
}

/// What `--pr` came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
	/// The pull request is open.
	Opened {
		/// Its URL.
		url: String,
		/// The repository it targets.
		repository: String,
		/// The pack's folder there.
		folder: String,
		/// The branch it comes from, in `head`.
		branch: String,
		/// The repository the branch is in: a fork, or the target itself.
		head: String,
		/// The templates it changes.
		templates: Vec<String>,
		/// The templates it leaves out.
		left_out: Vec<LeftOut>,
	},
	/// The user said no.
	Declined(Vec<LeftOut>),
	/// Without a terminal, `--yes` is needed.
	NeedsYes(Vec<LeftOut>),
	/// It cannot be opened.
	Refused {
		/// Why.
		reason: String,
		/// The templates left out, if that is why.
		left_out: Vec<LeftOut>,
	},
}

/// Runs `pack propose`.
pub(crate) fn command(context: &Context, args: &ProposeArgs, talk: Talk) -> anyhow::Result<()> {
	let target = match (&args.pack, &args.target) {
		(Some(pack), _) => RemoveTarget::Pack(pack),
		(None, target) => RemoveTarget::Piece {
			piece: target.as_deref().unwrap_or_default(),
			name: args.name.as_deref(),
		},
	};
	let proposal = context.engine.propose(target, &context.library)?;
	if proposal.is_empty() {
		if talk.json {
			let mut report = serde_json::to_value(&proposal)?;
			report["patch"] = Value::Null;
			Output::json(&report);
		} else {
			println!(
				"Nothing to propose: the files of {} are as cuilo generated them.",
				printable_line(&proposal.named())
			);
			warn(&proposal);
		}
		return Ok(());
	}
	let written = if proposal.patchable() {
		let text = proposal.patch();
		Some(match &args.out {
			Some(out) => {
				let file = absolute(&context.root, out);
				fs::write(&file, &text).with_context(|| format!("could not write `{}`", file.display()))?;
				file
			}
			None => context
				.engine
				.save_proposal(&proposal.file_name(), &text)?
				.under(&context.root),
		})
	} else {
		None
	};
	let shown_path = written.map(|written| shown(&context.root, &written));
	if !talk.json {
		print!("{}", summary(&proposal, shown_path.as_deref()));
		warn(&proposal);
	}
	let outcome = args.pr.then(|| {
		let pinned = context
			.engine
			.lockfile()
			.ok()
			.and_then(|lock| lock.pack(&proposal.pack).map(|record| record.digest));
		let mut listed = |url: &str, at: Digest| listed_source(context, url, at);
		match upstream(&proposal, pinned, &context.engine.config().sources, &mut listed) {
			Ok(upstream) => {
				pull_request(&System, &proposal, &upstream, talk, args.yes, &mut confirm).unwrap_or_else(|error| {
					Outcome::Refused {
						reason: format!("{error:#}"),
						left_out: Vec::new(),
					}
				})
			}
			Err(reason) => Outcome::Refused {
				reason,
				left_out: Vec::new(),
			},
		}
	});
	finish(talk, &proposal, shown_path.as_deref(), outcome.as_ref())
}

/// Prints the notes of `proposal` on stderr, as warnings.
fn warn(proposal: &Proposal) {
	for note in &proposal.notes {
		eprintln!("warning: {}", printable_line(&note.message));
	}
}

/// Reports the proposal written to `path`, or to no patch, and what `--pr` came to, and ends with the exit code it
/// calls for.
fn finish(talk: Talk, proposal: &Proposal, path: Option<&str>, outcome: Option<&Outcome>) -> anyhow::Result<()> {
	let code = match outcome {
		None | Some(Outcome::Opened { .. } | Outcome::Declined(_)) => None,
		Some(Outcome::NeedsYes(_)) => Some(USAGE),
		Some(Outcome::Refused { .. }) => Some(FAILED),
	};
	if talk.json {
		let mut report = serde_json::to_value(proposal)?;
		report["patch"] = json!(path);
		if let Some(outcome) = outcome {
			report["pull_request"] = outcome_json(outcome);
		}
		Output::json(&report);
	} else if let Some(outcome) = outcome {
		let patch_at = |lead: &str| {
			path
				.map(|path| format!("{lead}the patch is at {path}"))
				.unwrap_or_default()
		};
		match outcome {
			Outcome::Opened { url, .. } => println!("Opened the pull request: {}", printable_line(url)),
			Outcome::Declined(_) => println!("No pull request was opened{}.", patch_at("; ")),
			Outcome::NeedsYes(_) => {
				eprintln!(
					"No pull request was opened; pass --yes to open it without asking.{}",
					path.map(|path| format!(" The patch is at {path}.")).unwrap_or_default()
				);
			}
			Outcome::Refused { reason, .. } => {
				eprintln!(
					"error: cannot open a pull request: {}{}",
					printable_line(reason),
					patch_at("; ")
				);
			}
		}
	}
	code.map_or(Ok(()), |code| Err(Exit(code).into()))
}

/// `outcome` as `--json` reports it.
fn outcome_json(outcome: &Outcome) -> Value {
	let left = |left_out: &[LeftOut]| -> Vec<Value> {
		left_out
			.iter()
			.map(|left| json!({ "path": left.path, "reason": left.reason }))
			.collect()
	};
	match outcome {
		Outcome::Opened {
			url,
			repository,
			folder,
			branch,
			head,
			templates,
			left_out,
		} => json!({
			"url": url,
			"repository": repository,
			"folder": folder,
			"branch": branch,
			"head": head,
			"templates": templates,
			"left_out": left(left_out),
		}),
		Outcome::Declined(left_out) => json!({ "url": null, "error": "declined", "left_out": left(left_out) }),
		Outcome::NeedsYes(left_out) => {
			json!({ "url": null, "error": "pass --yes to open the pull request", "left_out": left(left_out) })
		}
		Outcome::Refused { reason, left_out } => json!({ "url": null, "error": reason, "left_out": left(left_out) }),
	}
}

/// What `pack propose` prints: where the patch is, or that there is none, and what it holds, needs a hand edit and
/// leaves out.
fn summary(proposal: &Proposal, path: Option<&str>) -> String {
	let from = format!(
		"{} {}{}",
		proposal.pack,
		proposal.version,
		proposal
			.source
			.as_deref()
			.map(|source| format!(" ({})", printable_line(source)))
			.unwrap_or_default()
	);
	let named = printable_line(&proposal.named());
	let mut text = match path {
		Some(path) => format!("Wrote {path}: your edits to {named}, on the templates of {from}.\n"),
		None => format!("Wrote no patch: cuilo cannot propose your edits to {named}, from {from}.\n"),
	};
	if !proposal.templates.is_empty() {
		text.push_str("Mapped, each rendered back to your lines with the piece's inputs:\n");
	}
	for template in &proposal.templates {
		let _ = writeln!(text, "  {}", printable_line(&template.path));
		for hunk in &template.hunks {
			let substituted: Vec<String> = hunk
				.substitutions
				.iter()
				.map(|each| format!("`{}` → `{}` ({})", each.value, each.example, each.input))
				.collect();
			let _ = writeln!(
				text,
				"    {}:{}{}",
				hunk.file,
				hunk.line,
				if substituted.is_empty() {
					String::new()
				} else {
					format!(", {}", printable_line(&substituted.join(", ")))
				}
			);
		}
	}
	if !proposal.hand_edits.is_empty() {
		text.push_str("Needs a hand edit, not in the patch:\n");
	}
	for edit in &proposal.hand_edits {
		let _ = writeln!(
			text,
			"  {}:{} ({}): {}",
			edit.file,
			edit.line,
			printable_line(&edit.template),
			printable_line(&edit.reason)
		);
		for line in edit.diff.lines() {
			let _ = writeln!(text, "    {}", printable(line));
		}
	}
	if !proposal.skipped.is_empty() {
		text.push_str("Not proposed:\n");
	}
	for skipped in &proposal.skipped {
		let _ = writeln!(text, "  {}: {}", skipped.file, printable_line(&skipped.reason));
	}
	if !proposal.templates.is_empty() {
		text
			.push_str("The patch's paths are in the pack's folder, where `pack.toml` is; apply it there with `git apply`.\n");
	}
	text
}

/// The source the community directory lists the tarball at `url` with, when it lists that tarball with `digest`;
/// `Err` when the directory cannot be read.
fn listed_source(context: &Context, url: &str, digest: Digest) -> Result<Option<ListingSource>, String> {
	let index = context
		.resolver()
		.and_then(|resolver| Ok(resolver.directory_index()?))
		.map_err(|error| format!("cuilo could not read the community directory to find its repository: {error:#}"))?;
	Ok(
		index
			.packs
			.iter()
			.find(|pack| {
				pack
					.versions
					.iter()
					.any(|version| version.source == url && version.digest == digest)
			})
			.map(|pack| pack.source.clone()),
	)
}

/// Gives the source the community directory lists a tarball with, by its URL and digest.
pub(super) type Listed<'a> = dyn FnMut(&str, Digest) -> Result<Option<ListingSource>, String> + 'a;

/// Where a pull request for the templates of `proposal`'s pack goes, by the source cuilo loaded it from, never by
/// the one `cuilo.lock` records: its GitHub repository and folder. `digest` is the pinned pack's, `namespaces` the
/// project's `sources`, and `listed` gives the directory's source for a tarball it lists. `Err` says why there is
/// none, as when `cuilo.lock` records another source, which an edited lockfile would.
pub(super) fn upstream(
	proposal: &Proposal,
	digest: Option<Digest>,
	namespaces: &BTreeMap<String, String>,
	listed: &mut Listed<'_>,
) -> Result<Upstream, String> {
	if let Some(mismatch) = proposal.source_mismatch() {
		return Err(format!(
			"{mismatch}; cuilo.lock may have been edited, so no pull request was opened"
		));
	}
	let pack = &proposal.pack;
	let Some(source) = proposal.source.as_deref() else {
		return Err(format!(
			"`{pack}` was loaded from a folder by its absolute path, not from a GitHub repository; send the patch to its maintainers"
		));
	};
	let spec: PackSpec = source
		.parse()
		.map_err(|_| format!("cuilo cannot read the source `{source}` that `{pack}` was loaded from"))?;
	match spec {
		PackSpec::Official(name) => Ok(Upstream {
			repository: brand::REPOSITORY.to_owned(),
			folders: vec![format!("packs/{name}")],
		}),
		PackSpec::GitHub { owner, repo, dir, .. } => Ok(Upstream {
			repository: format!("{owner}/{repo}"),
			folders: vec![dir.unwrap_or_default()],
		}),
		PackSpec::Alias {
			namespace,
			pack: member,
			..
		} => {
			let target = namespaces
				.get(&namespace)
				.ok_or_else(|| format!("the project's `sources` no longer has the namespace `{namespace}`"))?;
			let repository = target
				.strip_suffix("@*")
				.map_or_else(|| target.clone(), |at| format!("{at}@0"));
			match repository.parse::<PackSpec>() {
				Ok(PackSpec::GitHub { owner, repo, dir, .. }) => {
					let dir = dir.unwrap_or_default();
					Ok(Upstream {
						repository: format!("{owner}/{repo}"),
						folders: vec![joined(&dir, &format!("packs/{member}")), dir],
					})
				}
				_ => Err(format!(
					"its namespace `{namespace}` points to `{target}`, not to a `gh:` repository, so `gh` cannot open a pull request there; send the patch to its maintainers"
				)),
			}
		}
		PackSpec::Tarball(url) => {
			let listed = match digest {
				Some(digest) => listed(&url, digest)?,
				None => None,
			};
			match listed {
				Some(ListingSource {
					github: Some(repository),
					folder,
					..
				}) => Ok(Upstream {
					repository,
					folders: vec![folder.unwrap_or_default()],
				}),
				Some(_) => Err(format!(
					"the community directory lists `{pack}` by its tarballs, not by a GitHub repository; send the patch to its maintainers"
				)),
				None => Err(format!(
					"`{pack}` comes from the tarball `{url}`, not from a GitHub repository; send the patch to its maintainers"
				)),
			}
		}
		PackSpec::Path(_) => Err(format!(
			"`{pack}` comes from the folder `{source}` on this machine; apply the patch there, or send it to its maintainers"
		)),
		PackSpec::Git { .. } => Err(format!(
			"`{pack}` comes from the git repository `{source}`, and `gh` opens pull requests only on GitHub; send the patch to its maintainers"
		)),
		PackSpec::Registry(_) => Err(format!(
			"`{pack}` is built from the registry items at `{source}`, which are not a pack folder in a repository; send the edits to their maintainers"
		)),
	}
}

/// The repository, folder and commit a pull request goes to, found before anything is written.
struct Base {
	repository: String,
	/// The pack's folder there; empty for its root.
	folder: String,
	/// The default branch.
	branch: String,
	/// Its commit, which the checks read and the pull request's branch starts from.
	commit: String,
	/// The GitHub login `gh` is signed in as.
	login: String,
}

impl Base {
	/// The repository's owner and name.
	fn owner_and_name(&self) -> (&str, &str) {
		self.repository.split_once('/').unwrap_or((&self.repository, ""))
	}

	/// Whether `gh` is signed in as the repository's owner, who needs no fork.
	fn owned(&self) -> bool {
		self.login.eq_ignore_ascii_case(self.owner_and_name().0)
	}
}

/// Opens the pull request of `proposal`'s templates on `upstream` with `gh`, from a fork unless `gh` is signed in
/// as its owner. Before anything is written, each template on the default branch must still be what the project
/// pinned, or it is left out, and the user sees the patch and agrees, or passed `yes`.
pub(super) fn pull_request(
	programs: &dyn Programs,
	proposal: &Proposal,
	upstream: &Upstream,
	talk: Talk,
	yes: bool,
	confirm: &mut dyn FnMut(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<Outcome> {
	if proposal.templates.is_empty() {
		return Ok(Outcome::Refused {
			reason: "no edit maps onto a template".to_owned(),
			left_out: Vec::new(),
		});
	}
	let base = match find_base(programs, upstream)? {
		Ok(base) => base,
		Err(reason) => {
			return Ok(Outcome::Refused {
				reason,
				left_out: Vec::new(),
			});
		}
	};
	let (files, left_out) = unchanged_upstream(programs, proposal, &base)?;
	if files.is_empty() {
		return Ok(Outcome::Refused {
			reason: format!(
				"upstream moved every template the patch changes: {}",
				left_out
					.iter()
					.map(|left| left.reason.as_str())
					.collect::<Vec<_>>()
					.join("; ")
			),
			left_out,
		});
	}
	let branch = format!(
		"cuilo-propose-{}-{}",
		proposal
			.pieces
			.first()
			.map_or(proposal.pack.as_str(), |piece| piece.id.as_str()),
		&Digest::of(
			files
				.iter()
				.map(|file| file.diff.as_str())
				.collect::<String>()
				.as_bytes()
		)
		.hex()[..8]
	);
	if !talk.json {
		print!("{}", plan(proposal, &files, &left_out, &base, &branch));
	}
	if !(yes || (talk.interactive && confirm(QUESTION)?)) {
		return Ok(if talk.interactive {
			Outcome::Declined(left_out)
		} else {
			Outcome::NeedsYes(left_out)
		});
	}
	let head = fork(programs, &base)?;
	open(programs, proposal, &files, &head, &branch, &base).with_context(|| {
		format!("the pull request could not be opened; if `{head}` is a new fork, GitHub may still be creating it, so try again in a minute")
	})?;
	let url = create(programs, proposal, &files, &left_out, &base, &head, &branch)?;
	Ok(Outcome::Opened {
		url,
		repository: base.repository,
		folder: base.folder,
		branch,
		head,
		templates: files.iter().map(|file| file.path.clone()).collect(),
		left_out,
	})
}

/// The default branch of `upstream`'s repository, its commit and the pack's folder there; `Err` inside when no
/// candidate folder holds a `pack.toml`.
fn find_base(programs: &dyn Programs, upstream: &Upstream) -> anyhow::Result<Result<Base, String>> {
	let repository = checked(&upstream.repository)?;
	let login = signed_in(programs)?;
	let branch = gh(
		programs,
		&["api", &format!("repos/{repository}"), "--jq", ".default_branch"],
		"",
	)?
	.trim()
	.to_owned();
	ensure!(
		!branch.is_empty() && !branch.contains(char::is_whitespace),
		"`gh api` did not give the default branch of {repository}"
	);
	let commit = gh(
		programs,
		&[
			"api",
			&format!("repos/{repository}/git/ref/heads/{}", encoded(&branch)?),
			"--jq",
			".object.sha",
		],
		"",
	)?
	.trim()
	.to_owned();
	ensure!(
		commit.len() == 40 && commit.chars().all(|c| c.is_ascii_hexdigit()),
		"`gh api` did not give the commit of {repository}'s `{branch}`"
	);
	for folder in &upstream.folders {
		if read(programs, repository, &joined(folder, "pack.toml"), &commit)?.is_some() {
			return Ok(Ok(Base {
				repository: repository.to_owned(),
				folder: folder.clone(),
				branch,
				commit,
				login,
			}));
		}
	}
	Ok(Err(format!(
		"`{branch}` of {repository} has no `pack.toml` in {}",
		upstream
			.folders
			.iter()
			.map(|folder| format!("`{}`", if folder.is_empty() { "/" } else { folder }))
			.collect::<Vec<_>>()
			.join(" or ")
	)))
}

/// The templates of `proposal` that `base` still has as the project pinned them, and the others with why they are
/// left out.
fn unchanged_upstream<'p>(
	programs: &dyn Programs,
	proposal: &'p Proposal,
	base: &Base,
) -> anyhow::Result<(Vec<&'p TemplateChange>, Vec<LeftOut>)> {
	let (repository, branch) = (&base.repository, &base.branch);
	let mut files = Vec::new();
	let mut left_out = Vec::new();
	for template in &proposal.templates {
		match read(programs, repository, &joined(&base.folder, &template.path), &base.commit)? {
			Some(text) if text == template.before => files.push(template),
			found => left_out.push(LeftOut {
				path: template.path.clone(),
				reason: if found.is_some() {
					format!(
						"`{branch}` of {repository} changed it since {} {}, so cuilo leaves it out rather than overwrite newer work; make the edit there by hand",
						proposal.pack, proposal.version
					)
				} else {
					format!("`{branch}` of {repository} no longer has it, so cuilo leaves it out; make the edit there by hand")
				},
			}),
		}
	}
	Ok((files, left_out))
}

/// The repository the pull request's branch goes in: a fork of `base`'s repository, made with `gh`, or the
/// repository itself for its owner.
fn fork(programs: &dyn Programs, base: &Base) -> anyhow::Result<String> {
	if base.owned() {
		return Ok(base.repository.clone());
	}
	let repository = &base.repository;
	let fork = gh(
		programs,
		&[
			"api",
			"--method",
			"POST",
			&format!("repos/{repository}/forks"),
			"--jq",
			".full_name",
		],
		"",
	)?
	.trim()
	.to_owned();
	ensure!(
		fork
			.split_once('/')
			.is_some_and(|(owner, _)| owner.eq_ignore_ascii_case(&base.login)),
		"`gh` forked {repository} as `{fork}`, not under `{}`",
		base.login
	);
	checked(&fork)?;
	Ok(fork)
}

/// Opens the pull request from `branch` of `head` and gives its URL.
fn create(
	programs: &dyn Programs,
	proposal: &Proposal,
	files: &[&TemplateChange],
	left_out: &[LeftOut],
	base: &Base,
	head: &str,
	branch: &str,
) -> anyhow::Result<String> {
	let head_ref = if head == base.repository {
		branch.to_owned()
	} else {
		format!("{}:{branch}", base.login)
	};
	let title = format!(
		"Propose edits to {} from {} {}",
		pieces(proposal),
		proposal.pack,
		proposal.version
	);
	let args = [
		"pr",
		"create",
		"--repo",
		&base.repository,
		"--base",
		&base.branch,
		"--head",
		&head_ref,
		"--title",
		&title,
		"--body-file",
		"-",
	];
	let printed = gh(programs, &args, &body(proposal, files, left_out))?;
	printed
		.lines()
		.map(str::trim)
		.find(|line| line.starts_with("https://"))
		.map(str::to_owned)
		.ok_or_else(|| anyhow!("`gh pr create` printed no pull request URL"))
}

/// The GitHub login `gh` is signed in as.
fn signed_in(programs: &dyn Programs) -> anyhow::Result<String> {
	let login = gh(programs, &["api", "user", "--jq", ".login"], "").map_err(|error| {
		let message = error.to_string();
		if message.contains("not installed") || message.contains("not on PATH") {
			anyhow!("--pr needs the GitHub CLI, `gh`: https://cli.github.com")
		} else {
			anyhow!("--pr needs `gh` signed in to github.com; run `gh auth login` ({message})")
		}
	})?;
	let login = login.trim().to_owned();
	ensure!(
		!login.is_empty() && login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
		"`gh api user` did not give a GitHub login"
	);
	Ok(login)
}

/// Creates `branch` in `head` at the commit of `base` and commits each of `files` to it, in the pack's folder.
fn open(
	programs: &dyn Programs,
	proposal: &Proposal,
	files: &[&TemplateChange],
	head: &str,
	branch: &str,
	base: &Base,
) -> anyhow::Result<()> {
	let new_ref = [format!("ref=refs/heads/{branch}"), format!("sha={}", base.commit)];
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
	for file in files {
		let path = encoded(&joined(&base.folder, &file.path))?;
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
		let body = json!({
			"message": format!("Propose edits to {} from {} {}", file.path, proposal.pack, proposal.version),
			"content": base64(file.after.as_bytes()),
			"branch": branch,
			"sha": sha.trim(),
		});
		gh(
			programs,
			&[
				"api",
				"--method",
				"PUT",
				&format!("repos/{head}/contents/{path}"),
				"--input",
				"-",
				"--jq",
				".commit.sha",
			],
			&body.to_string(),
		)?;
	}
	Ok(())
}

/// The file at `path` of `repository` at commit `at`, read with `gh`; `None` when it has none.
fn read(programs: &dyn Programs, repository: &str, path: &str, at: &str) -> anyhow::Result<Option<String>> {
	let args = [
		"api",
		"-H",
		"Accept: application/vnd.github.raw+json",
		&format!("repos/{repository}/contents/{}?ref={at}", encoded(path)?),
	]
	.map(str::to_owned);
	let ran = programs.run("gh", &args, "")?;
	if ran.success {
		return Ok(Some(ran.stdout));
	}
	if ran.stderr.contains("404") || ran.stderr.contains("Not Found") {
		return Ok(None);
	}
	Err(anyhow!(
		"could not read `{path}` from {repository}: {}",
		ran.stderr.trim()
	))
}

/// What `--pr` shows before it asks.
fn plan(proposal: &Proposal, files: &[&TemplateChange], left_out: &[LeftOut], base: &Base, branch: &str) -> String {
	let repository = &base.repository;
	let from = if base.owned() {
		format!("the branch `{branch}` of {repository}")
	} else {
		format!(
			"the branch `{branch}` of your fork, `{}/{}`",
			base.login,
			base.owner_and_name().1
		)
	};
	let mut text = format!(
		"cuilo pack propose --pr will open a pull request on {repository}, into `{}`, from {from}, with these edits to `{}` in {}:\n",
		base.branch,
		proposal.pack,
		if base.folder.is_empty() {
			"its root".to_owned()
		} else {
			format!("`{}/`", base.folder)
		}
	);
	for file in files {
		for line in file.diff.lines() {
			let _ = writeln!(text, "  {}", printable(line));
		}
	}
	if !proposal.hand_edits.is_empty() {
		let _ = writeln!(
			text,
			"  Its description also lists the {} edit{} that need a hand edit, with their diffs from your files.",
			proposal.hand_edits.len(),
			if proposal.hand_edits.len() == 1 { "" } else { "s" }
		);
	}
	for left in left_out {
		let _ = writeln!(
			text,
			"  left out: {}: {}",
			printable_line(&left.path),
			printable_line(&left.reason)
		);
	}
	text
}

/// The pull request's description: the pieces and version, the templates, and the edits that need a hand edit.
fn body(proposal: &Proposal, files: &[&TemplateChange], left_out: &[LeftOut]) -> String {
	let mut text = format!(
		"Edits a project made to the files of {}, generated from `{}` {}, mapped back onto the templates by `cuilo pack propose`. Each change renders back to the project's lines with the piece's inputs and variant.\n\n",
		pieces(proposal),
		proposal.pack,
		proposal.version
	);
	text.push_str("Templates:\n");
	for file in files {
		let _ = writeln!(
			text,
			"- `{}`: {} hunk{}",
			file.path,
			file.hunks.len(),
			if file.hunks.len() == 1 { "" } else { "s" }
		);
	}
	if !proposal.hand_edits.is_empty() {
		text.push_str("\nNeeds a hand edit, not in this pull request:\n");
		for edit in &proposal.hand_edits {
			let _ = writeln!(
				text,
				"- `{}`, from `{}` line {}: {}\n\n```diff\n{}```",
				edit.template, edit.file, edit.line, edit.reason, edit.diff
			);
		}
	}
	if !left_out.is_empty() {
		text.push_str("\nLeft out, since the default branch changed them:\n");
		for left in left_out {
			let _ = writeln!(text, "- `{}`: {}", left.path, left.reason);
		}
	}
	text
}

/// The pieces of `proposal`, as `pack/piece`, each once.
fn pieces(proposal: &Proposal) -> String {
	let mut names: Vec<&str> = proposal
		.pieces
		.iter()
		.map(|piece| piece.piece.split(' ').next().unwrap_or(&piece.piece))
		.collect();
	names.dedup();
	names.join(", ")
}

/// `path` inside `folder`, `/`-separated; `folder` empty for the root.
fn joined(folder: &str, path: &str) -> String {
	if folder.is_empty() {
		path.to_owned()
	} else {
		format!("{folder}/{path}")
	}
}

/// `path` for a GitHub API URL, with each byte outside the unreserved characters and `/` percent-encoded; refused
/// when it has an empty, `.` or `..` segment, which would make the URL name another path.
fn encoded(path: &str) -> anyhow::Result<String> {
	ensure!(
		path.split('/').all(|segment| !matches!(segment, "" | "." | "..")),
		"`{path}` has an empty, `.` or `..` segment, so cuilo does not put it into a GitHub API URL"
	);
	Ok(path.bytes().fold(String::with_capacity(path.len()), |mut text, byte| {
		if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
			text.push(char::from(byte));
		} else {
			let _ = write!(text, "%{byte:02X}");
		}
		text
	}))
}

/// `repository` when it names one GitHub repository as `owner/name`, which a GitHub API URL can hold.
fn checked(repository: &str) -> anyhow::Result<&str> {
	ensure!(
		github_repository(&format!("https://github.com/{repository}")).as_deref() == Some(repository),
		"`{repository}` is not a GitHub repository written `owner/name`, so cuilo does not put it into a GitHub API URL"
	);
	Ok(repository)
}

#[cfg(test)]
mod tests {
	use std::cell::RefCell;

	use cuilo_core::engine::{HandEdit, ProposedHunk, ProposedPiece, Skipped, SkippedKind};
	use cuilo_core::model::{Name, RelPath};

	use super::super::programs::{Ran, command_line};
	use super::*;

	const TEMPLATE: &str = "pieces/atom/files/svelte/example-atom/example-atom.svelte";
	const BEFORE: &str = "<span>{label}</span>\n";
	const AFTER: &str = "<span class=\"atom\">{label}</span>\n";

	fn proposal(source: &str) -> Proposal {
		Proposal {
			pack: Name::new("ui").unwrap(),
			version: "0.2.0".parse().unwrap(),
			source: Some(source.to_owned()),
			recorded_source: None,
			pieces: vec![ProposedPiece {
				id: "atom-1a2b3c4d5e".to_owned(),
				piece: "ui/atom StatusBadge".to_owned(),
				variant: Some(Name::new("svelte").unwrap()),
			}],
			templates: vec![TemplateChange {
				path: TEMPLATE.to_owned(),
				before: BEFORE.to_owned(),
				after: AFTER.to_owned(),
				hunks: vec![ProposedHunk {
					instance: "atom-1a2b3c4d5e".to_owned(),
					file: RelPath::new("src/ui/atoms/status-badge/status-badge.svelte").unwrap(),
					line: 1,
					substitutions: Vec::new(),
				}],
				diff: format!(
					"diff --git a/{TEMPLATE} b/{TEMPLATE}\n--- a/{TEMPLATE}\n+++ b/{TEMPLATE}\n@@ -1,1 +1,1 @@\n-<span>{{label}}</span>\n+<span class=\"atom\">{{label}}</span>\n"
				),
			}],
			hand_edits: vec![HandEdit {
				instance: "atom-1a2b3c4d5e".to_owned(),
				file: RelPath::new("src/ui/atoms/status-badge/status-badge.svelte").unwrap(),
				template: TEMPLATE.to_owned(),
				line: 9,
				reason: "the new lines fall where the template has `@cuilo` lines".to_owned(),
				diff: "@@ -8,1 +8,2 @@\n x\n+y\n".to_owned(),
			}],
			skipped: Vec::new(),
			notes: Vec::new(),
		}
	}

	fn official() -> Upstream {
		Upstream {
			repository: "TuentyFaiv/cuilo".to_owned(),
			folders: vec!["packs/ui".to_owned()],
		}
	}

	/// `gh`, signed in as `login`, with `upstream` as the template on the default branch `main`; records each command
	/// and its input.
	struct Gh {
		login: &'static str,
		upstream: Option<&'static str>,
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
			let missing = Ran {
				success: false,
				stdout: String::new(),
				stderr: "gh: Not Found (HTTP 404)".to_owned(),
			};
			Ok(if line == "gh api user --jq .login" {
				ok(&format!("{}\n", self.login))
			} else if line.ends_with("--jq .default_branch") {
				ok("main\n")
			} else if line.contains("git/ref/heads/main") {
				ok(&format!("{}\n", "a".repeat(40)))
			} else if line.contains("packs/ui/pack.toml?ref=") {
				ok("schema_version = 1\n")
			} else if line.contains("Accept: application/vnd.github.raw+json") && line.contains(TEMPLATE) {
				self.upstream.map_or(missing, ok)
			} else if line.contains("raw+json") {
				missing
			} else if line.contains("/forks") {
				ok(&format!("{}/cuilo\n", self.login))
			} else if line.contains("--jq .sha") {
				ok("b1\n")
			} else if line.starts_with("gh pr create") {
				ok("https://github.com/TuentyFaiv/cuilo/pull/42\n")
			} else {
				ok("")
			})
		}
	}

	fn gh_as(login: &'static str, upstream: Option<&'static str>) -> Gh {
		Gh {
			login,
			upstream,
			ran: RefCell::new(Vec::new()),
		}
	}

	const TERMINAL: Talk = Talk {
		json: false,
		interactive: true,
	};

	#[test]
	fn a_pull_request_should_come_from_a_fork_after_the_base_check_and_a_yes() {
		let gh = gh_as("jdoe", Some(BEFORE));
		let mut asked = Vec::new();

		let outcome = pull_request(
			&gh,
			&proposal("official:ui"),
			&official(),
			TERMINAL,
			false,
			&mut |question| {
				asked.push(question.to_owned());
				Ok(true)
			},
		)
		.unwrap();

		assert_eq!(asked, [QUESTION]);
		let Outcome::Opened { url, branch, head, .. } = &outcome else {
			panic!("{outcome:?}");
		};
		assert_eq!(url, "https://github.com/TuentyFaiv/cuilo/pull/42");
		assert_eq!(head, "jdoe/cuilo");
		assert!(branch.starts_with("cuilo-propose-atom-1a2b3c4d5e-"), "{branch}");
		let ran = gh.ran.into_inner();
		let lines: Vec<&str> = ran.iter().map(|(line, _)| line.as_str()).collect();
		let sha = "a".repeat(40);
		assert_eq!(
			lines,
			[
				"gh api user --jq .login".to_owned(),
				"gh api repos/TuentyFaiv/cuilo --jq .default_branch".to_owned(),
				"gh api repos/TuentyFaiv/cuilo/git/ref/heads/main --jq .object.sha".to_owned(),
				format!(
					"gh api -H \"Accept: application/vnd.github.raw+json\" repos/TuentyFaiv/cuilo/contents/packs/ui/pack.toml?ref={sha}"
				),
				format!(
					"gh api -H \"Accept: application/vnd.github.raw+json\" repos/TuentyFaiv/cuilo/contents/packs/ui/{TEMPLATE}?ref={sha}"
				),
				"gh api --method POST repos/TuentyFaiv/cuilo/forks --jq .full_name".to_owned(),
				format!("gh api --method POST repos/jdoe/cuilo/git/refs -f ref=refs/heads/{branch} -f sha={sha}"),
				format!("gh api repos/jdoe/cuilo/contents/packs/ui/{TEMPLATE}?ref={branch} --jq .sha"),
				format!("gh api --method PUT repos/jdoe/cuilo/contents/packs/ui/{TEMPLATE} --input - --jq .commit.sha"),
				format!(
					"gh pr create --repo TuentyFaiv/cuilo --base main --head jdoe:{branch} --title \"Propose edits to ui/atom from ui 0.2.0\" --body-file -"
				),
			]
		);
		let put: Value = serde_json::from_str(&ran[8].1).unwrap();
		assert_eq!(put["content"], base64(AFTER.as_bytes()));
		assert_eq!(put["sha"], "b1");
		assert_eq!(put["branch"], branch.as_str());
		let body = &ran[9].1;
		assert!(body.contains("`ui` 0.2.0") && body.contains("ui/atom"), "{body}");
		assert!(
			body.contains("Needs a hand edit, not in this pull request:\n- `pieces/atom/files/svelte/example-atom/example-atom.svelte`, from `src/ui/atoms/status-badge/status-badge.svelte` line 9"),
			"{body}"
		);
		assert!(body.contains("```diff\n@@ -8,1 +8,2 @@\n x\n+y\n```"), "{body}");
	}

	#[test]
	fn the_owner_should_open_it_from_a_branch_of_the_repository_itself() {
		let gh = gh_as("TuentyFaiv", Some(BEFORE));

		let outcome = pull_request(&gh, &proposal("official:ui"), &official(), TERMINAL, true, &mut |_| {
			panic!("--yes asks nothing")
		})
		.unwrap();

		let ran = gh.ran.into_inner();
		assert!(ran.iter().all(|(line, _)| !line.contains("/forks")), "{ran:?}");
		let Outcome::Opened { head, branch, .. } = outcome else {
			panic!("{outcome:?}");
		};
		assert_eq!(head, "TuentyFaiv/cuilo");
		assert!(
			ran
				.last()
				.is_some_and(|(line, _)| line.contains(&format!("--head {branch} "))),
			"{ran:?}"
		);
	}

	#[test]
	fn a_template_upstream_changed_should_be_left_out_and_nothing_written() {
		let changed = gh_as("jdoe", Some("<span>{label}</span>\n<!-- newer -->\n"));
		let removed = gh_as("jdoe", None);

		let moved = pull_request(
			&changed,
			&proposal("official:ui"),
			&official(),
			TERMINAL,
			true,
			&mut |_| Ok(true),
		)
		.unwrap();
		let gone = pull_request(
			&removed,
			&proposal("official:ui"),
			&official(),
			TERMINAL,
			true,
			&mut |_| Ok(true),
		)
		.unwrap();

		let Outcome::Refused { reason, left_out } = &moved else {
			panic!("{moved:?}");
		};
		assert!(
			reason.starts_with("upstream moved every template the patch changes"),
			"{reason}"
		);
		assert_eq!(left_out[0].path, TEMPLATE);
		assert!(left_out[0].reason.contains("changed it since ui 0.2.0"), "{left_out:?}");
		let Outcome::Refused { left_out, .. } = &gone else {
			panic!("{gone:?}");
		};
		assert!(left_out[0].reason.contains("no longer has it"), "{left_out:?}");
		for gh in [changed, removed] {
			let ran = gh.ran.into_inner();
			assert!(
				ran
					.iter()
					.all(|(line, _)| !line.contains("--method") && !line.starts_with("gh pr")),
				"{ran:?}"
			);
		}
	}

	#[test]
	fn without_a_terminal_it_should_need_yes_and_write_nothing() {
		let gh = gh_as("jdoe", Some(BEFORE));
		let talk = Talk {
			json: true,
			interactive: false,
		};

		let outcome = pull_request(&gh, &proposal("official:ui"), &official(), talk, false, &mut |_| {
			panic!("no terminal to ask in")
		})
		.unwrap();

		assert_eq!(outcome, Outcome::NeedsYes(Vec::new()));
		let ran = gh.ran.into_inner();
		assert!(
			ran
				.iter()
				.all(|(line, _)| !line.contains("--method") && !line.starts_with("gh pr")),
			"{ran:?}"
		);
		assert_eq!(
			finish(
				talk,
				&proposal("official:ui"),
				Some(".cuilo/proposals/x.patch"),
				Some(&outcome)
			)
			.unwrap_err()
			.downcast_ref::<Exit>()
			.map(|exit| exit.0),
			Some(USAGE)
		);
	}

	#[test]
	fn upstream_should_follow_github_sources_and_refuse_the_others() {
		let namespaces = BTreeMap::from([
			("@acme".to_owned(), "gh:acme/packs/kits@*".to_owned()),
			("@local".to_owned(), "./packs".to_owned()),
		]);
		let digest = Digest::of(b"pinned");
		let mut listed = |url: &str, found: Digest| -> Result<Option<ListingSource>, String> {
			assert_eq!(found, digest);
			Ok(match url {
				"https://github.com/acme/packs/releases/download/ui/v1.0.0/ui-1.0.0.tar.gz" => Some(ListingSource {
					github: Some("acme/packs".to_owned()),
					folder: Some("packs/ui".to_owned()),
					tarballs: Vec::new(),
				}),
				"https://cdn.example/ui-1.0.0.tar.gz" => Some(ListingSource {
					github: None,
					folder: None,
					tarballs: vec![url.to_owned()],
				}),
				_ => None,
			})
		};
		let mut at = |source: &str| upstream(&proposal(source), Some(digest), &namespaces, &mut listed);

		assert_eq!(at("official:ui"), Ok(official()));
		assert_eq!(
			at("gh:acme/packs/ui@v1.0.0"),
			Ok(Upstream {
				repository: "acme/packs".to_owned(),
				folders: vec!["ui".to_owned()],
			})
		);
		assert_eq!(
			at("@acme/ui@v1.0.0"),
			Ok(Upstream {
				repository: "acme/packs".to_owned(),
				folders: vec!["kits/packs/ui".to_owned(), "kits".to_owned()],
			})
		);
		assert_eq!(
			at("https://github.com/acme/packs/releases/download/ui/v1.0.0/ui-1.0.0.tar.gz"),
			Ok(Upstream {
				repository: "acme/packs".to_owned(),
				folders: vec!["packs/ui".to_owned()],
			})
		);
		for (source, refusal) in [
			("path:./packs/ui", "comes from the folder"),
			(
				"git:git@gitlab.com:acme/packs.git@v1.0.0",
				"`gh` opens pull requests only on GitHub",
			),
			("https://cdn.example/ui-1.0.0.tar.gz", "lists `ui` by its tarballs"),
			("https://cdn.example/other-1.0.0.tar.gz", "comes from the tarball"),
			("registry:https://ui.example/r/card.json", "registry items"),
			("@local/ui", "not to a `gh:` repository"),
		] {
			let error = at(source).unwrap_err();
			assert!(error.contains(refusal), "{source}: {error}");
		}
	}

	#[test]
	fn a_source_without_github_should_refuse_the_pull_request_and_keep_the_patch() {
		let talk = Talk {
			json: false,
			interactive: false,
		};
		let outcome = Outcome::Refused {
			reason: "`ui` comes from the folder `path:./packs/ui` on this machine".to_owned(),
			left_out: Vec::new(),
		};

		let ended = finish(
			talk,
			&proposal("path:./packs/ui"),
			Some(".cuilo/proposals/x.patch"),
			Some(&outcome),
		);

		assert_eq!(
			ended.unwrap_err().downcast_ref::<Exit>().map(|exit| exit.0),
			Some(FAILED)
		);
		assert_eq!(
			outcome_json(&outcome)["error"],
			"`ui` comes from the folder `path:./packs/ui` on this machine"
		);
	}

	#[test]
	fn encoded_should_escape_what_a_url_path_cannot_hold() {
		assert_eq!(encoded("pieces/a b/[x].ts").unwrap(), "pieces/a%20b/%5Bx%5D.ts");
		assert_eq!(
			encoded("pieces/card/files/my-card.tsx").unwrap(),
			"pieces/card/files/my-card.tsx"
		);
		assert_eq!(encoded("pieces/.config/x..y").unwrap(), "pieces/.config/x..y");
		for path in ["packs/../evil", "./pack.toml", "packs//ui", "packs/ui/", "", ".."] {
			assert!(encoded(path).is_err(), "{path:?}");
		}
	}

	#[test]
	fn a_hostile_folder_or_repository_should_never_reach_a_gh_api_path() {
		for upstream in [
			Upstream {
				repository: "TuentyFaiv/cuilo".to_owned(),
				folders: vec!["packs/../../../jdoe/cuilo/contents/packs/ui".to_owned()],
			},
			Upstream {
				repository: "TuentyFaiv/cuilo".to_owned(),
				folders: vec!["packs//ui".to_owned()],
			},
			Upstream {
				repository: "TuentyFaiv/../jdoe/cuilo".to_owned(),
				folders: vec!["packs/ui".to_owned()],
			},
		] {
			let gh = gh_as("jdoe", Some(BEFORE));

			let opened = pull_request(&gh, &proposal("official:ui"), &upstream, TERMINAL, true, &mut |_| {
				Ok(true)
			});

			assert!(opened.is_err(), "{upstream:?}: {opened:?}");
			let ran = gh.ran.into_inner();
			assert!(
				ran
					.iter()
					.all(|(line, _)| !line.contains("/../") && !line.contains("//") && !line.contains("--method")),
				"{upstream:?}: {ran:?}"
			);
		}
	}

	#[test]
	fn a_proposal_of_registry_items_should_point_at_no_patch() {
		let mut registry = proposal("registry:https://ui.example/r/atom.json");
		registry.templates.clear();
		registry.hand_edits.clear();
		registry.skipped = vec![Skipped {
			instance: "atom-1a2b3c4d5e".to_owned(),
			file: RelPath::new("src/ui/atoms/status-badge/status-badge.svelte").unwrap(),
			kind: SkippedKind::RegistryItem,
			reason: "cuilo builds `ui` from the registry item `registry:https://ui.example/r/atom.json` in each project"
				.to_owned(),
		}];
		let talk = Talk {
			json: false,
			interactive: false,
		};
		let refused = Outcome::Refused {
			reason: "no edit maps onto a template".to_owned(),
			left_out: Vec::new(),
		};

		let text = summary(&registry, None);
		let ended = finish(talk, &registry, None, Some(&refused));

		assert!(
			text.starts_with("Wrote no patch: cuilo cannot propose your edits to ui/atom StatusBadge"),
			"{text}"
		);
		assert!(
			text.contains(
				"Not proposed:\n  src/ui/atoms/status-badge/status-badge.svelte: cuilo builds `ui` from the registry item"
			),
			"{text}"
		);
		assert!(!text.contains("git apply"), "{text}");
		assert_eq!(
			ended.unwrap_err().downcast_ref::<Exit>().map(|exit| exit.0),
			Some(FAILED)
		);
	}
}
