import type { ValidationIssue } from "../errors/validation.js";
import type {
	DirectoryIndex,
	IndexedInput,
	IndexedPack,
	IndexedPiece,
	Listing,
	ListingSource,
	Translations,
} from "./types.js";

import { parseVersion } from "../semver.js";
import {
	asciiLowercase,
	httpsUrl,
	isKeyId,
	isLogin,
	isName,
	isNamespace,
	isPublicKey,
	plain,
	quoted,
	token,
	trimWhitespace,
	utf8Length,
} from "../text.js";
import { DIRECTORY_INDEX_SCHEMA_VERSION } from "../version.js";
import { licenseProblem } from "./spdx.js";

/** The only `schema_version` of listings this SDK reads. */
export const LISTING_SCHEMA_VERSION = 1;

const MAX_DESCRIPTION = 300;
const MAX_URL = 512;
const MAX_HOMEPAGE = 200;
const MAX_MAINTAINERS = 10;
const MAX_TARBALLS = 100;
const MAX_VERSIONS = 100;
const MAX_PIECES = 200;
const MAX_INPUTS = 50;
const MAX_VARIANTS = 50;
const MAX_DEPENDENCIES = 100;
const MAX_CHOICES = 50;
const MAX_GLOBS = 50;
const MAX_DEFAULT = 200;
const MAX_STACK = 64;
const MAX_GLOB = 200;
const MAX_IDENTIFIER = 64;
const MAX_PACKAGE = 214;
const MAX_REQUIREMENT = 100;
const MAX_REPOSITORY_NAME = 100;
const MAX_FOLDER = 200;
const MAX_LOCALE = 35;

const FACT_CHARS = /^[A-Za-z0-9._+-]+$/;
const IDENTIFIER_CHARS = /^[A-Za-z0-9_-]+$/;
const GLOB_CHARS = /^[A-Za-z0-9_./*?{},[\]!-]+$/;
const PACKAGE_CHARS = /^[A-Za-z0-9_./@~+:-]+$/;
const REQUIREMENT_CHARS = /^[A-Za-z0-9_.*^~<>=!, |+-]+$/;
const PATH_PART_CHARS = /^[A-Za-z0-9_.-]+$/;
const COMMIT = /^[0-9A-Fa-f]{40}$/;
const QUERY_OR_FRAGMENT = /[?#]/;
const TARBALL_SUFFIXES = [".tar.gz", ".tgz"];

/** A listing's identity, `<namespace>/<name>`. */
export interface ListingId {
	namespace: string;
	name: string;
}

/** `text` as a listing id such as `acme/acme-ui`, or `undefined` when it is not one. */
export function parseListingId(text: string): ListingId | undefined {
	const slash = text.indexOf("/");
	if (slash === -1) {
		return;
	}
	const [namespace, name] = [text.slice(0, slash), text.slice(slash + 1)];
	return isNamespace(namespace) && isName(name) ? { namespace, name } : undefined;
}

/** Issues as they are found, each at a JSON pointer. */
class Found {
	readonly issues: ValidationIssue[] = [];

	/** Records `message` at `pointer`, when there is one. */
	add(pointer: string, keyword: string, message: string | undefined): void {
		if (message !== undefined) {
			this.issues.push({ pointer, keyword, message });
		}
	}
}

function translationIssues(found: Found, translations: Translations | undefined, at: string, max: number): void {
	for (const [locale, translated] of Object.entries(translations ?? {})) {
		if (locale.length > MAX_LOCALE) {
			found.add(`${at}/${locale}`, "locale", `\`${locale}\` is longer than ${MAX_LOCALE} characters`);
		}
		found.add(
			`${at}/${locale}/description`,
			"plain-text",
			plain(`the \`${locale}\` description`, translated.description, max)
		);
	}
}

const repositoryProblem = (repository: string) =>
	isRepository(repository)
		? undefined
		: `\`source.github\` \`${quoted(repository)}\` is not a GitHub repository, \`owner/name\``;

const folderProblem = (folder: string) =>
	isFolder(folder)
		? undefined
		: `\`source.folder\` \`${quoted(folder)}\` is not a folder in the repository, such as \`packs/ui\``;

function indexSourceIssues(found: Found, source: ListingSource, at: string): void {
	if (typeof source.github === "string") {
		found.add(`${at}/github`, "source", repositoryProblem(source.github));
	}
	if (typeof source.folder === "string") {
		found.add(`${at}/folder`, "source", folderProblem(source.folder));
	}
	const tarballs = source.tarballs ?? [];
	if (tarballs.length > MAX_TARBALLS) {
		found.add(`${at}/tarballs`, "limit", "`source.tarballs` lists too many URLs");
	}
	for (const [index, url] of tarballs.entries()) {
		found.add(`${at}/tarballs/${index}`, "https-url", httpsUrl("`source.tarballs`", url, MAX_URL));
	}
}

function inputDefaultProblem(input: IndexedInput, field: (what: string) => string): string | undefined {
	const value: unknown = input.default;
	if (value === undefined || value === null || value === "" || typeof value === "boolean") {
		return;
	}
	if (typeof value === "number") {
		return;
	}
	if (typeof value === "string") {
		return plain(field("input default"), value, MAX_DEFAULT);
	}
	return field("input default is not a string, bool or number");
}

function inputIssues(found: Found, input: IndexedInput, at: string, field: (what: string) => string): void {
	found.add(`${at}/name`, "token", token(field("input name"), input.name, MAX_IDENTIFIER, IDENTIFIER_CHARS));
	if (typeof input.description === "string") {
		found.add(`${at}/description`, "plain-text", plain(field("input description"), input.description, MAX_DESCRIPTION));
	}
	translationIssues(found, input.translations, `${at}/translations`, MAX_DESCRIPTION);
	found.add(`${at}/default`, "default", inputDefaultProblem(input, field));
	if (input.derived) {
		found.add(
			`${at}/derived/from`,
			"token",
			token(field("input default"), input.derived.from, MAX_IDENTIFIER, IDENTIFIER_CHARS)
		);
	}
	const choices = input.choices ?? [];
	if (choices.length > MAX_CHOICES) {
		found.add(`${at}/choices`, "limit", field(`input has more than ${MAX_CHOICES} choices`));
	}
	for (const [index, choice] of choices.entries()) {
		found.add(`${at}/choices/${index}`, "plain-text", plain(field("input choice"), choice, MAX_DEFAULT));
	}
}

function pieceIssues(found: Found, piece: IndexedPiece, at: string): void {
	const field = (what: string) => `piece \`${piece.name}\`'s ${what}`;
	if (typeof piece.description === "string") {
		found.add(`${at}/description`, "plain-text", plain(field("description"), piece.description, MAX_DESCRIPTION));
	}
	translationIssues(found, piece.translations, `${at}/translations`, MAX_DESCRIPTION);
	if (piece.inputs.length > MAX_INPUTS || piece.variants.length > MAX_VARIANTS) {
		found.add(at, "limit", field(`inputs or variants number more than ${MAX_INPUTS}`));
	}
	if (piece.dependencies.length > MAX_DEPENDENCIES) {
		found.add(`${at}/dependencies`, "limit", field(`packages number more than ${MAX_DEPENDENCIES}`));
	}
	for (const [index, input] of piece.inputs.entries()) {
		inputIssues(found, input, `${at}/inputs/${index}`, field);
	}
	for (const [index, dependency] of piece.dependencies.entries()) {
		const where = `${at}/dependencies/${index}`;
		found.add(`${where}/name`, "token", token(field("package name"), dependency.name, MAX_PACKAGE, PACKAGE_CHARS));
		found.add(
			`${where}/version`,
			"token",
			token(field("package version"), dependency.version, MAX_REQUIREMENT, REQUIREMENT_CHARS)
		);
	}
}

function idProblem(pack: IndexedPack): string | undefined {
	const id = parseListingId(pack.id);
	if (!id) {
		return `\`${quoted(pack.id)}\` is not a directory listing: write \`<namespace>/<pack>\`, e.g. \`acme/acme-ui\``;
	}
	return id.namespace === pack.namespace && id.name === pack.name
		? undefined
		: "`id` does not match `namespace` and `name`";
}

function packContentIssues(found: Found, pack: IndexedPack, at: string): void {
	for (const [index, stack] of pack.stacks.entries()) {
		found.add(`${at}/stacks/${index}`, "token", token("a stack", stack, MAX_STACK, FACT_CHARS));
	}
	if (pack.permissions.write.length > MAX_GLOBS) {
		found.add(`${at}/permissions/write`, "limit", `\`permissions.write\` has more than ${MAX_GLOBS} globs`);
	}
	for (const [index, glob] of pack.permissions.write.entries()) {
		const message = token("a `permissions.write` glob", glob, MAX_GLOB, GLOB_CHARS);
		found.add(`${at}/permissions/write/${index}`, "token", message);
	}
	if (pack.versions.length === 0 || pack.versions.length > MAX_VERSIONS) {
		found.add(`${at}/versions`, "limit", `\`versions\` must list 1 to ${MAX_VERSIONS} versions`);
	}
	for (const [index, listed] of pack.versions.entries()) {
		const where = `${at}/versions/${index}`;
		if (!parseVersion(listed.version)) {
			found.add(`${where}/version`, "version", `\`${quoted(listed.version)}\` is not a semantic version`);
		}
		found.add(`${where}/source`, "https-url", httpsUrl("a version's `source`", listed.source, MAX_URL));
	}
	if (pack.pieces.length > MAX_PIECES) {
		found.add(`${at}/pieces`, "limit", `it has more than ${MAX_PIECES} pieces`);
	}
	for (const [index, piece] of pack.pieces.entries()) {
		pieceIssues(found, piece, `${at}/pieces/${index}`);
	}
}

function packIssues(found: Found, pack: IndexedPack, at: string): void {
	found.add(`${at}/id`, "id", idProblem(pack));
	found.add(`${at}/description`, "plain-text", plain("`description`", pack.description, MAX_DESCRIPTION));
	translationIssues(found, pack.translations, `${at}/translations`, MAX_DESCRIPTION);
	if (typeof pack.homepage === "string") {
		found.add(`${at}/homepage`, "https-url", httpsUrl("`homepage`", pack.homepage, MAX_URL));
	}
	found.add(`${at}/license`, "license", licenseProblem(pack.license));
	if (pack.maintainers.length === 0 || !pack.maintainers.every(isLogin)) {
		found.add(`${at}/maintainers`, "login", "`maintainers` must be GitHub logins");
	}
	indexSourceIssues(found, pack.source, `${at}/source`);
	if (!(isPublicKey(pack.signer.key) && isKeyId(pack.signer.id))) {
		found.add(`${at}/signer`, "signer", "`signer` is not a minisign key with its id");
	}
	packContentIssues(found, pack, at);
}

/**
 * The issues of `index`, already valid against its schema, under the rules cuilo reads an index with: every string
 * plain text, an `https://` URL or a token of the characters it may hold, every list within its limit, and ids and
 * names unique.
 */
export function indexIssues(index: DirectoryIndex): ValidationIssue[] {
	const found = new Found();
	if (index.schema_version !== DIRECTORY_INDEX_SCHEMA_VERSION) {
		found.add(
			"/schema_version",
			"schema_version",
			`the index has \`schema_version\` ${index.schema_version}, but this @cuilo/sdk reads only ${DIRECTORY_INDEX_SCHEMA_VERSION}; upgrade @cuilo/sdk`
		);
		return found.issues;
	}
	const ids = new Set<string>();
	const names = new Set<string>();
	for (const [position, pack] of index.packs.entries()) {
		const at = `/packs/${position}`;
		packIssues(found, pack, at);
		if (ids.has(pack.id) || names.has(pack.name)) {
			found.add(at, "unique", `the index lists \`${pack.id}\` twice`);
		}
		ids.add(pack.id);
		names.add(pack.name);
	}
	if (typeof index.commit === "string" && !COMMIT.test(index.commit)) {
		found.add("/commit", "commit", "the index's `commit` is not a git commit id");
	}
	return found.issues;
}

/** Whether `text` is `owner/name` of a GitHub repository. */
export function isRepository(text: string): boolean {
	const slash = text.indexOf("/");
	if (slash === -1) {
		return false;
	}
	const [owner, name] = [text.slice(0, slash), text.slice(slash + 1)];
	return (
		isLogin(owner) &&
		name.length >= 1 &&
		utf8Length(name) <= MAX_REPOSITORY_NAME &&
		!name.startsWith(".") &&
		PATH_PART_CHARS.test(name)
	);
}

/** Whether `text` is a relative folder of plain names, such as `packs/ui`. */
function isFolder(text: string): boolean {
	return (
		utf8Length(text) <= MAX_FOLDER &&
		text.split("/").every((part) => part !== "" && !part.startsWith(".") && PATH_PART_CHARS.test(part))
	);
}

function tarballIssues(found: Found, tarballs: readonly string[], at: string): void {
	if (tarballs.length > MAX_TARBALLS) {
		found.add(`${at}/tarballs`, "limit", `\`source.tarballs\` lists more than ${MAX_TARBALLS} URLs`);
		return;
	}
	for (const [index, url] of tarballs.entries()) {
		const where = `${at}/tarballs/${index}`;
		const problem = httpsUrl("`source.tarballs`", url, MAX_URL);
		const [path = url] = url.split(QUERY_OR_FRAGMENT);
		if (problem) {
			found.add(where, "https-url", problem);
		} else if (!TARBALL_SUFFIXES.some((suffix) => asciiLowercase(path).endsWith(suffix))) {
			found.add(where, "tarball", `\`source.tarballs\` has \`${url}\`, which does not end in \`.tar.gz\` or \`.tgz\``);
		} else if (tarballs.indexOf(url) < index) {
			found.add(where, "unique", `\`source.tarballs\` lists \`${url}\` twice`);
		}
	}
}

function listingSourceIssues(found: Found, source: ListingSource, at: string): void {
	const github = typeof source.github === "string" ? source.github : undefined;
	const folder = typeof source.folder === "string" ? source.folder : undefined;
	const tarballs = source.tarballs ?? [];
	if (github !== undefined && tarballs.length > 0) {
		found.add(at, "source", "`source` sets both `github` and `tarballs`; set one");
	} else if (github === undefined && tarballs.length === 0) {
		found.add(at, "source", '`source` needs `github = "owner/repo"` or `tarballs = ["https://…"]`');
	} else if (github !== undefined) {
		const problem = repositoryProblem(github);
		found.add(`${at}/github`, "source", problem);
		if (problem === undefined && folder !== undefined) {
			found.add(`${at}/folder`, "source", folderProblem(folder));
		}
	} else if (folder !== undefined) {
		found.add(`${at}/folder`, "source", "`source.folder` goes with `source.github` only");
	} else {
		tarballIssues(found, tarballs, at);
	}
}

function maintainerIssues(found: Found, maintainers: readonly string[]): void {
	if (maintainers.length === 0 || maintainers.length > MAX_MAINTAINERS) {
		found.add("/maintainers", "limit", `\`maintainers\` must name 1 to ${MAX_MAINTAINERS} GitHub logins`);
		return;
	}
	const seen = new Set<string>();
	for (const [index, maintainer] of maintainers.entries()) {
		const folded = asciiLowercase(maintainer);
		if (!isLogin(maintainer)) {
			const message = `\`maintainers\` has \`${quoted(maintainer)}\`, which is not a GitHub login`;
			found.add(`/maintainers/${index}`, "login", message);
		} else if (seen.has(folded)) {
			found.add(`/maintainers/${index}`, "unique", `\`maintainers\` names \`${maintainer}\` twice`);
		}
		seen.add(folded);
	}
}

/**
 * The issues of `listing`, already valid against its schema, under the rules the directory checks a listing with;
 * with `path`, also that it sits at `listings/<namespace>/<name>.toml`.
 */
export function listingIssues(listing: Listing, path?: string): ValidationIssue[] {
	const found = new Found();
	if (listing.schema_version !== LISTING_SCHEMA_VERSION) {
		const message = `\`schema_version\` is ${listing.schema_version}, but this @cuilo/sdk reads only ${LISTING_SCHEMA_VERSION}`;
		found.add("/schema_version", "schema_version", message);
		return found.issues;
	}
	if (!isNamespace(listing.namespace)) {
		const message = `\`namespace\` \`${quoted(listing.namespace)}\` is not a GitHub user or organization in lowercase, such as \`acme\``;
		found.add("/namespace", "namespace", message);
	}
	const description = trimWhitespace(listing.description);
	found.add("/description", "plain-text", plain("`description`", description, MAX_DESCRIPTION));
	if (description !== listing.description) {
		found.add("/description", "plain-text", "`description` starts or ends with spaces");
	}
	if (typeof listing.homepage === "string") {
		found.add("/homepage", "https-url", httpsUrl("`homepage`", listing.homepage, MAX_HOMEPAGE));
	}
	found.add("/license", "license", licenseProblem(listing.license));
	maintainerIssues(found, listing.maintainers);
	if (!isPublicKey(listing.signer)) {
		const message =
			"`signer` is not a minisign public key, the line that starts with `RW` in the `.pub` file `cuilo pack keygen` writes";
		found.add("/signer", "signer", message);
	}
	listingSourceIssues(found, listing.source, "/source");
	const expected = `listings/${listing.namespace}/${listing.name}.toml`;
	if (path !== undefined && path !== expected) {
		const message = `it lists \`${listing.namespace}/${listing.name}\`, so it belongs at \`${expected}\`; move it there, or fix \`namespace\` and \`name\``;
		found.add("", "path", message);
	}
	return found.issues;
}
