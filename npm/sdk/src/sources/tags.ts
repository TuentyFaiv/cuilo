import type { ListingSource } from "../directory/types.js";
import type { NetworkOptions } from "../http.js";
import type { SemVer } from "../semver.js";

import { isRepository } from "../directory/rules.js";
import { SourceError } from "../errors/source.js";
import { GITHUB_API, getText, MAX_API_BYTES, RequestError, repositoryPath } from "../http.js";
import { compareVersions, formatVersion, parseVersion } from "../semver.js";
import { quoted } from "../text.js";
import { isReference, signatureUrl } from "./spec.js";

/** A version tag of a repository and the version it names. */
export interface VersionTag {
	/** The version, e.g. `1.2.0`. */
	version: string;
	/** The tag, e.g. `v1.2.0` or `cards/v1.2.0`. */
	tag: string;
}

/** A version of a listed pack that `cuilo pack publish` released on GitHub. */
export interface ListingRelease extends VersionTag {
	/** The release tarball, `<name>-<version>.tar.gz`. */
	url: string;
	/** Its signature, the tarball's URL with `.minisig` added. */
	signatureUrl: string;
}

/** The most versions the directory keeps of one pack. */
const MAX_VERSIONS = 100;
const TAG_REF = "refs/tags/";

/** A tag with the version it names. */
interface Tagged {
	parsed: SemVer;
	tag: string;
}

/** Each of `tags` that `read` finds a version in, with that version. */
function tagged(tags: readonly string[], read: (tag: string) => SemVer | undefined): Tagged[] {
	return tags.flatMap((tag) => {
		const parsed = read(tag);
		return parsed ? [{ parsed, tag }] : [];
	});
}

/** `sorted` without each entry whose version the one before it has, as Rust's `dedup_by` keeps the first. */
function distinct(sorted: readonly Tagged[]): Tagged[] {
	return sorted.filter((entry, index) => {
		const previous = sorted[index - 1];
		return previous === undefined || compareVersions(entry.parsed, previous.parsed) !== 0;
	});
}

function compareTags(a: Tagged, b: Tagged): number {
	if (a.tag === b.tag) {
		return 0;
	}
	return a.tag < b.tag ? -1 : 1;
}

/** The version `tag` names for `member`: `v1.2.0` or `1.2.0`, or `<member>/v1.2.0` in a collection tagged pack by pack. */
export function tagVersion(tag: string, member: string): SemVer | undefined {
	const own = tag.startsWith(`${member}/`) ? tag.slice(member.length + 1) : tag;
	return parseVersion(own.startsWith("v") ? own.slice(1) : own);
}

/**
 * The versions `tags` name for `member`, lowest first, as a namespace written with `@*` reads them: the member's own
 * `<member>/v…` tags when it has any, else the repository's `v…` tags. Of those, a tag no source can name, such as
 * one with build metadata, `v1.0.1+build.5`, is left out.
 */
export function versionTags(tags: readonly string[], member: string): VersionTag[] {
	const own = tags.filter((tag) => tag.startsWith(`${member}/`));
	const chosen = (own.length > 0 ? own : tags.filter((tag) => !tag.includes("/"))).filter(isReference);
	const sorted = tagged(chosen, (tag) => tagVersion(tag, member)).sort(
		(a, b) => compareVersions(a.parsed, b.parsed) || compareTags(a, b)
	);
	return distinct(sorted).map((entry) => ({ version: formatVersion(entry.parsed), tag: entry.tag }));
}

/**
 * How `cuilo pack publish` starts the tags of the pack `name` in `folder` of its repository: `v` at the top,
 * `<member>/v` for a pack in `packs/<member>`, and `<name>/v` in any other folder.
 */
export function releaseTagPrefix(name: string, folder?: string | null): string {
	if (folder === undefined || folder === null) {
		return "v";
	}
	const member = folder.startsWith("packs/") ? folder.slice("packs/".length) : undefined;
	return member !== undefined && !member.includes("/") ? `${member}/v` : `${name}/v`;
}

/** The tarball `cuilo pack publish` uploads to the release `tag` of `repository` for `version` of `name`. */
export function releaseUrl(repository: string, tag: string, name: string, version: string): string {
	return `https://github.com/${repository}/releases/download/${tag}/${name}-${version}.tar.gz`;
}

/** `repository` split into owner and name; throws a `SourceError` unless it is `owner/name` of a GitHub repository. */
export function ownerAndName(repository: string): [string, string] {
	if (!isRepository(repository)) {
		throw new SourceError("invalid", `\`${quoted(repository)}\` is not a GitHub repository, \`owner/name\``);
	}
	const slash = repository.indexOf("/");
	return [repository.slice(0, slash), repository.slice(slash + 1)];
}

/**
 * The releases a listing whose source is a GitHub repository points to, newest first and at most 100, from its
 * repository's `tags`, as the directory reads them: each tag that starts as `cuilo pack publish` names them and
 * names a version. Empty for a listing of tarballs; throws a `SourceError` when `source.github` is not
 * `owner/name`.
 */
export function listingReleases(
	listing: { name: string; source: ListingSource },
	tags: readonly string[]
): ListingRelease[] {
	const repository = listing.source.github;
	if (typeof repository !== "string") {
		return [];
	}
	ownerAndName(repository);
	const prefix = releaseTagPrefix(listing.name, listing.source.folder);
	const read = (tag: string) => (tag.startsWith(prefix) ? parseVersion(tag.slice(prefix.length)) : undefined);
	const newestFirst = tagged(tags, read).sort((a, b) => compareVersions(b.parsed, a.parsed));
	return distinct(newestFirst)
		.slice(0, MAX_VERSIONS)
		.map(({ parsed, tag }) => {
			const version = formatVersion(parsed);
			const url = releaseUrl(repository, tag, listing.name, version);
			return { version, tag, url, signatureUrl: signatureUrl(url) };
		});
}

/**
 * The tags of the GitHub repository `owner/repo`, from the GitHub API, as cuilo lists them. Throws a `SourceError`:
 * `invalid`, before any request, when `owner/repo` is not a GitHub repository, and `fetch` when the request fails or
 * the answer is larger than 16 MiB.
 */
export async function fetchGitHubTags(owner: string, repo: string, options: NetworkOptions = {}): Promise<string[]> {
	ownerAndName(`${owner}/${repo}`);
	const url = `${GITHUB_API}/repos/${repositoryPath(owner, repo)}/git/matching-refs/tags`;
	let refs: unknown;
	try {
		refs = JSON.parse(await getText(url, "application/vnd.github+json", MAX_API_BYTES, options));
	} catch (error) {
		const message = error instanceof RequestError ? error.message : `\`${url}\` did not list tags`;
		throw new SourceError("fetch", message, { cause: error });
	}
	if (!Array.isArray(refs)) {
		throw new SourceError("fetch", `\`${url}\` did not list tags`);
	}
	return refs
		.map((entry: unknown) =>
			typeof entry === "object" && entry !== null ? (entry as { ref?: unknown }).ref : undefined
		)
		.filter((ref): ref is string => typeof ref === "string" && ref.startsWith(TAG_REF))
		.map((ref) => ref.slice(TAG_REF.length));
}

/** The releases of a listing whose source is a GitHub repository, with its tags from the GitHub API. */
export async function fetchListingReleases(
	listing: { name: string; source: ListingSource },
	options: NetworkOptions = {}
): Promise<ListingRelease[]> {
	const repository = listing.source.github;
	if (typeof repository !== "string") {
		return [];
	}
	const [owner, repo] = ownerAndName(repository);
	return listingReleases(listing, await fetchGitHubTags(owner, repo, options));
}
