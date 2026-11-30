//! The strings a listing or the index may carry: plain, short, and never the start of an HTML tag, so a page or a
//! terminal that shows them cannot be made to run or render anything.

/// The longest GitHub login.
const MAX_LOGIN: usize = 39;

/// Checks that `text`, already trimmed, is one line of plain text of at most `max` characters: no control or
/// invisible formatting characters, and no `<` that could open an HTML tag, comment or declaration.
pub(crate) fn plain(field: &str, text: &str, max: usize) -> Result<(), String> {
	if text.is_empty() {
		return Err(format!("{field} is empty"));
	}
	if text.chars().count() > max {
		return Err(format!("{field} is longer than {max} characters"));
	}
	if let Some(c) = text.chars().find(|c| c.is_control() || is_invisible(*c)) {
		return Err(format!(
			"{field} has the character U+{:04X}, a control or invisible formatting character",
			u32::from(c)
		));
	}
	if opens_tag(text) {
		return Err(format!(
			"{field} has `<` before a letter, `/`, `!` or `?`, which could open an HTML tag; write it without angle brackets"
		));
	}
	Ok(())
}

/// Checks that `text` is an `https://` URL of at most `max` characters, with a host name, no login and only the
/// characters URLs need unescaped.
pub(crate) fn https_url(field: &str, text: &str, max: usize) -> Result<(), String> {
	let refuse = |why: &str| Err(format!("{field} `{}` {why}", text.escape_debug()));
	if text.len() > max {
		return Err(format!("{field} is longer than {max} characters"));
	}
	let Some(rest) = text.strip_prefix("https://") else {
		return refuse("is not an `https://` URL");
	};
	if !text.chars().all(is_url_char) {
		return refuse("has a character that URLs must escape, such as a space, a quote or an angle bracket");
	}
	let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
	if authority.contains('@') {
		return refuse("carries a login");
	}
	let host = authority.split(':').next().unwrap_or_default();
	let labels_valid = host.split('.').all(|label| {
		!label.is_empty()
			&& !label.starts_with('-')
			&& !label.ends_with('-')
			&& label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
	});
	if host.is_empty() || !host.contains('.') || !labels_valid {
		return refuse("has no valid host name");
	}
	Ok(())
}

/// Whether `text` is a GitHub login: letters, digits and single `-` between them, at most 39 characters.
pub(crate) fn is_login(text: &str) -> bool {
	(1..=MAX_LOGIN).contains(&text.len())
		&& text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
		&& !text.starts_with('-')
		&& !text.ends_with('-')
		&& !text.contains("--")
}

/// Whether `text` could be a minisign public key: `RW` and 54 more base64 characters.
pub(crate) fn is_public_key(text: &str) -> bool {
	text.len() == 56
		&& text.starts_with("RW")
		&& text
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
}

/// Whether `text` is a minisign key id as minisign prints it: 16 uppercase hex digits.
pub(crate) fn is_key_id(text: &str) -> bool {
	text.len() == 16
		&& text
			.chars()
			.all(|c| c.is_ascii_digit() || c.is_ascii_uppercase() && c.is_ascii_hexdigit())
}

/// Checks that `text` is 1 to `max` characters that `allowed` accepts, for names and versions of packages and stack
/// facts.
pub(crate) fn token(field: &str, text: &str, max: usize, allowed: fn(char) -> bool) -> Result<(), String> {
	if text.is_empty() || text.len() > max {
		return Err(format!("{field} must be 1 to {max} characters"));
	}
	if !text.chars().all(allowed) {
		return Err(format!(
			"{field} `{}` has a character it cannot have",
			text.escape_debug()
		));
	}
	if opens_tag(text) {
		return Err(format!("{field} `{}` could open an HTML tag", text.escape_debug()));
	}
	Ok(())
}

/// Whether `text` has a `<` followed by what starts an HTML tag, comment or declaration.
fn opens_tag(text: &str) -> bool {
	text
		.as_bytes()
		.windows(2)
		.any(|pair| pair[0] == b'<' && (pair[1].is_ascii_alphabetic() || matches!(pair[1], b'/' | b'!' | b'?')))
		|| text.ends_with('<')
}

/// Characters that change how text displays without showing: soft hyphens, zero-width characters, direction
/// overrides and isolates, and the byte order mark.
fn is_invisible(c: char) -> bool {
	matches!(
		u32::from(c),
		0xAD | 0x061C | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB
	)
}

/// Characters a URL may hold unescaped, less the quotes, backslash and angle brackets.
fn is_url_char(c: char) -> bool {
	c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&()*+,;=%".contains(c)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn plain_should_refuse_tags_controls_and_invisible_characters() {
		for text in ["Cards for Svelte.", "a < b and c > d", "x <= 2", "Ships `card` <3"] {
			assert_eq!(plain("`description`", text, 100), Ok(()), "{text}");
		}
		for text in [
			"<script>alert(1)</script>",
			"see </p>",
			"<!-- x -->",
			"<?php",
			"<img src=x onerror=alert(1)>",
			"line\nbreak",
			"tab\there",
			"rtl \u{202E}gnp.exe",
			"zero\u{200B}width",
			"ends with <",
		] {
			assert!(plain("`description`", text, 100).is_err(), "{text:?}");
		}
		assert_eq!(
			plain("`description`", &"a".repeat(11), 10),
			Err("`description` is longer than 10 characters".to_owned())
		);
	}

	#[test]
	fn https_url_should_take_plain_https_urls_only() {
		for url in [
			"https://acme.dev",
			"https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz",
			"https://packs.acme.dev:8443/ui.tgz?x=1#top",
		] {
			assert_eq!(https_url("`homepage`", url, 512), Ok(()), "{url}");
		}
		for url in [
			"http://acme.dev",
			"javascript:alert(1)",
			"https://user:pw@acme.dev/",
			"https://acme.dev/\"onmouseover=\"x",
			"https://acme.dev/<script>",
			"https://localhost/",
			"https:///path",
			"https://acme.dev/a b",
		] {
			assert!(https_url("`homepage`", url, 512).is_err(), "{url}");
		}
	}

	#[test]
	fn the_text_cases_shared_with_the_sdk_should_hold() {
		use crate::directory::listing::tests::{shared_cases, strings};
		let cases = shared_cases();
		let max = |section: &serde_json::Value| usize::try_from(section["max"].as_u64().unwrap()).unwrap();

		let texts = &cases["plainText"];
		for text in strings(&texts["valid"]) {
			assert_eq!(plain("`description`", text, max(texts)), Ok(()), "{text}");
		}
		for text in strings(&texts["invalid"]) {
			assert!(plain("`description`", text, max(texts)).is_err(), "{text:?}");
		}
		let long = &texts["tooLong"];
		assert_eq!(
			plain("`description`", long["text"].as_str().unwrap(), max(long)),
			Err(long["message"].as_str().unwrap().to_owned())
		);
		let urls = &cases["httpsUrls"];
		for url in strings(&urls["valid"]) {
			assert_eq!(https_url("`homepage`", url, max(urls)), Ok(()), "{url}");
		}
		for url in strings(&urls["invalid"]) {
			assert!(https_url("`homepage`", url, max(urls)).is_err(), "{url}");
		}
		let keys = &cases["keys"];
		for (section, valid) in [
			("logins", is_login as fn(&str) -> bool),
			("publicKeys", is_public_key),
			("keyIds", is_key_id),
		] {
			for text in strings(&keys[section]["valid"]) {
				assert!(valid(text), "{section}: {text}");
			}
			for text in strings(&keys[section]["invalid"]) {
				assert!(!valid(text), "{section}: {text}");
			}
		}
	}

	#[test]
	fn logins_keys_and_key_ids_should_follow_their_formats() {
		assert!(is_login("TuentyFaiv"));
		assert!(is_login("a-b-1"));
		assert!(!is_login("-a"));
		assert!(!is_login("a--b"));
		assert!(!is_login(&"a".repeat(40)));
		assert!(is_public_key(
			"RWRoNVPtXUMWT93TXAEzSgMQZZO8ItvIHAOjovCmL8xjnEh0Jbz/QIcL"
		));
		assert!(!is_public_key(
			"RWRoNVPtXUMWT93TXAEzSgMQZZO8ItvIHAOjovCmL8xjnEh0Jbz/QIc<"
		));
		assert!(is_key_id("1C507A396C8260A0"));
		assert!(!is_key_id("1c507a396c8260a0"));
	}
}
