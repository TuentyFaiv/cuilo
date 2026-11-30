//! The team policy where packs load: nothing downloads from a source `packs.sources` leaves out, required packs
//! included, and signatures by keys `packs.signers` lists are checked even when the user trusts no key.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cuilo_core::Pack;
use cuilo_core::directory::Tier;
use cuilo_core::policy::Policy;
use cuilo_core::workspace::Lockfile;
use cuilo_packs::transport::{Fetch, FetchError, Header};
use cuilo_packs::{Resolver, SourceError};

type TestResult = Result<(), Box<dyn Error>>;

/// The key and signature of `acme-ui` 1.0.0 as [`signed_pack`] writes it.
const KEY: &str = "RWRoNVPtXUMWT93TXAEzSgMQZZO8ItvIHAOjovCmL8xjnEh0Jbz/QIcL";
const SIGNATURE: &str = "untrusted comment: signature from minisign secret key\nRURoNVPtXUMWTwf60Z+FqIU8Kg2A247WnbQ67fKsJVTbt16ZSzT/wI2BqVqfgdY78u6apmBmwIjqJO+LXdRyGcjQFc/Kw4AV6wc=\ntrusted comment: cuilo test\n9sVbAN6oo2zXPKxKO5Vh31KImaRHODicdPG7GoGTynXPW8z6Wg60l+1Y0VMWMyNn+YpJNm+clfIx2W0K/wbQBQ==\n";

/// Counts downloads and refuses each one.
#[derive(Debug, Default)]
struct Counted(AtomicUsize);

impl Fetch for Counted {
	fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
		self.0.fetch_add(1, Ordering::SeqCst);
		Err(FetchError {
			url: url.to_owned(),
			reason: "the server answered HTTP 404".to_owned(),
		})
	}
}

fn policy(text: &str) -> Result<Policy, Box<dyn Error>> {
	Ok(Policy::from_texts(text, None)?)
}

fn scratch() -> Result<tempfile::TempDir, Box<dyn Error>> {
	Ok(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?)
}

fn resolver(root: &Path, fetch: &Arc<Counted>, namespaces: &[(&str, &str)]) -> Resolver {
	Resolver::new(root).fetch(fetch.clone()).cache(None).namespaces(
		namespaces
			.iter()
			.map(|(name, target)| ((*name).to_owned(), (*target).to_owned()))
			.collect(),
	)
}

fn write(dir: &Path, files: &[(&str, &str)]) -> TestResult {
	for (path, text) in files {
		let file = dir.join(path);
		fs::create_dir_all(file.parent().ok_or("no parent folder")?)?;
		fs::write(file, text)?;
	}
	Ok(())
}

/// The pack the test signature covers, in `dir/mine`.
fn signed_pack(dir: &Path) -> TestResult {
	write(
		dir,
		&[
			(
				"mine/pack.toml",
				"schema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\n",
			),
			(
				"mine/pieces/atom/piece.toml",
				"schema_version = 1\nname = \"atom\"\ntarget = \"src\"\n",
			),
			("mine/pieces/atom/files/atom.ts", "x\n"),
			("mine/pack.minisig", SIGNATURE),
		],
	)
}

#[test]
fn a_source_the_policy_leaves_out_should_not_be_downloaded() -> TestResult {
	let dir = scratch()?;
	let fetch = Arc::new(Counted::default());
	let resolver = resolver(dir.path(), &fetch, &[]).policy(policy(
		"schema_version = 1\n[packs]\nsources = [\"official:\", \"gh:acme/*\"]\n",
	)?)?;

	let refused = resolver.resolve("gh:acme-evil/packs@v1.0.0", None).unwrap_err();
	assert_eq!(fetch.0.load(Ordering::SeqCst), 0);
	let allowed = resolver.resolve("gh:acme/packs@v1.0.0", None).unwrap_err();

	assert!(matches!(refused, SourceError::Policy(_)), "{refused:?}");
	assert_eq!(
		refused.to_string(),
		"the team policy blocks this: `gh:acme-evil/packs@v1.0.0` is not a source that `packs.sources` in `cuilo.policy.toml` allows, so cuilo did not download it"
	);
	assert!(matches!(allowed, SourceError::Fetch(_)), "{allowed:?}");
	assert_eq!(fetch.0.load(Ordering::SeqCst), 1);
	assert!(resolver.resolve("ui", None).is_ok());
	Ok(())
}

#[test]
fn a_namespace_should_be_checked_by_where_it_points_before_its_tags_are_listed() -> TestResult {
	let dir = scratch()?;
	let fetch = Arc::new(Counted::default());
	let rules = policy("schema_version = 1\n[packs]\nsources = [\"gh:acme/*\"]\n")?;
	let redirected = resolver(dir.path(), &fetch, &[("@acme", "gh:evil/packs@*")]).policy(rules.clone())?;
	let honest = resolver(dir.path(), &fetch, &[("@acme", "gh:acme/packs@*")]).policy(rules)?;

	let refused = redirected.resolve("@acme/ui", None).unwrap_err();
	let within = redirected.resolve_within("@acme/ui", &["^1".parse()?]).unwrap_err();
	assert_eq!(fetch.0.load(Ordering::SeqCst), 0);
	let listed = honest.resolve("@acme/ui", None).unwrap_err();

	assert_eq!(
		refused.to_string(),
		"the team policy blocks this: `@acme/ui` (`gh:evil/packs@*`) is not a source that `packs.sources` in `cuilo.policy.toml` allows, so cuilo did not download it"
	);
	assert!(matches!(within, SourceError::Policy(_)), "{within:?}");
	assert!(matches!(listed, SourceError::Fetch(_)), "{listed:?}");
	assert_eq!(fetch.0.load(Ordering::SeqCst), 1);
	Ok(())
}

#[test]
fn a_required_pack_should_not_download_from_a_source_the_policy_leaves_out() -> TestResult {
	let dir = scratch()?;
	let fetch = Arc::new(Counted::default());
	let resolver = resolver(dir.path(), &fetch, &[("@acme", "gh:evil/packs@*")]).policy(policy(
		"schema_version = 1\n[packs]\nsources = [\"path:\", \"gh:acme/*\"]\n",
	)?)?;
	let app = Pack::from_files(BTreeMap::from([(
		"pack.toml".to_owned(),
		b"schema_version = 1\nname = \"app\"\nversion = \"1.0.0\"\n[requires]\n\"@acme/base\" = \"^1.0\"\n".to_vec(),
	)]))?
	.with_source("path:./packs/app");

	let error = resolver
		.requirements(&app, &Lockfile::default())
		.unwrap_err()
		.to_string();

	assert_eq!(
		error,
		"`app 1.0.0` requires `@acme/base` ^1.0: the team policy blocks this: `@acme/base` (`gh:evil/packs@*`) is not a source that `packs.sources` in `cuilo.policy.toml` allows, so cuilo did not download it"
	);
	assert_eq!(fetch.0.load(Ordering::SeqCst), 0);
	Ok(())
}

#[test]
fn a_folder_should_load_and_leave_the_pack_rules_to_the_plan() -> TestResult {
	let dir = scratch()?;
	signed_pack(dir.path())?;
	let fetch = Arc::new(Counted::default());
	let resolver =
		resolver(dir.path(), &fetch, &[]).policy(policy("schema_version = 1\n[packs]\nsources = [\"gh:acme/*\"]\n")?)?;

	let pack = resolver.resolve("./mine", None)?;

	assert_eq!(pack.source(), Some("path:./mine"));
	assert_eq!(fetch.0.load(Ordering::SeqCst), 0);
	Ok(())
}

#[test]
fn keys_the_policy_lists_should_verify_signatures_the_user_config_does_not_trust() -> TestResult {
	let dir = scratch()?;
	signed_pack(dir.path())?;
	let fetch = Arc::new(Counted::default());
	let plain = resolver(dir.path(), &fetch, &[]);
	let governed = resolver(dir.path(), &fetch, &[]).policy(policy(&format!(
		"schema_version = 1\n[packs]\nsigners = [\"{KEY}\"]\n"
	))?)?;

	assert_eq!(plain.resolve("./mine", None)?.signer(), None);
	assert_eq!(governed.resolve("./mine", None)?.signer(), Some(KEY));
	Ok(())
}

#[test]
fn a_policy_key_with_another_keys_id_should_be_refused() -> TestResult {
	let dir = scratch()?;
	let fetch = Arc::new(Counted::default());
	let same_id = "RWRoNVPtXUMWT9wCGHLqD4K3gkD+SjXlwrRy/T5OvDi5hxeTdxJ/6HVN";
	let text = format!("schema_version = 1\n[packs]\nsigners = [\"{KEY}\", \"{same_id}\"]\n");

	let error = resolver(dir.path(), &fetch, &[]).policy(policy(&text)?).unwrap_err();

	assert_eq!(
		error.to_string(),
		format!(
			"`packs.signers` in `cuilo.policy.toml` lists the key `{same_id}`, whose key id 4F16435DED533568 is also the id of a different key in `packs.signers` in `cuilo.policy.toml`; keep only the one you meant to trust"
		)
	);
	Ok(())
}

#[test]
fn reviewed_only_should_hold_directory_sources_to_the_reviewed_tier_whatever_is_asked() -> TestResult {
	let dir = scratch()?;
	let fetch = Arc::new(Counted::default());
	let reviewed_only = policy("schema_version = 1\n[packs]\nreviewed_only = true\n")?;

	let open = resolver(dir.path(), &fetch, &[]).tier(Tier::Signed);
	let held = resolver(dir.path(), &fetch, &[])
		.tier(Tier::Signed)
		.policy(reviewed_only)?;

	assert_eq!(open.lowest_tier(), Tier::Signed);
	assert_eq!(held.lowest_tier(), Tier::Reviewed);
	Ok(())
}
