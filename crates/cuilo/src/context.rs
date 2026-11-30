//! The project a command runs in: its engine, its user config and the packs it can use.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, anyhow, bail};
use cuilo_core::directory::{ListingId, Tier};
use cuilo_core::format::{ORDER, label};
use cuilo_core::model::{Fact, VersionRange};
use cuilo_core::policy::{Namespaces, Policy, PolicyError, Violations};
use cuilo_core::workspace::{Lockfile, PackRecord, TrustedProjects};
use cuilo_core::{Engine, EngineError, Pack, UserConfig};
use cuilo_packs::directory::DirectoryDownload;
use cuilo_packs::{Credentials, Library, PackSpec, PolicyDownload, Resolver, SourceError, listed_source};

use crate::locale::user_locale;
use crate::ui::{confirm, printable_line};

/// An opened project.
pub struct Context {
	/// Project root.
	pub root: PathBuf,
	/// The user's config.
	pub user: UserConfig,
	/// The engine.
	pub engine: Engine,
	/// Official packs, the packs the lockfile pins, and any loaded by the command.
	pub library: Library,
	/// The lowest tier of pack from the community directory the command loads; `None` for Reviewed, or for asking
	/// before a Signed one in a terminal.
	pub tier: Option<Tier>,
	/// Whether questions can be asked.
	pub interactive: bool,
	/// What requires every pack the command loads, but official ones, to carry a GitHub attestation, as errors name it,
	/// such as `--require-attestation`; `None` leaves it to the team policy, the user config and `cuilo.lock`.
	pub attestation: Option<String>,
}

/// What `--require-attestation` is called in errors.
pub const ATTESTATION_FLAG: &str = "`--require-attestation`";

impl Context {
	/// Opens the project at `root` with the official packs and the versions its lockfile pins; with
	/// `ask`, asks whether to trust an undecided project whose formatters or checks would run. With `attested`, as
	/// `--require-attestation` asks, every pack but official ones must carry a GitHub attestation, pinned ones too.
	pub fn open(root: &Path, ask: bool, verifies: bool, attested: bool) -> anyhow::Result<Self> {
		let user = UserConfig::load()?;
		let mut trusted_projects = TrustedProjects::load()?;
		let trusted = trusted_projects.allows(user.tools.trust, root);
		let mut engine = open_engine(&user, root, trusted == Some(true))?;
		if trusted.is_none() && ask {
			let tools = project_tools(&engine)?;
			let question = if verifies {
				"--verify runs this project's own checks (its scripts, cargo, go, pytest…), as you. Trust this project? Your answer is remembered (`cuilo trust` changes it).".to_owned()
			} else {
				format!(
					"This project uses {}. Let cuilo run them on the files it generates? They come from the project and run as you; your answer is remembered (`cuilo trust` changes it).",
					tools.join(", ")
				)
			};
			if verifies || !tools.is_empty() {
				let yes = confirm(&question)?;
				trusted_projects.decide(root, yes)?;
				if yes {
					engine = open_engine(&user, root, true)?;
				}
			}
		}
		let mut context = Self {
			root: root.to_path_buf(),
			user,
			engine,
			library: Library::official()?,
			tier: None,
			interactive: false,
			attestation: attested.then(|| ATTESTATION_FLAG.to_owned()),
		};
		let mut pinning = Resolver::for_project(&context.root, context.engine.config(), &context.user)?;
		if let Some(why) = &context.attestation {
			pinning = pinning.require_attestation(why.clone());
		}
		let (pinned, failed) = pinned_packs(pinning, context.engine.policy().ok(), &context.engine.lockfile()?)?;
		for pack in pinned {
			context.library.add(pack);
		}
		for warning in mismatches(&failed) {
			eprintln!("warning: {}", printable_line(&warning));
		}
		Ok(context)
	}

	/// A resolver with the project's namespaces, the user's credentials and trusted keys, the team policy, and what
	/// requires attestations.
	pub fn resolver(&self) -> anyhow::Result<Resolver> {
		let resolver =
			Resolver::for_project(&self.root, self.engine.config(), &self.user)?.policy(self.engine.policy()?)?;
		Ok(match &self.attestation {
			Some(why) => resolver.require_attestation(why.clone()),
			None => resolver,
		})
	}

	/// What requires an attestation of a new version of the pack `name`, as errors name it: `cuilo.lock`, when it
	/// records that a GitHub repository attested the version the project has, as later versions need one from the same
	/// repository.
	pub fn kept_attestation(&self, name: &str) -> anyhow::Result<Option<String>> {
		let lock = self.engine.lockfile()?;
		Ok(
			lock
				.packs
				.iter()
				.find(|record| record.name.as_str() == name && record.attested.is_some())
				.map(attested_by_lockfile),
		)
	}

	/// [`Self::resolver`], also requiring attestations for `why`, when given.
	fn resolver_requiring(&self, why: Option<String>) -> anyhow::Result<Resolver> {
		let resolver = self.resolver()?;
		Ok(match why {
			Some(why) => resolver.require_attestation(why),
			None => resolver,
		})
	}

	/// Refuses `packs` when the team policy does not allow one of them, by its source, signer or license.
	pub fn admit<'a>(&self, packs: impl IntoIterator<Item = &'a Pack>) -> anyhow::Result<()> {
		let policy: Policy = self.engine.policy()?;
		let namespaces = Namespaces::of(self.engine.config());
		let violations: Vec<_> = packs
			.into_iter()
			.flat_map(|pack| policy.check_pack(pack, &namespaces))
			.collect();
		if violations.is_empty() {
			Ok(())
		} else {
			Err(EngineError::Policy(PolicyError::Violated(Violations(violations))).into())
		}
	}

	/// Loads `source`; `pinned` uses the version the lockfile recorded for it. A `<namespace>/<pack>` source comes
	/// from the community directory, as [`Self::load_listed`] loads it.
	pub fn load(&mut self, source: &str, pinned: bool) -> anyhow::Result<Pack> {
		if let Some((id, version)) = listed_source(source) {
			return self.load_listed(&id, version.as_ref());
		}
		let canonical = source.parse::<PackSpec>()?.to_string();
		let record = if pinned {
			self
				.engine
				.lockfile()?
				.packs
				.into_iter()
				.find(|record| record.source.as_deref() == Some(canonical.as_str()))
		} else {
			None
		};
		let mut resolver = self.resolver()?;
		if let Some(record) = &record {
			resolver = resolver.keeping_attestation(record);
		}
		let pack = resolver.resolve(source, record.map(|record| record.digest))?;
		self.library.add(pack.clone());
		Ok(pack)
	}

	/// Loads `source` fresh, a namespace pack in a namespace that lists tags at the highest version within
	/// every one of `ranges`; with `attested`, what requires it, such as [`Self::kept_attestation`], only with a
	/// GitHub attestation.
	pub fn load_within(
		&mut self,
		source: &str,
		ranges: &[VersionRange],
		attested: Option<String>,
	) -> anyhow::Result<Pack> {
		let resolver = self.resolver_requiring(attested)?;
		if let Some((id, None)) = listed_source(source) {
			let entry = resolver.listing(&id)?;
			let version = entry
				.versions
				.iter()
				.map(|listed| &listed.version)
				.find(|version| ranges.iter().all(|range| range.matches(version)))
				.cloned()
				.ok_or_else(|| {
					let ranges: Vec<String> = ranges.iter().map(ToString::to_string).collect();
					anyhow!(
						"the pack directory lists no version of `{id}` within {}, which the packs that require it accept",
						ranges.join(" and ")
					)
				})?;
			return self.load_listed_with(resolver, &id, Some(&version));
		}
		let pack = resolver.resolve_within(source, ranges)?;
		self.library.add(pack.clone());
		Ok(pack)
	}

	/// The packs `pack` requires, directly or through each other, resolved against the lockfile.
	pub fn requirements(&self, pack: &Pack) -> anyhow::Result<Vec<Pack>> {
		if pack.manifest().requires.is_empty() {
			return Ok(Vec::new());
		}
		Ok(self.resolver()?.requirements(pack, &self.engine.lockfile()?)?)
	}

	/// The pack and piece named by `name`, `pack/piece` or a bare piece name found in exactly one pack.
	pub fn piece<'a>(&'a self, name: &'a str, from: Option<&'a Pack>) -> anyhow::Result<(&'a Pack, &'a str)> {
		if let Some(pack) = from {
			let piece = name.rsplit('/').next().unwrap_or(name);
			return pack
				.piece(piece)
				.map(|_| (pack, piece))
				.ok_or_else(|| anyhow!("pack `{}` has no piece `{piece}`", pack.manifest().name));
		}
		if let Some((pack, piece)) = name.split_once('/') {
			let found = self
				.library
				.get(pack)
				.ok_or_else(|| anyhow!("no pack `{pack}` is loaded; use --from <source> to load it"))?;
			return found
				.piece(piece)
				.map(|_| (found, piece))
				.ok_or_else(|| anyhow!("pack `{pack}` has no piece `{piece}`"));
		}
		let matches: Vec<&Pack> = self.library.iter().filter(|pack| pack.piece(name).is_some()).collect();
		match matches.as_slice() {
			[pack] => Ok((pack, name)),
			[] => bail!("no loaded pack has a piece `{name}`; see `cuilo pack list`"),
			many => bail!(
				"several packs have a piece `{name}` ({}); write it as `pack/{name}`",
				many
					.iter()
					.map(|pack| pack.manifest().name.as_str())
					.collect::<Vec<_>>()
					.join(", ")
			),
		}
	}
}

impl Context {
	/// Loads the pack the community directory lists as `id`, at `version` or its latest, pinned to the digest the
	/// directory verified and the key its listing names. Only Reviewed packs load unless [`Self::tier`] says
	/// `signed`; in a terminal, without a tier, cuilo asks before loading a Signed one.
	pub fn load_listed(&mut self, id: &ListingId, version: Option<&semver::Version>) -> anyhow::Result<Pack> {
		let resolver = self.resolver()?;
		self.load_listed_with(resolver, id, version)
	}

	/// [`Self::load_listed`] with `resolver`.
	fn load_listed_with(
		&mut self,
		resolver: Resolver,
		id: &ListingId,
		version: Option<&semver::Version>,
	) -> anyhow::Result<Pack> {
		let tier = match self.tier {
			Some(tier) => tier,
			None if self.interactive && resolver.lowest_tier() == Tier::Signed => {
				let entry = resolver.listing(id)?;
				if entry.tier == Tier::Reviewed {
					Tier::Reviewed
				} else if confirm(&format!(
					"`{id}` is Signed, not reviewed: every version is signed by the key its listing pins and passed the directory's automatic checks, but no one reviewed the pack or its publisher. Load it?"
				))? {
					Tier::Signed
				} else {
					bail!("`{id}` was not loaded; pass `--tier signed` to load a Signed pack without asking")
				}
			}
			None => Tier::Reviewed,
		};
		let pack = resolver.tier(tier).resolve_listed(id, version)?;
		self.library.add(pack.clone());
		Ok(pack)
	}
}

/// The packs `lock` pins, loaded by `resolver` under the team `policy`, and each source that failed to load or match
/// its record. None load without the policy, which could not be read: its `packs.sources` would go unchecked, and the
/// commands that need the policy report why it could not be read.
fn pinned_packs(resolver: Resolver, policy: Option<Policy>, lock: &Lockfile) -> anyhow::Result<Pinned> {
	let Some(policy) = policy else {
		return Ok((Vec::new(), Vec::new()));
	};
	Ok(resolver.policy(policy)?.pinned(lock))
}

/// Pinned packs that loaded, and each source that did not with why.
type Pinned = (Vec<Pack>, Vec<(String, SourceError)>);

/// A warning for each pinned pack whose source no longer serves what the lockfile records, or has no attestation that
/// verifies where one is required; sources that could not be reached, e.g. offline, are left out.
fn mismatches(failed: &[(String, SourceError)]) -> Vec<String> {
	failed
		.iter()
		.filter(|(_, error)| {
			matches!(
				error,
				SourceError::Changed { .. } | SourceError::OtherPack { .. } | SourceError::Attestation(_)
			)
		})
		.map(|(_, error)| {
			format!(
				"{error}; until the version cuilo.lock pins loads again, `cuilo update` cannot merge your edits to its pieces, and `cuilo remove` cannot rebuild what they added"
			)
		})
		.collect()
}

/// What requires an attestation of a later version of the pack `record` pins, as errors name it.
fn attested_by_lockfile(record: &PackRecord) -> String {
	format!(
		"`{}`, which records that `{}` attested `{}` {},",
		cuilo_core::brand::LOCK_FILE,
		record.attested.as_deref().unwrap_or_default(),
		record.name,
		record.version
	)
}

fn open_engine(user: &UserConfig, root: &Path, trusted: bool) -> anyhow::Result<Engine> {
	Engine::builder()
		.user_config(user.clone())
		.project_tools(trusted)
		.policy_fetch(PolicyDownload::https(Credentials::new(user.auth.clone())))
		.reviewed_packs(DirectoryDownload::https())
		.locale(user_locale(|name| std::env::var(name).ok()))
		.open(root)
		.with_context(|| format!("cannot open the project at {}", root.display()))
}

/// The formatters the project uses, by names cuilo knows, so the trust question shows no project text.
pub fn project_tools(engine: &Engine) -> anyhow::Result<Vec<String>> {
	Ok(
		engine
			.project()?
			.stack
			.values(Fact::Formatter)
			.filter(|tool| ORDER.contains(tool))
			.map(|tool| label(tool).to_owned())
			.collect(),
	)
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;
	use std::sync::atomic::{AtomicUsize, Ordering};

	use cuilo_core::model::{Digest, Name};
	use cuilo_core::workspace::PackRecord;
	use cuilo_packs::transport::{Fetch, FetchError, Header};

	use super::*;

	/// Counts downloads and refuses each one.
	#[derive(Debug, Default)]
	struct Counted(AtomicUsize);

	impl Fetch for Counted {
		fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
			self.0.fetch_add(1, Ordering::SeqCst);
			Err(FetchError {
				url: url.to_owned(),
				reason: "the server answered HTTP 404".to_owned(),
			})
		}
	}

	#[test]
	fn pinned_packs_should_download_nothing_when_the_policy_cannot_be_read() {
		let dir = tempfile::tempdir().unwrap();
		let fetch = Arc::new(Counted::default());
		let resolver = Resolver::new(dir.path()).fetch(fetch.clone()).cache(None);
		let lock = Lockfile {
			packs: vec![PackRecord {
				name: Name::new("acme-ui").unwrap(),
				version: "1.0.0".parse().unwrap(),
				source: Some("gh:acme/packs@v1.0.0".to_owned()),
				digest: Digest::of(b"pinned"),
				signer: None,
				attested: None,
				requires: Vec::new(),
			}],
			..Lockfile::default()
		};

		let (unread, unread_failed) = pinned_packs(resolver.clone(), None, &lock).unwrap();
		let downloads = fetch.0.load(Ordering::SeqCst);
		let (_, failed) = pinned_packs(resolver, Some(Policy::default()), &lock).unwrap();

		assert_eq!(downloads, 0, "a pinned pack downloaded without the sources check");
		assert!(unread.is_empty() && unread_failed.is_empty());
		assert_eq!(fetch.0.load(Ordering::SeqCst), 1);
		assert!(matches!(failed[..], [(_, SourceError::Fetch(_))]), "{failed:?}");
	}

	#[test]
	fn mismatches_should_warn_of_pins_a_source_no_longer_serves_and_not_of_unreachable_ones() {
		let (pinned, served) = (Digest::of(b"pinned"), Digest::of(b"served"));
		let source = "registry:https://registry.example/r/card.json";
		let failed = vec![
			(
				source.to_owned(),
				SourceError::Changed {
					spec: source.to_owned(),
					expected: pinned,
					actual: served,
				},
			),
			(
				"gh:acme/packs@v1.0.0".to_owned(),
				SourceError::NotFound("offline".to_owned()),
			),
		];

		assert_eq!(
			mismatches(&failed),
			[format!(
				"`{source}` changed: the lockfile pinned {pinned}, the source now has {served}; until the version cuilo.lock pins loads again, `cuilo update` cannot merge your edits to its pieces, and `cuilo remove` cannot rebuild what they added"
			)]
		);
	}
}
