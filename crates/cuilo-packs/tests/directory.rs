//! Packs from the community directory: `<namespace>/<pack>` loads the tarball the index verified, pinned to its
//! digest and to the key its listing names, only at the tier asked for; and `verify_listing` checks what a listing
//! points to, as the directory's CI does.

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::{Arc, Mutex};

use cuilo_core::Pack;
use cuilo_core::directory::{Index, IndexedPack, Listing, Tier};
use cuilo_core::policy::{Policy, ReviewedPacks};
use cuilo_core::workspace::{Lockfile, PackRecord};
use cuilo_packs::directory::{Directory, DirectoryDownload, verify_listing};
use cuilo_packs::transport::{Fetch, FetchError, Header};
use cuilo_packs::{Resolver, SourceError, signer_id, write_archive};

type TestResult = Result<(), Box<dyn Error>>;

const INDEX_URL: &str = "https://index.test/index.json";
const RELEASES: &str = "https://github.com/acme/packs/releases/download";

/// Serves files by URL, answering HTTP 404 for any other, and records every URL asked for.
#[derive(Debug, Default)]
struct Served {
	files: Mutex<BTreeMap<String, Vec<u8>>>,
	asked: Mutex<Vec<String>>,
}

impl Served {
	fn put(&self, url: &str, bytes: Vec<u8>) {
		if let Ok(mut files) = self.files.lock() {
			files.insert(url.to_owned(), bytes);
		}
	}

	fn asked(&self) -> Vec<String> {
		self.asked.lock().map(|asked| asked.clone()).unwrap_or_default()
	}
}

impl Fetch for Served {
	fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
		if let Ok(mut asked) = self.asked.lock() {
			asked.push(url.to_owned());
		}
		self
			.files
			.lock()
			.ok()
			.and_then(|files| files.get(url).cloned())
			.ok_or_else(|| FetchError {
				url: url.to_owned(),
				reason: "the server answered HTTP 404".to_owned(),
			})
	}
}

/// A key made for one test run.
struct Key(minisign::KeyPair);

impl Key {
	fn new() -> Result<Self, Box<dyn Error>> {
		Ok(Self(minisign::KeyPair::generate_unencrypted_keypair()?))
	}

	fn public(&self) -> String {
		self.0.pk.to_base64()
	}

	fn id(&self) -> String {
		signer_id(&self.public()).unwrap_or_default()
	}

	/// The signature `cuilo pack build --sign` writes beside the tarball of `pack`.
	fn sign(&self, pack: &Pack) -> Result<Vec<u8>, Box<dyn Error>> {
		let message = pack.signed_message();
		Ok(
			minisign::sign(
				Some(&self.0.pk),
				&self.0.sk,
				message.as_bytes(),
				Some(message.trim_end()),
				None,
			)?
			.into_string()
			.into_bytes(),
		)
	}
}

/// The files of `acme-ui` at `version`.
fn files(version: &str) -> BTreeMap<String, Vec<u8>> {
	BTreeMap::from([
		(
			"pack.toml".to_owned(),
			format!("schema_version = 1\nname = \"acme-ui\"\nversion = \"{version}\"\ndescription = \"Cards.\"\nkinds = [\"ui\"]\nlicense = \"MIT\"\n\n[permissions]\nwrite = [\"src/**\"]\n").into_bytes(),
		),
		(
			"pieces/card/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"card\"\ndescription = \"A card.\"\ntarget = \"src\"\n".to_vec(),
		),
		("pieces/card/files/card.ts".to_owned(), b"export {};\n".to_vec()),
	])
}

fn url(version: &str) -> String {
	format!("{RELEASES}/v{version}/acme-ui-{version}.tar.gz")
}

/// Serves `acme-ui` at `version` as a release tarball signed by `key`, and returns the pack.
fn release(served: &Served, version: &str, key: &Key) -> Result<Pack, Box<dyn Error>> {
	let files = files(version);
	let pack = Pack::from_files(files.clone())?;
	served.put(&url(version), write_archive(&format!("acme-ui-{version}"), &files)?);
	served.put(&format!("{}.minisig", url(version)), key.sign(&pack)?);
	Ok(pack)
}

fn listing(key: &Key) -> Result<Listing, Box<dyn Error>> {
	Ok(Listing::parse(
		"listings/acme/acme-ui.toml",
		&format!(
			"schema_version = 1\nnamespace = \"acme\"\nname = \"acme-ui\"\ndescription = \"Cards for Svelte.\"\nlicense = \"MIT\"\nmaintainers = [\"acme-dev\"]\nsigner = \"{}\"\n\n[source]\ngithub = \"acme/packs\"\n",
			key.public()
		),
	)?)
}

/// Serves an index listing `acme/acme-ui` at `tier` with `versions`, verified against `key`.
fn index(served: &Served, key: &Key, tier: Tier, versions: &[(Pack, String)]) -> TestResult {
	let entry = IndexedPack::new(&listing(key)?, tier, &key.id(), versions)?;
	served.put(
		INDEX_URL,
		Index::new("TuentyFaiv/cuilo-directory", None, vec![entry])
			.to_json()
			.into_bytes(),
	);
	Ok(())
}

fn resolver(served: &Arc<Served>, dir: &tempfile::TempDir) -> Resolver {
	Resolver::new(dir.path())
		.fetch(served.clone())
		.cache(None)
		.directory(Directory::new(INDEX_URL, None))
}

#[test]
fn a_listed_pack_should_load_its_latest_version_pinned_to_the_listed_key_and_digest() -> TestResult {
	let dir = tempfile::tempdir()?;
	let served = Arc::new(Served::default());
	let key = Key::new()?;
	let old = release(&served, "1.0.0", &key)?;
	let new = release(&served, "1.1.0", &key)?;
	index(
		&served,
		&key,
		Tier::Reviewed,
		&[(old, url("1.0.0")), (new.clone(), url("1.1.0"))],
	)?;

	let pack = resolver(&served, &dir).resolve("acme/acme-ui", None)?;
	let pinned = resolver(&served, &dir).resolve("acme/acme-ui@1.0.0", None)?;

	assert_eq!(pack.manifest().version.to_string(), "1.1.0");
	assert_eq!(pack.digest(), new.digest());
	assert_eq!(pack.signer(), Some(key.public().as_str()));
	assert_eq!(pack.source(), Some(url("1.1.0").as_str()));
	assert_eq!(pinned.manifest().version.to_string(), "1.0.0");
	Ok(())
}

#[test]
fn a_signed_pack_should_load_only_when_signed_packs_are_asked_for() -> TestResult {
	let dir = tempfile::tempdir()?;
	let served = Arc::new(Served::default());
	let key = Key::new()?;
	let pack = release(&served, "1.0.0", &key)?;
	index(&served, &key, Tier::Signed, &[(pack, url("1.0.0"))])?;

	let refused = resolver(&served, &dir)
		.resolve("acme/acme-ui", None)
		.unwrap_err()
		.to_string();
	let downloaded = served.asked();
	let loaded = resolver(&served, &dir)
		.tier(Tier::Signed)
		.resolve("acme/acme-ui", None)?;

	assert_eq!(
		refused,
		"`acme/acme-ui` is Signed, not reviewed in the pack directory: it passed the directory's automatic checks, but no one reviewed it; pass `--tier signed` to load packs that are signed but not reviewed"
	);
	assert_eq!(downloaded, [INDEX_URL]);
	assert_eq!(loaded.signer(), Some(key.public().as_str()));
	Ok(())
}

#[test]
fn a_listed_pack_should_be_refused_with_another_digest_or_key() -> TestResult {
	let dir = tempfile::tempdir()?;
	let served = Arc::new(Served::default());
	let key = Key::new()?;
	let other = Key::new()?;
	let pack = release(&served, "1.0.0", &key)?;
	let changed = Pack::from_files(
		files("1.0.0")
			.into_iter()
			.chain([("extra.txt".to_owned(), b"x".to_vec())])
			.collect(),
	)?;
	index(&served, &key, Tier::Reviewed, &[(changed, url("1.0.0"))])?;

	let swapped = resolver(&served, &dir).resolve("acme/acme-ui", None).unwrap_err();
	index(&served, &key, Tier::Reviewed, &[(pack.clone(), url("1.0.0"))])?;
	served.put(&format!("{}.minisig", url("1.0.0")), other.sign(&pack)?);
	let resigned = resolver(&served, &dir).resolve("acme/acme-ui", None).unwrap_err();

	assert!(matches!(swapped, SourceError::Changed { .. }), "{swapped:?}");
	assert!(matches!(resigned, SourceError::Signature(_)), "{resigned:?}");
	Ok(())
}

#[test]
fn a_listed_pack_should_pass_the_team_policy_before_anything_downloads() -> TestResult {
	let dir = tempfile::tempdir()?;
	let served = Arc::new(Served::default());
	let key = Key::new()?;
	let pack = release(&served, "1.0.0", &key)?;
	index(&served, &key, Tier::Signed, &[(pack, url("1.0.0"))])?;
	let sources = Policy::from_texts("schema_version = 1\n[packs]\nsources = [\"official:\"]\n", None)?;
	let reviewed_only = Policy::from_texts("schema_version = 1\n[packs]\nreviewed_only = true\n", None)?;

	let blocked = resolver(&served, &dir)
		.tier(Tier::Signed)
		.policy(sources)?
		.resolve("acme/acme-ui", None)
		.unwrap_err();
	let unreviewed = resolver(&served, &dir)
		.tier(Tier::Signed)
		.policy(reviewed_only)?
		.resolve("acme/acme-ui", None)
		.unwrap_err()
		.to_string();

	assert!(matches!(blocked, SourceError::Policy(_)), "{blocked:?}");
	assert!(
		unreviewed.ends_with("and the team policy's `packs.reviewed_only` allows only Reviewed packs"),
		"{unreviewed}"
	);
	assert_eq!(served.asked(), [INDEX_URL, INDEX_URL]);
	Ok(())
}

#[test]
fn a_locked_pack_from_the_directory_should_verify_with_its_listed_key_while_it_is_listed() -> TestResult {
	let dir = tempfile::tempdir()?;
	let served = Arc::new(Served::default());
	let key = Key::new()?;
	let pack = release(&served, "1.0.0", &key)?;
	index(&served, &key, Tier::Signed, &[(pack.clone(), url("1.0.0"))])?;
	let record = PackRecord {
		name: pack.manifest().name.clone(),
		version: pack.manifest().version.clone(),
		source: Some(url("1.0.0")),
		digest: pack.digest(),
		signer: Some(key.public()),
		attested: None,
		requires: Vec::new(),
	};

	let listed = resolver(&served, &dir).resolve_record(&record)?;
	served.put(
		INDEX_URL,
		Index::new("TuentyFaiv/cuilo-directory", None, Vec::new())
			.to_json()
			.into_bytes(),
	);
	let delisted = Resolver::new(dir.path())
		.fetch(served.clone())
		.cache(None)
		.directory(Directory::new(INDEX_URL, None))
		.resolve_record(&record)?;
	let (pinned, failed) = resolver(&served, &dir).pinned(&Lockfile {
		packs: vec![record],
		..Lockfile::default()
	});

	assert_eq!(listed.signer(), Some(key.public().as_str()));
	assert_eq!(delisted.signer(), None);
	assert_eq!(pinned.len() + failed.len(), 1);
	Ok(())
}

#[test]
fn the_reviewed_packs_should_be_those_of_the_reviewed_tier_with_their_keys() -> TestResult {
	let dir = tempfile::tempdir()?;
	let served = Arc::new(Served::default());
	let key = Key::new()?;
	let pack = release(&served, "1.0.0", &key)?;
	index(&served, &key, Tier::Reviewed, &[(pack.clone(), url("1.0.0"))])?;
	let reviewed = DirectoryDownload::new(Directory::new(INDEX_URL, None), served.clone()).reviewed()?;
	index(&served, &key, Tier::Signed, &[(pack, url("1.0.0"))])?;
	let signed = DirectoryDownload::new(Directory::new(INDEX_URL, None), served.clone()).reviewed()?;
	let down = DirectoryDownload::new(Directory::new("https://down.test/index.json", None), served).reviewed();

	assert_eq!(reviewed, BTreeMap::from([("acme-ui".to_owned(), key.public())]));
	assert!(signed.is_empty());
	assert!(down.is_err());
	let _ = dir;
	Ok(())
}

#[test]
fn verify_listing_should_keep_the_versions_its_key_signed_and_say_why_others_failed() -> TestResult {
	let dir = tempfile::tempdir()?;
	let served = Arc::new(Served::default());
	let key = Key::new()?;
	let other = Key::new()?;
	release(&served, "1.0.0", &key)?;
	release(&served, "1.1.0", &other)?;
	served.put(
		"https://api.github.com/repos/acme/packs/git/matching-refs/tags",
		br#"[{"ref": "refs/tags/v1.0.0"}, {"ref": "refs/tags/v1.1.0"}, {"ref": "refs/tags/v1.2.0"}, {"ref": "refs/tags/ui/v9.0.0"}]"#.to_vec(),
	);

	let (verified, skipped) = verify_listing(&resolver(&served, &dir), &listing(&key)?)?;

	let kept: Vec<String> = verified
		.iter()
		.map(|one| one.pack.manifest().version.to_string())
		.collect();
	assert_eq!(kept, ["1.0.0"]);
	assert_eq!(verified[0].source, url("1.0.0"));
	let reasons: Vec<(&str, bool, bool)> = skipped
		.iter()
		.map(|skip| {
			(
				skip.source.as_str(),
				skip.missing,
				skip.reason.contains("not signed") || skip.reason.contains("not trusted"),
			)
		})
		.collect();
	let missing = url("1.2.0");
	let resigned = url("1.1.0");
	assert_eq!(
		reasons,
		[(missing.as_str(), true, false), (resigned.as_str(), false, true)]
	);
	Ok(())
}
