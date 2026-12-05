//! Packs that require other packs, through the public API: resolution, plans, the lockfile, and signatures on the
//! required packs.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use cuilo_core::workspace::{Lockfile, ProjectConfig, SigningConfig};
use cuilo_core::{Engine, EngineError, Pack, PieceRequest, UserConfig, Values};
use cuilo_packs::signing::SigningKey;
use cuilo_packs::{Resolver, Trust};

type TestResult = Result<(), Box<dyn Error>>;

/// The trusted key, made once per test run.
fn key() -> Result<&'static SigningKey, Box<dyn Error>> {
	static KEY: OnceLock<SigningKey> = OnceLock::new();
	if KEY.get().is_none() {
		let _ = KEY.set(SigningKey::generate()?);
	}
	Ok(KEY.get().ok_or("no signing key")?)
}

/// The trusted key's id.
fn trusted_key() -> Result<String, Box<dyn Error>> {
	Ok(key()?.public().id())
}

/// The trusted key's signature of `acme-ui` 1.0.0 as [`signed_ui`] writes it.
fn trusted_sig() -> Result<String, Box<dyn Error>> {
	let files = UI
		.iter()
		.map(|(path, text)| ((*path).to_owned(), text.as_bytes().to_vec()))
		.collect();
	let pack = Pack::from_files(files)?;
	Ok(key()?.sign(&pack.signed_comment(), b"")?.to_text())
}

/// The files of `acme-ui` 1.0.0.
const UI: [(&str, &str); 3] = [
	(
		"pack.toml",
		"schema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\n",
	),
	(
		"pieces/atom/piece.toml",
		"schema_version = 1\nname = \"atom\"\ntarget = \"src\"\n",
	),
	("pieces/atom/files/atom.ts", "x\n"),
];

fn write(dir: &Path, files: &[(&str, &str)]) -> TestResult {
	for (path, text) in files {
		let file = dir.join(path);
		fs::create_dir_all(file.parent().ok_or("no parent folder")?)?;
		fs::write(file, text)?;
	}
	Ok(())
}

/// The pack the test signature signs, in the `@acme` collection; signed when `signature` is set.
fn signed_ui(project: &Path, signature: Option<&str>) -> TestResult {
	let dir = project.join("vendor/packs/ui");
	write(&dir, &UI)?;
	match signature {
		Some(signature) => fs::write(dir.join("pack.sig"), signature)?,
		None => fs::remove_file(dir.join("pack.sig")).or_else(|error| {
			if error.kind() == std::io::ErrorKind::NotFound {
				Ok(())
			} else {
				Err(error)
			}
		})?,
	}
	Ok(())
}

/// A project whose `app` pack requires `@acme/ui`, with `@acme` pointing to its `vendor` folder.
fn project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	write(
		dir.path(),
		&[
			("cuilo.json", r#"{"sources": {"@acme": "./vendor"}}"#),
			(
				"packs/app/pack.toml",
				"schema_version = 1\nname = \"app\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/**\"]\n[requires]\n\"@acme/ui\" = \"^1.0\"\n",
			),
			(
				"packs/app/pieces/card/piece.toml",
				"schema_version = 1\nname = \"card\"\ntarget = \"src\"\n",
			),
			("packs/app/pieces/card/files/card.ts", "export const card = 1;\n"),
		],
	)?;
	Ok(dir)
}

fn user(require: bool) -> Result<UserConfig, Box<dyn Error>> {
	Ok(UserConfig {
		signing: SigningConfig {
			require,
			keys: BTreeMap::from([("acme".to_owned(), trusted_key()?)]),
			revoked: Vec::new(),
			attestations: false,
		},
		..UserConfig::default()
	})
}

/// The project's resolver, checking signatures against the revocation list built into cuilo only, so a test never
/// downloads the official list or reads the user's cache.
fn resolver(root: &Path, user: &UserConfig) -> Result<Resolver, Box<dyn Error>> {
	let config: ProjectConfig = serde_json::from_str(&fs::read_to_string(root.join("cuilo.json"))?)?;
	Ok(
		Resolver::for_project(root, &config, user)?
			.trust(Trust::new(&user.signing)?)
			.cache(None),
	)
}

/// Resolves `app` and what it requires, then plans its `card`.
fn plan_card(
	root: &Path,
	user: &UserConfig,
) -> Result<cuilo_core::plan::Plan<cuilo_core::plan::Validated>, Box<dyn Error>> {
	let engine = Engine::builder().user_config(user.clone()).open(root)?;
	let resolver = resolver(root, user)?;
	let app = resolver.resolve("./packs/app", None)?;
	let required = resolver.requirements(&app, &engine.lockfile()?)?;
	Ok(engine.plan(&PieceRequest {
		pack: &app,
		required: &required,
		piece: "card",
		inputs: &Values::new(),
		variant: None,
		target: None,
		granted: None,
		force: false,
		wire: false,
	})?)
}

#[test]
fn a_signed_required_pack_should_be_recorded_with_its_signer_and_reload_from_the_lockfile() -> TestResult {
	let dir = project()?;
	signed_ui(dir.path(), Some(&trusted_sig()?))?;
	let user = user(false)?;
	let engine = Engine::builder().user_config(user.clone()).open(dir.path())?;

	engine.apply(plan_card(dir.path(), &user)?)?;
	let lock = Lockfile::parse(&fs::read_to_string(dir.path().join("cuilo.lock"))?)?;
	let (pinned, failed) = resolver(dir.path(), &user)?.pinned(&lock);

	let ui = lock
		.packs
		.iter()
		.find(|pack| pack.name.as_str() == "acme-ui")
		.ok_or("no acme-ui record")?;
	assert_eq!(ui.source.as_deref(), Some("@acme/ui"));
	assert_eq!(ui.signer, Some(trusted_key()?));
	let app = lock
		.packs
		.iter()
		.find(|pack| pack.name.as_str() == "app")
		.ok_or("no app record")?;
	assert_eq!(app.requires[0].name.as_str(), "acme-ui");
	assert!(failed.is_empty(), "{failed:?}");
	let names: Vec<&str> = pinned.iter().map(|pack| pack.manifest().name.as_str()).collect();
	assert_eq!(names, ["acme-ui", "app"]);
	Ok(())
}

#[test]
fn a_required_pack_should_be_refused_as_a_direct_one_would_be() -> TestResult {
	let dir = project()?;
	signed_ui(dir.path(), None)?;
	let app = resolver(dir.path(), &user(false)?)?.resolve("./packs/app", None)?;

	let unsigned = resolver(dir.path(), &user(true)?)?
		.requirements(&app, &Lockfile::default())
		.map(|_| ())
		.unwrap_err()
		.to_string();

	assert_eq!(
		unsigned,
		"`app 1.0.0` requires `@acme/ui` ^1.0: pack `acme-ui` is not signed, and your user config requires signed packs"
	);
	Ok(())
}

#[test]
fn a_required_pack_that_lost_its_signature_should_be_refused() -> TestResult {
	let dir = project()?;
	signed_ui(dir.path(), Some(&trusted_sig()?))?;
	let user = user(false)?;
	let engine = Engine::builder().user_config(user.clone()).open(dir.path())?;
	engine.apply(plan_card(dir.path(), &user)?)?;
	signed_ui(dir.path(), None)?;

	let error = plan_card(dir.path(), &user).map(|_| ()).unwrap_err();

	assert!(
		matches!(
			error.downcast_ref::<EngineError>(),
			Some(EngineError::SignerChanged { .. })
		),
		"{error}"
	);
	assert_eq!(
		error.to_string(),
		format!(
			"pack `acme-ui` was signed by the key {}, but this version is not signed by a trusted key",
			trusted_key()?
		)
	);
	Ok(())
}
