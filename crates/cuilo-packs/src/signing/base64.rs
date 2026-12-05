//! Standard base64 with padding, read strictly: every text has one encoding, so a key's text and its bytes match.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `bytes` in base64.
pub(crate) fn encode(bytes: &[u8]) -> String {
	let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
	for chunk in bytes.chunks(3) {
		let group = chunk.iter().enumerate().fold(0_u32, |group, (index, byte)| {
			group | u32::from(*byte) << (16 - 8 * index)
		});
		for index in 0..4 {
			if index <= chunk.len() {
				text.push(char::from(ALPHABET[(group >> (18 - 6 * index) & 63) as usize]));
			} else {
				text.push('=');
			}
		}
	}
	text
}

/// The bytes `text` encodes, refusing any text [`encode`] would not write.
pub(crate) fn decode(text: &str) -> Option<Vec<u8>> {
	let value = |c: u8| {
		ALPHABET
			.iter()
			.position(|a| *a == c)
			.and_then(|v| u32::try_from(v).ok())
	};
	let text = text.as_bytes();
	if !text.len().is_multiple_of(4) {
		return None;
	}
	let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
	let chunks = text.len() / 4;
	for (number, chunk) in text.chunks(4).enumerate() {
		let padding = chunk.iter().rev().take_while(|c| **c == b'=').count();
		if padding > 2 || (padding > 0 && number + 1 != chunks) {
			return None;
		}
		let mut group = 0_u32;
		for (index, c) in chunk.iter().enumerate() {
			let digit = if index >= 4 - padding { 0 } else { value(*c)? };
			group = group << 6 | digit;
		}
		let decoded = group.to_be_bytes();
		let kept = 3 - padding;
		if decoded[1 + kept..].iter().any(|byte| *byte != 0) {
			return None;
		}
		bytes.extend_from_slice(&decoded[1..=kept]);
	}
	Some(bytes)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn encode_should_match_rfc_4648() {
		for (bytes, text) in [
			("", ""),
			("f", "Zg=="),
			("fo", "Zm8="),
			("foo", "Zm9v"),
			("foob", "Zm9vYg=="),
			("fooba", "Zm9vYmE="),
			("foobar", "Zm9vYmFy"),
		] {
			assert_eq!(encode(bytes.as_bytes()), text);
			assert_eq!(decode(text).unwrap(), bytes.as_bytes());
		}
	}

	#[test]
	fn decode_should_refuse_every_other_spelling() {
		for text in [
			"Zg", "Zh==", "Zm9=", "Zg==Zg==", "Z===", "Zm9v\n", "Zm-v", "aA=", "a*==",
		] {
			assert_eq!(decode(text), None, "{text}");
		}
	}

	#[test]
	fn every_byte_should_round_trip() {
		let bytes: Vec<u8> = (0..=255).collect();

		assert_eq!(decode(&encode(&bytes)).unwrap(), bytes);
	}
}
