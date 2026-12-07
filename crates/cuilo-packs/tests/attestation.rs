//! GitHub attestations through the public API: release tarballs served in memory and a fake `gh` on a private
//! `PATH`, so nothing reaches GitHub.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use cuilo_core::model::Digest;
use cuilo_packs::attestation::Gh;
use cuilo_packs::transport::{Fetch, FetchError, Header};
use cuilo_packs::{Cache, Resolver, SourceError, write_archive};

type TestResult = Result<(), Box<dyn Error>>;

const RELEASE: &str = "https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz";
const REQUIRED: &str = "`--require-attestation`";

/// Writes an executable through a child process, so this multi-threaded test process never holds it open
/// for writing: on Linux, a process another test forks meanwhile would keep it busy (`ETXTBSY`).
fn write_executable(path: &Path, contents: &str) -> TestResult {
	let mut child = Command::new("/bin/sh")
		.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
		.arg(path)
		.stdin(Stdio::piped())
		.spawn()?;
	child.stdin.take().ok_or("no stdin")?.write_all(contents.as_bytes())?;
	if child.wait()?.success() {
		Ok(())
	} else {
		Err(format!("could not write {}", path.display()).into())
	}
}

/// Serves the release tarball at [`RELEASE`] and records every URL asked for.
#[derive(Debug, Default)]
struct Served {
	tarball: Vec<u8>,
	asked: Mutex<Vec<String>>,
}

impl Fetch for Served {
	fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
		self
			.asked
			.lock()
			.unwrap_or_else(PoisonError::into_inner)
			.push(url.to_owned());
		if url == RELEASE {
			Ok(self.tarball.clone())
		} else {
			Err(FetchError {
				url: url.to_owned(),
				reason: "the server answered HTTP 404".to_owned(),
			})
		}
	}
}

/// A project folder, the release tarball of `acme-ui` 1.0.0, and a private `bin` folder for the fake `gh`.
struct Setup {
	dir: tempfile::TempDir,
	served: Arc<Served>,
}

impl Setup {
	fn new() -> Result<Self, Box<dyn Error>> {
		let files = BTreeMap::from([
			(
				"pack.toml".to_owned(),
				b"schema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\n".to_vec(),
			),
			(
				"pieces/atom/piece.toml".to_owned(),
				b"schema_version = 1\nname = \"atom\"\ntarget = \"src\"\n".to_vec(),
			),
			(
				"pieces/atom/files/atom.ts".to_owned(),
				b"export const atom = 1;\n".to_vec(),
			),
		]);
		let dir = tempfile::tempdir()?;
		fs::create_dir_all(dir.path().join("bin"))?;
		fs::create_dir_all(dir.path().join("work"))?;
		Ok(Self {
			served: Arc::new(Served {
				tarball: write_archive("acme-ui-1.0.0", &files)?,
				..Served::default()
			}),
			dir,
		})
	}

	fn bin(&self) -> PathBuf {
		self.dir.path().join("bin")
	}

	/// Puts a fake `gh` into the private `bin` folder that answers with `script`.
	fn gh(&self, script: &str) -> TestResult {
		write_executable(
			&self.bin().join("gh"),
			&format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$(dirname \"$0\")/args\"\n{script}"),
		)
	}

	/// What `gh attestation verify --format json` prints for an attestation of `sha256` from `repository`.
	fn verified(sha256: &str, repository: &str) -> String {
		format!(
			"echo '[{{\"verificationResult\":{{\"statement\":{{\"subject\":[{{\"name\":\"acme-ui-1.0.0.tar.gz\",\"digest\":{{\"sha256\":\"{sha256}\"}}}}]}},\"signature\":{{\"certificate\":{{\"sourceRepositoryURI\":\"https://github.com/{repository}\"}}}}}}}}]'\n"
		)
	}

	fn sha256(&self) -> String {
		Digest::of(&self.served.tarball).hex()
	}

	fn cache(&self) -> Cache {
		Cache::new(self.dir.path().join("cache"))
	}

	/// A resolver that requires attestations and checks them with the `gh` in the private `bin` folder.
	fn resolver(&self) -> Resolver {
		Resolver::new(self.dir.path())
			.fetch(self.served.clone())
			.cache(Some(self.cache()))
			.require_attestation(REQUIRED)
			.attestations(Arc::new(Gh::on_path(self.bin(), self.dir.path().join("work"))))
	}

	fn gh_ran(&self) -> bool {
		self.bin().join("args").exists()
	}
}

fn attestation_error(result: Result<cuilo_core::Pack, SourceError>) -> Result<String, Box<dyn Error>> {
	match result {
		Err(SourceError::Attestation(message)) => Ok(message),
		other => Err(format!("expected an attestation error, got {other:?}").into()),
	}
}

#[test]
fn a_release_tarball_attested_by_its_repository_should_load_and_be_verified_again_on_every_load() -> TestResult {
	let setup = Setup::new()?;
	setup.gh(&Setup::verified(&setup.sha256(), "acme/packs"))?;

	let pack = setup.resolver().resolve(RELEASE, None)?;
	let args = fs::read_to_string(setup.bin().join("args"))?;
	fs::remove_file(setup.bin().join("args"))?;
	let again = setup.resolver().offline().resolve(RELEASE, Some(pack.digest()))?;
	let verified_again = setup.gh_ran();
	fs::remove_file(setup.bin().join("gh"))?;
	let without_gh = attestation_error(setup.resolver().offline().resolve(RELEASE, Some(pack.digest())))?;

	assert_eq!(pack.attested(), Some("acme/packs"));
	assert!(args.starts_with("attestation\nverify\n"), "{args}");
	assert!(
		args.contains("\n--repo\nacme/packs\n--source-ref\nrefs/tags/v1.0.0\n--hostname\ngithub.com\n"),
		"{args}"
	);
	assert_eq!(again.attested(), Some("acme/packs"));
	assert!(verified_again, "the cached tarball loaded without `gh`");
	assert!(without_gh.contains("but `gh` is not on PATH"), "{without_gh}");
	Ok(())
}

#[test]
fn a_failed_verification_should_refuse_the_pack_with_gh_s_message() -> TestResult {
	let setup = Setup::new()?;
	setup.gh("echo 'Error: no attestations found for subject' >&2\nexit 1\n")?;

	let message = attestation_error(setup.resolver().resolve(RELEASE, None))?;

	assert_eq!(
		message,
		format!(
			"`{RELEASE}` has no GitHub attestation from `acme/packs` that verifies, and {REQUIRED} requires one; `gh attestation verify` says: Error: no attestations found for subject. The release must be built and attested in `acme/packs` with `actions/attest-build-provenance`, as the workflow of `cuilo pack ci` does, and `gh` must be signed in (`gh auth status`)"
		)
	);
	assert!(!setup.dir.path().join("cache").exists(), "a refused pack was cached");
	Ok(())
}

#[test]
fn an_attestation_of_other_bytes_should_refuse_the_pack() -> TestResult {
	let setup = Setup::new()?;
	setup.gh(&Setup::verified(&Digest::of(b"another tarball").hex(), "acme/packs"))?;

	let message = attestation_error(setup.resolver().resolve(RELEASE, None))?;

	assert_eq!(
		message,
		format!(
			"no GitHub attestation from `acme/packs` names the SHA-256 {} of `{RELEASE}`, and {REQUIRED} requires one: the tarball was changed after it was attested, or never attested",
			setup.sha256()
		)
	);
	Ok(())
}

#[test]
fn a_missing_gh_should_refuse_the_pack_before_anything_downloads() -> TestResult {
	let setup = Setup::new()?;

	let message = attestation_error(setup.resolver().resolve(RELEASE, None))?;

	assert_eq!(
		message,
		format!(
			"{REQUIRED} requires a GitHub attestation of `{RELEASE}`, which cuilo checks with the GitHub CLI, but `gh` is not on PATH; install it from https://cli.github.com and sign in with `gh auth login`"
		)
	);
	assert_eq!(
		*setup.served.asked.lock().unwrap_or_else(PoisonError::into_inner),
		Vec::<String>::new()
	);
	Ok(())
}

#[test]
fn a_source_outside_github_releases_should_be_refused_without_running_gh() -> TestResult {
	let setup = Setup::new()?;
	setup.gh(&Setup::verified(&setup.sha256(), "acme/packs"))?;
	let pack = setup.dir.path().join("packs/mine");
	fs::create_dir_all(&pack)?;

	for source in [
		"https://example.com/acme-ui-1.0.0.tar.gz",
		"./packs/mine",
		"git:git@github.com:acme/packs.git@v1.0.0",
	] {
		let message = attestation_error(setup.resolver().resolve(source, None))?;
		assert!(
			message.contains("is not a release of a GitHub repository"),
			"{source}: {message}"
		);
	}
	assert!(!setup.gh_ran());
	assert!(path_unused(&pack));
	Ok(())
}

/// Whether nothing was written into `dir`.
fn path_unused(dir: &Path) -> bool {
	fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none())
}
