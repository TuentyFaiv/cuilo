//! The install scripts against a release served from a folder: checksums, signatures and the
//! receipt `cuilo upgrade` looks for.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use cuilo_core::brand;
use cuilo_core::model::Digest;
use cuilo_packs::signing::SigningKey;

type TestResult = Result<(), Box<dyn Error>>;

/// The release key the signature tests put into a copy of install.sh, made once per run.
fn test_key() -> Result<&'static SigningKey, Box<dyn Error>> {
	static KEY: OnceLock<SigningKey> = OnceLock::new();
	if KEY.get().is_none() {
		let _ = KEY.set(SigningKey::generate()?);
	}
	Ok(KEY.get().ok_or("no signing key")?)
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn script(name: &str) -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install").join(name)
}

/// What a release folder serves besides the binary and its checksums.
#[derive(Clone, Default)]
struct Served {
	/// `SHA256SUMS` lists another digest for the binary.
	tamper: bool,
	/// There is no `latest` channel yet, only `latest-pre`.
	no_stable: bool,
	/// The comment of the binary's signature by [`test_key`].
	signed_as: Option<String>,
}

/// A release folder holding this build of cuilo as `binary`, with its `SHA256SUMS` and channels.
fn release(dir: &Path, binary: &str, served: &Served) -> Result<PathBuf, Box<dyn Error>> {
	let release = dir.join("release");
	fs::create_dir_all(&release)?;
	let bytes = fs::read(assert_cmd::cargo::cargo_bin("cuilo"))?;
	fs::write(release.join(binary), &bytes)?;
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt as _;
		fs::set_permissions(release.join(binary), fs::Permissions::from_mode(0o755))?;
	}
	let digest = if served.tamper {
		Digest::of(b"other")
	} else {
		Digest::of(&bytes)
	};
	fs::write(
		release.join("SHA256SUMS"),
		format!(
			"{}  {binary}\n{}  cuilo-elsewhere\n",
			digest.hex(),
			Digest::of(b"x").hex()
		),
	)?;
	if !served.no_stable {
		fs::write(release.join("latest"), format!("{VERSION}\n"))?;
	}
	fs::write(release.join("latest-pre"), format!("{VERSION}\n"))?;
	if let Some(comment) = &served.signed_as {
		fs::write(
			release.join(format!("{binary}.sig")),
			test_key()?.sign(comment, &bytes)?.to_text(),
		)?;
	}
	Ok(release)
}

/// The full path of an OpenSSL on this machine that checks ML-DSA-87 signatures, from where the install scripts
/// look for one; install.sh runs with a `PATH` of its own, so a bare `openssl` could be another.
fn openssl() -> Option<String> {
	let (on_path, others) = if cfg!(windows) {
		let programs = std::env::var("ProgramFiles").unwrap_or_default();
		(
			Command::new("where.exe").arg("openssl").output(),
			vec![
				format!(r"{programs}\Git\mingw64\bin\openssl.exe"),
				format!(r"{programs}\Git\usr\bin\openssl.exe"),
			],
		)
	} else {
		(
			Command::new("sh").args(["-c", "command -v openssl"]).output(),
			vec![
				"/opt/homebrew/opt/openssl@3/bin/openssl".to_owned(),
				"/usr/local/opt/openssl@3/bin/openssl".to_owned(),
			],
		)
	};
	let on_path = on_path
		.ok()
		.and_then(|output| {
			Some(
				String::from_utf8_lossy(&output.stdout)
					.lines()
					.next()?
					.trim()
					.to_owned(),
			)
		})
		.filter(|path| Path::new(path).is_absolute());
	on_path.into_iter().chain(others).find(|candidate| {
		Command::new(candidate)
			.args(["list", "-signature-algorithms"])
			.output()
			.is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("ML-DSA-87"))
	})
}

#[cfg(unix)]
mod shell {
	use std::io::Write as _;
	use std::process::{Output, Stdio};

	use super::*;

	/// The binary install.sh picks on this machine.
	fn binary() -> String {
		let os = if cfg!(target_os = "macos") {
			"apple-darwin"
		} else {
			"unknown-linux-musl"
		};
		let arch = match std::env::consts::ARCH {
			"aarch64" => "aarch64",
			_ if cfg!(target_os = "macos") && rosetta() => "aarch64",
			other => other,
		};
		format!("cuilo-{arch}-{os}")
	}

	fn rosetta() -> bool {
		Command::new("sysctl")
			.args(["-n", "sysctl.proc_translated"])
			.output()
			.is_ok_and(|output| output.stdout.trim_ascii() == b"1")
	}

	/// Writes an executable through a child process, so this multi-threaded test process never holds it
	/// open for writing: on Linux, a process another test forks meanwhile would keep it busy (`ETXTBSY`).
	fn executable(path: &Path, text: &str) -> Result<(), Box<dyn Error>> {
		let mut child = Command::new("/bin/sh")
			.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
			.arg(path)
			.stdin(Stdio::piped())
			.spawn()?;
		child.stdin.take().ok_or("no stdin")?.write_all(text.as_bytes())?;
		if child.wait()?.success() {
			Ok(())
		} else {
			Err(format!("could not write {}", path.display()).into())
		}
	}

	/// A folder with a fake `curl` serving files from `release` and logging its arguments.
	fn fakes(dir: &Path, release: &Path) -> Result<PathBuf, Box<dyn Error>> {
		let bin = dir.join("fake-bin");
		fs::create_dir_all(&bin)?;
		executable(
			&bin.join("curl"),
			&format!(
				"#!/bin/sh\necho \"$@\" >> '{log}'\nout=''\nurl=''\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    --output) out=\"$2\"; shift ;;\n    --max-filesize) shift ;;\n    *) url=\"$1\" ;;\n  esac\n  shift\ndone\nfile='{release}'/\"${{url##*/}}\"\n[ -f \"$file\" ] || exit 22\ncp \"$file\" \"$out\"\n",
				log = dir.join("curl.log").display(),
				release = release.display(),
			),
		)?;
		Ok(bin)
	}

	/// Runs `script` with only the fakes and the system folders on `PATH`, and no OpenSSL unless `env` names one.
	fn run(dir: &Path, script: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
		let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", dir.join("fake-bin").display());
		let mut command = Command::new("sh");
		command
			.arg(script)
			.args(args)
			.env("PATH", path)
			.env("HOME", dir)
			.env("CUILO_INSTALL", dir.join("cuilo"))
			.env("CUILO_OPENSSL", dir.join("no-openssl"))
			.env_remove("CUILO_VERSION")
			.env_remove("CUILO_REQUIRE_SIGNATURE");
		for (name, value) in env {
			command.env(name, value);
		}
		Ok(command.output()?)
	}

	fn install(dir: &Path, served: &Served, args: &[&str]) -> Result<Output, Box<dyn Error>> {
		let release = release(dir, &binary(), served)?;
		fakes(dir, &release)?;
		run(dir, &script("install.sh"), args, &[])
	}

	/// A copy of install.sh that carries [`test_key`], run with `openssl` and signatures required.
	fn install_signed(dir: &Path, served: &Served, openssl: &str) -> Result<Output, Box<dyn Error>> {
		let release = release(dir, &binary(), served)?;
		fakes(dir, &release)?;
		let text = fs::read_to_string(script("install.sh"))?;
		let key_line = text
			.lines()
			.find(|line| line.starts_with("release_key="))
			.ok_or("install.sh has no release_key line")?;
		let copy = dir.join("install.sh");
		fs::write(
			&copy,
			text.replacen(
				key_line,
				&format!("release_key=\"{}\"", test_key()?.public().to_text()),
				1,
			),
		)?;
		run(
			dir,
			&copy,
			&[],
			&[("CUILO_REQUIRE_SIGNATURE", "1"), ("CUILO_OPENSSL", openssl)],
		)
	}

	fn text(output: &Output) -> String {
		format!(
			"{}{}",
			String::from_utf8_lossy(&output.stdout),
			String::from_utf8_lossy(&output.stderr)
		)
	}

	fn installed(dir: &Path) -> PathBuf {
		dir.join("cuilo/bin/cuilo")
	}

	#[test]
	fn install_sh_should_install_the_latest_checked_binary_with_a_receipt() -> TestResult {
		let dir = tempfile::tempdir()?;

		let output = install(dir.path(), &Served::default(), &[])?;

		let text = text(&output);
		assert!(output.status.success(), "{text}");
		assert!(text.contains(&format!("Installed cuilo {VERSION}")), "{text}");
		assert!(
			text.contains("SHA-256 checked; with OpenSSL 3.5 or later it checks the signature too"),
			"{text}"
		);
		assert_eq!(
			fs::read(installed(dir.path()))?,
			fs::read(assert_cmd::cargo::cargo_bin("cuilo"))?
		);
		let receipt = fs::read_to_string(dir.path().join("cuilo/bin").join(brand::INSTALL_RECEIPT))?;
		assert!(receipt.contains(&format!("\"version\": \"{VERSION}\"")), "{receipt}");
		let log = fs::read_to_string(dir.path().join("curl.log"))?;
		assert!(
			log
				.lines()
				.all(|line| line.starts_with("--proto =https --tlsv1.2 --fail")),
			"{log}"
		);
		assert!(!log.contains("--location"), "install.sh follows redirects: {log}");
		assert!(log.contains(&format!("{}/latest\n", brand::DOWNLOAD_URL)), "{log}");
		assert!(
			log.contains(&format!("{}/v{VERSION}/{}\n", brand::DOWNLOAD_URL, binary())),
			"{log}"
		);
		Ok(())
	}

	#[test]
	fn install_sh_should_say_it_installs_a_pre_release_while_there_is_no_stable_one() -> TestResult {
		let dir = tempfile::tempdir()?;

		let output = install(
			dir.path(),
			&Served {
				no_stable: true,
				..Served::default()
			},
			&[],
		)?;

		let text = text(&output);
		assert!(output.status.success(), "{text}");
		assert!(
			text.contains(&format!("No stable release yet; installing the pre-release {VERSION}")),
			"{text}"
		);
		Ok(())
	}

	#[test]
	fn install_sh_should_refuse_a_binary_that_does_not_match_its_checksum() -> TestResult {
		let dir = tempfile::tempdir()?;

		let output = install(
			dir.path(),
			&Served {
				tamper: true,
				..Served::default()
			},
			&[],
		)?;

		assert!(!output.status.success());
		assert!(text(&output).contains("does not match SHA256SUMS"), "{}", text(&output));
		assert!(!installed(dir.path()).exists());
		Ok(())
	}

	#[test]
	fn install_sh_should_refuse_a_version_that_is_not_one_before_downloading() -> TestResult {
		let dir = tempfile::tempdir()?;

		let output = install(dir.path(), &Served::default(), &["../../evil"])?;

		assert!(!output.status.success());
		assert!(text(&output).contains("is not a cuilo version"), "{}", text(&output));
		assert!(!dir.path().join("curl.log").exists(), "it downloaded something");
		Ok(())
	}

	#[test]
	fn install_sh_should_refuse_to_skip_a_required_signature() -> TestResult {
		let dir = tempfile::tempdir()?;
		let release = release(dir.path(), &binary(), &Served::default())?;
		fakes(dir.path(), &release)?;

		let output = run(
			dir.path(),
			&script("install.sh"),
			&[],
			&[("CUILO_REQUIRE_SIGNATURE", "1")],
		)?;

		assert!(!output.status.success());
		assert!(
			text(&output).contains("CUILO_REQUIRE_SIGNATURE=1 needs OpenSSL 3.5 or later"),
			"{}",
			text(&output)
		);
		assert!(!installed(dir.path()).exists());
		Ok(())
	}

	#[test]
	fn install_sh_should_check_the_signature_names_this_version_and_file() -> TestResult {
		let Some(openssl) = openssl() else {
			eprintln!("skipped: no OpenSSL here checks ML-DSA-87 signatures");
			return Ok(());
		};
		let good = tempfile::tempdir()?;
		let output = install_signed(
			good.path(),
			&Served {
				signed_as: Some(format!("cuilo {VERSION} {}", binary())),
				..Served::default()
			},
			&openssl,
		)?;
		assert!(output.status.success(), "{}", text(&output));
		assert!(
			text(&output).contains("ML-DSA-87 signature and SHA-256 checked"),
			"{}",
			text(&output)
		);

		let old = tempfile::tempdir()?;
		let output = install_signed(
			old.path(),
			&Served {
				signed_as: Some("cuilo 0.0.1 cuilo-elsewhere".to_owned()),
				..Served::default()
			},
			&openssl,
		)?;
		assert!(!output.status.success());
		assert!(text(&output).contains("is signed as `cuilo 0.0.1"), "{}", text(&output));
		assert!(!installed(old.path()).exists());

		let unsigned = tempfile::tempdir()?;
		let output = install_signed(unsigned.path(), &Served::default(), &openssl)?;
		assert!(!output.status.success());
		assert!(text(&output).contains("could not download"), "{}", text(&output));
		assert!(!installed(unsigned.path()).exists());
		Ok(())
	}

	#[test]
	fn install_sh_should_refuse_a_binary_another_key_signed() -> TestResult {
		let Some(openssl) = openssl() else {
			eprintln!("skipped: no OpenSSL here checks ML-DSA-87 signatures");
			return Ok(());
		};
		let dir = tempfile::tempdir()?;
		let release = release(dir.path(), &binary(), &Served::default())?;
		let other = SigningKey::generate()?;
		let bytes = fs::read(release.join(binary()))?;
		let forged = other.sign(&format!("cuilo {VERSION} {}", binary()), &bytes)?.to_text();
		let swapped_back = forged.replace(&other.public().to_text(), &test_key()?.public().to_text());
		fs::write(release.join(format!("{}.sig", binary())), &forged)?;

		let output = install_signed(dir.path(), &Served::default(), &openssl)?;
		fs::write(release.join(format!("{}.sig", binary())), &swapped_back)?;
		let relabeled = install_signed(dir.path(), &Served::default(), &openssl)?;

		for output in [output, relabeled] {
			assert!(!output.status.success());
			assert!(
				text(&output).contains("is not signed by the cuilo release key"),
				"{}",
				text(&output)
			);
		}
		assert!(!installed(dir.path()).exists());
		Ok(())
	}
}

/// install.ps1, run on Windows, and elsewhere when `CUILO_TEST_PWSH` names a PowerShell.
mod powershell {
	use std::process::Output;

	use super::*;

	fn pwsh() -> Option<String> {
		match std::env::var("CUILO_TEST_PWSH") {
			Ok(pwsh) => Some(pwsh),
			Err(_) if cfg!(windows) => Some("pwsh".to_owned()),
			Err(_) => None,
		}
	}

	fn arch() -> &'static str {
		if std::env::consts::ARCH == "aarch64" {
			"aarch64"
		} else {
			"x86_64"
		}
	}

	/// The binary install.ps1 picks for [`arch`].
	fn binary() -> String {
		format!("cuilo-{}-pc-windows-msvc.exe", arch())
	}

	/// Runs `script` with downloads served from `release`, and no OpenSSL unless `env` names one.
	fn run(
		pwsh: &str,
		dir: &Path,
		script: &Path,
		release: &Path,
		env: &[(&str, &str)],
	) -> Result<Output, Box<dyn Error>> {
		let mock = "function Invoke-WebRequest { param([string]$Uri, [string]$OutFile, [switch]$UseBasicParsing, [int]$MaximumRedirection) \
			$file = Join-Path $env:CUILO_TEST_RELEASE ($Uri -split '/')[-1]; \
			if (-not (Test-Path $file)) { throw \"404 $Uri\" }; Copy-Item $file $OutFile }";
		let mut command = Command::new(pwsh);
		command
			.args(["-NoProfile", "-NonInteractive", "-Command"])
			.arg(format!("{mock}; & '{}'", script.display()))
			.env("CUILO_TEST_RELEASE", release)
			.env("CUILO_INSTALL", dir.join("cuilo"))
			.env("CUILO_NO_MODIFY_PATH", "1")
			.env(
				"PROCESSOR_ARCHITECTURE",
				if arch() == "aarch64" { "ARM64" } else { "AMD64" },
			)
			.env_remove("PROCESSOR_ARCHITEW6432")
			.env("CUILO_OPENSSL", dir.join("no-openssl"))
			.env_remove("CUILO_VERSION")
			.env_remove("CUILO_REQUIRE_SIGNATURE");
		for (name, value) in env {
			command.env(name, value);
		}
		Ok(command.output()?)
	}

	/// A copy of install.ps1 that carries [`test_key`], run with `openssl` and signatures required.
	fn install_signed(pwsh: &str, dir: &Path, release: &Path, openssl: &str) -> Result<Output, Box<dyn Error>> {
		let text = fs::read_to_string(script("install.ps1"))?;
		let key_line = text
			.lines()
			.find(|line| line.starts_with("$ReleaseKey = "))
			.ok_or("install.ps1 has no $ReleaseKey line")?;
		let copy = dir.join("install.ps1");
		fs::write(
			&copy,
			text.replacen(
				key_line,
				&format!("$ReleaseKey = '{}'", test_key()?.public().to_text()),
				1,
			),
		)?;
		run(
			pwsh,
			dir,
			&copy,
			release,
			&[("CUILO_REQUIRE_SIGNATURE", "1"), ("CUILO_OPENSSL", openssl)],
		)
	}

	fn text(output: &Output) -> String {
		format!(
			"{}{}",
			String::from_utf8_lossy(&output.stdout),
			String::from_utf8_lossy(&output.stderr)
		)
	}

	fn installed(dir: &Path) -> PathBuf {
		dir.join("cuilo").join("bin").join("cuilo.exe")
	}

	#[test]
	fn install_ps1_should_install_a_checked_binary_with_a_receipt() -> TestResult {
		let Some(pwsh) = pwsh() else { return Ok(()) };
		for tamper in [false, true] {
			let dir = tempfile::tempdir()?;
			let release = release(
				dir.path(),
				&binary(),
				&Served {
					tamper,
					..Served::default()
				},
			)?;
			let output = run(&pwsh, dir.path(), &script("install.ps1"), &release, &[])?;
			let text = text(&output);
			if tamper {
				assert!(!output.status.success(), "{text}");
				assert!(text.contains("does not match SHA256SUMS"), "{text}");
				assert!(!installed(dir.path()).exists());
			} else {
				assert!(output.status.success(), "{text}");
				assert!(text.contains(&format!("Installed cuilo {VERSION}")), "{text}");
				let receipt = fs::read_to_string(dir.path().join("cuilo/bin").join(brand::INSTALL_RECEIPT))?;
				assert!(receipt.contains(VERSION), "{receipt}");
			}
		}
		Ok(())
	}

	#[test]
	fn install_ps1_should_check_the_signature_names_this_version_and_file() -> TestResult {
		let Some(pwsh) = pwsh() else { return Ok(()) };
		let Some(openssl) = openssl() else {
			eprintln!("skipped: no OpenSSL here checks ML-DSA-87 signatures");
			return Ok(());
		};
		let good = tempfile::tempdir()?;
		let folder = release(
			good.path(),
			&binary(),
			&Served {
				signed_as: Some(format!("cuilo {VERSION} {}", binary())),
				..Served::default()
			},
		)?;
		let output = install_signed(&pwsh, good.path(), &folder, &openssl)?;
		assert!(output.status.success(), "{}", text(&output));
		assert!(
			text(&output).contains("ML-DSA-87 signature and SHA-256 checked"),
			"{}",
			text(&output)
		);

		let old = tempfile::tempdir()?;
		let folder = release(
			old.path(),
			&binary(),
			&Served {
				signed_as: Some("cuilo 0.0.1 cuilo-elsewhere".to_owned()),
				..Served::default()
			},
		)?;
		let output = install_signed(&pwsh, old.path(), &folder, &openssl)?;
		assert!(!output.status.success());
		assert!(text(&output).contains("is signed as `cuilo 0.0.1"), "{}", text(&output));
		assert!(!installed(old.path()).exists());

		let unsigned = tempfile::tempdir()?;
		let folder = release(unsigned.path(), &binary(), &Served::default())?;
		let output = install_signed(&pwsh, unsigned.path(), &folder, &openssl)?;
		assert!(!output.status.success());
		assert!(text(&output).contains("404"), "{}", text(&output));
		assert!(!installed(unsigned.path()).exists());
		Ok(())
	}

	#[test]
	fn install_ps1_should_refuse_a_binary_another_key_signed() -> TestResult {
		let Some(pwsh) = pwsh() else { return Ok(()) };
		let Some(openssl) = openssl() else {
			eprintln!("skipped: no OpenSSL here checks ML-DSA-87 signatures");
			return Ok(());
		};
		let dir = tempfile::tempdir()?;
		let release = release(dir.path(), &binary(), &Served::default())?;
		let other = SigningKey::generate()?;
		let bytes = fs::read(release.join(binary()))?;
		let forged = other.sign(&format!("cuilo {VERSION} {}", binary()), &bytes)?.to_text();
		let swapped_back = forged.replace(&other.public().to_text(), &test_key()?.public().to_text());
		fs::write(release.join(format!("{}.sig", binary())), &forged)?;

		let output = install_signed(&pwsh, dir.path(), &release, &openssl)?;
		fs::write(release.join(format!("{}.sig", binary())), &swapped_back)?;
		let relabeled = install_signed(&pwsh, dir.path(), &release, &openssl)?;

		for output in [output, relabeled] {
			assert!(!output.status.success());
			assert!(
				text(&output).contains("is not signed by the cuilo release key"),
				"{}",
				text(&output)
			);
		}
		assert!(!installed(dir.path()).exists());
		Ok(())
	}
}
