//! Turns a source string into a loaded, verified pack.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cuilo_core::directory::{Index, IndexedPack, ListingId, Tier};
use cuilo_core::model::{Digest, VersionRange};
use cuilo_core::pack::{PackError, SIGNATURE_FILE};
use cuilo_core::policy::{Namespaces, Policy, Violations};
use cuilo_core::strip::StripTypes;
use cuilo_core::workspace::{Lockfile, PackRecord, ProjectConfig, RegistryConfig, UserConfig};
use cuilo_core::{Pack, brand};
use semver::Version;

use crate::attestation::{AttestationError, Attestations, Gh};
use crate::directory::Directory;
use crate::format::{self, Items, Project, pack_files, unpack, unpack_tar};
use crate::signing::{self, Trust};
use crate::spec::{Namespace, github_api_url, is_reference};
use crate::store::{load_official, official_names};
use crate::transport::{self, Credentials, Fetch, Git, Header, NoGit, Offline};
use crate::{Cache, PackSpec, Revocations, SourceError};

const GITHUB_HOST: &str = "github.com";

const PACK_MANIFEST: &str = "pack.toml";
const COLLECTION_DIR: &str = "packs";
/// The file of a registry cache entry that holds its items.
const ITEMS_FILE: &str = "items.json";
/// What a tarball's signature file adds to the tarball's name or URL path.
pub(crate) const SIGNATURE_SUFFIX: &str = ".minisig";
/// The largest signature file read beside a tarball.
pub(crate) const MAX_SIGNATURE_SIZE: usize = 4096;
/// The folder of a pack that `cuilo pack build` leaves out of its release tarball, beside the entries at its root
/// whose names start with `.`.
const BUILD_DIR: &str = "dist";

/// Loads packs from every kind of source.
#[derive(Clone, Debug)]
pub struct Resolver {
	root: PathBuf,
	namespaces: BTreeMap<String, String>,
	fetch: Arc<dyn Fetch>,
	git: Arc<dyn Git>,
	credentials: Credentials,
	trust: Trust,
	registry: RegistryConfig,
	cache: Option<Cache>,
	/// The team policy, whose `packs.sources` every download must pass.
	policy: Option<Arc<Policy>>,
	/// What converts registry items' TypeScript in a JavaScript-only project; `None` for the user's own runtimes.
	strip: Option<Arc<dyn StripTypes>>,
	/// The community directory, which `<namespace>/<pack>` sources come from.
	directory: Directory,
	/// The lowest tier a `<namespace>/<pack>` source may have.
	tier: Tier,
	/// What requires every pack but official ones to come from a GitHub release tarball with an attestation from its
	/// repository, as errors name it; `None` when nothing does.
	attestation: Option<String>,
	/// What checks those attestations.
	attestations: Arc<dyn Attestations>,
}

/// A pack's files by `/`-separated path.
type Files = BTreeMap<String, Vec<u8>>;

/// A pack's release tarball on GitHub, which an attestation from its repository, made from the release's tag, must
/// name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Release {
	/// `owner/name`, in lowercase.
	repository: String,
	/// The release's tag, e.g. `v1.0.0`.
	tag: String,
	/// `https://github.com/<owner>/<name>/releases/download/<tag>/<file>`.
	url: String,
	/// The tarball's file name, e.g. `acme-ui-1.0.0.tar.gz`.
	file: String,
}

impl Release {
	/// The file `file` of the release `tag` of `owner/repo`.
	fn of(owner: &str, repo: &str, tag: &str, file: &str) -> Self {
		Self {
			repository: format!("{owner}/{repo}").to_ascii_lowercase(),
			tag: tag.to_owned(),
			url: format!("https://github.com/{owner}/{repo}/releases/download/{tag}/{file}"),
			file: file.to_owned(),
		}
	}
}

/// The pack a namespace source asks a remote source for.
#[derive(Clone, Copy, Debug)]
struct Member<'a> {
	/// Its name in the namespace, e.g. `ui` for `@acme/ui`.
	name: &'a str,
	/// Whether the namespace points to one version, whose release tarball may hold a pack of another name.
	fixed: bool,
}

/// A pack to load from a remote source.
#[derive(Clone, Copy, Debug)]
struct Remote<'a> {
	/// The `gh:`, `git:` or `https://` tarball source, itself or the one a namespace points to.
	spec: &'a PackSpec,
	/// The source as written, which the team policy's `packs.sources` checks before anything downloads.
	written: &'a PackSpec,
	/// The pack a namespace source asks for.
	member: Option<Member<'a>>,
	/// The digest `cuilo.lock` pins.
	pinned: Option<Digest>,
}

/// The release tarball a remote source loads where attestations are required, as far as it is known before anything
/// downloads.
#[derive(Clone, Debug)]
struct Target {
	/// Which tarball of which release.
	wanted: Wanted,
	/// The pack name of a `gh:` source's folder, `packs/<name>`, which the tarball's pack must have.
	folder: Option<String>,
}

/// Which release tarball a remote source loads where attestations are required.
#[derive(Clone, Debug)]
enum Wanted {
	/// A tarball URL of a GitHub release, as it is.
	Url(Release),
	/// A release of a `gh:` source's tag: `<pack>-<version>.tar.gz` for the pack a namespace or a `packs/<pack>` folder
	/// names, else the release's one pack tarball.
	Tag {
		/// The repository's owner, as written.
		owner: String,
		/// The repository's name, as written.
		repo: String,
		/// The tag.
		tag: String,
		/// The pack named.
		pack: Option<String>,
	},
}

impl Target {
	/// `owner/name`, in lowercase.
	fn repository(&self) -> String {
		match &self.wanted {
			Wanted::Url(release) => release.repository.clone(),
			Wanted::Tag { owner, repo, .. } => format!("{owner}/{repo}").to_ascii_lowercase(),
		}
	}

	/// The tarball `<pack>-<version>.tar.gz` of the pack named, when the tag names its version.
	fn named_file(&self) -> Option<String> {
		let Wanted::Tag {
			tag, pack: Some(pack), ..
		} = &self.wanted
		else {
			return None;
		};
		Some(format!("{pack}-{}.tar.gz", tag_version(tag, pack)?))
	}

	/// The release file `file`: a tarball URL's own release, else the file of the tag's release.
	fn release(&self, file: &str) -> Release {
		match &self.wanted {
			Wanted::Url(release) => release.clone(),
			Wanted::Tag { owner, repo, tag, .. } => Release::of(owner, repo, tag, file),
		}
	}

	/// What errors call the tarball before the release is read: its URL when known, else the `gh:` source of the
	/// release.
	fn label(&self) -> String {
		match (&self.wanted, self.named_file()) {
			(Wanted::Url(release), _) => release.url.clone(),
			(Wanted::Tag { owner, repo, tag, .. }, Some(file)) => Release::of(owner, repo, tag, &file).url,
			(Wanted::Tag { owner, repo, tag, .. }, None) => format!("gh:{owner}/{repo}@{tag}"),
		}
	}
}

impl Resolver {
	/// A resolver for the project at `root`, downloading over HTTPS (with `remote`) into the user's cache.
	#[must_use]
	pub fn new(root: impl Into<PathBuf>) -> Self {
		Self {
			root: root.into(),
			namespaces: BTreeMap::new(),
			fetch: default_fetch(),
			git: default_git(),
			credentials: Credentials::default(),
			trust: Trust::default(),
			registry: RegistryConfig::default(),
			cache: Cache::user(),
			policy: None,
			strip: None,
			directory: Directory::official(),
			tier: Tier::Reviewed,
			attestation: None,
			attestations: Arc::new(Gh::system()),
		}
	}

	/// Refuses every pack but official ones unless it comes from a release tarball of a GitHub repository with an
	/// attestation from that repository; `why`, such as `` `--require-attestation` ``, says what asks for it in errors.
	/// A `gh:` source, or a namespace that points to one, loads the release tarball of its tag instead of GitHub's
	/// archive of the repository. The first reason given stays.
	#[must_use]
	pub fn require_attestation(mut self, why: impl Into<String>) -> Self {
		if self.attestation.is_none() {
			self.attestation = Some(why.into());
		}
		self
	}

	/// What requires attestations here, if anything does.
	#[must_use]
	pub fn attestation_required(&self) -> Option<&str> {
		self.attestation.as_deref()
	}

	/// Checks attestations with `attestations` instead of `gh` on `PATH`.
	#[must_use]
	pub fn attestations(mut self, attestations: Arc<dyn Attestations>) -> Self {
		self.attestations = attestations;
		self
	}

	/// Reads `<namespace>/<pack>` sources from `directory` instead of the community directory.
	#[must_use]
	pub fn directory(mut self, directory: Directory) -> Self {
		self.directory = directory;
		self
	}

	/// Loads `<namespace>/<pack>` sources only when the directory lists them at `tier` or above; the default is
	/// [`Tier::Reviewed`], and a team policy with `packs.reviewed_only` keeps it there.
	#[must_use]
	pub fn tier(mut self, tier: Tier) -> Self {
		self.tier = tier;
		self
	}

	/// The community directory's index, with this resolver's downloads.
	pub fn directory_index(&self) -> Result<Index, SourceError> {
		self.directory.index(&*self.fetch)
	}

	/// The directory's entry for `id`.
	pub fn listing(&self, id: &ListingId) -> Result<IndexedPack, SourceError> {
		self.directory_index()?.get(id).cloned().ok_or_else(|| {
			SourceError::Directory(format!(
				"the pack directory lists no `{id}`; find packs with `cuilo pack search`"
			))
		})
	}

	/// The lowest tier `<namespace>/<pack>` sources may have here: this resolver's, or Reviewed under a team policy
	/// with `packs.reviewed_only`.
	#[must_use]
	pub fn lowest_tier(&self) -> Tier {
		if self.policy.as_ref().is_some_and(|policy| policy.reviewed_only()) {
			Tier::Reviewed
		} else {
			self.tier
		}
	}

	/// Loads the pack the directory lists as `id`, at `version` or its latest, from the tarball the directory
	/// verified: it must have the digest the directory recorded and be signed by the key the listing pins, which is
	/// trusted for that pack alone. Refused below [`Self::lowest_tier`].
	pub fn resolve_listed(&self, id: &ListingId, version: Option<&Version>) -> Result<Pack, SourceError> {
		let entry = self.listing(id)?;
		let lowest = self.lowest_tier();
		if entry.tier < lowest {
			let why = if lowest == self.tier {
				"; pass `--tier signed` to load packs that are signed but not reviewed"
			} else {
				", and the team policy's `packs.reviewed_only` allows only Reviewed packs"
			};
			return Err(SourceError::Directory(format!(
				"`{id}` is {} in the pack directory: it passed the directory's automatic checks, but no one reviewed it{why}",
				entry.tier.label()
			)));
		}
		let chosen = match version {
			Some(version) => entry
				.versions
				.iter()
				.find(|listed| listed.version == *version)
				.ok_or_else(|| {
					SourceError::Directory(format!(
						"the pack directory lists no version {version} of `{id}`; it lists {}",
						entry
							.versions
							.iter()
							.map(|listed| listed.version.to_string())
							.collect::<Vec<_>>()
							.join(", ")
					))
				})?,
			None => entry
				.latest()
				.ok_or_else(|| SourceError::Directory(format!("the pack directory lists no version of `{id}`")))?,
		};
		if !matches!(chosen.source.parse::<PackSpec>(), Ok(PackSpec::Tarball(_))) {
			return Err(SourceError::Directory(format!(
				"the pack directory lists `{id}` {} at `{}`, which is not an `https://` tarball",
				chosen.version, chosen.source
			)));
		}
		let trust = self.trust.clone().listed(entry.name.as_str(), &entry.signer.key)?;
		let pack = self.clone().trust(trust).resolve(&chosen.source, Some(chosen.digest))?;
		let manifest = pack.manifest();
		if manifest.name != entry.name || manifest.version != chosen.version {
			return Err(SourceError::OtherPack {
				spec: chosen.source.clone(),
				expected: format!("{} {}", entry.name, chosen.version),
				actual: format!("{} {}", manifest.name, manifest.version),
			});
		}
		if pack.signer() != Some(entry.signer.key.as_str()) {
			return Err(SourceError::Signature(format!(
				"pack `{}` from `{}` is not signed by the key {} that its listing `{id}` pins",
				manifest.name, chosen.source, entry.signer.id
			)));
		}
		Ok(pack)
	}

	/// Downloads nothing from a source `policy`'s `packs.sources` leaves out, and checks signatures by the keys its
	/// `packs.signers` lists as well as the user's.
	pub fn policy(mut self, policy: Policy) -> Result<Self, SourceError> {
		for (key, origin) in policy.signers() {
			let label = if origin == cuilo_core::brand::POLICY_FILE {
				format!("`packs.signers` in `{origin}`")
			} else {
				format!("`packs.signers` in the org policy `{origin}`")
			};
			self.trust = self.trust.trusting(&label, key)?;
		}
		if let Some(why) = policy.attestations() {
			self = self.require_attestation(why);
		}
		self.policy = (!policy.is_empty()).then(|| Arc::new(policy));
		Ok(self)
	}

	/// Refuses `spec` when the team policy does not allow downloading from it.
	pub(crate) fn admit(&self, spec: &PackSpec) -> Result<(), SourceError> {
		let Some(policy) = &self.policy else {
			return Ok(());
		};
		let namespaces = Namespaces {
			packs: &self.namespaces,
			registry: &self.registry.namespaces,
		};
		let violations = policy.check_source(Some(&spec.to_string()), &namespaces);
		if violations.is_empty() {
			Ok(())
		} else {
			Err(SourceError::Policy(Violations(violations)))
		}
	}

	/// Whether resolving `spec` downloads: a remote source, or a namespace that leads to one, unless the cache has
	/// what loads `pinned` without a download, which is the release tarball where attestations are required.
	fn downloads(&self, spec: &PackSpec, pinned: Option<Digest>) -> bool {
		let remote = match spec {
			PackSpec::Official(_) | PackSpec::Path(_) => false,
			PackSpec::GitHub { .. } | PackSpec::Git { .. } | PackSpec::Tarball(_) | PackSpec::Registry(_) => true,
			PackSpec::Alias { namespace, .. } => {
				!matches!(self.namespace(namespace), Ok(Namespace::Fixed(PackSpec::Path(_))))
			}
		};
		let cached = || match (spec, pinned) {
			(PackSpec::Registry(_), Some(digest)) => self.cached_items(&digest).ok().flatten().is_some(),
			(_, Some(digest)) if self.attestation.is_some() => self
				.cache
				.as_ref()
				.is_some_and(|cache| cache.release(&digest).ok().flatten().is_some()),
			(_, Some(digest)) => self
				.cache
				.as_ref()
				.is_some_and(|cache| cache.get(&digest).ok().flatten().is_some()),
			(_, None) => false,
		};
		remote && !cached()
	}

	/// Login headers for private sources, from the user config.
	#[must_use]
	pub fn credentials(mut self, credentials: Credentials) -> Self {
		self.credentials = credentials;
		self
	}

	/// Reaches no network: remote sources load only from the cache, and the published revocation list only from its
	/// cached copy.
	#[must_use]
	pub fn offline(mut self) -> Self {
		self.trust = self.trust.offline();
		self.fetch(Arc::new(Offline)).git(Arc::new(NoGit))
	}

	/// A resolver for the project at `root`: its namespaces and registry config, the user's credentials, trusted keys
	/// and `signing.attestations`, and the revocation list the cuilo project publishes.
	pub fn for_project(
		root: impl Into<PathBuf>,
		project: &ProjectConfig,
		user: &UserConfig,
	) -> Result<Self, SourceError> {
		let resolver = Self::new(root)
			.namespaces(project.sources.clone())
			.registry(project.registry.clone())
			.credentials(Credentials::new(user.auth.clone()))
			.trust(Trust::new(&user.signing)?.revocations(Revocations::official()));
		Ok(if user.signing.attestations {
			resolver.require_attestation("`signing.attestations` in your user config")
		} else {
			resolver
		})
	}

	/// The non-official pack versions `lock` pins, and each source that failed to load or match its record.
	#[must_use]
	pub fn pinned(&self, lock: &Lockfile) -> (Vec<Pack>, Vec<(String, SourceError)>) {
		let mut packs = Vec::new();
		let mut failed = Vec::new();
		for record in &lock.packs {
			let Some(source) = &record.source else {
				continue;
			};
			if matches!(source.parse::<PackSpec>(), Ok(PackSpec::Official(_))) {
				continue;
			}
			match self.resolve_record(record) {
				Ok(pack) => packs.push(pack),
				Err(error) => failed.push((source.clone(), error)),
			}
		}
		(packs, failed)
	}

	/// The pack `record` pins, loaded from its source; refused unless it has the record's name and version.
	pub fn resolve_record(&self, record: &PackRecord) -> Result<Pack, SourceError> {
		let source = record
			.source
			.as_deref()
			.ok_or_else(|| SourceError::NotFound(format!("the lockfile records no source for pack `{}`", record.name)))?;
		let pack = self
			.trusting_listed(record)
			.keeping_attestation(record)
			.resolve(source, Some(record.digest))?;
		let manifest = pack.manifest();
		if manifest.name != record.name || manifest.version != record.version {
			return Err(SourceError::OtherPack {
				spec: source.to_owned(),
				expected: format!("{} {}", record.name, record.version),
				actual: format!("{} {}", manifest.name, manifest.version),
			});
		}
		if let Some(repository) = &record.attested
			&& !pack
				.attested()
				.is_some_and(|attested| attested.eq_ignore_ascii_case(repository))
		{
			return Err(SourceError::Attestation(format!(
				"`{source}` is attested by `{}`, but `{}` records an attestation of `{}` {} by `{repository}`",
				pack.attested().unwrap_or("no repository"),
				brand::LOCK_FILE,
				record.name,
				record.version
			)));
		}
		Ok(pack)
	}

	/// This resolver, requiring attestations when `record` says a GitHub repository attested the version it pins, so
	/// that version loads again only from an attested release tarball.
	#[must_use]
	pub fn keeping_attestation(self, record: &PackRecord) -> Self {
		match &record.attested {
			Some(repository) => self.require_attestation(format!(
				"`{}`, which records that `{repository}` attested `{}` {},",
				brand::LOCK_FILE,
				record.name,
				record.version
			)),
			None => self,
		}
	}

	/// This resolver, also trusting the key `record` pins when no user config or team policy trusts it but the
	/// directory lists its pack with that key, as for a pack added from the directory; the directory is read only
	/// then.
	fn trusting_listed(&self, record: &PackRecord) -> Self {
		let Some(key) = record.signer.as_deref().filter(|key| !self.trust.knows(key)) else {
			return self.clone();
		};
		let listed = self.directory_index().ok().and_then(|index| {
			index
				.named(record.name.as_str())
				.filter(|entry| entry.signer.key == key)
				.cloned()
		});
		match listed.map(|entry| self.trust.clone().listed(entry.name.as_str(), &entry.signer.key)) {
			Some(Ok(trust)) => self.clone().trust(trust),
			_ => self.clone(),
		}
	}

	/// Places `registry:` items as the project's `registry` config says.
	#[must_use]
	pub fn registry(mut self, registry: RegistryConfig) -> Self {
		self.registry = registry;
		self
	}

	/// Converts the TypeScript of `registry:` items for a JavaScript-only project with `strip` instead of the
	/// type stripping of the user's own JavaScript runtimes.
	#[must_use]
	pub fn strip(mut self, strip: Arc<dyn StripTypes>) -> Self {
		self.strip = Some(strip);
		self
	}

	/// Checks signatures against `trust`, from the user config.
	#[must_use]
	pub fn trust(mut self, trust: Trust) -> Self {
		self.trust = trust;
		self
	}

	/// Uses `git` for `git:` sources.
	#[must_use]
	pub fn git(mut self, git: Arc<dyn Git>) -> Self {
		self.git = git;
		self
	}

	/// Namespaces from the project config, e.g. `"@acme" = "gh:acme/packs@v1.2.0"`.
	#[must_use]
	pub fn namespaces(mut self, namespaces: BTreeMap<String, String>) -> Self {
		self.namespaces = namespaces;
		self
	}

	/// Uses `fetch` for downloads.
	#[must_use]
	pub fn fetch(mut self, fetch: Arc<dyn Fetch>) -> Self {
		self.fetch = fetch;
		self
	}

	/// Uses `cache`, or none.
	#[must_use]
	pub fn cache(mut self, cache: Option<Cache>) -> Self {
		self.cache = cache;
		self
	}

	/// Loads the pack at `source`; a `pinned` lockfile hash serves it from the cache and refuses changed
	/// files, except for official packs, which update with cuilo.
	pub fn resolve(&self, source: &str, pinned: Option<Digest>) -> Result<Pack, SourceError> {
		let spec: PackSpec = match source.parse() {
			Ok(spec) => spec,
			Err(error) => {
				return match listed_source(source) {
					Some((id, version)) => self.resolve_listed(&id, version.as_ref()),
					None => Err(error.into()),
				};
			}
		};
		if let Some(why) = &self.attestation
			&& !matches!(spec, PackSpec::Official(_))
		{
			self.attestable(&spec, why)?;
		}
		if self.policy.is_some() && self.downloads(&spec, pinned) {
			self.admit(&spec)?;
		}
		let pack = match &spec {
			PackSpec::Official(name) => {
				load_official(name).ok_or_else(|| SourceError::NotFound(format!("no official pack `{name}`")))??
			}
			PackSpec::Path(path) => self.folder(path, &spec)?,
			PackSpec::GitHub { .. } | PackSpec::Git { .. } | PackSpec::Tarball(_) => self.remote(&Remote {
				spec: &spec,
				written: &spec,
				member: None,
				pinned,
			})?,
			PackSpec::Registry(item) => self.registry_item(&spec, item, pinned)?,
			PackSpec::Alias {
				namespace,
				pack,
				reference,
			} => {
				let target = self.namespace(namespace)?;
				let inner = match (&target, reference) {
					(Namespace::Fixed(inner), None) => inner.clone(),
					(Namespace::Tagged(_), Some(reference)) => target.at(reference),
					(Namespace::Tagged(_), None) => {
						let (_, tag) = self
							.versions(&target, pack)?
							.pop()
							.ok_or_else(|| SourceError::NotFound(format!("`{target}` has no version tags for `{spec}`")))?;
						return self.resolve(&format!("{namespace}/{pack}@{tag}"), pinned);
					}
					(Namespace::Fixed(inner), Some(_)) => {
						return Err(SourceError::NotFound(format!(
							"`{spec}` names a tag, but namespace `{namespace}` points to one version, `{inner}`; write it with `@*`, e.g. `gh:acme/packs@*`, to choose among its tags"
						)));
					}
				};
				let member = Member {
					name: pack,
					fixed: matches!(target, Namespace::Fixed(_)),
				};
				let loaded = match &inner {
					PackSpec::GitHub { .. } | PackSpec::Git { .. } | PackSpec::Tarball(_) => self.remote(&Remote {
						spec: &inner,
						written: &spec,
						member: Some(member),
						pinned,
					})?,
					PackSpec::Path(path) => collection_member(&self.root.join(path), pack, &inner)?,
					PackSpec::Official(_) | PackSpec::Registry(_) | PackSpec::Alias { .. } => {
						return Err(SourceError::NotFound(format!(
							"namespace `{namespace}` must point to a folder, `gh:`, `git:` or `https://` source"
						)));
					}
				}
				.with_source(spec.to_string());
				check_member(&spec, &target, &loaded)?;
				loaded
			}
		};
		let pack = if matches!(spec, PackSpec::Official(_)) {
			pack
		} else {
			let name = pack.manifest().name.as_str();
			if official_names().any(|official| official == name) {
				return Err(SourceError::OfficialName {
					spec: spec.to_string(),
					name: name.to_owned(),
				});
			}
			self.signed_if_tagged(&spec, self.trust.verify(pack)?)?
		};
		match pinned {
			Some(expected) if expected != pack.digest() && !matches!(spec, PackSpec::Official(_)) => {
				Err(SourceError::Changed {
					spec: spec.to_string(),
					expected,
					actual: pack.digest(),
				})
			}
			_ => Ok(pack),
		}
	}

	/// The pack in the folder, or the tarball file, at `path` of the source `spec`, recorded with that source unless
	/// `path` is absolute.
	fn folder(&self, path: &Path, spec: &PackSpec) -> Result<Pack, SourceError> {
		let full = self.root.join(path);
		let pack = if is_tarball_file(&full) {
			load_tarball(&full)?
		} else {
			Pack::load(&full)?
		};
		Ok(if path.is_absolute() {
			pack
		} else {
			pack.with_source(spec.to_string())
		})
	}

	/// Loads `source` like [`Self::resolve`]; a namespace pack without a tag, in a namespace that lists tags, gets
	/// the highest version tag within every one of `ranges`.
	pub fn resolve_within(&self, source: &str, ranges: &[VersionRange]) -> Result<Pack, SourceError> {
		let spec: PackSpec = source.parse()?;
		if let PackSpec::Alias {
			namespace,
			pack,
			reference: None,
		} = &spec
		{
			let target = self.namespace(namespace)?;
			if matches!(target, Namespace::Tagged(_)) {
				self.admit(&spec)?;
				let versions = self.versions(&target, pack)?;
				let (_, tag) = versions
					.iter()
					.rev()
					.find(|(version, _)| ranges.iter().all(|range| range.matches(version)))
					.ok_or_else(|| {
						let ranges: Vec<String> = ranges.iter().map(ToString::to_string).collect();
						SourceError::NotFound(format!(
							"no version tag of `{spec}` is within {}, which the packs that require it accept",
							ranges.join(" and ")
						))
					})?;
				return self.resolve(&format!("{namespace}/{pack}@{tag}"), None);
			}
		}
		self.resolve(source, None)
	}

	/// Refuses `pack`, verified and loaded from `spec`, unless a trusted key signed it or `spec` comes through a
	/// namespace other than one written with `@*`, where any tag pushed to the repository could be picked as the
	/// newest version.
	fn signed_if_tagged(&self, spec: &PackSpec, pack: Pack) -> Result<Pack, SourceError> {
		let PackSpec::Alias {
			namespace,
			reference: Some(tag),
			..
		} = spec
		else {
			return Ok(pack);
		};
		let target = self.namespace(namespace)?;
		if pack.signer().is_some() || !matches!(target, Namespace::Tagged(_)) {
			return Ok(pack);
		}
		let name = &pack.manifest().name;
		let (found, fix) = match signing::signature_key(&pack) {
			Some(id) => (
				format!("is signed by key {id}, which you have not trusted"),
				"add the key to `signing.keys` in your user config",
			),
			None => ("is not signed".to_owned(), "sign the pack"),
		};
		let pinned = target.at(tag);
		Err(SourceError::Signature(format!(
			"pack `{name}` from `{spec}` {found}, but namespace `{namespace}` is `{target}`, which picks among the repository's tags, so it takes only packs signed by a key you trust: any tag pushed to that repository could otherwise be picked as the newest version; {fix}, or pin the namespace to one tag, e.g. `{pinned}`"
		)))
	}

	/// The namespace `namespace` names in the project config.
	pub(crate) fn namespace(&self, namespace: &str) -> Result<Namespace, SourceError> {
		let target = self
			.namespaces
			.get(namespace)
			.ok_or_else(|| SourceError::UnknownNamespace(namespace.to_owned()))?;
		Ok(Namespace::parse(target)?)
	}

	/// The versions of `member` in a namespace that lists tags, lowest first, each with its tag; empty for other
	/// namespaces.
	pub(crate) fn versions(&self, namespace: &Namespace, member: &str) -> Result<Vec<(Version, String)>, SourceError> {
		let Namespace::Tagged(repository) = namespace else {
			return Ok(Vec::new());
		};
		let tags = match repository {
			PackSpec::GitHub { owner, repo, .. } => self.github_tags(owner, repo)?,
			PackSpec::Git { url, .. } => self.git.tags(url)?,
			_ => Vec::new(),
		};
		Ok(version_tags(&tags, member))
	}

	/// The tags of a GitHub repository, from the GitHub API.
	pub(crate) fn github_tags(&self, owner: &str, repo: &str) -> Result<Vec<String>, SourceError> {
		let url = format!("https://api.github.com/repos/{owner}/{repo}/git/matching-refs/tags");
		let headers = self.credentials.headers(GITHUB_HOST)?;
		let body = self.get(&url, GITHUB_HOST, &headers)?;
		let refs: Vec<serde_json::Value> = serde_json::from_slice(&body)
			.map_err(|error| SourceError::NotFound(format!("`{url}` did not list tags: {error}")))?;
		Ok(
			refs
				.iter()
				.filter_map(|entry| entry["ref"].as_str()?.strip_prefix("refs/tags/"))
				.map(str::to_owned)
				.collect(),
		)
	}

	/// The pack `remote` asks for: from the source's archive, or from the cache when it pins a cached digest; where
	/// attestations are required, from a release tarball, as [`Self::attested`] loads it.
	fn remote(&self, remote: &Remote<'_>) -> Result<Pack, SourceError> {
		let pack = match &self.attestation {
			Some(why) => self.attested(remote, why)?,
			None => self.archived(remote)?,
		};
		Ok(pack.with_source(remote.spec.to_string()))
	}

	/// The pack `remote` asks for from the source's archive, downloaded once the team policy allows the source, or
	/// from the cache when it pins a cached digest.
	fn archived(&self, remote: &Remote<'_>) -> Result<Pack, SourceError> {
		if let (Some(cache), Some(digest)) = (&self.cache, remote.pinned)
			&& let Some(pack) = cache.get(&digest)?
		{
			return Ok(pack);
		}
		self.admit(remote.written)?;
		let (files, pack) = member_pack(self.archive_files(remote.spec)?, remote, true)?;
		if let Some(cache) = &self.cache {
			cache.put(&pack.digest(), &files)?;
		}
		Ok(pack)
	}

	/// The files of the archive at `spec`, in its folder, with the signature beside a tarball.
	fn archive_files(&self, spec: &PackSpec) -> Result<Files, SourceError> {
		let mut files = strip_common_root(self.download(spec)?);
		if let PackSpec::Tarball(url) = spec {
			self.add_signature_beside(&mut files, url);
		}
		Ok(match spec_dir(spec) {
			Some(dir) => format::subtree(files, dir),
			None => files,
		})
	}

	/// The pack `remote` asks for from a release tarball of a GitHub repository, attested by that repository from the
	/// release's tag, which `gh` checks on every load: the tarball the cache keeps with the pinned digest, else the
	/// one downloaded once the team policy allows the source. Nothing reads the tarball before it verifies, and only a
	/// pack whose tarball verified is cached.
	fn attested(&self, remote: &Remote<'_>, why: &str) -> Result<Pack, SourceError> {
		let target = release_target(remote, why)?;
		self
			.attestations
			.ready()
			.map_err(|error| attestation_error(&error, &target.label(), &target.repository(), why))?;
		if let Some(pack) = self.cached_release(remote, &target, why)? {
			return Ok(pack);
		}
		self.admit(remote.written)?;
		let (release, tarball) = self.download_release(&target)?;
		self.verify_release(&tarball, &release, why)?;
		let files = strip_common_root(unpack(&tarball, false)?);
		let signature = if lacks_signature(&files) {
			self.signature_beside(&release.url)
		} else {
			None
		};
		let (files, pack) = release_pack(files, signature.clone(), remote, &target, &release)?;
		if let Some(cache) = &self.cache {
			cache.put(&pack.digest(), &files)?;
			cache.put_release(&pack.digest(), &release.file, &tarball, signature.as_deref())?;
		}
		Ok(pack.with_attestation(release.repository))
	}

	/// The pinned pack from the release tarball the cache keeps with its digest, read once `gh` verifies that tarball
	/// again; `None` when the cache keeps none, or one that does not hold the pinned pack.
	fn cached_release(&self, remote: &Remote<'_>, target: &Target, why: &str) -> Result<Option<Pack>, SourceError> {
		let (Some(cache), Some(digest)) = (&self.cache, remote.pinned) else {
			return Ok(None);
		};
		let Some(cached) = cache.release(&digest)? else {
			return Ok(None);
		};
		let release = target.release(&cached.file);
		self.verify_release(&cached.tarball, &release, why)?;
		let Ok(files) = unpack(&cached.tarball, false) else {
			return Ok(None);
		};
		let signature = cached.signature.and_then(signature_text);
		Ok(
			match release_pack(strip_common_root(files), signature, remote, target, &release) {
				Ok((_, pack)) if pack.digest() == digest => Some(pack.with_attestation(release.repository)),
				_ => None,
			},
		)
	}

	/// Checks the attestation of `tarball`, the release tarball `release`, as `why` requires.
	fn verify_release(&self, tarball: &[u8], release: &Release, why: &str) -> Result<(), SourceError> {
		self
			.attestations
			.verify(tarball, &release.file, &release.repository, &release.tag)
			.map_err(|error| attestation_error(&error, &release.url, &release.repository, why))
	}

	/// Downloads the release tarball `target` names: a tarball URL as it is; for a `gh:` source, the tarball of the
	/// pack named, `<pack>-<version>.tar.gz`, else, when the release has no such file, its one pack tarball.
	fn download_release(&self, target: &Target) -> Result<(Release, Vec<u8>), SourceError> {
		let headers = self.credentials.headers(GITHUB_HOST)?;
		let release = match &target.wanted {
			Wanted::Url(release) => release.clone(),
			Wanted::Tag { owner, repo, tag, pack } => {
				if let Some(file) = target.named_file() {
					let release = Release::of(owner, repo, tag, &file);
					match self.fetch.get(&release.url, &headers) {
						Ok(tarball) => return Ok((release, tarball)),
						Err(error) if !error.reason.contains("HTTP 404") => return Err(SourceError::Fetch(error)),
						Err(_) => {}
					}
				}
				Release::of(
					owner,
					repo,
					tag,
					&self.release_tarball(owner, repo, tag, pack.as_deref())?,
				)
			}
		};
		let tarball = self.get(&release.url, GITHUB_HOST, &headers)?;
		Ok((release, tarball))
	}

	/// Adds the signature served beside the tarball at `url` to `files`, a pack without its own.
	fn add_signature_beside(&self, files: &mut Files, url: &str) {
		if lacks_signature(files)
			&& let Some(signature) = self.signature_beside(url)
		{
			files.insert(SIGNATURE_FILE.to_owned(), signature);
		}
	}

	/// Refuses `spec` unless it can come from a GitHub release tarball, which an attestation can name: a `gh:` source,
	/// at the root of its repository or in a `packs/<name>` folder, a tarball on GitHub's releases, or a namespace that
	/// points to one of them.
	fn attestable(&self, spec: &PackSpec, why: &str) -> Result<(), SourceError> {
		let (target, written) = match spec {
			PackSpec::Alias { namespace, .. } => {
				let target = self.namespace(namespace)?;
				let inner = match &target {
					Namespace::Fixed(inner) => inner.clone(),
					Namespace::Tagged(_) => target.at("<tag>"),
				};
				(inner, format!("`{spec}` (`{target}`)"))
			}
			other => (other.clone(), format!("`{spec}`")),
		};
		let attestable = match &target {
			PackSpec::GitHub { .. } => attested_folder(&target, &written, why).map(|_| true)?,
			PackSpec::Tarball(url) => github_release(url).is_some(),
			_ => false,
		};
		if attestable {
			Ok(())
		} else {
			Err(not_attestable(&written, why))
		}
	}

	/// The name of the one pack tarball of the GitHub release `tag` of `owner/repo`, from the GitHub API: a `.tar.gz`
	/// or `.tgz` asset, named for the version that the tag names for `pack`, or for the tag alone.
	fn release_tarball(&self, owner: &str, repo: &str, tag: &str, pack: Option<&str>) -> Result<String, SourceError> {
		let url = format!("https://api.github.com/repos/{owner}/{repo}/releases/tags/{tag}");
		let headers = self.credentials.headers(GITHUB_HOST)?;
		let body = self.get(&url, GITHUB_HOST, &headers)?;
		let release: serde_json::Value = serde_json::from_slice(&body)
			.map_err(|error| SourceError::NotFound(format!("`{url}` did not describe a release: {error}")))?;
		let version = pack
			.and_then(|pack| tag_version(tag, pack))
			.or_else(|| tag_version(tag, ""));
		let tarballs: Vec<&str> = release["assets"]
			.as_array()
			.into_iter()
			.flatten()
			.filter_map(|asset| asset["name"].as_str())
			.filter(|name| is_tarball_name(name))
			.filter(|name| {
				version.as_ref().is_none_or(|version| {
					name.ends_with(&format!("-{version}.tar.gz")) || name.ends_with(&format!("-{version}.tgz"))
				})
			})
			.collect();
		match tarballs.as_slice() {
			[file] => Ok((*file).to_owned()),
			[] => Err(SourceError::NotFound(format!(
				"the GitHub release `{tag}` of `{owner}/{repo}` has no pack tarball, such as the `<name>-<version>.tar.gz` that `cuilo pack publish` uploads, so there is no attestation of `gh:{owner}/{repo}@{tag}` to check"
			))),
			many => Err(SourceError::NotFound(format!(
				"the GitHub release `{tag}` of `{owner}/{repo}` has several pack tarballs ({}); load the one you want by its URL, `https://github.com/{owner}/{repo}/releases/download/{tag}/<file>`",
				many.join(", ")
			))),
		}
	}
}

/// The release tarball `remote` loads where `why` requires attestations: a tarball URL of a GitHub release as it is;
/// for a `gh:` source, the release of its tag, with the tarball that `cuilo pack publish` uploads for the pack that a
/// namespace or a `packs/<name>` folder names.
fn release_target(remote: &Remote<'_>, why: &str) -> Result<Target, SourceError> {
	let written = format!("`{}`", remote.spec);
	match remote.spec {
		PackSpec::Tarball(url) => github_release(url)
			.map(|release| Target {
				wanted: Wanted::Url(release),
				folder: None,
			})
			.ok_or_else(|| not_attestable(&written, why)),
		PackSpec::GitHub {
			owner, repo, reference, ..
		} => {
			let folder = attested_folder(remote.spec, &written, why)?;
			let pack = match (folder, remote.member) {
				(Some(folder), Some(member)) if folder != member.name => {
					return Err(SourceError::NotFound(format!(
						"no pack `{}` at {written}, the folder of the pack `{folder}`",
						member.name
					)));
				}
				(Some(folder), _) => Some(folder),
				(None, member) => member.map(|member| member.name),
			};
			Ok(Target {
				wanted: Wanted::Tag {
					owner: owner.clone(),
					repo: repo.clone(),
					tag: reference.clone(),
					pack: pack.map(str::to_owned),
				},
				folder: folder.map(str::to_owned),
			})
		}
		_ => Err(not_attestable(&written, why)),
	}
}

/// The pack name of a `gh:` source's folder, `packs/<name>`, the folder of the pack whose release tarball stands for
/// it; `written` names the source in the error that any other folder gets, since `why` requires an attestation.
fn attested_folder<'a>(spec: &'a PackSpec, written: &str, why: &str) -> Result<Option<&'a str>, SourceError> {
	let PackSpec::GitHub {
		owner,
		repo,
		dir: Some(dir),
		reference,
	} = spec
	else {
		return Ok(None);
	};
	match dir
		.strip_prefix(&format!("{COLLECTION_DIR}/"))
		.filter(|name| !name.contains('/'))
	{
		Some(name) => Ok(Some(name)),
		None => Err(SourceError::Attestation(format!(
			"{written} loads the folder `{dir}` of `{owner}/{repo}`, and {why} requires a GitHub attestation of a release tarball, which cuilo finds for a folder only when it is `{COLLECTION_DIR}/<name>`, the folder of the pack `<name>`; load the pack from its release tarball's URL, e.g. `https://github.com/{owner}/{repo}/releases/download/{reference}/<name>-<version>.tar.gz`"
		))),
	}
}

/// The pack in `files`, unpacked from `release`, the release tarball of `remote`, with `signature` when it has none of
/// its own, as [`member_pack`] reads it: named as the namespace asks, except in one that points to one version, and as
/// the `packs/<name>` folder `target` names.
fn release_pack(
	mut files: Files,
	signature: Option<Vec<u8>>,
	remote: &Remote<'_>,
	target: &Target,
	release: &Release,
) -> Result<(Files, Pack), SourceError> {
	if let Some(signature) = signature
		&& lacks_signature(&files)
	{
		files.insert(SIGNATURE_FILE.to_owned(), signature);
	}
	let named = remote.member.is_some_and(|member| !member.fixed);
	let (files, pack) = member_pack(files, remote, named)?;
	match &target.folder {
		Some(folder) if pack.manifest().name.as_str() != folder => Err(SourceError::NotFound(format!(
			"`{}` loads the folder `{COLLECTION_DIR}/{folder}`, but the release tarball `{}` holds the pack `{}`, not `{folder}`; load the pack you want by its release tarball's URL",
			remote.spec,
			release.url,
			pack.manifest().name
		))),
		_ => Ok((files, pack)),
	}
}

/// The pack in `files`, the archive or release tarball of `remote`, without what `cuilo pack build` leaves out of a
/// release tarball: the member a namespace asks for at `packs/<member>/`, else the pack at the root, which must then
/// have the member's name when `named`.
fn member_pack(files: Files, remote: &Remote<'_>, named: bool) -> Result<(Files, Pack), SourceError> {
	let (files, at_root) = match remote.member {
		Some(member) => select_member(files, member.name),
		None => (files, None),
	};
	let files = as_built(files);
	if !files.contains_key(PACK_MANIFEST) {
		return Err(SourceError::NotFound(format!(
			"`{}` has no `{PACK_MANIFEST}`",
			remote.spec
		)));
	}
	let pack = Pack::from_files(files.clone())?;
	match at_root {
		Some(member) if named => Ok((files, root_member(pack, member, remote.spec)?)),
		_ => Ok((files, pack)),
	}
}

/// `files`, a pack's, without what `cuilo pack build` leaves out of its release tarball: the entries at its root whose
/// names start with `.`, such as `.gitignore` and `.github/`, and its `dist` folder; so a pack has one digest from its
/// repository's archive and from its release tarball.
fn as_built(files: Files) -> Files {
	files
		.into_iter()
		.filter(|(path, _)| {
			let top = path.split('/').next().unwrap_or_default();
			!top.starts_with('.') && top != BUILD_DIR
		})
		.collect()
}

/// Whether `files` hold a pack without its own signature.
fn lacks_signature(files: &Files) -> bool {
	files.contains_key(PACK_MANIFEST) && !files.contains_key(SIGNATURE_FILE)
}

/// The folder of a `gh:` or `git:` source inside its repository.
fn spec_dir(spec: &PackSpec) -> Option<&str> {
	match spec {
		PackSpec::GitHub { dir, .. } | PackSpec::Git { dir, .. } => dir.as_deref(),
		_ => None,
	}
}

/// The error for a source that no attestation can name, which `why` requires.
fn not_attestable(source: &str, why: &str) -> SourceError {
	SourceError::Attestation(format!(
		"{source} is not a release of a GitHub repository, so it has no GitHub attestation, and {why} requires one for every pack but official ones; load the pack from the tarball that `cuilo pack publish` uploads to its repository's release, e.g. `https://github.com/<owner>/<repo>/releases/download/<tag>/<name>-<version>.tar.gz`, or from a `gh:` source"
	))
}

/// The error for the release tarball at `url`, whose attestation from `repository` did not verify as `why` requires.
fn attestation_error(error: &AttestationError, url: &str, repository: &str, why: &str) -> SourceError {
	SourceError::Attestation(match error {
		AttestationError::NoGh => format!(
			"{why} requires a GitHub attestation of `{url}`, which cuilo checks with the GitHub CLI, but `gh` is not on PATH; install it from https://cli.github.com and sign in with `gh auth login`"
		),
		AttestationError::Refused(message) => format!(
			"`{url}` has no GitHub attestation from `{repository}` that verifies, and {why} requires one; `gh attestation verify` says: {message}. The release must be built and attested in `{repository}` with `actions/attest-build-provenance`, as the workflow of `cuilo pack ci` does, and `gh` must be signed in (`gh auth status`)"
		),
		AttestationError::Digest { sha256, .. } => format!(
			"no GitHub attestation from `{repository}` names the SHA-256 {sha256} of `{url}`, and {why} requires one: the tarball was changed after it was attested, or never attested"
		),
		AttestationError::Run(_) | AttestationError::Output(_) => {
			format!("cuilo could not check the GitHub attestation of `{url}`, which {why} requires: {error}")
		}
	})
}

/// The release tarball at `url` when it is one on GitHub's releases,
/// `https://github.com/<owner>/<name>/releases/download/<tag>/<file>`.
fn github_release(url: &str) -> Option<Release> {
	let rest = url.strip_prefix("https://github.com/")?;
	if rest.contains(['?', '#']) {
		return None;
	}
	let mut parts = rest.splitn(5, '/');
	let (owner, repo) = (parts.next()?, parts.next()?);
	if parts.next()? != "releases" || parts.next()? != "download" {
		return None;
	}
	let (tag, file) = parts.next()?.rsplit_once('/')?;
	let valid = |part: &str| {
		!part.is_empty()
			&& part.len() <= 100
			&& !part.starts_with('.')
			&& part
				.chars()
				.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
	};
	(valid(owner) && valid(repo) && !tag.is_empty() && !tag.split('/').any(str::is_empty) && is_tarball_name(file)).then(
		|| Release {
			repository: format!("{owner}/{repo}").to_ascii_lowercase(),
			tag: tag.to_owned(),
			url: url.to_owned(),
			file: file.to_owned(),
		},
	)
}

/// Whether `name` is the file name of a pack tarball: `.tar.gz` or `.tgz`, without folders or a leading `.`.
pub(crate) fn is_tarball_name(name: &str) -> bool {
	let lower = name.to_ascii_lowercase();
	!name.starts_with('.')
		&& name.len() <= 255
		&& name
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
		&& [".tar.gz", ".tgz"].iter().any(|suffix| lower.ends_with(suffix))
}

#[cfg(feature = "remote")]
fn default_fetch() -> Arc<dyn Fetch> {
	Arc::new(crate::transport::HttpsFetch::default())
}

#[cfg(not(feature = "remote"))]
fn default_fetch() -> Arc<dyn Fetch> {
	Arc::new(Offline)
}

#[cfg(feature = "remote")]
fn default_git() -> Arc<dyn Git> {
	Arc::new(crate::transport::SystemGit::default())
}

#[cfg(not(feature = "remote"))]
fn default_git() -> Arc<dyn Git> {
	Arc::new(NoGit)
}

impl Resolver {
	/// Every file of a remote archive source.
	fn download(&self, spec: &PackSpec) -> Result<BTreeMap<String, Vec<u8>>, SourceError> {
		match spec {
			PackSpec::Git { url, reference, .. } => Ok(unpack_tar(&self.git.archive(url, reference)?, false)?),
			PackSpec::GitHub { .. } => {
				let headers = self.credentials.headers(GITHUB_HOST)?;
				let url = if headers.is_empty() {
					spec.archive_url()
				} else {
					github_api_url(spec)
				};
				let url = url.ok_or_else(|| SourceError::NotFound(format!("`{spec}` is not remote")))?;
				Ok(unpack(&self.get(&url, GITHUB_HOST, &headers)?, false)?)
			}
			PackSpec::Tarball(url) => {
				let host = transport::host(url).unwrap_or_default();
				let headers = self.credentials.headers(&host)?;
				Ok(unpack(&self.get(url, &host, &headers)?, false)?)
			}
			PackSpec::Official(_) | PackSpec::Path(_) | PackSpec::Registry(_) | PackSpec::Alias { .. } => {
				Err(SourceError::NotFound(format!("`{spec}` is not a remote archive")))
			}
		}
	}

	/// The pack the registry item `item` builds for this project. It is pinned by the items it was built from rather
	/// than by its files, which follow the project and the runtime that converts its TypeScript; with `pinned`, cached
	/// items that hash to it build it again, offline and after the registry changed them. An item the cache lacks
	/// downloads only from a source the team policy allows.
	fn registry_item(&self, spec: &PackSpec, item: &str, pinned: Option<Digest>) -> Result<Pack, SourceError> {
		let mut project = Project::new(&self.root, &self.registry);
		if let Some(strip) = &self.strip {
			project = project.with_strip(strip.clone());
		}
		let cached = match pinned {
			Some(digest) => self.cached_items(&digest)?,
			None => None,
		}
		.unwrap_or_default();
		let built = pack_files(item, &project, &|url| {
			if let Some(text) = cached.get(url) {
				return Ok(text.as_bytes().to_vec());
			}
			self.admit(spec)?;
			let host = transport::host(url).unwrap_or_default();
			let headers = self.credentials.headers(&host)?;
			self.get(url, &host, &headers)
		})?;
		let digest = built.items.digest();
		if let Some(cache) = &self.cache {
			let items = serde_json::to_vec(&built.items).map_err(|error| SourceError::Registry(error.to_string()))?;
			cache
				.registry()
				.put(&digest, &BTreeMap::from([(ITEMS_FILE.to_owned(), items)]))?;
		}
		Ok(
			Pack::from_files(built.files)?
				.with_digest(digest)
				.with_source(spec.to_string()),
		)
	}

	/// The registry items cached with `digest`, when they still hash to it.
	fn cached_items(&self, digest: &Digest) -> Result<Option<Items>, SourceError> {
		let Some(cache) = &self.cache else {
			return Ok(None);
		};
		Ok(
			cache
				.registry()
				.file(digest, ITEMS_FILE)?
				.and_then(|bytes| serde_json::from_slice::<Items>(&bytes).ok())
				.filter(|items| items.digest() == *digest),
		)
	}

	/// The signature served beside the tarball at `url`, at the same URL with `.minisig` added to its path; none when
	/// it cannot be downloaded or is not a minisign signature, so a host's error page counts as no signature.
	fn signature_beside(&self, url: &str) -> Option<Vec<u8>> {
		let split = url.find(['?', '#']).unwrap_or(url.len());
		let url = format!("{}{SIGNATURE_SUFFIX}{}", &url[..split], &url[split..]);
		let host = transport::host(&url).unwrap_or_default();
		let headers = self.credentials.headers(&host).ok()?;
		signature_text(self.fetch.get(&url, &headers).ok()?)
	}

	/// Downloads `url`, suggesting credentials when a host without them refuses.
	fn get(&self, url: &str, host: &str, headers: &[Header]) -> Result<Vec<u8>, SourceError> {
		self.fetch.get(url, headers).map_err(|mut error| {
			let refused = ["HTTP 401", "HTTP 403", "HTTP 404"]
				.iter()
				.any(|status| error.reason.contains(status));
			if refused && headers.is_empty() {
				let hint = if self.credentials.configured(host) {
					format!("; the token variable for `{host}` in your user config is not set")
				} else {
					format!(
						"; if the source is private, add `[auth.\"{host}\"]` with `env = \"YOUR_TOKEN_VARIABLE\"` to your user config"
					)
				};
				error.reason += &hint;
			}
			SourceError::Fetch(error)
		})
	}
}

/// The directory listing `source` names, `<namespace>/<pack>` or `<namespace>/<pack>@<version>`, with the version.
#[must_use]
pub fn listed_source(source: &str) -> Option<(ListingId, Option<Version>)> {
	let (id, version) = match source.split_once('@') {
		Some((id, version)) => (
			id,
			Some(Version::parse(version.strip_prefix('v').unwrap_or(version)).ok()?),
		),
		None => (source, None),
	};
	Some((id.parse().ok()?, version))
}

/// Whether `path` is a `.tar.gz` or `.tgz` file rather than a pack folder.
fn is_tarball_file(path: &Path) -> bool {
	let name = path
		.file_name()
		.unwrap_or_default()
		.to_string_lossy()
		.to_ascii_lowercase();
	[".tar.gz", ".tgz"].iter().any(|suffix| name.ends_with(suffix)) && path.is_file()
}

/// The pack in the tarball at `path`, signed by `pack.minisig` inside it or else by the signature file beside it.
fn load_tarball(path: &Path) -> Result<Pack, SourceError> {
	let io = |source| PackError::Io {
		path: path.to_path_buf(),
		source,
	};
	let mut bytes = Vec::new();
	fs::File::open(path)
		.and_then(|file| file.take(transport::MAX_DOWNLOAD + 1).read_to_end(&mut bytes))
		.map_err(io)?;
	if bytes.len() as u64 > transport::MAX_DOWNLOAD {
		return Err(SourceError::NotFound(format!(
			"`{}` is larger than {} bytes",
			path.display(),
			transport::MAX_DOWNLOAD
		)));
	}
	let mut files = strip_common_root(unpack(&bytes, false)?);
	if !files.contains_key(PACK_MANIFEST) {
		return Err(SourceError::NotFound(format!(
			"`{}` has no `{PACK_MANIFEST}`",
			path.display()
		)));
	}
	let mut beside = path.as_os_str().to_owned();
	beside.push(SIGNATURE_SUFFIX);
	if !files.contains_key(SIGNATURE_FILE)
		&& let Some(signature) = fs::read(&beside).ok().and_then(signature_text)
	{
		files.insert(SIGNATURE_FILE.to_owned(), signature);
	}
	Ok(Pack::from_files(files)?)
}

/// `bytes` when they hold a minisign signature small enough to be one.
fn signature_text(bytes: Vec<u8>) -> Option<Vec<u8>> {
	let text = std::str::from_utf8(&bytes).ok()?;
	(bytes.len() <= MAX_SIGNATURE_SIZE && minisign_verify::Signature::decode(text).is_ok()).then_some(bytes)
}

/// Refuses `loaded`, the pack that the namespace source `spec` found through `target`, unless it has the version its
/// tag names, and, where `target` picks among a repository's tags, the name `spec` asks for.
fn check_member(spec: &PackSpec, target: &Namespace, loaded: &Pack) -> Result<(), SourceError> {
	let PackSpec::Alias {
		namespace,
		pack,
		reference,
	} = spec
	else {
		return Ok(());
	};
	let manifest = loaded.manifest();
	if matches!(target, Namespace::Tagged(_)) && manifest.name.as_str() != pack {
		return Err(SourceError::NotFound(format!(
			"`{spec}` is pack `{}`, not `{pack}`: namespace `{namespace}` is `{target}`, which picks among the repository's tags, so it takes only the pack named as you ask for it; any tag pushed to that repository could otherwise hold another pack",
			manifest.name
		)));
	}
	let tagged = reference.as_deref().and_then(|reference| tag_version(reference, pack));
	match tagged.filter(|tag| *tag != manifest.version) {
		Some(tag) => Err(SourceError::TagVersion {
			spec: spec.to_string(),
			tag,
			found: manifest.version.clone(),
		}),
		None => Ok(()),
	}
}

/// The version a tag names for `member`: `v1.2.0` or `1.2.0`, or `<member>/v1.2.0` in a collection whose packs
/// are tagged one by one.
fn tag_version(tag: &str, member: &str) -> Option<Version> {
	let tag = tag.strip_prefix(&format!("{member}/")).unwrap_or(tag);
	Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()
}

/// The versions `tags` name for `member`, lowest first: its own `<member>/v…` tags when it has any, else the
/// repository's `v…` tags; a tag that no source can name, such as one with build metadata, `v1.0.0+build.5`, is left
/// out.
fn version_tags(tags: &[String], member: &str) -> Vec<(Version, String)> {
	let prefix = format!("{member}/");
	let own: Vec<&String> = tags.iter().filter(|tag| tag.starts_with(&prefix)).collect();
	let chosen: Vec<&String> = if own.is_empty() {
		tags.iter().filter(|tag| !tag.contains('/')).collect()
	} else {
		own
	};
	let mut versions: Vec<(Version, String)> = chosen
		.into_iter()
		.filter(|tag| is_reference(tag))
		.filter_map(|tag| Some((tag_version(tag, member)?, tag.clone())))
		.collect();
	versions.sort();
	versions.dedup_by(|a, b| a.0 == b.0);
	versions
}

/// Removes the single top folder that release archives wrap their content in.
fn strip_common_root(files: BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
	let mut roots = files.keys().map(|path| path.split_once('/').map(|(root, _)| root));
	let common = match roots.next() {
		Some(Some(first)) if roots.all(|root| root == Some(first)) => Some(first.to_owned()),
		_ => None,
	};
	match common {
		Some(root) if !files.contains_key(PACK_MANIFEST) => format::subtree(files, &root),
		_ => files,
	}
}

/// The files of the pack `member` of a collection, `packs/<member>/`; else every file, with `member` to check that the
/// pack at the root has that name.
fn select_member(files: BTreeMap<String, Vec<u8>>, member: &str) -> (BTreeMap<String, Vec<u8>>, Option<&str>) {
	if files.contains_key(&format!("{COLLECTION_DIR}/{member}/{PACK_MANIFEST}")) {
		(format::subtree(files, &format!("{COLLECTION_DIR}/{member}")), None)
	} else {
		(files, Some(member))
	}
}

/// The pack `member` of the collection folder `dir`, from `spec`: `packs/<member>/`, else the pack at its root when
/// it has that name.
fn collection_member(dir: &Path, member: &str, spec: &PackSpec) -> Result<Pack, SourceError> {
	let nested = dir.join(COLLECTION_DIR).join(member);
	if nested.join(PACK_MANIFEST).is_file() {
		Ok(Pack::load(&nested)?)
	} else {
		root_member(Pack::load(dir)?, member, spec)
	}
}

/// `pack`, the pack at the root of `spec`, which has no `packs/<member>/`, when it is named `member`.
fn root_member(pack: Pack, member: &str, spec: &PackSpec) -> Result<Pack, SourceError> {
	if pack.manifest().name.as_str() == member {
		Ok(pack)
	} else {
		Err(SourceError::NotFound(format!(
			"no pack `{member}` at `{spec}`: it has no `{COLLECTION_DIR}/{member}/{PACK_MANIFEST}`, and the pack at its root is `{}`",
			pack.manifest().name
		)))
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Mutex;

	use super::*;
	use crate::format::archive_tests::tarball;
	use crate::signing::tests::TestKey;
	use crate::transport::{FetchError, SystemGit};

	const PACK: &str = "schema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\n";
	const PIECE: &str = "schema_version = 1\nname = \"atom\"\ntarget = \"src\"\n";

	/// Serves one archive and records every URL asked for.
	#[derive(Debug, Default)]
	struct Served {
		body: Vec<u8>,
		asked: Mutex<Vec<String>>,
	}

	impl Fetch for Served {
		fn get(&self, url: &str, headers: &[Header]) -> Result<Vec<u8>, FetchError> {
			let sent: Vec<&str> = headers.iter().map(Header::name).collect();
			self
				.asked
				.lock()
				.map(|mut asked| asked.push(format!("{url} {}", sent.join(",")).trim_end().to_owned()))
				.ok();
			Ok(self.body.clone())
		}
	}

	fn served(files: &[(&str, &str)]) -> Arc<Served> {
		Arc::new(Served {
			body: tarball(files),
			..Served::default()
		})
	}

	fn pack_files(prefix: &str, atom: &str) -> Vec<(String, String)> {
		vec![
			(format!("{prefix}pack.toml"), PACK.to_owned()),
			(format!("{prefix}pieces/atom/piece.toml"), PIECE.to_owned()),
			(format!("{prefix}pieces/atom/files/atom.ts"), atom.to_owned()),
		]
	}

	fn tar(files: &[(String, String)]) -> Arc<Served> {
		let borrowed: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
		served(&borrowed)
	}

	fn resolver(fetch: Arc<Served>, cache: &tempfile::TempDir) -> Resolver {
		Resolver::new(cache.path())
			.fetch(fetch)
			.cache(Some(Cache::new(cache.path().join("cache"))))
	}

	/// Answers every download with HTTP 404, as GitHub does for private repositories.
	#[derive(Debug)]
	struct NotFound;

	impl Fetch for NotFound {
		fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
			Err(FetchError {
				url: url.to_owned(),
				reason: "the server answered HTTP 404".to_owned(),
			})
		}
	}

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

	fn github_token() -> Credentials {
		let auth = cuilo_core::workspace::HostAuth {
			env: "GITHUB_TOKEN".to_owned(),
			header: "Authorization".to_owned(),
			scheme: "Bearer".to_owned(),
		};
		Credentials::new(BTreeMap::from([("github.com".to_owned(), auth)]))
			.with_env(|name| (name == "GITHUB_TOKEN").then(|| "ghp_secret".to_owned()))
	}

	#[test]
	fn github_with_a_token_should_use_the_api_archive_and_send_the_header() {
		let fetch = tar(&pack_files("acme-packs-abc/", "x\n"));
		let dir = tempfile::tempdir().unwrap();

		resolver(fetch.clone(), &dir)
			.credentials(github_token())
			.resolve("gh:acme/packs@v1.0.0", None)
			.unwrap();

		assert_eq!(
			*fetch.asked.lock().unwrap(),
			["https://api.github.com/repos/acme/packs/tarball/v1.0.0 Authorization"]
		);
	}

	#[test]
	fn tarball_should_send_only_its_hosts_credentials() {
		let fetch = tar(&pack_files("ui/", "x\n"));
		let dir = tempfile::tempdir().unwrap();

		resolver(fetch.clone(), &dir)
			.credentials(github_token())
			.resolve("https://example.com/ui-1.0.0.tar.gz", None)
			.unwrap();

		assert_eq!(
			*fetch.asked.lock().unwrap(),
			[
				"https://example.com/ui-1.0.0.tar.gz",
				"https://example.com/ui-1.0.0.tar.gz.minisig"
			]
		);
	}

	#[test]
	fn a_refused_download_should_suggest_credentials() {
		let dir = tempfile::tempdir().unwrap();

		let error = Resolver::new(dir.path())
			.fetch(Arc::new(NotFound))
			.cache(None)
			.resolve("gh:acme/private@v1.0.0", None)
			.unwrap_err()
			.to_string();

		assert!(error.contains("[auth.\"github.com\"]"), "{error}");
	}

	#[test]
	fn git_source_should_load_a_pack_from_a_repository_folder() {
		let files = pack_files("packs/ui/", "x\n");
		let borrowed: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
		let repo = crate::transport::git_tests::repository(&borrowed);
		let dir = tempfile::tempdir().unwrap();

		let pack = Resolver::new(dir.path())
			.git(Arc::new(LocalGit(repo.path().to_path_buf())))
			.cache(None)
			.resolve("git:git@example.com:acme/packs.git//packs/ui@v1.0.0", None)
			.unwrap();

		assert_eq!(pack.manifest().name.as_str(), "acme-ui");
		assert_eq!(
			pack.source(),
			Some("git:git@example.com:acme/packs.git//packs/ui@v1.0.0")
		);
	}

	fn signing(require: bool) -> Trust {
		Trust::new(&cuilo_core::workspace::SigningConfig {
			require,
			keys: BTreeMap::from([("acme".to_owned(), crate::signing::tests::TRUSTED_KEY.to_owned())]),
			revoked: Vec::new(),
			attestations: false,
		})
		.unwrap()
	}

	#[test]
	fn a_signed_download_should_carry_its_signer() {
		let mut files = pack_files("packs-1.0.0/", "x\n");
		files.push((
			"packs-1.0.0/pack.minisig".to_owned(),
			crate::signing::tests::TRUSTED_SIG.to_owned(),
		));
		let dir = tempfile::tempdir().unwrap();

		let pack = resolver(tar(&files), &dir)
			.trust(signing(true))
			.resolve("gh:acme/packs@v1.0.0", None)
			.unwrap();

		assert_eq!(pack.signer(), Some(crate::signing::tests::TRUSTED_KEY));
	}

	/// Serves each URL's own body, and HTTP 404 for the rest.
	#[derive(Debug, Default)]
	struct ByUrl(BTreeMap<String, Vec<u8>>);

	impl Fetch for ByUrl {
		fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
			self.0.get(url).cloned().ok_or_else(|| FetchError {
				url: url.to_owned(),
				reason: "the server answered HTTP 404".to_owned(),
			})
		}
	}

	const UI_TARBALL: &str = "https://example.com/r/ui-1.0.0.tar.gz?download=1";

	/// The `acme-ui` tarball with `atom` as its template, and `signature` beside it at `UI_TARBALL`.
	fn tarball_beside(atom: &str, signature: Option<&str>) -> Arc<ByUrl> {
		let files = pack_files("ui-1.0.0/", atom);
		let borrowed: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
		let mut served = BTreeMap::from([(UI_TARBALL.to_owned(), tarball(&borrowed))]);
		if let Some(signature) = signature {
			served.insert(
				"https://example.com/r/ui-1.0.0.tar.gz.minisig?download=1".to_owned(),
				signature.as_bytes().to_vec(),
			);
		}
		Arc::new(ByUrl(served))
	}

	fn uncached(fetch: Arc<ByUrl>, trust: Trust) -> Resolver {
		Resolver::new(std::env::temp_dir())
			.fetch(fetch)
			.cache(None)
			.trust(trust)
	}

	#[test]
	fn a_tarball_should_be_signed_by_the_signature_beside_it() {
		let signed = uncached(
			tarball_beside("x\n", Some(crate::signing::tests::TRUSTED_SIG)),
			signing(true),
		)
		.resolve(UI_TARBALL, None)
		.unwrap();
		let tampered = uncached(
			tarball_beside("tampered\n", Some(crate::signing::tests::TRUSTED_SIG)),
			signing(false),
		)
		.resolve(UI_TARBALL, None)
		.unwrap_err();

		assert_eq!(signed.signer(), Some(crate::signing::tests::TRUSTED_KEY));
		assert!(tampered.to_string().contains("does not match its files"), "{tampered}");
	}

	#[test]
	fn a_page_that_is_not_a_signature_beside_a_tarball_should_count_as_no_signature() {
		let page = "<!doctype html><title>Not found</title>";

		let relaxed = uncached(tarball_beside("x\n", Some(page)), signing(false)).resolve(UI_TARBALL, None);
		let strict = uncached(tarball_beside("x\n", Some(page)), signing(true)).resolve(UI_TARBALL, None);
		let missing = uncached(tarball_beside("x\n", None), signing(false)).resolve(UI_TARBALL, None);

		assert_eq!(relaxed.unwrap().signer(), None);
		assert!(strict.unwrap_err().to_string().contains("is not signed"));
		assert_eq!(missing.unwrap().signer(), None);
	}

	#[test]
	fn a_local_tarball_should_load_with_the_signature_beside_it() {
		let dir = tempfile::tempdir().unwrap();
		let files = pack_files("ui-1.0.0/", "x\n");
		let borrowed: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
		std::fs::create_dir(dir.path().join("dist")).unwrap();
		std::fs::write(dir.path().join("dist/ui-1.0.0.tar.gz"), tarball(&borrowed)).unwrap();
		std::fs::write(
			dir.path().join("dist/ui-1.0.0.tar.gz.minisig"),
			crate::signing::tests::TRUSTED_SIG,
		)
		.unwrap();
		let resolver = Resolver::new(dir.path()).cache(None).trust(signing(true));

		let pack = resolver.resolve("./dist/ui-1.0.0.tar.gz", None).unwrap();
		std::fs::write(dir.path().join("dist/ui-1.0.0.tar.gz.minisig"), "garbage").unwrap();
		let unsigned = resolver.resolve("./dist/ui-1.0.0.tar.gz", None).unwrap_err();

		assert_eq!(pack.signer(), Some(crate::signing::tests::TRUSTED_KEY));
		assert_eq!(pack.source(), Some("path:./dist/ui-1.0.0.tar.gz"));
		assert_eq!(pack.manifest().name.as_str(), "acme-ui");
		assert!(unsigned.to_string().contains("is not signed"), "{unsigned}");
	}

	#[test]
	fn required_signatures_should_refuse_unsigned_downloads_but_not_official_packs() {
		let dir = tempfile::tempdir().unwrap();
		let resolver = resolver(tar(&pack_files("packs-1.0.0/", "x\n")), &dir).trust(signing(true));

		let unsigned = resolver.resolve("gh:acme/packs@v1.0.0", None);

		assert!(matches!(unsigned, Err(SourceError::Signature(_))), "{unsigned:?}");
		assert!(resolver.resolve("ui", None).is_ok());
	}

	#[test]
	fn offline_resolver_should_load_a_pinned_pack_from_the_cache_only() {
		let dir = tempfile::tempdir().unwrap();
		let pinned = resolver(tar(&pack_files("packs-1.0.0/", "x\n")), &dir)
			.resolve("gh:acme/packs@v1.0.0", None)
			.unwrap()
			.digest();
		let offline = resolver(Arc::new(Served::default()), &dir).offline();

		let cached = offline.resolve("gh:acme/packs@v1.0.0", Some(pinned)).unwrap();
		let unpinned = offline.resolve("gh:acme/packs@v1.0.0", None);
		let git = offline.resolve("git:git@example.com:acme/packs.git@v1.0.0", None);

		assert_eq!(cached.digest(), pinned);
		assert!(matches!(unpinned, Err(SourceError::Fetch(_))));
		assert!(matches!(git, Err(SourceError::Fetch(_))));
	}

	#[test]
	fn github_source_should_download_the_tag_and_record_its_source() {
		let fetch = tar(&pack_files("packs-1.0.0/", "x\n"));
		let dir = tempfile::tempdir().unwrap();

		let pack = resolver(fetch.clone(), &dir)
			.resolve("gh:acme/packs@v1.0.0", None)
			.unwrap();

		assert_eq!(pack.manifest().name.as_str(), "acme-ui");
		assert_eq!(pack.source(), Some("gh:acme/packs@v1.0.0"));
		assert_eq!(
			*fetch.asked.lock().unwrap(),
			["https://codeload.github.com/acme/packs/tar.gz/v1.0.0"]
		);
	}

	#[test]
	fn pinned_pack_should_load_from_the_cache_without_downloading() {
		let dir = tempfile::tempdir().unwrap();
		let first = resolver(tar(&pack_files("root/", "x\n")), &dir)
			.resolve("gh:acme/packs@v1.0.0", None)
			.unwrap();
		let offline = Arc::new(Served::default());

		let again = resolver(offline.clone(), &dir)
			.resolve("gh:acme/packs@v1.0.0", Some(first.digest()))
			.unwrap();

		assert_eq!(again.digest(), first.digest());
		assert!(offline.asked.lock().unwrap().is_empty());
	}

	#[test]
	fn pinned_pack_should_be_refused_when_the_source_changed() {
		let dir = tempfile::tempdir().unwrap();
		let pinned = resolver(tar(&pack_files("root/", "x\n")), &dir)
			.resolve("gh:acme/packs@v1.0.0", None)
			.unwrap()
			.digest();
		let other = tempfile::tempdir().unwrap();

		let result =
			resolver(tar(&pack_files("root/", "tampered\n")), &other).resolve("gh:acme/packs@v1.0.0", Some(pinned));

		assert!(matches!(result, Err(SourceError::Changed { .. })), "{result:?}");
	}

	#[test]
	fn namespace_should_pick_the_pack_from_a_collection() {
		let dir = tempfile::tempdir().unwrap();
		let mut files = pack_files("repo-v2/packs/ui/", "x\n");
		files.push(("repo-v2/README.md".to_owned(), "hi".to_owned()));
		let namespaces = BTreeMap::from([("@acme".to_owned(), "gh:acme/packs@v2".to_owned())]);

		let pack = resolver(tar(&files), &dir)
			.namespaces(namespaces)
			.resolve("@acme/ui", None)
			.unwrap();

		assert_eq!(pack.manifest().name.as_str(), "acme-ui");
		assert_eq!(pack.source(), Some("@acme/ui"));
	}

	#[test]
	fn a_pack_from_another_source_should_not_take_an_official_name() {
		let dir = tempfile::tempdir().unwrap();
		let files = [(
			"packs-1.0.0/pack.toml".to_owned(),
			"schema_version = 1\nname = \"ui\"\nversion = \"50.0.0\"\n".to_owned(),
		)];

		let error = resolver(tar(&files), &dir)
			.resolve("gh:acme/packs@v1.0.0", None)
			.unwrap_err();

		assert!(
			matches!(error, SourceError::OfficialName { ref name, .. } if name == "ui"),
			"{error:?}"
		);
	}

	#[test]
	fn pinned_should_refuse_a_record_whose_source_holds_another_pack() {
		let dir = tempfile::tempdir().unwrap();
		for (path, text) in pack_files("mine/", "x\n") {
			let file = dir.path().join(path);
			std::fs::create_dir_all(file.parent().unwrap()).unwrap();
			std::fs::write(file, text).unwrap();
		}
		let resolver = resolver(Arc::new(Served::default()), &dir);
		let digest = resolver.resolve("./mine", None).unwrap().digest();
		let record = |name: &str| PackRecord {
			name: cuilo_core::model::Name::new(name).unwrap(),
			version: "1.0.0".parse().unwrap(),
			source: Some("path:./mine".to_owned()),
			digest,
			signer: None,
			attested: None,
			requires: Vec::new(),
		};
		let lock = |name: &str| Lockfile {
			packs: vec![record(name)],
			..Lockfile::default()
		};

		let (loaded, _) = resolver.pinned(&lock("acme-ui"));
		let (renamed, failed) = resolver.pinned(&lock("date-helpers"));

		assert_eq!(loaded.len(), 1);
		assert!(renamed.is_empty());
		assert!(matches!(failed[..], [(_, SourceError::OtherPack { .. })]), "{failed:?}");
	}

	#[test]
	fn version_tags_should_prefer_a_member_s_own_tags() {
		let tags: Vec<String> = ["v1.0.0", "core/v1.1.0", "core/1.2.0", "ui/v3.0.0", "latest", "v1.0"]
			.iter()
			.map(|tag| (*tag).to_owned())
			.collect();
		let names = |member: &str| -> Vec<String> {
			version_tags(&tags, member)
				.into_iter()
				.map(|(version, tag)| format!("{version} {tag}"))
				.collect()
		};

		assert_eq!(names("core"), ["1.1.0 core/v1.1.0", "1.2.0 core/1.2.0"]);
		assert_eq!(names("ui"), ["3.0.0 ui/v3.0.0"]);
		assert_eq!(names("other"), ["1.0.0 v1.0.0"]);
	}

	#[test]
	fn the_version_tag_cases_shared_with_the_sdk_should_hold() {
		let cases = crate::spec::tests::shared_cases();
		let shared = &cases["versionTags"];
		let tags: Vec<String> = crate::spec::tests::strings(&shared["tags"])
			.into_iter()
			.map(str::to_owned)
			.collect();

		for (member, expected) in shared["members"].as_object().unwrap() {
			let names: Vec<String> = version_tags(&tags, member)
				.into_iter()
				.map(|(version, tag)| format!("{version} {tag}"))
				.collect();
			assert_eq!(names, crate::spec::tests::strings(expected), "{member}");
		}
	}

	#[test]
	fn version_tags_should_leave_out_tags_no_source_can_name() {
		let tags: Vec<String> = ["v1.0.0", "v1.0.1+build.5", "core/v2.0.0+exp", "-v3.0.0"]
			.iter()
			.map(|tag| (*tag).to_owned())
			.collect();

		assert_eq!(
			version_tags(&tags, "other"),
			[(Version::new(1, 0, 0), "v1.0.0".to_owned())]
		);
		assert_eq!(version_tags(&tags, "core"), []);
	}

	#[test]
	fn a_namespace_with_a_star_should_pass_over_tags_with_build_metadata() {
		let key = TestKey::new();
		let dir = tempfile::tempdir().unwrap();
		let version = |version: &str| {
			key.sign(
				"",
				&[
					(
						"pack.toml".to_owned(),
						format!("schema_version = 1\nname = \"core\"\nversion = \"{version}\"\n"),
					),
					("pieces/atom/piece.toml".to_owned(), PIECE.to_owned()),
					("pieces/atom/files/atom.ts".to_owned(), format!("{version}\n")),
				],
			)
		};
		let (one, two) = (version("1.0.0"), version("1.0.1+build.5"));
		let borrow = |files: &[(String, String)]| -> Vec<(String, String)> { files.to_vec() };
		let (one, two) = (borrow(&one), borrow(&two));
		let one: Vec<(&str, &str)> = one.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
		let two: Vec<(&str, &str)> = two.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
		let repo = crate::transport::git_tests::tagged_repository(&[("v1.0.0", &one), ("v1.0.1+build.5", &two)]);
		let resolver = tagged_resolver(&dir, &repo, key.trust());

		let newest = resolver.resolve("@acme/core", None).unwrap();
		let within = resolver.resolve_within("@acme/core", &["^1".parse().unwrap()]).unwrap();

		assert_eq!(newest.source(), Some("@acme/core@v1.0.0"));
		assert_eq!(within.source(), Some("@acme/core@v1.0.0"));
	}

	/// A repository tagged `v1.0.0`, `v1.5.0` and `v2.0.0`, each tag holding that version of `core`, signed by
	/// `key` when given.
	fn tagged_core(key: Option<&TestKey>) -> tempfile::TempDir {
		tagged_packs("core", "", key)
	}

	/// A repository tagged like [`tagged_core`], each tag holding that version of the pack `name` in `folder`.
	fn tagged_packs(name: &str, folder: &str, key: Option<&TestKey>) -> tempfile::TempDir {
		fn borrow(files: &[(String, String)]) -> Vec<(&str, &str)> {
			files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect()
		}
		let version = |version: &str| {
			let files = vec![
				(
					format!("{folder}pack.toml"),
					format!("schema_version = 1\nname = \"{name}\"\nversion = \"{version}\"\n"),
				),
				(format!("{folder}pieces/atom/piece.toml"), PIECE.to_owned()),
				(format!("{folder}pieces/atom/files/atom.ts"), format!("{version}\n")),
			];
			match key {
				Some(key) => key.sign(folder, &files),
				None => files,
			}
		};
		let (one, two, three) = (version("1.0.0"), version("1.5.0"), version("2.0.0"));
		let (one, two, three) = (borrow(&one), borrow(&two), borrow(&three));
		crate::transport::git_tests::tagged_repository(&[("v1.0.0", &one), ("v1.5.0", &two), ("v2.0.0", &three)])
	}

	/// `@acme` lists the tags of `repo`, and `@fixed` points to its `v1.0.0`.
	fn tagged_resolver(dir: &tempfile::TempDir, repo: &tempfile::TempDir, trust: Trust) -> Resolver {
		Resolver::new(dir.path())
			.namespaces(BTreeMap::from([
				("@acme".to_owned(), "git:git@example.com:acme/core.git@*".to_owned()),
				(
					"@fixed".to_owned(),
					"git:git@example.com:acme/core.git@v1.0.0".to_owned(),
				),
			]))
			.git(Arc::new(LocalGit(repo.path().to_path_buf())))
			.cache(None)
			.trust(trust)
	}

	#[test]
	fn a_namespace_with_a_star_should_load_a_tag_and_record_it() {
		let key = TestKey::new();
		let (dir, repo) = (tempfile::tempdir().unwrap(), tagged_core(Some(&key)));
		let resolver = tagged_resolver(&dir, &repo, key.trust());

		let newest = resolver.resolve("@acme/core", None).unwrap();
		let within = resolver
			.resolve_within("@acme/core", &["^1.2".parse().unwrap()])
			.unwrap();
		let tagged = resolver.resolve("@acme/core@v1.0.0", None).unwrap();
		let fixed = resolver.resolve("@fixed/core@v1.5.0", None).unwrap_err().to_string();

		assert_eq!(newest.source(), Some("@acme/core@v2.0.0"));
		assert_eq!(within.source(), Some("@acme/core@v1.5.0"));
		assert_eq!(tagged.manifest().version.to_string(), "1.0.0");
		assert!(newest.signer().is_some());
		assert!(fixed.contains("points to one version"), "{fixed}");
	}

	#[test]
	fn a_namespace_with_a_star_should_refuse_packs_no_trusted_key_signed() {
		let (key, stranger) = (TestKey::new(), TestKey::new());
		let dir = tempfile::tempdir().unwrap();
		let (unsigned, foreign) = (tagged_core(None), tagged_core(Some(&stranger)));
		let error = |repo: &tempfile::TempDir, source: &str| {
			tagged_resolver(&dir, repo, key.trust())
				.resolve(source, None)
				.unwrap_err()
				.to_string()
		};

		let newest = error(&unsigned, "@acme/core");
		let tagged = error(&unsigned, "@acme/core@v1.0.0");
		let untrusted = error(&foreign, "@acme/core@v1.5.0");
		let within = tagged_resolver(&dir, &unsigned, key.trust())
			.resolve_within("@acme/core", &["^1.2".parse().unwrap()])
			.unwrap_err();
		let fixed = tagged_resolver(&dir, &unsigned, key.trust()).resolve("@fixed/core", None);

		assert_eq!(
			newest,
			"pack `core` from `@acme/core@v2.0.0` is not signed, but namespace `@acme` is `git:git@example.com:acme/core.git@*`, which picks among the repository's tags, so it takes only packs signed by a key you trust: any tag pushed to that repository could otherwise be picked as the newest version; sign the pack, or pin the namespace to one tag, e.g. `git:git@example.com:acme/core.git@v2.0.0`"
		);
		assert!(
			tagged.starts_with("pack `core` from `@acme/core@v1.0.0` is not signed"),
			"{tagged}"
		);
		assert_eq!(
			untrusted,
			format!(
				"pack `core` from `@acme/core@v1.5.0` is signed by key {}, which you have not trusted, but namespace `@acme` is `git:git@example.com:acme/core.git@*`, which picks among the repository's tags, so it takes only packs signed by a key you trust: any tag pushed to that repository could otherwise be picked as the newest version; add the key to `signing.keys` in your user config, or pin the namespace to one tag, e.g. `git:git@example.com:acme/core.git@v1.5.0`",
				stranger.id()
			)
		);
		assert!(matches!(within, SourceError::Signature(_)), "{within:?}");
		assert_eq!(fixed.unwrap().signer(), None);
	}

	#[test]
	fn a_locked_pack_from_a_namespace_with_a_star_should_still_need_its_signature() {
		let key = TestKey::new();
		let dir = tempfile::tempdir().unwrap();
		let (signed, unsigned) = (tagged_core(Some(&key)), tagged_core(None));
		let locked = tagged_resolver(&dir, &signed, key.trust())
			.resolve("@acme/core@v1.5.0", None)
			.unwrap();
		let record = PackRecord {
			name: locked.manifest().name.clone(),
			version: locked.manifest().version.clone(),
			source: locked.source().map(str::to_owned),
			digest: locked.digest(),
			signer: locked.signer().map(str::to_owned),
			attested: locked.attested().map(str::to_owned),
			requires: Vec::new(),
		};

		let again = tagged_resolver(&dir, &signed, key.trust()).resolve_record(&record);
		let stripped = tagged_resolver(&dir, &unsigned, key.trust()).resolve_record(&record);

		assert_eq!(again.unwrap().digest(), locked.digest());
		assert!(
			stripped
				.as_ref()
				.is_err_and(|error| error.to_string().contains("is not signed")),
			"{stripped:?}"
		);
	}

	#[test]
	fn a_namespace_with_a_star_should_refuse_a_tag_that_holds_a_pack_of_another_name() {
		let key = TestKey::new();
		let dir = tempfile::tempdir().unwrap();
		let (root, nested) = (
			tagged_packs("other", "", Some(&key)),
			tagged_packs("other", "packs/core/", Some(&key)),
		);
		let error = |repo: &tempfile::TempDir, source: &str| {
			tagged_resolver(&dir, repo, key.trust())
				.resolve(source, None)
				.unwrap_err()
				.to_string()
		};

		let newest = error(&nested, "@acme/core");
		let within = tagged_resolver(&dir, &nested, key.trust())
			.resolve_within("@acme/core", &["^1".parse().unwrap()])
			.unwrap_err()
			.to_string();
		let at_root = error(&root, "@acme/core@v1.0.0");
		let fixed = tagged_resolver(&dir, &nested, key.trust())
			.resolve("@fixed/core", None)
			.unwrap();

		assert_eq!(
			newest,
			"`@acme/core@v2.0.0` is pack `other`, not `core`: namespace `@acme` is `git:git@example.com:acme/core.git@*`, which picks among the repository's tags, so it takes only the pack named as you ask for it; any tag pushed to that repository could otherwise hold another pack"
		);
		assert!(
			within.starts_with("`@acme/core@v1.5.0` is pack `other`, not `core`"),
			"{within}"
		);
		assert_eq!(
			at_root,
			"no pack `core` at `git:git@example.com:acme/core.git@v1.0.0`: it has no `packs/core/pack.toml`, and the pack at its root is `other`"
		);
		assert_eq!(fixed.manifest().name.as_str(), "other");
	}

	#[test]
	fn a_folder_namespace_should_take_its_root_pack_only_by_its_name() {
		let dir = tempfile::tempdir().unwrap();
		for (path, text) in pack_files("mine/", "x\n") {
			let file = dir.path().join(path);
			std::fs::create_dir_all(file.parent().unwrap()).unwrap();
			std::fs::write(file, text).unwrap();
		}
		let resolver = resolver(Arc::new(Served::default()), &dir)
			.namespaces(BTreeMap::from([("@local".to_owned(), "./mine".to_owned())]));

		let named = resolver.resolve("@local/acme-ui", None).unwrap();
		let other = resolver.resolve("@local/ui", None).unwrap_err().to_string();

		assert_eq!(named.source(), Some("@local/acme-ui"));
		assert_eq!(
			other,
			"no pack `ui` at `path:./mine`: it has no `packs/ui/pack.toml`, and the pack at its root is `acme-ui`"
		);
	}

	#[test]
	fn a_pinned_registry_item_should_build_only_from_cached_items_with_its_digest() {
		let dir = tempfile::tempdir().unwrap();
		let url = "https://registry.example/r/badge.json";
		let source = format!("registry:{url}");
		let item = |label: &str| {
			format!(
				r#"{{"name":"badge","files":[{{"path":"ui/badge.jsx","type":"registry:ui","content":"export const label = \"{label}\"\n"}}]}}"#
			)
		};
		let cache = Cache::new(dir.path().join("cache"));
		let pinned = Resolver::new(dir.path())
			.fetch(Arc::new(ByUrl(BTreeMap::from([(
				url.to_owned(),
				item("one").into_bytes(),
			)]))))
			.cache(Some(cache.clone()))
			.resolve(&source, None)
			.unwrap();
		let offline = Resolver::new(dir.path()).cache(Some(cache)).offline();

		let cached = offline.resolve(&source, Some(pinned.digest())).unwrap();
		let entry = dir.path().join("cache/registry").join(pinned.digest().hex());
		std::fs::write(
			entry.join("items.json"),
			serde_json::json!({ url: item("two") }).to_string(),
		)
		.unwrap();
		let swapped = offline.resolve(&source, Some(pinned.digest()));

		assert_eq!(cached.digest(), pinned.digest());
		assert!(matches!(swapped, Err(SourceError::Fetch(_))), "{swapped:?}");
	}

	#[test]
	fn unknown_namespace_should_say_how_to_configure_it() {
		let dir = tempfile::tempdir().unwrap();

		let error = resolver(Arc::new(Served::default()), &dir)
			.resolve("@acme/ui", None)
			.unwrap_err();

		assert!(error.to_string().contains("sources"), "{error}");
	}

	#[test]
	fn official_pack_should_load_when_a_newer_cuilo_changed_it() {
		let dir = tempfile::tempdir().unwrap();
		let pinned = Digest::of(b"an older official ui");

		let pack = resolver(Arc::new(Served::default()), &dir).resolve("ui", Some(pinned));

		assert!(pack.is_ok(), "{pack:?}");
	}

	#[test]
	fn relative_folder_should_be_recorded_and_official_packs_should_load() {
		let dir = tempfile::tempdir().unwrap();
		for (path, text) in pack_files("mine/", "x\n") {
			let file = dir.path().join(path);
			std::fs::create_dir_all(file.parent().unwrap()).unwrap();
			std::fs::write(file, text).unwrap();
		}
		let resolver = resolver(Arc::new(Served::default()), &dir);

		assert_eq!(resolver.resolve("./mine", None).unwrap().source(), Some("path:./mine"));
		assert_eq!(
			resolver.resolve("backend", None).unwrap().source(),
			Some("official:backend")
		);
	}

	mod attestations {
		use super::*;
		use crate::attestation::AttestationError;

		const RELEASE: &str = "https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz";
		const REQUIRED: &str = "`--require-attestation`";

		/// Serves files by URL and records every URL asked for; any other URL is not found.
		#[derive(Debug, Default)]
		struct Routed {
			files: BTreeMap<String, Vec<u8>>,
			asked: Mutex<Vec<String>>,
		}

		impl Routed {
			fn new(files: &[(&str, Vec<u8>)]) -> Arc<Self> {
				Arc::new(Self {
					files: files
						.iter()
						.map(|(url, body)| ((*url).to_owned(), body.clone()))
						.collect(),
					..Self::default()
				})
			}

			fn asked(&self) -> Vec<String> {
				self.asked.lock().unwrap().clone()
			}
		}

		impl Fetch for Routed {
			fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
				self.asked.lock().unwrap().push(url.to_owned());
				self.files.get(url).cloned().ok_or_else(|| FetchError {
					url: url.to_owned(),
					reason: "the server answered HTTP 404".to_owned(),
				})
			}
		}

		/// Attests every tarball from `repository` alone, and records what it was asked to check: the file, the
		/// repository, the tag and the tarball's SHA-256.
		#[derive(Debug)]
		struct Attesting {
			repository: &'static str,
			seen: Mutex<Vec<(String, String, String, String)>>,
		}

		impl Attesting {
			fn from(repository: &'static str) -> Arc<Self> {
				Arc::new(Self {
					repository,
					seen: Mutex::new(Vec::new()),
				})
			}

			fn seen(&self) -> Vec<(String, String, String, String)> {
				self.seen.lock().unwrap().clone()
			}
		}

		impl Attestations for Attesting {
			fn verify(&self, tarball: &[u8], file: &str, repository: &str, tag: &str) -> Result<(), AttestationError> {
				self.seen.lock().unwrap().push((
					file.to_owned(),
					repository.to_owned(),
					tag.to_owned(),
					Digest::of(tarball).hex(),
				));
				if repository == self.repository {
					Ok(())
				} else {
					Err(AttestationError::Refused(
						"no attestations found for subject".to_owned(),
					))
				}
			}
		}

		fn release_tarball() -> Vec<u8> {
			let files = pack_files("acme-ui-1.0.0/", "x\n");
			let borrowed: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
			tarball(&borrowed)
		}

		fn requiring(fetch: Arc<Routed>, attesting: Arc<Attesting>, dir: &tempfile::TempDir) -> Resolver {
			Resolver::new(dir.path())
				.fetch(fetch)
				.cache(Some(Cache::new(dir.path().join("cache"))))
				.require_attestation(REQUIRED)
				.attestations(attesting)
		}

		#[test]
		fn a_release_tarball_should_load_only_once_its_attestation_verifies() {
			let dir = tempfile::tempdir().unwrap();
			let body = release_tarball();
			let attesting = Attesting::from("acme/packs");

			let pack = requiring(Routed::new(&[(RELEASE, body.clone())]), attesting.clone(), &dir)
				.resolve(RELEASE, None)
				.unwrap();
			let refused = requiring(
				Routed::new(&[(RELEASE, body.clone())]),
				Attesting::from("evil/packs"),
				&dir,
			)
			.cache(None)
			.resolve(RELEASE, None)
			.unwrap_err()
			.to_string();

			assert_eq!(pack.attested(), Some("acme/packs"));
			assert_eq!(
				attesting.seen(),
				[(
					"acme-ui-1.0.0.tar.gz".to_owned(),
					"acme/packs".to_owned(),
					"v1.0.0".to_owned(),
					Digest::of(&body).hex()
				)]
			);
			assert_eq!(
				refused,
				format!(
					"`{RELEASE}` has no GitHub attestation from `acme/packs` that verifies, and {REQUIRED} requires one; `gh attestation verify` says: no attestations found for subject. The release must be built and attested in `acme/packs` with `actions/attest-build-provenance`, as the workflow of `cuilo pack ci` does, and `gh` must be signed in (`gh auth status`)"
				)
			);
		}

		#[test]
		fn a_pack_should_not_be_cached_when_its_attestation_fails() {
			let dir = tempfile::tempdir().unwrap();
			let fetch = Routed::new(&[(RELEASE, release_tarball())]);

			let refused = requiring(fetch, Attesting::from("evil/packs"), &dir).resolve(RELEASE, None);

			assert!(matches!(refused, Err(SourceError::Attestation(_))), "{refused:?}");
			assert!(
				!dir.path().join("cache").exists(),
				"a pack whose attestation failed was cached"
			);
		}

		/// Loads [`RELEASE`] once where attestations are required, so the cache keeps its pack and its tarball.
		fn verified(dir: &tempfile::TempDir) -> Pack {
			requiring(
				Routed::new(&[(RELEASE, release_tarball())]),
				Attesting::from("acme/packs"),
				dir,
			)
			.resolve(RELEASE, None)
			.unwrap()
		}

		#[test]
		fn a_cached_release_tarball_should_be_verified_again_on_every_load() {
			let dir = tempfile::tempdir().unwrap();
			let pinned = verified(&dir).digest();
			let (again, refusing) = (Attesting::from("acme/packs"), Attesting::from("evil/packs"));

			let reloaded = requiring(Routed::new(&[]), again.clone(), &dir)
				.offline()
				.resolve(RELEASE, Some(pinned))
				.unwrap();
			let refused = requiring(Routed::new(&[]), refusing, &dir)
				.offline()
				.resolve(RELEASE, Some(pinned));

			assert_eq!(reloaded.attested(), Some("acme/packs"));
			assert_eq!(
				again.seen(),
				[(
					"acme-ui-1.0.0.tar.gz".to_owned(),
					"acme/packs".to_owned(),
					"v1.0.0".to_owned(),
					Digest::of(&release_tarball()).hex()
				)],
				"the cached tarball was not verified again"
			);
			assert!(matches!(refused, Err(SourceError::Attestation(_))), "{refused:?}");
		}

		#[test]
		fn a_cached_tarball_that_does_not_hold_the_pinned_pack_should_be_downloaded_again() {
			let dir = tempfile::tempdir().unwrap();
			let pinned = verified(&dir).digest();
			let kept = dir
				.path()
				.join("cache/releases")
				.join(pinned.hex())
				.join("acme-ui-1.0.0.tar.gz");
			let other = pack_files("acme-ui-1.0.0/", "planted\n");
			let borrowed: Vec<(&str, &str)> = other.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
			fs::write(&kept, tarball(&borrowed)).unwrap();
			let attesting = Attesting::from("acme/packs");
			let fetch = Routed::new(&[(RELEASE, release_tarball())]);

			let offline = requiring(Routed::new(&[]), attesting.clone(), &dir)
				.offline()
				.resolve(RELEASE, Some(pinned));
			let online = requiring(fetch.clone(), attesting.clone(), &dir)
				.resolve(RELEASE, Some(pinned))
				.unwrap();

			assert!(matches!(offline, Err(SourceError::Fetch(_))), "{offline:?}");
			assert_eq!(online.digest(), pinned);
			assert_eq!(fetch.asked()[0], RELEASE);
			assert_eq!(
				fs::read(&kept).unwrap(),
				release_tarball(),
				"the cache kept the planted tarball"
			);
		}

		#[test]
		fn a_planted_attestation_record_should_not_make_a_cached_pack_attested() {
			let dir = tempfile::tempdir().unwrap();
			let pinned = Resolver::new(dir.path())
				.fetch(Routed::new(&[(RELEASE, release_tarball())]))
				.cache(Some(Cache::new(dir.path().join("cache"))))
				.resolve(RELEASE, None)
				.unwrap()
				.digest();
			let record = dir.path().join("cache/attestations").join(pinned.hex());
			fs::create_dir_all(&record).unwrap();
			fs::write(
				record.join("acme+packs.json"),
				r#"{"repository":"acme/packs","sha256":"0000"}"#,
			)
			.unwrap();
			let attesting = Attesting::from("acme/packs");

			let required = requiring(Routed::new(&[]), attesting.clone(), &dir)
				.offline()
				.resolve(RELEASE, Some(pinned));

			assert!(matches!(required, Err(SourceError::Fetch(_))), "{required:?}");
			assert_eq!(attesting.seen(), []);
		}

		#[test]
		fn a_pinned_pack_should_count_as_attested_only_where_an_attestation_is_required() {
			let dir = tempfile::tempdir().unwrap();
			let pinned = verified(&dir).digest();

			let unrequired = Resolver::new(dir.path())
				.cache(Some(Cache::new(dir.path().join("cache"))))
				.offline()
				.resolve(RELEASE, Some(pinned))
				.unwrap();

			assert_eq!(unrequired.attested(), None);
		}

		#[test]
		fn sources_without_a_github_release_should_be_refused() {
			let dir = tempfile::tempdir().unwrap();
			fs::create_dir_all(dir.path().join("packs/mine")).unwrap();
			let fetch = Routed::new(&[]);
			let resolver = requiring(fetch.clone(), Attesting::from("acme/packs"), &dir)
				.namespaces(BTreeMap::from([("@local".to_owned(), "./packs".to_owned())]));

			for source in [
				"./packs/mine",
				"git:git@github.com:acme/packs.git@v1.0.0",
				"registry:https://ui.example.com/r/card.json",
				"https://example.com/acme-ui-1.0.0.tar.gz",
				"https://github.com/acme/packs/archive/refs/tags/v1.0.0.tar.gz",
				"@local/mine",
			] {
				let error = resolver.resolve(source, None).unwrap_err().to_string();
				assert!(
					error.contains("is not a release of a GitHub repository, so it has no GitHub attestation, and `--require-attestation` requires one for every pack but official ones; load the pack from the tarball that `cuilo pack publish` uploads"),
					"{source}: {error}"
				);
			}
			assert!(
				resolver
					.resolve("@local/mine", None)
					.unwrap_err()
					.to_string()
					.starts_with("`@local/mine` (`path:./packs`) is not a release")
			);
			assert_eq!(fetch.asked(), Vec::<String>::new(), "a refused source downloaded");
			assert!(
				resolver.resolve("ui", None).is_ok(),
				"official packs need no attestation"
			);
		}

		#[test]
		fn a_gh_source_should_load_the_one_pack_tarball_of_its_release() {
			let dir = tempfile::tempdir().unwrap();
			let api = "https://api.github.com/repos/acme/packs/releases/tags/v1.0.0";
			let assets = serde_json::json!({ "assets": [
				{ "name": "acme-ui-1.0.0.tar.gz" },
				{ "name": "acme-ui-1.0.0.tar.gz.sha256" },
				{ "name": "acme-ui-1.0.0.tar.gz.minisig" }
			] });
			let fetch = Routed::new(&[(api, assets.to_string().into_bytes()), (RELEASE, release_tarball())]);
			let attesting = Attesting::from("acme/packs");

			let pack = requiring(fetch.clone(), attesting.clone(), &dir)
				.resolve("gh:acme/packs@v1.0.0", None)
				.unwrap();

			assert_eq!(pack.attested(), Some("acme/packs"));
			assert_eq!(pack.source(), Some("gh:acme/packs@v1.0.0"));
			assert_eq!(
				fetch.asked(),
				[api.to_owned(), RELEASE.to_owned(), format!("{RELEASE}.minisig")]
			);
			assert_eq!(attesting.seen()[0].0, "acme-ui-1.0.0.tar.gz");
			assert_eq!(attesting.seen()[0].2, "v1.0.0");
		}

		/// The release tarball of the pack `name` 1.0.0, with the files of `acme-ui`.
		fn named_tarball(name: &str) -> Vec<u8> {
			let files = pack_files(&format!("{name}-1.0.0/"), "x\n");
			let renamed: Vec<(String, String)> = files
				.into_iter()
				.map(|(path, text)| (path, text.replace("acme-ui", name)))
				.collect();
			let borrowed: Vec<(&str, &str)> = renamed.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
			tarball(&borrowed)
		}

		#[test]
		fn a_gh_source_s_packs_folder_should_load_that_pack_s_release_tarball() {
			let dir = tempfile::tempdir().unwrap();
			let forms = "https://github.com/acme/ui/releases/download/v1.0.0/forms-1.0.0.tar.gz";
			let only_ui = "https://github.com/acme/ui/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz";
			let api = "https://api.github.com/repos/acme/ui/releases/tags/v1.0.0";
			let assets = serde_json::json!({ "assets": [{ "name": "acme-ui-1.0.0.tar.gz" }] }).to_string();
			let attesting = Attesting::from("acme/ui");

			let pack = requiring(Routed::new(&[(forms, named_tarball("forms"))]), attesting.clone(), &dir)
				.cache(None)
				.resolve("gh:acme/ui/packs/forms@v1.0.0", None)
				.unwrap();
			let other = requiring(
				Routed::new(&[(api, assets.into_bytes()), (only_ui, release_tarball())]),
				Attesting::from("acme/ui"),
				&dir,
			)
			.cache(None)
			.resolve("gh:acme/ui/packs/forms@v1.0.0", None)
			.unwrap_err()
			.to_string();

			assert_eq!(pack.manifest().name.as_str(), "forms");
			assert_eq!(pack.attested(), Some("acme/ui"));
			assert_eq!(attesting.seen()[0].0, "forms-1.0.0.tar.gz");
			assert_eq!(
				other,
				format!(
					"`gh:acme/ui/packs/forms@v1.0.0` loads the folder `packs/forms`, but the release tarball `{only_ui}` holds the pack `acme-ui`, not `forms`; load the pack you want by its release tarball's URL"
				)
			);
		}

		#[test]
		fn a_gh_source_s_other_folders_should_be_refused_before_anything_downloads() {
			let dir = tempfile::tempdir().unwrap();
			let fetch = Routed::new(&[]);
			let resolver = requiring(fetch.clone(), Attesting::from("acme/ui"), &dir).namespaces(BTreeMap::from([(
				"@deep".to_owned(),
				"gh:acme/ui/src/packs@*".to_owned(),
			)]));

			let folder = resolver
				.resolve("gh:acme/ui/src/forms@v1.0.0", None)
				.unwrap_err()
				.to_string();
			let namespace = resolver.resolve("@deep/forms@v1.0.0", None).unwrap_err().to_string();

			assert_eq!(
				folder,
				"`gh:acme/ui/src/forms@v1.0.0` loads the folder `src/forms` of `acme/ui`, and `--require-attestation` requires a GitHub attestation of a release tarball, which cuilo finds for a folder only when it is `packs/<name>`, the folder of the pack `<name>`; load the pack from its release tarball's URL, e.g. `https://github.com/acme/ui/releases/download/v1.0.0/<name>-<version>.tar.gz`"
			);
			assert!(
				namespace.starts_with("`@deep/forms@v1.0.0` (`gh:acme/ui/src/packs@*`) loads the folder `src/packs`"),
				"{namespace}"
			);
			assert_eq!(fetch.asked(), Vec::<String>::new());
		}

		#[test]
		fn a_fixed_namespace_should_load_its_release_s_one_tarball_whatever_the_pack_is_called() {
			let dir = tempfile::tempdir().unwrap();
			let named = "https://github.com/acme/packs/releases/download/ui/v1.0.0/ui-1.0.0.tar.gz";
			let api = "https://api.github.com/repos/acme/packs/releases/tags/ui/v1.0.0";
			let assets = serde_json::json!({ "assets": [
				{ "name": "acme-ui-1.0.0.tar.gz" },
				{ "name": "acme-ui-0.9.0.tar.gz" }
			] });
			let file = "https://github.com/acme/packs/releases/download/ui/v1.0.0/acme-ui-1.0.0.tar.gz";
			let fetch = Routed::new(&[(api, assets.to_string().into_bytes()), (file, release_tarball())]);
			let key = TestKey::new();
			let resolver = requiring(fetch.clone(), Attesting::from("acme/packs"), &dir)
				.trust(key.trust())
				.namespaces(BTreeMap::from([
					("@fixed".to_owned(), "gh:acme/packs@ui/v1.0.0".to_owned()),
					("@star".to_owned(), "gh:acme/packs@*".to_owned()),
				]));

			let fixed = resolver.resolve("@fixed/ui", None).unwrap();
			let tagged = resolver.resolve("@star/ui@ui/v1.0.0", None).unwrap_err().to_string();

			assert_eq!(fixed.manifest().name.as_str(), "acme-ui");
			assert_eq!(fixed.attested(), Some("acme/packs"));
			assert_eq!(fixed.source(), Some("@fixed/ui"));
			assert_eq!(fetch.asked()[..3], [named, api, file]);
			assert_eq!(
				tagged,
				"no pack `ui` at `gh:acme/packs@ui/v1.0.0`: it has no `packs/ui/pack.toml`, and the pack at its root is `acme-ui`"
			);
		}

		#[test]
		fn a_pack_should_have_one_digest_from_its_archive_and_from_its_release_tarball() {
			let dir = tempfile::tempdir().unwrap();
			let mut repository = pack_files("acme-packs-1a2b3c/", "x\n");
			for (path, text) in [
				(".gitignore", "dist/\n"),
				(".github/workflows/release.yml", "on: push\n"),
				("dist/acme-ui-0.9.0.tar.gz", "old build"),
				("README.md", "Cards.\n"),
			] {
				repository.push((format!("acme-packs-1a2b3c/{path}"), text.to_owned()));
			}
			let mut built = pack_files("acme-ui-1.0.0/", "x\n");
			built.push(("acme-ui-1.0.0/README.md".to_owned(), "Cards.\n".to_owned()));
			let borrow = |files: &[(String, String)]| -> Vec<u8> {
				let borrowed: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
				tarball(&borrowed)
			};
			let api = "https://api.github.com/repos/acme/packs/releases/tags/v1.0.0";
			let fetch = Routed::new(&[
				(
					"https://codeload.github.com/acme/packs/tar.gz/v1.0.0",
					borrow(&repository),
				),
				(
					api,
					serde_json::json!({ "assets": [{ "name": "acme-ui-1.0.0.tar.gz" }] })
						.to_string()
						.into_bytes(),
				),
				(RELEASE, borrow(&built)),
			]);

			let archived = Resolver::new(dir.path())
				.fetch(fetch.clone())
				.cache(None)
				.resolve("gh:acme/packs@v1.0.0", None)
				.unwrap();
			let attested = requiring(fetch, Attesting::from("acme/packs"), &dir)
				.cache(None)
				.resolve("gh:acme/packs@v1.0.0", Some(archived.digest()));

			assert_eq!(attested.map(|pack| pack.digest()).ok(), Some(archived.digest()));
		}

		#[test]
		fn a_policy_should_check_the_source_of_a_pinned_pack_whose_release_tarball_downloads() {
			let dir = tempfile::tempdir().unwrap();
			let pinned = Resolver::new(dir.path())
				.fetch(Routed::new(&[(RELEASE, release_tarball())]))
				.cache(Some(Cache::new(dir.path().join("cache"))))
				.resolve(RELEASE, None)
				.unwrap()
				.digest();
			let policy = Policy::from_texts("schema_version = 1\n[packs]\nsources = [\"official:\"]\n", None).unwrap();
			let fetch = Routed::new(&[(RELEASE, release_tarball())]);

			let refused = requiring(fetch.clone(), Attesting::from("acme/packs"), &dir)
				.policy(policy)
				.unwrap()
				.resolve(RELEASE, Some(pinned));

			assert!(matches!(refused, Err(SourceError::Policy(_))), "{refused:?}");
			assert_eq!(
				fetch.asked(),
				Vec::<String>::new(),
				"a source the policy leaves out downloaded"
			);
		}

		#[test]
		fn a_release_without_one_pack_tarball_should_say_so() {
			let dir = tempfile::tempdir().unwrap();
			let api = "https://api.github.com/repos/acme/packs/releases/tags/v1.0.0";
			let error = |assets: serde_json::Value| {
				requiring(
					Routed::new(&[(api, serde_json::json!({ "assets": assets }).to_string().into_bytes())]),
					Attesting::from("acme/packs"),
					&dir,
				)
				.resolve("gh:acme/packs@v1.0.0", None)
				.unwrap_err()
				.to_string()
			};

			assert_eq!(
				error(serde_json::json!([{ "name": "notes.txt" }])),
				"the GitHub release `v1.0.0` of `acme/packs` has no pack tarball, such as the `<name>-<version>.tar.gz` that `cuilo pack publish` uploads, so there is no attestation of `gh:acme/packs@v1.0.0` to check"
			);
			assert!(
				error(serde_json::json!([{ "name": "a-1.0.0.tar.gz" }, { "name": "b-1.0.0.tgz" }])).starts_with(
					"the GitHub release `v1.0.0` of `acme/packs` has several pack tarballs (a-1.0.0.tar.gz, b-1.0.0.tgz)"
				)
			);
		}

		#[test]
		fn a_tagged_namespace_should_load_the_member_s_release_tarball() {
			let dir = tempfile::tempdir().unwrap();
			let key = TestKey::new();
			let signed = key.sign("acme-ui-1.0.0/", &pack_files("acme-ui-1.0.0/", "x\n"));
			let borrowed: Vec<(&str, &str)> = signed.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
			let fetch = Routed::new(&[(RELEASE, tarball(&borrowed))]);

			let pack = requiring(fetch.clone(), Attesting::from("acme/packs"), &dir)
				.trust(key.trust())
				.namespaces(BTreeMap::from([("@acme".to_owned(), "gh:acme/packs@*".to_owned())]))
				.resolve("@acme/acme-ui@v1.0.0", None)
				.unwrap();

			assert_eq!(pack.attested(), Some("acme/packs"));
			assert!(pack.signer().is_some());
			assert_eq!(fetch.asked(), [RELEASE]);
		}

		#[test]
		fn a_record_the_lockfile_says_was_attested_should_need_the_attestation_again() {
			let dir = tempfile::tempdir().unwrap();
			let body = release_tarball();
			let pinned = requiring(
				Routed::new(&[(RELEASE, body.clone())]),
				Attesting::from("acme/packs"),
				&dir,
			)
			.cache(None)
			.resolve(RELEASE, None)
			.unwrap();
			let record = PackRecord {
				name: pinned.manifest().name.clone(),
				version: pinned.manifest().version.clone(),
				source: Some(RELEASE.to_owned()),
				digest: pinned.digest(),
				signer: None,
				attested: Some("acme/packs".to_owned()),
				requires: Vec::new(),
			};
			let unrequired = |attesting: Arc<Attesting>| {
				Resolver::new(dir.path())
					.fetch(Routed::new(&[(RELEASE, body.clone())]))
					.cache(None)
					.attestations(attesting)
			};

			let again = unrequired(Attesting::from("acme/packs"))
				.resolve_record(&record)
				.unwrap();
			let refused = unrequired(Attesting::from("evil/packs"))
				.resolve_record(&record)
				.unwrap_err()
				.to_string();

			assert_eq!(again.attested(), Some("acme/packs"));
			assert!(
				refused.contains("and `cuilo.lock`, which records that `acme/packs` attested `acme-ui` 1.0.0, requires one"),
				"{refused}"
			);
		}

		#[test]
		fn a_policy_with_attestations_should_require_them() {
			let dir = tempfile::tempdir().unwrap();
			let policy = Policy::from_texts("schema_version = 1\n[packs]\nattestations = true\n", None).unwrap();

			let resolver = Resolver::new(dir.path()).cache(None).offline().policy(policy).unwrap();

			assert_eq!(
				resolver.attestation_required(),
				Some("`packs.attestations` in `cuilo.policy.toml`")
			);
			assert!(matches!(
				resolver.resolve("./packs/mine", None),
				Err(SourceError::Attestation(_))
			));
		}

		#[test]
		fn github_release_should_read_only_release_download_urls() {
			let release = github_release("https://github.com/Acme/Packs/releases/download/ui/v1.0.0/ui-1.0.0.tgz").unwrap();

			assert_eq!(release.repository, "acme/packs");
			assert_eq!(release.tag, "ui/v1.0.0");
			assert_eq!(release.file, "ui-1.0.0.tgz");
			for url in [
				"https://github.com/acme/packs/archive/v1.0.0.tar.gz",
				"https://github.com/acme/packs/releases/download/acme-ui-1.0.0.tar.gz",
				"https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz?x=1",
				"https://github.com/acme/../releases/download/v1.0.0/acme-ui-1.0.0.tar.gz",
				"https://github.example.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz",
				"https://github.com/acme/packs/releases/download/v1.0.0/notes.txt",
			] {
				assert_eq!(github_release(url), None, "{url}");
			}
		}
	}
}
