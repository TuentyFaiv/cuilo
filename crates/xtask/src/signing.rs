//! Release signatures, made and checked with cuilo's own ML-DSA-87 format, so the workflows sign exactly what cuilo
//! verifies.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use cuilo_packs::signing::{PublicKey, Signature, SigningKey};

/// The environment variable with the secret key's password.
const PASSWORD_VAR: &str = "CUILO_KEY_PASSWORD";

/// Where the release public key lives: cuilo's two copies, then the install scripts, which name it on one line.
const KEY_FILES: [&str; 2] = ["crates/cuilo/release-key.pub", "crates/cuilo-packs/release-key.pub"];
const SCRIPTS: [(&str, &str, &str); 2] = [
	("install/install.sh", "release_key=\"", "\""),
	("install/install.ps1", "$ReleaseKey = '", "'"),
];

fn read(path: &Path) -> Result<String, String> {
	fs::read_to_string(path).map_err(|error| format!("could not read {}: {error}", path.display()))
}

/// `file` with `.sig` added to its name.
fn signature_path(file: &Path) -> PathBuf {
	let mut path = file.as_os_str().to_owned();
	path.push(".sig");
	PathBuf::from(path)
}

/// Signs `file` with the secret key in `key`, opened with the password in `CUILO_KEY_PASSWORD`, and `comment`;
/// writes `<file>.sig`.
pub(crate) fn sign(key: &Path, file: &Path, comment: &str) -> Result<(), String> {
	let password = env::var(PASSWORD_VAR)
		.ok()
		.filter(|password| !password.is_empty())
		.ok_or_else(|| format!("set {PASSWORD_VAR} to the password of {}", key.display()))?;
	let key = SigningKey::decrypt(&read(key)?, &password).map_err(|error| format!("{}: {error}", key.display()))?;
	let content = fs::read(file).map_err(|error| format!("could not read {}: {error}", file.display()))?;
	let signature = key.sign(comment, &content).map_err(|error| error.to_string())?;
	let path = signature_path(file);
	fs::write(&path, signature.to_text()).map_err(|error| format!("could not write {}: {error}", path.display()))
}

/// Checks `<file>.sig`: the public key in `key` made it over `file`, and its comment is `comment` when given.
/// Returns the comment.
pub(crate) fn verify(key: &Path, file: &Path, comment: Option<&str>) -> Result<String, String> {
	let public = PublicKey::parse(&read(key)?).ok_or_else(|| format!("{} is not a public key", key.display()))?;
	let path = signature_path(file);
	let signature =
		Signature::parse(&read(&path)?).ok_or_else(|| format!("{} is not a cuilo signature", path.display()))?;
	if signature.key() != &public {
		return Err(format!(
			"{} is signed by the key {}, not {}",
			file.display(),
			signature.key_id(),
			public.id()
		));
	}
	let content = fs::read(file).map_err(|error| format!("could not read {}: {error}", file.display()))?;
	if !signature.verifies(&content) {
		return Err(format!("the signature does not match {}", file.display()));
	}
	if let Some(expected) = comment
		&& signature.comment() != expected
	{
		return Err(format!(
			"{} is signed as `{}`, not `{expected}`",
			file.display(),
			signature.comment()
		));
	}
	Ok(signature.comment().to_owned())
}

/// Makes the public key in `public` the release key: both copies in the crates, and the line in each install script.
pub(crate) fn release_key(root: &Path, public: &Path) -> Result<PublicKey, String> {
	let key = PublicKey::parse(&read(public)?).ok_or_else(|| format!("{} is not a public key", public.display()))?;
	let text = key.to_text();
	for file in KEY_FILES {
		let path = root.join(file);
		fs::write(&path, format!("{text}\n")).map_err(|error| format!("could not write {}: {error}", path.display()))?;
	}
	for (file, prefix, suffix) in SCRIPTS {
		let path = root.join(file);
		let script = read(&path)?;
		let mut found = false;
		let lines: Vec<String> = script
			.split_inclusive('\n')
			.map(|line| {
				if line.starts_with(prefix) {
					found = true;
					format!("{prefix}{text}{suffix}\n")
				} else {
					line.to_owned()
				}
			})
			.collect();
		if !found {
			return Err(format!("{file} has no line that starts with `{prefix}`"));
		}
		fs::write(&path, lines.concat()).map_err(|error| format!("could not write {}: {error}", path.display()))?;
	}
	Ok(key)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_file_signed_here_should_verify_with_its_comment_only() {
		let dir = tempfile::tempdir().unwrap();
		let key = SigningKey::generate().unwrap();
		let secret = dir.path().join("release.key");
		let public = dir.path().join("release.pub");
		let file = dir.path().join("SHA256SUMS");
		fs::write(&secret, key.encrypt("pw").unwrap()).unwrap();
		fs::write(&public, key.public().to_text()).unwrap();
		fs::write(&file, "abc  cuilo-x86_64-unknown-linux-musl\n").unwrap();
		let signed = key.sign("cuilo 2.0.0", &fs::read(&file).unwrap()).unwrap();
		fs::write(signature_path(&file), signed.to_text()).unwrap();

		assert_eq!(verify(&public, &file, Some("cuilo 2.0.0")).unwrap(), "cuilo 2.0.0");
		assert!(verify(&public, &file, Some("cuilo 1.0.0")).is_err());
		fs::write(&file, "tampered\n").unwrap();
		assert!(verify(&public, &file, None).is_err());
	}
}
