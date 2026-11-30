//! Planning a piece and the pieces it requires: inputs → render → patches → lock records → validation.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use super::required::PackSet;
use super::{Engine, EngineError, PieceRequest, regions};
use crate::model::{Digest, Fact, Input, Name, Permissions, RelPath, Stack, Values, Variant, or_list};
use crate::pack::{
	Pack, Piece, RenderRequest, Rendered, RenderedFile, RenderedPatch, RenderedStep, own_targets, render, resolve_inputs,
	target as render_target, variant as render_variant,
};
use crate::patch::{Patch, PatchError, Patched};
use crate::plan::{Draft, OnConflict, Plan, Rules, Validated};
use crate::policy::Namespaces;
use crate::workspace::{FileRecord, Instance, Lockfile, PackRecord, PatchRecord, instance_id, module_builds};

impl Engine {
	/// Plans generating a piece, and the pieces it requires that the project lacks; nothing is written.
	pub fn plan(&self, request: &PieceRequest<'_>) -> Result<Plan<Validated>, EngineError> {
		self.plan_pieces(request, false)
	}

	/// Plans taking over existing code: files the project already has are recorded as generated, unchanged,
	/// so later updates merge into them; missing files are created.
	pub fn plan_adopt(&self, request: &PieceRequest<'_>) -> Result<Plan<Validated>, EngineError> {
		self.plan_pieces(request, true)
	}

	fn plan_pieces(&self, request: &PieceRequest<'_>, adopt: bool) -> Result<Plan<Validated>, EngineError> {
		let pack = request.pack;
		let manifest = pack.manifest();
		let lock = self.lockfile()?;
		let packs = PackSet::new(pack, request.required, &lock)?;
		packs.refuse_moving_used(&lock)?;

		let main = pack.piece(request.piece).ok_or_else(|| EngineError::UnknownPiece {
			pack: manifest.name.to_string(),
			piece: request.piece.to_owned(),
		})?;
		let mut pieces = Vec::new();
		collect_required(&packs, pack, main, &lock, &mut pieces)?;
		pieces.push((pack, main));

		let stack = self.project()?.stack;
		let verb = if adopt { "adopt" } else { "add" };
		let mut plan = Plan::new(summary(verb, &manifest.name, &pieces));
		plan.govern(self.policy()?);
		let mut added = Added {
			adopt,
			wire: request.wire && !adopt,
			..Added::default()
		};
		for (owner, piece) in &pieces {
			let is_main = std::ptr::eq(*piece, main);
			let name = piece.manifest().name.as_str();
			let requested = request
				.variant
				.filter(|variant| is_main || piece.manifest().variants.iter().any(|v| v.name.as_str() == *variant));
			let variant = render_variant(piece, &stack, requested)?.map(|variant| &variant.name);
			let given = if is_main {
				request.inputs.clone()
			} else {
				shared_inputs(piece, request.inputs, variant)
			};
			let values = self.values(name, piece, Some(&given), &stack, variant)?;
			let target = if is_main { request.target } else { None };
			let variant = variant.map(Name::as_str);
			self.add_piece(&mut plan, &mut added, owner, piece, &values, variant, target, &stack)?;
		}
		self.add_patches(&mut plan, &mut added)?;
		for instance in added.instances {
			plan.record(instance);
		}
		self.finish(plan, &packs, &lock, request.granted, request.force, OnConflict::Refuse)
	}

	/// Renders a new `piece` into `plan`; its patches and steps wait in `added` until every piece is rendered.
	#[allow(clippy::too_many_arguments)]
	pub(super) fn add_piece(
		&self,
		plan: &mut Plan<Draft>,
		added: &mut Added,
		pack: &Pack,
		piece: &Piece,
		values: &Values,
		variant: Option<&str>,
		target: Option<&RelPath>,
		stack: &Stack,
	) -> Result<(), EngineError> {
		let mut request = RenderRequest {
			piece,
			values,
			stack,
			variant,
			target: target.or_else(|| self.config.paths.get(piece.manifest().name.as_str())),
			locale: self.locale.as_ref(),
		};
		let found = if request.target.is_none() {
			self.found_target(&request)?
		} else {
			None
		};
		if found.is_some() {
			request.target = found.as_ref();
		}
		let stack = &self.piece_stack(stack, render_target(&request)?.as_ref());
		let rendered = render(&RenderRequest { stack, ..request })?;
		let Rendered {
			variant,
			target,
			mut files,
			patches,
			dependencies,
			steps,
			at_default_target,
		} = rendered;
		self.adapt_files(stack, &mut files, Some(plan));
		self.format_files(stack, &mut files, Some(plan));
		for dependency in dependencies {
			plan.imported_by(&dependency, &pack.manifest().name);
			plan.depend(dependency);
		}
		let mut instance = instance(pack, piece, variant, target, stack.clone(), values.clone());
		instance.files = if added.adopt {
			self.adopt_files(plan, files)?
		} else {
			add_files(plan, files)?
		};
		for file in &instance.files {
			plan.written_by(&file.path, &instance.pack);
		}
		let aimed = self.aim(&patches, &[])?;
		if !aimed.missing.is_empty() {
			return Err(EngineError::PatchTarget(aimed.missing));
		}
		let index = added.instances.len();
		added
			.patches
			.extend(aimed.patches.into_iter().map(|patch| (index, patch)));
		if !added.adopt {
			added.steps.extend(steps.into_iter().map(|step| PendingStep {
				instance: index,
				step,
				at_default_target,
			}));
		}
		added.instances.push(instance);
		Ok(())
	}

	/// The first of the piece's own folders for `request` that the project has, when it lists alternatives, or
	/// before it the first whose Gradle module applies a plugin of the variant's framework; `None` leaves the choice
	/// to the render, which takes the first.
	fn found_target(&self, request: &RenderRequest<'_>) -> Result<Option<RelPath>, EngineError> {
		let (variant, alternatives) = own_targets(request)?;
		if alternatives.len() < 2 {
			return Ok(None);
		}
		let mut folders = Vec::new();
		for folder in alternatives.into_iter().flatten() {
			if self.workspace.is_dir(&folder)? {
				folders.push(folder);
			}
		}
		if let Some(framework) = variant.and_then(|variant| variant.when.get(&Fact::Framework)) {
			for folder in &folders {
				if module_builds(&self.workspace, folder, framework)? {
					return Ok(Some(folder.clone()));
				}
			}
		}
		Ok(folders.into_iter().next())
	}

	/// The variant [`Engine::plan`] uses for `piece`: `requested`, else the first whose facts the project has;
	/// `None` for a piece without variants. Only the inputs that apply to it, as
	/// [`PieceManifest::inputs_for`](crate::model::PieceManifest::inputs_for) lists them, take values.
	pub fn variant<'p>(&self, piece: &'p Piece, requested: Option<&str>) -> Result<Option<&'p Variant>, EngineError> {
		Ok(render_variant(piece, &self.project()?.stack, requested)?)
	}

	/// The values of `piece`'s inputs for `variant`: `given`, else the project config's defaults for the piece
	/// `name`, else the piece's own; config defaults of other variants' inputs are left out.
	pub(super) fn values(
		&self,
		name: &str,
		piece: &Piece,
		given: Option<&Values>,
		stack: &Stack,
		variant: Option<&Name>,
	) -> Result<Values, EngineError> {
		let inputs = &piece.manifest().inputs;
		let mut values: Values = self
			.config
			.defaults
			.get(name)
			.into_iter()
			.flatten()
			.filter(|(input, _)| inputs.get(*input).is_none_or(|input| input.applies_to(variant)))
			.map(|(name, value)| (name.clone(), value.clone()))
			.collect();
		values.extend(
			given
				.into_iter()
				.flatten()
				.map(|(name, value)| (name.clone(), value.clone())),
		);
		Ok(resolve_inputs(inputs, &values, stack, variant)?)
	}

	/// Applies every patch, grouped by file, then the patches of each wiring step all or none when `added.wire`,
	/// recording the regions on their instances; the other steps become next steps.
	pub(super) fn add_patches(&self, plan: &mut Plan<Draft>, added: &mut Added) -> Result<(), EngineError> {
		let patches = std::mem::take(&mut added.patches);
		let mut by_file: BTreeMap<&RelPath, Vec<(usize, &Patch)>> = BTreeMap::new();
		for (index, patch) in &patches {
			by_file.entry(patch.file()).or_default().push((*index, patch));
		}
		let mut texts = Texts::new();
		for (file, file_patches) in by_file {
			let before = self
				.workspace
				.read(file)?
				.ok_or_else(|| EngineError::PatchTarget(vec![file.clone()]))?;
			let mut edited = self.edited(file, before)?;
			for (index, patch) in file_patches {
				let mut patch = patch.clone();
				plan.written_by(file, &added.instances[index].pack);
				self.adapt_patch(&added.instances[index].stack, &mut patch, plan);
				let record = self.patch(plan, &mut edited, &patch)?;
				added.instances[index].patches.push(record);
			}
			texts.insert(file.clone(), edited);
		}
		for pending in std::mem::take(&mut added.steps) {
			let PendingStep {
				instance: index,
				step,
				at_default_target,
			} = pending;
			let Some(first) = step.patches.first().filter(|_| added.wire) else {
				plan.next_step(step.text);
				continue;
			};
			if !at_default_target {
				plan.note(
					first.preferred_file().clone(),
					"the piece is not in its default folder, so cuilo did not wire it here; wire it by hand",
				);
				plan.next_step(step.text);
				continue;
			}
			let mut aimed = self.aim(&step.patches, &[])?;
			for patch in &mut aimed.patches {
				plan.written_by(patch.file(), &added.instances[index].pack);
				self.adapt_patch(&added.instances[index].stack, patch, plan);
			}
			match self.wire(&mut texts, &aimed)? {
				Wiring::Applied(regions) => {
					let instance = &mut added.instances[index];
					for (record, region) in regions {
						instance.patches.push(record);
						plan.keep(region.into_bytes());
					}
					instance.wired = true;
					let mut files: Vec<RelPath> = aimed.patches.iter().map(|patch| patch.file().clone()).collect();
					files.sort();
					files.dedup();
					plan.wired(&instance.id, files, step.text);
				}
				Wiring::Skipped { file, reason } => {
					plan.note(file, format!("{reason}; wire it by hand"));
					plan.next_step(step.text);
				}
			}
		}
		for (file, edited) in texts {
			plan.patched(&file);
			plan.modify(file, edited.before, edited.text.into_bytes());
		}
		Ok(())
	}

	/// Applies a wiring step's patches to `texts` only if the project has a file for each and every one applies.
	pub(super) fn wire(&self, texts: &mut Texts, step: &Aimed) -> Result<Wiring, EngineError> {
		if let Some(file) = step.missing.first() {
			return Ok(Wiring::skipped(file, &absent(&step.missing)));
		}
		let mut trial = Texts::new();
		let mut regions = Vec::with_capacity(step.patches.len());
		for patch in &step.patches {
			let file = patch.file();
			let edited = match trial.entry(file.clone()) {
				Entry::Occupied(entry) => entry.into_mut(),
				Entry::Vacant(entry) => match texts.get(file) {
					Some(edited) => entry.insert(edited.clone()),
					None => match self.workspace.read(file)? {
						Some(before) => entry.insert(self.edited(file, before)?),
						None => return Ok(Wiring::skipped(file, "the file does not exist")),
					},
				},
			};
			match self.region(edited, patch) {
				Ok(region) => regions.push(region),
				Err(error) => return Ok(Wiring::skipped(file, &unwired(&error))),
			}
		}
		texts.extend(trial);
		Ok(Wiring::Applied(regions))
	}

	/// Picks the file each of `patches` edits with [`Self::target`], once for each list of alternatives, so
	/// patches that list the same ones edit the same file.
	pub(super) fn aim(&self, patches: &[RenderedPatch], records: &[PatchRecord]) -> Result<Aimed, EngineError> {
		let mut picked: Vec<(&[RelPath], Option<&RelPath>)> = Vec::new();
		let mut aimed = Aimed::default();
		for patch in patches {
			let files = patch.files();
			let target = if let Some((_, target)) = picked.iter().find(|(listed, _)| *listed == files) {
				*target
			} else {
				let target = self.target(files, records)?;
				picked.push((files, target));
				target
			};
			if target.is_none() && aimed.missing.is_empty() {
				aimed.missing = files.to_vec();
			}
			aimed
				.patches
				.push(patch.at(target.unwrap_or_else(|| patch.preferred_file())));
		}
		Ok(aimed)
	}

	/// The alternative of `files` to edit: the first one an instance's patch `records` name, so an update keeps
	/// editing the file it was patched in, or else the first one the project has.
	fn target<'a>(&self, files: &'a [RelPath], records: &[PatchRecord]) -> Result<Option<&'a RelPath>, EngineError> {
		if let Some(file) = files
			.iter()
			.find(|file| records.iter().any(|record| record.file == **file))
		{
			return Ok(Some(file));
		}
		for file in files {
			if self.workspace.occupied(file)? {
				return Ok(Some(file));
			}
		}
		Ok(None)
	}

	/// Records the rendered files the project already has, keeping their content; creates the rest.
	fn adopt_files(&self, plan: &mut Plan<Draft>, files: Vec<RenderedFile>) -> Result<Vec<FileRecord>, EngineError> {
		let mut records = Vec::with_capacity(files.len());
		let mut missing = Vec::new();
		for file in files {
			match self.workspace.read(&file.path)? {
				Some(current) => {
					if current != file.contents {
						plan.note(
							file.path.clone(),
							"adopted with your differences; updates will merge into them",
						);
					}
					records.push(FileRecord {
						path: file.path,
						base: Digest::of(&file.contents),
					});
					plan.keep(file.contents);
				}
				None => missing.push(file),
			}
		}
		records.extend(add_files(plan, missing)?);
		Ok(records)
	}

	/// Applies `patch` to `edited` and returns the record of its region.
	pub(super) fn patch(
		&self,
		plan: &mut Plan<Draft>,
		edited: &mut Edited,
		patch: &Patch,
	) -> Result<PatchRecord, EngineError> {
		let kept = self.patchers.kept(&edited.text, patch);
		if !kept.is_empty() {
			let names: Vec<String> = kept.iter().map(|name| format!("`{name}`")).collect();
			plan.note(
				patch.file().clone(),
				format!("already sets {}, so cuilo kept the values there", names.join(", ")),
			);
		}
		let (record, region) = self.region(edited, patch).map_err(|source| EngineError::Patch {
			file: patch.file().clone(),
			source,
		})?;
		plan.keep(region.into_bytes());
		Ok(record)
	}

	/// Applies `patch` to `edited` and returns the record of its region, with the region: the text it inserted and
	/// where, or the text the file already had, which the piece relies on without owning it.
	fn region(&self, edited: &mut Edited, patch: &Patch) -> Result<(PatchRecord, String), PatchError> {
		let (inserted, region) = match self.patchers.apply(&edited.text, patch)? {
			Patched::Changed { text: next, inserted } => {
				let known = regions::known(edited.regions.iter().map(String::as_str));
				let at = match regions::inserted_at(&edited.text, &next, &inserted) {
					Some(start) => regions::location(&next, start, start + inserted.len(), &known),
					None => regions::location(&next, 0, 0, &known),
				};
				edited.text = next;
				edited.regions.push(inserted.clone());
				(Some(at), inserted)
			}
			Patched::AlreadyApplied { inserted } => (None, inserted),
		};
		let record = PatchRecord {
			file: patch.file().clone(),
			region: Digest::of(region.as_bytes()),
			inserted,
		};
		Ok((record, region))
	}

	/// `file`, which holds `before`, ready to patch, knowing the regions `cuilo.lock` records there.
	pub(super) fn edited(&self, file: &RelPath, before: Vec<u8>) -> Result<Edited, EngineError> {
		let lock = self.lockfile()?;
		let mut regions = Vec::new();
		for record in lock
			.instances
			.iter()
			.flat_map(|instance| &instance.patches)
			.filter(|record| record.file == *file && record.inserted.is_some())
		{
			regions.extend(self.cached_text(&record.region)?);
		}
		Ok(Edited::new(before, regions))
	}
}

/// Project files being patched, by path.
pub(super) type Texts = BTreeMap<RelPath, Edited>;

/// Patches with the file each edits picked among its alternatives.
#[derive(Debug, Default)]
pub(super) struct Aimed {
	/// Each patch, editing the file picked for it, or its preferred file when the project has none of them.
	pub patches: Vec<Patch>,
	/// The alternatives of the first patch the project has none of; empty when it has a file for each.
	pub missing: Vec<RelPath>,
}

/// A file's content before the plan and its patched text so far.
#[derive(Clone, Debug)]
pub(super) struct Edited {
	/// Content on disk.
	pub before: Vec<u8>,
	/// Text with the patches applied so far.
	pub text: String,
	/// The regions patches inserted into the file, as `cuilo.lock` records them and this plan adds them, which a
	/// region's location skips.
	pub regions: Vec<String>,
}

impl Edited {
	/// A file not patched yet, with `regions` already in it.
	pub fn new(before: Vec<u8>, regions: Vec<String>) -> Self {
		let text = String::from_utf8_lossy(&before).into_owned();
		Self { before, text, regions }
	}
}

/// What became of a wiring step's patches.
#[derive(Debug)]
pub(super) enum Wiring {
	/// All applied: each region's record and text.
	Applied(Vec<(PatchRecord, String)>),
	/// None applied, because of `file`.
	Skipped {
		/// The file a patch could not edit.
		file: RelPath,
		/// Why, in plain words.
		reason: String,
	},
}

impl Wiring {
	fn skipped(file: &RelPath, reason: &str) -> Self {
		Self::Skipped {
			file: file.clone(),
			reason: reason.to_owned(),
		}
	}
}

/// Why a patch has none of its `files` to edit, in plain words.
fn absent(files: &[RelPath]) -> String {
	match files {
		[_] => "the file does not exist".to_owned(),
		several => format!("none of {} exists", or_list(several)),
	}
}

/// Why a wiring patch could not be applied, in plain words.
fn unwired(error: &PatchError) -> String {
	match error {
		PatchError::MissingAnchor(anchors) => format!("no line contains {anchors}"),
		PatchError::AmbiguousAnchor { anchor, count } => {
			format!("{count} lines contain `{anchor}`, so the place to wire is unclear")
		}
		other => other.to_string(),
	}
}

/// New instances and their patches and steps, applied once every piece is rendered.
#[derive(Debug, Default)]
pub(super) struct Added {
	/// Take over existing files instead of creating them; steps are left out.
	pub adopt: bool,
	/// Apply the patches of wiring steps.
	pub wire: bool,
	/// New instances.
	pub instances: Vec<Instance>,
	/// Each patch with the index of its instance.
	pub patches: Vec<(usize, Patch)>,
	/// Each selected step, in the order the pieces were rendered.
	pub steps: Vec<PendingStep>,
}

/// A selected step waiting until every piece is rendered.
#[derive(Debug)]
pub(super) struct PendingStep {
	/// Index of its instance.
	pub instance: usize,
	/// The step.
	pub step: RenderedStep,
	/// Whether its piece is in its default folder, which its wiring patches assume.
	pub at_default_target: bool,
}

/// Refuses a pack whose files differ from those the lockfile pinned for the same version, that is not signed by the
/// key that signed the pinned version, or that lacks an attestation from the repository that attested it.
pub(super) fn check_pinned(pack: &Pack, lock: &Lockfile) -> Result<(), EngineError> {
	let manifest = pack.manifest();
	match lock.pack(&manifest.name) {
		Some(record) if record.version == manifest.version && record.digest != pack.digest() => {
			Err(EngineError::PackChanged {
				name: manifest.name.clone(),
				version: manifest.version.clone(),
			})
		}
		Some(PackRecord {
			signer: Some(expected), ..
		}) if pack.signer() != Some(expected.as_str()) => Err(EngineError::SignerChanged {
			name: manifest.name.clone(),
			expected: expected.clone(),
			actual: pack.signer().map(str::to_owned),
		}),
		Some(PackRecord {
			attested: Some(expected),
			..
		}) if !pack
			.attested()
			.is_some_and(|actual| actual.eq_ignore_ascii_case(expected)) =>
		{
			Err(EngineError::AttestationChanged {
				name: manifest.name.clone(),
				expected: expected.clone(),
				actual: pack.attested().map(str::to_owned),
			})
		}
		_ => Ok(()),
	}
}

impl Engine {
	/// Records the packs of `packs`, notes the ones `cuilo.lock` drops because nothing needs them any more, checks
	/// every pack against the team policy, and validates `plan` against the permissions each pack declares, the user
	/// granted the plan's own, and the policy.
	pub(super) fn finish(
		&self,
		plan: Plan<Draft>,
		packs: &PackSet<'_>,
		lock: &Lockfile,
		granted: Option<&Permissions>,
		force: bool,
		on_conflict: OnConflict,
	) -> Result<Plan<Validated>, EngineError> {
		let mut plan = plan;
		let namespaces = Namespaces::of(&self.config);
		for pack in packs.reached() {
			let violations = plan.policy().check_pack(pack, &namespaces);
			plan.violate(violations);
		}
		finish(plan, &self.workspace, packs, lock, granted, force, on_conflict)
	}
}

/// Records the packs of `packs`, notes the ones `cuilo.lock` drops because nothing needs them any more, and
/// validates `plan` against the permissions each pack declares and the user granted the plan's own.
fn finish(
	mut plan: Plan<Draft>,
	workspace: &crate::workspace::Workspace,
	packs: &PackSet<'_>,
	lock: &Lockfile,
	granted: Option<&Permissions>,
	force: bool,
	on_conflict: OnConflict,
) -> Result<Plan<Validated>, EngineError> {
	let manifest = packs.root().manifest();
	super::packages::keep_missing(&mut plan, workspace)?;
	let records = packs.records();
	for record in records.iter().skip(1) {
		if lock
			.pack(&record.name)
			.is_some_and(|locked| locked.version == record.version)
		{
			continue;
		}
		let by: Vec<String> = records
			.iter()
			.flat_map(|by| {
				by.requires
					.iter()
					.filter(|required| required.name == record.name)
					.map(move |required| format!("`{} {}` ({})", by.name, by.version, required.range))
			})
			.collect();
		plan.note(
			Lockfile::path(),
			format!(
				"pins `{}` {} from `{}`, which {} requires",
				record.name,
				record.version,
				record.source.as_deref().unwrap_or_default(),
				by.join(" and ")
			),
		);
	}
	for record in records {
		plan.record_pack(record);
	}
	plan.draws_on(&manifest.name, packs.permissions());
	for name in plan.dropped_packs(lock) {
		plan.note(
			Lockfile::path(),
			format!("no pack requires `{name}` any more and the project has no pieces from it, so cuilo.lock drops it"),
		);
	}
	let declared = &manifest.permissions;
	let rules = Rules {
		declared,
		granted: granted.unwrap_or(declared),
		force,
		on_conflict,
	};
	Ok(plan.validate(workspace, &rules)?)
}

/// The inputs given to the main piece that a required `piece` also declares for its `variant`, such as `tests`
/// or a module path; inputs that name the main piece's own thing, like `name`, are not passed on.
fn shared_inputs(piece: &Piece, given: &Values, variant: Option<&Name>) -> Values {
	given
		.iter()
		.filter(|(name, _)| match piece.manifest().inputs.get(*name) {
			Some(Input::String { example: Some(_), .. }) | None => false,
			Some(input) => input.applies_to(variant),
		})
		.map(|(name, value)| (name.clone(), value.clone()))
		.collect()
}

/// A piece and the pack it comes from.
pub(super) type Sourced<'a> = (&'a Pack, &'a Piece);

/// Adds the pieces `piece` of `pack` requires, from `pack` or the packs of `packs`, deepest first, skipping those
/// the project or the list already has.
pub(super) fn collect_required<'a>(
	packs: &PackSet<'a>,
	pack: &'a Pack,
	piece: &'a Piece,
	lock: &Lockfile,
	pieces: &mut Vec<Sourced<'a>>,
) -> Result<(), EngineError> {
	for required in &piece.manifest().requires {
		let owner = match required.pack() {
			None => pack,
			Some(reference) => packs.get(reference).ok_or_else(|| {
				EngineError::Unresolved(Box::new(super::Required {
					by: format!("{} {}", pack.manifest().name, pack.manifest().version),
					pack: reference.clone(),
					range: pack.manifest().requires.get(reference).cloned().unwrap_or_default(),
				}))
			})?,
		};
		let name = required.piece();
		let found = owner
			.piece(name.as_str())
			.ok_or_else(|| EngineError::MissingRequiredPiece {
				piece: format!("{}/{}", pack.manifest().name, piece.manifest().name),
				required: required.to_string(),
				pack: format!("{} {}", owner.manifest().name, owner.manifest().version),
				missing: name.clone(),
			})?;
		let listed = |pieces: &[Sourced<'a>]| {
			pieces
				.iter()
				.any(|(listed, piece)| listed.manifest().name == owner.manifest().name && piece.manifest().name == *name)
		};
		if !listed(pieces) && !lock.has_piece(&owner.manifest().name, name) {
			collect_required(packs, owner, found, lock, pieces)?;
			if !listed(pieces) {
				pieces.push((owner, found));
			}
		}
	}
	Ok(())
}

/// What a plan adds, e.g. `add app/card (with theme, acme-base/button)`: required pieces of other packs name
/// their pack.
fn summary(verb: &str, pack: &Name, pieces: &[Sourced<'_>]) -> String {
	let names: Vec<String> = pieces
		.iter()
		.map(|(owner, piece)| {
			let piece = &piece.manifest().name;
			if owner.manifest().name == *pack {
				piece.to_string()
			} else {
				format!("{}/{piece}", owner.manifest().name)
			}
		})
		.collect();
	match names.split_last() {
		Some((main, [])) => format!("{verb} {pack}/{main}"),
		Some((main, required)) => format!("{verb} {pack}/{main} (with {})", required.join(", ")),
		None => format!("{verb} {pack}"),
	}
}

fn add_files(plan: &mut Plan<Draft>, files: Vec<RenderedFile>) -> Result<Vec<FileRecord>, EngineError> {
	let mut records = Vec::with_capacity(files.len());
	for file in files {
		if plan.writes(&file.path) {
			return Err(EngineError::Overlap(file.path));
		}
		records.push(FileRecord {
			path: file.path.clone(),
			base: Digest::of(&file.contents),
		});
		plan.create(file.path, file.contents);
	}
	Ok(records)
}

fn instance(
	pack: &Pack,
	piece: &Piece,
	variant: Option<Name>,
	target: Option<RelPath>,
	stack: Stack,
	values: Values,
) -> Instance {
	let manifest = pack.manifest();
	Instance {
		id: instance_id(&manifest.name, &piece.manifest().name, &values),
		pack: manifest.name.clone(),
		pack_version: manifest.version.clone(),
		piece: piece.manifest().name.clone(),
		variant,
		target,
		wired: false,
		stack,
		inputs: values,
		files: Vec::new(),
		patches: Vec::new(),
	}
}
