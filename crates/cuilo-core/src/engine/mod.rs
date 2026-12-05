//! The engine: one entry point shared by the CLI, the MCP server and the GUI.

mod builder;
mod capture;
mod format;
mod imports;
mod install;
mod packages;
mod planner;
mod propose;
mod regions;
mod remove;
mod required;
mod status;
mod update;
mod verify;

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use semver::Version;

pub use builder::EngineBuilder;
pub use capture::CaptureRequest;
pub use install::{InstallCommand, Installs};
pub use propose::{
	HandEdit, Proposal, ProposedHunk, ProposedPiece, RecordedSource, Skipped, SkippedKind, Substitution, TemplateChange,
};
pub use remove::{Dependent, RemoveRequest, RemoveTarget};
pub use status::{FileState, FileStatus, LineOrigin, Provenance};
pub use update::UpdateRequest;
pub use verify::{Check, CheckResult, Verification};

pub(crate) use format::Formatting;

use crate::event::EventSink;
use crate::history::{self, Edit, History, HistoryError, Transaction};
use crate::migrate::AstGrep;
use crate::model::{Locale, Name, PackRef, Permissions, RelPath, Values, VersionRange, or_list};
use crate::pack::{InputError, Pack, RenderError};
use crate::patch::{PatchError, PatchKind, Patchers};
use crate::plan::{Action, Plan, Rejected, Validated};
use crate::policy::{self, Namespaces, Policy, PolicyError, PolicyFetch, ReviewedPacks, Violations};
use crate::workspace::{
	ConfigError, LockError, Lockfile, ObjectStore, ProjectConfig, ProjectModel, StoreError, Workspace, WorkspaceError,
};

/// Finds packs by name and version, e.g. to rebuild an original that is not cached.
pub trait PackProvider {
	/// The pack `name` at exactly `version`.
	fn pack(&self, name: &Name, version: &Version) -> Option<&Pack>;

	/// The newest version it has of the pack `name`; `None` by default.
	fn newest(&self, _name: &Name) -> Option<&Pack> {
		None
	}
}

impl PackProvider for [Pack] {
	fn pack(&self, name: &Name, version: &Version) -> Option<&Pack> {
		self
			.iter()
			.find(|pack| pack.manifest().name == *name && pack.manifest().version == *version)
	}

	fn newest(&self, name: &Name) -> Option<&Pack> {
		self
			.iter()
			.filter(|pack| pack.manifest().name == *name)
			.max_by(|a, b| a.manifest().version.cmp(&b.manifest().version))
	}
}

/// A request to generate one piece.
#[derive(Clone, Copy, Debug)]
pub struct PieceRequest<'a> {
	/// The pack.
	pub pack: &'a Pack,
	/// The packs `pack` requires, directly or through each other, as resolved for this project, e.g. by
	/// `cuilo_packs::Resolver::requirements`; `cuilo.lock` records them with it, and its pieces can require theirs.
	pub required: &'a [Pack],
	/// Piece name.
	pub piece: &'a str,
	/// Input values; config defaults fill the rest.
	pub inputs: &'a Values,
	/// Variant to use instead of detection.
	pub variant: Option<&'a str>,
	/// Output folder instead of config or the piece's target.
	pub target: Option<&'a RelPath>,
	/// Permissions the user granted; defaults to what the pack declares.
	pub granted: Option<&'a Permissions>,
	/// Allow replacing existing files that differ.
	pub force: bool,
	/// Apply the patches of the pieces' wiring steps instead of listing those steps as next steps;
	/// [`Engine::plan_adopt`] ignores it.
	pub wire: bool,
}

/// Why an engine operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EngineError {
	/// The pack has no such piece.
	#[error("pack `{pack}` has no piece `{piece}`")]
	UnknownPiece {
		/// Pack name.
		pack: String,
		/// Requested piece.
		piece: String,
	},
	/// A piece requires a piece that the pack it names lacks.
	#[error("`{piece}` requires `{required}`, but `{pack}` has no piece `{missing}`")]
	MissingRequiredPiece {
		/// The requiring piece, as `pack/piece`.
		piece: String,
		/// The requirement as the piece writes it.
		required: String,
		/// The required pack's name and version.
		pack: String,
		/// The missing piece.
		missing: Name,
	},
	/// A pack requires a pack the request does not include.
	#[error("{0}, which was not resolved for this plan")]
	Unresolved(Box<Required>),
	/// The request includes a required pack outside the range a pack requires.
	#[error("{required}, but the plan has `{found}`")]
	OutOfRange {
		/// The requirement.
		required: Box<Required>,
		/// Name and version of the pack the plan has instead.
		found: String,
	},
	/// A pack version is outside the range that another pack in the project requires.
	#[error(
		"cannot move `{name}` to {version}: {required}; keep `{name}` within {}, or first update `{}` to a version that accepts {version}",
		.required.range,
		.required.by
	)]
	BreaksDependent {
		/// The pack whose version would change.
		name: Name,
		/// The version it would get.
		version: Version,
		/// The requirement of the pack in the project that it would break.
		required: Box<Required>,
	},
	/// A required pack has to change version, but the project has pieces from its current version.
	#[error(
		"{}, which resolves to `{}` {}, but the project has pieces from `{}` {}; update them first with `cuilo update {} --from {}`",
		.0.required,
		.0.name,
		.0.wanted,
		.0.name,
		.0.version,
		.0.name,
		.0.from
	)]
	RequiredInUse(Box<InUse>),
	/// Packs require each other.
	#[error("packs require each other: {0}")]
	RequirementCycle(String),
	/// No file a patch may edit exists; holds its alternatives.
	#[error("cannot patch {}: {}", or_list(.0), if .0.len() == 1 { "the file does not exist" } else { "none of them exists" })]
	PatchTarget(Vec<RelPath>),
	/// A patch failed.
	#[error("patch on `{file}`: {source}")]
	Patch {
		/// File being patched.
		file: RelPath,
		/// The cause.
		source: PatchError,
	},
	/// A configured patcher is invalid.
	#[error("patcher `{kind}`: {source}")]
	Patcher {
		/// Patch kind.
		kind: PatchKind,
		/// The cause.
		source: PatchError,
	},
	/// The pack's files differ from the ones the lockfile pinned for this version.
	#[error("pack `{name}` {version} differs from the version in the lockfile; it was changed without a new version")]
	PackChanged {
		/// Pack name.
		name: Name,
		/// Pack version.
		version: Version,
	},
	/// A plan could not be verified.
	#[error("verify: {0}")]
	Verify(String),
	/// Project files cannot be captured as a piece.
	#[error("capture: {0}")]
	Capture(String),
	/// The project has nothing generated from the pack.
	#[error("this project has no pieces from pack `{0}` to update")]
	NotInstalled(Name),
	/// What to remove matches no generated piece, or several where it has to name one.
	#[error("{0}")]
	Unmatched(String),
	/// Pieces that stay require pieces a removal takes out; holds each requirement.
	#[error("{}", remove::required_by(.0))]
	RequiredBy(Vec<Dependent>),
	/// The pack is not signed by the key that signed the version in the lockfile.
	#[error("pack `{name}` was signed by the key {expected}, but this version is {}", .actual.as_deref().map_or_else(|| "not signed by a trusted key".to_owned(), |key| format!("signed by the key {key}")))]
	SignerChanged {
		/// Pack name.
		name: Name,
		/// Id of the key in the lockfile.
		expected: String,
		/// Id of the key of this version's verified signature.
		actual: Option<String>,
	},
	/// The pack lacks the GitHub attestation, from the repository that attested the version in the lockfile.
	#[error("pack `{name}` was attested by the GitHub repository `{expected}`, but {}", .actual.as_deref().map_or_else(|| "cuilo verified no attestation of this version; load it with `--require-attestation`, `signing.attestations` in your user config or `packs.attestations` in a team policy, so cuilo checks it with `gh`".to_owned(), |actual| format!("this version is attested by `{actual}`")))]
	AttestationChanged {
		/// Pack name.
		name: Name,
		/// Repository in the lockfile, `owner/name`.
		expected: String,
		/// Repository whose attestation of this version cuilo verified.
		actual: Option<String>,
	},
	/// Two pieces in one plan write the same file.
	#[error("two pieces in this plan write `{0}`")]
	Overlap(RelPath),
	/// An original could not be rebuilt to the recorded hash.
	#[error("rebuilt original of `{0}` does not match the lockfile")]
	BaseMismatch(RelPath),
	/// Invalid inputs.
	#[error(transparent)]
	Input(#[from] InputError),
	/// Rendering failed.
	#[error(transparent)]
	Render(#[from] RenderError),
	/// The plan was rejected.
	#[error(transparent)]
	Rejected(#[from] Rejected),
	/// Config is invalid.
	#[error(transparent)]
	Config(#[from] ConfigError),
	/// The lockfile is invalid.
	#[error(transparent)]
	Lock(#[from] LockError),
	/// A transaction failed.
	#[error(transparent)]
	History(#[from] HistoryError),
	/// The object cache failed.
	#[error(transparent)]
	Store(#[from] StoreError),
	/// A project file operation failed.
	#[error(transparent)]
	Workspace(#[from] WorkspaceError),
	/// The team policy could not be read, or blocks the plan.
	#[error(transparent)]
	Policy(#[from] PolicyError),
}

/// One pack's requirement on another, as errors name it: `` `app 1.0.0` requires `@acme/base` ^1.2 ``.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Required {
	/// Name and version of the requiring pack.
	pub by: String,
	/// The required pack, as the requiring pack's `[requires]` names it.
	pub pack: PackRef,
	/// The versions it accepts.
	pub range: VersionRange,
}

impl fmt::Display for Required {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "`{}` requires `{}` {}", self.by, self.pack, self.range)
	}
}

/// A required pack that would change version while the project has pieces from the version it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InUse {
	/// The requirement that needs the other version.
	pub required: Required,
	/// The required pack's name.
	pub name: Name,
	/// The version the project has pieces from.
	pub version: Version,
	/// The version the requirement resolved to.
	pub wanted: Version,
	/// The source of that version.
	pub from: String,
}

/// The engine for one project; `Send + Sync`, so a GUI or server can keep and share it.
pub struct Engine {
	workspace: Workspace,
	config: ProjectConfig,
	patchers: Patchers,
	ast_grep: Arc<dyn AstGrep>,
	formatting: Formatting,
	/// Whether the user trusts the project, so its checks may run; a custom formatter does not count.
	checks_trusted: bool,
	verify_dir: Option<std::path::PathBuf>,
	/// The reader's locale, for the next steps' translations.
	locale: Option<Locale>,
	root: Option<std::path::PathBuf>,
	sink: Arc<dyn EventSink>,
	/// Where org policies are cached, by hash.
	policy_cache: Option<std::path::PathBuf>,
	/// Downloads an org policy the cache lacks; without it, only the cache is read.
	policy_fetch: Option<Arc<dyn PolicyFetch>>,
	/// Says which packs the community directory lists as Reviewed, for `packs.reviewed_only`.
	reviewed: Option<Arc<dyn ReviewedPacks>>,
}

impl fmt::Debug for Engine {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Engine")
			.field("workspace", &self.workspace)
			.field("patchers", &self.patchers)
			.finish_non_exhaustive()
	}
}

impl Engine {
	/// Configures an engine.
	pub fn builder() -> EngineBuilder {
		EngineBuilder::default()
	}

	/// Opens the project at `root` with the user's own config and no event sink.
	pub fn open(root: &Path) -> Result<Self, EngineError> {
		Self::builder().open(root)
	}

	/// The project config, read when the engine opened.
	#[must_use]
	pub fn config(&self) -> &ProjectConfig {
		&self.config
	}

	/// Detects the project model.
	pub fn project(&self) -> Result<ProjectModel, EngineError> {
		Ok(crate::workspace::detect(&self.workspace, &self.config)?)
	}

	/// The lockfile, or an empty one.
	pub fn lockfile(&self) -> Result<Lockfile, EngineError> {
		Ok(Lockfile::load(&self.workspace)?)
	}

	/// The team policy in force: `cuilo.policy.toml` and the org policy it extends, read from the cache or else
	/// downloaded once; empty for a project without the file. Read again on every call, so edits apply at once.
	pub fn policy(&self) -> Result<Policy, EngineError> {
		Ok(policy::load(
			&self.workspace,
			&Namespaces::of(&self.config),
			self.policy_cache.as_deref(),
			self.policy_fetch.as_deref(),
			self.reviewed.as_deref(),
		)?)
	}

	/// Refuses a plan that breaks the team policy, or that was checked against another `cuilo.policy.toml`.
	fn allowed(&self, plan: &Plan<Validated>) -> Result<(), EngineError> {
		if !plan.violations().is_empty() {
			return Err(PolicyError::Violated(Violations(plan.violations().to_vec())).into());
		}
		if policy::file_digest(&self.workspace)? != plan.policy_file() {
			return Err(PolicyError::Changed.into());
		}
		Ok(())
	}

	/// Applies a validated plan as one transaction; refused while it breaks the team policy.
	pub fn apply(&self, plan: Plan<Validated>) -> Result<Transaction, EngineError> {
		self.allowed(&plan)?;
		let (summary, changes, record) = plan.into_parts();
		let lock_after = if record.changes_lock() {
			let mut lock = self.lockfile()?;
			record.write_into(&mut lock);
			Some(lock.to_toml())
		} else {
			None
		};
		let edits: Vec<Edit<'_>> = changes
			.iter()
			.filter(|change| change.action != Action::Unchanged)
			.map(|change| Edit {
				path: &change.path,
				expected: change.current,
				contents: (change.action != Action::Delete).then_some(change.contents.as_slice()),
			})
			.collect();
		let transaction = history::apply(
			&self.workspace,
			summary,
			&edits,
			lock_after.as_deref().map(str::as_bytes),
			self.sink.as_ref(),
		)?;
		let store = self.store();
		for blob in record.blobs {
			store.put(&blob)?;
		}
		Ok(transaction)
	}

	/// Undoes the last transaction.
	pub fn undo(&self, force: bool) -> Result<Option<Transaction>, EngineError> {
		Ok(history::undo(&self.workspace, force, self.sink.as_ref())?)
	}

	/// Transactions that can be undone, oldest first.
	pub fn history(&self) -> Result<Vec<Transaction>, EngineError> {
		Ok(History::new(&self.workspace).entries()?)
	}

	fn store(&self) -> ObjectStore<'_> {
		ObjectStore::new(&self.workspace)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn engine_should_be_send_and_sync() {
		fn assert_send_sync<T: Send + Sync>() {}
		assert_send_sync::<Engine>();
	}
}
