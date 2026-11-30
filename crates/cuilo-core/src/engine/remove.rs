//! Removing generated pieces: deleting the files nobody edited, taking out the regions their patches inserted, and
//! dropping them and the packs nothing needs any more from `cuilo.lock`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::Serialize;

use super::regions::{find, known, relies_on, without};
use super::{Engine, EngineError, PackProvider};
use crate::model::{Digest, Ecosystem, Glob, Name, PackRef, Permissions, RelPath, Value, words};
use crate::pack::{Piece, RenderRequest, render};
use crate::patch::{Patch, Patched, Patchers};
use crate::plan::{Draft, KeptKind, OnConflict, Plan, Rules, Validated};
use crate::workspace::{Instance, Location, Lockfile, PatchRecord, declared_packages, normalized_python_name};

/// What to remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoveTarget<'a> {
	/// A piece, as for `cuilo add`, or one instance of it by its id.
	Piece {
		/// `pack/piece`, a piece name, or an instance id as `cuilo status --json` lists it, e.g. `atom-1a2b3c4d5e`.
		piece: &'a str,
		/// The value of the piece's `name` input, which picks one of its instances; any case form matches.
		name: Option<&'a str>,
	},
	/// Every piece generated from the pack of this name.
	Pack(&'a str),
}

/// A request to remove generated pieces.
#[derive(Clone, Copy, Debug)]
pub struct RemoveRequest<'a> {
	/// What to remove.
	pub target: RemoveTarget<'a>,
	/// Also remove the pieces that require it, and the pieces that require those; without it, such a removal is
	/// refused.
	pub with_dependents: bool,
}

/// A piece that stays and requires a piece the removal takes out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Dependent {
	/// The piece that requires it, as `` `pack/piece name` (id) ``.
	pub instance: String,
	/// The piece it requires, the same way.
	pub requires: String,
}

/// A piece another one requires, by the names of its pack and piece.
type PieceKey = (Name, Name);

/// What one piece recorded in one file: the regions it inserted and the text it found there.
struct Regions<'l> {
	/// The piece.
	instance: &'l Instance,
	/// Its records there.
	records: Vec<&'l PatchRecord>,
}

/// The regions removed and staying pieces recorded in one file, with their texts.
struct FileRegions<'g, 'l> {
	/// The file.
	path: &'g RelPath,
	/// What each removed piece recorded there.
	groups: &'g [Regions<'l>],
	/// What the pieces that stay recorded there, each with its piece and its index among the piece's records.
	staying: Vec<(&'l Instance, usize, &'l PatchRecord)>,
	/// The text of each region, by hash, where cuilo has or can rebuild it.
	texts: BTreeMap<Digest, String>,
}

/// The regions of a removed piece that go with it: each one's text and where it was inserted.
type Alone<'t> = Vec<(&'t str, Location)>;

/// The regions of a removed piece that another removed piece relies on: each one's hash, text and location.
type Shared<'t> = Vec<(Digest, &'t str, Location)>;

impl<'l> FileRegions<'_, 'l> {
	/// The texts of the regions patches inserted here, as [`location`](super::regions::location) skips them.
	fn known(&self) -> Vec<&str> {
		let inserted: BTreeSet<Digest> = self
			.groups
			.iter()
			.flat_map(|group| group.records.iter().copied())
			.chain(self.staying.iter().map(|(_, _, record)| *record))
			.filter(|record| record.inserted.is_some())
			.map(|record| record.region)
			.collect();
		known(
			inserted
				.iter()
				.filter_map(|digest| self.texts.get(digest))
				.map(String::as_str),
		)
	}

	/// Whether `record` relies on the region `digest` whose text is `region`.
	fn relies(&self, record: &PatchRecord, digest: &Digest, region: &str) -> bool {
		relies_on(
			record,
			digest,
			region,
			self.texts.get(&record.region).map(String::as_str),
		)
	}

	/// Each group's regions that may go: those it alone relies on, by group index, then those another group relies
	/// on. A region a staying piece relies on stays, which that piece takes over when nothing staying inserted it,
	/// and a group with a region cuilo has no text for stays whole; both are listed as kept.
	fn sort(&self, plan: &mut Plan<Draft>, reverted: &mut Reverted<'l>) -> (Vec<(usize, Alone<'_>)>, Vec<Shared<'_>>) {
		let mut pending = Vec::new();
		let mut shared = vec![Vec::new(); self.groups.len()];
		for (index, group) in self.groups.iter().enumerate() {
			let mut lost = false;
			let mut alone = Vec::new();
			for record in &group.records {
				let Some(at) = record.inserted else {
					continue;
				};
				let Some(region) = self.texts.get(&record.region).filter(|region| !region.is_empty()) else {
					lost |= record.region != Digest::of(b"");
					continue;
				};
				let relying: Vec<&(&'l Instance, usize, &'l PatchRecord)> = self
					.staying
					.iter()
					.filter(|(_, _, other)| self.relies(other, &record.region, region))
					.collect();
				if let Some((instance, at_index, _)) = relying.first() {
					plan.leave(
						self.path.clone(),
						KeptKind::Region,
						"a piece that stays relies on the same text here, so it stays",
					);
					if relying.iter().all(|(_, _, other)| other.inserted.is_none()) {
						let record = PatchRecord {
							file: self.path.clone(),
							region: record.region,
							inserted: Some(at),
						};
						reverted.taken_over.push((*instance, *at_index, record));
					}
					continue;
				}
				let relied_on = self.groups.iter().enumerate().any(|(other, group)| {
					other != index
						&& group
							.records
							.iter()
							.any(|other| self.relies(other, &record.region, region))
				});
				if relied_on {
					shared[index].push((record.region, region.as_str(), at));
				} else {
					alone.push((region.as_str(), at));
				}
			}
			if lost {
				plan.leave(
					self.path.clone(),
					KeptKind::Region,
					format!(
						"`.cuilo/objects` no longer has the text {} inserted here, and cuilo cannot rebuild it, so its regions here stay",
						label(group.instance)
					),
				);
				reverted.stay.push((group.instance.id.as_str(), false));
			} else {
				pending.push((index, alone));
			}
		}
		(pending, shared)
	}

	/// Takes out of `text` the regions of the groups in `done` that other groups rely on, once those are done too;
	/// the rest stays, listed as kept.
	fn take_out_shared(
		&self,
		plan: &mut Plan<Draft>,
		text: &mut String,
		done: &BTreeSet<usize>,
		shared: &[Shared<'_>],
		known: &[&str],
		reverted: &mut Reverted<'l>,
	) {
		for &index in done {
			let instance = self.groups[index].instance;
			for (digest, region, at) in &shared[index] {
				let waiting = self.groups.iter().enumerate().find(|(other, group)| {
					!done.contains(other) && group.records.iter().any(|record| self.relies(record, digest, region))
				});
				let reason = match (waiting, find(text, region, at, known)) {
					(None, Some(start)) => {
						text.replace_range(start..start + region.len(), "");
						continue;
					}
					(Some((_, other)), _) => format!(
						"{} relies on a region {} inserted here and its own regions here stay, so that region stays too",
						label(other.instance),
						label(instance)
					),
					(None, None) => format!(
						"you edited a region {} inserted here, or the lines around it, so it stays",
						label(instance)
					),
				};
				reverted.stay.push((instance.id.as_str(), waiting.is_none()));
				plan.leave(self.path.clone(), KeptKind::Region, reason);
			}
		}
	}
}

/// What taking the regions out of one file came to.
struct Reverted<'l> {
	/// The file without the regions taken out, or `None` when none was.
	text: Option<Vec<u8>>,
	/// Each removed piece whose own regions there stay, and whether because the user edited one.
	stay: Vec<(&'l str, bool)>,
	/// Pieces that stay, each with the index of a record of theirs there, that take over the region they rely on.
	taken_over: Vec<(&'l Instance, usize, PatchRecord)>,
}

impl Engine {
	/// Plans removing what `request` names. Files the pieces generated are deleted unless the user edited them, the
	/// regions their patches inserted are taken out where unchanged, and `cuilo.lock` drops the pieces and the packs
	/// nothing needs any more; what stays is listed as kept, and the packages the pieces import as next steps. Refused
	/// when a piece that stays requires one of them, unless `request.with_dependents`. `packs` provides the pieces'
	/// manifests, for what each requires and imports; nothing is written.
	pub fn plan_remove<P: PackProvider + ?Sized>(
		&self,
		request: &RemoveRequest<'_>,
		packs: &P,
	) -> Result<Plan<Validated>, EngineError> {
		let lock = self.lockfile()?;
		let requires: Vec<Option<Vec<PieceKey>>> = lock
			.instances
			.iter()
			.map(|instance| requirements(&lock, instance, packs))
			.collect();
		let targets = matching(&lock, request.target, ("remove", "remove"))?;
		let removing = with_dependents(&lock, &requires, targets, request.with_dependents)?;
		let ids: BTreeSet<&str> = removing.iter().map(|instance| instance.id.as_str()).collect();
		let staying: Vec<(&Instance, Option<&[PieceKey]>)> = lock
			.instances
			.iter()
			.zip(&requires)
			.filter(|(instance, _)| !ids.contains(instance.id.as_str()))
			.map(|(instance, required)| (instance, required.as_deref()))
			.collect();

		let mut plan = Plan::new(summary(&removing));
		plan.govern(self.policy()?);
		self.take_out(&mut plan, &removing, &staying, packs)?;
		for (instance, required) in &staying {
			if required.is_none() {
				plan.note(
					Lockfile::path(),
					format!(
						"cuilo could not check whether {} requires what this removes: no loaded version of pack `{}` has the piece",
						label(instance),
						instance.pack
					),
				);
			}
		}
		let removed_requires: BTreeSet<&PieceKey> = lock
			.instances
			.iter()
			.zip(&requires)
			.filter(|(instance, _)| ids.contains(instance.id.as_str()))
			.flat_map(|(_, required)| required.iter().flatten())
			.collect();
		for step in unrequired(&removed_requires, &staying) {
			plan.next_step(step);
		}
		for step in self.packages(&removing, &staying, packs)? {
			plan.next_step(step);
		}
		for instance in &removing {
			plan.forget(&instance.id);
		}
		for name in plan.dropped_packs(&lock) {
			plan.note(
				Lockfile::path(),
				format!("no pack requires `{name}` any more and the project has no pieces from it, so cuilo.lock drops it"),
			);
		}

		let everywhere = Permissions {
			write: Glob::new("**").into_iter().collect(),
			..Permissions::default()
		};
		if let Some(first) = removing.first() {
			let writers = removing
				.iter()
				.map(|instance| (instance.pack.clone(), everywhere.clone()))
				.collect();
			plan.draws_on(&first.pack, writers);
		}
		let rules = Rules {
			declared: &everywhere,
			granted: &everywhere,
			force: false,
			on_conflict: OnConflict::Refuse,
		};
		Ok(plan.validate(&self.workspace, &rules)?)
	}

	/// Deletes the files of `removing` the user left as generated and takes out the regions their patches inserted,
	/// each piece's regions in a file all or none; the rest stays, listed as kept, and so do the files of a piece
	/// whose own regions stay somewhere. Nothing a piece in `staying` also generated or relies on is touched, and a
	/// piece that stays takes over the regions it relies on that nothing staying inserted.
	fn take_out<'l, P: PackProvider + ?Sized>(
		&self,
		plan: &mut Plan<Draft>,
		removing: &[&'l Instance],
		staying: &[(&'l Instance, Option<&[PieceKey]>)],
		packs: &P,
	) -> Result<(), EngineError> {
		let mut bases: BTreeMap<&RelPath, Vec<(&Instance, Digest)>> = BTreeMap::new();
		let mut regions: BTreeMap<&RelPath, Vec<Regions<'l>>> = BTreeMap::new();
		for instance in removing {
			for file in &instance.files {
				plan.written_by(&file.path, &instance.pack);
				bases.entry(&file.path).or_default().push((instance, file.base));
			}
			for patch in &instance.patches {
				plan.written_by(&patch.file, &instance.pack);
				let groups = regions.entry(&patch.file).or_default();
				match groups.iter_mut().find(|group| group.instance.id == instance.id) {
					Some(group) => group.records.push(patch),
					None => groups.push(Regions {
						instance,
						records: vec![patch],
					}),
				}
			}
		}
		let mut reverted: BTreeMap<&RelPath, (Vec<u8>, Option<Vec<u8>>)> = BTreeMap::new();
		let mut stay: BTreeMap<&str, (&RelPath, bool)> = BTreeMap::new();
		let mut taken_over: BTreeMap<&str, Instance> = BTreeMap::new();
		for (path, groups) in &regions {
			let Some(current) = self.workspace.read(path)? else {
				continue;
			};
			let outcome = self.revert(plan, path, &current, groups, staying, packs)?;
			for (id, edited) in outcome.stay {
				let entry = stay.entry(id).or_insert((path, edited));
				if edited && !entry.1 {
					*entry = (path, true);
				}
			}
			for (instance, index, record) in outcome.taken_over {
				let instance = taken_over
					.entry(instance.id.as_str())
					.or_insert_with(|| instance.clone());
				instance.patches[index] = record;
			}
			reverted.insert(path, (current, outcome.text));
		}
		let paths: BTreeSet<&RelPath> = bases.keys().chain(regions.keys()).copied().collect();
		for path in paths {
			let (current, text) = match reverted.remove(path) {
				Some(read) => read,
				None => match self.workspace.read(path)? {
					Some(current) => (current, None),
					None => continue,
				},
			};
			if let Some(bases) = bases.get(path) {
				let after = text.as_deref().unwrap_or(&current);
				let staying_regions = staying
					.iter()
					.flat_map(|(instance, _)| &instance.patches)
					.any(|patch| patch.file == *path);
				let kept_by = bases.iter().find_map(|(instance, _)| stay.get(instance.id.as_str()));
				let reason = if staying
					.iter()
					.any(|(instance, _)| instance.files.iter().any(|file| file.path == *path))
				{
					Some("a piece that stays generated it too, so it stays".to_owned())
				} else if !bases.iter().any(|(_, base)| *base == Digest::of(after)) {
					Some(
						if staying_regions {
							"a piece that stays inserted text into it, so it stays and cuilo stops tracking it for this piece"
						} else {
							"you edited it, so it stays and cuilo stops tracking it"
						}
						.to_owned(),
					)
				} else {
					kept_by.map(|(file, edited)| {
						let lines = if *edited {
							"this piece's edited lines"
						} else {
							"lines this piece inserted"
						};
						format!("kept because `{file}` keeps {lines}; cuilo stops tracking it")
					})
				};
				match reason {
					None => {
						plan.delete(path.clone(), current);
						continue;
					}
					Some(reason) => plan.leave(path.clone(), KeptKind::File, reason),
				}
			}
			if let Some(text) = text {
				plan.patched(path);
				plan.modify(path.clone(), current, text);
			}
		}
		for instance in taken_over.into_values() {
			plan.record(instance);
		}
		Ok(())
	}

	/// `current` without the regions of each of `groups` whose regions are all where cuilo inserted them and as it
	/// did; the other groups are listed as kept. A region `staying` relies on stays, and so does one another of
	/// `groups` relies on until that group's regions go too.
	fn revert<'l, P: PackProvider + ?Sized>(
		&self,
		plan: &mut Plan<Draft>,
		path: &RelPath,
		current: &[u8],
		groups: &[Regions<'l>],
		staying: &[(&'l Instance, Option<&[PieceKey]>)],
		packs: &P,
	) -> Result<Reverted<'l>, EngineError> {
		let original = String::from_utf8_lossy(current).into_owned();
		let file = self.file_regions(path, &original, groups, staying, packs)?;
		let known = file.known();
		let mut reverted = Reverted {
			text: None,
			stay: Vec::new(),
			taken_over: Vec::new(),
		};
		let (mut pending, shared) = file.sort(plan, &mut reverted);
		let mut text = original.clone();
		let mut done: BTreeSet<usize> = BTreeSet::new();
		// A piece may have inserted into another one's region, which only matches once that is out.
		loop {
			let before = pending.len();
			pending.retain(|(index, regions)| {
				let Some((rest, _)) = without(&text, regions, &known) else {
					return true;
				};
				if !shared[*index]
					.iter()
					.all(|(_, region, at)| find(&rest, region, at, &known).is_some())
				{
					return true;
				}
				text = rest;
				done.insert(*index);
				false
			});
			if pending.is_empty() || pending.len() == before {
				break;
			}
		}
		for (index, _) in pending {
			let instance = groups[index].instance;
			plan.leave(
				path.clone(),
				KeptKind::Region,
				format!(
					"you edited a region {} inserted here, or the lines around it, so all its regions here stay",
					label(instance)
				),
			);
			reverted.stay.push((instance.id.as_str(), true));
		}
		file.take_out_shared(plan, &mut text, &done, &shared, &known, &mut reverted);
		reverted.text = (text != original).then(|| text.into_bytes());
		Ok(reverted)
	}

	/// The regions recorded in `path`, which holds `text`, with their texts from the object cache, or rebuilt from
	/// their piece where its patch allows.
	fn file_regions<'g, 'l, P: PackProvider + ?Sized>(
		&self,
		path: &'g RelPath,
		text: &str,
		groups: &'g [Regions<'l>],
		staying: &[(&'l Instance, Option<&[PieceKey]>)],
		packs: &P,
	) -> Result<FileRegions<'g, 'l>, EngineError> {
		let staying: Vec<(&'l Instance, usize, &'l PatchRecord)> = staying
			.iter()
			.flat_map(|(instance, _)| {
				instance
					.patches
					.iter()
					.enumerate()
					.filter(|(_, record)| record.file == *path)
					.map(move |(index, record)| (*instance, index, record))
			})
			.collect();
		let mut texts: BTreeMap<Digest, String> = BTreeMap::new();
		for record in groups
			.iter()
			.flat_map(|group| group.records.iter().copied())
			.chain(staying.iter().map(|(_, _, record)| *record))
		{
			if !texts.contains_key(&record.region)
				&& let Some(region) = self.cached_text(&record.region)?
			{
				texts.insert(record.region, region);
			}
		}
		for group in groups {
			for record in &group.records {
				if record.inserted.is_some()
					&& record.region != Digest::of(b"")
					&& !texts.contains_key(&record.region)
					&& let Some(region) = self.rebuilt_region(group.instance, path, text, &record.region, packs)
				{
					texts.insert(record.region, region);
				}
			}
		}
		Ok(FileRegions {
			path,
			groups,
			staying,
			texts,
		})
	}

	/// The region `digest` that `instance` inserted into `path`, found in `text` by applying the piece's anchor and
	/// import patches again with the built-in patchers, which return the region a file already holds.
	pub(super) fn rebuilt_region<P: PackProvider + ?Sized>(
		&self,
		instance: &Instance,
		path: &RelPath,
		text: &str,
		digest: &Digest,
		packs: &P,
	) -> Option<String> {
		let rendered = render(&RenderRequest {
			piece: piece_of(instance, packs)?,
			values: &instance.inputs,
			stack: &instance.stack,
			variant: instance.variant.as_ref().map(Name::as_str),
			target: instance.target.as_ref(),
			locale: None,
		})
		.ok()?;
		let wiring = rendered
			.steps
			.iter()
			.filter(|_| instance.wired)
			.flat_map(|step| &step.patches);
		let builtin = Patchers::builtin();
		let mut scratch = Plan::new("");
		rendered
			.patches
			.iter()
			.chain(wiring)
			.filter(|patch| patch.files().contains(path))
			.find_map(|rendered| {
				let mut again = rendered.at(path);
				if !matches!(again, Patch::Anchor { .. } | Patch::Import { .. }) {
					return None;
				}
				self.adapt_patch(&instance.stack, &mut again, &mut scratch);
				match builtin.apply(text, &again).ok()? {
					Patched::AlreadyApplied { inserted } if Digest::of(inserted.as_bytes()) == *digest => Some(inserted),
					_ => None,
				}
			})
	}

	/// Next steps for the packages the pieces of `removing` import, which the project declares and no piece in
	/// `staying` lists; cuilo does not uninstall them.
	fn packages<P: PackProvider + ?Sized>(
		&self,
		removing: &[&Instance],
		staying: &[(&Instance, Option<&[PieceKey]>)],
		packs: &P,
	) -> Result<Vec<String>, EngineError> {
		let listed: BTreeSet<(Ecosystem, String)> = staying
			.iter()
			.filter_map(|(instance, _)| piece_of(instance, packs).map(|piece| (instance, piece)))
			.flat_map(|(instance, piece)| {
				piece
					.manifest()
					.dependencies
					.iter()
					.filter(|dependency| {
						dependency.variants.is_empty()
							|| instance
								.variant
								.as_ref()
								.is_some_and(|variant| dependency.variants.contains(variant))
					})
					.map(|dependency| (dependency.ecosystem, dependency.name.clone()))
			})
			.collect();
		let mut unused: BTreeMap<Ecosystem, BTreeSet<String>> = BTreeMap::new();
		for instance in removing {
			let Some(piece) = piece_of(instance, packs) else {
				continue;
			};
			let Ok(rendered) = render(&RenderRequest {
				piece,
				values: &instance.inputs,
				stack: &instance.stack,
				variant: instance.variant.as_ref().map(Name::as_str),
				target: instance.target.as_ref(),
				locale: None,
			}) else {
				continue;
			};
			for dependency in rendered.dependencies {
				if !listed.contains(&(dependency.ecosystem, dependency.name.clone())) {
					unused.entry(dependency.ecosystem).or_default().insert(dependency.name);
				}
			}
		}
		let mut steps = Vec::new();
		for (ecosystem, names) in unused {
			let declared = declared_packages(&self.workspace, ecosystem)?;
			let names: Vec<String> = names
				.into_iter()
				.filter(|name| {
					let name = match ecosystem {
						Ecosystem::Pypi => normalized_python_name(name),
						_ => name.clone(),
					};
					declared.contains(&name)
				})
				.map(|name| format!("`{name}`"))
				.collect();
			let pronoun = if names.len() == 1 { "it" } else { "them" };
			if let Some(listing) = and_list(&names) {
				steps.push(format!(
					"Remove {listing} from {} if nothing else uses {pronoun}; cuilo does not uninstall packages.",
					ecosystem.manifest()
				));
			}
		}
		Ok(steps)
	}
}

/// The instances `target` names: an instance by id, the instances of a piece, by its `name` input when given, or
/// every instance of a pack; errors suggest how to name them to `command`, e.g. `remove` for `cuilo remove`, which
/// does `what` to them, e.g. `remove`.
pub(super) fn matching<'l>(
	lock: &'l Lockfile,
	target: RemoveTarget<'_>,
	(command, what): (&str, &str),
) -> Result<Vec<&'l Instance>, EngineError> {
	let (piece, name) = match target {
		RemoveTarget::Pack(pack) => {
			let found: Vec<&Instance> = lock
				.instances
				.iter()
				.filter(|instance| instance.pack.as_str() == pack)
				.collect();
			return if found.is_empty() {
				Err(EngineError::Unmatched(format!(
					"this project has no pieces from pack `{pack}`"
				)))
			} else {
				Ok(found)
			};
		}
		RemoveTarget::Piece { piece, name } => (piece, name),
	};
	if name.is_none()
		&& let Some(instance) = lock.instances.iter().find(|instance| instance.id == piece)
	{
		return Ok(vec![instance]);
	}
	let (pack, piece_name) = piece
		.split_once('/')
		.map_or((None, piece), |(pack, piece)| (Some(pack), piece));
	let of_piece: Vec<&Instance> = lock
		.instances
		.iter()
		.filter(|instance| instance.piece.as_str() == piece_name && pack.is_none_or(|pack| instance.pack.as_str() == pack))
		.collect();
	if of_piece.is_empty() {
		let mut message = format!("this project has no generated piece `{piece}`");
		if pack.is_none() && lock.instances.iter().any(|instance| instance.pack.as_str() == piece) {
			let _ = write!(
				message,
				"; to {what} every piece from pack `{piece}`, pass --pack {piece}"
			);
		} else {
			message.push_str("; `cuilo status --json` lists the instance of each generated file");
		}
		return Err(EngineError::Unmatched(message));
	}
	let named: Vec<&Instance> = match name {
		Some(name) => of_piece
			.iter()
			.copied()
			.filter(|instance| instance_name(instance).is_some_and(|recorded| words(recorded) == words(name)))
			.collect(),
		None => of_piece.clone(),
	};
	let listing = |instances: &[&Instance]| {
		instances
			.iter()
			.map(|instance| label(instance))
			.collect::<Vec<_>>()
			.join(", ")
	};
	match (named.len(), name) {
		(1, _) => Ok(named),
		(0, Some(name)) => Err(EngineError::Unmatched(format!(
			"no `{piece}` in this project is named `{name}`; it has {}",
			listing(&of_piece)
		))),
		(_, None) => Err(EngineError::Unmatched(format!(
			"`{piece}` matches {} pieces: {}; name one, as in `cuilo {command} {piece} <name>`, or give its id",
			named.len(),
			listing(&named)
		))),
		_ => Err(EngineError::Unmatched(format!(
			"`{piece}` named `{}` matches {} pieces: {}; write it as `pack/piece`, or give its id",
			name.unwrap_or_default(),
			named.len(),
			listing(&named)
		))),
	}
}

/// `targets`, then every instance that requires one of them, directly or through others, when `with_dependents`;
/// without it, refuses targets that an instance outside them requires.
fn with_dependents<'l>(
	lock: &'l Lockfile,
	requires: &[Option<Vec<PieceKey>>],
	targets: Vec<&'l Instance>,
	with_dependents: bool,
) -> Result<Vec<&'l Instance>, EngineError> {
	let is = |instance: &Instance, (pack, piece): &PieceKey| instance.pack == *pack && instance.piece == *piece;
	let mut removing = targets;
	loop {
		let ids: BTreeSet<String> = removing.iter().map(|instance| instance.id.clone()).collect();
		let gone = |key: &PieceKey| {
			removing.iter().any(|instance| is(instance, key))
				&& !lock
					.instances
					.iter()
					.any(|instance| !ids.contains(&instance.id) && is(instance, key))
		};
		let mut dependents: Vec<(&'l Instance, &PieceKey)> = Vec::new();
		for (instance, required) in lock.instances.iter().zip(requires) {
			if ids.contains(&instance.id) {
				continue;
			}
			for key in required.iter().flatten() {
				if gone(key) {
					dependents.push((instance, key));
				}
			}
		}
		if dependents.is_empty() {
			return Ok(removing);
		}
		if !with_dependents {
			let described = dependents
				.iter()
				.flat_map(|(instance, key)| {
					removing
						.iter()
						.filter(|removed| is(removed, key))
						.map(|required| Dependent {
							instance: label(instance),
							requires: label(required),
						})
				})
				.collect();
			return Err(EngineError::RequiredBy(described));
		}
		for (instance, _) in dependents {
			if !removing.iter().any(|removed| removed.id == instance.id) {
				removing.push(instance);
			}
		}
	}
}

/// Next steps for the pieces in `staying` that the removed pieces required and that nothing requires any more.
fn unrequired(removed_requires: &BTreeSet<&PieceKey>, staying: &[(&Instance, Option<&[PieceKey]>)]) -> Vec<String> {
	if staying.iter().any(|(_, required)| required.is_none()) {
		return Vec::new();
	}
	staying
		.iter()
		.filter(|(instance, _)| {
			let key = (instance.pack.clone(), instance.piece.clone());
			removed_requires.contains(&key)
				&& !staying
					.iter()
					.any(|(_, required)| required.is_some_and(|required| required.contains(&key)))
		})
		.map(|(instance, _)| {
			format!(
				"Nothing requires {} any more; remove it with `cuilo remove {}` if you no longer use it.",
				label(instance),
				instance.id
			)
		})
		.collect()
}

/// The pieces `instance` requires, from its piece's manifest at its version or else the newest loaded; `None` when
/// no version of its pack is loaded.
fn requirements<P: PackProvider + ?Sized>(lock: &Lockfile, instance: &Instance, packs: &P) -> Option<Vec<PieceKey>> {
	let piece = piece_of(instance, packs)?;
	Some(
		piece
			.manifest()
			.requires
			.iter()
			.filter_map(|required| {
				let pack = match required.pack() {
					None => instance.pack.clone(),
					Some(reference) => resolved(lock, &instance.pack, reference)?,
				};
				Some((pack, required.piece().clone()))
			})
			.collect(),
	)
}

/// The name of the pack that `reference`, in the `[requires]` of the pack `by`, resolved to.
fn resolved(lock: &Lockfile, by: &Name, reference: &PackRef) -> Option<Name> {
	lock
		.pack(by)
		.and_then(|record| record.requires.iter().find(|required| required.source == *reference))
		.map(|required| required.name.clone())
		.or_else(|| lock.pack_for(reference).map(|record| record.name.clone()))
		.or_else(|| match reference {
			PackRef::Official(name) => Some(name.clone()),
			PackRef::Namespaced { .. } => None,
		})
}

/// The piece `instance` was generated from, at its pack's version or else the newest loaded.
fn piece_of<'p, P: PackProvider + ?Sized>(instance: &Instance, packs: &'p P) -> Option<&'p Piece> {
	packs
		.pack(&instance.pack, &instance.pack_version)
		.or_else(|| packs.newest(&instance.pack))?
		.piece(instance.piece.as_str())
}

/// The value of `instance`'s `name` input.
pub(super) fn instance_name(instance: &Instance) -> Option<&str> {
	match instance.inputs.get("name") {
		Some(Value::String(name)) => Some(name),
		_ => None,
	}
}

/// `pack/piece name`, as plans name an instance.
pub(super) fn describe(instance: &Instance) -> String {
	match instance_name(instance) {
		Some(name) => format!("{}/{} {name}", instance.pack, instance.piece),
		None => format!("{}/{}", instance.pack, instance.piece),
	}
}

/// `` `pack/piece name` (id) ``, as errors and steps name an instance.
pub(super) fn label(instance: &Instance) -> String {
	format!("`{}` ({})", describe(instance), instance.id)
}

/// `remove ui/atom Button`, then `(with …)` for the pieces removed with it.
fn summary(removing: &[&Instance]) -> String {
	let names: Vec<String> = removing.iter().map(|instance| describe(instance)).collect();
	match names.split_first() {
		Some((first, [])) => format!("remove {first}"),
		Some((first, rest)) => format!("remove {first} (with {})", rest.join(", ")),
		None => "remove".to_owned(),
	}
}

/// `` `a` ``, `` `a` and `b` `` or `` `a`, `b` and `c` ``; `None` for no items.
fn and_list(items: &[String]) -> Option<String> {
	match items {
		[] => None,
		[one] => Some(one.clone()),
		[rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
	}
}

/// What an [`EngineError::RequiredBy`] says.
pub(super) fn required_by(dependents: &[Dependent]) -> String {
	let pairs: Vec<String> = dependents
		.iter()
		.map(|dependent| format!("{} requires {}", dependent.instance, dependent.requires))
		.collect();
	format!(
		"other pieces require what you are removing: {}; remove those first, or remove them too with --with-dependents",
		pairs.join("; ")
	)
}
