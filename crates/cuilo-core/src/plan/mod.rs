//! Plans: proposed changes, checked against the project and permissions before any write.

mod diff;
mod merge;
mod permissions;
mod review;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Serialize;

pub(crate) use diff::origin_line;
pub use merge::OnConflict;
pub(crate) use merge::{Labels, merge};
pub(crate) use permissions::{is_forbidden, is_forbidden_in};
pub use review::{Hunk, Pick, SelectError, Selection};

use crate::model::{Dependency, Digest, Ecosystem, Name, Permissions, RelPath};
use crate::policy::{Policy, Violation};
use crate::template;
use crate::workspace::{Instance, Lockfile, PackRecord, Workspace, WorkspaceError};

/// A plan still being built; it cannot be applied.
#[derive(Debug, Default)]
pub struct Draft {
	proposals: Vec<Proposal>,
	problems: Vec<Problem>,
	/// The packs whose pieces write each path; a path without an entry is the plan's own pack's.
	writers: BTreeMap<RelPath, BTreeSet<Name>>,
	/// The packs whose pieces import each package; a package without an entry is the plan's own pack's.
	importers: BTreeMap<(Ecosystem, String), BTreeSet<Name>>,
	/// The pack the plan comes from, whose rules are the plan's.
	main: Option<Name>,
	/// What the other packs whose pieces the plan adds declare, by name.
	others: BTreeMap<Name, Permissions>,
	/// The team policy the plan must keep.
	policy: Policy,
	/// Files the plan's patches edit.
	patched: BTreeSet<RelPath>,
}

/// Something the user should know about a plan, or a proposal, that does not stop it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Note {
	/// The path involved.
	pub path: RelPath,
	/// What happened.
	pub message: String,
}

/// A generated file or patch region that a removal leaves in the project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Kept {
	/// The file.
	pub path: RelPath,
	/// Whether the whole file stays, or a region cuilo inserted into it.
	pub kind: KeptKind,
	/// Why it stays.
	pub reason: String,
}

/// What a removal leaves in a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum KeptKind {
	/// The whole file, which cuilo stops tracking.
	File,
	/// A region a patch inserted.
	Region,
}

/// A plan checked against the project; the only kind that can be applied.
#[derive(Debug)]
pub struct Validated {
	changes: Vec<Change>,
}

/// Proposed changes in state `S`.
#[derive(Debug)]
pub struct Plan<S> {
	summary: String,
	record: Record,
	notes: Vec<Note>,
	next_steps: Vec<String>,
	/// What a removal leaves in place.
	kept: Vec<Kept>,
	/// The team policy rules the plan breaks; a plan with any cannot be applied.
	violations: Vec<Violation>,
	/// The hash of `cuilo.policy.toml` the plan was checked against.
	policy_file: Option<Digest>,
	state: S,
}

/// What a plan changes in the lockfile and adds to the object cache.
#[derive(Debug, Default)]
pub(crate) struct Record {
	/// The pack the plan comes from, then the packs it requires.
	pub packs: Vec<PackRecord>,
	/// Generated pieces.
	pub instances: Vec<Instance>,
	/// Ids of the instances the plan removes.
	pub removed: Vec<String>,
	/// Packages the pieces import.
	pub dependencies: Vec<Dependency>,
	/// Content to cache, such as patch regions.
	pub blobs: Vec<Vec<u8>>,
	/// Steps whose patches the plan applies.
	pub wired: Vec<WiredStep>,
}

impl Record {
	/// Removes the removed instances from `lock` and writes the packs and instances into it, then drops the packs
	/// nothing needs any more; returns their names.
	pub(crate) fn write_into(&self, lock: &mut Lockfile) -> Vec<Name> {
		lock.instances.retain(|instance| !self.removed.contains(&instance.id));
		for pack in &self.packs {
			lock.upsert_pack(pack.clone());
		}
		for instance in &self.instances {
			lock.upsert(instance.clone());
		}
		lock.prune()
	}

	/// Whether applying the plan changes the lockfile's records.
	pub(crate) fn changes_lock(&self) -> bool {
		!(self.instances.is_empty() && self.packs.is_empty() && self.removed.is_empty())
	}
}

/// A step the plan does with its patches instead of listing it.
#[derive(Debug)]
pub(crate) struct WiredStep {
	/// Id of the instance it belongs to.
	pub instance: String,
	/// Files its patches edit.
	pub files: Vec<RelPath>,
	/// Its text, listed again if the user skips those files.
	pub text: String,
}

#[derive(Debug)]
enum Proposal {
	Create {
		path: RelPath,
		contents: Vec<u8>,
	},
	Modify {
		path: RelPath,
		before: Vec<u8>,
		after: Vec<u8>,
		conflicts: usize,
	},
	Delete {
		path: RelPath,
		before: Vec<u8>,
	},
}

/// One change in a validated plan.
#[derive(Clone, Debug, Serialize)]
pub struct Change {
	/// Project-relative path.
	pub path: RelPath,
	/// What happens to the file.
	pub action: Action,
	/// Why this path deserves attention, if it does.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub risk: Option<&'static str>,
	/// Unified diff for modified text files.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub diff: Option<String>,
	/// Regions where the user's edits and a pack's new version conflict.
	#[serde(skip_serializing_if = "is_zero")]
	pub conflicts: usize,
	#[serde(skip)]
	pub(crate) current: Option<Digest>,
	#[serde(skip)]
	pub(crate) before: Option<Vec<u8>>,
	#[serde(skip)]
	pub(crate) contents: Vec<u8>,
}

/// What a change does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Action {
	/// A new file.
	Create,
	/// Replaces an existing file, only with `force`.
	Overwrite,
	/// Edits an existing file.
	Modify,
	/// Removes a file.
	Delete,
	/// The file already has this content.
	Unchanged,
}

/// Limits a plan must respect.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rules<'a> {
	/// What the pack declares it may write.
	pub declared: &'a Permissions,
	/// What the user granted the pack.
	pub granted: &'a Permissions,
	/// Allow replacing existing files that differ.
	pub force: bool,
	/// What to do with conflicting merges.
	pub on_conflict: OnConflict,
}

/// Why a plan was rejected.
#[derive(Debug, thiserror::Error, Serialize)]
pub struct Rejected {
	/// Every problem found.
	pub problems: Vec<Problem>,
	/// The team policy rules the plan also breaks.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub violations: Vec<Violation>,
}

impl fmt::Display for Rejected {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "plan rejected")?;
		for problem in &self.problems {
			write!(f, "\n  {}: {}", problem.path, problem.message)?;
		}
		for violation in &self.violations {
			write!(f, "\n  {violation}")?;
		}
		Ok(())
	}
}

/// One reason a plan cannot be applied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
	/// The path involved.
	pub path: RelPath,
	/// Kind of problem.
	pub kind: ProblemKind,
	/// Human-readable explanation.
	pub message: String,
}

/// Kinds of plan problems.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProblemKind {
	/// The file exists with other content, or changed while planning.
	Conflict,
	/// The pack does not declare permission to write here.
	NotDeclared,
	/// The user did not grant permission to write here.
	NotGranted,
	/// No pack may write here.
	Forbidden,
	/// The path goes through a symlink or a file.
	Unsafe,
	/// A tool the plan needs is not available.
	Unavailable,
}

/// A serializable summary of a validated plan.
#[derive(Clone, Debug, Serialize)]
pub struct PlanReport<'a> {
	/// What the plan does.
	pub summary: &'a str,
	/// Every change.
	pub changes: &'a [Change],
	/// Instances recorded in the lockfile.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub instances: Vec<&'a str>,
	/// Ids of the instances removed from the lockfile.
	#[serde(skip_serializing_if = "<[String]>::is_empty")]
	pub removed: &'a [String],
	/// Generated files and patch regions a removal leaves in place, each with why.
	#[serde(skip_serializing_if = "<[Kept]>::is_empty")]
	pub kept: &'a [Kept],
	/// Packages to add to the project; cuilo lists them but does not install them.
	#[serde(skip_serializing_if = "<[Dependency]>::is_empty")]
	pub dependencies: &'a [Dependency],
	/// Things to know that do not stop the plan.
	#[serde(skip_serializing_if = "<[Note]>::is_empty")]
	pub notes: &'a [Note],
	/// What the user still has to do once the plan is applied, such as mounting routes cuilo did not wire.
	#[serde(skip_serializing_if = "<[String]>::is_empty")]
	pub next_steps: &'a [String],
	/// The team policy rules the plan breaks, each naming the rule and its policy; such a plan cannot be applied.
	#[serde(skip_serializing_if = "<[Violation]>::is_empty")]
	pub violations: &'a [Violation],
}

impl Plan<Draft> {
	/// An empty plan.
	pub(crate) fn new(summary: impl Into<String>) -> Self {
		Self {
			summary: summary.into(),
			record: Record::default(),
			notes: Vec::new(),
			next_steps: Vec::new(),
			kept: Vec::new(),
			violations: Vec::new(),
			policy_file: None,
			state: Draft::default(),
		}
	}

	/// Checks the plan against `policy` from here on.
	pub(crate) fn govern(&mut self, policy: Policy) {
		self.policy_file = policy.file_digest();
		self.state.policy = policy;
	}

	/// The team policy the plan must keep.
	pub(crate) fn policy(&self) -> &Policy {
		&self.state.policy
	}

	/// Records rules of the team policy the plan breaks, once each.
	pub(crate) fn violate(&mut self, violations: impl IntoIterator<Item = Violation>) {
		for violation in violations {
			if !self.violations.contains(&violation) {
				self.violations.push(violation);
			}
		}
	}

	/// Records that a patch edits `path`, a file the project has.
	pub(crate) fn patched(&mut self, path: &RelPath) {
		self.state.patched.insert(path.clone());
	}

	/// Proposes a new file.
	pub(crate) fn create(&mut self, path: RelPath, contents: Vec<u8>) {
		self.state.proposals.push(Proposal::Create { path, contents });
	}

	/// Proposes editing a file whose current content is `before`.
	pub(crate) fn modify(&mut self, path: RelPath, before: Vec<u8>, after: Vec<u8>) {
		self.merged(path, before, after, 0);
	}

	/// Proposes the result of a merge with `conflicts` conflicting regions.
	pub(crate) fn merged(&mut self, path: RelPath, before: Vec<u8>, after: Vec<u8>, conflicts: usize) {
		self.state.proposals.push(Proposal::Modify {
			path,
			before,
			after,
			conflicts,
		});
	}

	/// Proposes removing a file whose current content is `before`.
	pub(crate) fn delete(&mut self, path: RelPath, before: Vec<u8>) {
		self.state.proposals.push(Proposal::Delete { path, before });
	}

	/// Rejects the plan for a reason found while planning.
	pub(crate) fn reject(&mut self, path: RelPath, kind: ProblemKind, message: impl Into<String>) {
		self.state.problems.push(Problem {
			path,
			kind,
			message: message.into(),
		});
	}

	/// Tells the user something that does not stop the plan, once.
	pub(crate) fn note(&mut self, path: RelPath, message: impl Into<String>) {
		let note = Note {
			path,
			message: message.into(),
		};
		if !self.notes.contains(&note) {
			self.notes.push(note);
		}
	}

	/// Lists `text` as something the user does once the plan is applied, once.
	pub(crate) fn next_step(&mut self, text: String) {
		self.list_next_step(text);
	}

	/// Lists a generated file, or a region in it, that the plan leaves in place, and why, once.
	pub(crate) fn leave(&mut self, path: RelPath, kind: KeptKind, reason: impl Into<String>) {
		let kept = Kept {
			path,
			kind,
			reason: reason.into(),
		};
		if !self.kept.contains(&kept) {
			self.kept.push(kept);
		}
	}

	/// Removes the instance `id` from the lockfile when applied.
	pub(crate) fn forget(&mut self, id: &str) {
		if !self.record.removed.iter().any(|removed| removed == id) {
			self.record.removed.push(id.to_owned());
		}
	}

	/// Records that the patches of the step `text` of `instance` edit `files`.
	pub(crate) fn wired(&mut self, instance: &str, files: Vec<RelPath>, text: String) {
		self.record.wired.push(WiredStep {
			instance: instance.to_owned(),
			files,
			text,
		});
	}

	/// Records `instance` in the lockfile when applied.
	pub(crate) fn record(&mut self, instance: Instance) {
		self.record.instances.push(instance);
	}

	/// Records `pack` in the lockfile when applied, replacing a record of the same name.
	pub(crate) fn record_pack(&mut self, pack: PackRecord) {
		self.record.packs.retain(|recorded| recorded.name != pack.name);
		self.record.packs.push(pack);
	}

	/// Records that a piece of the pack `pack` writes `path`, so that pack's permissions apply to it.
	pub(crate) fn written_by(&mut self, path: &RelPath, pack: &Name) {
		self.state.writers.entry(path.clone()).or_default().insert(pack.clone());
	}

	/// Records that a piece of the pack `pack` imports `dependency`, so that pack's permissions apply to it.
	pub(crate) fn imported_by(&mut self, dependency: &Dependency, pack: &Name) {
		self
			.state
			.importers
			.entry((dependency.ecosystem, dependency.name.clone()))
			.or_default()
			.insert(pack.clone());
	}

	/// The packs `lock` drops once the plan is applied, because nothing needs them any more.
	pub(crate) fn dropped_packs(&self, lock: &Lockfile) -> Vec<Name> {
		self.record.write_into(&mut lock.clone())
	}

	/// Says which pack the plan comes from, and what the other packs whose pieces it adds declare.
	pub(crate) fn draws_on(&mut self, main: &Name, others: BTreeMap<Name, Permissions>) {
		self.state.main = Some(main.clone());
		self.state.others = others;
	}

	/// Removes and returns the dependencies listed so far.
	pub(crate) fn take_dependencies(&mut self) -> Vec<Dependency> {
		std::mem::take(&mut self.record.dependencies)
	}

	/// Lists `dependency` as needed, once.
	pub(crate) fn depend(&mut self, dependency: Dependency) {
		let same = |existing: &Dependency| existing.ecosystem == dependency.ecosystem && existing.name == dependency.name;
		if !self.record.dependencies.iter().any(same) {
			self.record.dependencies.push(dependency);
		}
	}

	/// Whether the plan already writes `path`.
	pub(crate) fn writes(&self, path: &RelPath) -> bool {
		self.state.proposals.iter().any(|proposal| proposal.path() == path)
	}

	/// Caches `blob`, such as a patch region, in the object store when applied.
	pub(crate) fn keep(&mut self, blob: Vec<u8>) {
		self.record.blobs.push(blob);
	}

	/// Checks every proposal against the project, `rules` and the team policy.
	pub(crate) fn validate(mut self, workspace: &Workspace, rules: &Rules<'_>) -> Result<Plan<Validated>, Rejected> {
		let mut problems = std::mem::take(&mut self.state.problems);
		let proposals = std::mem::take(&mut self.state.proposals);
		let mut changes = Vec::new();
		let mut violations = Vec::new();
		let none = Permissions::default();
		for proposal in proposals {
			let writers = self.state.writers.get(proposal.path());
			let main = writers.is_none_or(|writers| self.state.main.as_ref().is_none_or(|main| writers.contains(main)));
			let others: Vec<(&Name, &Permissions)> = writers
				.into_iter()
				.flatten()
				.filter(|writer| self.state.main.as_ref() != Some(*writer))
				.map(|writer| (writer, self.state.others.get(writer).unwrap_or(&none)))
				.collect();
			match check(proposal, workspace, rules, main, &others) {
				Ok(change) if change.conflicts > 0 && rules.on_conflict == OnConflict::Refuse => {
					problems.push(Problem {
						message: format!(
							"{} region(s) conflict with your edits; choose markers, ours or theirs to resolve them",
							change.conflicts
						),
						path: change.path,
						kind: ProblemKind::Conflict,
					});
				}
				Ok(change) => {
					violations.extend(self.state.change_violations(&change));
					changes.push(change);
				}
				Err(problem) => problems.push(problem),
			}
		}
		violations.extend(self.state.dependency_violations(&self.record.dependencies));
		self.violate(violations);
		for dependency in &self.record.dependencies {
			let importers = self
				.state
				.importers
				.get(&(dependency.ecosystem, dependency.name.clone()));
			let main = importers.is_none_or(|importers| self.state.main.as_ref().is_none_or(|main| importers.contains(main)));
			let path = RelPath::constant(dependency.ecosystem.manifest());
			if main && !rules.granted.dependencies {
				problems.push(Problem {
					path,
					kind: ProblemKind::NotGranted,
					message: format!(
						"you have not granted the pack permission to add the dependency `{}`",
						dependency.name
					),
				});
				continue;
			}
			let refused = importers.into_iter().flatten().find(|importer| {
				self.state.main.as_ref() != Some(*importer)
					&& !self
						.state
						.others
						.get(*importer)
						.is_some_and(|permissions| permissions.dependencies)
			});
			if let Some(importer) = refused {
				problems.push(Problem {
					path,
					kind: ProblemKind::NotDeclared,
					message: format!(
						"the required pack `{importer}` does not declare permission to add the dependency `{}`",
						dependency.name
					),
				});
			}
		}

		if problems.is_empty() {
			Ok(Plan {
				summary: self.summary,
				record: self.record,
				notes: self.notes,
				next_steps: self.next_steps,
				kept: self.kept,
				violations: self.violations,
				policy_file: self.policy_file,
				state: Validated { changes },
			})
		} else {
			Err(Rejected {
				problems,
				violations: self.violations,
			})
		}
	}
}

impl Draft {
	/// What the team policy says of `change`: the paths it caps, and patches to files the project has.
	fn change_violations(&self, change: &Change) -> Vec<Violation> {
		if change.action == Action::Unchanged {
			return Vec::new();
		}
		let Some(pack) = self
			.writers
			.get(&change.path)
			.and_then(|writers| writers.iter().next())
			.or(self.main.as_ref())
		else {
			return Vec::new();
		};
		let mut violations = self.policy.check_write(pack, &change.path);
		if change.action == Action::Modify && self.patched.contains(&change.path) {
			violations.extend(self.policy.check_patch(pack, &change.path));
		}
		violations
	}

	/// What the team policy says of the pieces adding `dependencies`.
	fn dependency_violations(&self, dependencies: &[Dependency]) -> Vec<Violation> {
		dependencies
			.iter()
			.filter_map(|dependency| {
				let importer = self
					.importers
					.get(&(dependency.ecosystem, dependency.name.clone()))
					.and_then(|importers| importers.iter().next())
					.or(self.main.as_ref())?;
				Some(self.policy.check_dependency(importer, dependency))
			})
			.flatten()
			.collect()
	}
}

impl Plan<Validated> {
	/// What the plan does.
	#[must_use]
	pub fn summary(&self) -> &str {
		&self.summary
	}

	/// Every change, including unchanged files.
	#[must_use]
	pub fn changes(&self) -> &[Change] {
		&self.state.changes
	}

	/// The instances recorded on apply.
	#[must_use]
	pub fn instances(&self) -> &[Instance] {
		&self.record.instances
	}

	/// Ids of the instances removed from the lockfile on apply.
	#[must_use]
	pub fn removed(&self) -> &[String] {
		&self.record.removed
	}

	/// Generated files and patch regions a removal leaves in place.
	#[must_use]
	pub fn kept(&self) -> &[Kept] {
		&self.kept
	}

	/// Packages the pieces import; cuilo does not install them.
	#[must_use]
	pub fn dependencies(&self) -> &[Dependency] {
		&self.record.dependencies
	}

	/// The packs recorded in the lockfile on apply: the plan's own, then the packs it requires.
	#[must_use]
	pub fn packs(&self) -> &[PackRecord] {
		&self.record.packs
	}

	/// Things to know that do not stop the plan.
	#[must_use]
	pub fn notes(&self) -> &[Note] {
		&self.notes
	}

	/// What the user still has to do once the plan is applied, such as mounting routes cuilo did not wire.
	#[must_use]
	pub fn next_steps(&self) -> &[String] {
		&self.next_steps
	}

	/// The team policy rules the plan breaks; [`Engine::apply`](crate::Engine::apply) refuses a plan with any.
	#[must_use]
	pub fn violations(&self) -> &[Violation] {
		&self.violations
	}

	/// The hash of `cuilo.policy.toml` the plan was checked against; `None` when the project had none.
	#[must_use]
	pub fn policy_file(&self) -> Option<Digest> {
		self.policy_file
	}

	/// A serializable summary.
	#[must_use]
	pub fn report(&self) -> PlanReport<'_> {
		PlanReport {
			summary: &self.summary,
			changes: &self.state.changes,
			instances: self
				.record
				.instances
				.iter()
				.map(|instance| instance.id.as_str())
				.collect(),
			removed: &self.record.removed,
			kept: &self.kept,
			dependencies: &self.record.dependencies,
			notes: &self.notes,
			next_steps: &self.next_steps,
			violations: &self.violations,
		}
	}

	pub(crate) fn into_parts(self) -> (String, Vec<Change>, Record) {
		(self.summary, self.state.changes, self.record)
	}
}

impl<S> Plan<S> {
	fn list_next_step(&mut self, text: String) {
		if !self.next_steps.contains(&text) {
			self.next_steps.push(text);
		}
	}
}

impl Proposal {
	fn path(&self) -> &RelPath {
		match self {
			Self::Create { path, .. } | Self::Modify { path, .. } | Self::Delete { path, .. } => path,
		}
	}
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "serde passes fields by reference")]
fn is_zero(count: &usize) -> bool {
	*count == 0
}

/// Checks one proposal; `main` applies the plan's own rules, and `others` the permissions of other packs whose
/// pieces write the path.
fn check(
	proposal: Proposal,
	workspace: &Workspace,
	rules: &Rules<'_>,
	main: bool,
	others: &[(&Name, &Permissions)],
) -> Result<Change, Problem> {
	let path = proposal.path().clone();
	let problem = |kind, message: &str| Problem {
		path: path.clone(),
		kind,
		message: message.to_owned(),
	};

	let unsafe_entry = |error: WorkspaceError| match error {
		WorkspaceError::Symlink(_)
		| WorkspaceError::NotADir(_)
		| WorkspaceError::NotAFile(_)
		| WorkspaceError::Special(_) => problem(ProblemKind::Unsafe, &error.to_string()),
		WorkspaceError::Io { .. } => problem(ProblemKind::Conflict, &error.to_string()),
	};

	if permissions::is_forbidden_in(workspace, &path).map_err(unsafe_entry)? {
		return Err(problem(ProblemKind::Forbidden, permissions::forbidden_reason(&path)));
	}
	if main && !rules.declared.allows_write(&path) {
		return Err(problem(
			ProblemKind::NotDeclared,
			"the pack does not declare permission to write here",
		));
	}
	if main && !rules.granted.allows_write(&path) {
		return Err(problem(
			ProblemKind::NotGranted,
			"you have not granted the pack permission to write here",
		));
	}
	if let Some((name, _)) = others.iter().find(|(_, permissions)| !permissions.allows_write(&path)) {
		return Err(problem(
			ProblemKind::NotDeclared,
			&format!("the required pack `{name}` does not declare permission to write here"),
		));
	}
	let current = workspace.read(&path).map_err(unsafe_entry)?;

	let mut conflicts = 0;
	let (action, contents) = match (proposal, &current) {
		(Proposal::Create { contents, .. }, None) => (Action::Create, contents),
		(Proposal::Create { contents, .. }, Some(existing)) if *existing == contents => (Action::Unchanged, contents),
		(Proposal::Create { contents, .. }, Some(_)) if rules.force => (Action::Overwrite, contents),
		(Proposal::Create { .. }, Some(_)) => {
			return Err(problem(
				ProblemKind::Conflict,
				"file already exists with other content; use --force to replace it",
			));
		}
		(
			Proposal::Modify {
				before,
				after,
				conflicts: found,
				..
			},
			Some(existing),
		) if *existing == before => {
			conflicts = found;
			(
				if after == before {
					Action::Unchanged
				} else {
					Action::Modify
				},
				after,
			)
		}
		(Proposal::Delete { before, .. }, Some(existing)) if *existing == before => (Action::Delete, Vec::new()),
		(Proposal::Delete { .. }, None) => (Action::Unchanged, Vec::new()),
		(Proposal::Modify { .. } | Proposal::Delete { .. }, _) => {
			return Err(problem(
				ProblemKind::Conflict,
				"file changed while planning; plan again",
			));
		}
	};

	let diff = current
		.as_deref()
		.filter(|_| action != Action::Unchanged)
		.and_then(|before| text_diff(before, &contents));
	Ok(Change {
		risk: permissions::risk(&path),
		current: current.as_deref().map(Digest::of),
		before: current,
		path,
		action,
		diff,
		conflicts,
		contents,
	})
}

fn text_diff(before: &[u8], after: &[u8]) -> Option<String> {
	if template::is_binary(before) || template::is_binary(after) {
		return None;
	}
	Some(diff::unified(
		&String::from_utf8_lossy(before),
		&String::from_utf8_lossy(after),
	))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::model::Glob;

	fn src_only() -> Permissions {
		Permissions {
			write: vec![Glob::new("src/**").unwrap()],
			..Permissions::default()
		}
	}

	fn rel(path: &str) -> RelPath {
		RelPath::new(path).unwrap()
	}

	fn validate(plan: Plan<Draft>, workspace: &Workspace, force: bool) -> Result<Plan<Validated>, Rejected> {
		let permissions = src_only();
		plan.validate(
			workspace,
			&Rules {
				declared: &permissions,
				granted: &permissions,
				force,
				on_conflict: OnConflict::Refuse,
			},
		)
	}

	fn setup() -> (tempfile::TempDir, Workspace) {
		let dir = tempfile::tempdir().unwrap();
		let workspace = Workspace::open(dir.path()).unwrap();
		(dir, workspace)
	}

	#[test]
	fn validate_should_refuse_git_in_another_case_even_when_declared() {
		let (dir, workspace) = setup();
		std::fs::create_dir_all(dir.path().join(".git/hooks")).unwrap();
		let everything = Permissions {
			write: vec![Glob::new("**").unwrap()],
			..Permissions::default()
		};
		let mut plan = Plan::new("test");
		plan.create(rel(".GIT/hooks/pre-commit"), b"echo planted\n".to_vec());

		let rejected = plan
			.validate(
				&workspace,
				&Rules {
					declared: &everything,
					granted: &everything,
					force: false,
					on_conflict: OnConflict::Refuse,
				},
			)
			.unwrap_err();

		assert_eq!(rejected.problems[0].kind, ProblemKind::Forbidden);
		assert!(!dir.path().join(".git/hooks/pre-commit").exists());
	}

	#[test]
	fn validate_should_mark_new_file_as_create() {
		let (_dir, workspace) = setup();
		let mut plan = Plan::new("test");
		plan.create(rel("src/a.ts"), b"x".to_vec());

		assert_eq!(
			validate(plan, &workspace, false).unwrap().changes()[0].action,
			Action::Create
		);
	}

	#[test]
	fn validate_should_reject_existing_different_file() {
		let (_dir, workspace) = setup();
		workspace.write(&rel("src/a.ts"), b"mine").unwrap();
		let mut plan = Plan::new("test");
		plan.create(rel("src/a.ts"), b"x".to_vec());

		assert_eq!(
			validate(plan, &workspace, false).unwrap_err().problems[0].kind,
			ProblemKind::Conflict
		);
	}

	#[test]
	fn validate_should_overwrite_with_force_and_show_diff() {
		let (_dir, workspace) = setup();
		workspace.write(&rel("src/a.ts"), b"mine\n").unwrap();
		let mut plan = Plan::new("test");
		plan.create(rel("src/a.ts"), b"theirs\n".to_vec());

		let change = &validate(plan, &workspace, true).unwrap().changes()[0].clone();

		assert_eq!(
			(change.action, change.diff.as_deref()),
			(Action::Overwrite, Some("@@ -1,1 +1,1 @@\n-mine\n+theirs\n"))
		);
	}

	#[test]
	fn validate_should_mark_identical_file_as_unchanged() {
		let (_dir, workspace) = setup();
		workspace.write(&rel("src/a.ts"), b"x").unwrap();
		let mut plan = Plan::new("test");
		plan.create(rel("src/a.ts"), b"x".to_vec());

		assert_eq!(
			validate(plan, &workspace, false).unwrap().changes()[0].action,
			Action::Unchanged
		);
	}

	#[test]
	fn validate_should_reject_undeclared_path() {
		let (_dir, workspace) = setup();
		let mut plan = Plan::new("test");
		plan.create(rel("lib/a.ts"), b"x".to_vec());

		assert_eq!(
			validate(plan, &workspace, true).unwrap_err().problems[0].kind,
			ProblemKind::NotDeclared
		);
	}

	#[test]
	fn validate_should_reject_ungranted_path() {
		let (_dir, workspace) = setup();
		let declared = src_only();
		let granted = Permissions {
			write: vec![Glob::new("src/ui/**").unwrap()],
			..Permissions::default()
		};
		let mut plan = Plan::new("test");
		plan.create(rel("src/a.ts"), b"x".to_vec());

		let rejected = plan
			.validate(
				&workspace,
				&Rules {
					declared: &declared,
					granted: &granted,
					force: false,
					on_conflict: OnConflict::Refuse,
				},
			)
			.unwrap_err();

		assert_eq!(rejected.problems[0].kind, ProblemKind::NotGranted);
	}

	#[test]
	fn validate_should_forbid_git_even_when_granted() {
		let (_dir, workspace) = setup();
		let everything = Permissions {
			write: vec![Glob::new("**").unwrap()],
			..Permissions::default()
		};
		let mut plan = Plan::new("test");
		plan.create(rel(".git/hooks/pre-commit"), b"x".to_vec());

		let rejected = plan
			.validate(
				&workspace,
				&Rules {
					declared: &everything,
					granted: &everything,
					force: true,
					on_conflict: OnConflict::Refuse,
				},
			)
			.unwrap_err();

		assert_eq!(rejected.problems[0].kind, ProblemKind::Forbidden);
	}

	#[test]
	fn validate_should_reject_modify_when_file_changed() {
		let (_dir, workspace) = setup();
		workspace.write(&rel("src/a.ts"), b"changed").unwrap();
		let mut plan = Plan::new("test");
		plan.modify(rel("src/a.ts"), b"original".to_vec(), b"patched".to_vec());

		assert_eq!(
			validate(plan, &workspace, false).unwrap_err().problems[0].kind,
			ProblemKind::Conflict
		);
	}
}
