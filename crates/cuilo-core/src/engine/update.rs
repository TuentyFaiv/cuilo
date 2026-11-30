//! Updating generated pieces to another version of their pack, merging each file with the user's edits.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use semver::Version;

use super::planner::{Added, Aimed, Edited, Sourced, Texts, Wiring, collect_required};
use super::regions::{known, relies_on, without};
use super::required::PackSet;
use super::{Engine, EngineError, PackProvider};
use crate::migrate::MigrateError;
use crate::model::{Digest, Locale, Migration, Name, Permissions, RelPath, Stack, Values};
use crate::pack::{Pack, Piece, RenderRequest, Rendered, render, resolve_inputs, variant as render_variant};
use crate::patch::Patch;
use crate::plan::{Draft, Labels, OnConflict, Plan, ProblemKind, Validated, is_forbidden, merge};
use crate::template;
use crate::workspace::{FileRecord, Instance, Location, Lockfile, PackRecord, PatchRecord};

/// The most project files one update's migrations look at.
const MAX_MIGRATED_FILES: usize = 20_000;

/// A request to move every piece generated from a pack to another version of it.
#[derive(Clone, Copy, Debug)]
pub struct UpdateRequest<'a> {
	/// The version to update to.
	pub pack: &'a Pack,
	/// The packs that version requires, resolved for this project as for
	/// [`PieceRequest::required`](super::PieceRequest::required); a required pack the project has pieces from that
	/// moves to another version is updated in the same plan.
	pub required: &'a [Pack],
	/// Permissions the user granted; defaults to what this version declares.
	pub granted: Option<&'a Permissions>,
	/// What to do where the user's edits and this version change the same lines.
	pub on_conflict: OnConflict,
	/// Allow replacing existing files this version adds.
	pub force: bool,
	/// Run the migrations this update crosses.
	pub migrate: bool,
}

/// Old records and new patches of one file, each with its instance index.
type FilePatches<'a> = (Vec<(usize, &'a PatchRecord)>, Vec<(usize, &'a Patch)>);

/// The old regions left in place, each with its instance index, and the round each instance's other regions went in.
type InPlace = (Vec<(usize, PatchRecord)>, BTreeMap<usize, usize>);

/// One instance's patches before and after the update, each editing the alternative the instance already
/// patched, if any.
struct PatchUpdate {
	index: usize,
	/// The id of the instance.
	id: String,
	/// The pack of the instance.
	pack: Name,
	old: Vec<PatchRecord>,
	new: Vec<Patch>,
	/// The patches of each wiring step of the new version, for an instance whose wiring was applied.
	steps: Vec<Aimed>,
	/// The new version renders the instance outside its default folder, where wiring patches do not fit.
	moved: bool,
}

impl Engine {
	/// Plans updating every piece from `request.pack`'s pack to that version, merging the user's edits, with the
	/// pieces of required packs that move to another version; refused when a version leaves a range that a pack
	/// staying in the project requires. `packs` provides old versions whose originals are not cached.
	pub fn plan_update<P: PackProvider + ?Sized>(
		&self,
		request: &UpdateRequest<'_>,
		packs: &P,
	) -> Result<Plan<Validated>, EngineError> {
		let pack = request.pack;
		let manifest = pack.manifest();
		let lock = self.lockfile()?;
		let set = PackSet::new(pack, request.required, &lock)?;
		let record = lock
			.pack(&manifest.name)
			.ok_or_else(|| EngineError::NotInstalled(manifest.name.clone()))?;
		let mut updating: Vec<(&Pack, &PackRecord)> = vec![(pack, record)];
		updating.extend(set.moved_in_use(&lock));
		let mut plan = Plan::new(update_summary(&updating));
		plan.govern(self.policy()?);

		let stack = self.project()?.stack;
		let mut updated = Vec::new();
		let mut patch_updates = Vec::new();
		let mut pieces: Vec<Sourced<'_>> = Vec::new();
		for (pack, _) in &updating {
			let manifest = pack.manifest();
			let theirs_label = format!("{} {}", manifest.name, manifest.version);
			let labels = Labels {
				ours: "yours",
				theirs: &theirs_label,
			};
			for old in lock.instances.iter().filter(|instance| instance.pack == manifest.name) {
				let Some(piece) = pack.piece(old.piece.as_str()) else {
					plan.note(
						Lockfile::path(),
						format!(
							"{} {} no longer has the piece `{}`; its files stay as they are",
							manifest.name, manifest.version, old.piece
						),
					);
					continue;
				};
				let mut previous = packs
					.pack(&old.pack, &old.pack_version)
					.and_then(|previous| previous.piece(old.piece.as_str()))
					.map(|previous| render_instance(previous, old, &old.inputs, None))
					.transpose()?;
				if let Some(previous) = &mut previous {
					self.adapt_files(&old.stack, &mut previous.files, None);
					self.format_files(&stack, &mut previous.files, None);
				}
				let values = carried_inputs(piece, old)?;
				let mut next = render_instance(piece, old, &values, self.locale.as_ref())?;
				self.adapt_files(&old.stack, &mut next.files, Some(&mut plan));
				self.format_files(&stack, &mut next.files, Some(&mut plan));
				for dependency in &next.dependencies {
					if previous
						.as_ref()
						.is_none_or(|previous| !previous.dependencies.contains(dependency))
					{
						plan.imported_by(dependency, &old.pack);
						plan.depend(dependency.clone());
					}
				}
				let files = self.update_files(&mut plan, request, labels, old, previous.as_ref(), &next)?;
				patch_updates.push(self.patch_update(&mut plan, updated.len(), old, &next)?);
				updated.push(Instance {
					pack_version: manifest.version.clone(),
					variant: next.variant,
					target: next.target,
					inputs: values,
					files,
					patches: Vec::new(),
					..old.clone()
				});
				pieces.push((pack, piece));
			}
		}

		for (index, record) in self.update_patches(&mut plan, &patch_updates)? {
			updated[index].patches.push(record);
		}
		for instance in updated {
			plan.record(instance);
		}
		if request.migrate {
			for (pack, record) in &updating {
				self.migrate(&mut plan, pack, &record.version)?;
			}
		}
		self.add_required(&mut plan, &set, &pieces, &lock, &stack)?;
		self.finish(plan, &set, &lock, request.granted, request.force, request.on_conflict)
	}

	/// The patches of the instance `old`, at `index`, before and after the update to `next`, in its import style.
	fn patch_update(
		&self,
		plan: &mut Plan<Draft>,
		index: usize,
		old: &Instance,
		next: &Rendered,
	) -> Result<PatchUpdate, EngineError> {
		let mut steps: Vec<Aimed> = if old.wired {
			next
				.steps
				.iter()
				.filter(|step| !step.patches.is_empty())
				.map(|step| self.aim(&step.patches, &old.patches))
				.collect::<Result<_, _>>()?
		} else {
			Vec::new()
		};
		let mut new = self.aim(&next.patches, &old.patches)?.patches;
		for patch in steps
			.iter_mut()
			.flat_map(|step| step.patches.iter_mut())
			.chain(&mut new)
		{
			self.adapt_patch(&old.stack, patch, plan);
		}
		Ok(PatchUpdate {
			index,
			id: old.id.clone(),
			pack: old.pack.clone(),
			old: old.patches.clone(),
			new,
			steps,
			moved: !next.at_default_target,
		})
	}

	/// Plans each file of one instance and returns the records the lockfile keeps for it.
	fn update_files(
		&self,
		plan: &mut Plan<Draft>,
		request: &UpdateRequest<'_>,
		labels: Labels<'_>,
		old: &Instance,
		previous: Option<&Rendered>,
		next: &Rendered,
	) -> Result<Vec<FileRecord>, EngineError> {
		let store = self.store();
		let mut theirs: BTreeMap<&RelPath, &[u8]> = next
			.files
			.iter()
			.map(|file| (&file.path, file.contents.as_slice()))
			.collect();
		let mut records = Vec::new();
		for record in &old.files {
			let path = &record.path;
			plan.written_by(path, &old.pack);
			let current = self.workspace.read(path)?;
			let Some(theirs) = theirs.remove(path) else {
				match current {
					Some(current) if Digest::of(&current) == record.base => plan.delete(path.clone(), current),
					Some(_) => plan.note(
						path.clone(),
						"the new version no longer has this file; you edited it, so it stays and is no longer tracked",
					),
					None => {}
				}
				continue;
			};
			records.push(FileRecord {
				path: path.clone(),
				base: Digest::of(theirs),
			});
			plan.keep(theirs.to_vec());
			let Some(current) = current else {
				if Digest::of(theirs) != record.base {
					plan.note(path.clone(), "you deleted this file, so it stays deleted");
				}
				continue;
			};
			let current_digest = Digest::of(&current);
			if Digest::of(theirs) == record.base || current.as_slice() == theirs {
				continue;
			}
			if current_digest == record.base {
				plan.modify(path.clone(), current, theirs.to_vec());
				continue;
			}
			let base = match store.get(&record.base)? {
				Some(base) => Some(base),
				None => previous
					.and_then(|previous| previous.files.iter().find(|file| file.path == *path))
					.filter(|file| Digest::of(&file.contents) == record.base)
					.map(|file| file.contents.clone()),
			};
			merge_file(plan, request.on_conflict, labels, path, base, current, theirs);
		}
		for (path, contents) in theirs {
			if plan.writes(path) {
				return Err(EngineError::Overlap(path.clone()));
			}
			plan.written_by(path, &old.pack);
			records.push(FileRecord {
				path: path.clone(),
				base: Digest::of(contents),
			});
			plan.create(path.clone(), contents.to_vec());
		}
		Ok(records)
	}

	/// Replaces each instance's old patch regions with its new ones, file by file, then reapplies the wiring
	/// steps of wired instances all or none; a file where one does not apply is left as it is. An old region a piece
	/// outside the update relies on stays where it is: its piece keeps it when a new patch finds it again, else the
	/// piece relying on it takes it over.
	fn update_patches(
		&self,
		plan: &mut Plan<Draft>,
		updates: &[PatchUpdate],
	) -> Result<Vec<(usize, PatchRecord)>, EngineError> {
		let mut by_file: BTreeMap<&RelPath, FilePatches<'_>> = BTreeMap::new();
		for update in updates {
			for record in &update.old {
				plan.written_by(&record.file, &update.pack);
				by_file.entry(&record.file).or_default().0.push((update.index, record));
			}
			for patch in &update.new {
				plan.written_by(patch.file(), &update.pack);
				by_file.entry(patch.file()).or_default().1.push((update.index, patch));
			}
			for patch in update.steps.iter().flat_map(|step| &step.patches) {
				plan.written_by(patch.file(), &update.pack);
			}
		}
		let lock = self.lockfile()?;
		let ids: BTreeSet<&str> = updates.iter().map(|update| update.id.as_str()).collect();
		let mut records = Vec::new();
		let mut texts = Texts::new();
		let mut untouched: BTreeSet<&RelPath> = BTreeSet::new();
		let mut in_place: Vec<(usize, PatchRecord)> = Vec::new();
		for (file, (old, new)) in &by_file {
			let Some(before) = self.workspace.read(file)? else {
				plan.note((*file).clone(), "this file is gone, so its patches were not updated");
				untouched.insert(file);
				continue;
			};
			let mut edited = self.edited(file, before)?;
			let outside: Vec<&PatchRecord> = lock
				.instances
				.iter()
				.filter(|instance| !ids.contains(instance.id.as_str()))
				.flat_map(|instance| &instance.patches)
				.filter(|record| record.file == **file)
				.collect();
			let Some((kept, rounds)) = self.take_out_old(&mut edited, old, &outside)? else {
				plan.note(
					(*file).clone(),
					"you edited a region cuilo inserted here, or the lines around it, so this file's patches were not updated",
				);
				records.extend(old.iter().map(|(index, record)| (*index, (*record).clone())));
				untouched.insert(file);
				continue;
			};
			in_place.extend(kept);
			// Regions taken out later were applied earlier, so their patches go back first.
			let mut new: Vec<&(usize, &Patch)> = new.iter().collect();
			new.sort_by_key(|(index, _)| Reverse(rounds.get(index).copied().unwrap_or(0)));
			for (index, patch) in new {
				records.push((*index, self.patch(plan, &mut edited, patch)?));
			}
			texts.insert((*file).clone(), edited);
		}

		let mut unwired: BTreeMap<RelPath, String> = BTreeMap::new();
		for update in updates {
			for step in &update.steps {
				let kept = step.patches.iter().find(|patch| untouched.contains(patch.file()));
				let wiring = match (kept, step.patches.first()) {
					(Some(kept), _) => Wiring::Skipped {
						file: kept.file().clone(),
						reason: format!("its wiring also edits `{}`, which cuilo left as it is", kept.file()),
					},
					(None, Some(patch)) if update.moved => Wiring::Skipped {
						file: patch.file().clone(),
						reason: "the piece is no longer in its default folder".to_owned(),
					},
					_ => self.wire(&mut texts, step)?,
				};
				match wiring {
					Wiring::Applied(regions) => {
						for (record, region) in regions {
							plan.keep(region.into_bytes());
							records.push((update.index, record));
						}
					}
					Wiring::Skipped { reason, .. } => {
						for patch in step.patches.iter().filter(|patch| !untouched.contains(patch.file())) {
							unwired.entry(patch.file().clone()).or_insert_with(|| reason.clone());
						}
					}
				}
			}
		}
		for (file, reason) in unwired {
			records.retain(|(_, record)| record.file != file);
			if let Some((old, _)) = by_file.get(&file) {
				records.extend(old.iter().map(|(index, record)| (*index, (*record).clone())));
			}
			texts.remove(&file);
			plan.note(file, format!("{reason}, so this file's patches were not updated"));
		}
		in_place.retain(|(_, kept)| texts.contains_key(&kept.file));
		hand_over(plan, &mut records, in_place, &lock, &ids);
		for (file, edited) in texts {
			plan.patched(&file);
			plan.modify(file, edited.before, edited.text.into_bytes());
		}
		Ok(records)
	}

	/// Takes the regions the updated pieces inserted, `old`, out of `edited`, all or none, but leaves those that a
	/// piece outside the update, with the records `outside`, relies on; returns the records of those, and the round
	/// each instance's regions went in, by instance index. `None` when one is not found.
	fn take_out_old(
		&self,
		edited: &mut Edited,
		old: &[(usize, &PatchRecord)],
		outside: &[&PatchRecord],
	) -> Result<Option<InPlace>, EngineError> {
		let mut found = BTreeMap::new();
		for record in outside.iter().filter(|record| record.inserted.is_none()) {
			found.insert(record.region, self.cached_text(&record.region)?);
		}
		let mut regions = Vec::new();
		let mut kept = Vec::new();
		for (index, record) in old {
			let Some(at) = record.inserted else {
				continue;
			};
			let Some(region) = self.cached_text(&record.region)? else {
				return Ok(None);
			};
			if region.is_empty() {
				continue;
			}
			let relied = outside.iter().any(|other| {
				let found = found.get(&other.region).and_then(Option::as_deref);
				relies_on(other, &record.region, &region, found)
			});
			if relied {
				kept.push((*index, (*record).clone()));
			} else {
				regions.push((*index, region, at));
			}
		}
		let known = known(edited.regions.iter().map(String::as_str));
		let texts: Vec<(&str, Location)> = regions.iter().map(|(_, region, at)| (region.as_str(), *at)).collect();
		let Some((rest, rounds)) = without(&edited.text, &texts, &known) else {
			return Ok(None);
		};
		edited.text = rest;
		let mut by_instance: BTreeMap<usize, usize> = BTreeMap::new();
		for ((index, _, _), round) in regions.iter().zip(rounds) {
			let latest = by_instance.entry(*index).or_default();
			*latest = round.max(*latest);
		}
		Ok(Some((kept, by_instance)))
	}

	/// Runs every migration between `from` and the new version on the files it covers, except files the
	/// update itself changes.
	fn migrate(&self, plan: &mut Plan<Draft>, pack: &Pack, from: &Version) -> Result<(), EngineError> {
		let manifest = pack.manifest();
		let mut due: Vec<&Migration> = manifest
			.migrations
			.iter()
			.filter(|migration| *from < migration.to && migration.to <= manifest.version)
			.collect();
		if due.is_empty() {
			return Ok(());
		}
		let forbidden = plan.policy().check_migrations(&manifest.name, from, &manifest.version);
		if !forbidden.is_empty() {
			plan.violate(forbidden);
			return Ok(());
		}
		due.sort_by(|a, b| a.to.cmp(&b.to));
		let mut changed = vec![0_usize; due.len()];
		for path in self.workspace.walk(MAX_MIGRATED_FILES)? {
			let applicable: Vec<usize> = (0..due.len())
				.filter(|index| due[*index].files.iter().any(|glob| glob.matches(&path)))
				.collect();
			if applicable.is_empty() || is_forbidden(&path) {
				continue;
			}
			if plan.writes(&path) {
				plan.note(path, "the update changes this file, so its migrations did not run here");
				continue;
			}
			let Some(before) = self.workspace.read(&path)? else {
				continue;
			};
			if template::is_binary(&before) {
				continue;
			}
			let mut text = String::from_utf8_lossy(&before).into_owned();
			for index in applicable {
				let migration = due[index];
				let rewritten = match (&migration.rename, &migration.ast_grep) {
					(Some(rename), _) => Ok(crate::migrate::rename(&text, &rename.from, &rename.to)),
					(None, Some(rule)) => match pack.migration_rule(rule) {
						Some(rule) => self.ast_grep.rewrite(rule, &text),
						None => Ok(None),
					},
					(None, None) => Ok(None),
				};
				match rewritten {
					Ok(Some(next)) => {
						text = next;
						changed[index] += 1;
					}
					Ok(None) => {}
					Err(MigrateError::Missing) => {
						plan.reject(
							Lockfile::path(),
							ProblemKind::Unavailable,
							MigrateError::Missing.to_string(),
						);
						return Ok(());
					}
					Err(error) => {
						plan.reject(path.clone(), ProblemKind::Unavailable, error.to_string());
					}
				}
			}
			if text.as_bytes() != before.as_slice() {
				plan.written_by(&path, &manifest.name);
				plan.modify(path, before, text.into_bytes());
			}
		}
		for (migration, count) in due.iter().zip(changed) {
			plan.note(
				Lockfile::path(),
				format!(
					"migration to {}: {} ({count} file(s) changed)",
					migration.to, migration.description
				),
			);
		}
		Ok(())
	}

	/// Adds the pieces the new versions require, from their own packs or the packs they require, that the project
	/// does not have yet.
	fn add_required(
		&self,
		plan: &mut Plan<Draft>,
		set: &PackSet<'_>,
		pieces: &[Sourced<'_>],
		lock: &Lockfile,
		stack: &Stack,
	) -> Result<(), EngineError> {
		let mut required = Vec::new();
		for (pack, piece) in pieces {
			collect_required(set, pack, piece, lock, &mut required)?;
		}
		if required.is_empty() {
			return Ok(());
		}
		let mut added = Added::default();
		for (pack, piece) in required {
			let variant = render_variant(piece, stack, None)?.map(|variant| &variant.name);
			let values = self.values(piece.manifest().name.as_str(), piece, None, stack, variant)?;
			let variant = variant.map(Name::as_str);
			self.add_piece(plan, &mut added, pack, piece, &values, variant, None, stack)?;
		}
		self.add_patches(plan, &mut added)?;
		for instance in added.instances {
			plan.record(instance);
		}
		Ok(())
	}
}

/// Gives each region of `in_place`, which an updated piece inserted and a piece outside the update relies on, back to
/// its piece when one of its new `records` found it again, else to the first piece outside that relies on it without
/// having inserted it.
fn hand_over(
	plan: &mut Plan<Draft>,
	records: &mut [(usize, PatchRecord)],
	in_place: Vec<(usize, PatchRecord)>,
	lock: &Lockfile,
	ids: &BTreeSet<&str>,
) {
	let mut taken_over: BTreeMap<&str, Instance> = BTreeMap::new();
	for (index, kept) in in_place {
		let found_again = records.iter_mut().find(|(other, record)| {
			*other == index && record.file == kept.file && record.region == kept.region && record.inserted.is_none()
		});
		if let Some((_, record)) = found_again {
			record.inserted = kept.inserted;
			continue;
		}
		let relying = lock
			.instances
			.iter()
			.filter(|instance| !ids.contains(instance.id.as_str()))
			.flat_map(|instance| {
				instance
					.patches
					.iter()
					.enumerate()
					.map(move |(at, record)| (instance, at, record))
			})
			.find(|(_, _, record)| record.file == kept.file && record.inserted.is_none() && record.region == kept.region);
		if let Some((instance, at, _)) = relying {
			let instance = taken_over
				.entry(instance.id.as_str())
				.or_insert_with(|| instance.clone());
			instance.patches[at] = kept;
		}
	}
	for instance in taken_over.into_values() {
		plan.record(instance);
	}
}

/// `update app 1.0.0 → 2.0.0`, then `(with acme-base 1.3.0 → 2.0.0)` for required packs updated with it.
fn update_summary(updating: &[(&Pack, &PackRecord)]) -> String {
	let moves: Vec<String> = updating
		.iter()
		.map(|(pack, record)| format!("{} {} → {}", record.name, record.version, pack.manifest().version))
		.collect();
	match moves.split_first() {
		Some((first, [])) => format!("update {first}"),
		Some((first, rest)) => format!("update {first} (with {})", rest.join(", ")),
		None => "update".to_owned(),
	}
}

/// Plans a file both the user and the new version changed.
#[allow(clippy::too_many_arguments)]
fn merge_file(
	plan: &mut Plan<Draft>,
	on_conflict: OnConflict,
	labels: Labels<'_>,
	path: &RelPath,
	base: Option<Vec<u8>>,
	current: Vec<u8>,
	theirs: &[u8],
) {
	let binary = template::is_binary(&current) || template::is_binary(theirs);
	match (base, binary, on_conflict) {
		(Some(base), false, _) if !template::is_binary(&base) => {
			let merged = merge(
				&String::from_utf8_lossy(&base),
				&String::from_utf8_lossy(&current),
				&String::from_utf8_lossy(theirs),
				on_conflict,
				labels,
			);
			plan.merged(path.clone(), current, merged.text.into_bytes(), merged.conflicts);
		}
		(_, _, OnConflict::Ours) => plan.note(
			path.clone(),
			"kept your version; the new version's changes were skipped",
		),
		(_, _, OnConflict::Theirs) => plan.merged(path.clone(), current, theirs.to_vec(), 1),
		(None, false, OnConflict::Markers) => {
			let merged = merge(
				"",
				&String::from_utf8_lossy(&current),
				&String::from_utf8_lossy(theirs),
				on_conflict,
				labels,
			);
			plan.merged(path.clone(), current, merged.text.into_bytes(), merged.conflicts.max(1));
		}
		(_, true, _) | (_, false, OnConflict::Refuse | OnConflict::Markers) => plan.reject(
			path.clone(),
			ProblemKind::Conflict,
			if binary {
				"you changed this binary file and so did the new version; choose ours or theirs"
			} else {
				"you edited this file and its original is not available to merge with; choose markers, ours or theirs"
			},
		),
	}
}

/// Renders `piece` with an instance's recorded stack, variant and target, and its steps in `locale`.
fn render_instance(
	piece: &Piece,
	instance: &Instance,
	values: &Values,
	locale: Option<&Locale>,
) -> Result<Rendered, EngineError> {
	Ok(render(&RenderRequest {
		piece,
		values,
		stack: &instance.stack,
		variant: instance.variant.as_ref().map(Name::as_str),
		target: instance.target.as_ref(),
		locale,
	})?)
}

/// The inputs `instance` recorded that `piece` still declares for its variant, with defaults for the ones it added.
fn carried_inputs(piece: &Piece, instance: &Instance) -> Result<Values, EngineError> {
	let declared = &piece.manifest().inputs;
	let variant = instance.variant.as_ref();
	let kept: Values = instance
		.inputs
		.iter()
		.filter(|(name, _)| declared.get(*name).is_some_and(|input| input.applies_to(variant)))
		.map(|(name, value)| (name.clone(), value.clone()))
		.collect();
	Ok(resolve_inputs(declared, &kept, &instance.stack, variant)?)
}
