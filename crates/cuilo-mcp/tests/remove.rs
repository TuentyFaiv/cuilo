//! `plan_remove` over MCP: planning a removal, applying and undoing it, the refusal of a required piece, and
//! read-only sessions.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use cuilo_core::UserConfig;
use cuilo_mcp::Access;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const ROUTES: &str = "src/modules/blog-posts/blog-post.routes.ts";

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

/// Every file under `dir` with its contents, to show that nothing changed.
fn snapshot(dir: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>, Box<dyn Error>> {
	let mut files = BTreeMap::new();
	let mut pending = vec![dir.to_path_buf()];
	while let Some(folder) = pending.pop() {
		for entry in fs::read_dir(folder)? {
			let path = entry?.path();
			if path.is_dir() {
				pending.push(path);
			} else {
				files.insert(path.strip_prefix(dir)?.to_path_buf(), fs::read(&path)?);
			}
		}
	}
	Ok(files)
}

/// A Hono project with `backend/resource blog-post` applied, and with it `backend/error`.
fn with_resource() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	fs::write(
		dir.path().join("package.json"),
		r#"{"dependencies": {"hono": "4"}, "devDependencies": {"typescript": "6"}}"#,
	)?;
	let replies = session(
		dir.path(),
		Access::Full,
		&[
			call(
				1,
				"plan_add",
				&json!({ "pack": "backend", "piece": "resource", "inputs": { "name": "blog-post" } }),
			),
			call(2, "apply_plan", &json!({ "plan": 1 })),
		],
	)?;
	assert_eq!(replies[1]["result"]["isError"], false, "{}", text(&replies[1]));
	assert!(dir.path().join(ROUTES).is_file());
	Ok(dir)
}

#[test]
fn plan_remove_should_plan_a_removal_that_apply_plan_applies_and_undo_reverts() -> TestResult {
	let dir = with_resource()?;
	let before = snapshot(dir.path())?;

	let replies = session(
		dir.path(),
		Access::Full,
		&[
			call(1, "plan_remove", &json!({ "target": "backend/error" })),
			call(2, "plan_remove", &json!({ "target": "resource", "name": "BlogPost" })),
			call(3, "apply_plan", &json!({ "plan": 1 })),
		],
	)?;

	assert_eq!(replies[0]["result"]["isError"], true);
	assert!(
		text(&replies[0]).contains("requires `backend/error`") && text(&replies[0]).contains("\"dependents\""),
		"{}",
		text(&replies[0])
	);
	let report = &replies[1]["result"]["structuredContent"]["report"];
	assert_eq!(report["summary"], "remove backend/resource blog-post");
	assert_eq!(report["removed"].as_array().map(Vec::len), Some(1));
	assert!(
		report["changes"]
			.as_array()
			.ok_or("no changes")?
			.iter()
			.any(|change| change["path"] == ROUTES && change["action"] == "delete"),
		"{report}"
	);
	assert!(
		report["next_steps"][0]
			.as_str()
			.is_some_and(|step| step.starts_with("Nothing requires `backend/error`")),
		"{report}"
	);
	assert_eq!(replies[2]["result"]["isError"], false, "{}", text(&replies[2]));
	assert!(!dir.path().join(ROUTES).exists());

	let undone = session(dir.path(), Access::Full, &[call(1, "undo", &json!({}))])?;
	assert_eq!(undone[0]["result"]["isError"], false, "{}", text(&undone[0]));
	let mut after = snapshot(dir.path())?;
	let mut expected = before;
	for files in [&mut after, &mut expected] {
		files.retain(|path, _| !path.starts_with(".cuilo"));
	}
	assert_eq!(after, expected);
	Ok(())
}

#[test]
fn read_only_should_serve_plan_remove_but_never_apply_it() -> TestResult {
	let dir = with_resource()?;
	let before = snapshot(dir.path())?;

	let replies = session(
		dir.path(),
		Access::ReadOnly,
		&[
			json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
			call(2, "plan_remove", &json!({ "pack": "backend" })),
			call(3, "apply_plan", &json!({ "plan": 1 })),
			call(4, "plan_remove", &json!({})),
		],
	)?;

	let tool = replies[0]["result"]["tools"]
		.as_array()
		.and_then(|tools| tools.iter().find(|tool| tool["name"] == "plan_remove"))
		.ok_or("no plan_remove")?;
	assert_eq!(tool["annotations"]["readOnlyHint"], true);
	assert_eq!(tool["annotations"]["destructiveHint"], false);
	assert_eq!(replies[1]["result"]["isError"], false, "{}", text(&replies[1]));
	assert_eq!(
		replies[1]["result"]["structuredContent"]["report"]["summary"],
		"remove backend/error (with backend/resource blog-post)"
	);
	assert!(
		replies[2]["error"]["message"]
			.as_str()
			.is_some_and(|message| message.contains("--read-only"))
	);
	assert_eq!(replies[3]["result"]["isError"], true);
	assert!(text(&replies[3]).contains("`target`"), "{}", text(&replies[3]));
	assert_eq!(snapshot(dir.path())?, before);
	Ok(())
}
