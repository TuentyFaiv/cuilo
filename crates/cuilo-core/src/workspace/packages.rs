//! The version requirements a project declares for its packages, in the manifests whose versions cuilo compares:
//! `package.json` and `Cargo.toml`.

use std::collections::BTreeMap;

use serde_json::Value as Json;

use super::{Workspace, WorkspaceError};
use crate::model::{Ecosystem, RelPath};

/// The `package.json` sections that declare packages.
const NPM_SECTIONS: [&str; 4] = [
	"dependencies",
	"devDependencies",
	"peerDependencies",
	"optionalDependencies",
];

/// The `Cargo.toml` tables that declare crates.
const CARGO_TABLES: [&[&str]; 4] = [
	&["dependencies"],
	&["dev-dependencies"],
	&["build-dependencies"],
	&["workspace", "dependencies"],
];

/// Every requirement the project's manifest for `ecosystem` declares, by package name, as written: npm ranges such
/// as `^5.1.0`, Cargo requirements such as `1.40`. Empty for other ecosystems, and without the packages declared
/// with no version, such as a Cargo `path` or `git` dependency.
pub(crate) fn declared_requirements(
	workspace: &Workspace,
	ecosystem: Ecosystem,
) -> Result<BTreeMap<String, Vec<String>>, WorkspaceError> {
	let mut requirements: BTreeMap<String, Vec<String>> = BTreeMap::new();
	let mut declare = |name: &str, requirement: &str| {
		requirements
			.entry(name.to_owned())
			.or_default()
			.push(requirement.to_owned());
	};
	match ecosystem {
		Ecosystem::Npm => {
			let package = read(workspace, "package.json")?
				.and_then(|text| serde_json::from_str::<Json>(&text).ok())
				.unwrap_or_default();
			for section in NPM_SECTIONS
				.iter()
				.filter_map(|section| package.get(section)?.as_object())
			{
				for (name, range) in section {
					if let Some(range) = range.as_str() {
						declare(name, range);
					}
				}
			}
		}
		Ecosystem::Cargo => {
			let manifest = read(workspace, "Cargo.toml")?
				.and_then(|text| toml::from_str::<toml::Table>(&text).ok())
				.unwrap_or_default();
			for table in CARGO_TABLES.iter().filter_map(|path| table_at(&manifest, path)) {
				for (key, dependency) in table {
					let (name, version) = match dependency {
						toml::Value::String(version) => (key.as_str(), Some(version.as_str())),
						toml::Value::Table(fields) => (
							fields.get("package").and_then(toml::Value::as_str).unwrap_or(key),
							fields.get("version").and_then(toml::Value::as_str),
						),
						_ => continue,
					};
					if let Some(version) = version {
						declare(name, version);
					}
				}
			}
		}
		_ => {}
	}
	Ok(requirements)
}

fn read(workspace: &Workspace, path: &'static str) -> Result<Option<String>, WorkspaceError> {
	Ok(
		workspace
			.read(&RelPath::constant(path))?
			.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
	)
}

/// The table at `path` in `manifest`, e.g. `workspace.dependencies`.
fn table_at<'a>(manifest: &'a toml::Table, path: &[&str]) -> Option<&'a toml::Table> {
	path.iter().try_fold(manifest, |table, key| table.get(*key)?.as_table())
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::workspace::MemoryFs;

	fn requirements(path: &str, text: &str, ecosystem: Ecosystem) -> BTreeMap<String, Vec<String>> {
		let fs = MemoryFs::new();
		fs.insert(&RelPath::new(path).unwrap(), text.as_bytes());
		declared_requirements(&Workspace::new(Arc::new(fs)), ecosystem).unwrap()
	}

	#[test]
	fn npm_requirements_should_come_from_every_section() {
		let found = requirements(
			"package.json",
			r#"{"dependencies": {"zod": "^4.1.0"}, "devDependencies": {"vitest": "^5.1.0", "zod": "4.2.0"}}"#,
			Ecosystem::Npm,
		);

		assert_eq!(found["zod"], ["^4.1.0", "4.2.0"]);
		assert_eq!(found["vitest"], ["^5.1.0"]);
	}

	#[test]
	fn cargo_requirements_should_follow_renames_and_skip_crates_without_a_version() {
		let found = requirements(
			"Cargo.toml",
			"[dependencies]\ntokio = { version = \"1.40\", features = [\"macros\"] }\nserde = \"1\"\n\
			 json = { package = \"serde_json\", version = \"1.0\" }\nlocal = { path = \"../local\" }\n\
			 [workspace.dependencies]\nuuid = \"1.10\"\n",
			Ecosystem::Cargo,
		);

		assert_eq!(found["tokio"], ["1.40"]);
		assert_eq!(found["serde"], ["1"]);
		assert_eq!(found["serde_json"], ["1.0"]);
		assert_eq!(found["uuid"], ["1.10"]);
		assert!(!found.contains_key("local") && !found.contains_key("json"));
	}

	#[test]
	fn other_ecosystems_should_declare_no_requirements() {
		assert!(
			requirements(
				"go.mod",
				"module x\n\nrequire github.com/google/uuid v1.6.0\n",
				Ecosystem::Go
			)
			.is_empty()
		);
	}
}
