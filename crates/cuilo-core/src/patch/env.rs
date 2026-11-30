//! Adds variables to an env example file such as `.env.example`, keeping the ones it already sets; never a file
//! that may hold secrets, such as `.env` or `.env.local`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use crate::model::RelPath;
use crate::patch::{Patch, PatchError, Patched, Patcher, line_ending};

/// Endings of the file names env patches may edit.
const EXAMPLE_ENDINGS: [&str; 4] = [".example", ".sample", ".template", ".dist"];

/// The built-in env example patcher.
#[derive(Clone, Copy, Debug, Default)]
pub struct EnvPatcher;

impl Patcher for EnvPatcher {
	fn apply(&self, text: &str, patch: &Patch) -> Result<Patched, PatchError> {
		let Patch::Env { file, vars } = patch else {
			return Err(PatchError::Invalid(
				"env patcher received another patch kind".to_owned(),
			));
		};
		check(file, vars)?;
		let set = names(text);
		let ending = line_ending(text);
		let lines =
			vars
				.iter()
				.filter(|(name, _)| !set.contains(name.as_str()))
				.fold(String::new(), |mut lines, (name, value)| {
					let _ = write!(lines, "{name}={}{ending}", quoted(value));
					lines
				});
		if lines.is_empty() {
			return Ok(Patched::AlreadyApplied {
				inserted: setting(text, vars),
			});
		}
		let lead = if text.is_empty() || text.ends_with('\n') {
			""
		} else {
			ending
		};
		let inserted = format!("{lead}{lines}");
		Ok(Patched::Changed {
			text: format!("{text}{inserted}"),
			inserted,
		})
	}

	fn kept(&self, text: &str, patch: &Patch) -> Vec<String> {
		let Patch::Env { vars, .. } = patch else {
			return Vec::new();
		};
		let set = names(text);
		vars
			.keys()
			.filter(|name| set.contains(name.as_str()))
			.cloned()
			.collect()
	}
}

/// The variables `text` sets, as `NAME=…` or `export NAME=…`; commented lines don't count.
fn names(text: &str) -> BTreeSet<&str> {
	text.lines().filter_map(name_set).collect()
}

/// The lines of `text` that set one of `vars`, line breaks included.
fn setting(text: &str, vars: &BTreeMap<String, String>) -> String {
	text
		.split_inclusive('\n')
		.filter(|line| name_set(line).is_some_and(|name| vars.contains_key(name)))
		.collect()
}

/// The variable `line` sets, as `NAME=…` or `export NAME=…`.
fn name_set(line: &str) -> Option<&str> {
	let line = line.trim_start();
	let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
	let (name, _) = line.split_once('=')?;
	let name = name.trim_end();
	is_name(name).then_some(name)
}

/// `value` bare when it is plain, else in single quotes, else in double quotes with `\` and `"` escaped.
fn quoted(value: &str) -> String {
	let plain = value
		.chars()
		.all(|c| c.is_ascii_alphanumeric() || "_-./:@%+,=".contains(c));
	if plain {
		value.to_owned()
	} else if !value.contains('\'') {
		format!("'{value}'")
	} else {
		format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
	}
}

fn is_name(name: &str) -> bool {
	name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
		&& name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Refuses files that may hold secrets, and names and values that could break the file.
fn check(file: &RelPath, vars: &BTreeMap<String, String>) -> Result<(), PatchError> {
	let name = file
		.as_str()
		.rsplit('/')
		.next()
		.unwrap_or_default()
		.to_ascii_lowercase();
	if !EXAMPLE_ENDINGS.iter().any(|ending| name.ends_with(ending)) {
		return Err(PatchError::Invalid(format!(
			"env patches edit only example files such as `.env.example`, never `{file}`, which may hold secrets"
		)));
	}
	for (name, value) in vars {
		if !is_name(name) {
			return Err(PatchError::Invalid(format!(
				"invalid environment variable name `{name}`"
			)));
		}
		if value.contains(['\n', '\r', '\0']) {
			return Err(PatchError::Invalid(format!(
				"the value of `{name}` spans more than one line"
			)));
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn patch(file: &str, vars: &[(&str, &str)]) -> Patch {
		Patch::Env {
			file: RelPath::new(file).unwrap(),
			vars: vars
				.iter()
				.map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
				.collect(),
		}
	}

	#[test]
	fn apply_should_add_missing_variables_and_keep_existing_ones() {
		let text = "# Database\nexport DATABASE_URL=postgres://me\nAPI_KEY = secret";
		let patch = patch(
			".env.example",
			&[
				("API_KEY", "x"),
				("APP_URL", "http://localhost:3000"),
				("GREETING", "hi there"),
			],
		);

		assert_eq!(
			EnvPatcher.apply(text, &patch).unwrap(),
			Patched::Changed {
				text: format!("{text}\nAPP_URL=http://localhost:3000\nGREETING='hi there'\n"),
				inserted: "\nAPP_URL=http://localhost:3000\nGREETING='hi there'\n".to_owned(),
			}
		);
		assert_eq!(EnvPatcher.kept(text, &patch), ["API_KEY"]);
	}

	#[test]
	fn apply_should_report_the_lines_already_there_and_ignore_commented_lines() {
		let patch = patch("apps/web/.env.sample", &[("A", "1")]);

		assert_eq!(
			EnvPatcher.apply("B=1\nexport A=2\nC=3", &patch).unwrap(),
			Patched::AlreadyApplied {
				inserted: "export A=2\n".to_owned()
			}
		);
		assert!(matches!(
			EnvPatcher.apply("# A=1\n", &patch).unwrap(),
			Patched::Changed { inserted, .. } if inserted == "A=1\n"
		));
	}

	#[test]
	fn apply_should_refuse_files_that_may_hold_secrets() {
		for file in [".env", ".env.local", "config/.env.production"] {
			assert!(EnvPatcher.apply("", &patch(file, &[("A", "1")])).is_err(), "{file}");
		}
	}

	#[test]
	fn apply_should_refuse_names_and_values_that_break_the_file() {
		for vars in [[("A B", "1")], [("1A", "1")], [("A", "1\nB=2")]] {
			assert!(EnvPatcher.apply("", &patch(".env.example", &vars)).is_err(), "{vars:?}");
		}
	}

	#[test]
	fn quoted_should_escape_values_with_both_quotes() {
		assert_eq!(quoted(r#"it's "x""#), r#""it's \"x\"""#);
		assert_eq!(quoted(""), "");
	}
}
