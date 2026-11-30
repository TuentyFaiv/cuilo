//! `cuilo` command-line entry point.

mod author;
mod cli;
mod commands;
mod context;
mod directory;
mod inputs;
mod locale;
mod reference;
mod ui;
mod updates;
mod upgrade;

use std::io::{self, IsTerminal, Write as _};
use std::process::ExitCode;

use clap::{CommandFactory, Parser};
use cuilo_core::policy::{PolicyError, Violation, Violations};
use cuilo_core::{EngineError, brand};
use cuilo_packs::SourceError;
use serde_json::json;

use crate::cli::{Cli, Command};
use crate::commands::Session;
use crate::context::Context;
use crate::ui::Output;

/// Exit codes beyond 0 (done).
pub(crate) const FAILED: u8 = 1;
pub(crate) const USAGE: u8 = 2;
pub(crate) const REJECTED: u8 = 3;

/// A failure that has already been reported, ending with `code`.
#[derive(Debug, thiserror::Error)]
#[error("exit {0}")]
pub(crate) struct Exit(pub(crate) u8);

fn main() -> ExitCode {
	let cli = Cli::parse();
	let updates = updates::Watch::start(&cli);
	let code = report(&cli, run(&cli));
	if let Some(updates) = updates {
		updates.finish();
	}
	code
}

/// The exit code for `result`, after printing its error, if any.
fn report(cli: &Cli, result: anyhow::Result<()>) -> ExitCode {
	match result {
		Ok(()) => ExitCode::SUCCESS,
		Err(error) => {
			if let Some(Exit(code)) = error.downcast_ref::<Exit>() {
				return ExitCode::from(*code);
			}
			if let Some(EngineError::Rejected(rejected)) = error.downcast_ref::<EngineError>() {
				if cli.json {
					let mut report = json!({ "error": "plan rejected", "problems": rejected.problems });
					if !rejected.violations.is_empty() {
						report["violations"] = json!(rejected.violations);
					}
					Output::json(&report);
				} else {
					eprint!("{}", Output::new(false, false).rejected(rejected));
				}
				return ExitCode::from(REJECTED);
			}
			if let Some(violations) = violations(&error) {
				if cli.json {
					Output::json(&json!({ "error": "the team policy blocks this", "violations": violations }));
				} else {
					eprint!("{}", Output::new(false, false).violations(violations));
				}
				return ExitCode::from(REJECTED);
			}
			if cli.json {
				let mut report = json!({ "error": format!("{error:#}") });
				if let Some(EngineError::RequiredBy(dependents)) = error.downcast_ref::<EngineError>() {
					report["dependents"] = json!(dependents);
				}
				Output::json(&report);
			} else {
				eprintln!("error: {}", ui::printable(&format!("{error:#}")));
			}
			ExitCode::FAILURE
		}
	}
}

/// The team policy rules `error` reports broken, wherever in its chain.
fn violations(error: &anyhow::Error) -> Option<&[Violation]> {
	error.chain().find_map(|cause| {
		let source = cause
			.downcast_ref::<SourceError>()
			.or_else(|| cause.downcast_ref::<Box<SourceError>>().map(AsRef::as_ref));
		match (cause.downcast_ref::<EngineError>(), source) {
			(Some(EngineError::Policy(PolicyError::Violated(Violations(violations)))), _)
			| (_, Some(SourceError::Policy(Violations(violations)))) => Some(violations.as_slice()),
			_ => None,
		}
	})
}

fn run(cli: &Cli) -> anyhow::Result<()> {
	let root = match &cli.root {
		Some(root) => root.clone(),
		None => std::env::current_dir()?,
	};
	cuilo_core::process::skip_programs_in(&root);
	cuilo_core::workspace::check_user_cache_dir()?;
	let interactive = !cli.json && !cli.no_input && io::stdin().is_terminal() && io::stderr().is_terminal();
	let Some(command) = &cli.command else {
		Cli::command().print_help()?;
		return Ok(());
	};
	match command {
		Command::Completions { shell } => {
			let mut script = Vec::new();
			clap_complete::generate(*shell, &mut Cli::command(), brand::BINARY_NAME, &mut script);
			io::stdout().write_all(&script)?;
			Ok(())
		}
		Command::Man if cli.json => {
			Output::json(&reference::describe(Cli::command()));
			Ok(())
		}
		Command::Man => {
			clap_mangen::Man::new(Cli::command()).render(&mut io::stdout())?;
			Ok(())
		}
		Command::Upgrade { background: true, .. } => {
			updates::background();
			Ok(())
		}
		Command::Upgrade { check, version, .. } => upgrade::command(cli.json, *check, version.as_ref()),
		Command::Mcp { read_only } => {
			let user = cuilo_core::UserConfig::load()?;
			let access = if *read_only {
				cuilo_mcp::Access::ReadOnly
			} else {
				cuilo_mcp::Access::Full
			};
			cuilo_mcp::serve(&root, user, access, io::stdin().lock(), io::stdout())?;
			Ok(())
		}
		Command::Rpc => {
			cuilo_rpc::serve(&root, io::stdin().lock(), io::stdout())?;
			Ok(())
		}
		Command::Pack(command) if command.authors() => author::run(command, &root, cli.json, interactive),
		Command::Directory(command) => directory::run(command, &root, cli.json),
		command => {
			let mut context = Context::open(
				&root,
				interactive && (command.plans() || command.verifies()),
				command.verifies(),
				command.requires_attestation(),
			)?;
			let session = Session {
				json: cli.json,
				interactive,
			};
			session.run(&mut context, command)
		}
	}
}
