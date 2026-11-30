//! Which of the packages a plan's pieces import the project still lacks, and where the version it declares cannot
//! be one the piece is written for.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use crate::model::{Dependency, Ecosystem, RelPath, compatible};
use crate::plan::{Draft, Plan};
use crate::workspace::{Workspace, WorkspaceError, declared_packages, declared_requirements, normalized_python_name};

/// What a project declares in one ecosystem's manifest.
struct Declared {
	names: BTreeSet<String>,
	requirements: BTreeMap<String, Vec<String>>,
}

/// Keeps in `plan` only the packages the project does not declare yet. A declared one is left as it is; when every
/// version it allows is outside the piece's range, where cuilo compares versions, the plan notes it instead.
pub(super) fn keep_missing(plan: &mut Plan<Draft>, workspace: &Workspace) -> Result<(), WorkspaceError> {
	let mut declared: BTreeMap<Ecosystem, Declared> = BTreeMap::new();
	for dependency in plan.take_dependencies() {
		let ecosystem = dependency.ecosystem;
		let manifest = match declared.entry(ecosystem) {
			Entry::Occupied(entry) => entry.into_mut(),
			Entry::Vacant(entry) => entry.insert(Declared {
				names: declared_packages(workspace, ecosystem)?,
				requirements: declared_requirements(workspace, ecosystem)?,
			}),
		};
		let name = match ecosystem {
			Ecosystem::Pypi => normalized_python_name(&dependency.name),
			_ => dependency.name.clone(),
		};
		if !manifest.names.contains(&name) {
			plan.depend(dependency);
			continue;
		}
		if let Some(conflict) = conflict(&dependency, manifest.requirements.get(&name)) {
			plan.note(RelPath::constant(ecosystem.manifest()), conflict);
		}
	}
	Ok(())
}

/// What to tell the user when a requirement in `declared` excludes every version `dependency` allows; `None` when
/// each may allow such a version, or cuilo cannot tell. Every section counts, since the installed version comes
/// from one of them and package managers differ on which.
fn conflict(dependency: &Dependency, declared: Option<&Vec<String>>) -> Option<String> {
	let mut excluded: Vec<&str> = Vec::new();
	for requirement in declared.into_iter().flatten() {
		if compatible(dependency.ecosystem, requirement, &dependency.version) == Some(false)
			&& !excluded.contains(&requirement.as_str())
		{
			excluded.push(requirement);
		}
	}
	(!excluded.is_empty()).then(|| {
		format!(
			"declares `{}` as `{}`, but the piece is written for `{}`; cuilo leaves it as it is, so check the generated code against your version",
			dependency.name,
			excluded.join("`, `"),
			dependency.version
		)
	})
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::model::Permissions;
	use crate::plan::{OnConflict, Rules};
	use crate::workspace::MemoryFs;

	fn dependency(ecosystem: Ecosystem, name: &str, version: &str) -> Dependency {
		Dependency {
			ecosystem,
			name: name.to_owned(),
			version: version.to_owned(),
			features: Vec::new(),
			dev: true,
			variants: Vec::new(),
			when: None,
		}
	}

	/// The plan's packages and notes once [`keep_missing`] ran in a project with `files`.
	fn kept(files: &[(&str, &str)], dependencies: Vec<Dependency>) -> (Vec<String>, Vec<String>) {
		let fs = MemoryFs::new();
		for (path, text) in files {
			fs.insert(&RelPath::new(path).unwrap(), text.as_bytes());
		}
		let workspace = Workspace::new(Arc::new(fs));
		let mut plan = Plan::new("test");
		for dependency in dependencies {
			plan.depend(dependency);
		}
		keep_missing(&mut plan, &workspace).unwrap();
		let permissions = Permissions {
			dependencies: true,
			..Permissions::default()
		};
		let rules = Rules {
			declared: &permissions,
			granted: &permissions,
			force: false,
			on_conflict: OnConflict::Refuse,
		};
		let plan = plan.validate(&workspace, &rules).unwrap();
		let names = plan
			.dependencies()
			.iter()
			.map(|dependency| dependency.name.clone())
			.collect();
		let notes = plan
			.notes()
			.iter()
			.map(|note| format!("{}: {}", note.path, note.message))
			.collect();
		(names, notes)
	}

	#[test]
	fn declared_packages_should_leave_the_plan() {
		let (names, notes) = kept(
			&[("package.json", r#"{"devDependencies": {"vitest": "^4.1.11"}}"#)],
			vec![
				dependency(Ecosystem::Npm, "vitest", "^4.0"),
				dependency(Ecosystem::Npm, "@testing-library/svelte", "^5.2"),
			],
		);

		assert_eq!(names, ["@testing-library/svelte"]);
		assert!(notes.is_empty(), "{notes:?}");
	}

	#[test]
	fn a_declared_version_outside_the_piece_s_range_should_be_noted_instead_of_installed() {
		let (names, notes) = kept(
			&[("package.json", r#"{"devDependencies": {"vitest": "^5.1.0"}}"#)],
			vec![dependency(Ecosystem::Npm, "vitest", "^4.0")],
		);

		assert_eq!(names, Vec::<String>::new());
		assert_eq!(
			notes,
			[
				"package.json: declares `vitest` as `^5.1.0`, but the piece is written for `^4.0`; cuilo leaves it as it is, so check the generated code against your version"
			]
		);
	}

	#[test]
	fn a_wide_peer_range_should_not_hide_another_section_s_conflicting_range() {
		let (names, notes) = kept(
			&[(
				"package.json",
				r#"{"peerDependencies": {"svelte": ">=4"}, "devDependencies": {"svelte": "^4.2.0"}}"#,
			)],
			vec![dependency(Ecosystem::Npm, "svelte", "^5.0")],
		);

		assert_eq!(names, Vec::<String>::new());
		assert_eq!(
			notes,
			[
				"package.json: declares `svelte` as `^4.2.0`, but the piece is written for `^5.0`; cuilo leaves it as it is, so check the generated code against your version"
			]
		);
	}

	#[test]
	fn cargo_conflicts_should_be_noted_and_unreadable_versions_trusted() {
		let manifest = "[dependencies]\nsqlx = { version = \"0.8\", features = [\"postgres\"] }\naxum = \"0.8\"\n\
		                [dev-dependencies]\ntower = { git = \"https://github.com/tower-rs/tower\" }\n";
		let (names, notes) = kept(
			&[("Cargo.toml", manifest)],
			vec![
				dependency(Ecosystem::Cargo, "sqlx", "0.9"),
				dependency(Ecosystem::Cargo, "axum", "0.8"),
				dependency(Ecosystem::Cargo, "tower", "0.5"),
				dependency(Ecosystem::Cargo, "uuid", "1.10"),
			],
		);

		assert_eq!(names, ["uuid"]);
		assert_eq!(notes.len(), 1, "{notes:?}");
		assert!(notes[0].starts_with("Cargo.toml: declares `sqlx` as `0.8`, but the piece is written for `0.9`"));
	}

	#[test]
	fn packages_declared_where_versions_are_not_compared_should_only_be_skipped() {
		let (names, notes) = kept(
			&[
				("pyproject.toml", "[project]\ndependencies = [\"httpx>=0.20\"]\n"),
				("go.mod", "module x\n\nrequire github.com/google/uuid v1.3.0\n"),
			],
			vec![
				dependency(Ecosystem::Pypi, "HTTPX", ">=0.28"),
				dependency(Ecosystem::Go, "github.com/google/uuid", "v1.6.0"),
				dependency(Ecosystem::Pypi, "pytest", ">=8"),
			],
		);

		assert_eq!(names, ["pytest"]);
		assert!(notes.is_empty(), "{notes:?}");
	}
}
