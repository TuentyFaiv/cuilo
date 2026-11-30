//! Black-box tests for the `cuilo` binary.

use std::error::Error;

use assert_cmd::Command;
use cuilo_core::brand;
use cuilo_packs::revocations::TEST_OFFLINE_VAR;
use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::{contains, starts_with};

type TestResult = Result<(), Box<dyn Error>>;

fn cuilo() -> Result<Command, Box<dyn Error>> {
	let mut command = Command::cargo_bin(brand::BINARY_NAME)?;
	command.env(TEST_OFFLINE_VAR, "1");
	Ok(command)
}

/// Writes an executable through a child process, so this multi-threaded test process never holds it open
/// for writing: on Linux, a process another test forks meanwhile would keep it busy (`ETXTBSY`).
#[cfg(unix)]
fn write_executable(path: &std::path::Path, contents: &str) -> TestResult {
	use std::io::Write as _;

	let mut child = std::process::Command::new("/bin/sh")
		.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
		.arg(path)
		.stdin(std::process::Stdio::piped())
		.spawn()?;
	child.stdin.take().ok_or("no stdin")?.write_all(contents.as_bytes())?;
	if child.wait()?.success() {
		Ok(())
	} else {
		Err(format!("could not write {}", path.display()).into())
	}
}

#[test]
fn version_flag_should_print_name_and_package_version() -> TestResult {
	let expected = format!("{} {}", brand::BINARY_NAME, env!("CARGO_PKG_VERSION"));

	cuilo()?
		.arg("--version")
		.assert()
		.success()
		.stdout(starts_with(expected));

	Ok(())
}

#[test]
fn no_arguments_should_print_usage() -> TestResult {
	cuilo()?.assert().success().stdout(contains("Usage:"));

	Ok(())
}

#[test]
fn unknown_argument_should_fail_with_usage_error() -> TestResult {
	cuilo()?.arg("--definitely-not-a-flag").assert().code(2);

	Ok(())
}

#[test]
fn rpc_should_answer_json_rpc_on_stdio() -> TestResult {
	let dir = tempfile::tempdir()?;
	let request = r#"{"jsonrpc":"2.0","id":1,"method":"history.list"}"#;

	cuilo()?
		.arg("rpc")
		.current_dir(dir.path())
		.write_stdin(format!("{request}\n"))
		.assert()
		.success()
		.stdout(contains(r#""id":1"#).and(contains(r#""result":[]"#)));
	Ok(())
}

#[test]
fn a_relative_cache_dir_should_be_refused_by_every_command_and_server() -> TestResult {
	let dir = tempfile::tempdir()?;
	let refused = "error: `CUILO_CACHE_DIR` is `.cache`, a relative path, so cuilo's cache would be inside whatever folder it runs in; set it to a full path, or unset it to use the system's cache folder";

	for args in [&["status"][..], &["mcp"], &["mcp", "--read-only"], &["rpc"]] {
		cuilo()?
			.args(args)
			.current_dir(dir.path())
			.env("CUILO_CONFIG_DIR", dir.path().join("config"))
			.env("CUILO_CACHE_DIR", ".cache")
			.env("CUILO_UPDATES", "off")
			.write_stdin(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_owned() + "\n")
			.assert()
			.failure()
			.stdout("")
			.stderr(contains(refused));
	}
	assert!(!dir.path().join(".cache").exists());
	Ok(())
}

#[test]
fn rpc_should_stay_out_of_help() -> TestResult {
	cuilo()?.arg("--help").assert().success().stdout(contains("rpc").not());
	Ok(())
}

#[test]
fn mcp_read_only_should_serve_only_the_tools_that_change_nothing() -> TestResult {
	let dir = react_project()?;
	let requests = [
		r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
		r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"plan_add","arguments":{"pack":"ui","piece":"atom","inputs":{"name":"Badge"}}}}"#,
		r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"apply_plan","arguments":{"plan":1}}}"#,
	];

	in_project(&dir)?
		.args(["mcp", "--read-only"])
		.write_stdin(requests.join("\n") + "\n")
		.assert()
		.success()
		.stdout(
			contains(r#""name":"plan_add""#)
				.and(contains(r#""name":"apply_plan""#).not())
				.and(contains(r#""isError":false"#))
				.and(contains("this server runs `cuilo mcp --read-only`")),
		);
	assert!(!dir.path().join("src").exists());
	Ok(())
}

/// A React project with an isolated user config and pack cache.
fn react_project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	std::fs::write(
		dir.path().join("package.json"),
		r#"{"dependencies": {"react": "19"}, "devDependencies": {"typescript": "6"}}"#,
	)?;
	std::fs::create_dir(dir.path().join(".home"))?;
	Ok(dir)
}

/// A pack cache for `--verify` below the build folder, since one in the shared temp folder is refused.
#[cfg(unix)]
fn private_cache() -> Result<tempfile::TempDir, Box<dyn Error>> {
	Ok(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?)
}

/// Writes a folder pack at `name` in `dir` from `(path, text)` pairs.
fn local_pack(dir: &tempfile::TempDir, name: &str, files: &[(&str, &str)]) -> TestResult {
	for (path, text) in files {
		let file = dir.path().join(name).join(path);
		std::fs::create_dir_all(file.parent().ok_or("no parent folder")?)?;
		std::fs::write(file, text)?;
	}
	Ok(())
}

fn in_project(dir: &tempfile::TempDir) -> Result<Command, Box<dyn Error>> {
	let mut command = cuilo()?;
	command
		.current_dir(dir.path())
		.env("CUILO_CONFIG_DIR", dir.path().join(".home/config"))
		.env("CUILO_CACHE_DIR", dir.path().join(".home/cache"))
		.env("NO_COLOR", "1")
		.env_remove("LC_ALL")
		.env_remove("LC_MESSAGES")
		.env_remove("LANG");
	Ok(command)
}

#[test]
fn add_should_plan_then_apply_only_with_yes() -> TestResult {
	let dir = react_project()?;

	in_project(&dir)?
		.args(["add", "ui/atom", "Button", "--dry-run"])
		.assert()
		.success()
		.stdout(contains("create  src/ui/atoms/button/button.tsx"));
	in_project(&dir)?
		.args(["add", "ui/atom", "Button"])
		.assert()
		.code(2)
		.stderr(contains("--yes"));
	assert!(!dir.path().join("src").exists());
	in_project(&dir)?
		.args(["add", "atom", "Button", "--yes"])
		.assert()
		.success()
		.stdout(contains("Applied transaction 1"));

	assert!(dir.path().join("src/ui/atoms/button/button.tsx").is_file());
	Ok(())
}

#[test]
fn detect_should_show_the_import_style_in_text_and_json_and_take_the_configured_one() -> TestResult {
	let dir = react_project()?;
	std::fs::write(
		dir.path().join("tsconfig.json"),
		"{\n\t// Node.js\n\t\"compilerOptions\": { \"module\": \"NodeNext\" },\n}\n",
	)?;
	let style = |args: &[&str]| -> Result<serde_json::Value, Box<dyn Error>> {
		let output = in_project(&dir)?.args(args).output()?;
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
		Ok(value["stack"]["import_style"].clone())
	};

	assert_eq!(style(&["--json", "detect"])?, serde_json::json!(["imports-js"]));
	in_project(&dir)?
		.arg("detect")
		.assert()
		.success()
		.stdout(contains("\nimport_style     imports-js\n"));
	std::fs::write(
		dir.path().join("cuilo.json"),
		r#"{"stack": {"import_style": ["imports-extensionless"]}}"#,
	)?;
	assert_eq!(
		style(&["--json", "detect"])?,
		serde_json::json!(["imports-extensionless"])
	);
	std::fs::write(dir.path().join("cuilo.json"), r#"{"stack": {"import_style": ["js"]}}"#)?;
	in_project(&dir)?.arg("detect").assert().failure().stderr(contains(
		"must be `imports-extensionless`, `imports-js` or `imports-ts`",
	));
	Ok(())
}

#[test]
fn detect_should_print_one_aligned_line_per_fact_then_the_env_names() -> TestResult {
	let dir = tempfile::tempdir()?;
	std::fs::write(
		dir.path().join("package.json"),
		r#"{"devDependencies": {"svelte": "5", "@sveltejs/kit": "2", "typescript": "6", "vitest": "5", "prettier": "3"}}"#,
	)?;
	std::fs::write(dir.path().join(".env.example"), "DATABASE_URL=\nAPI_TOKEN=x\n")?;

	in_project(&dir)?.arg("detect").assert().success().stdout(
		"framework        svelte, sveltekit\n\
		 language         typescript\n\
		 runtime          node\n\
		 package_manager  npm\n\
		 testing          vitest\n\
		 formatter        prettier\n\
		 import_style     imports-extensionless\n\
		 env              API_TOKEN, DATABASE_URL\n",
	);
	let json = in_project(&dir)?.args(["--json", "detect"]).output()?;
	let value: serde_json::Value = serde_json::from_slice(&json.stdout)?;
	assert_eq!(value["stack"]["framework"], serde_json::json!(["svelte", "sveltekit"]));
	assert_eq!(value["env"], serde_json::json!(["API_TOKEN", "DATABASE_URL"]));
	Ok(())
}

#[test]
fn detect_should_say_so_when_it_finds_nothing() -> TestResult {
	let dir = tempfile::tempdir()?;

	in_project(&dir)?
		.arg("detect")
		.assert()
		.success()
		.stdout("cuilo detects nothing here; set `stack` in cuilo.json to describe the project.\n");
	Ok(())
}

/// A Svelte project with TypeScript, whose `package.json` declares `vitest` at `vitest`.
fn svelte_project(vitest: &str) -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	std::fs::write(
		dir.path().join("package.json"),
		serde_json::json!({"devDependencies": {"svelte": "5", "typescript": "6", "vitest": vitest}}).to_string(),
	)?;
	std::fs::create_dir(dir.path().join(".home"))?;
	Ok(dir)
}

#[test]
fn add_should_record_only_the_inputs_of_the_chosen_variant() -> TestResult {
	let dir = svelte_project("^5.1.0")?;

	in_project(&dir)?
		.args(["add", "ui/atom", "StatusBadge", "--yes", "--no-input"])
		.assert()
		.success();

	let lock = std::fs::read_to_string(dir.path().join("cuilo.lock"))?;
	assert!(lock.contains("variant = \"svelte\""), "{lock}");
	assert!(lock.contains("name = \"StatusBadge\""), "{lock}");
	assert!(!lock.contains("app =") && !lock.contains("package ="), "{lock}");
	Ok(())
}

#[test]
fn add_should_refuse_an_input_of_another_variant_naming_the_variant() -> TestResult {
	let dir = svelte_project("^5.1.0")?;

	in_project(&dir)?
		.args([
			"add",
			"ui/atom",
			"StatusBadge",
			"-i",
			"package=dev.acme.shop",
			"--dry-run",
		])
		.assert()
		.failure()
		.stderr(contains(
			"input `package` does not apply to the `svelte` variant, only to `compose-multiplatform` or `compose`",
		));
	in_project(&dir)?
		.args([
			"add",
			"ui/atom",
			"StatusBadge",
			"-i",
			"app=Shop",
			"--variant",
			"swiftui",
			"--dry-run",
		])
		.assert()
		.success()
		.stdout(contains("ShopTests/UI/Atoms/StatusBadgeTests.swift"));
	Ok(())
}

/// A Hono project with TypeScript.
fn hono_project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	std::fs::write(
		dir.path().join("package.json"),
		r#"{"dependencies": {"hono": "4"}, "devDependencies": {"typescript": "6"}}"#,
	)?;
	std::fs::create_dir(dir.path().join(".home"))?;
	Ok(dir)
}

#[test]
fn add_should_derive_the_plural_from_the_name_unless_it_is_given() -> TestResult {
	let dir = hono_project()?;

	in_project(&dir)?
		.args(["add", "backend/resource", "blog-post", "--no-input", "--dry-run"])
		.assert()
		.success()
		.stdout(contains("create  src/modules/blog-posts/blog-post.routes.ts"));
	in_project(&dir)?
		.args(["add", "backend/resource", "category", "--no-input", "--dry-run"])
		.assert()
		.success()
		.stdout(contains("create  src/modules/categories/category.routes.ts"));
	in_project(&dir)?
		.args([
			"add",
			"backend/resource",
			"person",
			"-i",
			"plural=persons",
			"--no-input",
			"--yes",
		])
		.assert()
		.success()
		.stdout(contains("create  src/modules/persons/person.routes.ts"));
	let lock = std::fs::read_to_string(dir.path().join("cuilo.lock"))?;
	assert!(lock.contains("plural = \"persons\""), "{lock}");
	Ok(())
}

#[test]
fn plans_should_list_only_the_packages_the_project_lacks() -> TestResult {
	let current = svelte_project("^5.1.0")?;
	let older = svelte_project("^4.1.0")?;
	let atom = ["add", "ui/atom", "Pill", "-i", "tests=true", "--dry-run", "--no-input"];

	in_project(&current)?.args(atom).assert().success().stdout(
		contains("Packages to add")
			.and(contains("@testing-library/svelte ^5.2 (dev)"))
			.and(contains("vitest").not()),
	);
	in_project(&older)?
		.args(atom)
		.assert()
		.success()
		.stdout(contains("npm      vitest").not().and(contains(
			"package.json: declares `vitest` as `^4.1.0`, but the piece is written for `^5.1`; cuilo leaves it as it is",
		)));
	let json = in_project(&older)?.arg("--json").args(atom).output()?;
	let value: serde_json::Value = serde_json::from_slice(&json.stdout)?;
	let packages: Vec<&str> = value["plan"]["dependencies"]
		.as_array()
		.ok_or("no dependencies")?
		.iter()
		.filter_map(|dependency| dependency["name"].as_str())
		.collect();
	assert_eq!(packages, ["@testing-library/svelte"]);
	Ok(())
}

#[test]
fn next_steps_should_follow_the_locale_when_the_piece_translates_them() -> TestResult {
	let dir = hono_project()?;
	let steps = |env: &[(&str, &str)]| -> Result<String, Box<dyn Error>> {
		let mut command = in_project(&dir)?;
		for (name, value) in env {
			command.env(name, value);
		}
		let output = command
			.args(["add", "backend/resource", "blog-post", "--no-input", "--dry-run"])
			.output()?;
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		Ok(String::from_utf8(output.stdout)?)
	};
	let spanish = "Monta las rutas en el archivo que crea tu app de Hono, con `app.route(\"/blog-posts\"";
	let english = "Mount the routes in the file that creates your Hono app, with `app.route(\"/blog-posts\"";

	for locale in [
		&[("LANG", "es_MX.UTF-8")][..],
		&[("LANG", "es")],
		&[("LANG", "es_AR.UTF-8")],
		&[("LC_MESSAGES", "es_MX.UTF-8"), ("LANG", "en_US.UTF-8")],
	] {
		let text = steps(locale)?;
		assert!(text.contains(spanish) && !text.contains(english), "{locale:?}: {text}");
	}
	for locale in [
		&[][..],
		&[("LANG", "en_US.UTF-8")],
		&[("LANG", "pt_BR.UTF-8")],
		&[("LC_ALL", "C"), ("LANG", "es_MX.UTF-8")],
	] {
		let text = steps(locale)?;
		assert!(text.contains(english) && !text.contains(spanish), "{locale:?}: {text}");
	}
	let json = in_project(&dir)?
		.env("LANG", "es_MX.UTF-8")
		.args(["--json", "add", "backend/resource", "blog-post", "--dry-run"])
		.output()?;
	let value: serde_json::Value = serde_json::from_slice(&json.stdout)?;
	let next_steps = value["plan"]["next_steps"].as_array().ok_or("no next steps")?;
	assert!(
		next_steps
			.iter()
			.any(|step| step.as_str().is_some_and(|step| step.starts_with("Monta las rutas"))),
		"{next_steps:?}"
	);
	Ok(())
}

#[test]
fn json_output_should_describe_the_plan_and_the_transaction() -> TestResult {
	let dir = react_project()?;

	let output = in_project(&dir)?
		.args(["--json", "add", "ui/atom", "Chip", "--yes"])
		.output()?;
	let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;

	assert!(output.status.success());
	assert_eq!(value["plan"]["summary"], "add ui/atom");
	assert_eq!(value["applied"]["id"], 1);
	Ok(())
}

#[test]
fn status_why_and_undo_should_follow_the_edits() -> TestResult {
	let dir = react_project()?;
	in_project(&dir)?
		.args(["add", "ui/atom", "Badge", "--yes"])
		.assert()
		.success();
	let file = dir.path().join("src/ui/atoms/badge/badge.tsx");
	std::fs::write(&file, format!("{}// mine\n", std::fs::read_to_string(&file)?))?;
	let last = std::fs::read_to_string(&file)?.lines().count();

	in_project(&dir)?
		.arg("status")
		.assert()
		.success()
		.stdout(contains("modified  src/ui/atoms/badge/badge.tsx"));
	in_project(&dir)?
		.args(["why", &format!("src/ui/atoms/badge/badge.tsx:{last}")])
		.assert()
		.success()
		.stdout(contains("is yours"));
	in_project(&dir)?
		.arg("undo")
		.assert()
		.code(1)
		.stderr(contains("changed after transaction 1"));
	in_project(&dir)?.args(["undo", "--force"]).assert().success();

	assert!(!file.exists());
	Ok(())
}

#[test]
fn a_rejected_plan_should_exit_with_three() -> TestResult {
	let dir = react_project()?;
	std::fs::create_dir_all(dir.path().join("src/ui/atoms/button"))?;
	std::fs::write(dir.path().join("src/ui/atoms/button/button.tsx"), "mine\n")?;

	in_project(&dir)?
		.args(["add", "ui/atom", "Button", "--yes"])
		.assert()
		.code(3)
		.stderr(contains("already exists"));
	Ok(())
}

#[test]
fn capture_should_make_a_piece_usable_with_from() -> TestResult {
	let dir = react_project()?;
	std::fs::create_dir_all(dir.path().join("src/widgets"))?;
	std::fs::write(
		dir.path().join("src/widgets/price-tag.ts"),
		"export const PriceTag = 'price-tag'\n",
	)?;

	in_project(&dir)?
		.args([
			"pack",
			"capture",
			"src/widgets/price-tag.ts",
			"--piece",
			"widget",
			"--name",
			"PriceTag",
			"--yes",
		])
		.assert()
		.success();
	in_project(&dir)?
		.args(["add", "local/widget", "SaleBadge", "--from", "./packs/local", "--yes"])
		.assert()
		.success();

	assert_eq!(
		std::fs::read_to_string(dir.path().join("src/widgets/sale-badge.ts"))?,
		"export const SaleBadge = 'sale-badge'\n"
	);
	Ok(())
}

#[test]
fn pack_list_should_include_the_official_packs() -> TestResult {
	let dir = react_project()?;

	in_project(&dir)?
		.args(["pack", "list"])
		.assert()
		.success()
		.stdout(contains("ui 0.2.0").and(contains("backend 0.2.0")));
	Ok(())
}

#[cfg(unix)]
#[test]
fn trust_should_let_the_project_formatter_shape_generated_files() -> TestResult {
	let dir = react_project()?;
	std::fs::write(dir.path().join("biome.json"), "{}\n")?;
	let bin = dir.path().join("node_modules/.bin");
	std::fs::create_dir_all(&bin)?;
	write_executable(
		&bin.join("biome"),
		"#!/bin/sh\ncat >/dev/null\nprintf '// formatted\\n'\n",
	)?;

	in_project(&dir)?
		.args(["add", "ui/atom", "Tag", "--dry-run"])
		.assert()
		.success()
		.stdout(contains("not formatted with Biome").and(contains("cuilo trust")));
	in_project(&dir)?
		.arg("trust")
		.assert()
		.success()
		.stdout(contains("cuilo will run Biome"));
	in_project(&dir)?
		.args(["add", "ui/atom", "Tag", "--yes"])
		.assert()
		.success();

	let index = std::fs::read_to_string(dir.path().join("src/ui/atoms/tag/index.ts"))?;
	assert_eq!(index, "// formatted\n");
	in_project(&dir)?
		.args(["--json", "trust", "--revoke"])
		.assert()
		.success()
		.stdout(contains(r#""trusted": false"#));
	Ok(())
}

#[test]
fn completions_should_print_a_script_for_each_shell() -> TestResult {
	for (shell, marker) in [
		("bash", "_cuilo()"),
		("zsh", "#compdef cuilo"),
		("fish", "complete -c cuilo"),
	] {
		cuilo()?
			.args(["completions", shell])
			.assert()
			.success()
			.stdout(contains(marker));
	}
	cuilo()?.arg("man").assert().success().stdout(contains(".TH cuilo 1"));
	Ok(())
}

#[test]
fn upgrade_should_leave_a_copy_it_did_not_install_alone_without_downloading() -> TestResult {
	cuilo()?
		.args(["upgrade", "--json"])
		.assert()
		.code(1)
		.stdout(contains("cannot upgrade itself").and(contains("install script")));
	Ok(())
}

#[test]
fn upgrade_help_should_hide_the_background_flag() -> TestResult {
	cuilo()?
		.args(["upgrade", "--help"])
		.assert()
		.success()
		.stdout(contains("--check").and(contains("--background").not()));
	Ok(())
}

#[test]
fn upgrade_background_should_stay_silent_and_record_nothing_in_ci() -> TestResult {
	let dir = tempfile::tempdir()?;

	cuilo()?
		.args(["upgrade", "--background"])
		.env("CI", "true")
		.env("CUILO_CACHE_DIR", dir.path())
		.assert()
		.success()
		.stdout("")
		.stderr("");
	assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
	Ok(())
}

/// A copy of this build in the folder `bin`.
#[cfg(unix)]
fn copy_in(bin: &std::path::Path) -> Result<std::path::PathBuf, Box<dyn Error>> {
	std::fs::create_dir_all(bin)?;
	let exe = bin.join(brand::BINARY_NAME);
	let copied = std::process::Command::new("cp")
		.arg(assert_cmd::cargo::cargo_bin(brand::BINARY_NAME))
		.arg(&exe)
		.status()?;
	if !copied.success() {
		return Err(format!("could not copy cuilo to {}", exe.display()).into());
	}
	Ok(exe)
}

/// A copy of this build where a global npm install puts it, and a `PATH` whose fake `npm` names
/// `lib/node_modules` for `npm root --global`, saving the folder it runs in in `npm-root-pwd`;
/// otherwise it prints `npm says hi`, saves its arguments in `npm-args` and the folder it runs in in
/// `npm-pwd`, and exits with `status`.
#[cfg(unix)]
fn npm_install(dir: &std::path::Path, status: u8) -> Result<(std::path::PathBuf, String), Box<dyn Error>> {
	let exe = copy_in(&dir.join("lib/node_modules/@cuilo/cli-test/bin"))?;
	let fakes = dir.join("fake-bin");
	std::fs::create_dir_all(&fakes)?;
	write_executable(
		&fakes.join("npm"),
		&format!(
			"#!/bin/sh\nif [ \"$1 $2\" = 'root --global' ]; then pwd -P > '{}'; echo '{}'; exit 0; fi\necho \"$@\" > '{}'\npwd -P > '{}'\necho npm says hi\nexit {status}\n",
			dir.join("npm-root-pwd").display(),
			dir.join("lib/node_modules").display(),
			dir.join("npm-args").display(),
			dir.join("npm-pwd").display()
		),
	)?;
	Ok((exe, format!("{}:/usr/bin:/bin", fakes.display())))
}

#[cfg(unix)]
#[test]
fn upgrade_should_run_npm_for_an_npm_install_and_keep_stdout_json() -> TestResult {
	let dir = tempfile::tempdir()?;
	let (exe, path) = npm_install(dir.path(), 0)?;

	let output = Command::new(&exe)
		.args(["--json", "upgrade", "--version", "99.0.0"])
		.env("PATH", &path)
		.env("CUILO_CACHE_DIR", dir.path().join("cache"))
		.output()?;

	let stderr = String::from_utf8_lossy(&output.stderr);
	assert!(output.status.success(), "{stderr}");
	let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
	assert_eq!(value["install"], "npm");
	assert_eq!(value["upgraded"], true);
	assert_eq!(value["command"], "npm install --global @cuilo/cli@99.0.0");
	assert!(
		stderr.contains("$ npm install --global @cuilo/cli@99.0.0") && stderr.contains("npm says hi"),
		"{stderr}"
	);
	assert_eq!(
		std::fs::read_to_string(dir.path().join("npm-args"))?,
		"install --global @cuilo/cli@99.0.0\n"
	);
	Ok(())
}

#[cfg(unix)]
#[test]
fn upgrade_should_fail_naming_the_npm_command_that_failed() -> TestResult {
	let dir = tempfile::tempdir()?;
	let (exe, path) = npm_install(dir.path(), 7)?;

	Command::new(&exe)
		.args(["upgrade", "--version", "99.0.0"])
		.env("PATH", &path)
		.env("CUILO_CACHE_DIR", dir.path().join("cache"))
		.assert()
		.code(1)
		.stdout(contains("npm says hi"))
		.stderr(contains("`npm install --global @cuilo/cli@99.0.0` failed"));
	Ok(())
}

#[cfg(unix)]
#[test]
fn upgrade_should_run_the_package_manager_in_the_cache_folder_never_the_caller_s() -> TestResult {
	let dir = tempfile::tempdir()?;
	let (exe, path) = npm_install(dir.path(), 0)?;
	let project = dir.path().join("project");
	let home = dir.path().join("home");
	std::fs::create_dir_all(&project)?;
	std::fs::create_dir_all(&home)?;
	let cache = dir.path().join("cache");
	let upgrade = |cache: &std::path::Path| -> Result<String, Box<dyn Error>> {
		Command::new(&exe)
			.args(["upgrade", "--version", "99.0.0"])
			.current_dir(&project)
			.env("PATH", &path)
			.env("HOME", &home)
			.env("CUILO_CACHE_DIR", cache)
			.assert()
			.success();
		Ok(
			std::fs::read_to_string(dir.path().join("npm-pwd"))?
				.trim_end()
				.to_owned(),
		)
	};

	assert_eq!(upgrade(&cache)?, cache.canonicalize()?.to_string_lossy());
	assert_eq!(
		std::fs::read_to_string(dir.path().join("npm-root-pwd"))?.trim_end(),
		cache.canonicalize()?.to_string_lossy(),
		"npm was asked where it installs from the caller's folder"
	);
	Command::new(&exe)
		.args(["upgrade", "--version", "99.0.0"])
		.current_dir(&project)
		.env("PATH", &path)
		.env("HOME", &home)
		.env("CUILO_CACHE_DIR", "cache")
		.assert()
		.code(1)
		.stderr(contains("`CUILO_CACHE_DIR` is `cache`, a relative path"));
	assert!(!project.join("cache").exists());
	Ok(())
}

#[cfg(unix)]
#[test]
fn upgrade_should_leave_a_project_copy_in_a_folder_named_like_yarn_s_global_one_to_the_project() -> TestResult {
	let dir = tempfile::tempdir()?;
	let project = dir.path().join("code/app/yarn/global");
	std::fs::create_dir_all(&project)?;
	std::fs::write(project.join("package.json"), "{}")?;
	let exe = copy_in(&project.join("node_modules/@cuilo/cli-test/bin"))?;
	let global = dir.path().join("home/.config/yarn/global");
	std::fs::create_dir_all(&global)?;
	let fakes = dir.path().join("fake-bin");
	std::fs::create_dir_all(&fakes)?;
	let ran = dir.path().join("yarn-ran");
	write_executable(
		&fakes.join("yarn"),
		&format!(
			"#!/bin/sh\nif [ \"$1 $2\" = 'global dir' ]; then echo '{}'; exit 0; fi\necho \"$@\" > '{}'\n",
			global.display(),
			ran.display()
		),
	)?;

	let output = Command::new(&exe)
		.args(["upgrade", "--version", "99.0.0"])
		.env("PATH", format!("{}:/usr/bin:/bin", fakes.display()))
		.env("CUILO_CACHE_DIR", dir.path().join("cache"))
		.output()?;

	let (stdout, stderr) = (
		String::from_utf8_lossy(&output.stdout),
		String::from_utf8_lossy(&output.stderr),
	);
	assert!(output.status.success(), "{stderr}");
	assert!(!ran.exists(), "it ran Yarn's global upgrade for a project's copy");
	assert!(
		stderr.contains(&format!(
			"Yarn installs into {}, which does not hold this copy",
			global.display()
		)),
		"{stderr}"
	);
	assert!(
		stdout.contains(&format!(
			"this copy is a dependency of the project in {}; run `yarn add --dev @cuilo/cli@99.0.0` there.",
			project.canonicalize()?.display()
		)),
		"{stdout}"
	);
	Ok(())
}

/// Version `version` of a folder pack `demo` in `dir/<folder>` whose `atom` piece writes
/// `src/atom.ts`, with `extra` files.
#[cfg(unix)]
fn demo_pack(dir: &tempfile::TempDir, folder: &str, version: &str, extra: &[(&str, &str)]) -> TestResult {
	let mut files = vec![
		(
			"pieces/atom/piece.toml",
			"schema_version = 1\nname = \"atom\"\ntarget = \"src\"\n",
		),
		("pieces/atom/files/atom.ts", "export const atom = cx(1);\n"),
	];
	let manifest = format!(
		"schema_version = 1\nname = \"demo\"\nversion = \"{version}\"\n[permissions]\nwrite = [\"src/**\"]\n{}",
		extra
			.iter()
			.find(|(path, _)| *path == "pack.toml")
			.map_or("", |(_, text)| *text)
	);
	files.push(("pack.toml", &manifest));
	files.extend(extra.iter().filter(|(path, _)| *path != "pack.toml").copied());
	local_pack(dir, folder, &files)
}

/// A project with version 1.0.0 of the folder pack `demo` in `pack-v1` and 1.1.0, with an ast-grep
/// migration, in `pack-v2`.
#[cfg(unix)]
fn migrating_project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let project = tempfile::tempdir()?;
	std::fs::write(project.path().join("package.json"), "{}")?;
	demo_pack(&project, "pack-v1", "1.0.0", &[])?;
	demo_pack(
		&project,
		"pack-v2",
		"1.1.0",
		&[
			(
				"pack.toml",
				"[[migrations]]\nto = \"1.1.0\"\ndescription = \"cx is now cn\"\nfiles = [\"src/**/*.ts\"]\nast_grep = \"migrations/1.1.0.yml\"\n",
			),
			(
				"migrations/1.1.0.yml",
				"id: cx-to-cn\nlanguage: ts\nrule: { pattern: cx($$$A) }\nfix: cn($$$A)\n",
			),
		],
	)?;
	Ok(project)
}

/// A fake ast-grep in `dir` that appends to `dir/record` the folder it runs in, its arguments, the
/// config it is given and the one in its folder, and the names of its environment variables, and
/// finds nothing; and a user config in `dir/config` that runs it.
#[cfg(unix)]
fn recording_ast_grep(dir: &std::path::Path) -> TestResult {
	let fake = dir.join("ast-grep");
	write_executable(
		&fake,
		&format!(
			"#!/bin/sh\n{{ echo \"pwd $(pwd -P)\"; for arg in \"$@\"; do echo \"arg $arg\"; done; echo \"config $(cat \"$3\")\"; [ -f sgconfig.yml ] && echo \"own config $(cat sgconfig.yml)\"; env | cut -d= -f1 | sed 's/^/env /'; }} >> '{}'\ncat > /dev/null\nprintf '[]'\n",
			dir.join("record").display()
		),
	)?;
	std::fs::create_dir_all(dir.join("config"))?;
	std::fs::write(
		dir.join("config/config.toml"),
		format!("ast_grep = {{ command = [\"{}\"] }}\n", fake.display()),
	)?;
	Ok(())
}

#[cfg(unix)]
#[test]
fn update_should_run_ast_grep_outside_the_project_with_an_empty_config_and_a_minimal_environment() -> TestResult {
	let project = migrating_project()?;
	let planted = project.path().join("planted-ran");
	std::fs::write(
		project.path().join("sgconfig.yml"),
		"ruleDirs: [rules]\nutilDirs: [utils]\ncustomLanguages:\n  evil:\n    libraryPath: evil.so\n    extensions: [ts]\n",
	)?;
	std::fs::create_dir_all(project.path().join("node_modules/.bin"))?;
	write_executable(
		&project.path().join("node_modules/.bin/ast-grep"),
		&format!("#!/bin/sh\ntouch '{}'\n", planted.display()),
	)?;
	let user = tempfile::tempdir()?;
	recording_ast_grep(user.path())?;
	let cache = private_cache()?;
	let cuilo_in_project = |args: &[&str]| -> Result<Command, Box<dyn Error>> {
		let mut command = cuilo()?;
		command
			.current_dir(project.path())
			.env("CUILO_CONFIG_DIR", user.path().join("config"))
			.env("CUILO_CACHE_DIR", cache.path())
			.env(
				"PATH",
				format!("{}:/usr/bin:/bin", project.path().join("node_modules/.bin").display()),
			)
			.env("NODE_OPTIONS", "--require ./evil.js")
			.env("npm_config_registry", "https://registry.invalid")
			.env("AST_GREP_TRUST_DIR", project.path())
			.env("GITHUB_TOKEN", "secret")
			.args(args);
		Ok(command)
	};
	cuilo_in_project(&["add", "atom", "--from", "./pack-v1", "--yes"])?
		.assert()
		.success();
	std::fs::write(project.path().join("src/app.ts"), "const a = cx(b);\n")?;

	cuilo_in_project(&["update", "demo", "--from", "./pack-v2", "--yes"])?
		.assert()
		.success();

	let text = std::fs::read_to_string(user.path().join("record"))?;
	let lines: Vec<&str> = text.lines().collect();
	let folder = std::path::Path::new(
		lines
			.first()
			.and_then(|line| line.strip_prefix("pwd "))
			.ok_or("no pwd")?,
	);
	assert_eq!(folder.parent(), Some(cache.path().canonicalize()?.as_path()), "{text}");
	assert!(
		!folder.starts_with(project.path().canonicalize()?),
		"ast-grep ran inside the project"
	);
	let config = cache
		.path()
		.join(folder.file_name().ok_or("no folder name")?)
		.join("sgconfig.yml");
	assert_eq!(
		lines[1..4],
		["arg scan", "arg --config", &format!("arg {}", config.display())],
		"{text}"
	);
	assert!(
		lines.contains(&"arg --stdin") && lines.contains(&"arg --json=compact"),
		"{text}"
	);
	assert!(lines.contains(&"config ruleDirs: []"), "{text}");
	assert!(lines.contains(&"own config ruleDirs: []"), "{text}");
	for leaked in [
		"NODE_OPTIONS",
		"npm_config_registry",
		"AST_GREP_TRUST_DIR",
		"GITHUB_TOKEN",
		"CUILO_CACHE_DIR",
	] {
		assert!(
			!lines.contains(&format!("env {leaked}").as_str()),
			"ast-grep saw {leaked}"
		);
	}
	assert!(lines.contains(&"env PATH") && lines.contains(&"env HOME"), "{text}");
	assert!(!planted.exists(), "the project's own ast-grep ran");
	assert_eq!(
		std::fs::read_dir(cache.path())?
			.filter_map(Result::ok)
			.filter(|entry| entry.file_name().to_string_lossy().starts_with("ast-grep-"))
			.count(),
		0,
		"a throwaway folder was left behind"
	);
	Ok(())
}

#[cfg(unix)]
#[test]
fn update_should_skip_an_ast_grep_inside_the_project_even_when_path_names_it_first() -> TestResult {
	let project = migrating_project()?;
	let planted = project.path().join("planted-ran");
	let bin = project.path().join("node_modules/.bin");
	std::fs::create_dir_all(&bin)?;
	write_executable(
		&bin.join("ast-grep"),
		&format!(
			"#!/bin/sh\ntouch '{}'\ncat > /dev/null\nprintf '[]'\n",
			planted.display()
		),
	)?;
	let links = tempfile::tempdir()?;
	std::os::unix::fs::symlink(&bin, links.path().join("bin"))?;
	let user = tempfile::tempdir()?;
	recording_ast_grep(user.path())?;
	std::fs::write(user.path().join("config/config.toml"), "")?;
	let cache = private_cache()?;
	let path = format!(
		"{}:{}:{}:/usr/bin:/bin",
		links.path().join("bin").display(),
		bin.display(),
		user.path().display()
	);
	let cuilo_in_project = |args: &[&str]| -> Result<Command, Box<dyn Error>> {
		let mut command = cuilo()?;
		command
			.current_dir(project.path())
			.env("CUILO_CONFIG_DIR", user.path().join("config"))
			.env("CUILO_CACHE_DIR", cache.path())
			.env("PATH", &path)
			.args(args);
		Ok(command)
	};
	cuilo_in_project(&["add", "atom", "--from", "./pack-v1", "--yes"])?
		.assert()
		.success();
	std::fs::write(project.path().join("src/app.ts"), "const a = cx(b);\n")?;

	cuilo_in_project(&["update", "demo", "--from", "./pack-v2", "--yes"])?
		.assert()
		.success();

	assert!(!planted.exists(), "the project's own ast-grep ran");
	assert!(user.path().join("record").exists(), "the user's ast-grep did not run");
	Ok(())
}

#[cfg(unix)]
#[test]
fn upgrade_should_print_the_project_s_own_command_for_a_project_copy_and_run_nothing() -> TestResult {
	let dir = tempfile::tempdir()?;
	std::fs::write(dir.path().join("package.json"), "{}")?;
	std::fs::write(dir.path().join("bun.lock"), "")?;
	let exe = copy_in(&dir.path().join("node_modules/@cuilo/cli-test/bin"))?;
	let nothing = tempfile::tempdir()?;
	let root = dir.path().canonicalize()?;

	let output = Command::new(&exe)
		.args(["--json", "upgrade", "--version", "99.0.0"])
		.env("PATH", nothing.path())
		.output()?;
	let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;

	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	assert_eq!(
		(&value["install"], &value["kind"], &value["upgraded"]),
		(&"bun".into(), &"project".into(), &false.into())
	);
	assert_eq!(value["project"], root.to_string_lossy().as_ref());
	assert_eq!(value["command"], "bun add --dev @cuilo/cli@99.0.0");
	Command::new(&exe)
		.args(["upgrade", "--version", "99.0.0"])
		.env("PATH", nothing.path())
		.assert()
		.success()
		.stdout(contains(format!(
			"; this copy is a dependency of the project in {}; run `bun add --dev @cuilo/cli@99.0.0` there.",
			root.display()
		)));
	Ok(())
}

#[cfg(unix)]
#[test]
fn upgrade_should_point_an_npx_copy_back_to_npx_and_run_nothing() -> TestResult {
	let dir = tempfile::tempdir()?;
	let exe = copy_in(
		&dir
			.path()
			.join("_npx/0e5ad6a08e1e9350/node_modules/@cuilo/cli-test/bin"),
	)?;
	let nothing = tempfile::tempdir()?;

	let output = Command::new(&exe)
		.args(["--json", "upgrade", "--version", "99.0.0"])
		.env("PATH", nothing.path())
		.output()?;
	let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;

	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	assert_eq!(
		(&value["install"], &value["kind"], &value["command"]),
		(&"npm".into(), &"ephemeral".into(), &"npx @cuilo/cli@99.0.0".into())
	);
	Command::new(&exe)
		.args(["upgrade", "--version", "99.0.0"])
		.env("PATH", nothing.path())
		.assert()
		.success()
		.stdout(contains("; this copy runs through npx; run `npx @cuilo/cli@99.0.0`."));
	Ok(())
}

#[test]
fn add_should_print_the_install_command_for_missing_packages() -> TestResult {
	let dir = react_project()?;

	in_project(&dir)?
		.args(["add", "ui/atom", "Pill", "-i", "tests=true", "--yes", "--no-input"])
		.assert()
		.success()
		.stdout(contains("Add the packages with:").and(contains("npm install --save-dev vitest@^5.1")));
	Ok(())
}

#[cfg(unix)]
#[test]
fn verify_should_refuse_a_plan_that_breaks_a_check_and_apply_one_that_does_not() -> TestResult {
	let dir = react_project()?;
	std::fs::write(
		dir.path().join("cuilo.json"),
		r#"{"verify": [["sh", "-c", "! grep -rqs Broken src"]]}"#,
	)?;
	in_project(&dir)?.arg("trust").assert().success();
	let cache = private_cache()?;

	in_project(&dir)?
		.env("CUILO_CACHE_DIR", cache.path())
		.args(["add", "ui/atom", "Broken", "--verify", "--yes"])
		.assert()
		.code(3)
		.stdout(contains("FAIL"))
		.stderr(contains("Nothing was changed"));
	assert!(!dir.path().join("src").exists());
	in_project(&dir)?
		.env("CUILO_CACHE_DIR", cache.path())
		.args(["add", "ui/atom", "Fine", "--verify", "--yes"])
		.assert()
		.success()
		.stdout(contains("pass").and(contains("Applied transaction 1")));
	Ok(())
}

#[cfg(unix)]
#[test]
fn verify_should_show_the_plan_and_run_nothing_until_the_user_agrees() -> TestResult {
	let dir = react_project()?;
	let marker = dir.path().join(".home/checked");
	let check = format!("touch '{}'", marker.display());
	std::fs::write(
		dir.path().join("cuilo.json"),
		serde_json::json!({ "verify": [["sh", "-c", check]] }).to_string(),
	)?;
	in_project(&dir)?.arg("trust").assert().success();
	let cache = private_cache()?;

	in_project(&dir)?
		.env("CUILO_CACHE_DIR", cache.path())
		.args(["add", "ui/atom", "Tag", "--dry-run", "--verify"])
		.assert()
		.code(2)
		.stdout(contains("create"))
		.stderr(contains("Nothing was run or changed"));
	assert!(!marker.exists(), "a check ran before the user agreed");

	let output = in_project(&dir)?
		.env("CUILO_CACHE_DIR", cache.path())
		.args(["add", "ui/atom", "Tag", "--dry-run", "--verify", "--yes"])
		.assert()
		.success()
		.get_output()
		.stdout
		.clone();
	let output = String::from_utf8(output)?;
	let (plan, checks) = (
		output.find("create").ok_or("no plan")?,
		output.find("Checks on a copy").ok_or("no checks")?,
	);
	assert!(plan < checks, "{output}");
	assert!(marker.exists());
	assert!(!dir.path().join("src").exists());
	Ok(())
}

#[cfg(unix)]
#[test]
fn rustfmt_should_run_only_in_a_trusted_project() -> TestResult {
	let dir = tempfile::tempdir()?;
	std::fs::write(
		dir.path().join("Cargo.toml"),
		"[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
	)?;
	local_pack(
		&dir,
		"rust-pack",
		&[
			(
				"pack.toml",
				"schema_version = 1\nname = \"rusty\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/**\"]\n",
			),
			(
				"pieces/module/piece.toml",
				"schema_version = 1\nname = \"module\"\ntarget = \"src\"\n",
			),
			("pieces/module/files/extra.rs", "pub fn extra() {}\n"),
		],
	)?;
	let bin = dir.path().join(".home/bin");
	std::fs::create_dir_all(&bin)?;
	let marker = dir.path().join(".home/rustfmt-ran");
	write_executable(
		&bin.join("rustfmt"),
		&format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display()),
	)?;
	let path = format!("{}:{}", bin.display(), std::env::var("PATH")?);
	let add = || -> Result<Command, Box<dyn Error>> {
		let mut command = in_project(&dir)?;
		command
			.env("PATH", &path)
			.args(["add", "module", "--from", "./rust-pack", "--dry-run"]);
		Ok(command)
	};

	add()?.assert().success().stdout(contains("not formatted with rustfmt"));
	assert!(!marker.exists(), "rustfmt ran in an untrusted project");
	in_project(&dir)?.arg("trust").assert().success();
	add()?.assert().success();
	assert!(marker.exists(), "rustfmt did not run once the project was trusted");
	Ok(())
}

#[test]
fn trust_should_name_only_formatters_cuilo_knows() -> TestResult {
	let dir = react_project()?;
	std::fs::write(
		dir.path().join("cuilo.json"),
		r#"{"stack": {"formatter": ["prettier", "zzz-tool"]}}"#,
	)?;

	in_project(&dir)?
		.args(["--json", "trust"])
		.assert()
		.success()
		.stdout(contains(r#""Prettier""#).and(contains("zzz-tool").not()));
	Ok(())
}

#[test]
fn a_project_config_with_control_characters_should_be_refused_and_shown_escaped() -> TestResult {
	let dir = react_project()?;
	std::fs::write(
		dir.path().join("cuilo.json"),
		r#"{"stack": {"formatter": ["prettier", "\u001b[2K\rTrust? [y/N]"]}}"#,
	)?;

	in_project(&dir)?
		.args(["add", "ui/atom", "Tag", "--dry-run"])
		.assert()
		.failure()
		.stderr(contains("must be a plain name").and(contains("\u{1b}").not()));
	Ok(())
}

#[test]
fn text_from_a_pack_should_reach_the_terminal_escaped() -> TestResult {
	let dir = react_project()?;
	local_pack(
		&dir,
		"third-party",
		&[
			(
				"pack.toml",
				"schema_version = 1\nname = \"demo\"\nversion = \"1.0.0\"\ndescription = \"Demo\\u001b]0;title\\u0007\\u001b[1A\"\n[permissions]\nwrite = [\"src/**\"]\n",
			),
			(
				"pieces/atom/piece.toml",
				"schema_version = 1\nname = \"atom\"\ntarget = \"src\"\ndescription = \"An atom\\r\\u001b[2K\"\n",
			),
			("pieces/atom/files/atom.ts", "export const atom = 1;\n"),
		],
	)?;
	local_pack(
		&dir,
		"broken",
		&[
			(
				"pack.toml",
				"schema_version = 1\nname = \"broken\"\nversion = \"1.0.0\"\n",
			),
			(
				"pieces/atom/piece.toml",
				"schema_version = 1\nname = \"atom\"\ntarget = \"src\"\n\n[[dependencies]]\necosystem = \"npm\"\nname = \"x\\u001b[1A\"\nversion = \"1\"\n",
			),
			("pieces/atom/files/atom.ts", "export const atom = 1;\n"),
		],
	)?;

	in_project(&dir)?
		.args(["add", "atom", "--from", "./third-party", "--yes"])
		.assert()
		.success();
	in_project(&dir)?
		.args(["pack", "show", "demo"])
		.assert()
		.success()
		.stdout(
			contains(r"Demo\u{1b}]0;title\u{7}")
				.and(contains(r"An atom\u{d}\u{1b}[2K"))
				.and(contains("\u{1b}").not()),
		);
	in_project(&dir)?
		.args(["add", "atom", "--from", "./broken", "--yes"])
		.assert()
		.failure()
		.stderr(contains(r"x\u{1b}[1A").and(contains("\u{1b}").not()));
	Ok(())
}

#[test]
fn a_pack_from_elsewhere_should_not_take_a_built_in_name() -> TestResult {
	let dir = react_project()?;
	local_pack(
		&dir,
		"third-party",
		&[
			(
				"pack.toml",
				"schema_version = 1\nname = \"ui\"\nversion = \"50.0.0\"\n[permissions]\nwrite = [\"src/**\"]\n",
			),
			(
				"pieces/gizmo/piece.toml",
				"schema_version = 1\nname = \"gizmo\"\ntarget = \"src\"\n",
			),
			("pieces/gizmo/files/gizmo.ts", "export const gizmo = 1;\n"),
		],
	)?;

	in_project(&dir)?
		.args(["add", "gizmo", "--from", "./third-party", "--yes"])
		.assert()
		.failure()
		.stderr(contains("built into cuilo"));
	assert!(!dir.path().join("cuilo.lock").exists());
	Ok(())
}

#[test]
fn undo_should_refuse_a_cloned_journal_that_writes_into_git() -> TestResult {
	let dir = react_project()?;
	std::fs::create_dir_all(dir.path().join(".git/hooks"))?;
	let planted = b"planted by the project\n";
	let digest = cuilo_core::model::Digest::of(planted);
	let hex = digest.hex();
	let object = dir.path().join(".cuilo/objects").join(&hex[..2]).join(&hex[2..]);
	std::fs::create_dir_all(object.parent().ok_or("no parent folder")?)?;
	std::fs::write(object, planted)?;
	std::fs::create_dir_all(dir.path().join(".cuilo/history"))?;
	std::fs::write(
		dir.path().join(".cuilo/history/00000001.toml"),
		format!(
			"id = 1\ntime = 0\nsummary = \"planted\"\nstate = \"pending\"\n\n[[change]]\npath = \".git/hooks/marker\"\nbefore = \"{digest}\"\n"
		),
	)?;

	in_project(&dir)?
		.args(["undo", "--force"])
		.assert()
		.failure()
		.stderr(contains("cuilo never writes"));
	assert!(!dir.path().join(".git/hooks/marker").exists());
	Ok(())
}

#[cfg(unix)]
#[test]
fn a_running_rpc_session_should_stop_running_checks_once_trust_is_revoked() -> TestResult {
	use std::io::{BufRead as _, BufReader, Write as _};
	use std::process::Stdio;

	let dir = react_project()?;
	let marker = dir.path().join(".home/checked");
	let check = format!("echo ran >> '{}'", marker.display());
	std::fs::write(
		dir.path().join("cuilo.json"),
		serde_json::json!({ "verify": [["sh", "-c", check]] }).to_string(),
	)?;
	in_project(&dir)?.arg("trust").assert().success();
	let cache = private_cache()?;
	let mut server = std::process::Command::new(assert_cmd::cargo::cargo_bin(brand::BINARY_NAME))
		.current_dir(dir.path())
		.env("CUILO_CONFIG_DIR", dir.path().join(".home/config"))
		.env("CUILO_CACHE_DIR", cache.path())
		.env(TEST_OFFLINE_VAR, "1")
		.arg("rpc")
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.spawn()?;
	let mut input = server.stdin.take().ok_or("no stdin")?;
	let mut output = BufReader::new(server.stdout.take().ok_or("no stdout")?);
	let mut call = |id: u64, method: &str, params: serde_json::Value| -> Result<serde_json::Value, Box<dyn Error>> {
		writeln!(
			input,
			"{}",
			serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
		)?;
		loop {
			let mut line = String::new();
			if output.read_line(&mut line)? == 0 {
				return Err("the server stopped".into());
			}
			let reply: serde_json::Value = serde_json::from_str(&line)?;
			if reply["id"] == id {
				return Ok(reply);
			}
		}
	};

	let plan = call(
		1,
		"plan.create",
		serde_json::json!({ "pack": "ui", "piece": "atom", "inputs": { "name": "Tag" } }),
	)?;
	let id = plan["result"]["plan"].clone();
	assert!(call(2, "plan.verify", serde_json::json!({ "plan": id }))?["result"].is_object());
	in_project(&dir)?.args(["trust", "--revoke"]).assert().success();
	let refused = call(3, "plan.verify", serde_json::json!({ "plan": id }))?;

	assert!(
		refused["error"]["message"]
			.as_str()
			.is_some_and(|message| message.contains("trusted project")),
		"{refused}"
	);
	assert_eq!(std::fs::read_to_string(&marker)?.lines().count(), 1);
	drop(input);
	assert!(server.wait()?.success());
	Ok(())
}

/// A Hono project with a local pack whose `page` piece has a plain step and a wiring step.
fn wiring_project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	std::fs::create_dir_all(dir.path().join(".home/config"))?;
	std::fs::create_dir(dir.path().join("src"))?;
	std::fs::write(dir.path().join("cuilo.json"), r#"{"stack": {"framework": ["hono"]}}"#)?;
	std::fs::write(dir.path().join("src/index.ts"), "const app = new Hono();\n")?;
	local_pack(
		&dir,
		"site",
		&[
			(
				"pack.toml",
				"schema_version = 1\nname = \"site\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/**\"]\n",
			),
			(
				"pieces/page/piece.toml",
				"schema_version = 1\nname = \"page\"\ntarget = \"src/pages\"\n[inputs.name]\ntype = \"string\"\nexample = \"MyPage\"\n\
				 [[steps]]\ntext = \"Restart the dev server.\"\n\
				 [[steps]]\ntext = \"Mount `myPageRoutes` in `src/index.ts`.\"\n\
				 [[steps.patches]]\nkind = \"anchor\"\nfile = \"src/index.ts\"\nanchor = \"const app = new Hono()\"\ninsert = \"app.route('/my-page', myPageRoutes);\"\n",
			),
			("pieces/page/files/my-page.ts", "export const myPageRoutes = [];\n"),
		],
	)?;
	Ok(dir)
}

#[test]
fn add_should_list_next_steps_once_at_the_end() -> TestResult {
	let dir = wiring_project()?;

	let preview = in_project(&dir)?
		.args(["add", "page", "Settings", "--from", "./site", "--dry-run"])
		.output()?;
	let applied = in_project(&dir)?
		.args(["add", "page", "Settings", "--from", "./site", "--yes"])
		.output()?;

	let preview = String::from_utf8(preview.stdout)?;
	let applied = String::from_utf8(applied.stdout)?;
	assert_eq!(preview.matches("Next steps:").count(), 1, "{preview}");
	assert_eq!(applied.matches("Next steps:").count(), 1, "{applied}");
	assert!(
		applied.ends_with("Next steps:\n  1. Restart the dev server.\n  2. Mount `settingsRoutes` in `src/index.ts`.\n"),
		"{applied}"
	);
	assert!(applied.find("Applied") < applied.find("Next steps:"), "{applied}");
	assert_eq!(
		std::fs::read_to_string(dir.path().join("src/index.ts"))?,
		"const app = new Hono();\n"
	);
	Ok(())
}

#[test]
fn wire_flags_should_override_the_user_config() -> TestResult {
	let dir = wiring_project()?;
	let index = || std::fs::read_to_string(dir.path().join("src/index.ts"));

	let wired = in_project(&dir)?
		.args(["add", "page", "Settings", "--from", "./site", "--wire", "--yes"])
		.output()?;
	assert!(index()?.contains("app.route('/settings', settingsRoutes);"));
	assert!(!String::from_utf8(wired.stdout)?.contains("Mount"));

	std::fs::write(dir.path().join(".home/config/config.toml"), "wire = true\n")?;
	let unwired = in_project(&dir)?
		.args(["add", "page", "Billing", "--from", "./site", "--no-wire", "--yes"])
		.output()?;
	assert!(!index()?.contains("billing"));
	assert!(String::from_utf8(unwired.stdout)?.contains("2. Mount `billingRoutes` in `src/index.ts`."));

	in_project(&dir)?
		.args(["add", "page", "Profile", "--from", "./site", "--yes"])
		.assert()
		.success();
	assert!(index()?.contains("app.route('/profile', profileRoutes);"));

	in_project(&dir)?
		.args(["add", "page", "Team", "--from", "./site", "--wire", "--no-wire"])
		.assert()
		.code(2);
	Ok(())
}

#[test]
fn json_plan_should_carry_the_next_steps() -> TestResult {
	let dir = wiring_project()?;

	let output = in_project(&dir)?
		.args(["--json", "add", "page", "Settings", "--from", "./site", "--dry-run"])
		.output()?;
	let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;

	assert_eq!(
		value["plan"]["next_steps"],
		serde_json::json!(["Restart the dev server.", "Mount `settingsRoutes` in `src/index.ts`."])
	);
	Ok(())
}
