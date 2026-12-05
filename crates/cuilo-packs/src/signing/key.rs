//! ML-DSA-87 keys: public keys as text and the key ids made from them, and secret keys, kept on disk encrypted with a
//! password.

use std::fmt;

use argon2::{Algorithm, Argon2, Params, Version};
use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use aws_lc_rs::signature::{KeyPair as _, ML_DSA_87, ML_DSA_87_SIGNING, PqdsaKeyPair, UnparsedPublicKey};
use cuilo_core::model::Digest;

use super::Signature;
use super::base64;

/// What a public key's text starts with, naming its algorithm.
const KEY_PREFIX: &str = "ml-dsa-87:";

/// The bytes of an ML-DSA-87 public key.
const PUBLIC_KEY_LEN: usize = 2592;

/// The bytes of an ML-DSA-87 signature.
pub(super) const SIGNATURE_LEN: usize = 4627;

/// The bytes of the seed an ML-DSA-87 key pair is made from.
const SEED_LEN: usize = 32;

/// What `openssl` expects before an ML-DSA-87 public key: a `SubjectPublicKeyInfo` with the algorithm's OID.
const SPKI_PREFIX: [u8; 22] = [
	0x30, 0x82, 0x0a, 0x32, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x13, 0x03, 0x82,
	0x0a, 0x21, 0x00,
];

/// The first line of a secret key file.
const SECRET_HEADER: &str = "cuilo secret key 1";

/// How a secret key file's password becomes the key that encrypts the seed: Argon2id with RFC 9106's second
/// recommended settings, 64 MiB, 3 passes and 4 lanes.
const KDF: &str = "argon2id m=65536 t=3 p=4";

/// The bytes of the salt for the password.
const SALT_LEN: usize = 16;

/// How long a key id is: the SHA-256 of the key's text, in hex.
pub const KEY_ID_LEN: usize = 64;

/// An ML-DSA-87 public key.
#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey(Vec<u8>);

impl PublicKey {
	/// Reads `ml-dsa-87:` and the key in base64, as a `.pub` file holds it.
	#[must_use]
	pub fn parse(text: &str) -> Option<Self> {
		let bytes = base64::decode(text.trim().strip_prefix(KEY_PREFIX)?)?;
		(bytes.len() == PUBLIC_KEY_LEN).then_some(Self(bytes))
	}

	/// Its text: `ml-dsa-87:` and the key in base64.
	#[must_use]
	pub fn to_text(&self) -> String {
		format!("{KEY_PREFIX}{}", base64::encode(&self.0))
	}

	/// Its key id: the SHA-256 of its text, 64 lowercase hex digits.
	#[must_use]
	pub fn id(&self) -> String {
		Digest::of(self.to_text().as_bytes()).hex()
	}

	/// The key as a PEM `PUBLIC KEY`, which `openssl` 3.5 and later reads.
	#[must_use]
	pub fn to_pem(&self) -> String {
		let mut der = SPKI_PREFIX.to_vec();
		der.extend_from_slice(&self.0);
		let encoded = base64::encode(&der);
		let mut pem = String::from("-----BEGIN PUBLIC KEY-----\n");
		for line in encoded.as_bytes().chunks(64) {
			pem.push_str(&String::from_utf8_lossy(line));
			pem.push('\n');
		}
		pem.push_str("-----END PUBLIC KEY-----\n");
		pem
	}

	/// Whether `signature` is this key's ML-DSA-87 signature of `message`.
	pub(super) fn verifies(&self, message: &[u8], signature: &[u8]) -> bool {
		UnparsedPublicKey::new(&ML_DSA_87, &self.0)
			.verify(message, signature)
			.is_ok()
	}
}

impl fmt::Debug for PublicKey {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "PublicKey({})", self.id())
	}
}

/// Whether `text` is a key id: 64 hex digits.
#[must_use]
pub fn is_key_id(text: &str) -> bool {
	text.len() == KEY_ID_LEN && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Why a secret key could not be made, read or opened.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
	/// The file is not a secret key file cuilo writes.
	#[error("it is not a cuilo secret key: {0}")]
	Format(String),
	/// The password does not open it.
	#[error("the password does not open it")]
	Password,
	/// The system's cryptography failed.
	#[error("{0} failed")]
	Crypto(&'static str),
}

/// An ML-DSA-87 key pair, which signs.
pub struct SigningKey {
	pair: PqdsaKeyPair,
	seed: [u8; SEED_LEN],
	public: PublicKey,
}

impl SigningKey {
	/// A new key pair from the system's random source.
	pub fn generate() -> Result<Self, KeyError> {
		let mut seed = [0_u8; SEED_LEN];
		aws_lc_rs::rand::fill(&mut seed).map_err(|_| KeyError::Crypto("drawing random bytes"))?;
		Self::from_seed(seed)
	}

	/// The key pair `seed` makes.
	pub(crate) fn from_seed(seed: [u8; SEED_LEN]) -> Result<Self, KeyError> {
		let pair =
			PqdsaKeyPair::from_seed(&ML_DSA_87_SIGNING, &seed).map_err(|_| KeyError::Crypto("making the key pair"))?;
		let public = PublicKey(pair.public_key().as_ref().to_vec());
		Ok(Self { pair, seed, public })
	}

	/// Its public key.
	#[must_use]
	pub fn public(&self) -> &PublicKey {
		&self.public
	}

	/// Signs `content` with `comment`, one line that the signature covers too.
	pub fn sign(&self, comment: &str, content: &[u8]) -> Result<Signature, KeyError> {
		let mut bytes = vec![0_u8; SIGNATURE_LEN];
		let signed = Signature::signed_bytes(&self.public, comment, content)
			.ok_or_else(|| KeyError::Format(format!("the comment `{}` is not one line", comment.escape_debug())))?;
		self
			.pair
			.sign(&signed, &mut bytes)
			.map_err(|_| KeyError::Crypto("signing"))?;
		Ok(Signature::new(self.public.clone(), comment.to_owned(), bytes))
	}

	/// The secret key file: the seed encrypted with AES-256-GCM under a key that Argon2id derives from `password`.
	pub fn encrypt(&self, password: &str) -> Result<String, KeyError> {
		let mut salt = [0_u8; SALT_LEN];
		let mut nonce = [0_u8; NONCE_LEN];
		aws_lc_rs::rand::fill(&mut salt).map_err(|_| KeyError::Crypto("drawing random bytes"))?;
		aws_lc_rs::rand::fill(&mut nonce).map_err(|_| KeyError::Crypto("drawing random bytes"))?;
		let header = format!(
			"{SECRET_HEADER}\nkey {}\nkdf {KDF}\nsalt {}\nnonce {}\n",
			self.public.to_text(),
			base64::encode(&salt),
			base64::encode(&nonce)
		);
		let cipher = cipher(password, &salt)?;
		let mut sealed = self.seed.to_vec();
		cipher
			.seal_in_place_append_tag(
				Nonce::assume_unique_for_key(nonce),
				Aad::from(header.as_bytes()),
				&mut sealed,
			)
			.map_err(|_| KeyError::Crypto("encrypting"))?;
		Ok(format!("{header}seed {}\n", base64::encode(&sealed)))
	}

	/// Opens the secret key file `text` with `password`; line breaks may be `\r\n`, and blank lines may follow, as a
	/// copy through a CI secret or an editor can leave them.
	pub fn decrypt(text: &str, password: &str) -> Result<Self, KeyError> {
		let format = |why: String| KeyError::Format(why);
		let lines: Vec<&str> = text.trim_end().lines().collect();
		let &[header, key_line, kdf_line, salt_line, nonce_line, seed_line] = lines.as_slice() else {
			return Err(format("it does not have the six lines cuilo writes".to_owned()));
		};
		if header != SECRET_HEADER {
			return Err(format(format!("its first line is not `{SECRET_HEADER}`")));
		}
		let value = |line: &'_ str, name: &str| {
			line
				.strip_prefix(name)
				.and_then(|rest| rest.strip_prefix(' '))
				.map(str::to_owned)
				.ok_or_else(|| format(format!("expected the line `{name} …`")))
		};
		let kdf = value(kdf_line, "kdf")?;
		if kdf != KDF {
			return Err(format(format!("it uses `{kdf}`, not `{KDF}`")));
		}
		let public = PublicKey::parse(&value(key_line, "key")?)
			.ok_or_else(|| format("`key` is not an ML-DSA-87 public key".to_owned()))?;
		let salt = base64::decode(&value(salt_line, "salt")?)
			.filter(|salt| salt.len() == SALT_LEN)
			.ok_or_else(|| format("`salt` is not 16 bytes in base64".to_owned()))?;
		let nonce: [u8; NONCE_LEN] = base64::decode(&value(nonce_line, "nonce")?)
			.and_then(|nonce| nonce.try_into().ok())
			.ok_or_else(|| format("`nonce` is not 12 bytes in base64".to_owned()))?;
		let mut sealed =
			base64::decode(&value(seed_line, "seed")?).ok_or_else(|| format("`seed` is not base64".to_owned()))?;
		let aad = [header, key_line, kdf_line, salt_line, nonce_line]
			.iter()
			.fold(String::new(), |mut aad, line| {
				aad.push_str(line);
				aad.push('\n');
				aad
			});
		let seed: Result<[u8; SEED_LEN], _> = cipher(password, &salt)?
			.open_in_place(
				Nonce::assume_unique_for_key(nonce),
				Aad::from(aad.as_bytes()),
				&mut sealed,
			)
			.map_err(|_| KeyError::Password)?
			.try_into();
		sealed.fill(0);
		let key = Self::from_seed(seed.map_err(|_| format("`seed` is not 32 bytes".to_owned()))?)?;
		if key.public != public {
			return Err(format(
				"its seed does not make the public key on its `key` line".to_owned(),
			));
		}
		Ok(key)
	}
}

impl Drop for SigningKey {
	fn drop(&mut self) {
		self.seed.fill(0);
		std::hint::black_box(&self.seed);
	}
}

impl fmt::Debug for SigningKey {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "SigningKey({})", self.public.id())
	}
}

/// AES-256-GCM under the key Argon2id derives from `password` and `salt`.
fn cipher(password: &str, salt: &[u8]) -> Result<LessSafeKey, KeyError> {
	let params = Params::new(65536, 3, 4, Some(32)).map_err(|_| KeyError::Crypto("setting up Argon2id"))?;
	let mut key = [0_u8; 32];
	Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
		.hash_password_into(password.as_bytes(), salt, &mut key)
		.map_err(|_| KeyError::Crypto("deriving the key from the password"))?;
	let unbound = UnboundKey::new(&AES_256_GCM, &key).map_err(|_| KeyError::Crypto("setting up AES-256-GCM"));
	key.fill(0);
	std::hint::black_box(&key);
	Ok(LessSafeKey::new(unbound?))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_key_should_round_trip_through_its_text_and_name_itself_by_the_hash_of_it() {
		let key = SigningKey::from_seed([7; SEED_LEN]).unwrap();
		let text = key.public().to_text();

		assert!(text.starts_with("ml-dsa-87:"));
		assert_eq!(PublicKey::parse(&text).as_ref(), Some(key.public()));
		assert_eq!(key.public().id(), Digest::of(text.as_bytes()).hex());
		assert!(is_key_id(&key.public().id()));
		assert_eq!(PublicKey::parse(&text[..text.len() - 4]), None);
		assert_eq!(PublicKey::parse(&text.replace("ml-dsa-87:", "ml-dsa-65:")), None);
	}

	#[test]
	fn a_secret_key_file_should_open_with_its_password_only() {
		let key = SigningKey::generate().unwrap();

		let file = key.encrypt("s3cret").unwrap();
		let opened = SigningKey::decrypt(&file, "s3cret").unwrap();
		let wrong = SigningKey::decrypt(&file, "other").unwrap_err();

		assert_eq!(opened.public(), key.public());
		assert!(matches!(wrong, KeyError::Password));
		let copied = format!("{}\n\n", file.replace('\n', "\r\n"));
		assert_eq!(SigningKey::decrypt(&copied, "s3cret").unwrap().public(), key.public());
		assert!(file.starts_with("cuilo secret key 1\nkey ml-dsa-87:"), "{file}");
		assert!(!file.contains("s3cret"));
	}

	#[test]
	fn a_secret_key_file_with_any_line_changed_should_not_open() {
		let key = SigningKey::generate().unwrap();
		let file = key.encrypt("s3cret").unwrap();
		let other = SigningKey::generate().unwrap().public().to_text();

		let swapped_key = file.replace(&key.public().to_text(), &other);
		let weaker = file.replace("t=3", "t=1");

		assert!(matches!(
			SigningKey::decrypt(&swapped_key, "s3cret"),
			Err(KeyError::Password)
		));
		assert!(matches!(
			SigningKey::decrypt(&weaker, "s3cret"),
			Err(KeyError::Format(_))
		));
		assert!(matches!(
			SigningKey::decrypt("garbage", "s3cret"),
			Err(KeyError::Format(_))
		));
	}

	#[test]
	fn to_pem_should_wrap_the_key_in_a_subject_public_key_info() {
		let key = SigningKey::from_seed([7; SEED_LEN]).unwrap();
		let pem = key.public().to_pem();
		let body: String = pem.lines().filter(|line| !line.starts_with("-----")).collect();
		let der = base64::decode(&body).unwrap();

		assert!(pem.starts_with("-----BEGIN PUBLIC KEY-----\n"));
		assert_eq!(der.len(), SPKI_PREFIX.len() + PUBLIC_KEY_LEN);
		assert_eq!(&der[SPKI_PREFIX.len()..], key.public().0.as_slice());
	}
}
