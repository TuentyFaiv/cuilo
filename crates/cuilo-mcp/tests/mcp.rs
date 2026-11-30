//! Drives whole MCP sessions over in-memory stdio.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use cuilo_core::UserConfig;
#[cfg(unix)]
use cuilo_core::workspace::{ToolTrust, ToolsConfig};
use cuilo_mcp::Access;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

/// Every tool `--read-only` serves, in the order `tools/list` lists them.
const READ_ONLY_TOOLS: [&str; 16] = [
	"detect_project",
	"list_packs",
	"add_pack",
	"describe_piece",
	"plan_add",
	"plan_adopt",
	"plan_update",
	"plan_capture",
	"plan_remove",
	"plan_hunks",
	"select_hunks",
	"install_commands",
	"discard_plan",
	"status",
	"why",
	"history",
];

fn session(root: &Path, requests: &[Value]) -> Result<Vec<Value>, Box<dyn Error>> {
	session_with(root, Access::Full, UserConfig::default(), requests)
}

fn read_only(root: &Path, requests: &[Value]) -> Result<Vec<Value>, Box<dyn Error>> {
	session_with(root, Access::ReadOnly, UserConfig::default(), requests)
}

fn session_with(
	root: &Path,
	access: Access,
	user: UserConfig,
	requests: &[Value],
) -> Result<Vec<Value>, Box<dyn Error>> {
	let input = requests.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
	let mut output = Vec::new();
	cuilo_mcp::serve(root, user, access, input.as_bytes(), &mut output)?;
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

fn react_project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	fs::write(
		dir.path().join("package.json"),
		r#"{"dependencies": {"react": "19"}, "devDependencies": {"typescript": "6"}}"#,
	)?;
	Ok(dir)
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

fn tool_text(reply: &Value) -> &str {
	reply["result"]["content"][0]["text"].as_str().unwrap_or_default()
}

#[test]
fn initialize_should_agree_on_a_protocol_version_and_list_tools() -> TestResult {
	let dir = tempfile::tempdir()?;
	let replies = session(
		dir.path(),
		&[
			json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } }),
			json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
			json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
		],
	)?;

	assert_eq!(replies.len(), 2);
	assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
	let tools: Vec<&str> = replies[1]["result"]["tools"]
		.as_array()
		.ok_or("tools should be a list")?
		.iter()
		.filter_map(|tool| tool["name"].as_str())
		.collect();
	assert!(
		tools.contains(&"plan_add") && tools.contains(&"apply_plan"),
		"{tools:?}"
	);
	Ok(())
}

#[test]
fn tools_that_run_pack_code_or_write_should_not_be_read_only() -> TestResult {
	let dir = tempfile::tempdir()?;
	let replies = session(
		dir.path(),
		&[json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })],
	)?;
	let hints = |name: &str| {
		replies[0]["result"]["tools"]
			.as_array()
			.and_then(|tools| tools.iter().find(|tool| tool["name"] == name))
			.map(|tool| {
				(
					tool["annotations"]["readOnlyHint"].clone(),
					tool["annotations"]["destructiveHint"].clone(),
				)
			})
	};

	assert_eq!(hints("verify_plan"), Some((json!(false), json!(true))));
	assert_eq!(hints("apply_plan"), Some((json!(false), json!(true))));
	assert_eq!(hints("list_packs"), Some((json!(true), json!(false))));
	Ok(())
}

#[test]
fn an_agent_should_plan_then_apply_an_official_piece() -> TestResult {
	let dir = tempfile::tempdir()?;
	std::fs::write(
		dir.path().join("package.json"),
		r#"{"dependencies": {"react": "19"}, "devDependencies": {"typescript": "6"}}"#,
	)?;
	let replies = session(
		dir.path(),
		&[
			call(
				1,
				"plan_add",
				&json!({ "pack": "ui", "piece": "atom", "inputs": { "name": "Badge" } }),
			),
			call(2, "apply_plan", &json!({ "plan": 1 })),
			call(3, "status", &json!({})),
		],
	)?;

	assert_eq!(replies[0]["result"]["isError"], false, "{:?}", replies[0]);
	assert_eq!(replies[0]["result"]["structuredContent"]["plan"], 1);
	assert_eq!(replies[1]["result"]["isError"], false, "{:?}", replies[1]);
	assert!(dir.path().join("src/ui/atoms/badge").is_dir());
	assert!(
		replies[2]["result"]["content"][0]["text"]
			.as_str()
			.is_some_and(|text| text.contains("clean"))
	);
	Ok(())
}

#[test]
fn engine_errors_should_be_tool_errors_and_unknown_tools_protocol_errors() -> TestResult {
	let dir = tempfile::tempdir()?;
	let replies = session(
		dir.path(),
		&[
			call(1, "plan_add", &json!({ "pack": "ui", "piece": "nope" })),
			call(2, "nope", &json!({})),
		],
	)?;

	assert_eq!(replies[0]["result"]["isError"], true);
	assert_eq!(replies[1]["error"]["code"], -32602);
	Ok(())
}

#[test]
fn plan_add_should_offer_wire_and_the_instructions_should_ask_to_relay_next_steps() -> TestResult {
	let dir = tempfile::tempdir()?;
	let replies = session(
		dir.path(),
		&[
			json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } }),
			json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
		],
	)?;

	let schema = |name: &str| {
		replies[1]["result"]["tools"]
			.as_array()
			.and_then(|tools| tools.iter().find(|tool| tool["name"] == name))
			.map(|tool| tool["inputSchema"]["properties"].clone())
	};
	assert_eq!(schema("plan_add").ok_or("no plan_add")?["wire"]["type"], "boolean");
	assert!(schema("plan_adopt").ok_or("no plan_adopt")?.get("wire").is_none());
	let instructions = replies[0]["result"]["instructions"].as_str().unwrap_or_default();
	assert!(instructions.contains("next_steps"), "{instructions}");
	Ok(())
}

/// Writes an executable through a child process, so this multi-threaded test process never holds it open
/// for writing while another test forks (`ETXTBSY` on Linux).
#[cfg(unix)]
fn write_executable(path: &Path, contents: &str) -> Result<(), Box<dyn Error>> {
	use std::io::Write as _;
	use std::process::{Command, Stdio};

	let mut child = Command::new("/bin/sh")
		.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
		.arg(path)
		.stdin(Stdio::piped())
		.spawn()?;
	child.stdin.take().ok_or("no stdin")?.write_all(contents.as_bytes())?;
	if !child.wait()?.success() {
		return Err(format!("could not write {}", path.display()).into());
	}
	Ok(())
}

#[test]
fn read_only_should_list_only_the_tools_that_change_nothing() -> TestResult {
	let dir = tempfile::tempdir()?;
	let requests = [
		json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } }),
		json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
	];
	let replies = read_only(dir.path(), &requests)?;
	let full = session(dir.path(), &requests)?;

	let tools = replies[1]["result"]["tools"]
		.as_array()
		.ok_or("tools should be a list")?;
	let names: Vec<&str> = tools.iter().filter_map(|tool| tool["name"].as_str()).collect();
	assert_eq!(names, READ_ONLY_TOOLS);
	for tool in tools {
		assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
		assert_eq!(tool["annotations"]["destructiveHint"], false, "{tool}");
		assert_eq!(tool["annotations"]["openWorldHint"], false, "{tool}");
	}
	let add_pack = tools
		.iter()
		.find(|tool| tool["name"] == "add_pack")
		.ok_or("no add_pack")?;
	assert!(
		add_pack["description"]
			.as_str()
			.is_some_and(|description| description.contains("nothing is downloaded")),
		"{add_pack}"
	);
	let instructions = replies[0]["result"]["instructions"].as_str().unwrap_or_default();
	assert!(
		instructions.contains("read-only") && !instructions.contains("apply_plan"),
		"{instructions}"
	);
	let full_tools = full[1]["result"]["tools"].as_array().ok_or("tools should be a list")?;
	assert_eq!(full_tools.len(), 19);
	let full_add_pack = full_tools
		.iter()
		.find(|tool| tool["name"] == "add_pack")
		.ok_or("no add_pack")?;
	assert_eq!(full_add_pack["annotations"]["openWorldHint"], true);
	Ok(())
}

#[test]
fn read_only_should_refuse_the_tools_that_write_or_run_code() -> TestResult {
	let dir = react_project()?;
	let before = snapshot(dir.path())?;
	let replies = read_only(
		dir.path(),
		&[
			call(
				1,
				"plan_add",
				&json!({ "pack": "ui", "piece": "atom", "inputs": { "name": "Badge" } }),
			),
			call(2, "apply_plan", &json!({ "plan": 1 })),
			call(3, "verify_plan", &json!({ "plan": 1 })),
			call(4, "undo", &json!({})),
			call(5, "plan_hunks", &json!({ "plan": 1 })),
		],
	)?;

	assert_eq!(replies[0]["result"]["isError"], false, "{:?}", replies[0]);
	for (reply, effect) in [
		(&replies[1], "writes project files"),
		(&replies[2], "runs the project's checks"),
		(&replies[3], "writes project files"),
	] {
		assert_eq!(reply["error"]["code"], -32602, "{reply}");
		let message = reply["error"]["message"].as_str().unwrap_or_default();
		assert!(message.contains("--read-only") && message.contains(effect), "{message}");
	}
	assert_eq!(replies[4]["result"]["isError"], false, "{:?}", replies[4]);
	assert_eq!(snapshot(dir.path())?, before);
	Ok(())
}

#[test]
fn read_only_tools_should_leave_the_project_and_its_cache_as_they_were() -> TestResult {
	let dir = react_project()?;
	let applied = session(
		dir.path(),
		&[
			call(
				1,
				"plan_add",
				&json!({ "pack": "ui", "piece": "atom", "inputs": { "name": "Badge" } }),
			),
			call(2, "apply_plan", &json!({ "plan": 1 })),
		],
	)?;
	assert_eq!(applied[1]["result"]["isError"], false, "{:?}", applied[1]);
	let objects = dir.path().join(".cuilo/objects");
	fs::remove_dir_all(&objects)?;
	let generated = snapshot(&dir.path().join("src/ui/atoms/badge"))?
		.into_keys()
		.next()
		.ok_or("the piece generated no file")?;
	let generated = format!("src/ui/atoms/badge/{}", generated.display());
	let before = snapshot(dir.path())?;

	let replies = read_only(
		dir.path(),
		&[
			call(1, "detect_project", &json!({})),
			call(2, "list_packs", &json!({})),
			call(3, "describe_piece", &json!({ "pack": "ui", "piece": "atom" })),
			call(
				4,
				"plan_add",
				&json!({ "pack": "ui", "piece": "atom", "inputs": { "name": "Card" } }),
			),
			call(5, "plan_hunks", &json!({ "plan": 1 })),
			call(6, "select_hunks", &json!({ "plan": 1, "keep": {} })),
			call(7, "install_commands", &json!({ "plan": 1 })),
			call(8, "discard_plan", &json!({ "plan": 1 })),
			call(9, "status", &json!({})),
			call(10, "why", &json!({ "path": generated, "line": 1 })),
			call(11, "history", &json!({})),
			call(
				12,
				"plan_adopt",
				&json!({ "pack": "ui", "piece": "atom", "inputs": { "name": "Badge" } }),
			),
			call(13, "plan_update", &json!({ "pack": "ui" })),
			call(
				14,
				"plan_capture",
				&json!({ "pack_dir": "packs/local", "pack": "local", "piece": "badge", "files": [generated] }),
			),
			call(15, "add_pack", &json!({ "source": "gh:acme/packs@v1.0.0" })),
		],
	)?;

	assert_eq!(replies.len(), 15);
	for reply in &replies[..11] {
		assert_eq!(reply["result"]["isError"], false, "{reply}");
	}
	for reply in &replies[11..14] {
		assert!(reply["result"]["isError"].is_boolean(), "{reply}");
	}
	assert!(
		tool_text(&replies[9]).contains("original_line"),
		"{}",
		tool_text(&replies[9])
	);
	assert_eq!(replies[14]["result"]["isError"], true);
	assert!(
		tool_text(&replies[14]).contains("read-only"),
		"{}",
		tool_text(&replies[14])
	);
	assert_eq!(snapshot(dir.path())?, before);

	session(dir.path(), &[call(1, "why", &json!({ "path": generated, "line": 1 }))])?;
	assert!(
		objects.is_dir(),
		"outside read-only mode, why should cache the original"
	);
	Ok(())
}

#[cfg(unix)]
#[test]
fn read_only_should_not_run_the_formatter_of_a_trusted_project() -> TestResult {
	let dir = react_project()?;
	fs::write(dir.path().join("biome.json"), "{}\n")?;
	let bin = dir.path().join("node_modules/.bin");
	fs::create_dir_all(&bin)?;
	let marker = dir.path().join("biome-ran");
	write_executable(
		&bin.join("biome"),
		&format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display()),
	)?;
	let trusted = UserConfig {
		tools: ToolsConfig {
			trust: ToolTrust::Always,
		},
		..UserConfig::default()
	};
	let plan = [call(
		1,
		"plan_add",
		&json!({ "pack": "ui", "piece": "atom", "inputs": { "name": "Badge" } }),
	)];

	let replies = session_with(dir.path(), Access::ReadOnly, trusted.clone(), &plan)?;
	assert_eq!(replies[0]["result"]["isError"], false, "{:?}", replies[0]);
	assert!(!marker.exists(), "a read-only server ran the project's Biome");

	session_with(dir.path(), Access::Full, trusted, &plan)?;
	assert!(
		marker.exists(),
		"outside read-only mode, a trusted project's Biome should run"
	);
	Ok(())
}

#[test]
fn add_pack_should_report_what_each_requirement_resolved_to() -> TestResult {
	let dir = react_project()?;
	let files = [
		("cuilo.json", r#"{"sources": {"@acme": "./vendor"}}"#),
		(
			"packs/app/pack.toml",
			"schema_version = 1\nname = \"app\"\nversion = \"1.0.0\"\n[requires]\n\"@acme/base\" = \"^1.2\"\n",
		),
		(
			"packs/app/pieces/card/piece.toml",
			"schema_version = 1\nname = \"card\"\ntarget = \"src/app\"\n",
		),
		("packs/app/pieces/card/files/card.ts", "export const card = 1;\n"),
		(
			"vendor/packs/base/pack.toml",
			"schema_version = 1\nname = \"acme-base\"\nversion = \"1.3.0\"\n",
		),
		(
			"vendor/packs/base/pieces/button/piece.toml",
			"schema_version = 1\nname = \"button\"\ntarget = \"src/base\"\n",
		),
		(
			"vendor/packs/base/pieces/button/files/button.ts",
			"export const button = 1;\n",
		),
	];
	for (path, text) in files {
		let file = dir.path().join(path);
		fs::create_dir_all(file.parent().ok_or("no parent folder")?)?;
		fs::write(file, text)?;
	}

	let replies = session(
		dir.path(),
		&[
			call(1, "add_pack", &json!({ "source": "./packs/app" })),
			call(2, "describe_piece", &json!({ "pack": "acme-base", "piece": "button" })),
		],
	)?;

	assert_eq!(replies[0]["result"]["isError"], false, "{:?}", replies[0]);
	let resolved = &replies[0]["result"]["structuredContent"]["resolved"];
	assert_eq!(resolved[0]["by"], "app", "{resolved}");
	assert_eq!(resolved[0]["source"], "@acme/base");
	assert_eq!(resolved[0]["range"], "^1.2");
	assert_eq!(resolved[0]["pack"]["name"], "acme-base");
	assert_eq!(resolved[0]["pack"]["version"], "1.3.0");
	assert!(tool_text(&replies[0]).contains("\"resolved\""));
	assert_eq!(replies[1]["result"]["isError"], false, "{:?}", replies[1]);
	Ok(())
}
