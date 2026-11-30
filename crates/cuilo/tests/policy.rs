//! Black-box tests for team policies: `add` shows what a policy blocks and refuses to apply it, `pack add` refuses a
//! pack the policy blocks, and an org policy in the cache applies without the network.

use std::error::Error;
use std::fs;

use assert_cmd::Command;
use cuilo_core::brand;
use cuilo_core::model::Digest;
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
		.env("CUILO_UPDATES", "off")
		.env("NO_COLOR", "1")
		.env_remove("LC_ALL")
		.env_remove("LC_MESSAGES")
		.env_remove("LANG");
	Ok(command)
}

/// A Svelte project with `policy` as its `cuilo.policy.toml`.
fn svelte_project(policy: &str) -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
	fs::create_dir_all(dir.path().join(".home"))?;
	fs::write(
		dir.path().join("package.json"),
		r#"{"devDependencies": {"svelte": "5", "@sveltejs/kit": "2", "typescript": "6"}}"#,
	)?;
	fs::write(dir.path().join("cuilo.policy.toml"), policy)?;
	Ok(dir)
}

const ONLY_ACME: &str = "schema_version = 1\n[packs]\nsources = [\"gh:acme/*\"]\n";
const OFFICIAL_BLOCKED: &str =
	"pack `ui` comes from `official:ui`, which `packs.sources` in `cuilo.policy.toml` does not allow";

#[test]
fn add_should_show_what_the_policy_blocks_and_never_apply_it() -> TestResult {
	let dir = svelte_project(ONLY_ACME)?;

	in_project(&dir)?
		.args(["add", "ui/atom", "Button", "--dry-run"])
		.assert()
		.code(3)
		.stdout(contains("add ui/atom").and(contains(format!("Blocked by the team policy:\n  {OFFICIAL_BLOCKED}\n"))))
		.stderr(contains(
			"Nothing was changed: the team policy in cuilo.policy.toml blocks this plan, and no flag overrides it.",
		));
	in_project(&dir)?
		.args(["add", "ui/atom", "Button", "--yes", "--force"])
		.assert()
		.code(3)
		.stdout(contains(OFFICIAL_BLOCKED));

	assert!(!dir.path().join("src").exists());
	assert!(!dir.path().join("cuilo.lock").exists());
	Ok(())
}

#[test]
fn add_with_json_should_report_the_violations_with_the_plan() -> TestResult {
	let dir = svelte_project(ONLY_ACME)?;

	let output = in_project(&dir)?
		.args(["--json", "add", "ui/atom", "Button", "--dry-run"])
		.output()?;
	let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;

	assert_eq!(output.status.code(), Some(3));
	assert_eq!(report["error"], "the team policy in cuilo.policy.toml blocks this plan");
	assert_eq!(report["applied"], serde_json::Value::Null);
	assert_eq!(
		report["plan"]["violations"],
		serde_json::json!([{
			"rule": "packs.sources",
			"policy": "cuilo.policy.toml",
			"pack": "ui",
			"message": OFFICIAL_BLOCKED,
		}])
	);
	assert!(
		report["plan"]["changes"]
			.as_array()
			.is_some_and(|changes| !changes.is_empty())
	);
	Ok(())
}

#[test]
fn pack_add_should_refuse_a_pack_the_policy_blocks() -> TestResult {
	let dir = svelte_project("schema_version = 1\n[packs]\nlicenses = [\"MIT\"]\nsources = [\"path:./packs/*\"]\n")?;
	for (path, text) in [
		(
			"packs/mine/pack.toml",
			"schema_version = 1\nname = \"mine\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/**\"]\n",
		),
		(
			"packs/mine/pieces/card/piece.toml",
			"schema_version = 1\nname = \"card\"\ntarget = \"src\"\n",
		),
		("packs/mine/pieces/card/files/card.ts", "export const card = 1;\n"),
	] {
		let file = dir.path().join(path);
		fs::create_dir_all(file.parent().ok_or("no parent folder")?)?;
		fs::write(file, text)?;
	}
	let unlicensed = "pack `mine` names no `license` in its `pack.toml`, and `packs.licenses` in `cuilo.policy.toml` allows only the licenses it lists";

	in_project(&dir)?
		.args(["pack", "add", "./packs/mine"])
		.assert()
		.code(3)
		.stderr(contains(format!("Blocked by the team policy:\n  {unlicensed}\n")));
	let output = in_project(&dir)?
		.args(["--json", "pack", "add", "./packs/mine"])
		.output()?;
	let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
	assert_eq!(output.status.code(), Some(3));
	assert_eq!(report["error"], "the team policy blocks this");
	assert_eq!(report["violations"][0]["rule"], "packs.licenses");
	assert_eq!(report["violations"][0]["message"], unlicensed);
	in_project(&dir)?
		.args(["pack", "add", "gh:acme/packs@v1.0.0"])
		.assert()
		.code(3)
		.stderr(contains(
			"`gh:acme/packs@v1.0.0` is not a source that `packs.sources` in `cuilo.policy.toml` allows, so cuilo did not download it",
		));
	Ok(())
}

#[test]
fn an_invalid_policy_should_stop_add_with_its_line() -> TestResult {
	let dir = svelte_project("schema_version = 1\n[packs]\nreviewed_only = \"yes\"\n")?;

	in_project(&dir)?
		.args(["add", "ui/atom", "Button", "--dry-run"])
		.assert()
		.code(1)
		.stderr(contains(
			"error: `cuilo.policy.toml`: line 3: invalid type: string \"yes\", expected a boolean",
		));
	Ok(())
}

#[test]
fn reviewed_only_should_let_official_packs_plan_and_block_a_local_pack() -> TestResult {
	let dir = svelte_project("schema_version = 1\n[packs]\nreviewed_only = true\n")?;
	fs::create_dir_all(dir.path().join("packs/mine/pieces/atom/files"))?;
	fs::write(
		dir.path().join("packs/mine/pack.toml"),
		"schema_version = 1\nname = \"mine\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\n",
	)?;
	fs::write(
		dir.path().join("packs/mine/pieces/atom/piece.toml"),
		"schema_version = 1\nname = \"atom\"\ntarget = \"src\"\n",
	)?;
	fs::write(dir.path().join("packs/mine/pieces/atom/files/atom.ts"), "x\n")?;

	in_project(&dir)?
		.args(["add", "ui/atom", "Button", "--dry-run"])
		.env("CUILO_DIRECTORY_URL", "/nonexistent/index.json")
		.assert()
		.success();
	in_project(&dir)?
		.args(["pack", "add", "./packs/mine"])
		.env("CUILO_DIRECTORY_URL", "/nonexistent/index.json")
		.assert()
		.code(3)
		.stderr(contains("cuilo could not read the pack directory").and(contains(
			"so it cannot tell whether pack `mine` is Reviewed, as `packs.reviewed_only` in `cuilo.policy.toml` requires",
		)));
	Ok(())
}

#[test]
fn an_org_policy_in_the_cache_should_apply_without_the_network() -> TestResult {
	let org = "schema_version = 1\n[permissions]\nwrite = [\"docs/**\"]\n";
	let url = "https://policies.acme.invalid/cuilo.policy.toml";
	let pin = Digest::of(org.as_bytes()).hex();
	let dir = svelte_project(&format!(
		"schema_version = 1\nextends = {{ url = \"{url}\", sha256 = \"{pin}\" }}\n"
	))?;
	let cache = dir.path().join(".home/cache/policies");
	fs::create_dir_all(&cache)?;
	fs::write(cache.join(format!("{pin}.toml")), org)?;

	in_project(&dir)?
		.args(["add", "ui/atom", "Button", "--dry-run"])
		.assert()
		.code(3)
		.stdout(contains(format!(
			"`permissions.write` in the org policy `{url}` does not allow"
		)));
	Ok(())
}

#[test]
fn a_project_policy_that_loosens_the_org_policy_should_stop_plans_pack_add_mcp_and_rpc() -> TestResult {
	let org = "schema_version = 1\n[permissions]\npatches = false\n";
	let url = "https://policies.acme.invalid/cuilo.policy.toml";
	let pin = Digest::of(org.as_bytes()).hex();
	let dir = svelte_project(&format!(
		"schema_version = 1\nextends = {{ url = \"{url}\", sha256 = \"{pin}\" }}\n[permissions]\npatches = true\n"
	))?;
	let cache = dir.path().join(".home/cache/policies");
	fs::create_dir_all(&cache)?;
	fs::write(cache.join(format!("{pin}.toml")), org)?;
	let loosened = format!(
		"`cuilo.policy.toml` sets `permissions.patches = true`, but the org policy `{url}` sets it to false; a project policy can only tighten the org's rules"
	);

	in_project(&dir)?
		.args(["add", "ui/atom", "Button", "--yes"])
		.assert()
		.code(1)
		.stderr(contains(format!("error: {loosened}")));
	let output = in_project(&dir)?
		.args(["--json", "add", "ui/atom", "Button", "--dry-run"])
		.output()?;
	let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
	assert_eq!(output.status.code(), Some(1));
	assert_eq!(report["error"], loosened.as_str());
	in_project(&dir)?
		.args(["pack", "add", "gh:acme/packs@v1.0.0"])
		.assert()
		.code(1)
		.stderr(contains(format!("error: {loosened}")));
	in_project(&dir)?
		.arg("mcp")
		.write_stdin(
			r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"plan_add","arguments":{"pack":"ui","piece":"atom","inputs":{"name":"Button"}}}}"#.to_owned() + "\n",
		)
		.assert()
		.success()
		.stdout(contains(r#""isError":true"#).and(contains(loosened.as_str())));
	in_project(&dir)?
		.arg("rpc")
		.write_stdin(
			r#"{"jsonrpc":"2.0","id":1,"method":"plan.create","params":{"pack":"ui","piece":"atom","inputs":{"name":"Button"}}}"#.to_owned() + "\n",
		)
		.assert()
		.success()
		.stdout(contains(r#""error""#).and(contains(loosened.as_str())));

	assert!(!dir.path().join("src").exists());
	assert!(!dir.path().join("cuilo.lock").exists());
	Ok(())
}
