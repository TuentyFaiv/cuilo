//! `remove`: take generated pieces out of the project, keeping what the user edited.

use cuilo_core::engine::{RemoveRequest, RemoveTarget};

use super::Session;
use crate::cli::RemoveArgs;
use crate::context::Context;

impl Session {
	pub(super) fn remove(self, context: &mut Context, args: &RemoveArgs) -> anyhow::Result<()> {
		let target = match (&args.pack, &args.target) {
			(Some(pack), _) => RemoveTarget::Pack(pack),
			(None, target) => RemoveTarget::Piece {
				piece: target.as_deref().unwrap_or_default(),
				name: args.name.as_deref(),
			},
		};
		let plan = context.engine.plan_remove(
			&RemoveRequest {
				target,
				with_dependents: args.with_dependents,
			},
			&context.library,
		)?;
		self.finish(context, plan, &args.apply())
	}
}
