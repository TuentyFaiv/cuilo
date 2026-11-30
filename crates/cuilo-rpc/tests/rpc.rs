//! Drives whole JSON-RPC sessions over in-memory stdio.

use std::error::Error;
use std::fs;
use std::path::Path;

use cuilo_core::UserConfig;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn fixture_pack() -> String {
	Path::new(env!("CARGO_MANIFEST_DIR"))
		.join("../cuilo-core/tests/fixtures/sample-pack")
		.display()
		.to_string()
}

fn project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	fs::write(dir.path().join("package.json"), r#"{"dependencies": {"react": "1"}}"#)?;
	Ok(dir)
}

fn session(root: &Path, requests: &[Value]) -> Result<Vec<Value>, Box<dyn Error>> {
	session_with(root, UserConfig::default(), requests)
}

fn session_with(root: &Path, user: UserConfig, requests: &[Value]) -> Result<Vec<Value>, Box<dyn Error>> {
	let input = requests.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
	let output = cuilo_rpc::serve_with(root, user, input.as_bytes(), Vec::new())?;
	Ok(
		String::from_utf8(output)?
			.lines()
			.map(serde_json::from_str)
			.collect::<Result<_, _>>()?,
	)
}

fn responses(messages: &[Value]) -> Vec<&Value> {
	messages.iter().filter(|message| message.get("id").is_some()).collect()
}

fn request(id: u64, method: &str, params: Value) -> Value {
	let mut request = json!({ "jsonrpc": "2.0", "id": id, "method": method });
	request["params"] = params;
	request
}

#[test]
fn plan_then_apply_should_write_files_and_emit_events() -> TestResult {
	let dir = project()?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.load", json!({ "path": fixture_pack() })),
			request(
				2,
				"plan.create",
				json!({ "pack": "sample", "piece": "component", "inputs": { "name": "UserCard" } }),
			),
			request(3, "plan.apply", json!({ "plan": 1 })),
		],
	)?;

	let wrote = messages
		.iter()
		.any(|message| message["method"] == "event" && message["params"]["kind"] == "wrote");

	assert!(wrote && dir.path().join("src/components/user-card.tsx").exists());
	Ok(())
}

#[test]
fn plan_create_should_return_the_report() -> TestResult {
	let dir = project()?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.load", json!({ "path": fixture_pack() })),
			request(
				2,
				"plan.create",
				json!({ "pack": "sample", "piece": "component", "inputs": { "name": "UserCard" } }),
			),
		],
	)?;

	assert_eq!(
		responses(&messages)[1]["result"]["report"]["changes"][0]["path"],
		"src/components/user-card.tsx"
	);
	Ok(())
}

#[test]
fn a_plan_should_apply_only_once() -> TestResult {
	let dir = project()?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.load", json!({ "path": fixture_pack() })),
			request(
				2,
				"plan.create",
				json!({ "pack": "sample", "piece": "component", "inputs": { "name": "A" } }),
			),
			request(3, "plan.apply", json!({ "plan": 1 })),
			request(4, "plan.apply", json!({ "plan": 1 })),
		],
	)?;

	assert_eq!(responses(&messages)[3]["error"]["code"], -32602);
	Ok(())
}

#[test]
fn rejected_plan_should_include_problems() -> TestResult {
	let dir = project()?;
	fs::create_dir_all(dir.path().join("src/components"))?;
	fs::write(dir.path().join("src/components/a.tsx"), "mine")?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.load", json!({ "path": fixture_pack() })),
			request(
				2,
				"plan.create",
				json!({ "pack": "sample", "piece": "component", "inputs": { "name": "A" } }),
			),
		],
	)?;

	assert_eq!(
		responses(&messages)[1]["error"]["data"]["problems"][0]["kind"],
		"conflict"
	);
	Ok(())
}

#[test]
fn undo_should_revert_the_last_apply() -> TestResult {
	let dir = project()?;
	session(
		dir.path(),
		&[
			request(1, "pack.load", json!({ "path": fixture_pack() })),
			request(
				2,
				"plan.create",
				json!({ "pack": "sample", "piece": "component", "inputs": { "name": "A" } }),
			),
			request(3, "plan.apply", json!({ "plan": 1 })),
			request(4, "history.undo", Value::Null),
		],
	)?;

	assert!(!dir.path().join("src/components/A.tsx").exists());
	Ok(())
}

#[test]
fn unknown_method_should_fail_with_method_not_found() -> TestResult {
	let dir = project()?;
	let messages = session(dir.path(), &[request(1, "rm.rf", Value::Null)])?;

	assert_eq!(messages[0]["error"]["code"], -32601);
	Ok(())
}

#[test]
fn invalid_json_should_fail_with_parse_error() -> TestResult {
	let dir = project()?;
	let output = cuilo_rpc::serve_with(dir.path(), UserConfig::default(), "{not json\n".as_bytes(), Vec::new())?;

	let message: Value = serde_json::from_slice(&output)?;

	assert_eq!(message["error"]["code"], -32700);
	Ok(())
}

#[test]
fn notifications_should_get_no_response() -> TestResult {
	let dir = project()?;
	let messages = session(dir.path(), &[json!({ "jsonrpc": "2.0", "method": "status" })])?;

	assert_eq!(messages.len(), 0);
	Ok(())
}

#[test]
fn unknown_params_should_be_rejected() -> TestResult {
	let dir = project()?;
	let messages = session(
		dir.path(),
		&[request(
			1,
			"pack.load",
			json!({ "path": fixture_pack(), "trust": true }),
		)],
	)?;

	assert_eq!(messages[0]["error"]["code"], -32602);
	Ok(())
}

#[test]
fn project_detect_should_report_the_stack() -> TestResult {
	let dir = project()?;
	let messages = session(dir.path(), &[request(1, "project.detect", Value::Null)])?;

	assert_eq!(messages[0]["result"]["stack"]["framework"], json!(["react"]));
	Ok(())
}

#[test]
fn official_packs_should_be_available_without_loading() -> TestResult {
	let dir = project()?;
	let messages = session(dir.path(), &[request(1, "pack.list", Value::Null)])?;

	let names: Vec<&str> = responses(&messages)[0]["result"]
		.as_array()
		.ok_or("no list")?
		.iter()
		.filter_map(|pack| pack["name"].as_str())
		.collect();
	assert_eq!(names, ["backend", "ui"]);
	Ok(())
}

#[test]
fn official_resource_plan_should_add_error_and_list_dependencies() -> TestResult {
	let planned = |package: &str| -> Result<(Vec<String>, Vec<String>), Box<dyn Error>> {
		let dir = tempfile::tempdir()?;
		fs::write(dir.path().join("package.json"), package)?;
		let messages = session(
			dir.path(),
			&[request(
				1,
				"plan.create",
				json!({ "pack": "backend", "piece": "resource", "inputs": { "name": "Invoice", "plural": "Invoices" } }),
			)],
		)?;
		let report = &responses(&messages)[0]["result"]["report"];
		assert_eq!(report["summary"], "add backend/resource (with error)");
		let texts = |list: &Value, field: &str| -> Vec<String> {
			list
				.as_array()
				.into_iter()
				.flatten()
				.filter_map(|item| item[field].as_str().map(str::to_owned))
				.collect()
		};
		Ok((
			texts(&report["dependencies"], "name"),
			texts(&report["notes"], "message"),
		))
	};

	let (with_vitest, notes) =
		planned(r#"{"dependencies": {"hono": "4"}, "devDependencies": {"typescript": "5", "vitest": "4"}}"#)?;
	let (without, no_notes) = planned(r#"{"dependencies": {"hono": "4"}, "devDependencies": {"typescript": "5"}}"#)?;

	assert_eq!(with_vitest, ["zod"]);
	assert!(
		notes.iter().any(|note| note.starts_with("declares `vitest` as `4`")),
		"{notes:?}"
	);
	assert_eq!(without, ["zod"]);
	assert!(no_notes.iter().all(|note| !note.contains("vitest")), "{no_notes:?}");
	Ok(())
}

#[test]
fn pack_add_should_load_a_folder_and_record_its_source() -> TestResult {
	let dir = project()?;
	fs::create_dir_all(dir.path().join("packs"))?;
	copy_dir(Path::new(&fixture_pack()), &dir.path().join("packs/sample"))?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.add", json!({ "source": "./packs/sample" })),
			request(
				2,
				"plan.create",
				json!({ "pack": "sample", "piece": "component", "inputs": { "name": "UserCard" } }),
			),
			request(3, "plan.apply", json!({ "plan": 1 })),
		],
	)?;

	assert_eq!(responses(&messages)[0]["result"]["source"], "path:./packs/sample");
	let lock = fs::read_to_string(dir.path().join("cuilo.lock"))?;
	assert!(lock.contains("source = \"path:./packs/sample\""), "{lock}");
	Ok(())
}

#[test]
fn plan_update_should_move_generated_files_to_the_new_version() -> TestResult {
	let dir = project()?;
	copy_dir(Path::new(&fixture_pack()), &dir.path().join("packs/v1"))?;
	copy_dir(Path::new(&fixture_pack()), &dir.path().join("packs/v2"))?;
	let manifest = dir.path().join("packs/v2/pack.toml");
	fs::write(
		&manifest,
		fs::read_to_string(&manifest)?.replace("version = \"1.0.0\"", "version = \"1.1.0\""),
	)?;
	let component = dir.path().join("packs/v2/pieces/component/files/react/my-example.tsx");
	fs::write(&component, format!("{}// updated\n", fs::read_to_string(&component)?))?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.add", json!({ "source": "./packs/v1" })),
			request(
				2,
				"plan.create",
				json!({ "pack": "sample", "piece": "component", "inputs": { "name": "UserCard" } }),
			),
			request(3, "plan.apply", json!({ "plan": 1 })),
			request(4, "pack.add", json!({ "source": "./packs/v2" })),
			request(5, "plan.update", json!({ "pack": "sample", "on_conflict": "markers" })),
			request(6, "plan.apply", json!({ "plan": 2 })),
		],
	)?;

	let replies = responses(&messages);
	assert_eq!(
		replies[4]["result"]["report"]["summary"], "update sample 1.0.0 → 1.1.0",
		"{replies:?}"
	);
	assert!(fs::read_to_string(dir.path().join("src/components/user-card.tsx"))?.ends_with("// updated\n"));
	let lock = fs::read_to_string(dir.path().join("cuilo.lock"))?;
	assert!(lock.contains("source = \"path:./packs/v2\""), "{lock}");
	Ok(())
}

#[test]
fn plan_select_should_skip_files_before_apply() -> TestResult {
	let dir = project()?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.load", json!({ "path": fixture_pack() })),
			request(
				2,
				"plan.create",
				json!({ "pack": "sample", "piece": "component", "inputs": { "name": "UserCard", "styled": true } }),
			),
			request(3, "plan.hunks", json!({ "plan": 1 })),
			request(
				4,
				"plan.select",
				json!({ "plan": 1, "keep": { "src/components/user-card.module.css": "none" } }),
			),
			request(5, "plan.select", json!({ "plan": 1, "keep": { "src/nope.ts": "all" } })),
			request(6, "plan.apply", json!({ "plan": 1 })),
		],
	)?;

	let replies = responses(&messages);
	let hunks = replies[2]["result"].as_array().ok_or("hunks should be a list")?;
	assert!(
		hunks.iter().all(|change| change["hunks"][0]["header"].is_string()),
		"{hunks:?}"
	);
	assert_eq!(
		replies[3]["result"]["report"]["changes"].as_array().map(Vec::len),
		Some(1)
	);
	assert_eq!(replies[4]["error"]["code"], -32602);
	assert!(dir.path().join("src/components/user-card.tsx").exists());
	assert!(!dir.path().join("src/components/user-card.module.css").exists());
	Ok(())
}

#[test]
fn plan_update_should_load_the_new_version_from_a_source() -> TestResult {
	let dir = project()?;
	copy_dir(Path::new(&fixture_pack()), &dir.path().join("packs/v1"))?;
	copy_dir(Path::new(&fixture_pack()), &dir.path().join("packs/v2"))?;
	let manifest = dir.path().join("packs/v2/pack.toml");
	fs::write(
		&manifest,
		fs::read_to_string(&manifest)?.replace("version = \"1.0.0\"", "version = \"1.1.0\""),
	)?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.add", json!({ "source": "./packs/v1" })),
			request(
				2,
				"plan.create",
				json!({ "pack": "sample", "piece": "component", "inputs": { "name": "UserCard" } }),
			),
			request(3, "plan.apply", json!({ "plan": 1 })),
			request(4, "plan.update", json!({ "pack": "sample", "source": "./packs/v2" })),
			request(5, "plan.update", json!({ "pack": "other", "source": "./packs/v2" })),
		],
	)?;

	let replies = responses(&messages);
	assert_eq!(
		replies[3]["result"]["report"]["summary"], "update sample 1.0.0 → 1.1.0",
		"{replies:?}"
	);
	assert_eq!(replies[4]["error"]["code"], -32602);
	Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
	fs::create_dir_all(to)?;
	for entry in fs::read_dir(from)? {
		let entry = entry?;
		let target = to.join(entry.file_name());
		if entry.file_type()?.is_dir() {
			copy_dir(&entry.path(), &target)?;
		} else {
			fs::copy(entry.path(), target)?;
		}
	}
	Ok(())
}

/// A Hono project holding a pack whose `page` piece has a wiring step for `src/index.ts`.
fn wiring_project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	fs::create_dir_all(dir.path().join("site/pieces/page/files"))?;
	fs::create_dir(dir.path().join("src"))?;
	fs::write(dir.path().join("cuilo.json"), r#"{"stack": {"framework": ["hono"]}}"#)?;
	fs::write(dir.path().join("src/index.ts"), "const app = new Hono();\n")?;
	fs::write(
		dir.path().join("site/pack.toml"),
		"schema_version = 1\nname = \"site\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/**\"]\n",
	)?;
	fs::write(
		dir.path().join("site/pieces/page/piece.toml"),
		"schema_version = 1\nname = \"page\"\ntarget = \"src/pages\"\n[inputs.name]\ntype = \"string\"\nexample = \"MyPage\"\n\
		 [[steps]]\ntext = \"Mount `myPageRoutes`.\"\n\
		 [[steps.patches]]\nkind = \"anchor\"\nfile = \"src/index.ts\"\nanchor = \"const app = new Hono()\"\ninsert = \"app.route('/my-page', myPageRoutes);\"\n",
	)?;
	fs::write(
		dir.path().join("site/pieces/page/files/my-page.ts"),
		"export const myPageRoutes = [];\n",
	)?;
	Ok(dir)
}

fn create_page(id: u64, extra: &Value) -> Value {
	let mut params = json!({ "pack": "site", "piece": "page", "inputs": { "name": format!("Page{id}") } });
	if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
		params.extend(extra.clone());
	}
	request(id, "plan.create", params)
}

#[test]
fn plan_create_should_wire_when_asked_or_when_the_user_config_says_so() -> TestResult {
	let dir = wiring_project()?;
	let load = request(1, "pack.load", json!({ "path": dir.path().join("site") }));
	let requests = [
		load,
		create_page(2, &json!({})),
		create_page(3, &json!({ "wire": true })),
		create_page(4, &json!({ "wire": false })),
	];

	let default = session(dir.path(), &requests)?;
	let configured = session_with(
		dir.path(),
		UserConfig {
			wire: true,
			..UserConfig::default()
		},
		&requests,
	)?;

	let listed = |messages: &[Value], index: usize| {
		responses(messages)[index]["result"]["report"]
			.get("next_steps")
			.is_some()
	};
	assert_eq!(
		[listed(&default, 1), listed(&default, 2), listed(&default, 3)],
		[true, false, true]
	);
	assert_eq!(
		[listed(&configured, 1), listed(&configured, 2), listed(&configured, 3)],
		[false, false, true]
	);
	Ok(())
}

#[test]
fn plan_adopt_should_refuse_wire() -> TestResult {
	let dir = wiring_project()?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.load", json!({ "path": dir.path().join("site") })),
			request(
				2,
				"plan.adopt",
				json!({ "pack": "site", "piece": "page", "inputs": { "name": "Home" }, "wire": true }),
			),
		],
	)?;

	assert_eq!(responses(&messages)[1]["error"]["code"], -32602);
	Ok(())
}

#[test]
fn plan_apply_should_return_the_next_steps_to_relay() -> TestResult {
	let dir = wiring_project()?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.load", json!({ "path": dir.path().join("site") })),
			create_page(2, &json!({})),
			request(3, "plan.apply", json!({ "plan": 1 })),
		],
	)?;

	assert_eq!(
		responses(&messages)[2]["result"]["next_steps"],
		json!(["Mount `page2Routes`."])
	);
	Ok(())
}

#[test]
fn read_only_calls_should_refuse_writes_and_run_no_ast_grep() -> TestResult {
	let dir = project()?;
	copy_dir(Path::new(&fixture_pack()), &dir.path().join("packs/v1"))?;
	copy_dir(Path::new(&fixture_pack()), &dir.path().join("packs/v2"))?;
	let manifest = dir.path().join("packs/v2/pack.toml");
	fs::write(
		&manifest,
		fs::read_to_string(&manifest)?.replace("version = \"1.0.0\"", "version = \"1.1.0\"")
			+ "\n[[migrations]]\nto = \"1.1.0\"\ndescription = \"cx is now cn\"\nfiles = [\"src/**/*.tsx\"]\nast_grep = \"migrations/1.1.0.yml\"\n",
	)?;
	fs::create_dir(dir.path().join("packs/v2/migrations"))?;
	fs::write(
		dir.path().join("packs/v2/migrations/1.1.0.yml"),
		"id: cx-to-cn\nlanguage: tsx\nrule: { pattern: cx($$$A) }\nfix: cn($$$A)\n",
	)?;
	session(
		dir.path(),
		&[
			request(1, "pack.add", json!({ "source": "./packs/v1" })),
			request(
				2,
				"plan.create",
				json!({ "pack": "sample", "piece": "component", "inputs": { "name": "UserCard" } }),
			),
			request(3, "plan.apply", json!({ "plan": 1 })),
		],
	)?;
	fs::write(dir.path().join("src/app.tsx"), "const a = cx(b)\n")?;
	let marker = dir.path().join("ast-grep-ran");
	let user = UserConfig {
		ast_grep: Some(cuilo_core::workspace::ExternalPatcher {
			command: vec![
				"/bin/sh".to_owned(),
				"-c".to_owned(),
				format!("touch '{}'", marker.display()),
				"sh".to_owned(),
			],
		}),
		..UserConfig::default()
	};
	let mut calls = cuilo_rpc::Calls::read_only(dir.path(), user.clone())?;

	let update = calls.call("plan.update", json!({ "pack": "sample", "source": "./packs/v2" }));
	let without_migrations = calls.call(
		"plan.update",
		json!({ "pack": "sample", "source": "./packs/v2", "migrate": false }),
	);
	let refused: Vec<_> = [
		("plan.apply", json!({ "plan": 1 })),
		("plan.verify", json!({ "plan": 1 })),
		("history.undo", Value::Null),
	]
	.into_iter()
	.map(|(method, params)| calls.call(method, params))
	.collect();

	let Err(update) = update else {
		return Err("an update with an ast-grep migration should be rejected".into());
	};
	assert!(
		update.data.is_some_and(|data| data.to_string().contains("read-only")),
		"{}",
		update.message
	);
	assert!(!marker.exists(), "a read-only session ran ast-grep");
	assert!(without_migrations.is_ok(), "{without_migrations:?}");
	for result in refused {
		let Err(error) = result else {
			return Err(format!("a read-only session should refuse it: {result:?}").into());
		};
		assert_eq!(error.code, -32001);
		assert!(error.message.contains("read-only"), "{}", error.message);
	}
	assert_eq!(fs::read_to_string(dir.path().join("src/app.tsx"))?, "const a = cx(b)\n");

	// The fake ast-grep is a shell script.
	if cfg!(unix) {
		let _ = cuilo_rpc::Calls::open(dir.path(), user)?
			.call("plan.update", json!({ "pack": "sample", "source": "./packs/v2" }));
		assert!(
			marker.exists(),
			"outside read-only mode, the configured ast-grep should run"
		);
	}
	Ok(())
}

/// A project whose `app` pack requires `@acme/base` within `range`, with `acme-base` 1.3.0 in the `vendor` folder
/// that `@acme` points to.
fn requiring_project(range: &str) -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = project()?;
	let files = [
		("cuilo.json", r#"{"sources": {"@acme": "./vendor"}}"#.to_owned()),
		(
			"packs/app/pack.toml",
			format!("schema_version = 1\nname = \"app\"\nversion = \"1.0.0\"\n[requires]\n\"@acme/base\" = \"{range}\"\n"),
		),
		(
			"packs/app/pieces/card/piece.toml",
			"schema_version = 1\nname = \"card\"\ntarget = \"src/app\"\n".to_owned(),
		),
		(
			"packs/app/pieces/card/files/card.ts",
			"export const card = 1;\n".to_owned(),
		),
		(
			"vendor/packs/base/pack.toml",
			"schema_version = 1\nname = \"acme-base\"\nversion = \"1.3.0\"\n".to_owned(),
		),
		(
			"vendor/packs/base/pieces/button/piece.toml",
			"schema_version = 1\nname = \"button\"\ntarget = \"src/base\"\n".to_owned(),
		),
		(
			"vendor/packs/base/pieces/button/files/button.ts",
			"export const button = 1;\n".to_owned(),
		),
	];
	for (path, text) in files {
		let file = dir.path().join(path);
		fs::create_dir_all(file.parent().ok_or("no parent folder")?)?;
		fs::write(file, text)?;
	}
	Ok(dir)
}

#[test]
fn pack_add_should_list_what_each_requirement_resolved_to() -> TestResult {
	let dir = requiring_project("^1.2")?;
	let messages = session(
		dir.path(),
		&[
			request(1, "pack.add", json!({ "source": "./packs/app" })),
			request(2, "pack.list", Value::Null),
			request(3, "pack.add", json!({ "source": "./vendor/packs/base" })),
		],
	)?;

	let replies = responses(&messages);
	let resolved = &replies[0]["result"]["resolved"];
	assert_eq!(resolved.as_array().map(Vec::len), Some(1), "{resolved}");
	assert_eq!(resolved[0]["by"], "app");
	assert_eq!(resolved[0]["source"], "@acme/base");
	assert_eq!(resolved[0]["range"], "^1.2");
	assert_eq!(resolved[0]["pack"]["name"], "acme-base");
	assert_eq!(resolved[0]["pack"]["version"], "1.3.0");
	assert_eq!(resolved[0]["pack"]["source"], "@acme/base");
	assert_eq!(resolved[0]["pack"]["signer"], Value::Null);
	let listed: Vec<&str> = replies[1]["result"]
		.as_array()
		.ok_or("pack.list should return a list")?
		.iter()
		.filter_map(|pack| pack["name"].as_str())
		.collect();
	assert!(listed.contains(&"acme-base"), "{listed:?}");
	assert_eq!(replies[2]["result"]["resolved"], json!([]));
	Ok(())
}

#[test]
fn pack_add_should_fail_when_a_requirement_does_not_resolve() -> TestResult {
	let dir = requiring_project("^2")?;
	let messages = session(
		dir.path(),
		&[request(1, "pack.add", json!({ "source": "./packs/app" }))],
	)?;

	let replies = responses(&messages);
	assert_eq!(replies[0]["error"]["code"], -32000);
	assert_eq!(
		replies[0]["error"]["message"],
		"`app 1.0.0` requires `@acme/base` ^2, but `@acme/base` offers only 1.3.0, the one version at `path:./vendor`; point its namespace at a source with a version in range, or at a `gh:` or `git:` repository with `@*` to choose among its tags"
	);
	Ok(())
}
