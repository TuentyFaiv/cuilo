//! The packs a plan draws on: the requested one and the packs it requires, checked against each other and against
//! the ranges the rest of the project requires.

use std::collections::{BTreeMap, BTreeSet};

use super::planner::check_pinned;
use super::{EngineError, InUse, Required};
use crate::model::{Name, PackRef, Permissions};
use crate::pack::Pack;
use crate::workspace::{Lockfile, PackRecord, RequiredPack};

/// A pack and the packs it requires, directly or through each other, as resolved for one plan.
#[derive(Clone, Copy, Debug)]
pub(super) struct PackSet<'a> {
	root: &'a Pack,
	required: &'a [Pack],
}

impl<'a> PackSet<'a> {
	/// Checks that `required` holds a pack in range for every requirement of `root` and of the packs it reaches,
	/// that they require no pack in a cycle, that each passes [`check_pinned`], and that none breaks a range a pack
	/// that stays in `lock` requires.
	pub fn new(root: &'a Pack, required: &'a [Pack], lock: &Lockfile) -> Result<Self, EngineError> {
		let set = Self { root, required };
		let mut path = Vec::new();
		set.check_cycles(root, &mut path)?;
		for pack in set.reached() {
			check_pinned(pack, lock)?;
			for (source, range) in &pack.manifest().requires {
				let required = || {
					Box::new(Required {
						by: label(pack),
						pack: source.clone(),
						range: range.clone(),
					})
				};
				let found = set.get(source).ok_or_else(|| EngineError::Unresolved(required()))?;
				if !range.matches(&found.manifest().version) {
					return Err(EngineError::OutOfRange {
						required: required(),
						found: label(found),
					});
				}
			}
		}
		set.check_dependents(lock)?;
		Ok(set)
	}

	/// The pack the plan comes from.
	pub fn root(&self) -> &'a Pack {
		self.root
	}

	/// The required pack `reference` names: the one loaded from that namespace or official pack.
	pub fn get(&self, reference: &PackRef) -> Option<&'a Pack> {
		self
			.required
			.iter()
			.chain(std::iter::once(self.root))
			.find(|pack| pack.source().and_then(PackRef::of_source).as_ref() == Some(reference))
	}

	/// The root, then every pack it reaches through requirements, once each.
	pub fn reached(&self) -> Vec<&'a Pack> {
		let mut reached = vec![self.root];
		let mut index = 0;
		while let Some(pack) = reached.get(index).copied() {
			for source in pack.manifest().requires.keys() {
				if let Some(found) = self.get(source)
					&& !reached.iter().any(|seen| seen.manifest().name == found.manifest().name)
				{
					reached.push(found);
				}
			}
			index += 1;
		}
		reached
	}

	/// The lockfile records of the root and every pack it reaches, each with what it requires.
	pub fn records(&self) -> Vec<PackRecord> {
		self
			.reached()
			.into_iter()
			.map(|pack| {
				let manifest = pack.manifest();
				PackRecord {
					name: manifest.name.clone(),
					version: manifest.version.clone(),
					source: pack.source().map(str::to_owned),
					digest: pack.digest(),
					signer: pack.signer().map(str::to_owned),
					attested: pack.attested().map(str::to_owned),
					requires: manifest
						.requires
						.iter()
						.filter_map(|(source, range)| {
							Some(RequiredPack {
								source: source.clone(),
								range: range.clone(),
								name: self.get(source)?.manifest().name.clone(),
							})
						})
						.collect(),
				}
			})
			.collect()
	}

	/// What each required pack declares, by name; the permissions for the paths its pieces write.
	pub fn permissions(&self) -> BTreeMap<Name, Permissions> {
		self
			.reached()
			.into_iter()
			.skip(1)
			.map(|pack| (pack.manifest().name.clone(), pack.manifest().permissions.clone()))
			.collect()
	}

	/// The required packs whose version differs from the one in `lock`, where the project has pieces from that
	/// one, each with its record; an update moves their pieces too.
	pub fn moved_in_use(&self, lock: &'a Lockfile) -> Vec<(&'a Pack, &'a PackRecord)> {
		self
			.reached()
			.into_iter()
			.skip(1)
			.filter_map(|pack| {
				let record = lock.pack(&pack.manifest().name)?;
				(record.version != pack.manifest().version && lock.has_pieces_from(&record.name)).then_some((pack, record))
			})
			.collect()
	}

	/// Refuses a required pack that must change version while the project has pieces from its version in `lock`,
	/// since adding pieces does not update others.
	pub fn refuse_moving_used(&self, lock: &Lockfile) -> Result<(), EngineError> {
		let Some((moved, record)) = self.moved_in_use(lock).into_iter().next() else {
			return Ok(());
		};
		let requirement = self.reached().into_iter().find_map(|pack| {
			pack
				.manifest()
				.requires
				.iter()
				.find(|(source, _)| self.get(source).is_some_and(|found| std::ptr::eq(found, moved)))
				.map(|(source, range)| (pack, source, range))
		});
		let Some((requiring, source, range)) = requirement else {
			return Ok(());
		};
		Err(EngineError::RequiredInUse(Box::new(InUse {
			required: Required {
				by: label(requiring),
				pack: source.clone(),
				range: range.clone(),
			},
			name: record.name.clone(),
			version: record.version.clone(),
			wanted: moved.manifest().version.clone(),
			from: moved.source().map_or_else(|| source.to_string(), str::to_owned),
		})))
	}

	/// Refuses a pack of the set outside a range that a pack staying in `lock` requires.
	fn check_dependents(&self, lock: &Lockfile) -> Result<(), EngineError> {
		let reached = self.reached();
		let replaced: BTreeSet<Name> = reached.iter().map(|pack| pack.manifest().name.clone()).collect();
		for (dependent, required) in lock.kept_requirements(&replaced) {
			let Some(pack) = reached.iter().find(|pack| pack.manifest().name == required.name) else {
				continue;
			};
			let version = &pack.manifest().version;
			if !required.range.matches(version) {
				return Err(EngineError::BreaksDependent {
					name: required.name.clone(),
					version: version.clone(),
					required: Box::new(Required {
						by: format!("{} {}", dependent.name, dependent.version),
						pack: required.source.clone(),
						range: required.range.clone(),
					}),
				});
			}
		}
		Ok(())
	}

	/// Refuses packs that require each other, following requirements depth first from `pack`.
	fn check_cycles(&self, pack: &'a Pack, path: &mut Vec<&'a Pack>) -> Result<(), EngineError> {
		if let Some(start) = path
			.iter()
			.position(|seen| seen.manifest().name == pack.manifest().name)
		{
			let names: Vec<String> = path[start..]
				.iter()
				.chain(std::iter::once(&pack))
				.map(|pack| format!("`{}`", pack.manifest().name))
				.collect();
			return Err(EngineError::RequirementCycle(names.join(" → ")));
		}
		path.push(pack);
		for source in pack.manifest().requires.keys() {
			if let Some(found) = self.get(source) {
				self.check_cycles(found, path)?;
			}
		}
		path.pop();
		Ok(())
	}
}

/// `name version`, as errors name a pack.
fn label(pack: &Pack) -> String {
	format!("{} {}", pack.manifest().name, pack.manifest().version)
}
