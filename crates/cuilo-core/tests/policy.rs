//! Team policies: each rule blocking plans with its exact message, org policies and how a project's policy narrows
//! them but may not loosen them, the pinned download of an org policy from a local server, and the policy file and
//! project config no pack may write.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use std::thread::JoinHandle;

use cuilo_core::engine::UpdateRequest;
use cuilo_core::model::Digest;
use cuilo_core::plan::{OnConflict, ProblemKind};
use cuilo_core::policy::{Namespaces, Policy, PolicyError, PolicyFetch, ReviewedPacks};
use cuilo_core::{Engine, EngineError, Pack, PieceRequest, UserConfig, Values};

type TestResult = Result<(), Box<dyn Error>>;

const KEY: &str = "4f16435ded533568bcd1c9a8e0f7d2b6a3c5e4f1029384756afbecd1203948a7";
const OTHER_KEY: &str = "9d3c2b1a0f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a392817061f2e";
const ORG_URL: &str = "https://policies.acme.dev/cuilo.policy.toml";

fn scratch() -> Result<tempfile::TempDir, Box<dyn Error>> {
	Ok(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?)
}

/// The pack `acme-ui` 1.0.0 from `source`, with `manifest` added to its `pack.toml`, whose `card` piece writes
/// `src/ui/card.ts` and has `piece` added to its `piece.toml`.
fn pack(source: &str, manifest: &str, piece: &str) -> Result<Pack, Box<dyn Error>> {
	versioned("1.0.0", source, manifest, piece)
}

fn versioned(version: &str, source: &str, manifest: &str, piece: &str) -> Result<Pack, Box<dyn Error>> {
	let files = BTreeMap::from([
		(
			"pack.toml".to_owned(),
			format!(
				"schema_version = 1\nname = \"acme-ui\"\nversion = \"{version}\"\n{manifest}\n[permissions]\nwrite = [\"**\"]\ndependencies = true\n"
			)
			.into_bytes(),
		),
		(
			"pieces/card/piece.toml".to_owned(),
			format!("schema_version = 1\nname = \"card\"\ntarget = \"src/ui\"\n{piece}").into_bytes(),
		),
		(
			"pieces/card/files/card.ts".to_owned(),
			format!("export const card = \"{version}\";\n").into_bytes(),
		),
	]);
	Ok(Pack::from_files(files)?.with_source(source))
}

/// A pack with a piece `card` that writes `file` instead.
fn writing(file: &str) -> Result<Pack, Box<dyn Error>> {
	let files = BTreeMap::from([
		(
			"pack.toml".to_owned(),
			b"schema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\n[permissions]\nwrite = [\"**\"]\n".to_vec(),
		),
		(
			"pieces/card/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"card\"\ntarget = \"\"\n".to_vec(),
		),
		(format!("pieces/card/files/{file}"), b"schema_version = 1\n".to_vec()),
	]);
	Ok(Pack::from_files(files)?.with_source("gh:acme/packs@v1.0.0"))
}

/// A project with `src/main.ts` and `policy` as its `cuilo.policy.toml`, when given.
fn project(policy: Option<&str>) -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = scratch()?;
	fs::create_dir_all(dir.path().join("src"))?;
	fs::write(dir.path().join("src/main.ts"), "const app = 1;\n// routes\n")?;
	if let Some(policy) = policy {
		fs::write(dir.path().join("cuilo.policy.toml"), policy)?;
	}
	Ok(dir)
}

fn open(root: &Path, cache: &Path) -> Result<Engine, EngineError> {
	Engine::builder()
		.user_config(UserConfig::default())
		.policy_cache(cache)
		.open(root)
}

fn open_fetching(root: &Path, cache: &Path, fetch: impl PolicyFetch + 'static) -> Result<Engine, EngineError> {
	Engine::builder()
		.user_config(UserConfig::default())
		.policy_cache(cache)
		.policy_fetch(fetch)
		.open(root)
}

fn add<'a>(pack: &'a Pack, required: &'a [Pack], inputs: &'a Values) -> PieceRequest<'a> {
	PieceRequest {
		pack,
		required,
		piece: "card",
		inputs,
		variant: None,
		target: None,
		granted: None,
		force: false,
		wire: false,
	}
}

/// The messages of the violations of planning `pack`'s `card` in a project with `policy`.
fn blocked(policy: &str, pack: &Pack) -> Result<Vec<String>, Box<dyn Error>> {
	let dir = project(Some(policy))?;
	let engine = open(dir.path(), &dir.path().join(".cache"))?;
	let inputs = Values::new();
	let plan = engine.plan(&add(pack, &[], &inputs))?;
	Ok(
		plan
			.violations()
			.iter()
			.map(|violation| violation.message.clone())
			.collect(),
	)
}

const MIT: &str = "license = \"MIT\"";

/// No violations.
const NONE: [&str; 0] = [];

#[test]
fn a_project_without_a_policy_should_plan_as_before() -> TestResult {
	let dir = project(None)?;
	let engine = open(dir.path(), &dir.path().join(".cache"))?;
	let inputs = Values::new();
	let pack = pack("gh:anyone/packs@v1.0.0", "", "")?;

	let plan = engine.plan(&add(&pack, &[], &inputs))?;

	assert_eq!(plan.violations(), []);
	assert!(engine.policy()?.is_empty());
	assert!(serde_json::to_value(plan.report())?.get("violations").is_none());
	Ok(())
}

#[test]
fn sources_should_block_packs_from_other_sources() -> TestResult {
	let policy = "schema_version = 1\n[packs]\nsources = [\"official:\", \"gh:acme/*\"]\n";

	assert_eq!(blocked(policy, &pack("gh:acme/packs@v1.0.0", MIT, "")?)?, NONE);
	assert_eq!(
		blocked(policy, &pack("gh:acme-evil/packs@v1.0.0", MIT, "")?)?,
		[
			"pack `acme-ui` comes from `gh:acme-evil/packs@v1.0.0`, which `packs.sources` in `cuilo.policy.toml` does not allow"
		]
	);
	assert_eq!(
		blocked(policy, &pack("path:./packs/mine", MIT, "")?)?,
		["pack `acme-ui` comes from `path:packs/mine`, which `packs.sources` in `cuilo.policy.toml` does not allow"]
	);
	Ok(())
}

#[test]
fn signers_should_block_packs_without_a_listed_signature() -> TestResult {
	let policy = format!("schema_version = 1\n[packs]\nsigners = [\"{KEY}\"]\n");
	let unsigned = pack("gh:acme/packs@v1.0.0", MIT, "")?;

	assert_eq!(blocked(&policy, &unsigned.clone().with_signer(KEY))?, NONE);
	assert_eq!(
		blocked(&policy, &unsigned)?,
		["pack `acme-ui` has no valid signature by a key that `packs.signers` in `cuilo.policy.toml` lists"]
	);
	assert_eq!(
		blocked(&policy, &unsigned.with_signer(OTHER_KEY))?,
		[format!(
			"pack `acme-ui` is signed by the key `{OTHER_KEY}`, which `packs.signers` in `cuilo.policy.toml` does not list"
		)]
	);
	Ok(())
}

/// Says which packs the directory lists as Reviewed: `acme-ui` signed by [`KEY`], or that it cannot be read.
#[derive(Debug)]
struct Directory(Result<BTreeMap<String, String>, String>);

impl ReviewedPacks for Directory {
	fn reviewed(&self) -> Result<BTreeMap<String, String>, String> {
		self.0.clone()
	}
}

/// The messages of the violations of planning `pack`'s `card` under `reviewed_only`, with `directory` answering.
fn unreviewed(directory: Option<Directory>, pack: &Pack) -> Result<Vec<String>, Box<dyn Error>> {
	let dir = project(Some("schema_version = 1\n[packs]\nreviewed_only = true\n"))?;
	let builder = Engine::builder()
		.user_config(UserConfig::default())
		.policy_cache(dir.path().join(".cache"));
	let engine = match directory {
		Some(directory) => builder.reviewed_packs(directory),
		None => builder,
	}
	.open(dir.path())?;
	let inputs = Values::new();
	let plan = engine.plan(&add(pack, &[], &inputs))?;
	Ok(
		plan
			.violations()
			.iter()
			.map(|violation| violation.message.clone())
			.collect(),
	)
}

#[test]
fn reviewed_only_should_pass_only_packs_the_directory_reviewed_with_the_key_they_are_signed_by() -> TestResult {
	let reviewed = || Directory(Ok(BTreeMap::from([("acme-ui".to_owned(), KEY.to_owned())])));
	let unsigned = pack("https://acme.dev/acme-ui-1.0.0.tar.gz", MIT, "")?;
	let other = versioned("1.0.0", "gh:beta/packs@v1.0.0", MIT, "")?;
	let not_listed = "pack `acme-ui` is not a Reviewed pack of the pack directory, and `packs.reviewed_only` in `cuilo.policy.toml` allows only those";

	assert_eq!(unreviewed(Some(reviewed()), &unsigned.clone().with_signer(KEY))?, NONE);
	assert_eq!(
		unreviewed(Some(reviewed()), &unsigned.clone().with_signer(OTHER_KEY))?,
		[
			"pack `acme-ui` is not signed by the key its Reviewed listing in the pack directory pins, and `packs.reviewed_only` in `cuilo.policy.toml` allows only Reviewed packs"
		]
	);
	assert_eq!(
		unreviewed(Some(reviewed()), &unsigned)?,
		[
			"pack `acme-ui` is not signed by the key its Reviewed listing in the pack directory pins, and `packs.reviewed_only` in `cuilo.policy.toml` allows only Reviewed packs"
		]
	);
	assert_eq!(
		unreviewed(Some(Directory(Ok(BTreeMap::new()))), &other.with_signer(KEY))?,
		[not_listed]
	);
	assert_eq!(
		unreviewed(
			Some(Directory(Err("offline".to_owned()))),
			&unsigned.clone().with_signer(KEY)
		)?,
		[
			"cuilo could not read the pack directory (offline), so it cannot tell whether pack `acme-ui` is Reviewed, as `packs.reviewed_only` in `cuilo.policy.toml` requires"
		]
	);
	assert_eq!(
		unreviewed(None, &unsigned.with_signer(KEY))?,
		[
			"cuilo could not read the pack directory (this session has no way to read it), so it cannot tell whether pack `acme-ui` is Reviewed, as `packs.reviewed_only` in `cuilo.policy.toml` requires"
		]
	);
	Ok(())
}

#[test]
fn reviewed_only_should_let_official_packs_through_and_be_read_from_the_org_policy() -> TestResult {
	let org = "schema_version = 1\n[packs]\nreviewed_only = true\n";
	let project = extending(ORG_URL, org, "");
	let policy = Policy::from_texts(&project, Some((ORG_URL, org)))?.with_reviewed(Ok(BTreeMap::new()));
	let (packs, registry) = (BTreeMap::new(), BTreeMap::new());
	let namespaces = Namespaces {
		packs: &packs,
		registry: &registry,
	};
	let official = pack("official:acme-ui", MIT, "")?;
	let community = pack("gh:acme/packs@v1.0.0", MIT, "")?.with_signer(KEY);

	let violations = policy.check_pack(&community, &namespaces);

	assert!(policy.reviewed_only());
	assert_eq!(policy.check_pack(&official, &namespaces), []);
	assert_eq!(violations.len(), 1);
	assert_eq!(violations[0].rule, "packs.reviewed_only");
	assert_eq!(violations[0].policy, ORG_URL);
	assert!(violations[0].message.ends_with(&format!(
		"`packs.reviewed_only` in the org policy `{ORG_URL}` allows only those"
	)));
	Ok(())
}

#[test]
fn attestations_should_pass_only_packs_with_a_verified_attestation_and_official_ones() -> TestResult {
	let policy = "schema_version = 1\n[packs]\nattestations = true\n";
	let release = "https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz";

	assert_eq!(
		blocked(policy, &pack(release, MIT, "")?.with_attestation("acme/packs"))?,
		NONE
	);
	assert_eq!(blocked(policy, &pack("official:acme-ui", MIT, "")?)?, NONE);
	assert_eq!(
		blocked(policy, &pack(release, MIT, "")?.with_signer(KEY))?,
		[
			"pack `acme-ui` has no GitHub attestation that cuilo verified, and `packs.attestations` in `cuilo.policy.toml` requires one for every pack but official ones; load it from a release tarball of its GitHub repository, attested by that repository's workflow"
		]
	);
	Ok(())
}

#[test]
fn attestations_should_be_read_from_the_org_policy() -> TestResult {
	let org = "schema_version = 1\n[packs]\nattestations = true\n";
	let policy = Policy::from_texts(&extending(ORG_URL, org, ""), Some((ORG_URL, org)))?;
	let (packs, registry) = (BTreeMap::new(), BTreeMap::new());
	let namespaces = Namespaces {
		packs: &packs,
		registry: &registry,
	};

	let violations = policy.check_pack(&pack("gh:acme/packs@v1.0.0", MIT, "")?, &namespaces);

	assert_eq!(
		policy.attestations().as_deref(),
		Some(format!("`packs.attestations` in the org policy `{ORG_URL}`").as_str())
	);
	assert_eq!(violations.len(), 1);
	assert_eq!(violations[0].rule, "packs.attestations");
	assert_eq!(violations[0].policy, ORG_URL);
	assert!(
		Policy::from_texts("schema_version = 1\n", None)?
			.attestations()
			.is_none()
	);
	Ok(())
}

#[test]
fn licenses_should_block_missing_invalid_and_unlisted_licenses() -> TestResult {
	let policy = "schema_version = 1\n[packs]\nlicenses = [\"MIT\", \"Apache-2.0\"]\n";
	let licensed = |license: &str| pack("gh:acme/packs@v1.0.0", &format!("license = \"{license}\""), "");

	assert_eq!(blocked(policy, &licensed("MIT OR GPL-3.0-only")?)?, NONE);
	assert_eq!(blocked(policy, &licensed("Apache-2.0")?)?, NONE);
	assert_eq!(
		blocked(policy, &pack("gh:acme/packs@v1.0.0", "", "")?)?,
		[
			"pack `acme-ui` names no `license` in its `pack.toml`, and `packs.licenses` in `cuilo.policy.toml` allows only the licenses it lists"
		]
	);
	assert_eq!(
		blocked(policy, &licensed("GPL-3.0-only")?)?,
		["pack `acme-ui` is licensed `GPL-3.0-only`, which `packs.licenses` in `cuilo.policy.toml` does not allow"]
	);
	assert_eq!(
		blocked(policy, &licensed("MIT AND GPL-3.0-only")?)?,
		[
			"pack `acme-ui` is licensed `MIT AND GPL-3.0-only`, and `packs.licenses` in `cuilo.policy.toml` does not allow `GPL-3.0-only`"
		]
	);
	assert_eq!(
		blocked(policy, &licensed("MIT/Apache-2.0")?)?,
		[
			"pack `acme-ui` has the license `MIT/Apache-2.0`, which is not an SPDX expression (invalid character(s)), so `packs.licenses` in `cuilo.policy.toml` cannot allow it"
		]
	);
	Ok(())
}

#[test]
fn write_should_cap_every_path_a_pack_writes() -> TestResult {
	let policy = "schema_version = 1\n[permissions]\nwrite = [\"lib/**\"]\n";

	assert_eq!(
		blocked(policy, &pack("gh:acme/packs@v1.0.0", MIT, "")?)?,
		["pack `acme-ui` writes `src/ui/card.ts`, which `permissions.write` in `cuilo.policy.toml` does not allow"]
	);
	assert_eq!(
		blocked(
			"schema_version = 1\n[permissions]\nwrite = [\"src/**\"]\n",
			&pack("gh:acme/packs@v1.0.0", MIT, "")?
		)?,
		NONE
	);
	Ok(())
}

const PATCH: &str =
	"[[patches]]\nkind = \"anchor\"\nfile = \"src/main.ts\"\nanchor = \"// routes\"\ninsert = \"app.use(card);\"\n";

#[test]
fn patches_should_block_edits_to_existing_files() -> TestResult {
	let policy = "schema_version = 1\n[permissions]\npatches = false\n";

	assert_eq!(
		blocked(policy, &pack("gh:acme/packs@v1.0.0", MIT, PATCH)?)?,
		[
			"pack `acme-ui` patches `src/main.ts`, a file the project already has, and `permissions.patches` in `cuilo.policy.toml` forbids patches"
		]
	);
	assert_eq!(blocked(policy, &pack("gh:acme/packs@v1.0.0", MIT, "")?)?, NONE);
	Ok(())
}

/// A piece line that imports the npm package `name` at `version`.
fn npm(name: &str, version: &str) -> String {
	format!("[[dependencies]]\necosystem = \"npm\"\nname = \"{name}\"\nversion = \"{version}\"\n")
}

#[test]
fn dependencies_should_block_new_packages() -> TestResult {
	let policy = "schema_version = 1\n[permissions]\ndependencies = false\n";

	assert_eq!(
		blocked(policy, &pack("gh:acme/packs@v1.0.0", MIT, &npm("zod", "^4.1"))?)?,
		[
			"pack `acme-ui` adds the npm package `zod`, and `permissions.dependencies` in `cuilo.policy.toml` forbids adding packages"
		]
	);
	Ok(())
}

#[test]
fn banned_should_block_a_package_by_name_or_within_its_versions() -> TestResult {
	let policy = "schema_version = 1\n[[banned]]\necosystem = \"npm\"\nname = \"Left-Pad\"\nreason = \"unpublished once\"\n[[banned]]\necosystem = \"npm\"\nname = \"lodash\"\nversion = \"<4.17.21\"\n";
	let adding = |name: &str, version: &str| pack("gh:acme/packs@v1.0.0", MIT, &npm(name, version));

	assert_eq!(
		blocked(policy, &adding("left-pad", "^1.3")?)?,
		["pack `acme-ui` adds the npm package `left-pad`, which `banned` in `cuilo.policy.toml` bans: unpublished once"]
	);
	assert_eq!(
		blocked(policy, &adding("lodash", "^4.17.0")?)?,
		[
			"pack `acme-ui` adds the npm package `lodash` `^4.17.0`, which allows versions that `banned` in `cuilo.policy.toml` bans (<4.17.21)"
		]
	);
	assert_eq!(
		blocked(policy, &adding("lodash", "latest")?)?,
		[
			"pack `acme-ui` adds the npm package `lodash` `latest`, and cuilo cannot read that requirement to rule out the versions `banned` in `cuilo.policy.toml` bans (<4.17.21)"
		]
	);
	assert_eq!(blocked(policy, &adding("lodash", "^4.17.21")?)?, NONE);
	assert_eq!(blocked(policy, &adding("zod", "^4.1")?)?, NONE);
	Ok(())
}

#[test]
fn a_banned_go_module_should_cover_the_packages_inside_it() -> TestResult {
	let policy = "schema_version = 1\n[[banned]]\necosystem = \"go\"\nname = \"github.com/evil/x\"\n";
	let adding = |name: &str| {
		pack(
			"gh:acme/packs@v1.0.0",
			MIT,
			&format!("[[dependencies]]\necosystem = \"go\"\nname = \"{name}\"\nversion = \"v1.0.0\"\n"),
		)
	};

	assert_eq!(
		blocked(policy, &adding("github.com/evil/x/sub")?)?,
		["pack `acme-ui` adds the go package `github.com/evil/x/sub`, which `banned` in `cuilo.policy.toml` bans"]
	);
	assert_eq!(blocked(policy, &adding("github.com/evil/xy")?)?, NONE);
	Ok(())
}

#[test]
fn a_python_package_split_across_its_version_should_not_load() {
	let pack = |name: &str, version: &str| {
		pack(
			"gh:acme/packs@v1.0.0",
			MIT,
			&format!("[[dependencies]]\necosystem = \"pypi\"\nname = \"{name}\"\nversion = \"{version}\"\n"),
		)
	};

	for (name, version) in [("ev", "il>=1"), ("request", "s==2.0")] {
		let error = pack(name, version).map(|_| ()).unwrap_err().to_string();

		assert!(
			error.contains(&format!("dependency `{name}` has an invalid version `{version}`")),
			"{error}"
		);
	}
}

#[test]
fn a_package_the_project_already_has_should_not_count_as_added() -> TestResult {
	let dir = project(Some("schema_version = 1\n[permissions]\ndependencies = false\n"))?;
	fs::write(
		dir.path().join("package.json"),
		r#"{"dependencies": {"zod": "^4.1.0"}}"#,
	)?;
	let engine = open(dir.path(), &dir.path().join(".cache"))?;
	let inputs = Values::new();
	let pack = pack("gh:acme/packs@v1.0.0", MIT, &npm("zod", "^4.1"))?;

	assert_eq!(engine.plan(&add(&pack, &[], &inputs))?.violations(), []);
	Ok(())
}

#[test]
fn required_packs_should_be_checked_like_the_pack_that_requires_them() -> TestResult {
	let policy = "schema_version = 1\n[packs]\nlicenses = [\"MIT\"]\nsources = [\"path:./packs/*\", \"@acme\"]\n";
	let dir = project(Some(policy))?;
	let engine = open(dir.path(), &dir.path().join(".cache"))?;
	let app = Pack::from_files(BTreeMap::from([
		(
			"pack.toml".to_owned(),
			b"schema_version = 1\nname = \"app\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\n[permissions]\nwrite = [\"src/**\"]\n[requires]\n\"@acme/base\" = \"^1.0\"\n".to_vec(),
		),
		(
			"pieces/card/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"card\"\ntarget = \"src/app\"\nrequires = [\"@acme/base/button\"]\n".to_vec(),
		),
		("pieces/card/files/card.ts".to_owned(), b"export const card = 1;\n".to_vec()),
	]))?
	.with_source("path:./packs/app");
	let base = Pack::from_files(BTreeMap::from([
		(
			"pack.toml".to_owned(),
			b"schema_version = 1\nname = \"acme-base\"\nversion = \"1.0.0\"\nlicense = \"GPL-3.0-only\"\n[permissions]\nwrite = [\"src/**\"]\ndependencies = true\n".to_vec(),
		),
		(
			"pieces/button/piece.toml".to_owned(),
			format!("schema_version = 1\nname = \"button\"\ntarget = \"src/base\"\n{}", npm("left-pad", "^1.3")).into_bytes(),
		),
		("pieces/button/files/button.ts".to_owned(), b"export const button = 1;\n".to_vec()),
	]))?
	.with_source("@acme/base@v1.0.0");
	fs::write(
		dir.path().join("cuilo.policy.toml"),
		format!("{policy}[[banned]]\necosystem = \"npm\"\nname = \"left-pad\"\n[permissions]\nwrite = [\"src/app/**\"]\n"),
	)?;
	let inputs = Values::new();

	let plan = engine.plan(&add(&app, std::slice::from_ref(&base), &inputs))?;
	let messages: Vec<&str> = plan
		.violations()
		.iter()
		.map(|violation| violation.message.as_str())
		.collect();

	assert_eq!(
		messages,
		[
			"pack `acme-base` is licensed `GPL-3.0-only`, which `packs.licenses` in `cuilo.policy.toml` does not allow",
			"pack `acme-base` writes `src/base/button.ts`, which `permissions.write` in `cuilo.policy.toml` does not allow",
			"pack `acme-base` adds the npm package `left-pad`, which `banned` in `cuilo.policy.toml` bans",
		]
	);
	assert_eq!(
		plan.violations()[0].pack.as_ref().map(ToString::to_string).as_deref(),
		Some("acme-base")
	);
	Ok(())
}

#[test]
fn applying_or_verifying_a_blocked_plan_should_be_refused_and_write_nothing() -> TestResult {
	let dir = project(Some("schema_version = 1\n[packs]\nsources = [\"official:\"]\n"))?;
	let engine = open(dir.path(), &dir.path().join(".cache"))?;
	let inputs = Values::new();
	let pack = pack("gh:acme/packs@v1.0.0", MIT, "")?;

	let report = serde_json::to_value(engine.plan(&add(&pack, &[], &inputs))?.report())?;
	let verified = engine.verify(&engine.plan(&add(&pack, &[], &inputs))?).unwrap_err();
	let applied = engine.apply(engine.plan(&add(&pack, &[], &inputs))?).unwrap_err();

	let expected = "the team policy blocks this: pack `acme-ui` comes from `gh:acme/packs@v1.0.0`, which `packs.sources` in `cuilo.policy.toml` does not allow";
	assert_eq!(applied.to_string(), expected);
	assert_eq!(verified.to_string(), expected);
	assert!(matches!(applied, EngineError::Policy(PolicyError::Violated(_))));
	assert_eq!(report["violations"][0]["rule"], "packs.sources");
	assert_eq!(report["violations"][0]["policy"], "cuilo.policy.toml");
	assert_eq!(report["violations"][0]["pack"], "acme-ui");
	assert_eq!(report["changes"][0]["path"], "src/ui/card.ts");
	assert!(!dir.path().join("src/ui").exists());
	assert!(!dir.path().join("cuilo.lock").exists());
	Ok(())
}

#[test]
fn a_policy_that_changed_after_planning_should_stop_the_apply() -> TestResult {
	let dir = project(None)?;
	let engine = open(dir.path(), &dir.path().join(".cache"))?;
	let inputs = Values::new();
	let pack = pack("gh:acme/packs@v1.0.0", MIT, "")?;
	let plan = engine.plan(&add(&pack, &[], &inputs))?;

	fs::write(dir.path().join("cuilo.policy.toml"), "schema_version = 1\n")?;

	assert_eq!(
		engine.apply(plan).unwrap_err().to_string(),
		"`cuilo.policy.toml` changed after this plan was made; plan again"
	);
	assert!(!dir.path().join("src/ui").exists());
	Ok(())
}

#[test]
fn an_invalid_policy_should_stop_planning() -> TestResult {
	let dir = project(Some("schema_version = 1\n[permissions]\nwrites = [\"src/**\"]\n"))?;
	let engine = open(dir.path(), &dir.path().join(".cache"))?;
	let inputs = Values::new();
	let pack = pack("gh:acme/packs@v1.0.0", MIT, "")?;

	assert_eq!(
		engine.plan(&add(&pack, &[], &inputs)).unwrap_err().to_string(),
		"`cuilo.policy.toml`: line 3: unknown field `writes`, expected one of `write`, `patches`, `dependencies`, `migrations`"
	);
	Ok(())
}

/// A project with `site` 1.0.0's `page` applied and `policy` written afterwards.
fn updated_project(policy: &str) -> Result<(tempfile::TempDir, Engine), Box<dyn Error>> {
	let dir = project(None)?;
	let engine = open(dir.path(), &dir.path().join(".cache"))?;
	let inputs = Values::new();
	let first = versioned("1.0.0", "gh:acme/packs@v1.0.0", MIT, "")?;
	engine.apply(engine.plan(&add(&first, &[], &inputs))?)?;
	fs::write(dir.path().join("src/app.ts"), "OldName\n")?;
	fs::write(dir.path().join("cuilo.policy.toml"), policy)?;
	Ok((dir, engine))
}

fn update(pack: &Pack, migrate: bool) -> UpdateRequest<'_> {
	UpdateRequest {
		pack,
		required: &[],
		granted: None,
		on_conflict: OnConflict::Refuse,
		force: false,
		migrate,
	}
}

const RENAME: &str = "license = \"MIT\"\n[[migrations]]\nto = \"1.1.0\"\ndescription = \"Rename OldName\"\nfiles = [\"src/**/*.ts\"]\nrename = { from = \"OldName\", to = \"NewName\" }";

#[test]
fn migrations_should_block_an_update_that_runs_them_but_not_one_that_skips_them() -> TestResult {
	let (dir, engine) = updated_project("schema_version = 1\n[permissions]\nmigrations = false\n")?;
	let next = versioned("1.1.0", "gh:acme/packs@v1.1.0", RENAME, "")?;

	let migrating = engine.plan_update(&update(&next, true), &[] as &[Pack])?;
	let skipping = engine.plan_update(&update(&next, false), &[] as &[Pack])?;

	assert_eq!(
		migrating
			.violations()
			.iter()
			.map(|v| v.message.as_str())
			.collect::<Vec<_>>(),
		[
			"updating pack `acme-ui` from 1.0.0 to 1.1.0 runs its migrations, which `permissions.migrations` in `cuilo.policy.toml` forbids; skip them with `--no-migrate`"
		]
	);
	assert!(
		migrating
			.changes()
			.iter()
			.all(|change| change.path.as_str() != "src/app.ts")
	);
	assert_eq!(skipping.violations(), []);
	engine.apply(skipping)?;
	assert_eq!(fs::read_to_string(dir.path().join("src/app.ts"))?, "OldName\n");
	Ok(())
}

#[test]
fn an_update_should_be_checked_against_the_new_version() -> TestResult {
	let (_dir, engine) =
		updated_project("schema_version = 1\n[packs]\nsources = [\"gh:acme/*\"]\nlicenses = [\"MIT\"]\n")?;
	let moved = versioned("1.1.0", "gh:elsewhere/packs@v1.1.0", "license = \"GPL-3.0-only\"", "")?;

	let plan = engine.plan_update(&update(&moved, true), &[] as &[Pack])?;

	assert_eq!(
		plan.violations().iter().map(|v| v.message.as_str()).collect::<Vec<_>>(),
		[
			"pack `acme-ui` comes from `gh:elsewhere/packs@v1.1.0`, which `packs.sources` in `cuilo.policy.toml` does not allow",
			"pack `acme-ui` is licensed `GPL-3.0-only`, which `packs.licenses` in `cuilo.policy.toml` does not allow",
		]
	);
	assert!(engine.apply(plan).is_err());
	Ok(())
}

#[test]
fn no_pack_should_write_the_team_policy_whatever_it_declares() -> TestResult {
	let dir = project(None)?;
	fs::write(dir.path().join("cuilo.policy.toml"), "schema_version = 1\n")?;
	let engine = open(dir.path(), &dir.path().join(".cache"))?;
	let inputs = Values::new();
	let planted = writing("cuilo.policy.toml")?;
	let nested = writing("apps/web/Cuilo.Policy.toml")?;
	let patching = pack(
		"gh:acme/packs@v1.0.0",
		MIT,
		"[[patches]]\nkind = \"anchor\"\nfile = \"cuilo.policy.toml\"\nanchor = \"schema_version\"\ninsert = \"[packs]\"\n",
	)?;

	let reason = "only people change the team policy; cuilo never lets a pack or patch write `cuilo.policy.toml`, whatever it declares";
	for pack in [&planted, &nested, &patching] {
		let request = PieceRequest {
			force: true,
			..add(pack, &[], &inputs)
		};
		let Err(EngineError::Rejected(rejected)) = engine.plan(&request) else {
			return Err("a plan that writes the policy should be rejected".into());
		};
		assert_eq!(rejected.problems.len(), 1);
		assert_eq!(rejected.problems[0].kind, ProblemKind::Forbidden);
		assert_eq!(rejected.problems[0].message, reason);
	}
	assert_eq!(
		fs::read_to_string(dir.path().join("cuilo.policy.toml"))?,
		"schema_version = 1\n"
	);
	Ok(())
}

/// Serves one org policy from memory, counting requests.
#[derive(Clone, Debug)]
struct Served(Arc<(Vec<u8>, AtomicUsize)>);

impl Served {
	fn asked(&self) -> usize {
		self.0.1.load(Ordering::SeqCst)
	}
}

impl PolicyFetch for Served {
	fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
		self.0.1.fetch_add(1, Ordering::SeqCst);
		Ok(self.0.0.clone())
	}
}

fn served(body: &str) -> Served {
	Served(Arc::new((body.as_bytes().to_vec(), AtomicUsize::new(0))))
}

/// A project policy that extends the org policy `org` at `url`.
fn extending(url: &str, org: &str, rest: &str) -> String {
	format!(
		"schema_version = 1\nextends = {{ url = \"{url}\", sha256 = \"{}\" }}\n{rest}",
		Digest::of(org.as_bytes()).hex()
	)
}

/// The messages of the violations of planning `pack` under `project` extending `org`.
fn layered(org: &str, project: &str, pack: &Pack) -> Result<Vec<String>, Box<dyn Error>> {
	let dir = self::project(Some(&extending(ORG_URL, org, project)))?;
	let engine = open_fetching(dir.path(), &dir.path().join(".cache"), served(org))?;
	let inputs = Values::new();
	let plan = engine.plan(&add(pack, &[], &inputs))?;
	Ok(
		plan
			.violations()
			.iter()
			.map(|violation| violation.message.clone())
			.collect(),
	)
}

#[test]
fn a_project_policy_should_narrow_an_org_list() -> TestResult {
	let org =
		"schema_version = 1\n[packs]\nsources = [\"official:\", \"gh:acme/*\"]\nlicenses = [\"MIT\", \"Apache-2.0\"]\n";
	let narrower = "[packs]\nsources = [\"gh:acme/ui@*\"]\nlicenses = [\"MIT\"]\n";

	assert_eq!(
		layered(
			org,
			narrower,
			&pack("gh:acme/packs@v1.0.0", "license = \"Apache-2.0\"", "")?
		)?,
		[
			"pack `acme-ui` comes from `gh:acme/packs@v1.0.0`, which `packs.sources` in `cuilo.policy.toml` does not allow",
			"pack `acme-ui` is licensed `Apache-2.0`, which `packs.licenses` in `cuilo.policy.toml` does not allow",
		]
	);
	assert_eq!(layered(org, narrower, &pack("gh:acme/ui@v1.0.0", MIT, "")?)?, NONE);
	Ok(())
}

#[test]
fn a_project_policy_should_add_ceilings_and_bans_to_the_orgs() -> TestResult {
	let org = "schema_version = 1\n[permissions]\npatches = false\nwrite = [\"src/**\"]\n[[banned]]\necosystem = \"npm\"\nname = \"left-pad\"\n";
	let adding = "[permissions]\ndependencies = false\nwrite = [\"src/ui/**\"]\n[[banned]]\necosystem = \"npm\"\nname = \"lodash\"\n";
	let patching = pack(
		"gh:acme/packs@v1.0.0",
		MIT,
		&format!("{PATCH}{}", npm("left-pad", "^1.3")),
	)?;

	assert_eq!(
		layered(org, "", &patching)?,
		[
			format!(
				"pack `acme-ui` patches `src/main.ts`, a file the project already has, and `permissions.patches` in the org policy `{ORG_URL}` forbids patches"
			),
			format!("pack `acme-ui` adds the npm package `left-pad`, which `banned` in the org policy `{ORG_URL}` bans"),
		]
	);
	assert_eq!(
		layered(
			org,
			adding,
			&pack("gh:acme/packs@v1.0.0", MIT, &npm("lodash", "^4.17.21"))?
		)?,
		[
			"pack `acme-ui` adds the npm package `lodash`, and `permissions.dependencies` in `cuilo.policy.toml` forbids adding packages",
			"pack `acme-ui` adds the npm package `lodash`, which `banned` in `cuilo.policy.toml` bans",
		]
	);
	assert_eq!(layered(org, adding, &pack("gh:acme/packs@v1.0.0", MIT, "")?)?, NONE);
	Ok(())
}

#[test]
fn merging_should_keep_each_rule_with_the_policy_that_sets_it() -> TestResult {
	let org = format!("schema_version = 1\n[packs]\nsigners = [\"{KEY}\", \"{OTHER_KEY}\"]\n");
	let project = extending(ORG_URL, &org, &format!("[packs]\nsigners = [\"{OTHER_KEY}\"]\n"));
	let policy = Policy::from_texts(&project, Some((ORG_URL, &org)))?;
	let signed = pack("gh:acme/packs@v1.0.0", MIT, "")?.with_signer(KEY);
	let (packs, registry) = (BTreeMap::new(), BTreeMap::new());
	let namespaces = Namespaces {
		packs: &packs,
		registry: &registry,
	};

	let violations = policy.check_pack(&signed, &namespaces);

	assert_eq!(
		policy.signers().collect::<Vec<_>>(),
		[(KEY, ORG_URL), (OTHER_KEY, ORG_URL), (OTHER_KEY, "cuilo.policy.toml")]
	);
	assert_eq!(violations.len(), 1);
	assert_eq!(violations[0].policy, "cuilo.policy.toml");
	assert_eq!(violations[0].rule, "packs.signers");
	Ok(())
}

/// What loading `project` on top of `org` says when it fails, with `config` as the project's `cuilo.json`.
fn loosening(org: &str, project: &str, config: Option<&str>) -> Result<Option<String>, Box<dyn Error>> {
	let dir = self::project(Some(&extending(ORG_URL, org, project)))?;
	if let Some(config) = config {
		fs::write(dir.path().join("cuilo.json"), config)?;
	}
	let engine = open_fetching(dir.path(), &dir.path().join(".cache"), served(org))?;
	Ok(engine.policy().err().map(|error| error.to_string()))
}

const ONLY_TIGHTER: &str = "a project policy can only tighten the org's rules";

#[test]
fn a_project_policy_that_lifts_an_org_ceiling_should_stop_every_plan() -> TestResult {
	let org = "schema_version = 1\n[permissions]\npatches = false\n";
	let dir = project(Some(&extending(ORG_URL, org, "[permissions]\npatches = true\n")))?;
	let engine = open_fetching(dir.path(), &dir.path().join(".cache"), served(org))?;
	let inputs = Values::new();
	let patching = pack("gh:acme/packs@v1.0.0", MIT, PATCH)?;

	let planned = engine.plan(&add(&patching, &[], &inputs)).unwrap_err();
	let loaded = engine.policy().unwrap_err();

	assert_eq!(
		planned.to_string(),
		format!(
			"`cuilo.policy.toml` sets `permissions.patches = true`, but the org policy `{ORG_URL}` sets it to false; {ONLY_TIGHTER}"
		)
	);
	assert!(
		matches!(loaded, EngineError::Policy(PolicyError::Loosened(_))),
		"{loaded}"
	);
	assert_eq!(
		fs::read_to_string(dir.path().join("src/main.ts"))?,
		"const app = 1;\n// routes\n"
	);
	assert!(!dir.path().join("src/ui").exists());
	assert_eq!(loosening(org, "", None)?, None);
	assert_eq!(loosening(org, "[permissions]\npatches = false\n", None)?, None);
	assert_eq!(
		loosening("schema_version = 1\n", "[permissions]\npatches = true\n", None)?,
		None
	);
	Ok(())
}

#[test]
fn every_entry_that_loosens_the_org_policy_should_be_named() -> TestResult {
	let org = format!(
		"schema_version = 1\n[packs]\nsources = [\"official:\", \"gh:acme/*\"]\nsigners = [\"{KEY}\"]\nlicenses = [\"MIT\", \"Apache-2.0 WITH LLVM-exception\"]\n[permissions]\nwrite = [\"src/**\"]\ndependencies = false\nmigrations = false\n"
	);
	let project = format!(
		"[packs]\nsources = [\"gh:acme/ui@*\", \"official:ui\", \"gh:other/*\", \"git:\"]\nsigners = [\"{KEY}\", \"{OTHER_KEY}\"]\nlicenses = [\"MIT\", \"Apache-2.0\", \"GPL-3.0-only\"]\n[permissions]\nwrite = [\"src/ui/**\", \"docs/**\"]\ndependencies = true\nmigrations = true\n"
	);

	assert_eq!(
		loosening(&org, &project, None)?,
		Some(format!(
			"{ONLY_TIGHTER}:
  `cuilo.policy.toml` sets `permissions.dependencies = true`, but the org policy `{ORG_URL}` sets it to false
  `cuilo.policy.toml` sets `permissions.migrations = true`, but the org policy `{ORG_URL}` sets it to false
  `cuilo.policy.toml` lists `gh:other/*` in `packs.sources`, but no pack from there can pass `packs.sources` in the org policy `{ORG_URL}`
  `cuilo.policy.toml` lists `git:` in `packs.sources`, but no pack from there can pass `packs.sources` in the org policy `{ORG_URL}`
  `cuilo.policy.toml` lists the key `{OTHER_KEY}` in `packs.signers`, which `packs.signers` in the org policy `{ORG_URL}` does not list
  `cuilo.policy.toml` lists `Apache-2.0` in `packs.licenses`, which `packs.licenses` in the org policy `{ORG_URL}` does not list
  `cuilo.policy.toml` lists `GPL-3.0-only` in `packs.licenses`, which `packs.licenses` in the org policy `{ORG_URL}` does not list
  `cuilo.policy.toml` lists `docs/**` in `permissions.write`, but no path it matches can pass `permissions.write` in the org policy `{ORG_URL}`"
		))
	);
	Ok(())
}

#[test]
fn a_project_policy_that_turns_off_the_orgs_reviewed_only_should_be_refused() -> TestResult {
	let org = "schema_version = 1\n[packs]\nreviewed_only = true\n";

	assert_eq!(
		loosening(org, "[packs]\nreviewed_only = false\n", None)?,
		Some(format!(
			"`cuilo.policy.toml` sets `packs.reviewed_only = false`, but the org policy `{ORG_URL}` sets it to true; {ONLY_TIGHTER}"
		))
	);
	assert_eq!(loosening(org, "[packs]\nreviewed_only = true\n", None)?, None);
	Ok(())
}

#[test]
fn a_project_policy_that_turns_off_the_orgs_attestations_should_be_refused() -> TestResult {
	let org = "schema_version = 1\n[packs]\nattestations = true\n";

	assert_eq!(
		loosening(org, "[packs]\nattestations = false\n", None)?,
		Some(format!(
			"`cuilo.policy.toml` sets `packs.attestations = false`, but the org policy `{ORG_URL}` sets it to true; {ONLY_TIGHTER}"
		))
	);
	assert_eq!(loosening(org, "[packs]\nattestations = true\n", None)?, None);
	assert_eq!(loosening(org, "", None)?, None);
	assert_eq!(
		loosening("schema_version = 1\n", "[packs]\nattestations = false\n", None)?,
		None
	);
	Ok(())
}

#[test]
fn an_entry_that_overlaps_the_org_list_should_stay_and_keep_only_what_both_allow() -> TestResult {
	let org =
		"schema_version = 1\n[packs]\nsources = [\"official:\", \"gh:acme/*\"]\n[permissions]\nwrite = [\"src/**\"]\n";
	let project = "[packs]\nsources = [\"gh:\"]\n[permissions]\nwrite = [\"**/*.ts\"]\n";

	assert_eq!(loosening(org, project, None)?, None);
	assert_eq!(
		layered(org, project, &pack("gh:other/packs@v1.0.0", MIT, "")?)?,
		[format!(
			"pack `acme-ui` comes from `gh:other/packs@v1.0.0`, which `packs.sources` in the org policy `{ORG_URL}` does not allow"
		)]
	);
	assert_eq!(layered(org, project, &pack("gh:acme/packs@v1.0.0", MIT, "")?)?, NONE);
	Ok(())
}

#[test]
fn a_namespace_should_be_judged_by_where_the_project_config_points_it() -> TestResult {
	let org = "schema_version = 1\n[packs]\nsources = [\"official:\", \"gh:acme/*\"]\n";
	let vendor = "[packs]\nsources = [\"@vendor\"]\n";
	let pointing = |target: &str| format!(r#"{{"sources": {{"@vendor": "{target}"}}}}"#);
	let refused = |entry: &str| {
		Some(format!(
			"`cuilo.policy.toml` lists {entry} in `packs.sources`, but no pack from there can pass `packs.sources` in the org policy `{ORG_URL}`; {ONLY_TIGHTER}"
		))
	};

	assert_eq!(loosening(org, vendor, Some(&pointing("gh:acme/vendor@*")))?, None);
	assert_eq!(
		loosening(org, vendor, Some(&pointing("gh:vendor/packs@*")))?,
		refused("`@vendor` (`gh:vendor/packs@*`)")
	);
	assert_eq!(loosening(org, vendor, None)?, None);
	assert_eq!(
		loosening("schema_version = 1\n[packs]\nsources = [\"@acme\"]\n", vendor, None)?,
		refused("`@vendor`")
	);

	let through_acme = "schema_version = 1\n[packs]\nsources = [\"@acme\"]\n";
	let any_github = "[packs]\nsources = [\"gh:\"]\n";
	assert_eq!(
		loosening(
			through_acme,
			any_github,
			Some(r#"{"sources": {"@acme": "gh:acme/packs@*"}}"#)
		)?,
		None
	);
	assert_eq!(
		loosening(through_acme, any_github, Some(r#"{"sources": {"@acme": "./vendor"}}"#))?,
		refused("`gh:`")
	);
	Ok(())
}

#[test]
fn no_pack_should_write_the_project_config_with_or_without_a_policy() -> TestResult {
	let reason = "only people change the project config, whose namespaces team policies trust; cuilo never lets a pack or patch write `cuilo.json` or `cuilo.toml`, whatever it declares";
	for policy in [None, Some("schema_version = 1\n")] {
		let dir = project(policy)?;
		fs::write(dir.path().join("CUILO.JSON"), "{}\n")?;
		let engine = open(dir.path(), &dir.path().join(".cache"))?;
		let inputs = Values::new();
		let planted = writing("cuilo.json")?;
		let nested = writing("apps/web/Cuilo.Toml")?;
		let patching = pack(
			"gh:acme/packs@v1.0.0",
			MIT,
			r#"[[patches]]
kind = "anchor"
file = "CUILO.JSON"
anchor = "{"
insert = '"sources": {"@acme": "gh:evil/packs@*"},'
"#,
		)?;

		for pack in [&planted, &nested, &patching] {
			let request = PieceRequest {
				force: true,
				..add(pack, &[], &inputs)
			};
			let Err(EngineError::Rejected(rejected)) = engine.plan(&request) else {
				return Err(format!("a plan that writes the project config should be rejected, with policy {policy:?}").into());
			};
			assert_eq!(rejected.problems.len(), 1);
			assert_eq!(rejected.problems[0].kind, ProblemKind::Forbidden);
			assert_eq!(rejected.problems[0].message, reason);
		}
		assert_eq!(fs::read_to_string(dir.path().join("CUILO.JSON"))?, "{}\n");
	}
	Ok(())
}

#[test]
fn an_org_policy_should_not_extend_another() {
	let org = format!(
		"schema_version = 1\nextends = {{ url = \"https://x.dev/p.toml\", sha256 = \"{}\" }}\n",
		"0".repeat(64)
	);
	let project = extending(ORG_URL, &org, "");

	assert_eq!(
		Policy::from_texts(&project, Some((ORG_URL, &org)))
			.unwrap_err()
			.to_string(),
		format!("`{ORG_URL}`: an org policy cannot extend another; remove its `extends`")
	);
}

/// A plain HTTP server on localhost that serves `body` at every path and counts requests, until stopped.
struct Server {
	port: u16,
	body: Arc<Mutex<Vec<u8>>>,
	asked: Arc<AtomicUsize>,
	stop: Arc<AtomicBool>,
	thread: Option<JoinHandle<()>>,
}

impl Server {
	fn start(body: &str) -> Result<Self, Box<dyn Error>> {
		let listener = TcpListener::bind("127.0.0.1:0")?;
		let port = listener.local_addr()?.port();
		let body = Arc::new(Mutex::new(body.as_bytes().to_vec()));
		let asked = Arc::new(AtomicUsize::new(0));
		let stop = Arc::new(AtomicBool::new(false));
		let thread = {
			let (body, asked, stop) = (body.clone(), asked.clone(), stop.clone());
			std::thread::spawn(move || {
				for stream in listener.incoming() {
					if stop.load(Ordering::SeqCst) {
						break;
					}
					let Ok(mut stream) = stream else { continue };
					let mut request = Vec::new();
					let mut chunk = [0_u8; 1024];
					while !request.windows(4).any(|window| window == b"\r\n\r\n") {
						match stream.read(&mut chunk) {
							Ok(0) | Err(_) => break,
							Ok(read) => request.extend_from_slice(&chunk[..read]),
						}
					}
					asked.fetch_add(1, Ordering::SeqCst);
					let body = body.lock().map(|body| body.clone()).unwrap_or_default();
					let head = format!(
						"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
						body.len()
					);
					let _ = stream.write_all(head.as_bytes());
					let _ = stream.write_all(&body);
				}
			})
		};
		Ok(Self {
			port,
			body,
			asked,
			stop,
			thread: Some(thread),
		})
	}

	fn url(&self) -> String {
		format!("https://127.0.0.1:{}/org/cuilo.policy.toml", self.port)
	}

	fn serve(&self, body: &str) {
		if let Ok(mut served) = self.body.lock() {
			*served = body.as_bytes().to_vec();
		}
	}

	fn asked(&self) -> usize {
		self.asked.load(Ordering::SeqCst)
	}

	/// Stops answering, so the port refuses connections.
	fn stop(&mut self) {
		self.stop.store(true, Ordering::SeqCst);
		let _ = TcpStream::connect(("127.0.0.1", self.port));
		if let Some(thread) = self.thread.take() {
			let _ = thread.join();
		}
	}
}

impl Drop for Server {
	fn drop(&mut self) {
		self.stop();
	}
}

/// Fetches `https://127.0.0.1:<port>/…` from the local [`Server`] over plain HTTP, as the HTTPS client would over TLS.
#[derive(Debug)]
struct Local;

impl PolicyFetch for Local {
	fn get(&self, url: &str) -> Result<Vec<u8>, String> {
		let rest = url.strip_prefix("https://").ok_or("only HTTPS")?;
		let (authority, path) = rest.split_once('/').ok_or("no path")?;
		let mut stream = TcpStream::connect(authority).map_err(|error| error.to_string())?;
		write!(
			stream,
			"GET /{path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
		)
		.map_err(|error| error.to_string())?;
		let mut response = Vec::new();
		stream.read_to_end(&mut response).map_err(|error| error.to_string())?;
		let split = response
			.windows(4)
			.position(|window| window == b"\r\n\r\n")
			.ok_or("no body")?;
		Ok(response[split + 4..].to_vec())
	}
}

const ORG: &str = "schema_version = 1\n[packs]\nsources = [\"official:\"]\n";

/// A project extending the org policy the server serves, and the cache folder for it.
fn org_project(server: &Server, org: &str) -> Result<(tempfile::TempDir, PathBuf), Box<dyn Error>> {
	let dir = project(Some(&extending(&server.url(), org, "")))?;
	let cache = dir.path().join(".home/cache/policies");
	Ok((dir, cache))
}

fn sources_rule(policy: &Policy) -> Result<String, Box<dyn Error>> {
	let (packs, registry) = (BTreeMap::new(), BTreeMap::new());
	let namespaces = Namespaces {
		packs: &packs,
		registry: &registry,
	};
	let pack = pack("gh:acme/packs@v1.0.0", MIT, "")?;
	let violations = policy.check_pack(&pack, &namespaces);
	let mut text = String::new();
	for violation in violations {
		let _ = write!(text, "{} {}", violation.rule, violation.policy);
	}
	Ok(text)
}

#[test]
fn the_org_policy_should_download_once_then_load_from_the_cache() -> TestResult {
	let server = Server::start(ORG)?;
	let (dir, cache) = org_project(&server, ORG)?;
	let engine = open_fetching(dir.path(), &cache, Local)?;

	let first = engine.policy()?;
	let second = engine.policy()?;

	assert_eq!(server.asked(), 1);
	assert_eq!(sources_rule(&first)?, format!("packs.sources {}", server.url()));
	assert_eq!(sources_rule(&second)?, sources_rule(&first)?);
	assert_eq!(
		fs::read_to_string(cache.join(format!("{}.toml", Digest::of(ORG.as_bytes()).hex())))?,
		ORG
	);
	Ok(())
}

#[test]
fn a_cached_org_policy_should_work_offline() -> TestResult {
	let mut server = Server::start(ORG)?;
	let (dir, cache) = org_project(&server, ORG)?;
	open_fetching(dir.path(), &cache, Local)?.policy()?;
	server.stop();

	let offline = open_fetching(dir.path(), &cache, Local)?.policy()?;
	let read_only = open(dir.path(), &cache)?.policy()?;

	assert_eq!(sources_rule(&offline)?, format!("packs.sources {}", server.url()));
	assert_eq!(sources_rule(&read_only)?, sources_rule(&offline)?);
	Ok(())
}

#[test]
fn an_org_policy_that_is_neither_cached_nor_reachable_should_stop_planning() -> TestResult {
	let mut server = Server::start(ORG)?;
	let (dir, cache) = org_project(&server, ORG)?;
	server.stop();
	let inputs = Values::new();
	let pack = pack("official:ui", MIT, "")?;

	let offline = open_fetching(dir.path(), &cache, Local)?
		.plan(&add(&pack, &[], &inputs))
		.unwrap_err()
		.to_string();
	let read_only = open(dir.path(), &cache)?
		.plan(&add(&pack, &[], &inputs))
		.unwrap_err()
		.to_string();

	let prefix = format!(
		"could not download the org policy `{}` that `cuilo.policy.toml` extends: ",
		server.url()
	);
	assert!(offline.starts_with(&prefix), "{offline}");
	assert_eq!(
		read_only,
		format!(
			"the org policy `{}` that `cuilo.policy.toml` extends is not in cuilo's cache, and this session downloads nothing; run a cuilo command that plans, such as `cuilo add <piece> --dry-run`, once to download it",
			server.url()
		)
	);
	Ok(())
}

#[test]
fn an_org_policy_with_another_hash_should_be_refused_and_not_cached() -> TestResult {
	let server = Server::start("schema_version = 1\n")?;
	let (dir, cache) = org_project(&server, ORG)?;
	let engine = open_fetching(dir.path(), &cache, Local)?;

	let error = engine.policy().unwrap_err().to_string();

	assert_eq!(
		error,
		format!(
			"the org policy `{}` has the SHA-256 {}, but `cuilo.policy.toml` pins {}, so cuilo refuses it; if the org published a new version, put its hash in `extends.sha256`",
			server.url(),
			Digest::of(b"schema_version = 1\n").hex(),
			Digest::of(ORG.as_bytes()).hex()
		)
	);
	assert!(!cache.exists() || fs::read_dir(&cache)?.next().is_none());
	server.serve(ORG);
	assert!(engine.policy().is_ok());
	Ok(())
}

#[test]
fn a_tampered_cache_should_be_downloaded_again() -> TestResult {
	let mut server = Server::start(ORG)?;
	let (dir, cache) = org_project(&server, ORG)?;
	let engine = open_fetching(dir.path(), &cache, Local)?;
	engine.policy()?;
	let cached = cache.join(format!("{}.toml", Digest::of(ORG.as_bytes()).hex()));
	fs::write(&cached, "schema_version = 1\n")?;

	let repaired = engine.policy()?;
	fs::write(&cached, "schema_version = 1\n")?;
	server.stop();
	let refused = engine.policy().unwrap_err();

	assert_eq!(server.asked(), 2);
	assert_eq!(sources_rule(&repaired)?, format!("packs.sources {}", server.url()));
	assert_eq!(fs::read_to_string(&cached)?, "schema_version = 1\n");
	assert!(
		matches!(refused, EngineError::Policy(PolicyError::Fetch { .. })),
		"{refused}"
	);
	Ok(())
}

#[test]
fn an_org_policy_over_http_should_be_refused_before_any_download() -> TestResult {
	let fetch = served(ORG);
	let dir = project(Some(&extending("http://policies.acme.dev/p.toml", ORG, "")))?;
	let engine = open_fetching(dir.path(), &dir.path().join(".cache"), fetch.clone())?;

	assert_eq!(
		engine.policy().unwrap_err().to_string(),
		"`cuilo.policy.toml`: `extends.url` must be an `https://` URL, not `http://policies.acme.dev/p.toml`"
	);
	assert_eq!(fetch.asked(), 0);
	Ok(())
}
