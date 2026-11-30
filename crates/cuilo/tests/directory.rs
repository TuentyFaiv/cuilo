//! Black-box tests for the community directory from a project: `pack search` reads its index, and `pack add` and
//! `add --from` load a listed pack at the tier asked for, pinned to the listed key, later commands keep verifying it
//! with that key, and `packs.reviewed_only` holds every command to the Reviewed tier. The index and the revocation list
//! are local files, the pack is already in cuilo's cache, and `CUILO_TEST_REVOCATIONS_OFFLINE` keeps the official
//! revocation list from downloading, so nothing downloads.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use cuilo_core::directory::{Index, IndexedPack, Listing, Tier};
use cuilo_core::{Pack, brand};
use cuilo_packs::revocations::{Day, RELEASE_KEY, TEST_OFFLINE_VAR, cache_file_name, official_location};
use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::contains;

type TestResult = Result<(), Box<dyn Error>>;

const TARBALL: &str = "https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz";

/// A Svelte project, a signed `acme-ui` 1.0.0 in its cuilo cache, an index listing it as `acme/acme-ui`, and a
/// revocation list signed by a key of its own, which revokes nothing at first.
struct Listed {
	dir: tempfile::TempDir,
	key: String,
	revocations: minisign::KeyPair,
}

impl Listed {
	/// The project, with `acme/acme-ui` listed at `tier` and `policy` as its team policy, if any.
	fn new(tier: Tier, policy: Option<&str>) -> Result<Self, Box<dyn Error>> {
		let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
		fs::write(
			dir.path().join("package.json"),
			r#"{"devDependencies": {"svelte": "5", "@sveltejs/kit": "2", "typescript": "6"}}"#,
		)?;
		if let Some(policy) = policy {
			fs::write(dir.path().join("cuilo.policy.toml"), policy)?;
		}
		let pair = minisign::KeyPair::generate_unencrypted_keypair()?;
		let key = pair.pk.to_base64();
		let files = BTreeMap::from([
			(
				"pack.toml".to_owned(),
				b"schema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\ndescription = \"Cards.\"\nkinds = [\"ui\"]\nlicense = \"MIT\"\n\n[permissions]\nwrite = [\"src/**\"]\n".to_vec(),
			),
			(
				"pieces/card/piece.toml".to_owned(),
				b"schema_version = 1\nname = \"card\"\ndescription = \"A card.\"\ntarget = \"src/lib/cards\"\n\n[inputs.name]\ntype = \"string\"\nexample = \"UserCard\"\n\n[[variants]]\nname = \"svelte\"\nwhen = { framework = \"svelte\" }\n".to_vec(),
			),
			(
				"pieces/card/files/svelte/user-card.svelte".to_owned(),
				b"<div class=\"user-card\"></div>\n".to_vec(),
			),
		]);
		let pack = Pack::from_files(files.clone())?;
		let message = pack.signed_message();
		let signature = minisign::sign(
			Some(&pair.pk),
			&pair.sk,
			message.as_bytes(),
			Some(message.trim_end()),
			None,
		)?
		.into_string();
		let cached = dir.path().join(".home/cache/packs").join(pack.digest().hex());
		for (path, bytes) in files
			.iter()
			.chain([(&"pack.minisig".to_owned(), &signature.clone().into_bytes())])
		{
			let file = cached.join(path);
			fs::create_dir_all(file.parent().ok_or("no parent")?)?;
			fs::write(file, bytes)?;
		}
		let listing = Listing::parse(
			"listings/acme/acme-ui.toml",
			&format!(
				"schema_version = 1\nnamespace = \"acme\"\nname = \"acme-ui\"\ndescription = \"Cards for Svelte.\"\nlicense = \"MIT\"\nmaintainers = [\"acme\"]\nsigner = \"{key}\"\n\n[source]\ngithub = \"acme/packs\"\n"
			),
		)?;
		let id = cuilo_packs::signer_id(&key).ok_or("no key id")?;
		let entry = IndexedPack::new(&listing, tier, &id, &[(pack, TARBALL.to_owned())])?;
		let listed = Self {
			dir,
			key,
			revocations: minisign::KeyPair::generate_unencrypted_keypair()?,
		};
		listed.publish_revocations(1, &[])?;
		fs::write(
			listed.index(),
			Index::new("TuentyFaiv/cuilo-directory", None, vec![entry]).to_json(),
		)?;
		Ok(listed)
	}

	fn index(&self) -> PathBuf {
		self.dir.path().join(".home/index.json")
	}

	/// The revocation list that `CUILO_REVOCATIONS_URL` names.
	fn revocation_list(&self) -> PathBuf {
		self.dir.path().join(".home/revoked-keys.txt")
	}

	/// Publishes the revocation list `serial`, revoking `ids`, signed today as the revocations workflow signs it.
	fn publish_revocations(&self, serial: u64, ids: &[&str]) -> TestResult {
		let text = format!("serial {serial}\n{}\n", ids.join("\n"));
		let signature = minisign::sign(
			Some(&self.revocations.pk),
			&self.revocations.sk,
			text.as_bytes(),
			Some(&format!("cuilo revoked-keys {serial} {}", Day::today())),
			None,
		)?
		.into_string();
		fs::write(self.revocation_list(), &text)?;
		fs::write(self.dir.path().join(".home/revoked-keys.txt.minisig"), signature)?;
		Ok(())
	}

	/// The cache file of the revocation list that `CUILO_REVOCATIONS_URL` names.
	fn revocation_cache(&self) -> PathBuf {
		self.root().join(".home/cache").join(cache_file_name(
			&self.revocation_list().to_string_lossy(),
			&self.revocations.pk.to_base64(),
		))
	}

	/// The cache file of the official revocation list, which cuilo writes only when it tries to download that list.
	fn official_revocation_cache(&self) -> PathBuf {
		self
			.root()
			.join(".home/cache")
			.join(cache_file_name(&official_location(), RELEASE_KEY))
	}

	/// Leaves the revocation list unreachable, with the copy cuilo keeps of it downloaded 8 days ago.
	fn revocations_unreachable_for_8_days(&self) -> TestResult {
		let text = fs::read_to_string(self.revocation_list())?;
		let signature = fs::read_to_string(self.dir.path().join(".home/revoked-keys.txt.minisig"))?;
		let now = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)?
			.as_secs();
		let eight_days_ago = now - 8 * 24 * 60 * 60;
		fs::write(
			self.revocation_cache(),
			serde_json::json!({
				"checked_at": eight_days_ago,
				"first_checked_at": eight_days_ago,
				"fetched_at": eight_days_ago,
				"list": text,
				"signature": signature,
			})
			.to_string(),
		)?;
		fs::remove_file(self.revocation_list())?;
		Ok(())
	}

	/// The warning about the revocation list, unreachable for 8 days.
	fn not_refreshed_for_8_days(&self) -> String {
		let list = self.revocation_list();
		format!(
			"cuilo last downloaded the list of revoked signing keys from {} 8 days ago and could not refresh it since (the last try: could not read `{}`",
			list.display(),
			list.display()
		)
	}

	/// The key id of the key that signs the pack.
	fn key_id(&self) -> Result<String, Box<dyn Error>> {
		Ok(cuilo_packs::signer_id(&self.key).ok_or("no key id")?)
	}

	fn root(&self) -> &Path {
		self.dir.path()
	}

	fn cuilo(&self) -> Result<Command, Box<dyn Error>> {
		let mut command = Command::cargo_bin(brand::BINARY_NAME)?;
		command
			.current_dir(self.root())
			.env("CUILO_CONFIG_DIR", self.root().join(".home/config"))
			.env("CUILO_CACHE_DIR", self.root().join(".home/cache"))
			.env(TEST_OFFLINE_VAR, "1")
			.env("CUILO_DIRECTORY_URL", self.index())
			.env("CUILO_REVOCATIONS_URL", self.revocation_list())
			.env("CUILO_REVOCATIONS_KEY", self.revocations.pk.to_base64())
			.env("CUILO_UPDATES", "off")
			.env("NO_COLOR", "1")
			.env_remove("LC_ALL")
			.env_remove("LC_MESSAGES")
			.env_remove("LANG");
		Ok(command)
	}
}

#[test]
fn pack_search_should_list_matching_packs_with_their_tier_and_command() -> TestResult {
	let listed = Listed::new(Tier::Signed, None)?;

	listed.cuilo()?.args(["pack", "search", "svelte", "CARD"]).assert().success().stdout(
		contains("acme/acme-ui 1.0.0  Signed, not reviewed\n  Cards for Svelte.\n  pieces: card · stacks: svelte · MIT\n  cuilo pack add acme/acme-ui --tier signed\n"),
	);
	listed
		.cuilo()?
		.args(["pack", "search", "vue"])
		.assert()
		.success()
		.stdout("No pack in the directory matches `vue`.\n");
	listed
		.cuilo()?
		.args(["pack", "search", "--tier", "reviewed"])
		.assert()
		.success()
		.stdout("No pack in the directory matches.\n");
	let output = listed.cuilo()?.args(["--json", "pack", "search", "acme"]).output()?;
	let found: serde_json::Value = serde_json::from_slice(&output.stdout)?;
	assert_eq!(found[0]["id"], "acme/acme-ui");
	assert_eq!(found[0]["tier"], "signed");
	assert_eq!(found[0]["pieces"][0], "card");
	Ok(())
}

#[test]
fn pack_add_should_load_a_reviewed_pack_pinned_to_its_listed_key() -> TestResult {
	let listed = Listed::new(Tier::Reviewed, None)?;

	listed
		.cuilo()?
		.args(["pack", "add", "acme/acme-ui"])
		.assert()
		.success()
		.stdout(
			contains("Loaded acme-ui 1.0.0 from the pack directory's `acme/acme-ui`, Reviewed (signed by key ")
				.and(contains(format!("  source: {TARBALL}\n"))),
		);
	let output = listed
		.cuilo()?
		.args(["--json", "pack", "add", "acme/acme-ui@1.0.0"])
		.output()?;
	let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
	assert_eq!(report["listing"]["tier"], "reviewed");
	assert_eq!(report["signer"], listed.key.as_str());
	assert_eq!(report["source"], TARBALL);
	Ok(())
}

#[test]
fn a_signed_pack_should_need_tier_signed_without_a_terminal() -> TestResult {
	let listed = Listed::new(Tier::Signed, None)?;

	listed.cuilo()?.args(["pack", "add", "acme/acme-ui"]).assert().failure().stderr(contains(
		"`acme/acme-ui` is Signed, not reviewed in the pack directory: it passed the directory's automatic checks, but no one reviewed it; pass `--tier signed`",
	));
	listed
		.cuilo()?
		.args(["pack", "add", "acme/acme-ui", "--tier", "signed"])
		.assert()
		.success()
		.stdout(contains("Signed, not reviewed (signed by key "));
	listed
		.cuilo()?
		.args(["pack", "add", "acme/nothing"])
		.assert()
		.failure()
		.stderr(contains(
			"the pack directory lists no `acme/nothing`; find packs with `cuilo pack search`",
		));
	Ok(())
}

#[test]
fn a_piece_added_from_the_directory_should_keep_verifying_with_its_listed_key() -> TestResult {
	let listed = Listed::new(Tier::Signed, None)?;

	listed
		.cuilo()?
		.args([
			"add",
			"acme-ui/card",
			"user-card",
			"--from",
			"acme/acme-ui",
			"--tier",
			"signed",
			"--yes",
		])
		.assert()
		.success();
	let lock = fs::read_to_string(listed.root().join("cuilo.lock"))?;
	listed.cuilo()?.args(["status"]).assert().success();
	listed
		.cuilo()?
		.args(["add", "acme-ui/card", "team-card", "--dry-run"])
		.assert()
		.success()
		.stdout(contains("team-card.svelte"));
	fs::write(
		listed.index(),
		Index::new("TuentyFaiv/cuilo-directory", None, Vec::new()).to_json(),
	)?;
	let delisted = listed
		.cuilo()?
		.args(["add", "acme-ui/card", "team-card", "--dry-run"])
		.assert()
		.failure();

	assert!(lock.contains(&format!("signer = \"{}\"", listed.key)), "{lock}");
	assert!(lock.contains(TARBALL), "{lock}");
	delisted.stderr(contains("this version is not signed by a trusted key"));
	Ok(())
}

#[test]
fn reviewed_only_should_hold_directory_packs_to_the_reviewed_tier() -> TestResult {
	let policy = "schema_version = 1\n[packs]\nreviewed_only = true\n";
	let signed = Listed::new(Tier::Signed, Some(policy))?;
	let reviewed = Listed::new(Tier::Reviewed, Some(policy))?;

	signed
		.cuilo()?
		.args(["pack", "add", "acme/acme-ui", "--tier", "signed"])
		.assert()
		.failure()
		.stderr(contains(
			"the team policy's `packs.reviewed_only` allows only Reviewed packs",
		));
	reviewed
		.cuilo()?
		.args(["pack", "add", "acme/acme-ui"])
		.assert()
		.success();
	reviewed
		.cuilo()?
		.args([
			"add",
			"acme-ui/card",
			"user-card",
			"--from",
			"acme/acme-ui",
			"--dry-run",
		])
		.assert()
		.success();
	Ok(())
}

#[test]
fn agents_should_get_only_reviewed_packs_over_mcp_unless_they_ask_for_signed_ones() -> TestResult {
	let listed = Listed::new(Tier::Signed, None)?;
	let call = |id: u32, arguments: &str| {
		format!(
			"{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"add_pack\",\"arguments\":{arguments}}}}}\n"
		)
	};
	let input = format!(
		"{{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"initialize\",\"params\":{{}}}}\n{}{}",
		call(1, r#"{"source":"acme/acme-ui"}"#),
		call(2, r#"{"source":"acme/acme-ui","tier":"signed"}"#)
	);

	let output = listed.cuilo()?.arg("mcp").write_stdin(input).output()?;

	let responses: Vec<serde_json::Value> = String::from_utf8(output.stdout)?
		.lines()
		.map(serde_json::from_str)
		.collect::<Result<_, _>>()?;
	assert_eq!(responses[1]["result"]["isError"], true);
	let refused = responses[1]["result"]["content"][0]["text"]
		.as_str()
		.unwrap_or_default();
	assert!(
		refused.contains("is Signed, not reviewed in the pack directory"),
		"{refused}"
	);
	assert_eq!(responses[2]["result"]["isError"], false);
	assert_eq!(responses[2]["result"]["structuredContent"]["listing"]["tier"], "signed");
	Ok(())
}

#[test]
fn a_key_the_published_revocation_list_revokes_should_be_refused() -> TestResult {
	let listed = Listed::new(Tier::Reviewed, None)?;
	let id = listed.key_id()?;
	listed.publish_revocations(2, &[&id])?;

	listed
		.cuilo()?
		.args(["pack", "add", "acme/acme-ui"])
		.assert()
		.failure()
		.stderr(contains(format!(
			"pack `acme-ui`: signed by key {id}, which is revoked"
		)));
	assert!(
		!listed.official_revocation_cache().exists(),
		"`{TEST_OFFLINE_VAR}` should keep cuilo from trying to download the official list"
	);
	Ok(())
}

#[test]
fn a_revocation_list_that_cannot_be_refreshed_for_a_week_should_warn_and_keep_loading() -> TestResult {
	let listed = Listed::new(Tier::Reviewed, None)?;
	listed.revocations_unreachable_for_8_days()?;

	listed
		.cuilo()?
		.args(["pack", "add", "acme/acme-ui"])
		.assert()
		.success()
		.stderr(
			contains(format!("warning: {}", listed.not_refreshed_for_8_days())).and(contains(
				"so a key revoked after that still verifies; it checks packs against that copy and the list built into it\n",
			)),
		);
	Ok(())
}

#[test]
fn revocation_warnings_should_reach_agents_as_notes_over_rpc_and_mcp() -> TestResult {
	let listed = Listed::new(Tier::Reviewed, None)?;
	listed.revocations_unreachable_for_8_days()?;
	let copy = fs::read(listed.revocation_cache())?;

	let rpc = listed
		.cuilo()?
		.arg("rpc")
		.write_stdin("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"pack.add\",\"params\":{\"source\":\"acme/acme-ui\"}}\n")
		.output()?;
	fs::write(listed.revocation_cache(), &copy)?;
	let mcp = listed
		.cuilo()?
		.arg("mcp")
		.write_stdin(
			"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"add_pack\",\"arguments\":{\"source\":\"acme/acme-ui\"}}}\n",
		)
		.output()?;

	for output in [&rpc, &mcp] {
		let stderr = String::from_utf8_lossy(&output.stderr);
		assert!(!stderr.contains("warning:"), "{stderr}");
	}
	let rpc: serde_json::Value = serde_json::from_slice(&rpc.stdout)?;
	let mcp: serde_json::Value = serde_json::from_slice(&mcp.stdout)?;
	assert_eq!(rpc["result"]["name"], "acme-ui", "{rpc}");
	assert_eq!(mcp["result"]["isError"], false, "{mcp}");
	for notes in [&rpc["result"]["notes"], &mcp["result"]["structuredContent"]["notes"]] {
		let note = notes[0]["message"].as_str().unwrap_or_default();
		assert!(note.starts_with(&listed.not_refreshed_for_8_days()), "{notes}");
		assert!(
			note.ends_with("it checks packs against that copy and the list built into it"),
			"{note}"
		);
	}
	let text: serde_json::Value = serde_json::from_str(mcp["result"]["content"][0]["text"].as_str().unwrap_or_default())?;
	assert_eq!(text["notes"], mcp["result"]["structuredContent"]["notes"], "{text}");
	Ok(())
}
