//! GitHub attestations of pack release tarballs, checked with `gh attestation verify` before a pack is used.
//!
//! The workflow of `cuilo pack ci` attests `<name>-<version>.tar.gz`, the tarball `cuilo pack publish`
//! uploads, with `actions/attest-build-provenance` in the pack's own repository; cuilo checks that tarball's SHA-256
//! against an attestation from that repository, made for the release's tag.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;
use std::{env, fmt};

use cuilo_core::model::Digest;
use cuilo_core::process::{self, Scratch, ToolEnv};
use serde_json::Value;

/// How long `gh attestation verify` may run.
const TIMEOUT: Duration = Duration::from_mins(2);

/// The variables `gh` keeps from cuilo's environment beyond the ones every tool gets: its tokens, its config folder,
/// and the session bus that its keyring on Linux needs.
const GH_VARS: [&str; 4] = ["GH_TOKEN", "GITHUB_TOKEN", "GH_CONFIG_DIR", "DBUS_SESSION_BUS_ADDRESS"];

/// What `gh` gets set, so it never prompts or checks for its own updates.
const GH_SET: [(&str, &str); 3] = [
	("GH_PROMPT_DISABLED", "1"),
	("GH_NO_UPDATE_NOTIFIER", "1"),
	("NO_COLOR", "1"),
];

/// The longest part of `gh`'s message an error quotes.
const MAX_MESSAGE: usize = 400;

/// Why a tarball's attestation did not verify.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AttestationError {
	/// `gh` is not installed.
	#[error("the GitHub CLI, `gh`, is not on PATH")]
	NoGh,
	/// `gh` could not run to the end.
	#[error("could not run `gh attestation verify`: {0}")]
	Run(String),
	/// `gh` found no attestation from the repository that verifies.
	#[error("`gh attestation verify` refused it: {0}")]
	Refused(String),
	/// `gh` verified attestations, but none names the tarball's SHA-256.
	#[error("`gh attestation verify` found no attestation from `{repository}` of the SHA-256 {sha256}")]
	Digest {
		/// The repository, `owner/name`.
		repository: String,
		/// The tarball's SHA-256, in lowercase hex.
		sha256: String,
	},
	/// `gh` printed nothing cuilo can read.
	#[error("`gh attestation verify` printed no result cuilo can read: {0}")]
	Output(String),
}

/// Checks GitHub attestations of release tarballs; [`Gh`] runs the GitHub CLI, and tests answer for it.
pub trait Attestations: Send + Sync + fmt::Debug {
	/// Whether attestations can be checked at all, asked before the tarball downloads.
	fn ready(&self) -> Result<(), AttestationError> {
		Ok(())
	}

	/// Checks that `tarball`, the file `file` of the release `tag`, has a GitHub attestation from the repository
	/// `repository`, written `owner/name`, made from that tag, whose subject is its SHA-256.
	fn verify(&self, tarball: &[u8], file: &str, repository: &str, tag: &str) -> Result<(), AttestationError>;
}

/// `gh attestation verify <tarball> --repo <owner>/<name> --source-ref refs/tags/<tag> --hostname github.com --format
/// json`, with `gh` found on `PATH` outside every project, run in cuilo's cache folder with a minimal environment.
#[derive(Clone, Debug, Default)]
pub struct Gh {
	/// The folders to find `gh` in, instead of cuilo's `PATH`.
	path: Option<OsString>,
	/// The folder it runs in and the tarball is written to, instead of cuilo's cache folder.
	dir: Option<PathBuf>,
}

impl Gh {
	/// `gh` on cuilo's `PATH`, outside every project, run in cuilo's cache folder.
	#[must_use]
	pub fn system() -> Self {
		Self::default()
	}

	/// `gh` in the folders `path` lists, as `PATH` does, run in the folder `dir`; for tests and wrappers.
	#[must_use]
	pub fn on_path(path: impl Into<OsString>, dir: impl Into<PathBuf>) -> Self {
		Self {
			path: Some(path.into()),
			dir: Some(dir.into()),
		}
	}

	/// The `gh` to run.
	fn program(&self) -> Result<PathBuf, AttestationError> {
		match &self.path {
			Some(path) => {
				let extensions = process::extensions(cfg!(windows), env::var_os("PATHEXT").as_deref());
				process::find("gh", Some(path), &extensions).ok_or(AttestationError::NoGh)
			}
			None => process::locate("gh").map_err(|error| failed(&error)),
		}
	}
}

/// The error for a `gh` that could not run.
fn failed(error: &process::RunError) -> AttestationError {
	if error.not_found() {
		AttestationError::NoGh
	} else {
		AttestationError::Run(error.to_string())
	}
}

impl Attestations for Gh {
	fn ready(&self) -> Result<(), AttestationError> {
		self.program().map(|_| ())
	}

	fn verify(&self, tarball: &[u8], file: &str, repository: &str, tag: &str) -> Result<(), AttestationError> {
		let program = self.program()?;
		let dir = match &self.dir {
			Some(dir) => dir.clone(),
			None => process::tool_dir().map_err(|error| failed(&error))?,
		};
		let scratch = Scratch::new(&dir, "attestation")
			.map_err(|error| AttestationError::Run(format!("{}: {error}", dir.display())))?;
		let path = scratch
			.write_bytes(file, tarball)
			.map_err(|error| AttestationError::Run(format!("could not write `{file}`: {error}")))?;
		let args: Vec<OsString> = vec![
			"attestation".into(),
			"verify".into(),
			path.into_os_string(),
			"--repo".into(),
			repository.into(),
			"--source-ref".into(),
			format!("refs/tags/{tag}").into(),
			"--hostname".into(),
			"github.com".into(),
			"--format".into(),
			"json".into(),
		];
		let env = ToolEnv {
			keep: &GH_VARS,
			set: &GH_SET,
		};
		let output = process::run_user_tool(&program, &args, &env, TIMEOUT, &dir).map_err(|error| failed(&error))?;
		if !output.status.success() {
			return Err(AttestationError::Refused(message(&output.stderr, &output.stdout)));
		}
		check(&output.stdout, &Digest::of(tarball).hex(), repository)
	}
}

/// Checks what `gh attestation verify --format json` printed: an attestation whose statement names `sha256` as a
/// subject's digest, and whose certificate names `repository` as the source repository.
pub fn check(stdout: &[u8], sha256: &str, repository: &str) -> Result<(), AttestationError> {
	let results: Value =
		serde_json::from_slice(stdout).map_err(|error| AttestationError::Output(format!("not JSON ({error})")))?;
	let results = results
		.as_array()
		.ok_or_else(|| AttestationError::Output("not a JSON array".to_owned()))?;
	let expected = format!("https://github.com/{repository}");
	let matches = results.iter().any(|result| {
		let verified = &result["verificationResult"];
		let names_digest = verified["statement"]["subject"].as_array().is_some_and(|subjects| {
			subjects.iter().any(|subject| {
				subject["digest"]["sha256"]
					.as_str()
					.is_some_and(|digest| digest.eq_ignore_ascii_case(sha256))
			})
		});
		let from_repository = verified["signature"]["certificate"]["sourceRepositoryURI"]
			.as_str()
			.is_some_and(|uri| uri.eq_ignore_ascii_case(&expected));
		names_digest && from_repository
	});
	if matches {
		Ok(())
	} else {
		Err(AttestationError::Digest {
			repository: repository.to_owned(),
			sha256: sha256.to_owned(),
		})
	}
}

/// The first lines `gh` wrote to `stderr`, else to `stdout`, on one line and shortened, without control characters.
fn message(stderr: &[u8], stdout: &[u8]) -> String {
	let text = String::from_utf8_lossy(if stderr.iter().any(|byte| !byte.is_ascii_whitespace()) {
		stderr
	} else {
		stdout
	});
	let line: String = text
		.lines()
		.map(str::trim)
		.filter(|line| !line.is_empty())
		.collect::<Vec<_>>()
		.join(" ")
		.chars()
		.map(|c| if c.is_control() { ' ' } else { c })
		.collect();
	if line.is_empty() {
		return "it exited with an error and said nothing".to_owned();
	}
	match line.char_indices().nth(MAX_MESSAGE) {
		Some((at, _)) => format!("{}…", &line[..at]),
		None => line,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const SHA: &str = "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9";

	fn result(sha256: &str, repository: Option<&str>) -> Value {
		let mut result = serde_json::json!({
			"verificationResult": {
				"statement": {
					"subject": [{ "name": "acme-ui-1.0.0.tar.gz", "digest": { "sha256": sha256 } }],
					"predicateType": "https://slsa.dev/provenance/v1"
				}
			}
		});
		if let Some(repository) = repository {
			result["verificationResult"]["signature"] =
				serde_json::json!({ "certificate": { "sourceRepositoryURI": format!("https://github.com/{repository}") } });
		}
		result
	}

	fn output(results: &[Value]) -> Vec<u8> {
		serde_json::to_vec(results).unwrap()
	}

	#[test]
	fn check_should_pass_an_attestation_of_the_digest_from_the_repository() {
		assert_eq!(
			check(&output(&[result(SHA, Some("Acme/Packs"))]), SHA, "acme/packs"),
			Ok(())
		);
		assert_eq!(
			check(
				&output(&[
					result("00", Some("acme/packs")),
					result(&SHA.to_ascii_uppercase(), Some("acme/packs"))
				]),
				SHA,
				"acme/packs"
			),
			Ok(())
		);
	}

	#[test]
	fn check_should_refuse_another_digest_another_repository_or_unreadable_output() {
		let digest = AttestationError::Digest {
			repository: "acme/packs".to_owned(),
			sha256: SHA.to_owned(),
		};

		assert_eq!(
			check(&output(&[result("00", Some("acme/packs"))]), SHA, "acme/packs"),
			Err(digest.clone())
		);
		assert_eq!(
			check(&output(&[result(SHA, Some("evil/packs"))]), SHA, "acme/packs"),
			Err(digest.clone())
		);
		assert_eq!(
			check(&output(&[result(SHA, None)]), SHA, "acme/packs"),
			Err(digest.clone()),
			"a result that names no source repository"
		);
		assert_eq!(check(b"[]", SHA, "acme/packs"), Err(digest));
		assert!(matches!(
			check(b"{}", SHA, "acme/packs"),
			Err(AttestationError::Output(_))
		));
		assert!(matches!(
			check(b"nope", SHA, "acme/packs"),
			Err(AttestationError::Output(_))
		));
	}

	#[test]
	fn message_should_be_one_short_printable_line() {
		assert_eq!(
			message(b"\nError: no attestations found\n  for subject\n", b""),
			"Error: no attestations found for subject"
		);
		assert_eq!(message(b"  ", b"out\x1b[31m"), "out [31m");
		assert_eq!(message(b"", b""), "it exited with an error and said nothing");
		assert_eq!(
			message("x".repeat(500).as_bytes(), b"").chars().count(),
			MAX_MESSAGE + 1
		);
	}

	#[cfg(unix)]
	mod gh {
		use std::fs;
		use std::io::Write as _;

		use super::*;

		/// Writes an executable through a child process, so this multi-threaded test process never holds it
		/// open for writing: on Linux, a process another test forks meanwhile would keep it busy (`ETXTBSY`).
		fn write_executable(path: &std::path::Path, contents: &str) {
			let mut child = std::process::Command::new("/bin/sh")
				.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
				.arg(path)
				.stdin(std::process::Stdio::piped())
				.spawn()
				.unwrap();
			child.stdin.take().unwrap().write_all(contents.as_bytes()).unwrap();
			assert!(child.wait().unwrap().success(), "could not write {}", path.display());
		}

		/// A fake `gh` in the private folder `bin` of `dir`, which logs its arguments and environment there and answers
		/// with `script`; returns that folder, the `PATH` to find it on.
		fn fake(dir: &std::path::Path, script: &str) -> PathBuf {
			let bin = dir.join("bin");
			fs::create_dir_all(&bin).unwrap();
			write_executable(
				&bin.join("gh"),
				&format!(
					"#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$(dirname \"$0\")/args\"\nenv > \"$(dirname \"$0\")/env\"\n{script}"
				),
			);
			bin
		}

		#[test]
		fn verify_should_run_gh_on_the_tarball_with_the_repository_and_a_minimal_environment() {
			let dir = tempfile::tempdir().unwrap();
			let tarball = b"tarball";
			let sha = Digest::of(tarball).hex();
			let answer = String::from_utf8(output(&[result(&sha, Some("acme/packs"))])).unwrap();
			let path = fake(
				dir.path(),
				&format!("cat \"$3\" > \"$(dirname \"$0\")/seen\"\necho '{answer}'\n"),
			);
			let work = dir.path().join("work");
			fs::create_dir(&work).unwrap();

			Gh::on_path(&path, &work)
				.verify(tarball, "acme-ui-1.0.0.tar.gz", "acme/packs", "ui/v1.0.0")
				.unwrap();

			let args = fs::read_to_string(path.join("args")).unwrap();
			let lines: Vec<&str> = args.lines().collect();
			assert_eq!(lines[..2], ["attestation", "verify"]);
			assert!(lines[2].ends_with("/acme-ui-1.0.0.tar.gz"), "{}", lines[2]);
			assert_eq!(
				lines[3..],
				[
					"--repo",
					"acme/packs",
					"--source-ref",
					"refs/tags/ui/v1.0.0",
					"--hostname",
					"github.com",
					"--format",
					"json"
				]
			);
			assert_eq!(fs::read(path.join("seen")).unwrap(), tarball);
			let env = fs::read_to_string(path.join("env")).unwrap();
			assert!(env.contains("GH_PROMPT_DISABLED=1"), "{env}");
			assert!(!env.contains("CARGO_MANIFEST_DIR"), "{env}");
			assert_eq!(
				fs::read_dir(&work).unwrap().count(),
				0,
				"the tarball outlived the check"
			);
		}

		#[test]
		fn verify_should_refuse_a_failed_verification_with_gh_s_message() {
			let dir = tempfile::tempdir().unwrap();
			let path = fake(
				dir.path(),
				"echo 'Error: no attestations found for subject' >&2\nexit 1\n",
			);

			let error = Gh::on_path(&path, dir.path()).verify(b"x", "acme-ui-1.0.0.tar.gz", "acme/packs", "v1.0.0");

			assert_eq!(
				error,
				Err(AttestationError::Refused(
					"Error: no attestations found for subject".to_owned()
				))
			);
		}

		#[test]
		fn verify_should_refuse_an_attestation_of_other_bytes() {
			let dir = tempfile::tempdir().unwrap();
			let answer = String::from_utf8(output(&[result(SHA, Some("acme/packs"))])).unwrap();
			let path = fake(dir.path(), &format!("echo '{answer}'\n"));

			let error = Gh::on_path(&path, dir.path()).verify(b"other bytes", "acme-ui-1.0.0.tar.gz", "acme/packs", "v1.0.0");

			assert!(matches!(error, Err(AttestationError::Digest { .. })), "{error:?}");
		}

		#[test]
		fn verify_should_say_when_gh_is_missing() {
			let dir = tempfile::tempdir().unwrap();
			fs::create_dir(dir.path().join("bin")).unwrap();
			let gh = Gh::on_path(dir.path().join("bin"), dir.path());

			assert_eq!(gh.ready(), Err(AttestationError::NoGh));
			assert_eq!(
				gh.verify(b"x", "a-1.0.0.tar.gz", "acme/packs", "v1.0.0"),
				Err(AttestationError::NoGh)
			);
		}
	}
}
