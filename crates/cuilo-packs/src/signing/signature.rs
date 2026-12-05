//! cuilo's signature files: an ML-DSA-87 signature with the public key that made it and a one-line comment it
//! covers.
//!
//! ```text
//! cuilo signature 1
//! key ml-dsa-87:<public key in base64>
//! comment <one line>
//! signature <signature in base64>
//! ```
//!
//! The key signs the first three lines, each with its line break, followed by the signed content. So `openssl`
//! 3.5 and later checks one too: `head -n 3 file.sig` and the content are the message, and the last line is the
//! signature.

use super::base64;
use super::key::{PublicKey, SIGNATURE_LEN};

/// The first line of a signature file.
const HEADER: &str = "cuilo signature 1";

/// The longest comment, in bytes.
const MAX_COMMENT: usize = 1024;

/// The largest signature file cuilo reads.
pub const MAX_SIGNATURE_BYTES: usize = 16 * 1024;

/// A signature file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
	key: PublicKey,
	comment: String,
	bytes: Vec<u8>,
}

impl Signature {
	pub(super) fn new(key: PublicKey, comment: String, bytes: Vec<u8>) -> Self {
		Self { key, comment, bytes }
	}

	/// Reads a signature file; `None` unless it is the four lines cuilo writes, whose line breaks may be `\r\n`, as a
	/// checkout on Windows can leave them.
	#[must_use]
	pub fn parse(text: &str) -> Option<Self> {
		if text.len() > MAX_SIGNATURE_BYTES {
			return None;
		}
		let mut lines = text.lines();
		if lines.next() != Some(HEADER) {
			return None;
		}
		let mut field = |name: &str| lines.next()?.strip_prefix(name)?.strip_prefix(' ');
		let key = PublicKey::parse(field("key")?)?;
		let comment = field("comment")?.to_owned();
		let bytes = base64::decode(field("signature")?)?;
		if lines.next().is_some() || !is_comment(&comment) || bytes.len() != SIGNATURE_LEN {
			return None;
		}
		Some(Self { key, comment, bytes })
	}

	/// The file's text.
	#[must_use]
	pub fn to_text(&self) -> String {
		format!(
			"{}signature {}\n",
			Self::header(&self.key, &self.comment),
			base64::encode(&self.bytes)
		)
	}

	/// The public key it names, which made it if it verifies.
	#[must_use]
	pub fn key(&self) -> &PublicKey {
		&self.key
	}

	/// The id of the key it names.
	#[must_use]
	pub fn key_id(&self) -> String {
		self.key.id()
	}

	/// The comment it covers.
	#[must_use]
	pub fn comment(&self) -> &str {
		&self.comment
	}

	/// Whether its key signed `content` with its comment.
	#[must_use]
	pub fn verifies(&self, content: &[u8]) -> bool {
		Self::signed_bytes(&self.key, &self.comment, content)
			.is_some_and(|message| self.key.verifies(&message, &self.bytes))
	}

	/// What `key` signs for `content` with `comment`; `None` when `comment` is not one line of text.
	pub(super) fn signed_bytes(key: &PublicKey, comment: &str, content: &[u8]) -> Option<Vec<u8>> {
		if !is_comment(comment) {
			return None;
		}
		let mut message = Self::header(key, comment).into_bytes();
		message.extend_from_slice(content);
		Some(message)
	}

	/// The three lines before the signature.
	fn header(key: &PublicKey, comment: &str) -> String {
		format!("{HEADER}\nkey {}\ncomment {comment}\n", key.to_text())
	}
}

/// Whether `comment` can be a comment: at most 1 KiB, without control characters.
fn is_comment(comment: &str) -> bool {
	comment.len() <= MAX_COMMENT && !comment.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
	use super::super::SigningKey;
	use super::*;

	fn key() -> SigningKey {
		SigningKey::from_seed([3; 32]).unwrap()
	}

	#[test]
	fn a_signature_should_verify_its_content_and_comment_only() {
		let key = key();
		let signature = key
			.sign("cuilo 2.0.0 cuilo-x86_64-unknown-linux-musl", b"binary")
			.unwrap();

		let parsed = Signature::parse(&signature.to_text()).unwrap();

		assert_eq!(parsed, signature);
		assert!(parsed.verifies(b"binary"));
		assert!(!parsed.verifies(b"other"));
		assert_eq!(parsed.comment(), "cuilo 2.0.0 cuilo-x86_64-unknown-linux-musl");
		assert_eq!(parsed.key_id(), key.public().id());
	}

	#[test]
	fn a_changed_comment_or_key_should_not_verify() {
		let key = key();
		let text = key.sign("cuilo 2.0.0", b"sums").unwrap().to_text();
		let other = SigningKey::from_seed([4; 32]).unwrap();

		let recommented = Signature::parse(&text.replace("cuilo 2.0.0", "cuilo 1.0.0")).unwrap();
		let rekeyed = Signature::parse(&text.replace(&key.public().to_text(), &other.public().to_text())).unwrap();

		assert!(!recommented.verifies(b"sums"));
		assert!(!rekeyed.verifies(b"sums"));
	}

	#[test]
	fn parse_should_refuse_anything_but_the_four_lines() {
		let text = key().sign("c", b"x").unwrap().to_text();

		assert!(Signature::parse(&text).is_some());
		assert!(Signature::parse(text.trim_end()).is_some());
		assert!(Signature::parse(&text.replace('\n', "\r\n")).is_some_and(|signature| signature.verifies(b"x")));
		for bad in [
			text.replace("cuilo signature 1", "cuilo signature 2"),
			text.replace("comment c", "comment c\nextra x"),
			format!("{text}extra\n"),
			format!("{text}\n"),
			text.replace("signature ", "signature  "),
			"untrusted comment: minisign\nRW…\n".to_owned(),
		] {
			assert_eq!(Signature::parse(&bad), None, "{bad}");
		}
	}

	#[test]
	fn sign_should_refuse_a_comment_on_two_lines() {
		assert!(key().sign("one\ntwo", b"x").is_err());
	}
}
