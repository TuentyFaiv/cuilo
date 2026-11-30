//! Team policies over MCP: planning shows what the policy blocks, and nothing applies, verifies or loads past it.

use std::error::Error;
use std::fs;
use std::path::Path;

use cuilo_core::UserConfig;
use cuilo_mcp::Access;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const BLOCKED: &str = "pack `ui` comes from `official:ui`, which `packs.sources` in `cuilo.policy.toml` does not allow";

fn session(root: &Path, access: Access, requests: &[Value]) -> Result<Vec<Value>, Box<dyn Error>> {
	let input = requests.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
	let mut output = Vec::new();
	cuilo_mcp::serve(root, UserConfig::default(), access, input.as_bytes(), &mut output)?;
	Ok(
		String::from_utf8(output)?
			.lines()
			.map(serde_json::from_str)
			.collect::<Result<_, _>>()?,
	)
}

fn call(id: u64, tool: &str, arguments: &Value) -> Value {
	json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": tool, "arguments": arguments } })
}

fn text(reply: &Value) -> &str {
	reply["result"]["content"][0]["text"].as_str().unwrap_or_default()
}

/// A Svelte project whose policy allows only packs from `gh:acme/…`.
fn project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
	fs::write(
		dir.path().join("package.json"),
		r#"{"devDependencies": {"svelte": "5", "@sveltejs/kit": "2", "typescript": "6"}}"#,
	)?;
	fs::write(
		dir.path().join("cuilo.policy.toml"),
		"schema_version = 1\n[packs]\nsources = [\"gh:acme/*\"]\n",
	)?;
	Ok(dir)
}

#[test]
fn plan_add_should_show_the_violations_and_apply_plan_should_refuse() -> TestResult {
	let dir = project()?;
	let replies = session(
		dir.path(),
		Access::Full,
		&[
			call(
				1,
				"plan_add",
				&json!({ "pack": "ui", "piece": "atom", "inputs": { "name": "Button" } }),
			),
			call(2, "verify_plan", &json!({ "plan": 1 })),
			call(3, "apply_plan", &json!({ "plan": 1 })),
		],
	)?;

	let report = &replies[0]["result"]["structuredContent"]["report"];
	assert_eq!(replies[0]["result"]["isError"], false);
	assert_eq!(report["violations"][0]["rule"], "packs.sources");
	assert_eq!(report["violations"][0]["message"], BLOCKED);
	assert!(report["changes"].as_array().is_some_and(|changes| !changes.is_empty()));
	for reply in &replies[1..] {
		assert_eq!(reply["result"]["isError"], true);
		assert!(
			text(reply).starts_with(&format!("the team policy blocks this: {BLOCKED}\n")),
			"{}",
			text(reply)
		);
		assert!(text(reply).contains("\"violations\""), "{}", text(reply));
	}
	assert!(!dir.path().join("src").exists());
	assert!(!dir.path().join("cuilo.lock").exists());
	Ok(())
}

#[test]
fn read_only_planning_should_show_the_violations_too() -> TestResult {
	let dir = project()?;
	let replies = session(
		dir.path(),
		Access::ReadOnly,
		&[call(
			1,
			"plan_add",
			&json!({ "pack": "ui", "piece": "atom", "inputs": { "name": "Button" } }),
		)],
	)?;

	assert_eq!(
		replies[0]["result"]["structuredContent"]["report"]["violations"][0]["message"],
		BLOCKED
	);
	Ok(())
}

#[test]
fn add_pack_should_refuse_a_pack_the_policy_blocks() -> TestResult {
	let dir = project()?;
	fs::create_dir_all(dir.path().join("packs/mine/pieces/card/files"))?;
	fs::write(
		dir.path().join("packs/mine/pack.toml"),
		"schema_version = 1\nname = \"mine\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/**\"]\n",
	)?;
	fs::write(
		dir.path().join("packs/mine/pieces/card/piece.toml"),
		"schema_version = 1\nname = \"card\"\ntarget = \"src\"\n",
	)?;
	fs::write(
		dir.path().join("packs/mine/pieces/card/files/card.ts"),
		"export const card = 1;\n",
	)?;

	let replies = session(
		dir.path(),
		Access::Full,
		&[
			call(1, "add_pack", &json!({ "source": "./packs/mine" })),
			call(2, "add_pack", &json!({ "source": "gh:evil/packs@v1.0.0" })),
		],
	)?;

	assert_eq!(replies[0]["result"]["isError"], true);
	assert!(
		text(&replies[0]).starts_with(
			"the team policy blocks this: pack `mine` comes from `path:packs/mine`, which `packs.sources` in `cuilo.policy.toml` does not allow"
		),
		"{}",
		text(&replies[0])
	);
	assert!(
		text(&replies[1]).starts_with(
			"the team policy blocks this: `gh:evil/packs@v1.0.0` is not a source that `packs.sources` in `cuilo.policy.toml` allows, so cuilo did not download it"
		),
		"{}",
		text(&replies[1])
	);
	Ok(())
}
