//! The commands, each a method of [`Session`]; plans all end in [`Session::finish`].

mod info;
mod install;
mod pack;
mod piece;
mod remove;
mod update;

use std::fmt::Write as _;

use anyhow::bail;
use cuilo_core::engine::Installs;
use cuilo_core::plan::{Action, Plan, Validated};
use cuilo_core::workspace::{Lockfile, TrustedProjects};
use serde_json::json;

use crate::cli::{ApplyArgs, Command};
use crate::context::Context;
use crate::ui::{Output, confirm, printable_line, review};
use crate::{Exit, FAILED, REJECTED, USAGE};

/// Why a plan that breaks the team policy stops, in its error and the text after it.
const POLICY_BLOCKS: &str = "the team policy in cuilo.policy.toml blocks this plan";

const VERIFY_QUESTION: &str = "--verify runs the project's checks on a copy with these files in place, so code from the pack can run as you. Run the checks?";

/// What package managers can run, in the trust question and the refusal.
const INSTALL_RUNS: &str = "the project's package managers, which can run code the project controls (its .pnpmfile.cjs, yarnPath, Gemfile, setup.py, composer scripts…) as you";

/// Why `--install` stops in a project that is not trusted.
const INSTALL_NEEDS_TRUST: &str =
	"--install runs only in a trusted project; trust it with `cuilo trust`, or add the packages yourself";

/// How the current command talks to the user.
#[derive(Clone, Copy)]
pub struct Session {
	/// Print JSON instead of text.
	pub json: bool,
	/// Prompts and confirmations are possible.
	pub interactive: bool,
}

impl Session {
	/// Runs `command` in the project at `context`.
	pub fn run(self, context: &mut Context, command: &Command) -> anyhow::Result<()> {
		match command {
			Command::Add(args) => {
				let wire = args.wire(context.user.wire);
				self.piece(context, &args.piece, false, wire)
			}
			Command::Adopt(args) => self.piece(context, args, true, false),
			Command::Update(args) => self.update(context, args),
			Command::Remove(args) => self.remove(context, args),
			Command::Status => self.status(context),
			Command::Why { location } => self.why(context, location),
			Command::Log => self.log(context),
			Command::Undo { force } => self.undo(context, *force),
			Command::Detect => self.detect(context),
			Command::Trust { revoke } => self.trust(context, *revoke),
			Command::Pack(command) => self.pack(context, command),
			Command::Completions { .. }
			| Command::Man
			| Command::Upgrade { .. }
			| Command::Mcp { .. }
			| Command::Rpc
			| Command::Directory(_) => Ok(()),
		}
	}

	/// Shows `plan`, lets the user review it, and applies it when they agree; `--verify` checks run
	/// only after that agreement, since they can run the pack's code.
	pub(super) fn finish(self, context: &Context, mut plan: Plan<Validated>, args: &ApplyArgs) -> anyhow::Result<()> {
		let output = Output::new(self.json, args.diff);
		self.refuse_blocked(output, &plan)?;
		if args.review {
			if !self.interactive {
				bail!("--review needs a terminal");
			}
			review(&mut plan)?;
		}
		if !self.json {
			print!("{}", output.plan(&plan));
		}
		let verification = if args.verify {
			if !(args.yes || (self.interactive && confirm(VERIFY_QUESTION)?)) {
				if self.json {
					Output::json(&json!({
						"plan": plan.report(),
						"verify": null,
						"applied": null,
						"error": "--verify runs code from the pack; pass --yes to run the checks",
					}));
				} else if self.interactive {
					println!("Nothing was run or changed.");
					return Ok(());
				} else {
					eprintln!(
						"Nothing was run or changed: --verify runs code from the pack as you; pass --yes to run the checks."
					);
				}
				return Err(Exit(USAGE).into());
			}
			if !self.json {
				eprintln!("Verifying on a copy of the project…");
			}
			Some(context.engine.verify(&plan)?)
		} else {
			None
		};
		let failed = verification.as_ref().is_some_and(|verification| !verification.passed());
		if self.json && (args.dry_run || failed) {
			Output::json(&json!({ "plan": plan.report(), "verify": verification, "applied": null }));
			return if failed { Err(Exit(REJECTED).into()) } else { Ok(()) };
		}
		if !self.json
			&& let Some(verification) = &verification
		{
			print!("{}", output.verification(verification));
		}
		if failed {
			eprintln!("Nothing was changed: a check fails with this plan.");
			return Err(Exit(REJECTED).into());
		}
		if args.dry_run {
			print!("{}", output.next_steps(&plan));
			return Ok(());
		}
		if changes_nothing(&plan, &context.engine.lockfile()?) {
			if self.json {
				Output::json(&json!({ "plan": plan.report(), "applied": null }));
			}
			return Ok(());
		}
		let installs = context.engine.installs(plan.dependencies())?;
		self.refuse_untrusted_install(context, &plan, &installs, args)?;
		let approved = args.yes || (self.interactive && confirm("Apply these changes?")?);
		if !approved {
			if self.json {
				Output::json(&json!({ "plan": plan.report(), "applied": null, "error": "pass --yes to apply" }));
			} else if self.interactive {
				println!("Nothing was changed.");
				return Ok(());
			} else {
				eprintln!("Nothing was changed; pass --yes to apply without asking, or --dry-run to only plan.");
			}
			return Err(Exit(USAGE).into());
		}
		let report = serde_json::to_value(plan.report())?;
		let next_steps = output.next_steps(&plan);
		let transaction = context.engine.apply(plan)?;
		if !self.json {
			print!("{}", output.applied(&transaction));
		}
		let ran = self.install(context, &installs, args);
		if !self.json {
			print!("{next_steps}");
			return ran.map(|_| ());
		}
		let mut install = json!({
			"commands": installs.commands.iter().map(ToString::to_string).collect::<Vec<_>>(),
			"present": installs.present,
			"manual": installs.manual,
			"ran": ran.as_ref().is_ok_and(|ran| *ran),
		});
		if let Err(error) = &ran {
			install["error"] = json!(format!("{error:#}"));
		}
		Output::json(&json!({ "plan": report, "verify": verification, "applied": transaction, "install": install }));
		ran.map(|_| ()).map_err(|_| Exit(FAILED).into())
	}

	/// Shows a plan the team policy blocks, with what it breaks, and refuses it before any review or check.
	fn refuse_blocked(self, output: Output, plan: &Plan<Validated>) -> anyhow::Result<()> {
		if plan.violations().is_empty() {
			return Ok(());
		}
		if self.json {
			Output::json(&json!({ "plan": plan.report(), "verify": null, "applied": null, "error": POLICY_BLOCKS }));
		} else {
			print!("{}", output.plan(plan));
			eprintln!("Nothing was changed: {POLICY_BLOCKS}, and no flag overrides it.");
		}
		Err(Exit(REJECTED).into())
	}

	/// Refuses `--install`, before anything is applied, in a project whose package managers may not run.
	fn refuse_untrusted_install(
		self,
		context: &Context,
		plan: &Plan<Validated>,
		installs: &Installs,
		args: &ApplyArgs,
	) -> anyhow::Result<()> {
		if !args.install || installs.commands.is_empty() || self.may_install(context)? {
			return Ok(());
		}
		if self.json {
			Output::json(&json!({ "plan": plan.report(), "applied": null, "error": INSTALL_NEEDS_TRUST }));
		} else {
			eprintln!("Nothing was changed: adding the packages runs {INSTALL_RUNS}, so {INSTALL_NEEDS_TRUST}.");
		}
		Err(Exit(USAGE).into())
	}

	/// Runs the install commands when the user agrees or passed `--install`; returns whether they ran.
	fn install(self, context: &Context, installs: &Installs, args: &ApplyArgs) -> anyhow::Result<bool> {
		if installs.is_empty() {
			return Ok(false);
		}
		let listing: String = installs.commands.iter().fold(String::new(), |mut listing, command| {
			let _ = write!(listing, "\n  {command}");
			listing
		});
		if !self.json {
			for manual in &installs.manual {
				println!("Add by hand: {}", printable_line(manual));
			}
		}
		if installs.commands.is_empty() || args.no_install {
			return Ok(false);
		}
		let run = (args.install
			|| (self.interactive && confirm(&format!("The plan lists packages to add:{listing}\nRun this?"))?))
			&& self.may_install(context)?;
		if !run {
			if !self.json {
				println!("Add the packages with:{listing}");
			}
			return Ok(false);
		}
		install::run(&installs.commands, &context.root)?;
		Ok(true)
	}

	/// Whether the project's package managers may run: it is trusted, or the user trusts it when asked in a
	/// terminal, an answer that is remembered.
	fn may_install(self, context: &Context) -> anyhow::Result<bool> {
		let mut projects = TrustedProjects::load()?;
		match projects.allows(context.user.tools.trust, &context.root) {
			Some(allowed) => Ok(allowed),
			None if self.interactive => {
				let yes = confirm(&format!(
					"Adding the packages runs {INSTALL_RUNS}. Trust this project? Your answer is remembered (`cuilo trust` changes it)."
				))?;
				projects.decide(&context.root, yes)?;
				Ok(yes)
			}
			None => Ok(false),
		}
	}
}

/// Whether applying `plan` would change no file and leave `lock` as it is.
fn changes_nothing(plan: &Plan<Validated>, lock: &Lockfile) -> bool {
	plan.changes().iter().all(|change| change.action == Action::Unchanged)
		&& plan.instances().is_empty()
		&& plan.removed().is_empty()
		&& plan.packs().iter().all(|pack| lock.pack(&pack.name) == Some(pack))
}
