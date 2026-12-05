//! Signed packs: which keys to trust, which are revoked, and whether to require a signature. Keys are ML-DSA-87 and
//! go by their key id, the SHA-256 of the public key; a signature carries the public key that made it.

mod base64;
mod key;
mod signature;

use std::collections::{BTreeMap, BTreeSet};

use cuilo_core::Pack;
use cuilo_core::pack::SIGNATURE_FILE;
use cuilo_core::workspace::SigningConfig;

pub use key::{KEY_ID_LEN, KeyError, PublicKey, SigningKey, is_key_id};
pub use signature::{MAX_SIGNATURE_BYTES, Signature};

use crate::{Revocations, SourceError};

/// Trusted keys and revocations from the user config.
#[derive(Clone, Debug, Default)]
pub struct Trust {
	/// Each trusted key id with its name in the config, or what lists it, such as a team policy.
	keys: BTreeMap<String, String>,
	/// Keys trusted for one pack each, as the community directory pins them: by pack name, the key id.
	listed: BTreeMap<String, String>,
	/// `signing.revoked` in the user config.
	revoked: BTreeSet<String>,
	/// The key ids the cuilo project revokes.
	revocations: Revocations,
	require: bool,
}

impl Trust {
	/// Trust from the user config's `signing` table plus the built-in revocation list.
	pub fn new(config: &SigningConfig) -> Result<Self, SourceError> {
		let mut keys = BTreeMap::new();
		for (name, id) in &config.keys {
			let id = key_id(id).ok_or_else(|| {
				SourceError::Signature(format!(
					"`signing.keys.{name}` is `{}`, not a key id: the 64 hex digits `cuilo pack keygen` prints",
					id.escape_debug()
				))
			})?;
			keys.entry(id).or_insert_with(|| name.clone());
		}
		let revoked = config
			.revoked
			.iter()
			.map(|id| {
				key_id(id).ok_or_else(|| {
					SourceError::Signature(format!(
						"`signing.revoked` lists `{}`, which is not a key id of 64 hex digits",
						id.escape_debug()
					))
				})
			})
			.collect::<Result<_, _>>()?;
		Ok(Self {
			keys,
			listed: BTreeMap::new(),
			revoked,
			revocations: Revocations::built_in(),
			require: config.require,
		})
	}

	/// Also refuses the keys `revocations` revokes, such as the list the cuilo project publishes, instead of only the
	/// one built into cuilo.
	#[must_use]
	pub fn revocations(mut self, revocations: Revocations) -> Self {
		self.revocations = revocations;
		self
	}

	/// The same trust, reading the published revocation list only from the cache: nothing downloads.
	#[must_use]
	pub fn offline(mut self) -> Self {
		self.revocations = self.revocations.offline();
		self
	}

	/// Also trusts the key with the id `key` for the pack named `name` only, as a community directory listing pins it;
	/// for that pack it counts as a trusted key, also when the user config requires signatures.
	pub fn listed(mut self, name: &str, key: &str) -> Result<Self, SourceError> {
		let id = key_id(key).ok_or_else(|| {
			SourceError::Signature(format!(
				"the directory lists pack `{name}` with `{}`, which is not a key id",
				key.escape_debug()
			))
		})?;
		self.listed.insert(name.to_owned(), id);
		Ok(self)
	}

	/// Whether the key with the id `key` is trusted for any pack: in the user config or a team policy.
	#[must_use]
	pub fn knows(&self, key: &str) -> bool {
		key_id(key).is_some_and(|id| self.keys.contains_key(&id))
	}

	/// Requires a valid signature by a trusted key on every pack.
	#[must_use]
	pub fn requiring(mut self) -> Self {
		self.require = true;
		self
	}

	/// Also trusts the key with the id `key`, which `label`, such as a team policy, lists.
	pub fn trusting(mut self, label: &str, key: &str) -> Result<Self, SourceError> {
		let id = key_id(key).ok_or_else(|| {
			SourceError::Signature(format!("{label} lists `{}`, which is not a key id", key.escape_debug()))
		})?;
		self.keys.entry(id).or_insert_with(|| label.to_owned());
		Ok(self)
	}

	/// Checks `pack`'s signature, recording the id of a trusted signer; bad or revoked signatures are always refused,
	/// unsigned or untrusted ones only when signatures are required.
	pub fn verify(&self, pack: Pack) -> Result<Pack, SourceError> {
		let name = pack.manifest().name.to_string();
		let Some(text) = pack.signature() else {
			return if self.require {
				Err(SourceError::Signature(format!(
					"pack `{name}` is not signed, and your user config requires signed packs"
				)))
			} else {
				Ok(pack)
			};
		};
		let refuse = |reason: String| SourceError::Signature(format!("pack `{name}`: {reason}"));
		let signature =
			Signature::parse(text).ok_or_else(|| refuse(format!("`{SIGNATURE_FILE}` is not a cuilo signature")))?;
		let id = signature.key_id();
		if self.revoked.contains(&id) || self.revocations.revokes(&id) {
			return Err(refuse(format!("signed by key {id}, which is revoked")));
		}
		let trusted = self.keys.contains_key(&id) || self.listed.get(name.as_str()) == Some(&id);
		if !trusted {
			return if self.require {
				Err(refuse(format!(
					"signed by key {id}, which you have not trusted; add it to `signing.keys` in your user config"
				)))
			} else {
				Ok(pack)
			};
		}
		if signature.comment() != pack.signed_comment() || !signature.verifies(b"") {
			return Err(refuse(format!("the signature by key {id} does not match its files")));
		}
		Ok(pack.with_signer(id))
	}
}

/// The id of the key that `pack`'s signature names, whether or not that key is trusted.
pub(crate) fn signature_key(pack: &Pack) -> Option<String> {
	Some(Signature::parse(pack.signature()?)?.key_id())
}

/// `text`, trimmed and in lowercase, when it is a key id.
fn key_id(text: &str) -> Option<String> {
	let text = text.trim();
	is_key_id(text).then(|| text.to_ascii_lowercase())
}

#[cfg(test)]
pub(crate) mod tests {
	use std::sync::LazyLock;

	use super::*;

	/// A key every run makes alike, which signs the test packs.
	pub(crate) static TRUSTED: LazyLock<TestKey> = LazyLock::new(|| TestKey::from_seed(1));
	/// The id of [`TRUSTED`].
	pub(crate) static TRUSTED_KEY: LazyLock<String> = LazyLock::new(|| TRUSTED.id());
	/// [`TRUSTED`]'s signature of the test pack, `atom.ts` holding `x\n`.
	pub(crate) static TRUSTED_SIG: LazyLock<String> = LazyLock::new(|| TRUSTED.signature(&pack("x\n", None)));
	/// The same pack, signed by a key no test trusts.
	pub(crate) static OTHER_SIG: LazyLock<String> = LazyLock::new(|| TestKey::from_seed(2).signature(&pack("x\n", None)));

	/// A key pair for tests, which signs packs the way `cuilo pack build --sign` does.
	pub(crate) struct TestKey(SigningKey);

	impl TestKey {
		pub(crate) fn new() -> Self {
			Self(SigningKey::generate().unwrap())
		}

		/// The key `seed`, repeated, makes.
		pub(crate) fn from_seed(seed: u8) -> Self {
			Self(SigningKey::from_seed([seed; 32]).unwrap())
		}

		/// Its key id.
		pub(crate) fn id(&self) -> String {
			self.0.public().id()
		}

		/// Its signature of `text` with `comment`, as a signature file.
		pub(crate) fn sign_text(&self, comment: &str, text: &[u8]) -> String {
			self.0.sign(comment, text).unwrap().to_text()
		}

		/// Its signature of `pack`, as `pack build --sign` writes it.
		pub(crate) fn signature(&self, pack: &Pack) -> String {
			self.sign_text(&pack.signed_comment(), b"")
		}

		/// Trust in this key alone, without requiring signatures.
		pub(crate) fn trust(&self) -> Trust {
			Trust::new(&SigningConfig {
				require: false,
				keys: BTreeMap::from([("test".to_owned(), self.id())]),
				revoked: Vec::new(),
				attestations: false,
			})
			.unwrap()
		}

		/// `files`, a pack whose paths start with `prefix`, with a `pack.sig` by this key added.
		pub(crate) fn sign(&self, prefix: &str, files: &[(String, String)]) -> Vec<(String, String)> {
			let inside: BTreeMap<String, Vec<u8>> = files
				.iter()
				.filter_map(|(path, text)| Some((path.strip_prefix(prefix)?.to_owned(), text.clone().into_bytes())))
				.collect();
			let signature = self.signature(&Pack::from_files(inside).unwrap());
			let mut signed = files.to_vec();
			signed.push((format!("{prefix}{SIGNATURE_FILE}"), signature));
			signed
		}
	}

	const PACK: &str = "schema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\n";
	const PIECE: &str = "schema_version = 1\nname = \"atom\"\ntarget = \"src\"\n";

	/// The test pack, with `atom` as its one template and `signature`.
	pub(crate) fn pack(atom: &str, signature: Option<&str>) -> Pack {
		let mut files = BTreeMap::from([
			("pack.toml".to_owned(), PACK.as_bytes().to_vec()),
			("pieces/atom/piece.toml".to_owned(), PIECE.as_bytes().to_vec()),
			("pieces/atom/files/atom.ts".to_owned(), atom.as_bytes().to_vec()),
		]);
		if let Some(signature) = signature {
			files.insert(SIGNATURE_FILE.to_owned(), signature.as_bytes().to_vec());
		}
		Pack::from_files(files).unwrap()
	}

	fn trust(require: bool, revoked: &[&str]) -> Trust {
		Trust::new(&SigningConfig {
			require,
			keys: BTreeMap::from([("acme".to_owned(), TRUSTED_KEY.clone())]),
			revoked: revoked.iter().map(|id| (*id).to_owned()).collect(),
			attestations: false,
		})
		.unwrap()
	}

	#[test]
	fn verify_should_record_the_id_of_a_valid_signature() {
		let pack = trust(true, &[]).verify(pack("x\n", Some(&TRUSTED_SIG))).unwrap();

		assert_eq!(pack.signer(), Some(TRUSTED_KEY.as_str()));
		assert_eq!(TRUSTED_KEY.len(), 64);
	}

	#[test]
	fn a_key_id_should_be_trusted_in_either_case() {
		let config = SigningConfig {
			keys: BTreeMap::from([("acme".to_owned(), TRUSTED_KEY.to_ascii_uppercase())]),
			..SigningConfig::default()
		};

		let pack = Trust::new(&config)
			.unwrap()
			.verify(pack("x\n", Some(&TRUSTED_SIG)))
			.unwrap();

		assert_eq!(pack.signer(), Some(TRUSTED_KEY.as_str()));
	}

	#[test]
	fn the_signature_should_not_change_the_digest() {
		assert_eq!(pack("x\n", Some(&TRUSTED_SIG)).digest(), pack("x\n", None).digest());
	}

	#[test]
	fn verify_should_refuse_a_signature_for_other_files() {
		let error = trust(false, &[])
			.verify(pack("tampered\n", Some(&TRUSTED_SIG)))
			.unwrap_err();

		assert!(error.to_string().contains("does not match"), "{error}");
	}

	#[test]
	fn verify_should_refuse_a_signature_with_another_comment() {
		let signature = TRUSTED.sign_text("cuilo pack acme-ui 9.9.9 sha256:0", b"");

		let error = trust(false, &[]).verify(pack("x\n", Some(&signature))).unwrap_err();

		assert!(error.to_string().contains("does not match"), "{error}");
	}

	/// A pack signed by `key`.
	fn signed_by(key: &TestKey) -> Pack {
		pack("x\n", Some(&key.signature(&pack("x\n", None))))
	}

	#[test]
	fn verify_should_refuse_a_key_the_built_in_list_revokes() {
		let key = TestKey::new();
		let built_in = crate::revocations::List {
			serial: 1,
			keys: BTreeSet::from([key.id()]),
		};

		let error = key
			.trust()
			.revocations(Revocations::built_in().with_built_in(built_in))
			.verify(signed_by(&key))
			.unwrap_err();

		assert_eq!(
			error.to_string(),
			format!("pack `acme-ui`: signed by key {}, which is revoked", key.id())
		);
		assert!(key.trust().verify(signed_by(&key)).is_ok());
	}

	#[test]
	fn verify_should_refuse_a_key_the_published_list_revokes_fresh_or_cached() {
		use crate::revocations::tests::{ListKey, Served, URL};

		let key = TestKey::new();
		let release = ListKey::new();
		let served = std::sync::Arc::new(Served::default());
		served.serve(&release.list(2, &[&key.id()]));
		let cache = tempfile::tempdir().unwrap();
		let published =
			|fetch: std::sync::Arc<Served>| Revocations::new(URL, release.public(), Some(cache.path()), fetch).notify(|_| {});

		let unsigned = key
			.trust()
			.revocations(published(served.clone()))
			.verify(pack("x\n", None));
		let asked_for_unsigned = served.asked();
		let fresh = key
			.trust()
			.revocations(published(served.clone()))
			.verify(signed_by(&key));
		let cached = key
			.trust()
			.revocations(published(std::sync::Arc::new(Served::default())))
			.offline()
			.verify(signed_by(&key));

		assert!(unsigned.is_ok());
		assert_eq!(asked_for_unsigned, 0, "an unsigned pack needs no revocation list");
		assert!(fresh.unwrap_err().to_string().ends_with("which is revoked"));
		assert!(cached.unwrap_err().to_string().ends_with("which is revoked"));
		assert_eq!(served.asked(), 2);
	}

	#[test]
	fn verify_should_refuse_a_revoked_key_even_with_a_valid_signature() {
		let error = trust(false, &[&TRUSTED_KEY.to_ascii_uppercase()])
			.verify(pack("x\n", Some(&TRUSTED_SIG)))
			.unwrap_err();

		assert!(error.to_string().contains("revoked"), "{error}");
	}

	#[test]
	fn unsigned_and_untrusted_packs_should_load_unless_signatures_are_required() {
		let relaxed = trust(false, &[]);
		let strict = trust(true, &[]);

		assert_eq!(relaxed.verify(pack("x\n", None)).unwrap().signer(), None);
		assert_eq!(relaxed.verify(pack("x\n", Some(&OTHER_SIG))).unwrap().signer(), None);
		assert!(strict.verify(pack("x\n", None)).is_err());
		assert!(
			strict
				.verify(pack("x\n", Some(&OTHER_SIG)))
				.unwrap_err()
				.to_string()
				.contains("not trusted")
		);
	}

	#[test]
	fn verify_should_refuse_garbage_and_minisign_signatures() {
		let minisign = "untrusted comment: signature from minisign secret key\nRURoNVPtXUMWTwf60Z+FqIU8Kg2A247WnbQ67fKsJVTbt16ZSzT/wI2BqVqfgdY78u6apmBmwIjqJO+LXdRyGcjQFc/Kw4AV6wc=\n";

		assert!(trust(false, &[]).verify(pack("x\n", Some("not a signature"))).is_err());
		assert!(trust(false, &[]).verify(pack("x\n", Some(minisign))).is_err());
	}

	#[test]
	fn trust_should_reject_invalid_key_ids() {
		for config in [
			SigningConfig {
				keys: BTreeMap::from([("bad".to_owned(), "RWQnope".to_owned())]),
				..SigningConfig::default()
			},
			SigningConfig {
				revoked: vec!["F7C5EF0A9B1D2E3C".to_owned()],
				..SigningConfig::default()
			},
		] {
			assert!(matches!(Trust::new(&config), Err(SourceError::Signature(_))));
		}
	}
}
