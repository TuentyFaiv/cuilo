//! Black-box tests for GitHub attestations: `--require-attestation` on `pack add`, `add`, `adopt` and `update`, and a
//! team policy's `packs.attestations`, refuse packs that no attestation can cover, need `gh` before anything
//! downloads, hold back what `pack capture` writes, and reload a pack from the release tarball the cache keeps once
//! `gh` verifies it again. `PATH` is a private folder, so only a fake `gh` runs, and nothing downloads.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::Path;

use assert_cmd::Command;
use cuilo_core::{Pack, brand};
use cuilo_packs::revocations::TEST_OFFLINE_VAR;
use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::contains;

type TestResult = Result<(), Box<dyn Error>>;

const RELEASE: &str = "https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz";

const REQUIRED: &str = "requires one for every pack but official ones; load the pack from the tarball that `cuilo pack publish` uploads to its repository's release";

const POLICY: &str = "schema_version = 1\n[packs]\nattestations = true\n";

/// A Svelte project with a local pack in `packs/local`, `policy` as its team policy, and an empty `bin` folder as
/// `PATH`.
fn project(policy: Option<&str>) -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
	fs::create_dir_all(dir.path().join(".home/bin"))?;
	fs::write(
		dir.path().join("package.json"),
		r#"{"devDependencies": {"svelte": "5", "@sveltejs/kit": "2", "typescript": "6"}}"#,
	)?;
	if let Some(policy) = policy {
		fs::write(dir.path().join("cuilo.policy.toml"), policy)?;
	}
	for (path, text) in pack_files() {
		let file = dir.path().join("packs/local").join(path);
		fs::create_dir_all(file.parent().ok_or("no parent")?)?;
		fs::write(file, text)?;
	}
	fs::create_dir_all(dir.path().join("src/lib"))?;
	fs::write(dir.path().join("src/lib/badge.ts"), "export const badge = 1;\n")?;
	Ok(dir)
}

fn pack_files() -> BTreeMap<String, Vec<u8>> {
	pack_files_requiring("")
}

/// The files of `acme-ui` 1.0.0, with `requires` as its `[requires]` table.
fn pack_files_requiring(requires: &str) -> BTreeMap<String, Vec<u8>> {
	let manifest = format!(
		"schema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\n\n[permissions]\nwrite = [\"src/**\"]\n{requires}"
	);
	BTreeMap::from([
		("pack.toml".to_owned(), manifest.into_bytes()),
		(
			"pieces/card/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"card\"\ntarget = \"src/lib/cards\"\n\n[inputs.name]\ntype = \"string\"\nexample = \"UserCard\"\n".to_vec(),
		),
		(
			"pieces/card/files/card.ts".to_owned(),
			b"export const card = 1;\n".to_vec(),
		),
	])
}

fn cuilo(dir: &Path) -> Result<Command, Box<dyn Error>> {
	let mut command = Command::cargo_bin(brand::BINARY_NAME)?;
	command
		.current_dir(dir)
		.env("PATH", dir.join(".home/bin"))
		.env("CUILO_CONFIG_DIR", dir.join(".home/config"))
		.env("CUILO_CACHE_DIR", dir.join(".home/cache"))
		.env(TEST_OFFLINE_VAR, "1")
		.env("CUILO_UPDATES", "off")
		.env("NO_COLOR", "1")
		.env_remove("GH_TOKEN")
		.env_remove("GITHUB_TOKEN")
		.env_remove("LC_ALL")
		.env_remove("LC_MESSAGES")
		.env_remove("LANG");
	Ok(command)
}

/// The release tarball at [`RELEASE`] of `acme-ui` 1.0.0 with `files`.
fn release_tarball(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, Box<dyn Error>> {
	Ok(cuilo_packs::write_archive("acme-ui-1.0.0", files)?)
}

/// Keeps the release tarball of `acme-ui` 1.0.0 at [`RELEASE`] in the cache, as `cuilo` does for a pack it loaded
/// where attestations were required, and pins it in `cuilo.lock` as attested by `acme/packs`.
fn cache_attested(dir: &Path) -> TestResult {
	cache_release(dir, &pack_files(), "")
}

/// [`cache_attested`] for `acme-ui` with `files`, and `more` after its record in `cuilo.lock`.
fn cache_release(dir: &Path, files: &BTreeMap<String, Vec<u8>>, more: &str) -> TestResult {
	let digest = Pack::from_files(files.clone())?.digest();
	let kept = dir.join(".home/cache/packs/releases").join(digest.hex());
	fs::create_dir_all(&kept)?;
	fs::write(kept.join("acme-ui-1.0.0.tar.gz"), release_tarball(files)?)?;
	fs::write(
		dir.join("cuilo.lock"),
		format!(
			"version = 1\n\n[[pack]]\nname = \"acme-ui\"\nversion = \"1.0.0\"\nsource = \"{RELEASE}\"\ndigest = \"{digest}\"\nattested = \"acme/packs\"\n{more}"
		),
	)?;
	Ok(())
}

/// A folder outside the project, since cuilo runs no program inside one, with a fake `gh` that verifies an
/// attestation from `acme/packs` of the release tarball with `files` and writes its arguments to `args`; it runs with
/// shell builtins alone, since `PATH` is that folder.
#[cfg(unix)]
fn gh_attesting(files: &BTreeMap<String, Vec<u8>>) -> Result<tempfile::TempDir, Box<dyn Error>> {
	use cuilo_core::model::Digest;

	let bin = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
	let sha256 = Digest::of(&release_tarball(files)?).hex();
	write_executable(
		&bin.path().join("gh"),
		&format!(
			"#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\necho '[{{\"verificationResult\":{{\"statement\":{{\"subject\":[{{\"name\":\"acme-ui-1.0.0.tar.gz\",\"digest\":{{\"sha256\":\"{sha256}\"}}}}]}},\"signature\":{{\"certificate\":{{\"sourceRepositoryURI\":\"https://github.com/acme/packs\"}}}}}}}}]'\n",
			bin.path().join("args").display()
		),
	)?;
	Ok(bin)
}

/// Writes an executable through a child process, so this multi-threaded test process never holds it open
/// for writing: on Linux, a process another test forks meanwhile would keep it busy (`ETXTBSY`).
#[cfg(unix)]
fn write_executable(path: &Path, contents: &str) -> Result<(), Box<dyn Error>> {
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

/// [`cuilo`] with the fake `gh` of `bin` on `PATH`.
#[cfg(unix)]
fn cuilo_with_gh(dir: &Path, bin: &tempfile::TempDir) -> Result<Command, Box<dyn Error>> {
	let mut command = cuilo(dir)?;
	command.env("PATH", bin.path());
	Ok(command)
}

#[test]
fn require_attestation_should_refuse_a_folder_on_every_command_that_loads_packs() -> TestResult {
	let dir = project(None)?;
	let refused = "`path:./packs/local` is not a release of a GitHub repository, so it has no GitHub attestation, and `--require-attestation` ";

	for args in [
		&["pack", "add", "./packs/local", "--require-attestation"][..],
		&[
			"add",
			"acme-ui/card",
			"x",
			"--from",
			"./packs/local",
			"--require-attestation",
			"--dry-run",
		],
		&[
			"adopt",
			"acme-ui/card",
			"x",
			"--from",
			"./packs/local",
			"--require-attestation",
			"--dry-run",
		],
		&[
			"update",
			"acme-ui",
			"--from",
			"./packs/local",
			"--require-attestation",
			"--dry-run",
		],
	] {
		cuilo(dir.path())?
			.args(args)
			.assert()
			.failure()
			.stderr(contains(refused).and(contains(REQUIRED)));
	}
	cuilo(dir.path())?
		.args(["pack", "add", "./packs/local"])
		.assert()
		.success();
	cuilo(dir.path())?
		.args(["pack", "add", "ui", "--require-attestation"])
		.assert()
		.success();
	Ok(())
}

#[test]
fn require_attestation_should_need_gh_before_a_release_tarball_downloads() -> TestResult {
	let dir = project(None)?;

	cuilo(dir.path())?
		.args(["pack", "add", RELEASE, "--require-attestation"])
		.assert()
		.failure()
		.stderr(contains(format!(
			"`--require-attestation` requires a GitHub attestation of `{RELEASE}`, which cuilo checks with the GitHub CLI, but `gh` is not on PATH; install it from https://cli.github.com and sign in with `gh auth login`"
		)));
	assert!(!dir.path().join(".home/cache/packs").exists(), "something downloaded");
	Ok(())
}

#[test]
fn a_policy_with_attestations_should_refuse_folders_and_note_it_on_capture() -> TestResult {
	let dir = project(Some(POLICY))?;

	cuilo(dir.path())?
		.args(["add", "acme-ui/card", "x", "--from", "./packs/local", "--dry-run"])
		.assert()
		.failure()
		.stderr(contains(
			"`path:./packs/local` is not a release of a GitHub repository, so it has no GitHub attestation, and `packs.attestations` in `cuilo.policy.toml` requires one",
		));
	cuilo(dir.path())?
		.args([
			"pack",
			"capture",
			"src/lib/badge.ts",
			"--piece",
			"badge",
			"--pack-dir",
			"packs/captured",
			"--dry-run",
		])
		.assert()
		.success()
		.stdout(contains(
			"the team policy blocks adding pieces from this pack until this changes: pack `local` has no GitHub attestation that cuilo verified, and `packs.attestations` in `cuilo.policy.toml` requires one for every pack but official ones",
		));
	cuilo(dir.path())?
		.args(["add", "ui/atom", "Button", "--dry-run"])
		.assert()
		.success();
	Ok(())
}

#[cfg(unix)]
#[test]
fn a_cached_release_tarball_should_reload_attested_once_gh_verifies_it_again() -> TestResult {
	let dir = project(Some(POLICY))?;
	cache_attested(dir.path())?;
	let gh = gh_attesting(&pack_files())?;

	cuilo_with_gh(dir.path(), &gh)?
		.args(["pack", "add", RELEASE, "--require-attestation"])
		.assert()
		.success()
		.stdout(contains(format!(
			"Loaded acme-ui 1.0.0 from {RELEASE} (not signed by a trusted key, attested by acme/packs)"
		)));
	let args = fs::read_to_string(gh.path().join("args"))?;
	fs::remove_file(gh.path().join("args"))?;
	let output = cuilo_with_gh(dir.path(), &gh)?
		.args(["--json", "pack", "add", RELEASE])
		.output()?;
	let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
	cuilo_with_gh(dir.path(), &gh)?
		.args(["add", "acme-ui/card", "user-card", "--dry-run"])
		.assert()
		.success()
		.stdout(contains("src/lib/cards/card.ts"));

	assert!(
		args.contains("\n--repo\nacme/packs\n--source-ref\nrefs/tags/v1.0.0\n--hostname\ngithub.com\n--format\njson\n"),
		"{args}"
	);
	assert_eq!(report["attested"], "acme/packs");
	assert!(
		gh.path().join("args").exists(),
		"the cached tarball reloaded without `gh`"
	);
	Ok(())
}

#[test]
fn a_planted_attestation_record_should_not_stand_for_gh() -> TestResult {
	let dir = project(Some(POLICY))?;
	let digest = Pack::from_files(pack_files())?.digest();
	let entry = dir.path().join(".home/cache/packs").join(digest.hex());
	for (path, bytes) in pack_files() {
		let file = entry.join(path);
		fs::create_dir_all(file.parent().ok_or("no parent")?)?;
		fs::write(file, bytes)?;
	}
	let record = dir.path().join(".home/cache/packs/attestations").join(digest.hex());
	fs::create_dir_all(&record)?;
	fs::write(
		record.join("acme+packs.json"),
		r#"{"repository":"acme/packs","sha256":"0000"}"#,
	)?;
	fs::write(
		dir.path().join("cuilo.lock"),
		format!(
			"version = 1\n\n[[pack]]\nname = \"acme-ui\"\nversion = \"1.0.0\"\nsource = \"{RELEASE}\"\ndigest = \"{digest}\"\nattested = \"acme/packs\"\n"
		),
	)?;

	cuilo(dir.path())?
		.args(["pack", "add", RELEASE, "--require-attestation"])
		.assert()
		.failure()
		.stderr(contains(format!(
			"requires a GitHub attestation of `{RELEASE}`, which cuilo checks with the GitHub CLI, but `gh` is not on PATH"
		)));
	Ok(())
}

#[cfg(unix)]
#[test]
fn update_should_need_the_attestation_for_the_updated_pack_alone() -> TestResult {
	let dir = project(None)?;
	let files = pack_files_requiring("\n[requires]\n\"@local/base\" = \"^1\"\n");
	fs::write(dir.path().join("cuilo.json"), r#"{"sources": {"@local": "./vendor"}}"#)?;
	let base = BTreeMap::from([
		(
			"pack.toml".to_owned(),
			b"schema_version = 1\nname = \"base\"\nversion = \"1.0.0\"\n\n[permissions]\nwrite = [\"src/base/**\"]\n"
				.to_vec(),
		),
		(
			"pieces/button/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"button\"\ntarget = \"src/base\"\n".to_vec(),
		),
		(
			"pieces/button/files/button.ts".to_owned(),
			b"export const button = 1;\n".to_vec(),
		),
	]);
	for (path, bytes) in &base {
		let file = dir.path().join("vendor/packs/base").join(path);
		fs::create_dir_all(file.parent().ok_or("no parent")?)?;
		fs::write(file, bytes)?;
	}
	let base_digest = Pack::from_files(base)?.digest();
	cache_release(
		dir.path(),
		&files,
		&format!(
			"\n[[pack.requires]]\nsource = \"@local/base\"\nrange = \"^1\"\nname = \"base\"\n\n[[pack]]\nname = \"base\"\nversion = \"1.0.0\"\nsource = \"@local/base\"\ndigest = \"{base_digest}\"\n"
		),
	)?;
	let gh = gh_attesting(&files)?;

	let output = cuilo_with_gh(dir.path(), &gh)?
		.args(["update", "acme-ui", "--dry-run"])
		.output()?;
	cuilo_with_gh(dir.path(), &gh)?
		.args(["update", "acme-ui", "--from", "./packs/local", "--dry-run"])
		.assert()
		.failure()
		.stderr(contains(
			"`path:./packs/local` is not a release of a GitHub repository, so it has no GitHub attestation, and `cuilo.lock`, which records that `acme/packs` attested `acme-ui` 1.0.0, requires one",
		));

	let stderr = String::from_utf8(output.stderr)?;
	assert!(output.status.success(), "{stderr}");
	assert!(!stderr.contains("attestation"), "{stderr}");
	Ok(())
}

#[test]
fn a_pinned_attestation_should_be_required_again_without_the_flag() -> TestResult {
	let dir = project(None)?;
	cache_attested(dir.path())?;

	cuilo(dir.path())?
		.args(["add", "acme-ui/card", "user-card", "--dry-run"])
		.assert()
		.failure()
		.stderr(contains(format!(
			"warning: `cuilo.lock`, which records that `acme/packs` attested `acme-ui` 1.0.0, requires a GitHub attestation of `{RELEASE}`, which cuilo checks with the GitHub CLI, but `gh` is not on PATH"
		)));
	Ok(())
}

/// The responses of `cuilo mcp` run by `command`, or of `cuilo mcp --read-only` with `read_only`, to an `initialize`
/// and then an `add_pack` call with `arguments`.
#[cfg(unix)]
fn add_pack_over_mcp(
	mut command: Command,
	arguments: &str,
	read_only: bool,
) -> Result<serde_json::Value, Box<dyn Error>> {
	let input = format!(
		"{{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"initialize\",\"params\":{{}}}}\n{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"add_pack\",\"arguments\":{arguments}}}}}\n"
	);
	command.arg("mcp");
	if read_only {
		command.arg("--read-only");
	}
	let output = command.write_stdin(input).output()?;
	let responses: Vec<serde_json::Value> = String::from_utf8(output.stdout)?
		.lines()
		.map(serde_json::from_str)
		.collect::<Result<_, _>>()?;
	Ok(responses.get(1).cloned().ok_or("no response to the call")?)
}

#[cfg(unix)]
#[test]
fn a_policy_with_attestations_should_hold_over_mcp_and_rpc() -> TestResult {
	let dir = project(Some(POLICY))?;

	let folder = add_pack_over_mcp(cuilo(dir.path())?, r#"{"source":"./packs/local"}"#, false)?;
	let rpc = cuilo(dir.path())?
		.arg("rpc")
		.write_stdin("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"pack.add\",\"params\":{\"source\":\"./packs/local\"}}\n")
		.output()?;
	let rpc: serde_json::Value = serde_json::from_slice(&rpc.stdout)?;
	cache_attested(dir.path())?;
	let gh = gh_attesting(&pack_files())?;
	let cached = add_pack_over_mcp(
		cuilo_with_gh(dir.path(), &gh)?,
		&format!("{{\"source\":\"{RELEASE}\"}}"),
		true,
	)?;

	assert_eq!(folder["result"]["isError"], true);
	let refused = folder["result"]["content"][0]["text"].as_str().unwrap_or_default();
	assert!(
		refused.contains("`path:./packs/local` is not a release of a GitHub repository, so it has no GitHub attestation, and `packs.attestations` in `cuilo.policy.toml` requires one"),
		"{refused}"
	);
	assert!(
		rpc["error"]["message"]
			.as_str()
			.is_some_and(|message| message.contains("is not a release of a GitHub repository")),
		"{rpc}"
	);
	assert_eq!(cached["result"]["isError"], false, "{cached}");
	assert_eq!(cached["result"]["structuredContent"]["attested"], "acme/packs");
	Ok(())
}
