//! MCP server for `cuilo` over stdio: the plan → review → apply flow as one tool per engine call,
//! where only `apply_plan` writes, so agents can show the user the changes first. [`Access::ReadOnly`]
//! serves only the tools that change nothing.

use std::io::{self, BufRead, Write};
use std::path::Path;

use cuilo_core::UserConfig;
use cuilo_rpc::Calls;
use serde_json::{Value as Json, json};

const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const PARSE_ERROR: i64 = -32700;

const INSTRUCTIONS: &str = "cuilo generates code from packs. Find a piece with list_packs and describe_piece, \
plan it with plan_add (or plan_update, plan_adopt, plan_capture), show the user the plan's changes, then call \
apply_plan with the plan id. Nothing is written to the project before apply_plan; undo reverts the last apply. \
plan_remove plans taking a generated piece out again: show the user what it deletes and what it lists as `kept`, \
and pass `with_dependents` only when the user agrees to remove the pieces that require it too. \
verify_plan runs the project's checks with the plan's files in place, so code from the pack runs as the user: call \
it only after showing the user the plan and getting their consent. install_commands lists how to add the packages \
a plan needs; run them only with the user's consent. A plan's next_steps are setup the user still has to do, such \
as mounting new routes; after apply_plan, which returns them too, relay them to the user. plan_add's `wire` makes \
the plan do the wiring steps it can as patches instead; leave it unset unless the user asks, so their own setting \
applies. When a plan notes that files were not formatted because the project is not trusted, tell the user: \
trusting a project lets its own tools run, so only they should run `cuilo trust`. A plan whose report lists \
`violations` breaks the project's team policy, `cuilo.policy.toml`: apply_plan and verify_plan refuse it and nothing \
overrides that, so show the user each violation instead of retrying, and never edit `cuilo.policy.toml` to get past \
one. add_pack loads `namespace/pack` from the community directory only at its Reviewed tier unless you pass `tier: \
\"signed\"`; do that only when the user asks for a pack no one reviewed, after telling them so. A result's `notes`, \
or an error's, are warnings for the user, such as a list of revoked signing keys cuilo could not refresh: relay \
them.";

const READ_ONLY_INSTRUCTIONS: &str = "cuilo generates code from packs. This server is read-only: it detects the \
stack, describes pieces and plans changes, but it cannot apply them, and it writes nothing to disk, downloads \
nothing and runs no other program. Find a piece with list_packs and describe_piece, plan it with plan_add (or \
plan_update, plan_adopt, plan_capture, plan_remove) and show the user the plan's changes and next_steps. To apply a \
plan, the user runs the matching cuilo command, such as `cuilo add` or `cuilo remove`, or restarts this server \
without --read-only. add_pack \
and plan_update's `source` load only a folder or a pack already in the cache. Plans here skip the project's \
formatters and linters, the user's external patchers and ast-grep migrations, so a plan can differ from what the \
cuilo command writes. install_commands lists how to add the packages a plan needs; run them only with the user's \
consent. Leave plan_add's `wire` unset unless the user asks, so their own setting applies. A plan whose report \
lists `violations` breaks the project's team policy, `cuilo.policy.toml`, and the cuilo command refuses it too: show \
the user each violation, and never edit `cuilo.policy.toml` to get past one. A result's `notes`, or an error's, are \
warnings for the user, such as a list of revoked signing keys cuilo could not refresh: relay them.";

/// An MCP tool backed by one engine method.
struct Tool {
	name: &'static str,
	method: &'static str,
	description: &'static str,
	properties: fn() -> Json,
	required: &'static [&'static str],
	effect: Effect,
}

/// What a tool may do beyond reading, which its annotations tell clients.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
	/// Changes nothing.
	ReadOnly,
	/// Changes nothing in the project, but may download a pack into the user's cache.
	Downloads,
	/// Writes project files.
	Writes,
	/// Runs programs on content from a pack, as the user.
	RunsCode,
}

/// Which tools a server serves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
	/// Every tool.
	#[default]
	Full,
	/// Only the tools that change nothing: no tool writes to disk, downloads or runs another program, and
	/// calls to the others fail; see [`Calls::read_only`].
	ReadOnly,
}

impl Access {
	fn serves(self, tool: &Tool) -> bool {
		self == Self::Full || matches!(tool.effect, Effect::ReadOnly | Effect::Downloads)
	}
}

fn nothing() -> Json {
	json!({})
}

fn piece_arguments() -> Json {
	json!({
		"pack": { "type": "string", "description": "Pack name, e.g. `ui`." },
		"piece": { "type": "string", "description": "Piece name, e.g. `atom`." },
		"inputs": { "type": "object", "description": "Input values by name; see describe_piece.", "additionalProperties": true },
		"variant": { "type": "string", "description": "Variant instead of the detected one." },
		"target": { "type": "string", "description": "Output folder instead of the piece's." },
		"force": { "type": "boolean", "description": "Replace existing files that differ." }
	})
}

fn add_arguments() -> Json {
	let mut properties = piece_arguments();
	properties["wire"] = json!({
		"type": "boolean",
		"description": "Apply the piece's wiring steps, such as mounting its routes in the app's entry file, as patches in the plan instead of listing them as next steps. Defaults to the user's `wire` setting."
	});
	properties
}

const TOOLS: &[Tool] = &[
	Tool {
		name: "detect_project",
		method: "project.detect",
		description: "Detect the project's stack: language, framework, styling, package manager and more.",
		properties: nothing,
		required: &[],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "list_packs",
		method: "pack.list",
		description: "List the loaded packs and their pieces.",
		properties: nothing,
		required: &[],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "add_pack",
		method: "pack.add",
		description: "Load a pack from a source: `namespace/pack` from the community directory (cuilo.dev/directory), `./folder`, `gh:owner/repo@tag`, an HTTPS `.tar.gz`, `git:` over SSH, `registry:` items or `@namespace/pack`. The packs its `[requires]` names load with it, and `resolved` lists what each requirement resolved to. A directory pack loads only when the directory's maintainer reviewed it, unless `tier` is `signed`: pass that only when the user asks for a pack no one reviewed.",
		properties: || {
			json!({
				"source": { "type": "string" },
				"tier": {
					"type": "string",
					"enum": ["reviewed", "signed"],
					"description": "For a `namespace/pack` source, the lowest directory tier to load. Default `reviewed`; `signed` also loads packs that passed the directory's automatic checks but no one reviewed."
				}
			})
		},
		required: &["source"],
		effect: Effect::Downloads,
	},
	Tool {
		name: "describe_piece",
		method: "piece.describe",
		description: "Describe a piece: its inputs, variants, files, patches and steps.",
		properties: || json!({ "pack": { "type": "string" }, "piece": { "type": "string" } }),
		required: &["pack", "piece"],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "plan_add",
		method: "plan.create",
		description: "Plan generating a piece (and the pieces it requires). Returns a plan id and its changes, notes and next steps; nothing is written.",
		properties: add_arguments,
		required: &["pack", "piece"],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "plan_adopt",
		method: "plan.adopt",
		description: "Plan taking over existing code as a piece, so later updates merge into it. Existing files are not changed.",
		properties: piece_arguments,
		required: &["pack", "piece"],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "plan_update",
		method: "plan.update",
		description: "Plan updating everything generated from a pack to its newest loaded version, or to `source`, merging the user's edits.",
		properties: || {
			json!({
				"pack": { "type": "string" },
				"source": { "type": "string", "description": "Load the new version from here first." },
				"on_conflict": { "type": "string", "enum": ["refuse", "markers", "ours", "theirs"] },
				"force": { "type": "boolean" },
				"migrate": { "type": "boolean", "description": "Run the pack's migrations (default true)." }
			})
		},
		required: &["pack"],
		effect: Effect::Downloads,
	},
	Tool {
		name: "plan_capture",
		method: "pack.capture",
		description: "Plan turning project files into a new piece of a local pack.",
		properties: || {
			json!({
				"pack_dir": { "type": "string", "description": "e.g. `packs/local`" },
				"pack": { "type": "string" },
				"piece": { "type": "string" },
				"files": { "type": "array", "items": { "type": "string" } },
				"example": { "type": "string", "description": "How the name is spelled in the files, e.g. `UserCard`." },
				"force": { "type": "boolean" }
			})
		},
		required: &["pack_dir", "pack", "piece", "files"],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "plan_remove",
		method: "plan.remove",
		description: "Plan removing a generated piece, named by `target` (and `name`), or every piece from `pack`. Files the user has not edited are deleted and the regions the piece inserted into other files are taken out; edited files and regions stay, listed as `kept`, and the packages the piece imports come as next steps, never uninstalled. A piece that other pieces require is refused unless `with_dependents`. Nothing is written; apply_plan applies it and undo reverts it.",
		properties: || {
			json!({
				"target": { "type": "string", "description": "`pack/piece` or a piece name, e.g. `ui/atom`, or an instance id from status, e.g. `atom-1a2b3c4d5e`." },
				"name": { "type": "string", "description": "The value of the piece's `name` input, to pick one of its instances, e.g. `Button`." },
				"pack": { "type": "string", "description": "Remove every piece generated from this pack instead of `target`." },
				"with_dependents": { "type": "boolean", "description": "Also remove the pieces that require these, and those that require them. Ask the user first." }
			})
		},
		required: &[],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "plan_hunks",
		method: "plan.hunks",
		description: "List each change of a pending plan as hunks that can be kept or skipped.",
		properties: || json!({ "plan": { "type": "integer" } }),
		required: &["plan"],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "select_hunks",
		method: "plan.select",
		description: "Keep only some changes of a pending plan: per path, `all`, `none` or a list of hunk indexes.",
		properties: || {
			json!({
				"plan": { "type": "integer" },
				"keep": { "type": "object", "additionalProperties": true }
			})
		},
		required: &["plan", "keep"],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "verify_plan",
		method: "plan.verify",
		description: "Apply a pending plan to a throwaway copy of the project and run the project's own checks (type check, lint, tests) there; the project is not changed. The plan's files are in place, so code from the pack, such as a build script or a test, runs as the user: show the user the plan and ask before calling this. Needs a project the user trusts.",
		properties: || json!({ "plan": { "type": "integer" } }),
		required: &["plan"],
		effect: Effect::RunsCode,
	},
	Tool {
		name: "install_commands",
		method: "plan.installs",
		description: "The package-manager commands that add the packages a pending plan lists, skipping ones the project already has. Nothing runs; show them to the user before running any.",
		properties: || json!({ "plan": { "type": "integer" } }),
		required: &["plan"],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "apply_plan",
		method: "plan.apply",
		description: "Apply a pending plan as one transaction. Show the user the plan first.",
		properties: || json!({ "plan": { "type": "integer" } }),
		required: &["plan"],
		effect: Effect::Writes,
	},
	Tool {
		name: "discard_plan",
		method: "plan.discard",
		description: "Drop a pending plan.",
		properties: || json!({ "plan": { "type": "integer" } }),
		required: &["plan"],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "status",
		method: "status",
		description: "Show every generated file and whether it is clean, modified or missing.",
		properties: nothing,
		required: &[],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "why",
		method: "why",
		description: "Explain where a line of a generated file comes from: the pack, or the user.",
		properties: || json!({ "path": { "type": "string" }, "line": { "type": "integer", "minimum": 1 } }),
		required: &["path", "line"],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "history",
		method: "history.list",
		description: "List applied transactions that can be undone.",
		properties: nothing,
		required: &[],
		effect: Effect::ReadOnly,
	},
	Tool {
		name: "undo",
		method: "history.undo",
		description: "Undo the last transaction; refuses when its files changed since, unless `force`.",
		properties: || json!({ "force": { "type": "boolean" } }),
		required: &[],
		effect: Effect::Writes,
	},
];

/// Serves MCP over `input` and `output`, one JSON message per line, until `input` ends.
pub fn serve(
	root: &Path,
	user: UserConfig,
	access: Access,
	input: impl BufRead,
	mut output: impl Write,
) -> io::Result<()> {
	let mut calls = match access {
		Access::Full => Calls::open(root, user),
		Access::ReadOnly => Calls::read_only(root, user),
	}
	.map_err(io::Error::other)?;
	for line in input.lines() {
		let line = line?;
		if line.trim().is_empty() {
			continue;
		}
		if let Some(response) = handle(&mut calls, access, &line) {
			serde_json::to_writer(&mut output, &response)?;
			output.write_all(b"\n")?;
			output.flush()?;
		}
	}
	Ok(())
}

fn handle(calls: &mut Calls, access: Access, line: &str) -> Option<Json> {
	let message: Json = match serde_json::from_str(line) {
		Ok(message) => message,
		Err(error) => return Some(error_response(&Json::Null, PARSE_ERROR, &error.to_string())),
	};
	let id = message.get("id").cloned()?;
	let method = message.get("method").and_then(Json::as_str).unwrap_or_default();
	let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
	let result = match method {
		"initialize" => Ok(initialize(&params, access)),
		"ping" => Ok(json!({})),
		"tools/list" => Ok(json!({
			"tools": TOOLS
				.iter()
				.filter(|tool| access.serves(tool))
				.map(|tool| describe(tool, access))
				.collect::<Vec<_>>()
		})),
		"tools/call" => call_tool(calls, access, &params),
		_ => Err((METHOD_NOT_FOUND, format!("unknown method `{method}`"))),
	};
	Some(match result {
		Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
		Err((code, message)) => error_response(&id, code, &message),
	})
}

fn initialize(params: &Json, access: Access) -> Json {
	let requested = params.get("protocolVersion").and_then(Json::as_str);
	let version = requested
		.filter(|version| PROTOCOL_VERSIONS.contains(version))
		.unwrap_or(PROTOCOL_VERSIONS[0]);
	json!({
		"protocolVersion": version,
		"capabilities": { "tools": { "listChanged": false } },
		"serverInfo": { "name": cuilo_core::brand::NAME, "version": env!("CARGO_PKG_VERSION") },
		"instructions": match access {
			Access::Full => INSTRUCTIONS,
			Access::ReadOnly => READ_ONLY_INSTRUCTIONS,
		},
	})
}

fn describe(tool: &Tool, access: Access) -> Json {
	let offline = access == Access::ReadOnly && tool.effect == Effect::Downloads;
	let description = if offline {
		format!(
			"{} This server is read-only, so nothing is downloaded: only a folder or a pack already in the cache loads.",
			tool.description
		)
	} else {
		tool.description.to_owned()
	};
	json!({
		"name": tool.name,
		"description": description,
		"inputSchema": {
			"type": "object",
			"properties": (tool.properties)(),
			"required": tool.required,
			"additionalProperties": false,
		},
		"annotations": {
			"readOnlyHint": matches!(tool.effect, Effect::ReadOnly | Effect::Downloads),
			"destructiveHint": matches!(tool.effect, Effect::Writes | Effect::RunsCode),
			"idempotentHint": false,
			"openWorldHint": tool.effect == Effect::Downloads && !offline,
		},
	})
}

fn call_tool(calls: &mut Calls, access: Access, params: &Json) -> Result<Json, (i64, String)> {
	let name = params.get("name").and_then(Json::as_str).unwrap_or_default();
	let tool = TOOLS
		.iter()
		.find(|tool| tool.name == name)
		.ok_or_else(|| (INVALID_PARAMS, format!("unknown tool `{name}`")))?;
	if !access.serves(tool) {
		let effect = if tool.effect == Effect::RunsCode {
			"runs the project's checks"
		} else {
			"writes project files"
		};
		return Err((
			INVALID_PARAMS,
			format!(
				"`{name}` is not available: this server runs `cuilo mcp --read-only`, and `{name}` {effect}. The user can run the cuilo command instead, or restart the server without `--read-only`."
			),
		));
	}
	let arguments = match params.get("arguments") {
		None | Some(Json::Null) => json!({}),
		Some(arguments) => arguments.clone(),
	};
	let arguments = if arguments.as_object().is_some_and(serde_json::Map::is_empty) && tool.required.is_empty() {
		Json::Null
	} else {
		arguments
	};
	Ok(match calls.call(tool.method, arguments) {
		Ok(value) => {
			let mut result = json!({
				"content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
				"isError": false,
			});
			if value.is_object() {
				result["structuredContent"] = value;
			}
			result
		}
		Err(error) => {
			let mut text = error.message;
			if let Some(data) = error.data {
				text.push('\n');
				text.push_str(&serde_json::to_string_pretty(&data).unwrap_or_default());
			}
			json!({ "content": [{ "type": "text", "text": text }], "isError": true })
		}
	})
}

fn error_response(id: &Json, code: i64, message: &str) -> Json {
	json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}
