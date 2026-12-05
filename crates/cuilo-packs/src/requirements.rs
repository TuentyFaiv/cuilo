//! Resolving the packs a pack requires: each requirement's versions from its source, the highest one that every
//! range accepts, and the version `cuilo.lock` already has wherever it still fits.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use cuilo_core::Pack;
use cuilo_core::model::{Name, PackRef, VersionRange};
use cuilo_core::workspace::Lockfile;
use semver::Version;

use crate::spec::Namespace;
use crate::{Resolver, SourceError};

/// How many times the chosen versions may change before resolution gives up.
const MAX_ROUNDS: usize = 32;

/// Why the packs a pack requires could not be resolved.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RequirementError {
	/// Two packs accept no common version of a pack.
	#[error(
		"`{first}` requires `{requirement}` {first_range}, but `{second}` requires it {second_range}, and no version of it satisfies both"
	)]
	Conflict {
		/// The required pack.
		requirement: PackRef,
		/// Name and version of one pack that requires it.
		first: String,
		/// The versions that one accepts.
		first_range: VersionRange,
		/// Name and version of the other.
		second: String,
		/// The versions the other accepts.
		second_range: VersionRange,
	},
	/// No version the source offers satisfies every range.
	#[error("{}, but {}", Wanted::list(.requirement, .wanted), .offered)]
	NoMatch {
		/// The required pack.
		requirement: PackRef,
		/// Each pack that requires it, with its range.
		wanted: Vec<Wanted>,
		/// What its source offers.
		offered: Offered,
	},
	/// Packs require each other.
	#[error("packs require each other: {0}")]
	Cycle(String),
	/// Two requirements name sources that hold packs of the same name.
	#[error("`{first}` and `{second}` both hold a pack named `{name}`, and a project has one pack of each name")]
	SameName {
		/// The name both packs have.
		name: Name,
		/// One requirement.
		first: PackRef,
		/// The other.
		second: PackRef,
	},
	/// A required pack could not be loaded or verified.
	#[error("`{pack}` requires `{requirement}` {range}: {source}")]
	Source {
		/// Name and version of the requiring pack.
		pack: String,
		/// The required pack.
		requirement: PackRef,
		/// The versions it accepts.
		range: VersionRange,
		/// The cause.
		source: Box<SourceError>,
	},
	/// The chosen versions kept changing.
	#[error("the versions of the packs `{0}` requires did not settle")]
	Unsettled(Name),
}

/// A pack that requires another, and the versions it accepts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
	/// Name and version of the requiring pack, e.g. `app 1.0.0`.
	pub by: String,
	/// The versions it accepts.
	pub range: VersionRange,
}

impl Wanted {
	/// `` `app 1.0.0` requires `@acme/base` ^1.2 and `tools 2.0.0` requires it ^1.5 ``.
	fn list(requirement: &PackRef, wanted: &[Self]) -> String {
		let mut text = String::new();
		for (index, one) in wanted.iter().enumerate() {
			let separator = match index {
				0 => "",
				_ if index + 1 == wanted.len() => " and ",
				_ => ", ",
			};
			let what = if index == 0 {
				format!("`{requirement}`")
			} else {
				"it".to_owned()
			};
			text = format!("{text}{separator}`{}` requires {what} {}", one.by, one.range);
		}
		text
	}
}

/// The versions a requirement's source offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offered {
	/// One version: an official pack, or a namespace pointing to a folder, a tarball or one tag.
	One {
		/// The required pack, as `[requires]` names it.
		requirement: PackRef,
		/// Its version.
		version: Version,
		/// Where it comes from, e.g. `path:./vendor`; `None` for an official pack.
		from: Option<String>,
	},
	/// The versions of a namespace that lists a repository's tags, lowest first.
	Tags {
		/// The required pack, as `[requires]` names it.
		requirement: PackRef,
		/// Each version a tag names.
		versions: Vec<Version>,
	},
}

impl fmt::Display for Offered {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::One {
				requirement,
				version,
				from: None,
			} => write!(
				f,
				"`{requirement}` offers only {version}, the version built into this cuilo"
			),
			Self::One {
				requirement,
				version,
				from: Some(from),
			} => write!(
				f,
				"`{requirement}` offers only {version}, the one version at `{from}`; point its namespace at a source with a version in range, or at a `gh:` or `git:` repository with `@*` to choose among its tags"
			),
			Self::Tags { requirement, versions } if versions.is_empty() => {
				write!(f, "`{requirement}` has no version tags")
			}
			Self::Tags { requirement, versions } => {
				let versions: Vec<String> = versions.iter().map(ToString::to_string).collect();
				write!(f, "`{requirement}` offers {}", versions.join(", "))
			}
		}
	}
}

impl Resolver {
	/// The packs `root` requires, directly or through each other, each once, for the project whose lockfile is
	/// `lock`: per requirement, the version `lock` records when it satisfies every range that the packs reached
	/// and the packs staying in `lock` require, else the highest version its source offers that does. Required
	/// packs load and verify like any other source, signatures included.
	pub fn requirements(&self, root: &Pack, lock: &Lockfile) -> Result<Vec<Pack>, SourceError> {
		Session {
			resolver: self,
			lock,
			offers: BTreeMap::new(),
			loaded: BTreeMap::new(),
		}
		.resolve(root)
	}
}

/// What a requirement's source offers, loaded once per resolution.
#[derive(Clone)]
enum Offer {
	/// One version, loaded, and where it comes from.
	Single(Box<Pack>, Option<String>),
	/// Version tags, lowest first.
	Tags(Vec<(Version, String)>),
}

/// One resolution's caches.
struct Session<'a> {
	resolver: &'a Resolver,
	lock: &'a Lockfile,
	offers: BTreeMap<PackRef, Offer>,
	loaded: BTreeMap<String, Pack>,
}

/// What one pass over the requirements found.
#[derive(Default)]
struct Round {
	/// Each required pack reached, by requirement.
	reached: BTreeMap<PackRef, Pack>,
	/// The order they were reached in.
	order: Vec<PackRef>,
	/// The ranges the reached packs require, by requirement.
	wanted: BTreeMap<PackRef, Vec<Wanted>>,
}

/// One pack on the path a pass follows, for cycle errors.
struct Step {
	name: Name,
	text: String,
}

impl Session<'_> {
	/// Passes over `root`'s requirements until no choice changes. A choice that no version satisfies while another
	/// changed in the same pass may rest on that one's old ranges, so it is chosen again in the next pass instead.
	fn resolve(&mut self, root: &Pack) -> Result<Vec<Pack>, SourceError> {
		let mut chosen: BTreeMap<PackRef, Pack> = BTreeMap::new();
		for _ in 0..MAX_ROUNDS {
			let mut round = Round::default();
			let mut path = vec![Step {
				name: root.manifest().name.clone(),
				text: format!("`{}`", label(root)),
			}];
			self.visit(root, root, &mut chosen, &mut round, &mut path)?;
			let outside = self.outside(root, round.reached.values());
			let mut changed = false;
			let mut failed = None;
			for (reference, pack) in &round.reached {
				let wanted = combined(round.wanted.get(reference), outside.get(reference));
				if wanted.iter().all(|one| one.range.matches(&pack.manifest().version)) {
					continue;
				}
				match self.choose(reference, &wanted) {
					Ok(better) => {
						chosen.insert(reference.clone(), better);
						changed = true;
					}
					Err(error) => {
						chosen.remove(reference);
						failed.get_or_insert(error);
					}
				}
			}
			chosen.retain(|reference, _| round.reached.contains_key(reference));
			if changed {
				continue;
			}
			if let Some(error) = failed {
				return Err(error);
			}
			same_names(&round)?;
			let Round { mut reached, order, .. } = round;
			return Ok(order.iter().filter_map(|reference| reached.remove(reference)).collect());
		}
		Err(RequirementError::Unsettled(root.manifest().name.clone()).into())
	}

	/// Follows `pack`'s requirements depth first, choosing a version for each requirement not chosen yet from the
	/// ranges this pass reached; the ranges of packs staying in the lockfile are checked once the pass knows which
	/// records it replaces.
	fn visit(
		&mut self,
		root: &Pack,
		pack: &Pack,
		chosen: &mut BTreeMap<PackRef, Pack>,
		round: &mut Round,
		path: &mut Vec<Step>,
	) -> Result<(), SourceError> {
		for (reference, range) in &pack.manifest().requires {
			let wanted = round.wanted.entry(reference.clone()).or_default();
			wanted.push(Wanted {
				by: label(pack),
				range: range.clone(),
			});
			let target = if let Some(target) = chosen.get(reference) {
				target.clone()
			} else {
				let target = match self.choose(reference, wanted) {
					Ok(target) => target,
					Err(error) => return Err(self.with_kept_ranges(root, reference, round, error)),
				};
				chosen.insert(reference.clone(), target.clone());
				target
			};
			let step = Step {
				name: target.manifest().name.clone(),
				text: format!("`{reference}` (`{}`)", label(&target)),
			};
			if let Some(start) = path.iter().position(|seen| seen.name == step.name) {
				let names: Vec<&str> = path[start..]
					.iter()
					.chain(std::iter::once(&step))
					.map(|step| step.text.as_str())
					.collect();
				return Err(RequirementError::Cycle(names.join(" → ")).into());
			}
			if round.reached.contains_key(reference) {
				continue;
			}
			round.reached.insert(reference.clone(), target.clone());
			round.order.push(reference.clone());
			path.push(step);
			self.visit(root, &target, chosen, round, path)?;
			path.pop();
		}
		Ok(())
	}

	/// `error`, for a choice that the ranges this pass reached already rule out, naming the ranges that packs
	/// staying in the lockfile require too when no version fits.
	fn with_kept_ranges(&mut self, root: &Pack, reference: &PackRef, round: &Round, error: SourceError) -> SourceError {
		let no_version = matches!(
			&error,
			SourceError::Requirement(error)
				if matches!(**error, RequirementError::Conflict { .. } | RequirementError::NoMatch { .. })
		);
		let outside = self.outside(root, round.reached.values());
		match outside.get(reference) {
			Some(kept) if no_version => {
				let wanted = combined(round.wanted.get(reference), Some(kept));
				self.choose(reference, &wanted).err().unwrap_or(error)
			}
			_ => error,
		}
	}

	/// The ranges that packs staying in the lockfile require, by requirement, when `root` and `packs` are
	/// recorded again.
	fn outside<'p>(&self, root: &Pack, packs: impl Iterator<Item = &'p Pack>) -> BTreeMap<PackRef, Vec<Wanted>> {
		let replaced: BTreeSet<Name> = std::iter::once(root.manifest().name.clone())
			.chain(packs.map(|pack| pack.manifest().name.clone()))
			.collect();
		let mut outside: BTreeMap<PackRef, Vec<Wanted>> = BTreeMap::new();
		for (record, required) in self.lock.kept_requirements(&replaced) {
			outside.entry(required.source.clone()).or_default().push(Wanted {
				by: format!("{} {}", record.name, record.version),
				range: required.range.clone(),
			});
		}
		outside
	}

	/// The version of `reference` for `wanted`: the lockfile's when every range accepts it, else the highest
	/// offered one that every range accepts, which needs an attestation from the repository that the lockfile
	/// records attested the version it has. Official packs always take the version built into cuilo.
	fn choose(&mut self, reference: &PackRef, wanted: &[Wanted]) -> Result<Pack, SourceError> {
		let context = |source: SourceError| -> SourceError {
			let (pack, range) = wanted
				.first()
				.map(|first| (first.by.clone(), first.range.clone()))
				.unwrap_or_default();
			RequirementError::Source {
				pack,
				requirement: reference.clone(),
				range,
				source: Box::new(source),
			}
			.into()
		};
		let accepts = |version: &Version| wanted.iter().all(|one| one.range.matches(version));
		let lock = self.lock;
		let record = lock
			.pack_for(reference)
			.filter(|_| !matches!(reference, PackRef::Official(_)));
		if let Some(record) = record
			&& accepts(&record.version)
		{
			return self.resolver.resolve_record(record).map_err(context);
		}
		let kept;
		let resolver = match record.filter(|record| record.attested.is_some()) {
			Some(record) => {
				kept = self.resolver.clone().keeping_attestation(record);
				&kept
			}
			None => self.resolver,
		};
		match self.offer(reference, resolver).map_err(context)? {
			Offer::Single(pack, _) if accepts(&pack.manifest().version) => Ok(*pack),
			Offer::Single(pack, from) => Err(no_match(
				reference,
				wanted,
				Offered::One {
					requirement: reference.clone(),
					version: pack.manifest().version.clone(),
					from,
				},
				&[pack.manifest().version.clone()],
			)),
			Offer::Tags(versions) => {
				let Some((_, tag)) = versions.iter().rev().find(|(version, _)| accepts(version)) else {
					let offered: Vec<Version> = versions.into_iter().map(|(version, _)| version).collect();
					let tags = Offered::Tags {
						requirement: reference.clone(),
						versions: offered.clone(),
					};
					return Err(no_match(reference, wanted, tags, &offered));
				};
				let source = format!("{reference}@{tag}");
				if let Some(pack) = self.loaded.get(&source) {
					return Ok(pack.clone());
				}
				let pack = resolver.resolve(&source, None).map_err(context)?;
				self.loaded.insert(source, pack.clone());
				Ok(pack)
			}
		}
	}

	/// What `reference`'s source offers, loaded by `resolver`.
	fn offer(&mut self, reference: &PackRef, resolver: &Resolver) -> Result<Offer, SourceError> {
		if let Some(offer) = self.offers.get(reference) {
			return Ok(offer.clone());
		}
		let offer = match reference {
			PackRef::Official(name) => Offer::Single(Box::new(resolver.resolve(&format!("official:{name}"), None)?), None),
			PackRef::Namespaced { namespace, pack } => match resolver.namespace(&format!("@{namespace}"))? {
				Namespace::Fixed(target) => Offer::Single(
					Box::new(resolver.resolve(&reference.to_string(), None)?),
					Some(target.to_string()),
				),
				tagged @ Namespace::Tagged(_) => {
					resolver.admit(&reference.to_string().parse()?)?;
					Offer::Tags(resolver.versions(&tagged, pack.as_str())?)
				}
			},
		};
		self.offers.insert(reference.clone(), offer.clone());
		Ok(offer)
	}
}

/// Every range on one requirement: from the packs reached, then from the packs staying in the lockfile.
fn combined(reached: Option<&Vec<Wanted>>, outside: Option<&Vec<Wanted>>) -> Vec<Wanted> {
	reached.into_iter().chain(outside).flatten().cloned().collect()
}

/// The error for `wanted` ranges that no version in `offered` satisfies together: a conflict between the first two
/// that each have a version but none in common, else every range.
fn no_match(reference: &PackRef, wanted: &[Wanted], offered: Offered, versions: &[Version]) -> SourceError {
	let fits = |one: &Wanted| versions.iter().any(|version| one.range.matches(version));
	let pair = wanted.iter().enumerate().find_map(|(index, first)| {
		let second = wanted[index + 1..].iter().find(|second| {
			second.by != first.by
				&& fits(first)
				&& fits(second)
				&& !versions
					.iter()
					.any(|version| first.range.matches(version) && second.range.matches(version))
		})?;
		Some((first, second))
	});
	match pair {
		Some((first, second)) => RequirementError::Conflict {
			requirement: reference.clone(),
			first: first.by.clone(),
			first_range: first.range.clone(),
			second: second.by.clone(),
			second_range: second.range.clone(),
		},
		None => RequirementError::NoMatch {
			requirement: reference.clone(),
			wanted: wanted.to_vec(),
			offered,
		},
	}
	.into()
}

/// Refuses two requirements that reached packs of one name.
fn same_names(round: &Round) -> Result<(), SourceError> {
	let mut seen: BTreeMap<&Name, &PackRef> = BTreeMap::new();
	for reference in &round.order {
		let Some(pack) = round.reached.get(reference) else {
			continue;
		};
		if let Some(first) = seen.insert(&pack.manifest().name, reference) {
			return Err(
				RequirementError::SameName {
					name: pack.manifest().name.clone(),
					first: first.clone(),
					second: reference.clone(),
				}
				.into(),
			);
		}
	}
	Ok(())
}

/// `name version`.
fn label(pack: &Pack) -> String {
	format!("{} {}", pack.manifest().name, pack.manifest().version)
}

#[cfg(test)]
mod tests {
	use std::fmt::Write as _;
	use std::path::{Path, PathBuf};
	use std::sync::{Arc, LazyLock, Mutex};

	use cuilo_core::model::Digest;
	use cuilo_core::workspace::{Instance, PackRecord, RequiredPack, SigningConfig};

	use super::*;
	use crate::format::archive_tests::tarball;
	use crate::signing::tests::{TRUSTED_KEY, TRUSTED_SIG, TestKey};
	use crate::transport::git_tests::tagged_repository;
	use crate::transport::{Fetch, FetchError, Git, Header, SystemGit};
	use crate::{Cache, Trust};

	/// Serves a local repository through the real git, whatever URL is asked for.
	#[derive(Debug)]
	struct LocalGit(PathBuf);

	impl Git for LocalGit {
		fn archive(&self, _url: &str, reference: &str) -> Result<Vec<u8>, FetchError> {
			SystemGit::allowing_local().archive(&self.0.display().to_string(), reference)
		}

		fn tags(&self, _url: &str) -> Result<Vec<String>, FetchError> {
			SystemGit::allowing_local().tags(&self.0.display().to_string())
		}
	}

	/// Serves each URL's body, and records every URL asked for.
	#[derive(Debug, Default)]
	struct Routes {
		bodies: BTreeMap<String, Vec<u8>>,
		asked: Mutex<Vec<String>>,
	}

	impl Fetch for Routes {
		fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
			self.asked.lock().map(|mut asked| asked.push(url.to_owned())).ok();
			self.bodies.get(url).cloned().ok_or_else(|| FetchError {
				url: url.to_owned(),
				reason: "the server answered HTTP 404".to_owned(),
			})
		}
	}

	fn manifest(name: &str, version: &str, requires: &[(&str, &str)]) -> String {
		let requires = requires.iter().fold(String::new(), |mut text, (reference, range)| {
			let _ = writeln!(text, "\"{reference}\" = \"{range}\"");
			text
		});
		let table = if requires.is_empty() { "" } else { "[requires]\n" };
		format!("schema_version = 1\nname = \"{name}\"\nversion = \"{version}\"\n{table}{requires}")
	}

	/// A pack's files: its manifest and one piece.
	fn files(name: &str, version: &str, requires: &[(&str, &str)]) -> Vec<(String, String)> {
		vec![
			("pack.toml".to_owned(), manifest(name, version, requires)),
			(
				"pieces/thing/piece.toml".to_owned(),
				"schema_version = 1\nname = \"thing\"\ntarget = \"src\"\n".to_owned(),
			),
			(
				"pieces/thing/files/thing.ts".to_owned(),
				format!("export const {}= 1;\n", name.replace('-', "_")),
			),
		]
	}

	fn pack(name: &str, version: &str, requires: &[(&str, &str)]) -> Pack {
		Pack::from_files(
			files(name, version, requires)
				.into_iter()
				.map(|(path, text)| (path, text.into_bytes()))
				.collect(),
		)
		.unwrap()
	}

	fn write(dir: &Path, files: &[(String, String)]) {
		for (path, text) in files {
			let file = dir.join(path);
			std::fs::create_dir_all(file.parent().unwrap()).unwrap();
			std::fs::write(file, text).unwrap();
		}
	}

	/// Writes the pack `member` into the project's `vendor` collection, which `@local` points to.
	fn vendor(project: &Path, member: &str, name: &str, version: &str, requires: &[(&str, &str)]) {
		write(
			&project.join("vendor/packs").join(member),
			&files(name, version, requires),
		);
	}

	/// The key that signs the packs of the `@acme` repository, which [`resolver`] trusts.
	static KEY: LazyLock<TestKey> = LazyLock::new(TestKey::new);

	/// A repository whose tags each hold a version of `core`, signed by [`KEY`].
	fn core_repository(versions: &[&str]) -> tempfile::TempDir {
		core_repository_signed(Some(&KEY), versions)
	}

	/// A repository whose tags each hold a version of `core`, signed by `key` when given.
	fn core_repository_signed(key: Option<&TestKey>, versions: &[&str]) -> tempfile::TempDir {
		let tagged: Vec<(String, Vec<(String, String)>)> = versions
			.iter()
			.map(|version| {
				let files = files("core", version, &[]);
				let files = match key {
					Some(key) => key.sign("", &files),
					None => files,
				};
				(format!("v{version}"), files)
			})
			.collect();
		let borrowed: Vec<(Vec<(&str, &str)>, &str)> = tagged
			.iter()
			.map(|(tag, files)| {
				(
					files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect(),
					tag.as_str(),
				)
			})
			.collect();
		let versions: Vec<(&str, &[(&str, &str)])> = borrowed.iter().map(|(files, tag)| (*tag, files.as_slice())).collect();
		tagged_repository(&versions)
	}

	/// A resolver for `project` with `@local` pointing to its `vendor` folder, `@acme` to the tags of `repo` and
	/// `@pinned` to its `v1.3.0`, trusting [`KEY`].
	fn resolver(project: &Path, repo: Option<&Path>) -> Resolver {
		let namespaces = BTreeMap::from([
			("@local".to_owned(), "./vendor".to_owned()),
			("@acme".to_owned(), "git:git@example.com:acme/core.git@*".to_owned()),
			(
				"@pinned".to_owned(),
				"git:git@example.com:acme/core.git@v1.3.0".to_owned(),
			),
		]);
		let resolver = Resolver::new(project)
			.namespaces(namespaces)
			.cache(None)
			.trust(KEY.trust());
		match repo {
			Some(repo) => resolver.git(Arc::new(LocalGit(repo.to_path_buf()))),
			None => resolver,
		}
	}

	fn versions(packs: &[Pack]) -> Vec<String> {
		packs
			.iter()
			.map(|pack| format!("{} {}", pack.manifest().name, pack.manifest().version))
			.collect()
	}

	fn error(result: Result<Vec<Pack>, SourceError>) -> String {
		result.map(|packs| versions(&packs).join(", ")).unwrap_err().to_string()
	}

	#[test]
	fn requirements_should_pick_the_highest_tag_that_every_range_accepts() {
		let project = tempfile::tempdir().unwrap();
		let repo = core_repository(&["1.0.0", "1.3.0", "2.0.0"]);

		let packs = resolver(project.path(), Some(repo.path()))
			.requirements(&pack("app", "1.0.0", &[("@acme/core", "^1.2")]), &Lockfile::default())
			.unwrap();

		assert_eq!(versions(&packs), ["core 1.3.0"]);
		assert_eq!(packs[0].source(), Some("@acme/core@v1.3.0"));
	}

	#[test]
	fn two_packs_with_ranges_no_version_satisfies_should_be_named_with_their_ranges() {
		let project = tempfile::tempdir().unwrap();
		let repo = core_repository(&["1.0.0", "1.3.0", "2.0.0"]);
		vendor(project.path(), "tools", "tools", "1.0.0", &[("@acme/core", "^2.0")]);
		let app = pack("app", "1.0.0", &[("@acme/core", "^1.2"), ("@local/tools", "^1")]);

		let error = error(resolver(project.path(), Some(repo.path())).requirements(&app, &Lockfile::default()));

		assert_eq!(
			error,
			"`app 1.0.0` requires `@acme/core` ^1.2, but `tools 1.0.0` requires it ^2.0, and no version of it satisfies both"
		);
	}

	#[test]
	fn a_diamond_should_settle_on_the_highest_version_both_sides_accept() {
		let project = tempfile::tempdir().unwrap();
		let repo = core_repository(&["1.2.5", "1.5.0"]);
		vendor(project.path(), "left", "left", "1.0.0", &[("@acme/core", "^1.0")]);
		vendor(project.path(), "right", "right", "1.0.0", &[("@acme/core", "~1.2")]);
		let app = pack("app", "1.0.0", &[("@local/left", "^1"), ("@local/right", "^1")]);

		let packs = resolver(project.path(), Some(repo.path()))
			.requirements(&app, &Lockfile::default())
			.unwrap();

		assert_eq!(versions(&packs), ["left 1.0.0", "core 1.2.5", "right 1.0.0"]);
	}

	#[test]
	fn a_pack_required_twice_with_compatible_ranges_should_resolve_once() {
		let project = tempfile::tempdir().unwrap();
		vendor(project.path(), "left", "left", "1.0.0", &[("@local/shared", "^1")]);
		vendor(project.path(), "right", "right", "1.0.0", &[("@local/shared", "^1.1")]);
		vendor(project.path(), "shared", "shared", "1.2.0", &[]);
		let app = pack("app", "1.0.0", &[("@local/left", "^1"), ("@local/right", "^1")]);

		let packs = resolver(project.path(), None)
			.requirements(&app, &Lockfile::default())
			.unwrap();

		assert_eq!(versions(&packs), ["left 1.0.0", "shared 1.2.0", "right 1.0.0"]);
	}

	#[test]
	fn packs_that_require_each_other_should_be_refused_with_the_cycle() {
		let project = tempfile::tempdir().unwrap();
		vendor(project.path(), "base", "base", "1.0.0", &[("@local/app", "^1")]);
		vendor(project.path(), "app", "app", "1.0.0", &[("@local/base", "^1")]);
		let app = pack("app", "1.0.0", &[("@local/base", "^1")]);

		let error = error(resolver(project.path(), None).requirements(&app, &Lockfile::default()));

		assert_eq!(
			error,
			"packs require each other: `app 1.0.0` → `@local/base` (`base 1.0.0`) → `@local/app` (`app 1.0.0`)"
		);
	}

	#[test]
	fn a_source_with_one_version_out_of_range_should_say_it_offers_only_that_one() {
		let project = tempfile::tempdir().unwrap();
		vendor(project.path(), "base", "base", "1.0.0", &[]);
		let app = pack("app", "1.0.0", &[("@local/base", "^2"), ("official:ui", "^9")]);

		let local = error(resolver(project.path(), None).requirements(&app, &Lockfile::default()));
		let official = error(
			resolver(project.path(), None)
				.requirements(&pack("app", "1.0.0", &[("official:ui", "^9")]), &Lockfile::default()),
		);

		assert!(
			local.starts_with(
				"`app 1.0.0` requires `@local/base` ^2, but `@local/base` offers only 1.0.0, the one version at `path:./vendor`"
			),
			"{local}"
		);
		assert!(
			official.contains("offers only 0.3.0, the version built into this cuilo"),
			"{official}"
		);
	}

	#[test]
	fn a_missing_namespace_should_name_the_requiring_pack() {
		let project = tempfile::tempdir().unwrap();
		let app = pack("app", "1.0.0", &[("@nope/base", "^1")]);

		let error = error(resolver(project.path(), None).requirements(&app, &Lockfile::default()));

		assert_eq!(
			error,
			"`app 1.0.0` requires `@nope/base` ^1: namespace `@nope` is not configured; add it to `sources` in the project config"
		);
	}

	fn record(pack: &Pack, requires: &[(&str, &str, &str)]) -> PackRecord {
		PackRecord {
			name: pack.manifest().name.clone(),
			version: pack.manifest().version.clone(),
			source: pack.source().map(str::to_owned),
			digest: pack.digest(),
			signer: None,
			attested: None,
			requires: requires
				.iter()
				.map(|(source, range, name)| RequiredPack {
					source: source.parse().unwrap(),
					range: range.parse().unwrap(),
					name: Name::new(name).unwrap(),
				})
				.collect(),
		}
	}

	fn instance_of(pack: &str) -> Instance {
		Instance {
			id: format!("{pack}-1"),
			pack: Name::new(pack).unwrap(),
			pack_version: Version::new(1, 0, 0),
			piece: Name::new("thing").unwrap(),
			variant: None,
			target: None,
			wired: false,
			stack: cuilo_core::model::Stack::default(),
			inputs: cuilo_core::Values::new(),
			files: Vec::new(),
			patches: Vec::new(),
		}
	}

	#[test]
	fn the_locked_version_should_stay_while_every_range_accepts_it() {
		let project = tempfile::tempdir().unwrap();
		let repo = core_repository(&["1.0.0", "1.3.0"]);
		let resolver = resolver(project.path(), Some(repo.path()));
		let locked = resolver.resolve("@acme/core@v1.0.0", None).unwrap();
		let lock = Lockfile {
			packs: vec![record(&locked, &[])],
			..Lockfile::default()
		};

		let kept = resolver
			.requirements(&pack("app", "1.0.0", &[("@acme/core", "^1.0")]), &lock)
			.unwrap();
		let moved = resolver
			.requirements(&pack("app", "1.0.0", &[("@acme/core", "^1.2")]), &lock)
			.unwrap();

		assert_eq!(versions(&kept), ["core 1.0.0"]);
		assert_eq!(versions(&moved), ["core 1.3.0"]);
	}

	#[test]
	fn ranges_of_packs_staying_in_the_lockfile_should_count() {
		let project = tempfile::tempdir().unwrap();
		let repo = core_repository(&["1.3.0", "2.0.0"]);
		let resolver = resolver(project.path(), Some(repo.path()));
		let core = resolver.resolve("@acme/core@v1.3.0", None).unwrap();
		let tools = pack("tools", "1.0.0", &[]).with_source("path:./tools");
		let lock = Lockfile {
			packs: vec![record(&tools, &[("@acme/core", "^1.2", "core")]), record(&core, &[])],
			instances: vec![instance_of("tools")],
			..Lockfile::default()
		};

		let error = error(resolver.requirements(&pack("app", "1.0.0", &[("@acme/core", "^2")]), &lock));
		let fits = resolver
			.requirements(&pack("app", "1.0.0", &[("@acme/core", "^1")]), &lock)
			.unwrap();

		assert_eq!(
			error,
			"`app 1.0.0` requires `@acme/core` ^2, but `tools 1.0.0` requires it ^1.2, and no version of it satisfies both"
		);
		assert_eq!(versions(&fits), ["core 1.3.0"]);
	}

	#[test]
	fn records_a_co_update_replaces_two_levels_down_should_not_hold_back_their_requirements() {
		let project = tempfile::tempdir().unwrap();
		vendor(project.path(), "base", "base", "2.0.0", &[("@local/d", "^2")]);
		vendor(project.path(), "d", "d", "2.0.0", &[]);
		let old_app = pack("app", "1.0.0", &[("@local/base", "^1")]).with_source("path:./packs/app");
		let old_base = pack("base", "1.0.0", &[("@local/d", "^1")]).with_source("@local/base");
		let old_d = pack("d", "1.0.0", &[]).with_source("@local/d");
		let lock = Lockfile {
			packs: vec![
				record(&old_app, &[("@local/base", "^1", "base")]),
				record(&old_base, &[("@local/d", "^1", "d")]),
				record(&old_d, &[]),
			],
			instances: vec![instance_of("app"), instance_of("base")],
			..Lockfile::default()
		};

		let packs = resolver(project.path(), None)
			.requirements(&pack("app", "2.0.0", &[("@local/base", "^2")]), &lock)
			.unwrap();

		assert_eq!(versions(&packs), ["base 2.0.0", "d 2.0.0"]);
	}

	/// A repository holding the packs `b` and `d`, each version under its own `<member>/v…` tag and signed by [`KEY`].
	fn b_and_d_repository(b: &[(&str, &[(&str, &str)])], d: &[&str]) -> tempfile::TempDir {
		let member = |name: &str, version: &str, requires: &[(&str, &str)]| {
			let prefix = format!("packs/{name}/");
			let files: Vec<(String, String)> = files(name, version, requires)
				.into_iter()
				.map(|(path, text)| (format!("{prefix}{path}"), text))
				.collect();
			(format!("{name}/v{version}"), KEY.sign(&prefix, &files))
		};
		let tagged: Vec<(String, Vec<(String, String)>)> = d
			.iter()
			.map(|version| member("d", version, &[]))
			.chain(b.iter().map(|(version, requires)| member("b", version, requires)))
			.collect();
		let borrowed: Vec<(&str, Vec<(&str, &str)>)> = tagged
			.iter()
			.map(|(tag, files)| {
				(
					tag.as_str(),
					files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect(),
				)
			})
			.collect();
		let versions: Vec<(&str, &[(&str, &str)])> = borrowed.iter().map(|(tag, files)| (*tag, files.as_slice())).collect();
		tagged_repository(&versions)
	}

	#[test]
	fn a_choice_that_fails_only_against_a_pack_chosen_again_in_the_same_pass_should_be_retried() {
		let project = tempfile::tempdir().unwrap();
		let repo = b_and_d_repository(
			&[("1.4.0", &[("@acme/d", "^1")]), ("1.9.0", &[("@acme/d", "^2")])],
			&["1.0.0", "2.0.0"],
		);
		vendor(
			project.path(),
			"c",
			"c",
			"1.0.0",
			&[("@acme/b", "<1.5"), ("@acme/d", "^1")],
		);
		let app = pack("app", "1.0.0", &[("@acme/b", "^1"), ("@local/c", "^1")]);

		let packs = resolver(project.path(), Some(repo.path()))
			.requirements(&app, &Lockfile::default())
			.unwrap();

		assert_eq!(versions(&packs), ["b 1.4.0", "d 1.0.0", "c 1.0.0"]);
	}

	#[test]
	fn a_tag_should_hold_the_version_it_names() {
		let project = tempfile::tempdir().unwrap();
		let files = files("core", "1.2.0", &[]);
		let borrowed: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
		let repo = tagged_repository(&[("v1.3.0", &borrowed)]);

		let error = error(
			resolver(project.path(), Some(repo.path()))
				.requirements(&pack("app", "1.0.0", &[("@acme/core", "^1")]), &Lockfile::default()),
		);

		assert!(
			error.ends_with("`@acme/core@v1.3.0` is tagged 1.3.0, but the pack there is version 1.2.0"),
			"{error}"
		);
	}

	#[test]
	fn a_github_namespace_should_list_tags_through_the_api() {
		let project = tempfile::tempdir().unwrap();
		let archive = |version: &str| {
			let files = KEY.sign("", &files("core", version, &[]));
			let prefixed: Vec<(String, String)> = files
				.into_iter()
				.map(|(path, text)| (format!("core-{version}/{path}"), text))
				.collect();
			tarball(
				&prefixed
					.iter()
					.map(|(a, b)| (a.as_str(), b.as_str()))
					.collect::<Vec<_>>(),
			)
		};
		let routes = Arc::new(Routes {
			bodies: BTreeMap::from([
				(
					"https://api.github.com/repos/acme/core/git/matching-refs/tags".to_owned(),
					br#"[{"ref":"refs/tags/v1.0.0"},{"ref":"refs/tags/v1.4.0"},{"ref":"refs/tags/v2.0.0-beta.1"}]"#.to_vec(),
				),
				(
					"https://codeload.github.com/acme/core/tar.gz/v1.4.0".to_owned(),
					archive("1.4.0"),
				),
			]),
			..Routes::default()
		});
		let resolver = Resolver::new(project.path())
			.namespaces(BTreeMap::from([("@gh".to_owned(), "gh:acme/core@*".to_owned())]))
			.fetch(routes.clone())
			.cache(None)
			.trust(KEY.trust());

		let packs = resolver
			.requirements(&pack("app", "1.0.0", &[("@gh/core", "^1")]), &Lockfile::default())
			.unwrap();

		assert_eq!(versions(&packs), ["core 1.4.0"]);
		assert_eq!(packs[0].source(), Some("@gh/core@v1.4.0"));
		assert!(packs[0].signer().is_some());
		assert_eq!(routes.asked.lock().unwrap().len(), 2);
	}

	#[test]
	fn an_unsigned_requirement_through_a_namespace_with_a_star_should_be_refused() {
		let project = tempfile::tempdir().unwrap();
		let unsigned = core_repository_signed(None, &["1.0.0", "1.3.0"]);
		let resolver = resolver(project.path(), Some(unsigned.path()));

		let tagged = error(resolver.requirements(&pack("app", "1.0.0", &[("@acme/core", "^1")]), &Lockfile::default()));
		let pinned = resolver
			.requirements(&pack("app", "1.0.0", &[("@pinned/core", "^1")]), &Lockfile::default())
			.unwrap();

		assert_eq!(
			tagged,
			"`app 1.0.0` requires `@acme/core` ^1: pack `core` from `@acme/core@v1.3.0` is not signed, but namespace `@acme` is `git:git@example.com:acme/core.git@*`, which picks among the repository's tags, so it takes only packs signed by a key you trust: any tag pushed to that repository could otherwise be picked as the newest version; sign the pack, or pin the namespace to one tag, e.g. `git:git@example.com:acme/core.git@v1.3.0`"
		);
		assert_eq!(versions(&pinned), ["core 1.3.0"]);
		assert_eq!(pinned[0].signer(), None);
	}

	/// Writes the pack the test signatures sign, `acme-ui` 1.0.0, into `vendor/packs/ui`, with `atom` as its
	/// template and `signature` as its `pack.sig`.
	fn signed_ui(project: &Path, atom: &str, signature: Option<&str>) {
		let mut files = vec![
			(
				"pack.toml".to_owned(),
				"schema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\n".to_owned(),
			),
			(
				"pieces/atom/piece.toml".to_owned(),
				"schema_version = 1\nname = \"atom\"\ntarget = \"src\"\n".to_owned(),
			),
			("pieces/atom/files/atom.ts".to_owned(), atom.to_owned()),
		];
		if let Some(signature) = signature {
			files.push(("pack.sig".to_owned(), signature.to_owned()));
		}
		write(&project.join("vendor/packs/ui"), &files);
	}

	fn trust(require: bool, revoked: &[&str]) -> Trust {
		Trust::new(&SigningConfig {
			require,
			keys: BTreeMap::from([("acme".to_owned(), TRUSTED_KEY.clone())]),
			revoked: revoked.iter().map(|id| (*id).to_owned()).collect(),
			attestations: false,
		})
		.unwrap()
	}

	#[test]
	fn required_packs_should_pass_the_same_signature_checks_as_any_other() {
		let app = pack("app", "1.0.0", &[("@local/ui", "^1")]);
		let resolve = |atom: &str, signature: Option<&str>, trust: Trust| {
			let project = tempfile::tempdir().unwrap();
			signed_ui(project.path(), atom, signature);
			resolver(project.path(), None)
				.trust(trust)
				.cache(Some(Cache::new(project.path().join("cache"))))
				.requirements(&app, &Lockfile::default())
		};

		let signed = resolve("x\n", Some(TRUSTED_SIG.as_str()), trust(true, &[])).unwrap();
		let tampered = error(resolve("tampered\n", Some(TRUSTED_SIG.as_str()), trust(false, &[])));
		let unsigned = error(resolve("x\n", None, trust(true, &[])));
		let revoked = error(resolve(
			"x\n",
			Some(TRUSTED_SIG.as_str()),
			trust(false, &[TRUSTED_KEY.as_str()]),
		));

		assert_eq!(signed[0].signer(), Some(TRUSTED_KEY.as_str()));
		assert!(
			tampered.starts_with(&format!(
				"`app 1.0.0` requires `@local/ui` ^1: pack `acme-ui`: the signature by key {} does not match its files",
				*TRUSTED_KEY
			)),
			"{tampered}"
		);
		assert!(
			unsigned.contains("is not signed, and your user config requires signed packs"),
			"{unsigned}"
		);
		assert!(revoked.contains("which is revoked"), "{revoked}");
	}

	/// Accepts the attestation of every tarball.
	#[derive(Debug)]
	struct Attested;

	impl crate::attestation::Attestations for Attested {
		fn verify(
			&self,
			_tarball: &[u8],
			_file: &str,
			_repository: &str,
			_tag: &str,
		) -> Result<(), crate::attestation::AttestationError> {
			Ok(())
		}
	}

	#[test]
	fn a_required_attested_pack_that_moves_out_of_its_range_should_keep_its_attestation() {
		let project = tempfile::tempdir().unwrap();
		let release = |version: &str| {
			let files = KEY.sign("", &files("core", version, &[]));
			let prefixed: Vec<(String, String)> = files
				.into_iter()
				.map(|(path, text)| (format!("core-{version}/{path}"), text))
				.collect();
			tarball(
				&prefixed
					.iter()
					.map(|(a, b)| (a.as_str(), b.as_str()))
					.collect::<Vec<_>>(),
			)
		};
		let routes = Arc::new(Routes {
			bodies: BTreeMap::from([
				(
					"https://api.github.com/repos/acme/core/git/matching-refs/tags".to_owned(),
					br#"[{"ref":"refs/tags/v1.0.0"},{"ref":"refs/tags/v1.3.0"}]"#.to_vec(),
				),
				(
					"https://github.com/acme/core/releases/download/v1.3.0/core-1.3.0.tar.gz".to_owned(),
					release("1.3.0"),
				),
			]),
			..Routes::default()
		});
		let resolver = Resolver::new(project.path())
			.namespaces(BTreeMap::from([("@gh".to_owned(), "gh:acme/core@*".to_owned())]))
			.fetch(routes)
			.cache(None)
			.trust(KEY.trust())
			.attestations(Arc::new(Attested));
		let lock = Lockfile {
			packs: vec![PackRecord {
				attested: Some("acme/core".to_owned()),
				digest: Digest::of(b"core 1.0.0"),
				..record(&pack("core", "1.0.0", &[]).with_source("@gh/core@v1.0.0"), &[])
			}],
			..Lockfile::default()
		};

		let packs = resolver
			.requirements(&pack("app", "1.0.0", &[("@gh/core", "^1.2")]), &lock)
			.unwrap();

		assert_eq!(versions(&packs), ["core 1.3.0"]);
		assert_eq!(packs[0].attested(), Some("acme/core"));
	}

	#[test]
	fn a_locked_required_pack_whose_files_changed_should_be_refused() {
		let project = tempfile::tempdir().unwrap();
		vendor(project.path(), "base", "base", "1.0.0", &[]);
		let resolver = resolver(project.path(), None);
		let base = resolver.resolve("@local/base", None).unwrap();
		let lock = Lockfile {
			packs: vec![PackRecord {
				digest: Digest::of(b"other files"),
				..record(&base, &[])
			}],
			..Lockfile::default()
		};

		let error = error(resolver.requirements(&pack("app", "1.0.0", &[("@local/base", "^1")]), &lock));

		assert!(error.contains("`@local/base` changed: the lockfile pinned"), "{error}");
	}
}
