//! Pack authoring: `pack new`, `pack keygen`, `pack build`, `pack publish` and `pack ci`, which work on a pack
//! folder rather than in a project.

mod build;
mod ci;
mod keys;
mod listing;
mod programs;
mod propose;
mod publish;
mod scaffold;
mod sign;

use std::path::{Component, Path, PathBuf};

use serde_json::json;

use crate::cli::{PackCommand, ProposeArgs};
use crate::context::Context;
use crate::ui::{Output, printable_line};
use crate::{Exit, USAGE};

/// How the current authoring command talks to the user.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Talk {
	/// Print JSON instead of text.
	pub(crate) json: bool,
	/// Questions can be asked in a terminal.
	pub(crate) interactive: bool,
}

/// Runs the authoring `command`, with relative paths read from `root`.
pub(crate) fn run(command: &PackCommand, root: &Path, json: bool, interactive: bool) -> anyhow::Result<()> {
	let talk = Talk { json, interactive };
	match command {
		PackCommand::New(args) => scaffold::command(args, root, talk),
		PackCommand::Keygen(args) => keys::command(args, root, talk),
		PackCommand::Sign(args) => sign::command(args, root, talk),
		PackCommand::Build(args) => build::command(args, root, talk),
		PackCommand::Publish(args) => publish::command(args, root, talk),
		PackCommand::Ci(args) => ci::command(args, root, talk),
		PackCommand::List
		| PackCommand::Show { .. }
		| PackCommand::Add { .. }
		| PackCommand::Search { .. }
		| PackCommand::Capture(_)
		| PackCommand::Propose(_) => Ok(()),
	}
}

/// Runs `pack propose` in the project of `context`; with `--pr`, it opens the pull request with `gh`, as
/// `pack publish` does.
pub(crate) fn propose(context: &Context, args: &ProposeArgs, json: bool, interactive: bool) -> anyhow::Result<()> {
	propose::command(context, args, Talk { json, interactive })
}

/// What keeps `pack` from being published, as `pack build` checks it: its license, and every piece rendering in every
/// variant with example inputs.
pub(crate) fn pack_problems(pack: &cuilo_core::Pack) -> Vec<String> {
	build::problems(pack, &std::collections::BTreeMap::new())
}

/// `path`, read from `root` when relative, without `.` parts.
fn absolute(root: &Path, path: &Path) -> PathBuf {
	let joined = if path.is_absolute() {
		path.to_path_buf()
	} else {
		root.join(path)
	};
	joined
		.components()
		.filter(|component| !matches!(component, Component::CurDir))
		.collect()
}

/// `path` as the user should read it: relative to `root`, or to the real folder `root` names, when inside it, through
/// [`printable_line`].
fn shown(root: &Path, path: &Path) -> String {
	let real_root = root.canonicalize().ok();
	let relative = path
		.strip_prefix(root)
		.ok()
		.or_else(|| path.strip_prefix(real_root.as_deref()?).ok())
		.unwrap_or(path);
	let text = if relative.as_os_str().is_empty() {
		".".to_owned()
	} else {
		relative.display().to_string()
	};
	printable_line(&text)
}

/// Reports a usage error, a missing or wrong argument, and ends with [`USAGE`].
fn usage(talk: Talk, message: &str) -> anyhow::Error {
	if talk.json {
		Output::json(&json!({ "error": message }));
	} else {
		eprintln!("error: {}", printable_line(message));
	}
	Exit(USAGE).into()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn shown_should_read_a_path_in_the_real_folder_of_root_from_root() {
		let dir = tempfile::tempdir().unwrap();
		let real = dir.path().canonicalize().unwrap();

		assert_eq!(
			shown(dir.path(), &real.join("dist").join("acme-ui.tar.gz")),
			Path::new("dist").join("acme-ui.tar.gz").display().to_string()
		);
		assert_eq!(shown(dir.path(), &real), ".");
	}
}
