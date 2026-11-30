import { parseListingId } from "../directory/rules.js";
import { SourceError } from "../errors/source.js";
import { parseVersion } from "../semver.js";
import { asciiLowercase, utf8Length } from "../text.js";

/** A pack built into cuilo, e.g. `ui` or `official:ui`. */
export interface OfficialSpec {
	kind: "official";
	name: string;
}

/** A folder or tarball file on the user's machine, e.g. `./packs/mine` or `path:/opt/packs/mine`. */
export interface PathSpec {
	kind: "path";
	path: string;
}

/** A GitHub repository at a tag or commit, e.g. `gh:acme/packs/ui@v1.2.0`. */
export interface GitHubSpec {
	kind: "github";
	owner: string;
	repo: string;
	/** The folder inside the repository, when the pack is not at its root. */
	dir?: string;
	/** The tag or commit. */
	reference: string;
}

/** A `.tar.gz` or `.tgz` archive served over HTTPS. */
export interface TarballSpec {
	kind: "tarball";
	url: string;
}

/** Any git repository over SSH at a tag or commit, e.g. `git:git@gitlab.com:acme/packs.git//packs/ui@v2`. */
export interface GitSpec {
	kind: "git";
	/** An `ssh://` or `user@host:path` URL. */
	url: string;
	dir?: string;
	reference: string;
}

/** An item in the `registry-item.json` format: its HTTPS URL, or `@namespace/name` from `registry.namespaces`. */
export interface RegistrySpec {
	kind: "registry";
	item: string;
}

/** A pack in a namespace the project config's `sources` sets, e.g. `@acme/ui` or `@acme/ui@v1.2.0`. */
export interface AliasSpec {
	kind: "alias";
	/** The namespace with its `@`, e.g. `@acme`. */
	namespace: string;
	pack: string;
	/** A tag, for a namespace written with `@*`. */
	reference?: string;
}

/** A pack source cuilo reads as one string, without the directory listings. */
export type PackSpec = OfficialSpec | PathSpec | GitHubSpec | TarballSpec | GitSpec | RegistrySpec | AliasSpec;

/** A pack the community directory lists, `<namespace>/<pack>` or `<namespace>/<pack>@<version>`. */
export interface ListedSpec {
	kind: "listed";
	/** `<namespace>/<pack>`, e.g. `acme/acme-ui`. */
	id: string;
	namespace: string;
	name: string;
	/** The version asked for, without a `v`, e.g. `1.2.0`. */
	version?: string;
}

/** Any source cuilo loads a pack from. */
export type PackSource = PackSpec | ListedSpec;

const OFFICIAL = "official:";
const GITHUB = "gh:";
const GIT = "git:";
const SSH = "ssh://";
const REGISTRY = "registry:";
const PATH = "path:";
const HTTPS = "https://";
const HTTP = "http://";
const MAX_SOURCE = 512;
const MAX_PART = 100;
const MAX_REFERENCE = 128;
const PARTS_WITH_FOLDER = 3;

const CONTROL = /\p{Cc}/u;
const NAME = /^[a-z][a-z0-9-]{0,63}$/;
const PART_CHARS = /^[A-Za-z0-9_.-]+$/;
const REFERENCE_CHARS = /^[A-Za-z0-9_./-]+$/;
const GIT_URL_CHARS = /^[A-Za-z0-9_.~:/@%+-]*$/;
const WHITESPACE = /[\t\n\v\f\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]/u;
const QUERY_OR_FRAGMENT = /[?#]/;
const TRAILING_SLASHES = /\/+$/;
const TARBALL_SUFFIXES = [".tar.gz", ".tgz"];

/** Why a source that matched a form is not valid in it. */
interface Rejected {
	rejected: string;
}

type Parsed = PackSpec | Rejected | undefined;

const isName = (text: string) => NAME.test(text);

/** Whether `reference` is a tag or commit cuilo takes: plain characters, never an option or a path out. */
export function isReference(reference: string): boolean {
	return (
		reference !== "" &&
		utf8Length(reference) <= MAX_REFERENCE &&
		!reference.startsWith("-") &&
		!reference.startsWith(".") &&
		!reference.includes("..") &&
		REFERENCE_CHARS.test(reference)
	);
}

/** Whether `part` is an owner, repository or folder name of a `gh:` source: plain characters, never a path out. */
export const isPart = (part: string) =>
	part !== "" && utf8Length(part) <= MAX_PART && !part.startsWith(".") && PART_CHARS.test(part);

/** The part of `url` before its query or fragment. */
const withoutQuery = (url: string) => url.split(QUERY_OR_FRAGMENT)[0] ?? url;

const isTarballUrl = (url: string) =>
	TARBALL_SUFFIXES.some((suffix) => asciiLowercase(withoutQuery(url)).endsWith(suffix));

/** `text` split at the last `separator`, as Rust's `rsplit_once`. */
function splitLast(text: string, separator: string): [string, string] | undefined {
	const at = text.lastIndexOf(separator);
	return at === -1 ? undefined : [text.slice(0, at), text.slice(at + separator.length)];
}

/** `text` split at the first `separator`, as Rust's `split_once`. */
function splitFirst(text: string, separator: string): [string, string] | undefined {
	const at = text.indexOf(separator);
	return at === -1 ? undefined : [text.slice(0, at), text.slice(at + separator.length)];
}

function official(name: string): OfficialSpec | undefined {
	return isName(name) ? { kind: "official", name } : undefined;
}

function github(rest: string): GitHubSpec | undefined {
	const split = splitLast(rest, "@");
	if (!split) {
		return;
	}
	const [path, reference] = split;
	const parts = path.split("/");
	const [owner = "", repo] = parts;
	if (repo === undefined) {
		return;
	}
	const dir = parts.length >= PARTS_WITH_FOLDER ? parts.slice(2).join("/").replace(TRAILING_SLASHES, "") : undefined;
	const validDir = dir === undefined || dir.split("/").every(isPart);
	if (!(isPart(owner) && isPart(repo) && validDir && isReference(reference))) {
		return;
	}
	return dir === undefined
		? { kind: "github", owner, repo, reference }
		: { kind: "github", owner, repo, dir, reference };
}

function isGitUrl(url: string, scheme: number): boolean {
	const colon = url.indexOf(":");
	const scpLike = scheme === 0 && colon !== -1 && !url.slice(0, colon).includes("/");
	return (
		(scheme > 0 || scpLike) &&
		!url.startsWith("-") &&
		!url.includes("::") &&
		url.length > scheme &&
		GIT_URL_CHARS.test(url)
	);
}

function git(rest: string): GitSpec | undefined {
	const split = splitLast(rest, "@");
	if (!split) {
		return;
	}
	const [location, reference] = split;
	const scheme = location.startsWith(SSH) ? SSH.length : 0;
	if (scheme === 0 && location.includes("://")) {
		return;
	}
	const slashes = location.slice(scheme).indexOf("//");
	const url = slashes === -1 ? location : location.slice(0, scheme + slashes);
	const dir = slashes === -1 ? undefined : location.slice(scheme + slashes + 2);
	const validDir =
		dir === undefined ||
		(dir !== "" && dir.split("/").every((part) => part !== "" && !part.startsWith(".") && PART_CHARS.test(part)));
	if (!(isGitUrl(url, scheme) && validDir && isReference(reference))) {
		return;
	}
	return dir === undefined ? { kind: "git", url, reference } : { kind: "git", url, dir, reference };
}

function registry(item: string): RegistrySpec | undefined {
	let valid: boolean;
	if (item.startsWith(HTTPS)) {
		const path = withoutQuery(item.slice(HTTPS.length));
		valid = asciiLowercase(path).endsWith(".json") && !WHITESPACE.test(item);
	} else {
		const named = item.startsWith("@") ? splitFirst(item.slice(1), "/") : undefined;
		valid = named !== undefined && isName(named[0]) && isName(named[1]);
	}
	return valid ? { kind: "registry", item } : undefined;
}

function alias(rest: string): Parsed {
	const split = splitFirst(rest, "/");
	if (!split) {
		return { rejected: "expected `@namespace/pack`" };
	}
	const [namespace, packText] = split;
	const tagged = splitFirst(packText, "@");
	if (tagged && !isReference(tagged[1])) {
		return { rejected: "expected `@namespace/pack@tag`" };
	}
	const pack = tagged ? tagged[0] : packText;
	if (!(isName(namespace) && isName(pack))) {
		return { rejected: "namespaces and packs have plain lowercase names" };
	}
	return tagged
		? { kind: "alias", namespace: `@${namespace}`, pack, reference: tagged[1] }
		: { kind: "alias", namespace: `@${namespace}`, pack };
}

const or = (spec: PackSpec | undefined, reason: string): Parsed => spec ?? { rejected: reason };

/** Each form a source can take, tried in cuilo's order; each answers only for the sources of its form. */
const FORMS: readonly ((text: string) => Parsed)[] = [
	(text) =>
		text.startsWith(OFFICIAL)
			? or(official(text.slice(OFFICIAL.length)), "official packs have plain lowercase names")
			: undefined,
	(text) => (text.startsWith(PATH) ? { kind: "path", path: text.slice(PATH.length) } : undefined),
	(text) =>
		["./", "../", "/", ".\\"].some((prefix) => text.startsWith(prefix)) ? { kind: "path", path: text } : undefined,
	(text) =>
		text.startsWith(GITHUB)
			? or(github(text.slice(GITHUB.length)), "expected `gh:owner/repo[/folder]@tag`")
			: undefined,
	(text) =>
		text.startsWith(REGISTRY)
			? or(registry(text.slice(REGISTRY.length)), "expected `registry:https://….json` or `registry:@namespace/name`")
			: undefined,
	(text) => {
		if (!text.startsWith(GIT)) {
			return;
		}
		const rest = text.slice(GIT.length);
		if (rest.startsWith(HTTPS) || rest.startsWith(HTTP)) {
			return { rejected: "`git:` sources use SSH; for HTTPS use `gh:` or a tarball URL" };
		}
		return or(git(rest), "expected `git:<ssh:// or user@host:path URL>[//folder]@tag`");
	},
	(text) => {
		if (!text.startsWith(HTTPS)) {
			return;
		}
		return isTarballUrl(text)
			? { kind: "tarball", url: text }
			: { rejected: "tarball URLs must end in `.tar.gz` or `.tgz`" };
	},
	(text) => (text.startsWith(HTTP) ? { rejected: "packs are only downloaded over HTTPS" } : undefined),
	(text) => (text.startsWith("@") ? alias(text.slice(1)) : undefined),
	(text) => or(official(text), "not an official pack name, path, `gh:`, `https://` or `@namespace/` source"),
];

const invalid = (text: string, reason: string) =>
	new SourceError("invalid", `invalid pack source \`${text}\`: ${reason}`);

/**
 * `text` as a pack source, read exactly as cuilo reads one, without directory listings; throws a `SourceError` with
 * the code `invalid` and cuilo's reason otherwise.
 */
export function parsePackSpec(text: string): PackSpec {
	if (text === "" || utf8Length(text) > MAX_SOURCE || CONTROL.test(text)) {
		throw invalid(text, "must be 1 to 512 printable characters");
	}
	for (const form of FORMS) {
		const parsed = form(text);
		if (parsed && "rejected" in parsed) {
			throw invalid(text, parsed.rejected);
		}
		if (parsed) {
			return parsed;
		}
	}
	throw invalid(text, "not a source");
}

/** The directory listing `text` names, `<namespace>/<pack>` or `<namespace>/<pack>@<version>`; `undefined` otherwise. */
export function parseListedSource(text: string): ListedSpec | undefined {
	const split = splitFirst(text, "@");
	const idText = split ? split[0] : text;
	const versionText = split?.[1].startsWith("v") ? split[1].slice(1) : split?.[1];
	if (versionText !== undefined && !parseVersion(versionText)) {
		return;
	}
	const id = parseListingId(idText);
	if (!id) {
		return;
	}
	const listed: ListedSpec = { kind: "listed", id: idText, ...id };
	return versionText === undefined ? listed : { ...listed, version: versionText };
}

/**
 * `text` as any source cuilo loads a pack from: a pack source, else a directory listing such as `acme/acme-ui`, as
 * `cuilo pack add` reads it. Throws the pack source's `SourceError` when it is neither.
 */
export function parseSource(text: string): PackSource {
	try {
		return parsePackSpec(text);
	} catch (error) {
		const listed = parseListedSource(text);
		if (listed) {
			return listed;
		}
		throw error;
	}
}

/** `source` written as cuilo writes it, e.g. `official:ui` for `ui`; parsing the result gives `source` back. */
export function formatSource(source: PackSource): string {
	switch (source.kind) {
		case "official":
			return `${OFFICIAL}${source.name}`;
		case "path":
			return `${PATH}${source.path}`;
		case "github":
			return `${GITHUB}${source.owner}/${source.repo}${source.dir === undefined ? "" : `/${source.dir}`}@${source.reference}`;
		case "tarball":
			return source.url;
		case "registry":
			return `${REGISTRY}${source.item}`;
		case "git":
			return `${GIT}${source.url}${source.dir === undefined ? "" : `//${source.dir}`}@${source.reference}`;
		case "alias":
			return `${source.namespace}/${source.pack}${source.reference === undefined ? "" : `@${source.reference}`}`;
		default:
			return source.version === undefined ? source.id : `${source.id}@${source.version}`;
	}
}

/** The archive cuilo downloads for a GitHub or tarball source; `undefined` for any other. */
export function archiveUrl(spec: PackSpec): string | undefined {
	if (spec.kind === "github") {
		return `https://codeload.github.com/${spec.owner}/${spec.repo}/tar.gz/${spec.reference}`;
	}
	return spec.kind === "tarball" ? spec.url : undefined;
}

/** The GitHub API archive of a GitHub source, which takes a token where the plain archive does not. */
export function githubApiArchiveUrl(spec: GitHubSpec): string {
	return `https://api.github.com/repos/${spec.owner}/${spec.repo}/tarball/${spec.reference}`;
}

/** The signature cuilo reads beside the tarball at `url`: the same URL with `.minisig` added to its path. */
export function signatureUrl(url: string): string {
	const split = url.search(QUERY_OR_FRAGMENT);
	const at = split === -1 ? url.length : split;
	return `${url.slice(0, at)}.minisig${url.slice(at)}`;
}
