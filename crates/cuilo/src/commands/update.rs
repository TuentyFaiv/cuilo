//! `update`: move everything from a pack to another version, merging the user's edits.

use std::collections::BTreeSet;

use anyhow::{anyhow, bail};
use cuilo_core::engine::UpdateRequest;
use cuilo_core::model::{Name, VersionRange};
use cuilo_core::workspace::Lockfile;

use super::Session;
use crate::cli::UpdateArgs;
use crate::context::Context;

impl Session {
	pub(super) fn update(self, context: &mut Context, args: &UpdateArgs) -> anyhow::Result<()> {
		context.tier = args.tier.tier.map(Into::into);
		context.interactive = self.interactive;
		let attested = context.kept_attestation(&args.pack)?;
		let ranges = dependent_ranges(&context.engine.lockfile()?, &args.pack);
		let fresh = args
			.from
			.as_deref()
			.map(|source| context.load_within(source, &ranges, attested))
			.transpose()?;
		let pack = match &fresh {
			Some(pack) if pack.manifest().name.as_str() != args.pack => {
				bail!(
					"`{}` is pack `{}`, not `{}`",
					args.from.as_deref().unwrap_or_default(),
					pack.manifest().name,
					args.pack
				)
			}
			Some(pack) => pack,
			None => context
				.library
				.get(&args.pack)
				.ok_or_else(|| anyhow!("no pack `{}` is loaded; use --from <source>", args.pack))?,
		};
		let required = context.requirements(pack)?;
		let plan = context.engine.plan_update(
			&UpdateRequest {
				pack,
				required: &required,
				granted: None,
				on_conflict: args.on_conflict.into(),
				force: args.apply.force,
				migrate: !args.no_migrate,
			},
			&context.library,
		)?;
		self.finish(context, plan, &args.apply)
	}
}

/// The ranges that the packs staying in the project require of the pack called `name`.
fn dependent_ranges(lock: &Lockfile, name: &str) -> Vec<VersionRange> {
	let Ok(name) = Name::new(name) else {
		return Vec::new();
	};
	lock
		.kept_requirements(&BTreeSet::from([name.clone()]))
		.into_iter()
		.filter(|(_, required)| required.name == name)
		.map(|(_, required)| required.range.clone())
		.collect()
}
