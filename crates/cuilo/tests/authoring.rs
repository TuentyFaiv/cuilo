//! Black-box tests for pack authoring: `pack new`, `pack keygen`, `pack build`, `pack publish` and `pack ci`. `gh`
//! is always a fake on `PATH`, so no test reaches GitHub.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use cuilo_core::brand;
use cuilo_core::model::Digest;
use cuilo_packs::revocations::TEST_OFFLINE_VAR;
use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::contains;

type TestResult = Result<(), Box<dyn Error>>;

/// The test keys' password; `#` never appears in base64 or in cuilo's key files, so finding it means the
/// password itself was written.
const PASSWORD: &str = "open#sesame-42";

/// A folder for one test: a home with cuilo's config and cache folders, and room for packs and projects.
struct Sandbox {
	dir: tempfile::TempDir,
}

impl Sandbox {
	fn new() -> Result<Self, Box<dyn Error>> {
		let dir = tempfile::tempdir()?;
		fs::create_dir_all(dir.path().join("home"))?;
		fs::write(dir.path().join("home/gitconfig"), "")?;
		Ok(Self { dir })
	}

	fn path(&self) -> &Path {
		self.dir.path()
	}

	fn config_dir(&self) -> PathBuf {
		self.path().join("home/config")
	}

	/// `cuilo` started in `cwd` with this sandbox's config, cache, git config and an empty `gh` login.
	fn cuilo(&self, cwd: &Path) -> Result<Command, Box<dyn Error>> {
		Ok(self.isolated(Command::cargo_bin(brand::BINARY_NAME)?, cwd))
	}

	/// The `run:` script of a release workflow's step, run by `bash` in `cwd` as a GitHub runner whose temporary
	/// folder is `runner` runs it, with the environment of a pack at the top of its repository and its tag `v0.1.0`.
	#[cfg(unix)]
	fn workflow_step(&self, cwd: &Path, runner: &Path, script: &str) -> Command {
		let mut command = self.isolated(Command::new("bash"), cwd);
		command
			.args(["-e", "-c", script])
			.env("RUNNER_TEMP", runner)
			.env("GITHUB_OUTPUT", runner.join("output"))
			.env("GITHUB_REF_NAME", "v0.1.0")
			.env("PACK_DIR", ".")
			.env("TAG_PREFIX", "");
		command
	}

	/// `command` started in `cwd` with this sandbox's config, cache, git config and an empty `gh` login.
	fn isolated(&self, mut command: Command, cwd: &Path) -> Command {
		command
			.current_dir(cwd)
			.env("CUILO_CONFIG_DIR", self.config_dir())
			.env("CUILO_CACHE_DIR", self.path().join("home/cache"))
			.env(TEST_OFFLINE_VAR, "1")
			.env("CUILO_UPDATES", "off")
			.env("NO_COLOR", "1")
			.env("GH_CONFIG_DIR", self.path().join("home/gh"))
			.env("GIT_CONFIG_GLOBAL", self.path().join("home/gitconfig"))
			.env("GIT_CONFIG_NOSYSTEM", "1")
			.env_remove("CUILO_KEY_PASSWORD")
			.env_remove("GH_TOKEN")
			.env_remove("GITHUB_TOKEN")
			.env_remove("LC_ALL")
			.env_remove("LC_MESSAGES")
			.env_remove("LANG");
		command
	}

	/// `pack new acme-ui` in this sandbox, with every answer as a flag.
	fn new_pack(&self) -> Result<PathBuf, Box<dyn Error>> {
		self
			.cuilo(self.path())?
			.args([
				"--no-input",
				"pack",
				"new",
				"acme-ui",
				"--license",
				"MIT",
				"--kind",
				"ui",
			])
			.args(["--description", "Cards for Acme apps."])
			.assert()
			.success();
		Ok(self.path().join("acme-ui"))
	}

	/// A signing key made by `pack keygen` with the password `pw`, and its key id.
	fn keygen(&self) -> Result<String, Box<dyn Error>> {
		let output = self
			.cuilo(self.path())?
			.args(["--json", "pack", "keygen"])
			.env("CUILO_KEY_PASSWORD", PASSWORD)
			.output()?;
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
		Ok(report["key_id"].as_str().ok_or("no key id")?.to_owned())
	}

	/// A Svelte and TypeScript project next to the pack.
	fn svelte_project(&self) -> Result<PathBuf, Box<dyn Error>> {
		let project = self.path().join("app");
		fs::create_dir_all(&project)?;
		fs::write(
			project.join("package.json"),
			r#"{"dependencies": {"svelte": "5"}, "devDependencies": {"typescript": "6"}}"#,
		)?;
		Ok(project)
	}

	/// Trusts `key` in the user config, and refuses every pack it does not sign.
	fn trust(&self, key: &str) -> TestResult {
		fs::create_dir_all(self.config_dir())?;
		fs::write(
			self.config_dir().join("config.toml"),
			format!("[signing]\nrequire = true\nkeys = {{ acme = \"{key}\" }}\n"),
		)?;
		Ok(())
	}
}

fn text(bytes: &[u8]) -> String {
	String::from_utf8_lossy(bytes).into_owned()
}

/// The relative `path`, written with `/`, as cuilo prints a file path on this system.
fn native(path: &str) -> String {
	path.split('/').collect::<PathBuf>().display().to_string()
}

#[test]
fn pack_new_without_a_terminal_should_need_its_answers_as_flags() -> TestResult {
	let sandbox = Sandbox::new()?;

	sandbox
		.cuilo(sandbox.path())?
		.args(["--no-input", "pack", "new", "acme-ui", "--kind", "ui"])
		.assert()
		.code(2)
		.stderr("error: without a terminal, `cuilo pack new` needs --license\n");
	sandbox
		.cuilo(sandbox.path())?
		.args(["pack", "new", "ui", "--license", "MIT", "--kind", "ui"])
		.assert()
		.failure()
		.stderr(contains("the name of a pack built into cuilo"));

	assert!(!sandbox.path().join("acme-ui").exists());
	assert!(!sandbox.path().join("ui").exists());
	Ok(())
}

#[test]
fn pack_new_should_write_a_pack_that_builds_and_refuse_a_folder_in_use() -> TestResult {
	let sandbox = Sandbox::new()?;

	sandbox
		.cuilo(sandbox.path())?
		.args(["pack", "new", "acme-ui", "--license", "MIT", "--kind", "ui"])
		.assert()
		.success()
		.stdout(
			contains("Created pack acme-ui in acme-ui:")
				.and(contains("  .github/workflows/release.yml\n"))
				.and(contains("add the secrets CUILO_PACK_KEY and CUILO_KEY_PASSWORD"))
				.and(contains("git tag v0.1.0 && git push origin v0.1.0")),
		);
	let pack = sandbox.path().join("acme-ui");
	let manifest = fs::read_to_string(pack.join("pack.toml"))?;
	let workflow = fs::read_to_string(pack.join(".github/workflows/release.yml"))?;

	assert!(manifest.starts_with(&format!("#:schema {}\n", brand::schema_url("pack.schema.json"))));
	assert!(manifest.ends_with("\n[requires]\n"), "{manifest}");
	assert!(workflow.contains("    tags: [\"v*\"]\n"), "{workflow}");
	assert!(
		workflow.contains(&format!("  CUILO_VERSION: \"{}\"\n", env!("CARGO_PKG_VERSION"))),
		"{workflow}"
	);
	sandbox
		.cuilo(&pack)?
		.args(["pack", "build"])
		.assert()
		.success()
		.stdout(contains("Built acme-ui 0.1.0"));
	sandbox
		.cuilo(sandbox.path())?
		.args(["pack", "new", "acme-ui", "--license", "MIT", "--kind", "ui"])
		.assert()
		.failure()
		.stderr(contains("already exists and is not empty"));
	Ok(())
}

#[test]
fn pack_ci_should_show_the_workflow_and_write_it_only_with_yes_or_force() -> TestResult {
	let sandbox = Sandbox::new()?;
	let pack = sandbox.new_pack()?;
	let workflow = pack.join(".github/workflows/release.yml");
	let shown = native(".github/workflows/release.yml");
	let generated = fs::read_to_string(&workflow)?;
	fs::remove_dir_all(pack.join(".github"))?;

	sandbox
		.cuilo(&pack)?
		.args(["pack", "ci"])
		.assert()
		.code(2)
		.stdout(
			contains(format!("cuilo pack ci will create {shown}:\n"))
				.and(contains("\n    name: Release acme-ui\n"))
				.and(contains("\n        tags: [\"v*\"]\n"))
				.and(contains("\nThe pack folder is in no git repository yet;")),
		)
		.stderr("Nothing was written; pass --yes to write it without asking.\n");
	assert!(!workflow.exists());
	sandbox
		.cuilo(&pack)?
		.args(["pack", "ci", "--yes"])
		.assert()
		.success()
		.stdout(contains(format!("Wrote {shown}.")).and(contains("git tag v0.1.0 && git push origin v0.1.0")));
	assert_eq!(fs::read_to_string(&workflow)?, generated);
	sandbox
		.cuilo(&pack)?
		.args(["pack", "ci", "--yes"])
		.assert()
		.success()
		.stdout(format!(
			"{shown} is already the release workflow of cuilo {}.\n",
			env!("CARGO_PKG_VERSION")
		));
	fs::write(&workflow, "name: mine\n")?;
	sandbox
		.cuilo(&pack)?
		.args(["pack", "ci", "--yes"])
		.assert()
		.code(2)
		.stdout(contains(format!("cuilo pack ci will replace {shown}:\n")))
		.stderr(format!(
			"error: `{shown}` exists; pass --force to replace it with this workflow\n"
		));
	assert_eq!(fs::read_to_string(&workflow)?, "name: mine\n");
	let replaced = sandbox
		.cuilo(&pack)?
		.args(["--json", "pack", "ci", "--force", "--yes"])
		.output()?;
	assert!(replaced.status.success(), "{}", text(&replaced.stderr));
	let report: serde_json::Value = serde_json::from_slice(&replaced.stdout)?;

	assert_eq!(report["replaced"], true);
	assert_eq!(report["tag"], "v0.1.0");
	assert_eq!(fs::read_to_string(&workflow)?, generated);
	Ok(())
}

#[cfg(unix)]
#[test]
fn pack_new_and_pack_ci_should_put_the_workflow_of_a_collection_s_pack_at_the_repository_s_top() -> TestResult {
	let sandbox = Sandbox::new()?;
	let collection = sandbox.path().join("collection");
	fs::create_dir_all(&collection)?;
	let status = std::process::Command::new("git")
		.args(["init", "--quiet", "--initial-branch=main"])
		.current_dir(&collection)
		.env("GIT_CONFIG_GLOBAL", sandbox.path().join("home/gitconfig"))
		.env("GIT_CONFIG_NOSYSTEM", "1")
		.status()?;
	assert!(status.success());

	sandbox
		.cuilo(&collection)?
		.args([
			"pack",
			"new",
			"acme-ui",
			"--dir",
			"packs/ui",
			"--license",
			"MIT",
			"--kind",
			"ui",
		])
		.assert()
		.success()
		.stdout(contains(
			"Add its release workflow there with:\n  cuilo pack ci packs/ui\n",
		));
	assert!(!collection.join("packs/ui/.github").exists());
	assert!(!collection.join(".github").exists());
	sandbox
		.cuilo(&collection)?
		.args(["pack", "ci", "packs/ui", "--yes"])
		.assert()
		.success()
		.stdout(
			contains("Wrote .github/workflows/release-ui.yml.")
				.and(contains("git tag ui/v0.1.0 && git push origin ui/v0.1.0")),
		);

	let workflow = fs::read_to_string(collection.join(".github/workflows/release-ui.yml"))?;
	assert!(workflow.contains("    tags: [\"ui/v*\"]\n"), "{workflow}");
	assert!(workflow.contains("  PACK_DIR: \"packs/ui\"\n"), "{workflow}");
	assert!(workflow.contains("  TAG_PREFIX: \"ui/\"\n"), "{workflow}");
	Ok(())
}

#[cfg(unix)]
#[test]
fn pack_ci_should_refuse_a_linked_github_or_workflows_folder() -> TestResult {
	use std::os::unix::fs::symlink;

	let sandbox = Sandbox::new()?;
	let pack = sandbox.new_pack()?;
	fs::remove_dir_all(pack.join(".github"))?;
	let elsewhere = sandbox.path().join("elsewhere");
	fs::create_dir_all(elsewhere.join("workflows"))?;
	symlink(&elsewhere, pack.join(".github"))?;

	sandbox
		.cuilo(&pack)?
		.args(["pack", "ci", "--yes"])
		.assert()
		.failure()
		.stderr(contains(
			"`.github` is a symbolic link on the way to the workflow `.github/workflows/release.yml`, and `cuilo pack ci` writes only into real folders; replace the link with a real folder",
		));
	fs::remove_file(pack.join(".github"))?;
	fs::create_dir_all(pack.join(".github"))?;
	symlink(elsewhere.join("workflows"), pack.join(".github/workflows"))?;
	sandbox
		.cuilo(&pack)?
		.args(["--json", "pack", "ci", "--yes"])
		.assert()
		.failure()
		.stdout(contains(
			"`.github/workflows` is a symbolic link on the way to the workflow `.github/workflows/release.yml`",
		));

	assert_eq!(fs::read_dir(elsewhere.join("workflows"))?.count(), 0);
	Ok(())
}

/// A key id that is not the sandbox key's.
#[cfg(unix)]
const OTHER_KEY: &str = "9d3c2b1a0f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a392817061f2e";

/// The `run:` script of the step `name` in `workflow`, without its indentation.
#[cfg(unix)]
fn step_script(workflow: &str, name: &str) -> Result<String, Box<dyn Error>> {
	let heading = format!("- name: {name}");
	let mut lines = workflow
		.lines()
		.skip_while(|line| line.trim() != heading)
		.skip_while(|line| line.trim() != "run: |");
	let run = lines.next().ok_or_else(|| format!("no step `{name}` with a script"))?;
	let indent = run.len() - run.trim_start().len() + 2;
	let script: Vec<&str> = lines
		.take_while(|line| line.trim().is_empty() || line.len() - line.trim_start().len() >= indent)
		.map(|line| line.get(indent..).unwrap_or_default())
		.collect();
	Ok(script.join("\n"))
}

/// The outputs a step wrote to `GITHUB_OUTPUT` in `runner`.
#[cfg(unix)]
fn step_outputs(runner: &Path) -> Vec<(String, String)> {
	fs::read_to_string(runner.join("output"))
		.unwrap_or_default()
		.lines()
		.filter_map(|line| line.split_once('='))
		.map(|(key, value)| (key.to_owned(), value.to_owned()))
		.collect()
}

#[cfg(unix)]
#[test]
fn the_release_workflow_s_build_should_report_only_its_tarball_and_stop_on_a_key_other_than_the_variable_s()
-> TestResult {
	let sandbox = Sandbox::new()?;
	let pack = sandbox.new_pack()?;
	let public = sandbox.keygen()?;
	let secret = fs::read_to_string(sandbox.config_dir().join("keys/pack.key"))?;
	let workflow = fs::read_to_string(pack.join(".github/workflows/release.yml"))?;
	let script = step_script(&workflow, "Build and sign the pack")?;
	fs::create_dir_all(pack.join("dist"))?;
	fs::write(pack.join("dist/acme-ui-0.0.9.tar.gz"), "planted")?;
	let runner = sandbox.path().join("runner");
	fs::create_dir_all(runner.join("cuilo/bin"))?;
	std::os::unix::fs::symlink(
		assert_cmd::cargo::cargo_bin(brand::BINARY_NAME),
		runner.join("cuilo/bin/cuilo"),
	)?;
	let build = |variable: &str| {
		let _ = fs::remove_file(runner.join("output"));
		sandbox
			.workflow_step(&pack, &runner, &script)
			.env("CUILO_PACK_KEY", &secret)
			.env("CUILO_KEY_PASSWORD", PASSWORD)
			.env("CUILO_KEY_ID", variable)
			.output()
	};

	let other = build(OTHER_KEY)?;
	let refused_outputs = step_outputs(&runner);
	let unpinned = build("")?;
	let unpinned_outputs = step_outputs(&runner);
	let pinned = build(&public)?;
	let pinned_in_uppercase = build(&public.to_ascii_uppercase())?;

	assert_eq!(
		other.status.code(),
		Some(1),
		"{}{}",
		text(&other.stdout),
		text(&other.stderr)
	);
	assert!(
		text(&other.stdout).contains(&format!(
			"::error::The pack is signed with the key {public}, which is not the repository variable CUILO_KEY_ID"
		)),
		"{}",
		text(&other.stdout)
	);
	assert_eq!(refused_outputs, []);
	assert!(unpinned.status.success(), "{}", text(&unpinned.stderr));
	assert!(
		text(&unpinned.stdout).contains("::notice::Set the repository variable CUILO_KEY_ID"),
		"{}",
		text(&unpinned.stdout)
	);
	let tarball = pack.canonicalize()?.join("dist/acme-ui-0.1.0.tar.gz");
	assert_eq!(
		unpinned_outputs,
		[
			("key-id".to_owned(), public.clone()),
			("tarball".to_owned(), "acme-ui-0.1.0.tar.gz".to_owned()),
			("tarball-path".to_owned(), tarball.display().to_string()),
		]
	);
	assert!(pinned.status.success(), "{}", text(&pinned.stderr));
	assert!(
		pinned_in_uppercase.status.success(),
		"{}",
		text(&pinned_in_uppercase.stdout)
	);
	assert!(!text(&pinned.stdout).contains("::notice::"), "{}", text(&pinned.stdout));
	assert_eq!(step_outputs(&runner), unpinned_outputs);
	assert!(
		fs::read_dir(&runner)?
			.flatten()
			.all(|entry| !entry.file_name().to_string_lossy().starts_with("pack-key.")),
		"the secret key was left behind"
	);
	Ok(())
}

#[cfg(unix)]
#[test]
fn the_release_workflow_s_publish_should_check_the_build_against_the_variable_s_key() -> TestResult {
	let sandbox = Sandbox::new()?;
	let pack = sandbox.new_pack()?;
	let workflow = fs::read_to_string(pack.join(".github/workflows/release.yml"))?;
	let script = step_script(&workflow, "Publish the tarball, its SHA-256 and its signature")?;
	let runner = sandbox.path().join("runner");
	fs::create_dir_all(runner.join("cuilo/bin"))?;
	let fake = runner.join("cuilo/bin/cuilo");
	let mut child = std::process::Command::new("/bin/sh")
		.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
		.arg(&fake)
		.stdin(std::process::Stdio::piped())
		.spawn()?;
	std::io::Write::write_all(
		&mut child.stdin.take().ok_or("no stdin")?,
		b"#!/bin/sh\nprintf '%s\\n' \"$*\"\n",
	)?;
	assert!(child.wait()?.success(), "could not write {}", fake.display());
	let publish = |variable: &str| -> Result<String, Box<dyn Error>> {
		let output = sandbox
			.workflow_step(&pack, &runner, &script)
			.env("KEY_ID", "built-key-id")
			.env("CUILO_KEY_ID", variable)
			.output()?;
		assert!(output.status.success(), "{}", text(&output.stderr));
		Ok(text(&output.stdout))
	};

	assert_eq!(
		publish(OTHER_KEY)?,
		format!("--no-input pack publish . --yes --tag v0.1.0 --key {OTHER_KEY}\n")
	);
	assert_eq!(
		publish("")?,
		"--no-input pack publish . --yes --tag v0.1.0 --key built-key-id\n"
	);
	Ok(())
}

#[test]
fn pack_keygen_should_read_the_password_from_its_variable_only_and_never_replace_a_key() -> TestResult {
	let sandbox = Sandbox::new()?;
	let keys = sandbox.config_dir().join("keys");

	sandbox
		.cuilo(sandbox.path())?
		.args(["pack", "keygen"])
		.assert()
		.failure()
		.stderr(contains("set CUILO_KEY_PASSWORD to the new key's password"));
	assert!(!keys.exists());
	let public = sandbox.keygen()?;
	let secret = fs::read_to_string(keys.join("pack.key"))?;
	sandbox
		.cuilo(sandbox.path())?
		.args(["pack", "keygen"])
		.env("CUILO_KEY_PASSWORD", "other")
		.assert()
		.failure()
		.stderr(contains("already exists, and keygen never replaces a key"));

	assert_eq!(fs::read_to_string(keys.join("pack.key"))?, secret);
	let pub_key = cuilo_packs::signing::PublicKey::parse(&fs::read_to_string(keys.join("pack.pub"))?);
	assert_eq!(pub_key.map(|key| key.id()), Some(public));
	assert!(!secret.contains(PASSWORD));
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt as _;
		assert_eq!(fs::metadata(keys.join("pack.key"))?.permissions().mode() & 0o777, 0o600);
	}
	Ok(())
}

#[test]
fn pack_keygen_should_refuse_a_folder_inside_the_current_project() -> TestResult {
	let sandbox = Sandbox::new()?;
	let project = sandbox.svelte_project()?;

	sandbox
		.cuilo(&project)?
		.args(["pack", "keygen", "--dir", "keys"])
		.env("CUILO_KEY_PASSWORD", PASSWORD)
		.assert()
		.failure()
		.stderr(contains("a project or repository; keys stay outside them"));

	assert!(!project.join("keys").exists());
	Ok(())
}

#[test]
fn pack_build_should_list_every_problem_exactly() -> TestResult {
	let sandbox = Sandbox::new()?;
	let pack = sandbox.new_pack()?;
	let manifest = fs::read_to_string(pack.join("pack.toml"))?;
	fs::write(
		pack.join("pack.toml"),
		manifest
			.replace("license = \"MIT\"\n", "")
			.replace("src/lib/components/**", "src/ui/**"),
	)?;

	sandbox
		.cuilo(&pack)?
		.args(["pack", "build"])
		.assert()
		.code(1)
		.stderr(concat!(
			"error: `acme-ui` cannot be built:\n",
			"  - `pack.toml` has no `license`; add an SPDX license expression, such as `license = \"MIT\"`\n",
			"  - piece `card` in variant `svelte` fails with example inputs: it writes `src/lib/components/example-card/example-card.svelte`, which `permissions.write` in `pack.toml` does not allow\n",
		));
	assert!(!pack.join("dist").exists());
	Ok(())
}

#[cfg(unix)]
#[test]
fn pack_build_should_refuse_a_linked_output_folder() -> TestResult {
	let sandbox = Sandbox::new()?;
	let pack = sandbox.new_pack()?;
	let elsewhere = sandbox.path().join("elsewhere");
	fs::create_dir_all(&elsewhere)?;
	std::os::unix::fs::symlink(&elsewhere, pack.join("dist"))?;

	sandbox
		.cuilo(&pack)?
		.args(["pack", "build"])
		.assert()
		.failure()
		.stderr(contains(
			"the output folder `dist` is a symbolic link, and `cuilo pack build` writes only into a real folder; remove the link, or pass a real folder with --out",
		));
	sandbox
		.cuilo(&pack)?
		.args(["pack", "build", "--out", "dist/build"])
		.assert()
		.failure()
		.stderr(contains(
			"`dist` is a symbolic link on the way to the output folder `dist/build`",
		));
	assert_eq!(fs::read_dir(&elsewhere)?.count(), 0);
	sandbox
		.cuilo(&pack)?
		.args(["pack", "build", "--out", "../built"])
		.assert()
		.success();
	Ok(())
}

#[cfg(unix)]
#[test]
fn pack_build_should_refuse_a_link_in_the_pack_that_an_output_through_its_parent_reaches() -> TestResult {
	let sandbox = Sandbox::new()?;
	let pack = sandbox.new_pack()?;
	let elsewhere = sandbox.path().join("elsewhere");
	fs::create_dir_all(&elsewhere)?;
	std::os::unix::fs::symlink(&elsewhere, pack.join(".evil"))?;

	sandbox
		.cuilo(&pack)?
		.args(["pack", "build", "--out", "../acme-ui/.evil/dist"])
		.assert()
		.failure()
		.stderr(contains(
			"`.evil` is a symbolic link on the way to the output folder `../acme-ui/.evil/dist`",
		));
	assert_eq!(fs::read_dir(&elsewhere)?.count(), 0);
	Ok(())
}

#[test]
fn pack_build_should_write_the_same_tarball_twice_and_its_sha256() -> TestResult {
	let sandbox = Sandbox::new()?;
	let pack = sandbox.new_pack()?;
	sandbox
		.cuilo(&pack)?
		.args(["pack", "build", "--out", "../first"])
		.assert()
		.success();
	let template = pack.join("pieces/card/files/svelte/example-card/index.ts");
	fs::write(&template, fs::read(&template)?)?;
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt as _;
		fs::set_permissions(&template, fs::Permissions::from_mode(0o755))?;
	}
	sandbox
		.cuilo(&pack)?
		.args(["pack", "build", "--out", "../second"])
		.assert()
		.success();

	let first = fs::read(sandbox.path().join("first/acme-ui-0.1.0.tar.gz"))?;
	let second = fs::read(sandbox.path().join("second/acme-ui-0.1.0.tar.gz"))?;
	assert_eq!(first, second, "two builds differ");
	assert_eq!(
		fs::read_to_string(sandbox.path().join("first/acme-ui-0.1.0.tar.gz.sha256"))?,
		format!("{}  acme-ui-0.1.0.tar.gz\n", Digest::of(&first).hex())
	);
	assert!(!sandbox.path().join("first/acme-ui-0.1.0.tar.gz.sig").exists());
	Ok(())
}

#[test]
fn a_signed_build_should_add_its_piece_with_the_signer_pinned_and_a_tampered_one_should_be_refused() -> TestResult {
	let sandbox = Sandbox::new()?;
	let pack = sandbox.new_pack()?;
	let public = sandbox.keygen()?;
	sandbox
		.cuilo(&pack)?
		.args(["pack", "build", "--sign", "pack"])
		.env("CUILO_KEY_PASSWORD", "wrong")
		.assert()
		.failure()
		.stderr(contains("the password does not open"));
	let built = sandbox
		.cuilo(&pack)?
		.args(["--json", "pack", "build", "--sign", "pack"])
		.env("CUILO_KEY_PASSWORD", PASSWORD)
		.output()?;
	assert!(built.status.success(), "{}", text(&built.stderr));
	let report: serde_json::Value = serde_json::from_slice(&built.stdout)?;
	assert_eq!(report["key_id"], public.as_str());
	let project = sandbox.svelte_project()?;
	sandbox.trust(&public)?;
	let source = "../acme-ui/dist/acme-ui-0.1.0.tar.gz";

	sandbox
		.cuilo(&project)?
		.args(["pack", "add", source])
		.assert()
		.success()
		.stdout(contains(format!(
			"Loaded acme-ui 0.1.0 from path:{source} (signed by key {})",
			report["key_id"].as_str().ok_or("no key id")?
		)));
	sandbox
		.cuilo(&project)?
		.args(["add", "acme-ui/card", "ProfileCard", "--from", source, "--yes"])
		.assert()
		.success()
		.stdout(contains("create  src/lib/components/profile-card/profile-card.svelte"));
	let card = fs::read_to_string(project.join("src/lib/components/profile-card/profile-card.svelte"))?;
	assert!(card.contains("<article class=\"profile-card\">"), "{card}");
	assert!(fs::read_to_string(project.join("cuilo.lock"))?.contains(&format!("signer = \"{public}\"")));

	let signature = fs::read(pack.join("dist/acme-ui-0.1.0.tar.gz.sig"))?;
	let template = pack.join("pieces/card/files/svelte/example-card/index.ts");
	fs::write(&template, "export const stolen = true;\n")?;
	sandbox
		.cuilo(&pack)?
		.args(["pack", "build"])
		.assert()
		.success()
		.stdout(contains(format!("Removed {}", native("dist/acme-ui-0.1.0.tar.gz.sig"))));
	fs::write(pack.join("dist/acme-ui-0.1.0.tar.gz.sig"), signature)?;
	sandbox
		.cuilo(&project)?
		.args(["pack", "add", source])
		.assert()
		.failure()
		.stderr(contains("pack `acme-ui`: the signature by key").and(contains("does not match its files")));
	Ok(())
}

/// Copies the folder `from` into `to` without the entries at its root whose names start with `.` and its `dist`
/// folder, as a `gh:` or `git:` source of a tag holds the pack.
fn copy_as_tagged(from: &Path, to: &Path) -> TestResult {
	fn copy(from: &Path, to: &Path) -> TestResult {
		fs::create_dir_all(to)?;
		for entry in fs::read_dir(from)? {
			let entry = entry?;
			let target = to.join(entry.file_name());
			if entry.file_type()?.is_dir() {
				copy(&entry.path(), &target)?;
			} else {
				fs::copy(entry.path(), target)?;
			}
		}
		Ok(())
	}
	fs::create_dir_all(to)?;
	for entry in fs::read_dir(from)? {
		let entry = entry?;
		let name = entry.file_name().to_string_lossy().into_owned();
		if name.starts_with('.') || name == "dist" {
			continue;
		}
		let target = to.join(&name);
		if entry.file_type()?.is_dir() {
			copy(&entry.path(), &target)?;
		} else {
			fs::copy(entry.path(), target)?;
		}
	}
	Ok(())
}

#[test]
fn pack_sign_should_sign_the_folder_as_its_tag_loads_it() -> TestResult {
	let sandbox = Sandbox::new()?;
	let pack = sandbox.new_pack()?;
	let key = sandbox.keygen()?;

	let signed = sandbox
		.cuilo(&pack)?
		.args(["pack", "sign"])
		.env("CUILO_KEY_PASSWORD", PASSWORD)
		.output()?;
	let report = sandbox
		.cuilo(&pack)?
		.args(["--json", "pack", "sign"])
		.env("CUILO_KEY_PASSWORD", PASSWORD)
		.output()?;
	let tagged = sandbox.path().join("tagged");
	copy_as_tagged(&pack, &tagged)?;
	sandbox.trust(&key)?;
	let project = sandbox.svelte_project()?;

	assert!(signed.status.success(), "{}", text(&signed.stderr));
	let out = text(&signed.stdout);
	assert!(
		out.starts_with(&format!("Signed acme-ui 0.1.0 with the key {key}")),
		"{out}"
	);
	assert!(
		out.contains("Loaded by its path, this folder also holds .github, .gitignore, which a tag leaves out"),
		"{out}"
	);
	assert!(report.status.success(), "{}", text(&report.stderr));
	let report: serde_json::Value = serde_json::from_slice(&report.stdout)?;
	assert_eq!(report["key_id"], key.as_str());
	assert!(pack.join("pack.sig").is_file());
	assert!(tagged.join("pack.sig").is_file());
	sandbox
		.cuilo(&project)?
		.args(["pack", "add", "../tagged"])
		.assert()
		.success()
		.stdout(contains(format!("(signed by key {key})")));
	Ok(())
}

/// Publishing, with a fake `gh` and real git repositories in temporary folders.
#[cfg(unix)]
mod publish {
	use super::*;

	/// The fake `gh`: logs each call's arguments, one line per call, each followed by `|`; answers from
	/// `FAKE_GH_AUTH`, `FAKE_GH_TAGS`, `FAKE_GH_TAG_OBJECT`, `FAKE_GH_RELEASE` and `FAKE_GH_COMMIT`, and keeps the
	/// release notes it reads. For `--list`, it is
	/// signed in as `acme`, the directory has no listing yet, and it keeps the listing it is sent and the pull
	/// request's body.
	const FAKE_GH: &str = r#"#!/bin/sh
for arg in "$@"; do printf '%s|' "$arg" >> "$FAKE_GH_LOG"; done
echo >> "$FAKE_GH_LOG"
case "$1 $2" in
"api user")
	echo acme ;;
"api -H")
	echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
"api --method")
	case "$3 $4" in
	"POST "*/forks) echo acme/cuilo-directory ;;
	"POST "*/git/refs) echo "{}" ;;
	"PUT "*) cat > "$FAKE_GH_LISTING"; echo 0123 ;;
	*) echo "fake gh: unexpected call" >&2; exit 1 ;;
	esac ;;
"api "*/git/ref/heads/main)
	echo 0123456789abcdef0123456789abcdef01234567 ;;
"pr create")
	cat > "$FAKE_GH_PR"
	echo https://github.com/TuentyFaiv/cuilo-directory/pull/1 ;;
"auth status")
	[ "${FAKE_GH_AUTH:-ok}" = ok ] || { echo "You are not logged into any GitHub hosts." >&2; exit 1; } ;;
"api "*matching-refs*)
	printf '%s' "${FAKE_GH_TAGS:-[]}" ;;
"api "*/git/tags/*)
	printf '%s' "$FAKE_GH_TAG_OBJECT" ;;
"release view")
	[ -n "${FAKE_GH_RELEASE:-}" ] || { echo "release not found" >&2; exit 1; }
	echo "$FAKE_GH_RELEASE" ;;
"api "*/commits/*)
	[ "${FAKE_GH_COMMIT:-ok}" = ok ] || { echo "No commit found for SHA" >&2; exit 1; }
	echo "$3" ;;
"release create")
	cat > "$FAKE_GH_NOTES"
	echo "https://github.com/acme/acme-ui/releases/tag/$3" ;;
*)
	echo "fake gh: unexpected call" >&2; exit 1 ;;
esac
"#;

	/// A sandbox with a built pack committed in a git repository whose `origin` is `acme/acme-ui` on GitHub, and
	/// the fake `gh` first on `PATH`.
	struct Published {
		sandbox: Sandbox,
		pack: PathBuf,
		path: String,
	}

	impl Published {
		fn new(signed: bool) -> Result<Self, Box<dyn Error>> {
			let sandbox = Sandbox::new()?;
			let pack = sandbox.new_pack()?;
			let bin = sandbox.path().join("bin");
			fs::create_dir(&bin)?;
			write_executable(&bin.join("gh"), FAKE_GH)?;
			let path = format!("{}:{}", bin.display(), std::env::var("PATH")?);
			let published = Self { sandbox, pack, path };
			published.git(&["init", "--quiet", "--initial-branch=main"])?;
			published.git(&["remote", "add", "origin", "https://github.com/acme/acme-ui.git"])?;
			published.commit()?;
			if signed {
				published.sandbox.keygen()?;
				published.build(&["--sign", "pack"])?;
			} else {
				published.build(&[])?;
			}
			Ok(published)
		}

		fn git(&self, args: &[&str]) -> TestResult {
			let status = std::process::Command::new("git")
				.args([
					"-c",
					"user.name=Test",
					"-c",
					"user.email=test@example.invalid",
					"-c",
					"commit.gpgsign=false",
				])
				.args(["-c", "tag.gpgsign=false"])
				.args(args)
				.current_dir(&self.pack)
				.env("GIT_CONFIG_GLOBAL", self.sandbox.path().join("home/gitconfig"))
				.env("GIT_CONFIG_NOSYSTEM", "1")
				.status()?;
			if status.success() {
				Ok(())
			} else {
				Err(format!("git {args:?} failed").into())
			}
		}

		fn commit(&self) -> TestResult {
			self.git(&["add", "--all"])?;
			self.git(&["commit", "--quiet", "--allow-empty", "--message", "pack"])
		}

		fn head(&self) -> Result<String, Box<dyn Error>> {
			let output = std::process::Command::new("git")
				.args(["rev-parse", "HEAD"])
				.current_dir(&self.pack)
				.env("GIT_CONFIG_GLOBAL", self.sandbox.path().join("home/gitconfig"))
				.output()?;
			Ok(text(&output.stdout).trim().to_owned())
		}

		fn build(&self, args: &[&str]) -> TestResult {
			self
				.sandbox
				.cuilo(&self.pack)?
				.args(["pack", "build"])
				.args(args)
				.env("CUILO_KEY_PASSWORD", PASSWORD)
				.assert()
				.success();
			Ok(())
		}

		/// `pack publish` with the fake `gh`, logging to `gh.log`.
		fn publish(&self, args: &[&str]) -> Result<Command, Box<dyn Error>> {
			let mut command = self.sandbox.cuilo(&self.pack)?;
			command
				.args(["pack", "publish"])
				.args(args)
				.env("PATH", &self.path)
				.env("FAKE_GH_LOG", self.sandbox.path().join("gh.log"))
				.env("FAKE_GH_NOTES", self.sandbox.path().join("notes.md"))
				.env("FAKE_GH_LISTING", self.sandbox.path().join("listing.json"))
				.env("FAKE_GH_PR", self.sandbox.path().join("pr.md"));
			Ok(command)
		}

		/// The calls the fake `gh` got.
		fn calls(&self) -> Vec<String> {
			fs::read_to_string(self.sandbox.path().join("gh.log"))
				.unwrap_or_default()
				.lines()
				.map(str::to_owned)
				.collect()
		}

		fn dist(&self, file: &str) -> Result<String, Box<dyn Error>> {
			Ok(self.pack.join("dist").join(file).canonicalize()?.display().to_string())
		}
	}

	/// Writes an executable through a child process, so this multi-threaded test process never holds it open for
	/// writing: on Linux, a process another test forks meanwhile would keep it busy (`ETXTBSY`).
	fn write_executable(path: &Path, contents: &str) -> TestResult {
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
	fn publish_should_run_exactly_these_gh_commands() -> TestResult {
		let published = Published::new(true)?;
		let head = published.head()?;
		let tarball = published.dist("acme-ui-0.1.0.tar.gz")?;

		published.publish(&["--yes"])?.assert().success().stdout(
			contains("repository  acme/acme-ui")
				.and(contains("tag         v0.1.0, new, at commit"))
				.and(contains(
					"cuilo pack add https://github.com/acme/acme-ui/releases/download/v0.1.0/acme-ui-0.1.0.tar.gz",
				))
				.and(contains(
					"Published acme-ui 0.1.0: https://github.com/acme/acme-ui/releases/tag/v0.1.0",
				)),
		);

		assert_eq!(
			published.calls(),
			[
				"auth|status|--hostname|github.com|".to_owned(),
				"api|repos/acme/acme-ui/git/matching-refs/tags/v0.1.0|".to_owned(),
				format!("api|repos/acme/acme-ui/commits/{head}|--jq|.sha|"),
				format!(
					"release|create|v0.1.0|{tarball}|{tarball}.sha256|{tarball}.sig|--repo|acme/acme-ui|--target|{head}|--title|acme-ui 0.1.0|--notes-file|-|"
				),
			]
		);
		let notes = fs::read_to_string(published.sandbox.path().join("notes.md"))?;
		assert!(
			notes.contains("cuilo pack add https://github.com/acme/acme-ui/releases/download/v0.1.0/acme-ui-0.1.0.tar.gz"),
			"{notes}"
		);
		assert!(notes.contains("signed with the ML-DSA-87 key"), "{notes}");
		Ok(())
	}

	#[test]
	fn publish_without_a_terminal_should_show_the_plan_and_need_yes() -> TestResult {
		let published = Published::new(true)?;

		published
			.publish(&[])?
			.assert()
			.code(2)
			.stdout(
				contains("cuilo pack publish will create this GitHub Release:\n  repository  acme/acme-ui\n")
					.and(contains(
						"\n  title       acme-ui 0.1.0\n  files       dist/acme-ui-0.1.0.tar.gz\n",
					))
					.and(contains("\n              dist/acme-ui-0.1.0.tar.gz.sha256\n"))
					.and(contains("\n              dist/acme-ui-0.1.0.tar.gz.sig\n"))
					.and(contains("\n  signed      with the key "))
					.and(contains(
						"\nwith this command, run from a neutral folder:\n  gh release create v0.1.0 /",
					))
					.and(contains(
						"--title \"acme-ui 0.1.0\" --notes-file -\nand these release notes:\n",
					)),
			)
			.stderr(contains("Nothing was published; pass --yes to publish without asking."));

		assert!(published.calls().iter().all(|call| !call.starts_with("release|")));
		Ok(())
	}

	#[test]
	fn publish_should_refuse_a_dirty_tree_or_a_stale_build_before_calling_gh() -> TestResult {
		let published = Published::new(false)?;
		let piece = published.pack.join("pieces/card/piece.toml");
		let original = fs::read_to_string(&piece)?;
		fs::write(&piece, original.replace("A card with", "A card, with"))?;

		published.publish(&["--yes"])?.assert().failure().stderr(contains(
			"the pack folder has changes that are not committed: `pieces/card/piece.toml`",
		));
		published.commit()?;
		published
			.publish(&["--yes"])?
			.assert()
			.failure()
			.stderr(contains("acme-ui-0.1.0.tar.gz` does not match the pack folder"));
		let manifest = published.pack.join("pack.toml");
		fs::write(&manifest, fs::read_to_string(&manifest)?.replace("0.1.0", "0.2.0"))?;
		published.commit()?;
		published
			.publish(&["--yes"])?
			.assert()
			.failure()
			.stderr(contains("`pack.toml` says version 0.2.0, but `").and(contains("has `acme-ui-0.1.0.tar.gz`")));

		assert!(published.calls().is_empty(), "{:?}", published.calls());
		Ok(())
	}

	#[test]
	fn publish_should_refuse_an_unsigned_build_before_calling_gh() -> TestResult {
		let published = Published::new(false)?;

		published.publish(&["--yes"])?.assert().failure().stderr(
			contains("acme-ui-0.1.0.tar.gz` is not signed").and(contains(
				"`cuilo pack publish` publishes only signed packs, so users can check who published them; sign the build with `cuilo pack build --sign <key>`",
			)),
		);

		assert!(published.calls().is_empty(), "{:?}", published.calls());
		Ok(())
	}

	#[test]
	fn publish_should_refuse_a_signature_that_does_not_verify_with_the_key() -> TestResult {
		let published = Published::new(true)?;
		let other = published.sandbox.path().join("other");
		published
			.sandbox
			.cuilo(published.sandbox.path())?
			.args(["pack", "keygen", "--name", "other", "--dir"])
			.arg(&other)
			.env("CUILO_KEY_PASSWORD", PASSWORD)
			.assert()
			.success();

		published
			.publish(&["--yes", "--key"])?
			.arg(other.join("other.pub"))
			.assert()
			.failure()
			.stderr(contains("other.pub` is the key ").and(contains("but the build is signed with the key")));

		assert!(published.calls().is_empty(), "{:?}", published.calls());
		Ok(())
	}

	#[test]
	fn publish_should_refuse_an_existing_tag_or_a_gh_that_is_not_signed_in() -> TestResult {
		let published = Published::new(true)?;

		published
			.publish(&["--yes"])?
			.env("FAKE_GH_AUTH", "no")
			.assert()
			.failure()
			.stderr(contains("`gh` is not signed in to github.com; run `gh auth login`"));
		published
			.publish(&["--yes"])?
			.env(
				"FAKE_GH_TAGS",
				r#"[{"ref":"refs/tags/v0.1.0-rc.1"},{"ref":"refs/tags/v0.1.0"}]"#,
			)
			.assert()
			.failure()
			.stderr(contains("tag `v0.1.0` already exists in acme/acme-ui"));
		published
			.publish(&["--yes"])?
			.env("FAKE_GH_COMMIT", "missing")
			.assert()
			.failure()
			.stderr(contains("is not on GitHub; push it first"));
		published.git(&["tag", "v0.1.0"])?;
		published
			.publish(&["--yes"])?
			.assert()
			.failure()
			.stderr(contains("tag `v0.1.0` already exists in this repository"));

		assert!(published.calls().iter().all(|call| !call.starts_with("release|")));
		Ok(())
	}

	#[test]
	fn publish_with_tag_should_release_the_existing_tag_at_the_commit() -> TestResult {
		let published = Published::new(true)?;
		let head = published.head()?;
		let tarball = published.dist("acme-ui-0.1.0.tar.gz")?;
		published.git(&["tag", "--annotate", "v0.1.0", "--message", "acme-ui 0.1.0"])?;

		published
			.publish(&["--yes", "--tag", "v0.1.0"])?
			.env(
				"FAKE_GH_TAGS",
				r#"[{"ref":"refs/tags/v0.1.0","object":{"sha":"0a1b","type":"tag"}}]"#,
			)
			.env("FAKE_GH_TAG_OBJECT", format!(r#"{{"sha":"{head}","type":"commit"}}"#))
			.assert()
			.success()
			.stdout(contains("tag         v0.1.0, on GitHub, at commit").and(contains(
				"Published acme-ui 0.1.0: https://github.com/acme/acme-ui/releases/tag/v0.1.0",
			)));

		assert_eq!(
			published.calls(),
			[
				"auth|status|--hostname|github.com|".to_owned(),
				"api|repos/acme/acme-ui/git/matching-refs/tags/v0.1.0|".to_owned(),
				"api|repos/acme/acme-ui/git/tags/0a1b|--jq|.object|".to_owned(),
				"release|view|v0.1.0|--repo|acme/acme-ui|--json|url|--jq|.url|".to_owned(),
				format!("api|repos/acme/acme-ui/commits/{head}|--jq|.sha|"),
				format!(
					"release|create|v0.1.0|{tarball}|{tarball}.sha256|{tarball}.sig|--repo|acme/acme-ui|--verify-tag|--title|acme-ui 0.1.0|--notes-file|-|"
				),
			]
		);
		Ok(())
	}

	#[test]
	fn publish_with_tag_should_refuse_another_version_s_tag_or_a_tag_elsewhere_or_released() -> TestResult {
		let published = Published::new(true)?;
		let head = published.head()?;
		let on_github =
			|commit: &str| format!(r#"[{{"ref":"refs/tags/v0.1.0","object":{{"sha":"{commit}","type":"commit"}}}}]"#);

		published
			.publish(&["--yes", "--tag", "v0.2.0"])?
			.assert()
			.failure()
			.stderr(contains(
				"`v0.2.0` is not the tag of acme-ui 0.1.0, which is released as `v0.1.0`",
			));
		published
			.publish(&["--yes", "--tag", "v0.1.0"])?
			.assert()
			.failure()
			.stderr(contains(
				"tag `v0.1.0` is not on GitHub; push it first with `git push origin v0.1.0`",
			));
		published
			.publish(&["--yes", "--tag", "v0.1.0"])?
			.env("FAKE_GH_TAGS", on_github(&"f".repeat(40)))
			.assert()
			.failure()
			.stderr(contains("tag `v0.1.0` on GitHub points at commit ffffffffffff, not at"));
		published
			.publish(&["--yes", "--tag", "v0.1.0"])?
			.env("FAKE_GH_TAGS", on_github(&head))
			.env("FAKE_GH_RELEASE", "https://github.com/acme/acme-ui/releases/tag/v0.1.0")
			.assert()
			.failure()
			.stderr(contains(
				"tag `v0.1.0` already has a release, https://github.com/acme/acme-ui/releases/tag/v0.1.0",
			));
		published.git(&["commit", "--quiet", "--allow-empty", "--message", "later"])?;
		published.git(&["tag", "v0.1.0", "HEAD~1"])?;
		published
			.publish(&["--yes", "--tag", "v0.1.0"])?
			.env("FAKE_GH_TAGS", on_github(&head))
			.assert()
			.failure()
			.stderr(contains("tag `v0.1.0` points at commit").and(contains("the commit checked out")));

		assert!(
			published
				.calls()
				.iter()
				.all(|call| !call.starts_with("release|create|"))
		);
		Ok(())
	}

	#[test]
	fn publish_with_tag_and_list_should_only_open_the_listing_pull_request_of_a_released_tag() -> TestResult {
		let published = Published::new(true)?;
		let head = published.head()?;
		let release = "https://github.com/acme/acme-ui/releases/tag/v0.1.0";
		published.git(&["tag", "v0.1.0"])?;

		published
			.publish(&["--yes", "--tag", "v0.1.0", "--list"])?
			.env(
				"FAKE_GH_TAGS",
				format!(r#"[{{"ref":"refs/tags/v0.1.0","object":{{"sha":"{head}","type":"commit"}}}}]"#),
			)
			.env("FAKE_GH_RELEASE", release)
			.assert()
			.success()
			.stdout(
				contains(format!("The release of v0.1.0 exists: {release}\n"))
					.and(contains(
						"Opened the listing pull request: https://github.com/TuentyFaiv/cuilo-directory/pull/1",
					))
					.and(contains("Published").not()),
			);

		let calls = published.calls();
		assert!(
			calls.iter().all(|call| !call.starts_with("release|create|")),
			"{calls:?}"
		);
		assert!(calls.iter().any(|call| call.starts_with("pr|create|")), "{calls:?}");
		let body = fs::read_to_string(published.sandbox.path().join("pr.md"))?;
		assert!(body.contains(release), "{body}");
		Ok(())
	}

	#[test]
	fn publish_with_list_should_open_the_listing_pull_request_from_a_fork_after_the_release() -> TestResult {
		let published = Published::new(true)?;

		published.publish(&["--yes", "--list"])?.assert().success().stdout(
			contains("Then it opens a pull request on TuentyFaiv/cuilo-directory that adds `listings/acme/acme-ui.toml`, from the branch `list-acme-ui-0.1.0` of `acme/cuilo-directory`:")
				.and(contains("Opened the listing pull request: https://github.com/TuentyFaiv/cuilo-directory/pull/1"))
				.and(contains("users can add it with `cuilo pack add acme/acme-ui`")),
		);

		let calls = published.calls();
		let release = calls
			.iter()
			.position(|call| call.starts_with("release|create|"))
			.ok_or("no release")?;
		let pull = calls
			.iter()
			.position(|call| call.starts_with("pr|create|"))
			.ok_or("no pull request")?;
		assert!(release < pull, "{calls:?}");
		assert_eq!(
			calls[pull],
			"pr|create|--repo|TuentyFaiv/cuilo-directory|--base|main|--head|acme:list-acme-ui-0.1.0|--title|List acme/acme-ui 0.1.0|--body-file|-|"
		);
		let sent: serde_json::Value =
			serde_json::from_str(&fs::read_to_string(published.sandbox.path().join("listing.json"))?)?;
		assert_eq!(sent["branch"], "list-acme-ui-0.1.0");
		assert!(sent.get("sha").is_none());
		let body = fs::read_to_string(published.sandbox.path().join("pr.md"))?;
		assert!(
			body.contains("https://github.com/acme/acme-ui/releases/tag/v0.1.0"),
			"{body}"
		);
		Ok(())
	}

	#[test]
	fn publish_should_tag_a_pack_of_a_collection_with_its_folder() -> TestResult {
		let published = Published::new(true)?;
		let collection = published.sandbox.path().join("collection");
		fs::create_dir_all(collection.join("packs"))?;
		fs::rename(&published.pack, collection.join("packs/acme-ui"))?;
		let inside = Published {
			pack: collection.join("packs/acme-ui"),
			path: published.path.clone(),
			sandbox: published.sandbox,
		};
		fs::remove_dir_all(inside.pack.join(".git"))?;
		let top = Published {
			pack: collection.clone(),
			path: inside.path.clone(),
			sandbox: Sandbox::new()?,
		};
		top.git(&["init", "--quiet", "--initial-branch=main"])?;
		top.git(&["remote", "add", "origin", "git@github.com:acme/packs.git"])?;
		top.commit()?;

		inside
			.publish(&["--yes"])?
			.assert()
			.success()
			.stdout(contains("tag         acme-ui/v0.1.0, new").and(contains(
				"https://github.com/acme/packs/releases/download/acme-ui/v0.1.0/acme-ui-0.1.0.tar.gz",
			)));
		assert!(
			inside
				.calls()
				.iter()
				.any(|call| call.starts_with("release|create|acme-ui/v0.1.0|")),
			"{:?}",
			inside.calls()
		);
		Ok(())
	}
}
