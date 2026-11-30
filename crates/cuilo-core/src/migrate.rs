//! Pack migrations: identifier renames built in, ast-grep rules through the `ast-grep` program.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

use crate::process::{self, RunError, Scratch};

const TIMEOUT: Duration = Duration::from_secs(60);

/// The config ast-grep gets instead of any `sgconfig.yml`: no rule, utility or custom-language
/// folders, so a project's config can neither load code nor change what a pack's rule matches.
const NEUTRAL_CONFIG: &str = "ruleDirs: []\n";

/// Rewrites text with an ast-grep rule; a trait so tests and embedders can supply their own.
pub trait AstGrep: Send + Sync + fmt::Debug {
	/// `text` rewritten by the YAML `rule`, or `None` when the rule changes nothing.
	fn rewrite(&self, rule: &str, text: &str) -> Result<Option<String>, MigrateError>;
}

/// Why a migration could not run.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MigrateError {
	/// The `ast-grep` program is not installed.
	#[error(
		"this migration needs `ast-grep`; install it, set `ast_grep` in your user config, or update without migrations"
	)]
	Missing,
	/// ast-grep failed or answered something unexpected.
	#[error("ast-grep: {0}")]
	Failed(String),
}

/// Runs the `ast-grep` program, which reads the file on stdin and never writes to the project. It
/// runs in a throwaway folder in the user cache with an explicit empty config and a minimal
/// environment, so neither the project's `sgconfig.yml` nor its `node_modules` can steer it.
#[derive(Clone, Debug)]
pub struct AstGrepCommand {
	program: String,
	args: Vec<String>,
	/// Where its throwaway folders go; `None` for the folder the user's tools run in.
	dir: Option<PathBuf>,
}

impl Default for AstGrepCommand {
	fn default() -> Self {
		Self {
			program: "ast-grep".to_owned(),
			args: Vec::new(),
			dir: None,
		}
	}
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Match {
	#[serde(default)]
	replacement: Option<String>,
	#[serde(default)]
	replacement_offsets: Option<Offsets>,
}

#[derive(Deserialize)]
struct Offsets {
	start: usize,
	end: usize,
}

impl AstGrepCommand {
	/// Runs `command[0]` with the remaining arguments in front of ast-grep's own; empty means `ast-grep`.
	#[must_use]
	pub fn new(command: &[String]) -> Self {
		match command.split_first() {
			Some((program, args)) => Self {
				program: program.clone(),
				args: args.to_vec(),
				dir: None,
			},
			None => Self::default(),
		}
	}
}

impl From<RunError> for MigrateError {
	fn from(error: RunError) -> Self {
		if error.not_found() {
			Self::Missing
		} else {
			Self::Failed(error.to_string())
		}
	}
}

impl AstGrep for AstGrepCommand {
	fn rewrite(&self, rule: &str, text: &str) -> Result<Option<String>, MigrateError> {
		let program = process::locate(&self.program)?;
		let parent = match &self.dir {
			Some(dir) => dir.clone(),
			None => process::tool_dir()?,
		};
		let failed =
			|error: std::io::Error| MigrateError::Failed(format!("could not prepare a folder to run it in: {error}"));
		let scratch = Scratch::new(&parent, "ast-grep").map_err(failed)?;
		let config = scratch.write("sgconfig.yml", NEUTRAL_CONFIG).map_err(failed)?;
		let rule = scratch.write("rule.yml", rule).map_err(failed)?;
		let mut args: Vec<OsString> = self.args.iter().map(OsString::from).collect();
		args.extend([
			"scan".into(),
			"--config".into(),
			config.into_os_string(),
			"--rule".into(),
			rule.into_os_string(),
			"--stdin".into(),
			"--json=compact".into(),
		]);
		let output = process::run_tool(&program, &args, text.as_bytes().to_vec(), TIMEOUT, scratch.path())?;
		if !output.status.success() {
			let stderr = String::from_utf8_lossy(&output.stderr);
			let first = stderr.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
			return Err(MigrateError::Failed(format!(
				"exited with {}: {}",
				output.status,
				first.trim()
			)));
		}
		let matches: Vec<Match> = serde_json::from_slice(&output.stdout)
			.map_err(|error| MigrateError::Failed(format!("unexpected output: {error}")))?;
		let mut edits: Vec<(usize, usize, String)> = matches
			.into_iter()
			.filter_map(|found| {
				let offsets = found.replacement_offsets?;
				Some((offsets.start, offsets.end, found.replacement?))
			})
			.collect();
		apply_edits(text, &mut edits).map_err(MigrateError::Failed)
	}
}

/// `text` with each `(start, end, replacement)` byte range replaced; ranges must not overlap.
fn apply_edits(text: &str, edits: &mut [(usize, usize, String)]) -> Result<Option<String>, String> {
	if edits.is_empty() {
		return Ok(None);
	}
	edits.sort_by_key(|edit| edit.0);
	let mut output = String::with_capacity(text.len());
	let mut cursor = 0;
	for (start, end, replacement) in edits.iter() {
		let valid = cursor <= *start
			&& start <= end
			&& *end <= text.len()
			&& text.is_char_boundary(*start)
			&& text.is_char_boundary(*end);
		if !valid {
			return Err(format!("overlapping or out-of-range edit at bytes {start}..{end}"));
		}
		output.push_str(&text[cursor..*start]);
		output.push_str(replacement);
		cursor = *end;
	}
	output.push_str(&text[cursor..]);
	Ok((output != text).then_some(output))
}

/// `text` with every whole-word `from` renamed to `to`, or `None` when there is none.
pub(crate) fn rename(text: &str, from: &str, to: &str) -> Option<String> {
	let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
	let mut output = String::with_capacity(text.len());
	let mut cursor = 0;
	let mut changed = false;
	for (at, _) in text.match_indices(from) {
		let before = text[..at].chars().next_back();
		let after = text[at + from.len()..].chars().next();
		if before.is_some_and(word) || after.is_some_and(word) || at < cursor {
			continue;
		}
		output.push_str(&text[cursor..at]);
		output.push_str(to);
		cursor = at + from.len();
		changed = true;
	}
	output.push_str(&text[cursor..]);
	changed.then_some(output)
}

/// Whether `name` can be renamed: a plain identifier.
pub(crate) fn is_identifier(name: &str) -> bool {
	(1..=128).contains(&name.len())
		&& name.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$')
		&& name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn rename_should_match_whole_words_only() {
		let text = "import { cx } from './cx'\nconst a = cx(b) + cxx + my_cx + $cx\n";

		assert_eq!(
			rename(text, "cx", "cn").as_deref(),
			Some("import { cn } from './cn'\nconst a = cn(b) + cxx + my_cx + $cx\n")
		);
		assert_eq!(rename("cxx", "cx", "cn"), None);
	}

	#[test]
	fn apply_edits_should_replace_ranges_in_order() {
		let mut edits = vec![(10, 12, "Z".to_owned()), (0, 1, "A".to_owned())];

		assert_eq!(
			apply_edits("a123456789bc", &mut edits).unwrap().as_deref(),
			Some("A123456789Z")
		);
	}

	#[test]
	fn apply_edits_should_refuse_overlaps_and_split_characters() {
		assert!(apply_edits("abcdef", &mut [(0, 3, String::new()), (2, 4, String::new())]).is_err());
		assert!(apply_edits("é", &mut [(1, 2, String::new())]).is_err());
	}

	/// A shell script standing in for ast-grep, with its throwaway folders in `dir`.
	#[cfg(unix)]
	fn fake(script: &str, dir: &std::path::Path) -> AstGrepCommand {
		AstGrepCommand {
			dir: Some(dir.to_path_buf()),
			..AstGrepCommand::new(&["sh".to_owned(), "-c".to_owned(), script.to_owned(), "sh".to_owned()])
		}
	}

	#[cfg(unix)]
	#[test]
	fn command_should_apply_the_replacements_ast_grep_reports() {
		let dir = tempfile::tempdir().unwrap();
		let json = r#"[{"replacement":"cn(\"a\", b)","replacementOffsets":{"start":10,"end":20}}]"#;
		let fake = fake(&format!("cat >/dev/null; printf '%s' '{json}'"), dir.path());

		let rewritten = fake.rewrite("id: x", "const a = cx(\"a\", b)\n").unwrap();

		assert_eq!(rewritten.as_deref(), Some("const a = cn(\"a\", b)\n"));
	}

	#[cfg(unix)]
	#[test]
	fn command_should_run_in_a_throwaway_folder_with_an_empty_config_and_the_rule_in_a_file() {
		let dir = tempfile::tempdir().unwrap();
		let record = dir.path().join("record");
		let script = format!(
			"{{ pwd -P; for arg in \"$@\"; do echo \"arg $arg\"; done; cat \"$3\"; cat \"$5\"; cat; }} > '{}'; printf '[]'",
			record.display()
		);
		let fake = fake(&script, &dir.path().join("cache"));

		let rewritten = fake.rewrite("id: x\nlanguage: ts\n", "const a = 1\n").unwrap();

		assert_eq!(rewritten, None);
		let text = std::fs::read_to_string(&record).unwrap();
		let lines: Vec<&str> = text.lines().collect();
		let folder = std::path::Path::new(lines[0]);
		assert_eq!(
			folder.parent(),
			Some(dir.path().join("cache").canonicalize().unwrap().as_path())
		);
		assert!(
			folder
				.file_name()
				.is_some_and(|name| name.to_string_lossy().starts_with("ast-grep-"))
		);
		let scratch = dir.path().join("cache").join(folder.file_name().unwrap());
		let config = scratch.join("sgconfig.yml");
		let rule = scratch.join("rule.yml");
		assert_eq!(
			lines[1..8],
			[
				"arg scan".to_owned(),
				"arg --config".to_owned(),
				format!("arg {}", config.display()),
				"arg --rule".to_owned(),
				format!("arg {}", rule.display()),
				"arg --stdin".to_owned(),
				"arg --json=compact".to_owned(),
			]
		);
		assert_eq!(lines[8..], ["ruleDirs: []", "id: x", "language: ts", "const a = 1"]);
		assert!(!scratch.exists(), "the throwaway folder was left behind");
	}

	#[test]
	fn command_should_report_a_missing_program() {
		let missing = AstGrepCommand::new(&["cuilo-no-such-ast-grep".to_owned()]);

		assert!(matches!(missing.rewrite("id: x", "x"), Err(MigrateError::Missing)));
	}

	#[test]
	fn command_should_refuse_a_relative_program_path() {
		let relative = AstGrepCommand::new(&["node_modules/.bin/ast-grep".to_owned()]);

		let error = relative.rewrite("id: x", "x").err().map(|error| error.to_string());

		assert!(error.is_some_and(|error| error.contains("is a relative path")));
	}

	#[test]
	fn is_identifier_should_reject_patterns() {
		assert!(is_identifier("Button_2$"));
		for name in ["a.b", "2a", "", "a b", "a(b)"] {
			assert!(!is_identifier(name), "{name}");
		}
	}
}
