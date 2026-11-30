/** A semantic version, read as cuilo reads one: strictly, with no `v` prefix and no leading zeros. */
export interface SemVer {
	readonly major: bigint;
	readonly minor: bigint;
	readonly patch: bigint;
	/** Pre-release identifiers, e.g. `["beta", "1"]` for `1.0.0-beta.1`; empty for a release. */
	readonly pre: readonly string[];
	/** Build metadata identifiers, e.g. `["build", "5"]` for `1.0.0+build.5`. */
	readonly build: readonly string[];
}

const CORE_PARTS = 3;
const U64_MAX = 18_446_744_073_709_551_615n;
const NUMBER = /^(?:0|[1-9][0-9]*)$/;
const DIGITS = /^[0-9]+$/;
const IDENTIFIER = /^[0-9A-Za-z-]+$/;
const LEADING_ZEROS = /^0+/;

const isNumber = (part: string) => NUMBER.test(part) && BigInt(part) <= U64_MAX;
const isPreIdentifier = (part: string) => IDENTIFIER.test(part) && (!DIGITS.test(part) || NUMBER.test(part));
const isBuildIdentifier = (part: string) => IDENTIFIER.test(part);
const identifiers = (text: string | undefined) => (text === undefined ? [] : text.split("."));

/** `text` split at the first `separator`, with `undefined` after it when it has none. */
function splitFirst(text: string, separator: string): [string, string | undefined] {
	const at = text.indexOf(separator);
	return at === -1 ? [text, undefined] : [text.slice(0, at), text.slice(at + separator.length)];
}

/** `text` as a version, or `undefined` when it is not one. */
export function parseVersion(text: string): SemVer | undefined {
	const [main, buildText] = splitFirst(text, "+");
	const [core, preText] = splitFirst(main, "-");
	const parts = core.split(".");
	const pre = identifiers(preText);
	const build = identifiers(buildText);
	if (parts.length !== CORE_PARTS || !parts.every(isNumber)) {
		return;
	}
	if (!(pre.every(isPreIdentifier) && build.every(isBuildIdentifier))) {
		return;
	}
	const [major = 0n, minor = 0n, patch = 0n] = parts.map((part) => BigInt(part));
	return { major, minor, patch, pre, build };
}

/** `version` as text, e.g. `1.2.0-beta.1`. */
export function formatVersion(version: SemVer): string {
	const pre = version.pre.length > 0 ? `-${version.pre.join(".")}` : "";
	const build = version.build.length > 0 ? `+${version.build.join(".")}` : "";
	return `${version.major}.${version.minor}.${version.patch}${pre}${build}`;
}

function compareNumbers(a: bigint | number, b: bigint | number): number {
	if (a === b) {
		return 0;
	}
	return a < b ? -1 : 1;
}

function compareText(a: string, b: string): number {
	if (a === b) {
		return 0;
	}
	return a < b ? -1 : 1;
}

/** Compares numeric identifiers by value, as digits of any length. */
function compareDigits(a: string, b: string): number {
	return compareNumbers(a.length, b.length) || compareText(a, b);
}

/** Compares two identifiers: numeric ones by value and below alphanumeric ones, which compare as ASCII text. */
function compareIdentifier(a: string, b: string, digits: (a: string, b: string) => number): number {
	const [aNumeric, bNumeric] = [DIGITS.test(a), DIGITS.test(b)];
	if (aNumeric && bNumeric) {
		return digits(a, b);
	}
	if (aNumeric !== bNumeric) {
		return aNumeric ? -1 : 1;
	}
	return compareText(a, b);
}

/** Compares identifier lists, a longer list being greater when the shorter one is its start. */
function compareIdentifiers(
	a: readonly string[],
	b: readonly string[],
	digits: (a: string, b: string) => number
): number {
	for (const [index, identifier] of a.entries()) {
		const other = b[index];
		if (other === undefined) {
			return 1;
		}
		const order = compareIdentifier(identifier, other, digits);
		if (order !== 0) {
			return order;
		}
	}
	return a.length === b.length ? 0 : -1;
}

/** Build metadata digits compare by value, then the longer spelling is greater, as Rust's `semver` crate does. */
function compareBuildDigits(a: string, b: string): number {
	const [aValue, bValue] = [a.replace(LEADING_ZEROS, ""), b.replace(LEADING_ZEROS, "")];
	return compareDigits(aValue, bValue) || compareNumbers(a.length, b.length);
}

function comparePre(a: readonly string[], b: readonly string[]): number {
	if (a.length === 0 && b.length === 0) {
		return 0;
	}
	if (a.length === 0 || b.length === 0) {
		return a.length === 0 ? 1 : -1;
	}
	return compareIdentifiers(a, b, compareDigits);
}

/**
 * Orders two versions as cuilo does: by major, minor and patch, a pre-release below its release, then by build
 * metadata, so `1.0.0+a` and `1.0.0+b` are different versions.
 */
export function compareVersions(a: SemVer, b: SemVer): number {
	return (
		compareNumbers(a.major, b.major) ||
		compareNumbers(a.minor, b.minor) ||
		compareNumbers(a.patch, b.patch) ||
		comparePre(a.pre, b.pre) ||
		compareIdentifiers(a.build, b.build, compareBuildDigits)
	);
}
