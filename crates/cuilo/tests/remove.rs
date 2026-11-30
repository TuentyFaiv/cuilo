//! `cuilo remove` end to end, on a copy of the Hono fixture.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use cuilo_core::brand;
use cuilo_core::workspace::Lockfile;
use cuilo_packs::revocations::TEST_OFFLINE_VAR;
use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::contains;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const ENTRY: &str = "src/index.ts";
const RESOURCE: [&str; 4] = [
	"src/modules/blog-posts/blog-post.model.ts",
	"src/modules/blog-posts/blog-post.repository.ts",
	"src/modules/blog-posts/blog-post.routes.ts",
	"src/modules/blog-posts/blog-post.service.ts",
];
const ERROR: [&str; 2] = ["src/shared/error-handler.ts", "src/shared/errors.ts"];

/// A copy of `fixtures/stacks/hono` with an isolated user config and pack cache.
fn hono() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/stacks/hono");
	let dir = tempfile::tempdir()?;
	copy(&fixture, dir.path())?;
	fs::create_dir(dir.path().join(".home"))?;
	Ok(dir)
}

fn copy(from: &Path, to: &Path) -> TestResult {
	for entry in fs::read_dir(from)? {
		let path = entry?.path();
		let target = to.join(path.file_name().ok_or("no file name")?);
		if path.is_dir() {
			fs::create_dir_all(&target)?;
			copy(&path, &target)?;
		} else {
			fs::copy(&path, &target)?;
		}
	}
	Ok(())
}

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

/// Every file of the project but `.cuilo/` and `.home/`, with its contents.
fn tree(root: &Path) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
	let mut files = BTreeMap::new();
	let mut pending: Vec<PathBuf> = vec![root.to_path_buf()];
	while let Some(dir) = pending.pop() {
		for entry in fs::read_dir(dir)? {
			let path = entry?.path();
			let relative = path.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
			if relative.starts_with(".cuilo") || relative.starts_with(".home") {
				continue;
			}
			if path.is_dir() {
				pending.push(path);
			} else {
				files.insert(relative, fs::read_to_string(&path)?);
			}
		}
	}
	Ok(files)
}

fn pieces(root: &Path) -> Result<Vec<String>, Box<dyn Error>> {
	let lock = Lockfile::parse(&fs::read_to_string(root.join("cuilo.lock"))?)?;
	Ok(
		lock
			.instances
			.iter()
			.map(|instance| format!("{}/{}", instance.pack, instance.piece))
			.collect(),
	)
}

/// The Hono fixture with `backend/resource blog-post` added and wired, which adds and wires `backend/error` first.
fn with_resource() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = hono()?;
	in_project(&dir)?
		.args(["add", "backend/resource", "blog-post", "--wire", "--yes", "--no-input"])
		.assert()
		.success();
	assert_eq!(pieces(dir.path())?, ["backend/error", "backend/resource"]);
	Ok(dir)
}

#[test]
fn remove_should_take_out_a_resource_keep_the_error_piece_it_added_and_undo() -> TestResult {
	let dir = with_resource()?;
	let added = tree(dir.path())?;
	let entry = fs::read_to_string(dir.path().join(ENTRY))?;
	assert!(entry.contains("app.route(\"/blog-posts\"") && entry.contains("app.onError(errorHandler);"));

	in_project(&dir)?
		.args(["remove", "backend/error"])
		.assert()
		.code(1)
		.stderr(contains("requires `backend/error`").and(contains("--with-dependents")));
	in_project(&dir)?
		.args(["remove", "resource", "BlogPost", "--yes"])
		.assert()
		.success()
		.stdout(
			contains("remove backend/resource blog-post\n")
				.and(contains("modify  src/index.ts"))
				.and(contains("delete  src/modules/blog-posts/blog-post.routes.ts"))
				.and(contains("Nothing requires `backend/error`"))
				.and(contains("Applied transaction 2")),
		);

	for path in RESOURCE {
		assert!(!dir.path().join(path).exists(), "{path}");
	}
	assert!(!dir.path().join("src/modules").exists(), "the emptied folders go too");
	for path in ERROR {
		assert_eq!(fs::read_to_string(dir.path().join(path))?, added[path], "{path}");
	}
	let entry = fs::read_to_string(dir.path().join(ENTRY))?;
	assert!(
		!entry.contains("blog-post") && !entry.contains("app.route(") && entry.contains("app.onError(errorHandler);"),
		"{entry}"
	);
	assert_eq!(pieces(dir.path())?, ["backend/error"]);

	in_project(&dir)?.arg("undo").assert().success();
	assert_eq!(tree(dir.path())?, added);
	assert_eq!(pieces(dir.path())?, ["backend/error", "backend/resource"]);
	Ok(())
}

#[test]
fn remove_with_dependents_should_take_out_both_pieces_and_restore_the_fixture() -> TestResult {
	let fixture = tree(hono()?.path())?;
	let dir = with_resource()?;
	fs::write(dir.path().join("package.json"), {
		let mut package: Value = serde_json::from_str(&fs::read_to_string(dir.path().join("package.json"))?)?;
		package["dependencies"]["zod"] = "^4.1".into();
		serde_json::to_string_pretty(&package)? + "\n"
	})?;

	in_project(&dir)?
		.args(["remove", "backend/error", "--with-dependents", "--yes"])
		.assert()
		.success()
		.stdout(
			contains("remove backend/error (with backend/resource blog-post)")
				.and(contains("Remove `zod` from package.json if nothing else uses it")),
		);

	let mut left = tree(dir.path())?;
	assert!(left.remove("cuilo.lock").is_some_and(|lock| !lock.contains("[[pack]]")));
	left.remove("package.json");
	let mut expected = fixture;
	expected.remove("package.json");
	assert_eq!(left, expected);
	Ok(())
}

#[test]
fn remove_dry_run_should_print_the_plan_as_json_and_change_nothing() -> TestResult {
	let dir = with_resource()?;
	fs::write(dir.path().join(ERROR[1]), "// mine\n")?;
	let before = tree(dir.path())?;

	let output = in_project(&dir)?
		.args(["--json", "remove", "--pack", "backend", "--dry-run"])
		.output()?;

	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	let value: Value = serde_json::from_slice(&output.stdout)?;
	let plan = &value["plan"];
	assert_eq!(value["applied"], Value::Null);
	assert_eq!(
		plan["summary"],
		"remove backend/error (with backend/resource blog-post)"
	);
	assert_eq!(plan["removed"].as_array().map(Vec::len), Some(2));
	assert_eq!(
		plan["kept"],
		serde_json::json!([{
			"path": ERROR[1],
			"kind": "file",
			"reason": "you edited it, so it stays and cuilo stops tracking it"
		}])
	);
	let actions: Vec<String> = plan["changes"]
		.as_array()
		.ok_or("no changes")?
		.iter()
		.map(|change| {
			format!(
				"{} {}",
				change["action"].as_str().unwrap_or_default(),
				change["path"].as_str().unwrap_or_default()
			)
		})
		.collect();
	assert!(actions.contains(&format!("modify {ENTRY}")), "{actions:?}");
	assert!(actions.contains(&format!("delete {}", ERROR[0])), "{actions:?}");
	assert!(!actions.iter().any(|action| action.ends_with(ERROR[1])), "{actions:?}");
	assert!(
		plan["notes"][0]["message"]
			.as_str()
			.is_some_and(|note| note.contains("cuilo.lock drops it"))
	);
	assert_eq!(tree(dir.path())?, before);
	Ok(())
}

#[test]
fn remove_should_name_the_dependents_in_json_and_need_a_target() -> TestResult {
	let dir = with_resource()?;

	let output = in_project(&dir)?.args(["--json", "remove", "error"]).output()?;
	assert_eq!(output.status.code(), Some(1));
	let value: Value = serde_json::from_slice(&output.stdout)?;
	assert!(
		value["dependents"][0]["instance"]
			.as_str()
			.is_some_and(|instance| instance.starts_with("`backend/resource blog-post` (resource-")),
		"{value}"
	);
	in_project(&dir)?.arg("remove").assert().code(2);
	in_project(&dir)?
		.args(["remove", "error", "--pack", "backend"])
		.assert()
		.code(2);
	in_project(&dir)?
		.args(["remove", "resource", "blog-post"])
		.assert()
		.code(2)
		.stderr(contains("--yes"));
	assert_eq!(pieces(dir.path())?, ["backend/error", "backend/resource"]);
	Ok(())
}

#[test]
fn remove_should_rebuild_the_regions_in_a_fresh_clone_without_the_cuilo_folder() -> TestResult {
	let fixture = tree(hono()?.path())?;
	let dir = with_resource()?;
	fs::remove_dir_all(dir.path().join(".cuilo"))?;

	in_project(&dir)?
		.args(["remove", "--pack", "backend", "--yes"])
		.assert()
		.success()
		.stdout(contains("Kept:").not());

	assert_eq!(fs::read_to_string(dir.path().join(ENTRY))?, fixture[ENTRY]);
	assert!(!dir.path().join("src/shared").exists() && !dir.path().join("src/modules").exists());
	Ok(())
}

#[test]
fn remove_should_keep_the_files_of_a_piece_whose_edited_lines_stay() -> TestResult {
	let dir = hono()?;
	in_project(&dir)?
		.args(["add", "backend/error", "--wire", "--yes", "--no-input"])
		.assert()
		.success();
	let entry = fs::read_to_string(dir.path().join(ENTRY))?;
	let edited = entry.replace(
		"app.onError(errorHandler);",
		"app.onError((error, c) => errorHandler(error, c));",
	);
	assert_ne!(edited, entry);
	fs::write(dir.path().join(ENTRY), &edited)?;
	let handler = fs::read_to_string(dir.path().join(ERROR[0]))?;

	let output = in_project(&dir)?
		.args(["--json", "remove", "backend/error", "--yes"])
		.output()?;

	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	let value: Value = serde_json::from_slice(&output.stdout)?;
	let kept = value["plan"]["kept"].as_array().ok_or("no kept")?;
	assert!(
		kept.iter().any(|kept| {
			kept["path"] == ERROR[0]
				&& kept["kind"] == "file"
				&& kept["reason"]
					.as_str()
					.is_some_and(|reason| reason.starts_with("kept because `src/index.ts` keeps this piece's edited lines"))
		}),
		"{kept:?}"
	);
	assert_eq!(fs::read_to_string(dir.path().join(ERROR[0]))?, handler);
	assert_eq!(fs::read_to_string(dir.path().join(ENTRY))?, edited);
	assert_eq!(pieces(dir.path())?.len(), 0);
	Ok(())
}
