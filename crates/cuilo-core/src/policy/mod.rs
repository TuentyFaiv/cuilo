//! Team policies: `cuilo.policy.toml`, and the org policy it extends, checked on every plan and on every pack that
//! loads. A violation blocks the plan; nothing overrides it.
//!
//! Each policy is checked on its own, org first: a plan must pass every rule of both, so a project's policy can only
//! add rules and narrow lists, never undo the org's.

mod file;
mod license;
mod org;
mod source;
mod tighten;

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use semver::Version;
use serde::Serialize;

pub use file::{Banned, Ceilings, Extends, PackRules, PolicyFile};
pub use license::check_expression;
pub use org::PolicyFetch;
pub use source::Namespaces;

use self::file::{Checked, MAX_POLICY_BYTES};
use self::license::{Allowed, Verdict};
use self::source::{Origin, SourcePattern};
use crate::brand;
use crate::model::{Dependency, Digest, Ecosystem, Glob, Name, RelPath, may_allow};
use crate::pack::Pack;
use crate::workspace::{Workspace, WorkspaceError, normalized_python_name};

/// The team policy in force for a project: the rules of its `cuilo.policy.toml` and of the org policy that file
/// extends, each kept with the file that sets it. Empty for a project without a policy.
#[derive(Clone, Debug, Default)]
pub struct Policy {
	/// The org policy's rules first, then the project's.
	layers: Vec<Layer>,
	/// The hash of `cuilo.policy.toml` as read.
	file: Option<Digest>,
	/// For `packs.reviewed_only`: the name of each pack the community directory lists as Reviewed, with the key its
	/// listing pins, or why the directory could not be read; `None` when nothing read it.
	reviewed: Option<Result<BTreeMap<String, String>, String>>,
}

/// Reads which packs the community directory lists as Reviewed, for `packs.reviewed_only`; `cuilo-packs` downloads
/// the directory's index, and tests answer for it.
pub trait ReviewedPacks: Send + Sync + fmt::Debug {
	/// The name of each pack the directory lists as Reviewed, with the minisign key its listing pins, or why the
	/// directory could not be read.
	fn reviewed(&self) -> Result<BTreeMap<String, String>, String>;
}

/// The rules of one policy file.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools, reason = "independent rules of a policy file")]
struct Layer {
	/// `cuilo.policy.toml`, or the URL of the org policy.
	origin: String,
	sources: Option<Vec<SourcePattern>>,
	signers: Option<Vec<String>>,
	licenses: Option<Vec<Allowed>>,
	write: Option<Vec<Glob>>,
	patches: bool,
	dependencies: bool,
	migrations: bool,
	banned: Vec<Banned>,
	/// `packs.reviewed_only`.
	reviewed_only: bool,
	/// `packs.attestations`.
	attestations: bool,
}

/// One rule of a team policy that a plan or a pack breaks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Violation {
	/// The rule, e.g. `packs.sources`, `permissions.write` or `banned`.
	pub rule: &'static str,
	/// The policy that sets it: `cuilo.policy.toml`, or the URL of the org policy that file extends.
	pub policy: String,
	/// The pack that breaks it.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub pack: Option<Name>,
	/// The project file involved, if any.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub path: Option<RelPath>,
	/// What breaks the rule, naming the rule and the policy.
	pub message: String,
}

impl fmt::Display for Violation {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.message)
	}
}

/// Every rule a plan or pack breaks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Violations(pub Vec<Violation>);

impl fmt::Display for Violations {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self.0.as_slice() {
			[one] => write!(f, "the team policy blocks this: {one}"),
			many => {
				write!(f, "the team policy blocks this:")?;
				for violation in many {
					write!(f, "\n  {violation}")?;
				}
				Ok(())
			}
		}
	}
}

impl std::error::Error for Violations {}

/// Why a team policy could not be read, or what it blocks.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PolicyError {
	/// A policy file is invalid.
	#[error("`{file}`: {message}")]
	Invalid {
		/// `cuilo.policy.toml`, or the org policy's URL.
		file: String,
		/// What is wrong.
		message: String,
	},
	/// The org policy could not be downloaded.
	#[error(
		"could not download the org policy `{url}` that `{}` extends: {reason}",
		brand::POLICY_FILE
	)]
	Fetch {
		/// Its URL.
		url: String,
		/// Why.
		reason: String,
	},
	/// The org policy's content is not the one the project pins.
	#[error(
		"the org policy `{url}` has the SHA-256 {actual}, but `{}` pins {expected}, so cuilo refuses it; if the org published a new version, put its hash in `extends.sha256`",
		brand::POLICY_FILE
	)]
	Mismatch {
		/// Its URL.
		url: String,
		/// The hash the project pins.
		expected: String,
		/// The hash of what the URL served.
		actual: String,
	},
	/// The org policy is not cached, and this session downloads nothing.
	#[error(
		"the org policy `{url}` that `{}` extends is not in cuilo's cache, and this session downloads nothing; run a cuilo command that plans, such as `cuilo add <piece> --dry-run`, once to download it",
		brand::POLICY_FILE
	)]
	NotCached {
		/// Its URL.
		url: String,
	},
	/// `cuilo.policy.toml` changed after the plan was made.
	#[error("`{}` changed after this plan was made; plan again", brand::POLICY_FILE)]
	Changed,
	/// Reading `cuilo.policy.toml` failed.
	#[error(transparent)]
	Workspace(#[from] WorkspaceError),
	/// A plan or pack breaks the policy.
	#[error(transparent)]
	Violated(Violations),
	/// `cuilo.policy.toml` loosens rules of the org policy it extends; holds one message per entry.
	#[error("{}", only_tighter(.0))]
	Loosened(Vec<String>),
}

impl Policy {
	/// The rules of `project`, the text of `cuilo.policy.toml`, on top of `org`, the URL and text of the org policy it
	/// extends. Without the project's namespaces, an entry that could pass through one is never refused as loosening.
	pub fn from_texts(project: &str, org: Option<(&str, &str)>) -> Result<Self, PolicyError> {
		static UNMAPPED: BTreeMap<String, String> = BTreeMap::new();
		let project = PolicyFile::check(brand::POLICY_FILE, project)?;
		let org = org
			.map(|(url, text)| PolicyFile::check(url, text).map(|checked| (url.to_owned(), checked)))
			.transpose()?;
		let namespaces = Namespaces {
			packs: &UNMAPPED,
			registry: &UNMAPPED,
		};
		Self::layered(project, org, &namespaces)
	}

	/// The project's rules on top of the org's; `org` must be the policy `project` extends, and extend none, and
	/// `project` may only tighten it, by where `namespaces` point.
	fn layered(
		project: Checked,
		org: Option<(String, Checked)>,
		namespaces: &Namespaces<'_>,
	) -> Result<Self, PolicyError> {
		let mut layers = Vec::with_capacity(2);
		match (&project.file.extends, org) {
			(Some(extends), Some((url, org))) => {
				if org.file.extends.is_some() {
					return Err(PolicyError::Invalid {
						file: url,
						message: "an org policy cannot extend another; remove its `extends`".to_owned(),
					});
				}
				let loosened = tighten::loosened(&project, &org, &extends.url, namespaces);
				if !loosened.is_empty() {
					return Err(PolicyError::Loosened(loosened));
				}
				layers.push(Layer::new(extends.url.clone(), org));
			}
			(Some(extends), None) => {
				return Err(PolicyError::NotCached {
					url: extends.url.clone(),
				});
			}
			(None, Some((url, _))) => {
				return Err(PolicyError::Invalid {
					file: brand::POLICY_FILE.to_owned(),
					message: format!("it does not extend the org policy `{url}`"),
				});
			}
			(None, None) => {}
		}
		layers.push(Layer::new(brand::POLICY_FILE.to_owned(), project));
		Ok(Self {
			layers,
			file: None,
			reviewed: None,
		})
	}

	/// The same policy, knowing which packs the community directory lists as Reviewed for `packs.reviewed_only`: each
	/// pack name with the key its listing pins, or why the directory could not be read.
	#[must_use]
	pub fn with_reviewed(mut self, reviewed: Result<BTreeMap<String, String>, String>) -> Self {
		self.reviewed = Some(reviewed);
		self
	}

	/// Whether a layer sets `packs.reviewed_only`, so only packs the community directory lists as Reviewed pass.
	#[must_use]
	pub fn reviewed_only(&self) -> bool {
		self.layers.iter().any(|layer| layer.reviewed_only)
	}

	/// Whether a layer sets `packs.attestations`, so every pack but official ones needs a GitHub attestation of its
	/// release tarball; with the policy that sets it.
	#[must_use]
	pub fn attestations(&self) -> Option<String> {
		self
			.layers
			.iter()
			.find(|layer| layer.attestations)
			.map(|layer| format!("`packs.attestations` in {}", layer.label()))
	}

	/// Whether the project has no policy.
	#[must_use]
	pub fn is_empty(&self) -> bool {
		self.layers.is_empty()
	}

	/// The hash of `cuilo.policy.toml` when it was read; `None` without one.
	#[must_use]
	pub fn file_digest(&self) -> Option<Digest> {
		self.file
	}

	/// Every key `packs.signers` lists, with the policy that lists it, so loaders can check signatures by them.
	pub fn signers(&self) -> impl Iterator<Item = (&str, &str)> {
		self.layers.iter().flat_map(|layer| {
			layer
				.signers
				.iter()
				.flatten()
				.map(|key| (key.as_str(), layer.origin.as_str()))
		})
	}

	/// What `packs.sources` says of loading a pack from `source` before anything downloads; `None` stands for a
	/// folder given by its full path.
	#[must_use]
	pub fn check_source(&self, source: Option<&str>, namespaces: &Namespaces<'_>) -> Vec<Violation> {
		let origin = Origin::of(source, namespaces);
		self
			.layers
			.iter()
			.filter(|layer| !layer.allows_origin(&origin))
			.map(|layer| {
				layer.violation(
					"packs.sources",
					None,
					None,
					format!(
						"{} is not a source that `packs.sources` in {} allows, so cuilo did not download it",
						described(&origin),
						layer.label()
					),
				)
			})
			.collect()
	}

	/// What `packs.sources`, `packs.signers`, `packs.attestations` and `packs.licenses` say of `pack`; official packs
	/// need no signature or attestation.
	#[must_use]
	pub fn check_pack(&self, pack: &Pack, namespaces: &Namespaces<'_>) -> Vec<Violation> {
		let manifest = pack.manifest();
		let source = pack.source();
		self.check_parts(&Parts {
			name: &manifest.name,
			origin: &Origin::of(source, namespaces),
			official: source.is_some_and(|source| source.starts_with("official:")),
			signer: pack.signer(),
			attested: pack.attested(),
			license: manifest.license.as_deref(),
		})
	}

	/// What the pack rules say of a pack `pack capture` writes into the folder `source`, not signed yet.
	pub(crate) fn check_captured(
		&self,
		name: &Name,
		source: &str,
		license: Option<&str>,
		namespaces: &Namespaces<'_>,
	) -> Vec<Violation> {
		self.check_parts(&Parts {
			name,
			origin: &Origin::of(Some(source), namespaces),
			official: false,
			signer: None,
			attested: None,
			license,
		})
	}

	fn check_parts(&self, parts: &Parts<'_>) -> Vec<Violation> {
		let Parts {
			name,
			origin,
			official,
			signer,
			attested,
			license,
		} = *parts;
		let mut violations = Vec::new();
		for layer in &self.layers {
			let label = layer.label();
			if !layer.allows_origin(origin) {
				let message = match origin.source {
					Some(_) => format!(
						"pack `{name}` comes from {}, which `packs.sources` in {label} does not allow",
						described(origin)
					),
					None => format!(
						"pack `{name}` comes from a folder given by its full path, which is no source `packs.sources` in {label} can allow"
					),
				};
				violations.push(layer.violation("packs.sources", Some(name), None, message));
			}
			if let Some(signers) = layer.signers.as_ref().filter(|_| !official) {
				let message = match signer {
					Some(key) if signers.iter().any(|listed| listed == key.trim()) => None,
					Some(key) => Some(format!(
						"pack `{name}` is signed by the key `{}`, which `packs.signers` in {label} does not list",
						key.trim()
					)),
					None => Some(format!(
						"pack `{name}` has no valid signature by a key that `packs.signers` in {label} lists"
					)),
				};
				if let Some(message) = message {
					violations.push(layer.violation("packs.signers", Some(name), None, message));
				}
			}
			if layer.reviewed_only
				&& !official
				&& let Some(message) = self.unreviewed(name, signer, &label)
			{
				violations.push(layer.violation("packs.reviewed_only", Some(name), None, message));
			}
			if layer.attestations && !official && attested.is_none() {
				let message = format!(
					"pack `{name}` has no GitHub attestation that cuilo verified, and `packs.attestations` in {label} requires one for every pack but official ones; load it from a release tarball of its GitHub repository, attested by that repository's workflow"
				);
				violations.push(layer.violation("packs.attestations", Some(name), None, message));
			}
			if let Some(allowed) = &layer.licenses {
				let message = match license::evaluate(license, allowed) {
					Verdict::Allowed => None,
					Verdict::Missing => Some(format!(
						"pack `{name}` names no `license` in its `pack.toml`, and `packs.licenses` in {label} allows only the licenses it lists"
					)),
					Verdict::Invalid(reason) => Some(format!(
						"pack `{name}` has the license `{}`, which is not an SPDX expression ({reason}), so `packs.licenses` in {label} cannot allow it",
						license.unwrap_or_default().escape_debug()
					)),
					Verdict::Denied(denied) if denied.len() == 1 && license.map(str::trim) == Some(denied[0].as_str()) => {
						Some(format!(
							"pack `{name}` is licensed `{}`, which `packs.licenses` in {label} does not allow",
							denied[0]
						))
					}
					Verdict::Denied(denied) => Some(format!(
						"pack `{name}` is licensed `{}`, and `packs.licenses` in {label} does not allow {}",
						license.unwrap_or_default().escape_debug(),
						quoted(&denied)
					)),
				};
				if let Some(message) = message {
					violations.push(layer.violation("packs.licenses", Some(name), None, message));
				}
			}
		}
		violations
	}

	/// Why `packs.reviewed_only` in the policy `label` refuses the pack `name` signed by `signer`; `None` when the
	/// directory lists it as Reviewed with that key.
	fn unreviewed(&self, name: &Name, signer: Option<&str>, label: &str) -> Option<String> {
		let reviewed = match &self.reviewed {
			Some(Ok(reviewed)) => reviewed,
			Some(Err(reason)) => {
				return Some(format!(
					"cuilo could not read the pack directory ({reason}), so it cannot tell whether pack `{name}` is Reviewed, as `packs.reviewed_only` in {label} requires"
				));
			}
			None => {
				return Some(format!(
					"this session cannot read the pack directory, so it cannot tell whether pack `{name}` is Reviewed, as `packs.reviewed_only` in {label} requires"
				));
			}
		};
		match (reviewed.get(name.as_str()), signer) {
			(Some(listed), Some(key)) if listed == key.trim() => None,
			(Some(_), _) => Some(format!(
				"pack `{name}` is not signed by the key its Reviewed listing in the pack directory pins, and `packs.reviewed_only` in {label} allows only Reviewed packs"
			)),
			(None, _) => Some(format!(
				"pack `{name}` is not a Reviewed pack of the pack directory, and `packs.reviewed_only` in {label} allows only those"
			)),
		}
	}

	/// What `permissions.write` says of `pack` writing `path`.
	pub(crate) fn check_write(&self, pack: &Name, path: &RelPath) -> Vec<Violation> {
		self
			.layers
			.iter()
			.filter(|layer| {
				layer
					.write
					.as_ref()
					.is_some_and(|globs| !globs.iter().any(|glob| glob.matches(path)))
			})
			.map(|layer| {
				layer.violation(
					"permissions.write",
					Some(pack),
					Some(path),
					format!(
						"pack `{pack}` writes `{path}`, which `permissions.write` in {} does not allow",
						layer.label()
					),
				)
			})
			.collect()
	}

	/// What `permissions.patches` says of `pack` patching `path`, a file the project has.
	pub(crate) fn check_patch(&self, pack: &Name, path: &RelPath) -> Vec<Violation> {
		self
			.layers
			.iter()
			.filter(|layer| !layer.patches)
			.map(|layer| {
				layer.violation(
					"permissions.patches",
					Some(pack),
					Some(path),
					format!(
						"pack `{pack}` patches `{path}`, a file the project already has, and `permissions.patches` in {} forbids patches",
						layer.label()
					),
				)
			})
			.collect()
	}

	/// What `permissions.dependencies` and `banned` say of `pack` adding `dependency`.
	pub(crate) fn check_dependency(&self, pack: &Name, dependency: &Dependency) -> Vec<Violation> {
		let ecosystem = ecosystem_name(dependency.ecosystem);
		let package = &dependency.name;
		let path = RelPath::constant(dependency.ecosystem.manifest());
		let mut violations = Vec::new();
		for layer in &self.layers {
			let label = layer.label();
			if !layer.dependencies {
				violations.push(layer.violation(
					"permissions.dependencies",
					Some(pack),
					Some(&path),
					format!(
						"pack `{pack}` adds the {ecosystem} package `{package}`, and `permissions.dependencies` in {label} forbids adding packages"
					),
				));
			}
			for banned in &layer.banned {
				if banned.ecosystem != dependency.ecosystem || !covers(banned.ecosystem, &banned.name, package) {
					continue;
				}
				let reason = banned
					.reason
					.as_deref()
					.map_or_else(String::new, |reason| format!(": {}", reason.escape_debug()));
				let requirement = dependency.version.escape_debug();
				let message = match &banned.version {
					None => {
						format!("pack `{pack}` adds the {ecosystem} package `{package}`, which `banned` in {label} bans{reason}")
					}
					Some(range) => match may_allow(dependency.ecosystem, &dependency.version, range.requirement()) {
						Some(false) => continue,
						Some(true) => format!(
							"pack `{pack}` adds the {ecosystem} package `{package}` `{requirement}`, which allows versions that `banned` in {label} bans ({range}){reason}"
						),
						None => format!(
							"pack `{pack}` adds the {ecosystem} package `{package}` `{requirement}`, and cuilo cannot read that requirement to rule out the versions `banned` in {label} bans ({range}){reason}"
						),
					},
				};
				violations.push(layer.violation("banned", Some(pack), Some(&path), message));
			}
		}
		violations
	}

	/// What `permissions.migrations` says of updating `pack` from `from` to `to`, which crosses migrations.
	pub(crate) fn check_migrations(&self, pack: &Name, from: &Version, to: &Version) -> Vec<Violation> {
		self
			.layers
			.iter()
			.filter(|layer| !layer.migrations)
			.map(|layer| {
				layer.violation(
					"permissions.migrations",
					Some(pack),
					None,
					format!(
						"updating pack `{pack}` from {from} to {to} runs its migrations, which `permissions.migrations` in {} forbids; skip them with `--no-migrate`",
						layer.label()
					),
				)
			})
			.collect()
	}
}

/// What the pack rules look at in a pack.
#[derive(Clone, Copy)]
struct Parts<'a> {
	name: &'a Name,
	origin: &'a Origin,
	/// Built into cuilo, so it needs no signature.
	official: bool,
	/// The public key of its verified signature.
	signer: Option<&'a str>,
	/// The GitHub repository whose attestation of its release tarball was verified.
	attested: Option<&'a str>,
	/// Its `license` in `pack.toml`.
	license: Option<&'a str>,
}

impl Layer {
	fn new(origin: String, checked: Checked) -> Self {
		let Checked {
			file,
			sources,
			signers,
			licenses,
		} = checked;
		Self {
			origin,
			sources,
			signers,
			licenses,
			write: file.permissions.write,
			patches: file.permissions.patches.unwrap_or(true),
			dependencies: file.permissions.dependencies.unwrap_or(true),
			migrations: file.permissions.migrations.unwrap_or(true),
			reviewed_only: file.packs.reviewed_only.unwrap_or(false),
			attestations: file.packs.attestations.unwrap_or(false),
			banned: file.banned,
		}
	}

	/// The policy as messages name it: `` `cuilo.policy.toml` ``, or the org policy with its URL.
	fn label(&self) -> String {
		if self.origin == brand::POLICY_FILE {
			format!("`{}`", self.origin)
		} else {
			format!("the org policy `{}`", self.origin)
		}
	}

	fn allows_origin(&self, origin: &Origin) -> bool {
		self
			.sources
			.as_ref()
			.is_none_or(|patterns| patterns.iter().any(|pattern| pattern.allows(origin)))
	}

	fn violation(&self, rule: &'static str, pack: Option<&Name>, path: Option<&RelPath>, message: String) -> Violation {
		Violation {
			rule,
			policy: self.origin.clone(),
			pack: pack.cloned(),
			path: path.cloned(),
			message,
		}
	}
}

/// Reads the project's policy, and the org policy it extends from `cache`, else downloading it with `fetch`.
/// With `packs.reviewed_only` set, `directory` says which packs are Reviewed.
pub(crate) fn load(
	workspace: &Workspace,
	namespaces: &Namespaces<'_>,
	cache: Option<&Path>,
	fetch: Option<&dyn PolicyFetch>,
	directory: Option<&dyn ReviewedPacks>,
) -> Result<Policy, PolicyError> {
	let Some(bytes) = read_file(workspace)? else {
		return Ok(Policy::default());
	};
	let text = std::str::from_utf8(&bytes).map_err(|_| PolicyError::Invalid {
		file: brand::POLICY_FILE.to_owned(),
		message: "not valid UTF-8".to_owned(),
	})?;
	let project = PolicyFile::check(brand::POLICY_FILE, text)?;
	let org = match &project.file.extends {
		Some(extends) => {
			let text = org::org_policy(extends, cache, fetch)?;
			Some((extends.url.clone(), PolicyFile::check(&extends.url, &text)?))
		}
		None => None,
	};
	let mut policy = Policy::layered(project, org, namespaces)?;
	policy.file = Some(Digest::of(&bytes));
	if policy.reviewed_only() {
		policy.reviewed = Some(directory.map_or_else(
			|| Err("this session has no way to read it".to_owned()),
			ReviewedPacks::reviewed,
		));
	}
	Ok(policy)
}

/// The hash of `cuilo.policy.toml` as it is now; `None` without one.
pub(crate) fn file_digest(workspace: &Workspace) -> Result<Option<Digest>, PolicyError> {
	Ok(read_file(workspace)?.map(|bytes| Digest::of(&bytes)))
}

fn read_file(workspace: &Workspace) -> Result<Option<Vec<u8>>, PolicyError> {
	let path = RelPath::constant(brand::POLICY_FILE);
	let Some(bytes) = workspace.read(&path)? else {
		return Ok(None);
	};
	if bytes.len() > MAX_POLICY_BYTES {
		return Err(PolicyError::Invalid {
			file: brand::POLICY_FILE.to_owned(),
			message: format!("larger than {MAX_POLICY_BYTES} bytes"),
		});
	}
	Ok(Some(bytes))
}

/// A source as messages show it, with what its namespace points to.
fn described(origin: &Origin) -> String {
	match (&origin.source, &origin.target) {
		(Some(source), Some(target)) => format!("`{}` (`{}`)", source.escape_debug(), target.escape_debug()),
		(Some(source), None) => format!("`{}`", source.escape_debug()),
		(None, _) => "a folder given by its full path".to_owned(),
	}
}

/// The error for a project policy that loosens the org's, from one message per loosened entry.
fn only_tighter(loosened: &[String]) -> String {
	const ONLY_TIGHTER: &str = "a project policy can only tighten the org's rules";
	match loosened {
		[one] => format!("{one}; {ONLY_TIGHTER}"),
		many => format!("{ONLY_TIGHTER}:\n  {}", many.join("\n  ")),
	}
}

/// `` `a`, `b` `` for messages.
fn quoted(items: &[String]) -> String {
	items
		.iter()
		.map(|item| format!("`{item}`"))
		.collect::<Vec<_>>()
		.join(", ")
}

/// The registry's name, as policies write it.
fn ecosystem_name(ecosystem: Ecosystem) -> &'static str {
	match ecosystem {
		Ecosystem::Npm => "npm",
		Ecosystem::Cargo => "cargo",
		Ecosystem::Pypi => "pypi",
		Ecosystem::Go => "go",
		Ecosystem::Pub => "pub",
		Ecosystem::Rubygems => "rubygems",
		Ecosystem::Packagist => "packagist",
	}
}

/// A package name as its registry compares names.
fn package_key(ecosystem: Ecosystem, name: &str) -> String {
	let name = name.trim();
	match ecosystem {
		Ecosystem::Cargo => name.to_ascii_lowercase().replace('_', "-"),
		Ecosystem::Pypi => normalized_python_name(name),
		Ecosystem::Npm | Ecosystem::Pub | Ecosystem::Packagist => name.to_ascii_lowercase(),
		Ecosystem::Go => name.trim_end_matches('/').to_owned(),
		Ecosystem::Rubygems => name.to_owned(),
	}
}

/// Whether a ban on `banned` covers `package`: the same package, or in Go, a package inside the banned module or
/// folder, which `go get` adds by adding that module.
fn covers(ecosystem: Ecosystem, banned: &str, package: &str) -> bool {
	let (banned, package) = (package_key(ecosystem, banned), package_key(ecosystem, package));
	package == banned
		|| (ecosystem == Ecosystem::Go
			&& package
				.strip_prefix(banned.as_str())
				.is_some_and(|rest| rest.starts_with('/')))
}
