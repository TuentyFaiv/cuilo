//! Black-box tests for packs that require other packs: `pack add`, `add` with a piece of a required pack, the
//! lockfile, and the refusals.

use std::error::Error;

use assert_cmd::Command;
use cuilo_core::brand;
use cuilo_packs::revocations::TEST_OFFLINE_VAR;
use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::contains;

type TestResult = Result<(), Box<dyn Error>>;

fn in_project(dir: &tempfile::TempDir) -> Result<Command, Box<dyn Error>> {
	let mut command = Command::cargo_bin(brand::BINARY_NAME)?;
	command
		.current_dir(dir.path())
		.env("CUILO_CONFIG_DIR", dir.path().join(".home/config"))
		.env("CUILO_CACHE_DIR", dir.path().join(".home/cache"))
		.env(TEST_OFFLINE_VAR, "1")
		.env("NO_COLOR", "1")
		.env_remove("LC_ALL")
		.env_remove("LC_MESSAGES")
		.env_remove("LANG");
	Ok(command)
}

fn write(dir: &tempfile::TempDir, files: &[(&str, &str)]) -> TestResult {
	for (path, text) in files {
		let file = dir.path().join(path);
		std::fs::create_dir_all(file.parent().ok_or("no parent folder")?)?;
		std::fs::write(file, text)?;
	}
	Ok(())
}

/// The `acme-base` pack at `version` in the folder `dir`, with a `button` piece in `src/base`.
fn base(dir: &str, version: &str) -> Vec<(String, String)> {
	vec![
		(
			format!("{dir}/pack.toml"),
			format!(
				"schema_version = 1\nname = \"acme-base\"\nversion = \"{version}\"\n[permissions]\nwrite = [\"src/base/**\"]\n"
			),
		),
		(
			format!("{dir}/pieces/button/piece.toml"),
			"schema_version = 1\nname = \"button\"\ntarget = \"src/base\"\n".to_owned(),
		),
		(
			format!("{dir}/pieces/button/files/button.ts"),
			format!("export const button = \"{version}\";\n"),
		),
	]
}

/// A project whose local `app` pack requires `@acme/base` ^1.2, and whose `@acme` namespace is its `vendor`
/// folder, which holds `acme-base` 1.3.0.
fn project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	std::fs::create_dir(dir.path().join(".home"))?;
	write(
		&dir,
		&[
			("cuilo.json", r#"{"sources": {"@acme": "./vendor"}}"#),
			(
				"packs/app/pack.toml",
				"schema_version = 1\nname = \"app\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/app/**\"]\n[requires]\n\"@acme/base\" = \"^1.2\"\n",
			),
			(
				"packs/app/pieces/card/piece.toml",
				"schema_version = 1\nname = \"card\"\ntarget = \"src/app\"\nrequires = [\"@acme/base/button\"]\n[inputs.name]\ntype = \"string\"\nexample = \"MyCard\"\n",
			),
			(
				"packs/app/pieces/card/files/my-card.ts",
				"import { button } from \"../base/button\";\nexport const myCard = button;\n",
			),
		],
	)?;
	let base = base("vendor/packs/base", "1.3.0");
	let borrowed: Vec<(&str, &str)> = base.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
	write(&dir, &borrowed)?;
	Ok(dir)
}

#[test]
fn pack_add_then_add_should_bring_the_required_piece_from_the_required_pack() -> TestResult {
	let dir = project()?;

	in_project(&dir)?
		.args(["pack", "add", "./packs/app"])
		.assert()
		.success()
		.stdout(
			contains("Loaded app 1.0.0 from path:./packs/app (not signed by a trusted key)\nRequires:\n").and(contains(
				"  app requires @acme/base ^1.2: acme-base 1.3.0 from @acme/base (not signed by a trusted key)\n",
			)),
		);
	in_project(&dir)?
		.args(["add", "app/card", "Profile", "--from", "./packs/app", "--yes"])
		.assert()
		.success()
		.stdout(
			contains("add app/card (with acme-base/button)")
				.and(contains("create  src/base/button.ts"))
				.and(contains("create  src/app/profile.ts"))
				.and(contains(
					"cuilo.lock: pins `acme-base` 1.3.0 from `@acme/base`, which `app 1.0.0` (^1.2) requires",
				)),
		);
	let lock = std::fs::read_to_string(dir.path().join("cuilo.lock"))?;
	in_project(&dir)?
		.args(["add", "app/card", "Settings", "--yes"])
		.assert()
		.success()
		.stdout(contains("add app/card\n").and(contains("src/base/button.ts").not()));

	assert_eq!(
		std::fs::read_to_string(dir.path().join("src/base/button.ts"))?,
		"export const button = \"1.3.0\";\n"
	);
	assert!(
		lock.contains("name = \"acme-base\"\nversion = \"1.3.0\"\nsource = \"@acme/base\"\n"),
		"{lock}"
	);
	assert!(
		lock.contains("[[pack.requires]]\nsource = \"@acme/base\"\nrange = \"^1.2\"\nname = \"acme-base\"\n"),
		"{lock}"
	);
	assert!(dir.path().join("src/app/settings.ts").is_file());
	Ok(())
}

#[test]
fn a_pack_whose_range_the_project_cannot_meet_should_name_both_packs_and_ranges() -> TestResult {
	let dir = project()?;
	write(
		&dir,
		&[
			(
				"packs/tools/pack.toml",
				"schema_version = 1\nname = \"tools\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/tools/**\"]\n[requires]\n\"@acme/base\" = \"^2\"\n",
			),
			(
				"packs/tools/pieces/tool/piece.toml",
				"schema_version = 1\nname = \"tool\"\ntarget = \"src/tools\"\n",
			),
			("packs/tools/pieces/tool/files/tool.ts", "export const tool = 1;\n"),
		],
	)?;
	in_project(&dir)?
		.args(["add", "app/card", "Profile", "--from", "./packs/app", "--yes"])
		.assert()
		.success();

	in_project(&dir)?
		.args(["add", "tools/tool", "--from", "./packs/tools", "--dry-run"])
		.assert()
		.failure()
		.stderr(contains(
			"error: `tools 1.0.0` requires `@acme/base` ^2 and `app 1.0.0` requires it ^1.2, but `@acme/base` offers only 1.3.0, the one version at `path:./vendor`",
		));
	Ok(())
}

#[test]
fn update_should_refuse_a_version_outside_a_dependent_s_range() -> TestResult {
	let dir = project()?;
	let next = base("other/base", "2.0.0");
	let borrowed: Vec<(&str, &str)> = next.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
	write(&dir, &borrowed)?;
	in_project(&dir)?
		.args(["add", "app/card", "Profile", "--from", "./packs/app", "--yes"])
		.assert()
		.success();

	in_project(&dir)?
		.args(["update", "acme-base", "--from", "./other/base", "--dry-run"])
		.assert()
		.failure()
		.stderr(contains(
			"cannot move `acme-base` to 2.0.0: `app 1.0.0` requires `@acme/base` ^1.2; keep `acme-base` within ^1.2, or first update `app 1.0.0` to a version that accepts 2.0.0",
		));
	assert_eq!(
		std::fs::read_to_string(dir.path().join("src/base/button.ts"))?,
		"export const button = \"1.3.0\";\n"
	);
	Ok(())
}
