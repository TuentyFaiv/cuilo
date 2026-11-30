/** The longest GitHub login. */
const MAX_LOGIN = 39;
/** Hex digits a code point is shown with, as in `U+200B`. */
const CODE_POINT_DIGITS = 4;
const HEX = 16;
const HTTPS = "https://";

const CONTROL = /\p{Cc}/u;
/** Soft hyphens, zero-width characters, direction overrides and isolates, and the byte order mark. */
const INVISIBLE = /[\u00ad\u061c\u180e\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb]/u;
const TAG_OPENER = /<[A-Za-z/!?]/;
/** Characters a URL may hold unescaped, less the quotes, backslash and angle brackets. */
const URL_CHARS = /^[A-Za-z0-9\-._~:/?#[\]@!$&()*+,;=%]*$/;
const AUTHORITY_END = /[/?#]/;
const HOST_LABEL = /^[A-Za-z0-9-]+$/;
const LOGIN_CHARS = /^[A-Za-z0-9-]+$/;
const PUBLIC_KEY = /^RW[A-Za-z0-9+/=]{54}$/;
const KEY_ID = /^[0-9A-F]{16}$/;
const UPPERCASE = /[A-Z]/;
const ASCII_UPPERCASE = /[A-Z]+/g;
const NAME = /^[a-z](?:[a-z0-9]|-(?=[a-z0-9])){0,63}$/;
const EDGE_WHITESPACE =
	/^[\t\n\v\f\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+|[\t\n\v\f\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+$/gu;
/** The characters Rust's `str::split_whitespace` splits on: Unicode `White_Space`. */
const WHITESPACE = /[\t\n\v\f\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+/u;

const encoder = new TextEncoder();

/** The length of `text` in UTF-8 bytes, as Rust's `str::len` counts it. */
export function utf8Length(text: string): number {
	return encoder.encode(text).length;
}

/** `text` with only ASCII letters lowercased, as Rust's `to_ascii_lowercase` does. */
export function asciiLowercase(text: string): string {
	return text.replace(ASCII_UPPERCASE, (letters) => letters.toLowerCase());
}

/** The words of `text`, split on Unicode whitespace as Rust's `str::split_whitespace` does. */
export function words(text: string): string[] {
	return text.split(WHITESPACE).filter((word) => word !== "");
}

/** `text` without the whitespace at either end, as Rust's `str::trim` removes it. */
export function trimWhitespace(text: string): string {
	return text.replace(EDGE_WHITESPACE, "");
}

/** Whether `text` is a pack, piece or variant name: 1 to 64 lowercase letters, digits and single `-`, from a letter. */
export function isName(text: string): boolean {
	return NAME.test(text);
}

/** `text` quoted for a message, with control characters escaped. */
export function quoted(text: string): string {
	return JSON.stringify(text).slice(1, -1);
}

/** Whether `text` has a `<` that could open an HTML tag, comment or declaration, or ends with `<`. */
export function opensTag(text: string): boolean {
	return TAG_OPENER.test(text) || text.endsWith("<");
}

/**
 * Why `text` is not one line of plain text of at most `max` characters: empty, too long, a control or invisible
 * formatting character, or a `<` that could open an HTML tag; `undefined` when it is.
 */
export function plain(field: string, text: string, max: number): string | undefined {
	const characters = [...text];
	if (characters.length === 0) {
		return `${field} is empty`;
	}
	if (characters.length > max) {
		return `${field} is longer than ${max} characters`;
	}
	const hidden = characters.find((character) => CONTROL.test(character) || INVISIBLE.test(character));
	if (hidden !== undefined) {
		const code = (hidden.codePointAt(0) ?? 0).toString(HEX).toUpperCase().padStart(CODE_POINT_DIGITS, "0");
		return `${field} has the character U+${code}, a control or invisible formatting character`;
	}
	return opensTag(text)
		? `${field} has \`<\` before a letter, \`/\`, \`!\` or \`?\`, which could open an HTML tag; write it without angle brackets`
		: undefined;
}

/** Why `text` is not an `https://` URL of at most `max` bytes with a host name, no login and only plain characters. */
export function httpsUrl(field: string, text: string, max: number): string | undefined {
	const refuse = (why: string) => `${field} \`${quoted(text)}\` ${why}`;
	if (utf8Length(text) > max) {
		return `${field} is longer than ${max} characters`;
	}
	if (!text.startsWith(HTTPS)) {
		return refuse("is not an `https://` URL");
	}
	if (!URL_CHARS.test(text)) {
		return refuse("has a character that URLs must escape, such as a space, a quote or an angle bracket");
	}
	const [authority = ""] = text.slice(HTTPS.length).split(AUTHORITY_END);
	if (authority.includes("@")) {
		return refuse("carries a login");
	}
	const [host = ""] = authority.split(":");
	const labelsValid = host
		.split(".")
		.every((label) => label !== "" && !label.startsWith("-") && !label.endsWith("-") && HOST_LABEL.test(label));
	return host === "" || !host.includes(".") || !labelsValid ? refuse("has no valid host name") : undefined;
}

/** Why `text` is not 1 to `max` bytes that `allowed` accepts and that could not open an HTML tag. */
export function token(field: string, text: string, max: number, allowed: RegExp): string | undefined {
	if (text === "" || utf8Length(text) > max) {
		return `${field} must be 1 to ${max} characters`;
	}
	if (!allowed.test(text)) {
		return `${field} \`${quoted(text)}\` has a character it cannot have`;
	}
	return opensTag(text) ? `${field} \`${quoted(text)}\` could open an HTML tag` : undefined;
}

/** Whether `text` is a GitHub login: letters, digits and single `-` between them, at most 39 characters. */
export function isLogin(text: string): boolean {
	return (
		text.length >= 1 &&
		text.length <= MAX_LOGIN &&
		LOGIN_CHARS.test(text) &&
		!text.startsWith("-") &&
		!text.endsWith("-") &&
		!text.includes("--")
	);
}

/** Whether `text` is a directory namespace: a GitHub login in lowercase. */
export function isNamespace(text: string): boolean {
	return isLogin(text) && !UPPERCASE.test(text);
}

/** Whether `text` could be a minisign public key: `RW` and 54 more base64 characters. */
export function isPublicKey(text: string): boolean {
	return PUBLIC_KEY.test(text);
}

/** Whether `text` is a minisign key id as minisign prints it: 16 uppercase hex digits. */
export function isKeyId(text: string): boolean {
	return KEY_ID.test(text);
}
