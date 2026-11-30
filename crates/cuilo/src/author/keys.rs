//! `pack keygen`: minisign key pairs for signing packs, the secret key encrypted with a password, and opening them
//! again for `pack build --sign`.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, anyhow, bail};
use cuilo_core::UserConfig;
use cuilo_core::model::Name;
use minisign::{KeyPair, PublicKey, SecretKey};
use serde_json::json;

use super::{Talk, absolute};
use crate::cli::KeygenArgs;
use crate::ui::{Output, printable_line};

/// The environment variable a secret key's password is read from when no terminal can ask for it.
pub(super) const PASSWORD_VAR: &str = "CUILO_KEY_PASSWORD";

/// The folder in cuilo's config folder that holds keys by default.
const KEYS_DIR: &str = "keys";

/// The untrusted comment of a secret key file, as `minisign -G` writes it.
const SECRET_COMMENT: &str = "minisign encrypted secret key";

/// Files and folders that mark a project or a repository; keys are never written inside one.
const PROJECT_MARKERS: [&str; 13] = [
	".git",
	"cuilo.json",
	"cuilo.toml",
	"cuilo.lock",
	"pack.toml",
	"package.json",
	"deno.json",
	"Cargo.toml",
	"go.mod",
	"pyproject.toml",
	"Package.swift",
	"pubspec.yaml",
	"settings.gradle.kts",
];

/// Asks for a password without showing it; `None` where no terminal can ask.
pub(super) type Ask<'a> = Option<&'a mut dyn FnMut(&str) -> io::Result<String>>;

/// Runs `pack keygen`.
pub(super) fn command(args: &KeygenArgs, root: &Path, talk: Talk) -> anyhow::Result<()> {
	let name = Name::new(&args.name).context("--name")?;
	let default = default_dir();
	let dir = match &args.dir {
		Some(dir) => absolute(root, dir),
		None => default
			.clone()
			.ok_or_else(|| anyhow!("found no cuilo config folder for the keys; set CUILO_CONFIG_DIR or pass --dir"))?,
	};
	let mut prompt = |question: &str| rpassword::prompt_password(question);
	let ask: Ask<'_> = if talk.interactive { Some(&mut prompt) } else { None };
	let pair = create(&dir, name.as_str(), std::env::var(PASSWORD_VAR).ok(), ask)?;
	let public = pair.public.to_base64();
	let id = cuilo_packs::signer_id(&public).unwrap_or_default();
	let sign_with = if default.as_deref() == Some(dir.as_path()) {
		name.to_string()
	} else {
		pair.secret.display().to_string()
	};
	if talk.json {
		Output::json(&json!({
			"key_id": id,
			"public_key": public,
			"secret_key_file": pair.secret,
			"public_key_file": pair.public_file,
		}));
		return Ok(());
	}
	println!("Created signing key {id}:");
	println!(
		"  secret key  {}  (encrypted with your password; back it up and never share it)",
		printable_line(&pair.secret.display().to_string())
	);
	println!(
		"  public key  {}",
		printable_line(&pair.public_file.display().to_string())
	);
	println!("\nPublic key: {public}");
	println!(
		"\nPublish the public key where users can check it, such as your pack's README. They trust it by adding it\nto their user config:\n  [signing.keys]\n  your-name = \"{public}\""
	);
	println!(
		"\nSign a build with:\n  cuilo pack build --sign {}",
		printable_line(&sign_with)
	);
	Ok(())
}

/// A new key pair's files and public key.
pub(super) struct Created {
	/// The encrypted secret key file.
	pub(super) secret: PathBuf,
	/// The public key file.
	pub(super) public_file: PathBuf,
	/// The public key.
	pub(super) public: PublicKey,
}

/// Creates `<name>.key` and `<name>.pub` in `dir`, outside every project and repository, never replacing a file;
/// the secret key is encrypted with the password from `env`, else asked twice with `ask`.
pub(super) fn create(dir: &Path, name: &str, env: Option<String>, ask: Ask<'_>) -> anyhow::Result<Created> {
	outside_projects(dir)?;
	let secret = dir.join(format!("{name}.key"));
	let public_file = dir.join(format!("{name}.pub"));
	for file in [&secret, &public_file] {
		if fs::symlink_metadata(file).is_ok() {
			bail!(
				"`{}` already exists, and keygen never replaces a key; pass another --name or --dir",
				file.display()
			);
		}
	}
	let password = new_password(env, ask)?;
	let pair = KeyPair::generate_encrypted_keypair(Some(password)).map_err(|error| anyhow!("{error}"))?;
	let secret_box = pair
		.sk
		.to_box(Some(SECRET_COMMENT))
		.map_err(|error| anyhow!("{error}"))?;
	let public_box = pair.pk.to_box().map_err(|error| anyhow!("{error}"))?;
	create_dir(dir)?;
	write_new(&secret, &secret_box.to_bytes(), true)?;
	if let Err(error) = write_new(&public_file, &public_box.to_bytes(), false) {
		let _ = fs::remove_file(&secret);
		return Err(error);
	}
	Ok(Created {
		secret,
		public_file,
		public: pair.pk,
	})
}

/// `keys` in cuilo's config folder.
pub(super) fn default_dir() -> Option<PathBuf> {
	Some(UserConfig::path()?.parent()?.join(KEYS_DIR))
}

/// The secret key `key` names: a file, else a key `pack keygen` made in the default folder.
pub(super) fn secret_key_file(root: &Path, key: &str) -> anyhow::Result<PathBuf> {
	let file = absolute(root, Path::new(key));
	if file.is_file() {
		return Ok(file);
	}
	let named = Name::new(key)
		.ok()
		.and_then(|_| Some(default_dir()?.join(format!("{key}.key"))));
	match named {
		Some(named) if named.is_file() => Ok(named),
		Some(named) => bail!(
			"no secret key `{key}`: `{}` and `{}` do not exist",
			file.display(),
			named.display()
		),
		None => bail!("no secret key `{}`", file.display()),
	}
}

/// The public key with key id `id`, as minisign writes it (`RW…`): `key` itself, a `.pub` file it names or the
/// `.pub` of a key `pack keygen` made by that name; without `key`, the `.pub` in cuilo's keys folder with that id.
pub(super) fn public_key(root: &Path, key: Option<&str>, id: &str) -> anyhow::Result<String> {
	let wrong = |found: &str, from: &str| {
		anyhow!(
			"{from} is the key {}, but the build is signed with the key {id}",
			cuilo_packs::signer_id(found).unwrap_or_default()
		)
	};
	let check = |found: String, from: &str| -> anyhow::Result<String> {
		if cuilo_packs::signer_id(&found).as_deref() == Some(id) {
			Ok(found)
		} else {
			Err(wrong(&found, from))
		}
	};
	if let Some(key) = key {
		if key.starts_with("RW") && PublicKey::from_base64(key).is_ok() {
			return check(key.to_owned(), "--key");
		}
		let file = absolute(root, Path::new(key));
		let named = Name::new(key)
			.ok()
			.and_then(|_| Some(default_dir()?.join(format!("{key}.pub"))));
		let found = [Some(file.clone()), named]
			.into_iter()
			.flatten()
			.find(|candidate| candidate.is_file())
			.ok_or_else(|| anyhow!("no public key `{key}`: `{}` does not exist", file.display()))?;
		let text = read_public(&found).ok_or_else(|| anyhow!("`{}` is not a minisign public key", found.display()))?;
		return check(text, &format!("`{}`", found.display()));
	}
	let dir = default_dir().ok_or_else(|| anyhow!("found no cuilo config folder to look for public keys in"))?;
	fs::read_dir(&dir)
		.into_iter()
		.flatten()
		.flatten()
		.map(|entry| entry.path())
		.filter(|path| path.extension().is_some_and(|extension| extension == "pub"))
		.filter_map(|path| read_public(&path))
		.find(|text| cuilo_packs::signer_id(text).as_deref() == Some(id))
		.ok_or_else(|| {
			anyhow!(
				"found no public key with the id {id} in `{}`, so cuilo cannot check the signature; pass the key with `--key <file, name or RW…>`",
				dir.display()
			)
		})
}

/// The public key in the minisign `.pub` file at `path`, the line after its comment.
fn read_public(path: &Path) -> Option<String> {
	let text = fs::read_to_string(path).ok()?;
	let line = text.lines().map(str::trim).find(|line| line.starts_with("RW"))?;
	PublicKey::from_base64(line).is_ok().then(|| line.to_owned())
}

/// Opens the secret key at `file` with the password from `env`, else asked with `ask`, and gives its public key.
pub(super) fn open(file: &Path, env: Option<String>, ask: Ask<'_>) -> anyhow::Result<(SecretKey, PublicKey)> {
	let text = fs::read_to_string(file).with_context(|| format!("could not read `{}`", file.display()))?;
	let password = match env {
		Some(password) if password.is_empty() => bail!("{PASSWORD_VAR} is empty"),
		Some(password) => password,
		None => {
			let ask = ask.ok_or_else(|| {
				anyhow!(
					"set {PASSWORD_VAR} to the password of `{}`; without a terminal, cuilo reads it only from there",
					file.display()
				)
			})?;
			ask(&format!("Password for {}: ", file.display()))?
		}
	};
	let secret = SecretKey::from_box(text.into(), Some(password)).map_err(|error| {
		if matches!(error.kind(), minisign::ErrorKind::Verify) {
			anyhow!("the password does not open `{}`", file.display())
		} else {
			anyhow!("`{}` is not a minisign secret key: {error}", file.display())
		}
	})?;
	let public = PublicKey::from_secret_key(&secret).map_err(|error| anyhow!("{error}"))?;
	Ok((secret, public))
}

/// The password for a new key: `env` when set, else asked twice with `ask`; never empty.
fn new_password(env: Option<String>, ask: Ask<'_>) -> anyhow::Result<String> {
	if let Some(password) = env {
		if password.is_empty() {
			bail!("{PASSWORD_VAR} is empty; the secret key needs a password");
		}
		return Ok(password);
	}
	let ask = ask.ok_or_else(|| {
		anyhow!("set {PASSWORD_VAR} to the new key's password; without a terminal, cuilo reads it only from there")
	})?;
	let password = ask("Password for the new key: ")?;
	if password.is_empty() {
		bail!("the password is empty; the secret key needs one");
	}
	if ask("The same password again: ")? != password {
		bail!("the passwords differ; nothing was written");
	}
	Ok(password)
}

/// Refuses `dir` when it is inside a project or a repository, where a key could end up committed.
fn outside_projects(dir: &Path) -> anyhow::Result<()> {
	let existing = dir
		.ancestors()
		.find(|ancestor| ancestor.exists())
		.ok_or_else(|| anyhow!("`{}` is not a folder cuilo can reach", dir.display()))?;
	let real = existing.canonicalize().unwrap_or_else(|_| existing.to_path_buf());
	let inside = real
		.ancestors()
		.find(|ancestor| PROJECT_MARKERS.iter().any(|marker| ancestor.join(marker).exists()));
	match inside {
		Some(project) => bail!(
			"`{}` is inside `{}`, a project or repository; keys stay outside them so they are never committed. Pass --dir with a folder elsewhere",
			dir.display(),
			project.display()
		),
		None => Ok(()),
	}
}

/// Creates `dir` and the folders above it that are missing, open only to this user on Unix.
fn create_dir(dir: &Path) -> anyhow::Result<()> {
	let mut builder = fs::DirBuilder::new();
	builder.recursive(true);
	#[cfg(unix)]
	std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
	builder
		.create(dir)
		.with_context(|| format!("could not create `{}`", dir.display()))
}

/// Writes `bytes` to the new file `file`, failing if it exists; `private` makes it readable only by this user on Unix.
fn write_new(file: &Path, bytes: &[u8], private: bool) -> anyhow::Result<()> {
	let mut options = fs::OpenOptions::new();
	options.write(true).create_new(true);
	#[cfg(unix)]
	std::os::unix::fs::OpenOptionsExt::mode(&mut options, if private { 0o600 } else { 0o644 });
	#[cfg(not(unix))]
	let _ = private;
	options
		.open(file)
		.and_then(|mut handle| handle.write_all(bytes))
		.with_context(|| format!("could not write `{}`", file.display()))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Answers each question with the next of `answers`, recording the questions.
	fn answering<'a>(answers: &'a [&'a str], asked: &'a mut Vec<String>) -> impl FnMut(&str) -> io::Result<String> + 'a {
		let mut answers = answers.iter();
		move |question| {
			asked.push(question.to_owned());
			Ok(answers.next().map(ToString::to_string).unwrap_or_default())
		}
	}

	fn password(env: Option<&str>, answers: Option<&[&str]>) -> (anyhow::Result<String>, Vec<String>) {
		let mut asked = Vec::new();
		let result = match answers {
			Some(answers) => {
				let mut ask = answering(answers, &mut asked);
				new_password(env.map(str::to_owned), Some(&mut ask))
			}
			None => new_password(env.map(str::to_owned), None),
		};
		(result, asked)
	}

	#[test]
	fn new_password_should_ask_twice_and_refuse_a_mismatch_or_an_empty_one() {
		let (typed, asked) = password(None, Some(&["s3cret", "s3cret"]));
		let (differ, _) = password(None, Some(&["s3cret", "other"]));
		let (empty, _) = password(None, Some(&["", ""]));

		assert_eq!(typed.unwrap(), "s3cret");
		assert_eq!(asked, ["Password for the new key: ", "The same password again: "]);
		assert_eq!(
			differ.unwrap_err().to_string(),
			"the passwords differ; nothing was written"
		);
		assert_eq!(
			empty.unwrap_err().to_string(),
			"the password is empty; the secret key needs one"
		);
	}

	#[test]
	fn new_password_should_take_the_variable_without_asking_and_need_it_without_a_terminal() {
		let (from_env, asked) = password(Some("from-env"), Some(&["typed", "typed"]));
		let (none, _) = password(None, None);
		let (empty, _) = password(Some(""), None);

		assert_eq!(from_env.unwrap(), "from-env");
		assert!(asked.is_empty(), "{asked:?}");
		assert_eq!(
			none.unwrap_err().to_string(),
			"set CUILO_KEY_PASSWORD to the new key's password; without a terminal, cuilo reads it only from there"
		);
		assert_eq!(
			empty.unwrap_err().to_string(),
			"CUILO_KEY_PASSWORD is empty; the secret key needs a password"
		);
	}

	#[test]
	fn create_should_write_an_encrypted_private_key_that_opens_with_its_password_only() {
		let home = tempfile::tempdir().unwrap();
		let dir = home.path().join("config/keys");

		let created = create(&dir, "pack", Some("s3cret".to_owned()), None).unwrap();
		let (_, public) = open(&created.secret, Some("s3cret".to_owned()), None).unwrap();
		let wrong = open(&created.secret, Some("other".to_owned()), None).err().unwrap();
		let secret = fs::read_to_string(&created.secret).unwrap();
		let public_file = fs::read_to_string(&created.public_file).unwrap();

		assert_eq!(public, created.public);
		assert!(
			secret.starts_with("untrusted comment: minisign encrypted secret key\n"),
			"{secret}"
		);
		assert!(!secret.contains("s3cret"));
		assert!(
			public_file.ends_with(&format!("\n{}\n", public.to_base64())),
			"{public_file}"
		);
		assert_eq!(
			wrong.to_string(),
			format!("the password does not open `{}`", created.secret.display())
		);
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt as _;
			let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
			assert_eq!(mode(&created.secret), 0o600);
			assert_eq!(mode(&dir), 0o700);
			assert_eq!(mode(&created.public_file), 0o644);
		}
	}

	#[test]
	fn create_should_never_replace_a_key() {
		let home = tempfile::tempdir().unwrap();
		let dir = home.path().join("keys");
		fs::create_dir(&dir).unwrap();
		fs::write(dir.join("pack.pub"), "mine").unwrap();

		let error = create(&dir, "pack", Some("s3cret".to_owned()), None).err().unwrap();

		assert!(error.to_string().contains("pack.pub` already exists"), "{error}");
		assert!(!dir.join("pack.key").exists());
		assert_eq!(fs::read_to_string(dir.join("pack.pub")).unwrap(), "mine");
	}

	#[test]
	fn create_should_refuse_a_folder_inside_a_project_or_repository() {
		for marker in [".git", "pack.toml", "package.json"] {
			let project = tempfile::tempdir().unwrap();
			fs::create_dir_all(project.path().join(marker)).unwrap();

			let error = create(
				&project.path().join("secrets/keys"),
				"pack",
				Some("s3cret".to_owned()),
				None,
			)
			.err()
			.unwrap();

			assert!(
				error.to_string().contains("a project or repository"),
				"{marker}: {error}"
			);
			assert!(!project.path().join("secrets").exists(), "{marker}");
		}
	}
}
