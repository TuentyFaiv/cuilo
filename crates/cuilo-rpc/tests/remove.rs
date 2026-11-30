//! `plan.remove` over JSON-RPC, reviewed hunk by hunk with `plan.select`.

use std::error::Error;
use std::fs;
use std::path::Path;

use cuilo_core::UserConfig;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const ROUTES: &str = "import { Home } from './pages/home';\n\nexport const routes = [\n\t{ path: '/', component: Home },\n\t// @cuilo:routes\n];\n";

fn fixture_pack() -> String {
	Path::new(env!("CARGO_MANIFEST_DIR"))
		.join("../cuilo-core/tests/fixtures/sample-pack")
		.display()
		.to_string()
}

fn session(root: &Path, requests: &[Value]) -> Result<Vec<Value>, Box<dyn Error>> {
	let input = requests.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
	let output = cuilo_rpc::serve_with(root, UserConfig::default(), input.as_bytes(), Vec::new())?;
	Ok(
		String::from_utf8(output)?
			.lines()
			.map(serde_json::from_str::<Value>)
			.filter(|message| message.as_ref().is_ok_and(|message| message.get("id").is_some()))
			.collect::<Result<_, _>>()?,
	)
}

fn request(id: u64, method: &str, params: &Value) -> Value {
	json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

#[test]
fn a_removal_should_apply_only_the_hunks_kept() -> TestResult {
	let dir = tempfile::tempdir()?;
	fs::write(dir.path().join("package.json"), r#"{"dependencies": {"react": "1"}}"#)?;
	fs::create_dir(dir.path().join("src"))?;
	fs::write(dir.path().join("src/routes.ts"), ROUTES)?;
	let added = session(
		dir.path(),
		&[
			request(1, "pack.load", &json!({ "path": fixture_pack() })),
			request(
				2,
				"plan.create",
				&json!({ "pack": "sample", "piece": "route", "inputs": { "name": "Settings" } }),
			),
			request(3, "plan.apply", &json!({ "plan": 1 })),
		],
	)?;
	assert!(added[2].get("result").is_some(), "{}", added[2]);
	let patched = fs::read_to_string(dir.path().join("src/routes.ts"))?;
	assert_ne!(patched, ROUTES);

	let replies = session(
		dir.path(),
		&[
			request(1, "plan.remove", &json!({ "target": "route", "name": "settings" })),
			request(2, "plan.hunks", &json!({ "plan": 1 })),
			request(
				3,
				"plan.select",
				&json!({ "plan": 1, "keep": { "src/routes.ts": "none" } }),
			),
			request(4, "plan.apply", &json!({ "plan": 1 })),
			request(5, "plan.remove", &json!({ "target": "route", "pack": "sample" })),
		],
	)?;

	let report = &replies[0]["result"]["report"];
	assert_eq!(report["summary"], "remove sample/route Settings", "{}", replies[0]);
	let changes = replies[1]["result"].as_array().ok_or("no changes")?;
	assert_eq!(changes.len(), 2, "{changes:?}");
	assert_eq!(
		replies[2]["result"]["report"]["changes"].as_array().map(Vec::len),
		Some(1)
	);
	assert!(replies[3].get("result").is_some(), "{}", replies[3]);
	assert!(!dir.path().join("src/pages").exists());
	assert_eq!(fs::read_to_string(dir.path().join("src/routes.ts"))?, patched);
	assert!(!fs::read_to_string(dir.path().join("cuilo.lock"))?.contains("[[instance]]"));
	assert_eq!(replies[4]["error"]["code"], -32602, "{}", replies[4]);
	Ok(())
}
