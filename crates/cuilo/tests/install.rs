//! `--install` runs the project's package manager only in a trusted project, on a copy of the Hono fixture.
#![cfg(unix)]

use std::error::Error;
use std::fs;
use std::path::Path;

use assert_cmd::Command;
use cuilo_core::brand;
use cuilo_packs::revocations::TEST_OFFLINE_VAR;
use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::contains;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const MODEL: &str = "src/modules/blog-posts/blog-post.model.ts";

/// A copy of `fixtures/stacks/hono` in `project/`, with a fake `bun` in `fake-bin/` that saves its arguments
/// in `bun-args`.
fn hono() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/stacks/hono");
	let dir = tempfile::tempdir()?;
	copy(&fixture, &dir.path().join("project"))?;
	let fakes = dir.path().join("fake-bin");
	fs::create_dir(&fakes)?;
	write_executable(
		&fakes.join("bun"),
		&format!("#!/bin/sh\necho \"$@\" > '{}'\n", dir.path().join("bun-args").display()),
	)?;
	Ok(dir)
}

/// Writes an executable through a child process, so this multi-threaded test process never holds it open for
/// writing while another test forks (`ETXTBSY` on Linux).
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

fn copy(from: &Path, to: &Path) -> TestResult {
	fs::create_dir_all(to)?;
	for entry in fs::read_dir(from)? {
		let path = entry?.path();
		let target = to.join(path.file_name().ok_or("no file name")?);
		if path.is_dir() {
			copy(&path, &target)?;
		} else {
			fs::copy(&path, &target)?;
		}
	}
	Ok(())
}

fn in_project(dir: &tempfile::TempDir) -> Result<Command, Box<dyn Error>> {
	let mut command = Command::cargo_bin(brand::BINARY_NAME)?;
	command
		.current_dir(dir.path().join("project"))
		.env("CUILO_CONFIG_DIR", dir.path().join("home/config"))
		.env("CUILO_CACHE_DIR", dir.path().join("home/cache"))
		.env(TEST_OFFLINE_VAR, "1")
		.env(
			"PATH",
			format!("{}:/usr/bin:/bin", dir.path().join("fake-bin").display()),
		)
		.env("NO_COLOR", "1")
		.env_remove("LC_ALL")
		.env_remove("LC_MESSAGES")
		.env_remove("LANG")
		.arg("--no-input");
	Ok(command)
}

const ADD: [&str; 5] = ["add", "backend/resource", "blog-post", "--yes", "--install"];

#[test]
fn install_should_change_nothing_in_an_untrusted_project() -> TestResult {
	let dir = hono()?;

	in_project(&dir)?.args(ADD).assert().code(2).stderr(
		contains("Nothing was changed")
			.and(contains("cuilo trust"))
			.and(contains(".pnpmfile.cjs")),
	);

	assert!(!dir.path().join("project").join(MODEL).exists());
	assert!(!dir.path().join("bun-args").exists());
	Ok(())
}

#[test]
fn install_should_explain_the_refusal_in_json() -> TestResult {
	let dir = hono()?;

	let output = in_project(&dir)?.arg("--json").args(ADD).output()?;

	assert_eq!(output.status.code(), Some(2));
	let value: Value = serde_json::from_slice(&output.stdout)?;
	assert_eq!(value["applied"], Value::Null);
	assert!(
		value["error"]
			.as_str()
			.is_some_and(|error| error.contains("cuilo trust")),
		"{value}"
	);
	assert!(!dir.path().join("bun-args").exists());
	Ok(())
}

#[test]
fn install_should_run_the_package_manager_once_the_project_is_trusted() -> TestResult {
	let dir = hono()?;
	in_project(&dir)?.arg("trust").assert().success();

	in_project(&dir)?
		.args(ADD)
		.assert()
		.success()
		.stderr(contains("$ bun add"));

	assert!(dir.path().join("project").join(MODEL).exists());
	let args = fs::read_to_string(dir.path().join("bun-args"))?;
	assert!(args.starts_with("add ") && args.contains("zod"), "{args}");
	Ok(())
}

#[test]
fn install_should_be_refused_after_trust_is_revoked() -> TestResult {
	let dir = hono()?;
	in_project(&dir)?.args(["trust", "--revoke"]).assert().success();

	in_project(&dir)?
		.args(ADD)
		.assert()
		.code(2)
		.stderr(contains("cuilo trust"));

	assert!(!dir.path().join("bun-args").exists());
	Ok(())
}
