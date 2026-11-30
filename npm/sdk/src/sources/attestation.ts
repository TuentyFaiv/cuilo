import type { NetworkOptions } from "../http.js";
import type { GitHubSpec } from "./spec.js";

import { SourceError } from "../errors/source.js";
import { GITHUB_API, getText, MAX_API_BYTES, RequestError, repositoryPath } from "../http.js";
import { formatVersion } from "../semver.js";
import { asciiLowercase, utf8Length } from "../text.js";
import { formatSource, isPart } from "./spec.js";
import { ownerAndName, tagVersion } from "./tags.js";

/** A pack's release tarball on GitHub, which an attestation from its repository, made from the release's tag, must name. */
export interface AttestedRelease {
	/** The repository whose attestation must name the tarball, `owner/name` in lowercase. */
	repository: string;
	/** The release's tag, which the attestation must have been made from. */
	tag: string;
	/** The tarball's file name, e.g. `acme-ui-1.2.0.tar.gz`. */
	file: string;
}

/** A release tarball and its URL, `https://github.com/<owner>/<name>/releases/download/<tag>/<file>`. */
type Release = AttestedRelease & { url: string };

/** What requires attestations, as errors name it. */
const WHY = "the `attestation` option";
const GITHUB = "https://github.com/";
const COLLECTION_DIR = "packs";
const MAX_FILE_NAME = 255;
/** Owner, repository, `releases`, `download`, then the tag and file. */
const RELEASE_PARTS = 5;
const QUERY_OR_FRAGMENT = /[?#]/;
const TARBALL_NAME_CHARS = /^[A-Za-z0-9_.+-]+$/;
const TARBALL_SUFFIXES = [".tar.gz", ".tgz"];

const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === "object" && value !== null && !Array.isArray(value);

/** Whether `name` is the file name of a pack tarball: `.tar.gz` or `.tgz`, without folders or a leading `.`. */
function isTarballName(name: string): boolean {
	return (
		!name.startsWith(".") &&
		utf8Length(name) <= MAX_FILE_NAME &&
		TARBALL_NAME_CHARS.test(name) &&
		TARBALL_SUFFIXES.some((suffix) => asciiLowercase(name).endsWith(suffix))
	);
}

/** The release `tag` of `owner/repo` and its `file`. */
function releaseOf(owner: string, repo: string, tag: string, file: string): Release {
	return {
		repository: asciiLowercase(`${owner}/${repo}`),
		tag,
		file,
		url: `${GITHUB}${owner}/${repo}/releases/download/${tag}/${file}`,
	};
}

/** The error for `written`, a source no attestation can name. */
export function notAttestable(written: string): SourceError {
	return new SourceError(
		"attestation",
		`${written} is not a release of a GitHub repository, so it has no GitHub attestation, and ${WHY} requires one for every pack but official ones; load the pack from the tarball that \`cuilo pack publish\` uploads to its repository's release, e.g. \`https://github.com/<owner>/<repo>/releases/download/<tag>/<name>-<version>.tar.gz\`, or from a \`gh:\` source`
	);
}

/** The release tarball at `url` when it is one on GitHub's releases, as cuilo reads such a URL. */
export function githubRelease(url: string): Release | undefined {
	if (!url.startsWith(GITHUB) || QUERY_OR_FRAGMENT.test(url)) {
		return;
	}
	const parts = url.slice(GITHUB.length).split("/");
	const [owner = "", repo = "", releases, download] = parts;
	const rest = parts.slice(RELEASE_PARTS - 1).join("/");
	const slash = rest.lastIndexOf("/");
	if (parts.length < RELEASE_PARTS || releases !== "releases" || download !== "download" || slash === -1) {
		return;
	}
	const [tag, file] = [rest.slice(0, slash), rest.slice(slash + 1)];
	const valid = isPart(owner) && isPart(repo) && tag !== "" && !tag.split("/").includes("") && isTarballName(file);
	return valid ? { ...releaseOf(owner, repo, tag, file), url } : undefined;
}

/**
 * The pack name of `spec`'s folder, `packs/<name>`, whose release tarball stands for it; `undefined` at the root of
 * its repository. Throws a `SourceError` for any other folder, which no release tarball stands for.
 */
export function attestedFolder(spec: GitHubSpec, written: string): string | undefined {
	if (spec.dir === undefined) {
		return;
	}
	const name = spec.dir.startsWith(`${COLLECTION_DIR}/`) ? spec.dir.slice(COLLECTION_DIR.length + 1) : undefined;
	if (name !== undefined && !name.includes("/")) {
		return name;
	}
	throw new SourceError(
		"attestation",
		`${written} loads the folder \`${spec.dir}\` of \`${spec.owner}/${spec.repo}\`, and ${WHY} requires a GitHub attestation of a release tarball, which cuilo finds for a folder only when it is \`${COLLECTION_DIR}/<name>\`, the folder of the pack \`<name>\`; load the pack from its release tarball's URL, e.g. \`https://github.com/${spec.owner}/${spec.repo}/releases/download/${spec.reference}/<name>-<version>.tar.gz\``
	);
}

/**
 * The name of the one pack tarball of the GitHub release of `spec`'s tag, from the GitHub API: a `.tar.gz` or `.tgz`
 * asset, named for the version the tag names for `pack`, or for the tag alone.
 */
async function releaseTarball(spec: GitHubSpec, pack: string | undefined, options: NetworkOptions): Promise<string> {
	const { owner, repo, reference: tag } = spec;
	ownerAndName(`${owner}/${repo}`);
	const tagPath = tag.split("/").map(encodeURIComponent).join("/");
	const url = `${GITHUB_API}/repos/${repositoryPath(owner, repo)}/releases/tags/${tagPath}`;
	let release: unknown;
	try {
		release = JSON.parse(await getText(url, "application/vnd.github+json", MAX_API_BYTES, options));
	} catch (error) {
		const reason = error instanceof Error ? error.message : String(error);
		const message = error instanceof RequestError ? error.message : `\`${url}\` did not describe a release: ${reason}`;
		throw new SourceError("fetch", message, { cause: error });
	}
	const parsed = (pack === undefined ? undefined : tagVersion(tag, pack)) ?? tagVersion(tag, "");
	const version = parsed && formatVersion(parsed);
	const assets = isRecord(release) && Array.isArray(release.assets) ? release.assets : [];
	const tarballs = assets
		.flatMap((asset: unknown) => (isRecord(asset) && typeof asset.name === "string" ? [asset.name] : []))
		.filter(isTarballName)
		.filter((name) => !version || name.endsWith(`-${version}.tar.gz`) || name.endsWith(`-${version}.tgz`));
	const [only] = tarballs;
	if (tarballs.length === 1 && only !== undefined) {
		return only;
	}
	throw new SourceError(
		"attestation",
		tarballs.length === 0
			? `the GitHub release \`${tag}\` of \`${owner}/${repo}\` has no pack tarball, such as the \`<name>-<version>.tar.gz\` that \`cuilo pack publish\` uploads, so there is no attestation of \`gh:${owner}/${repo}@${tag}\` to check`
			: `the GitHub release \`${tag}\` of \`${owner}/${repo}\` has several pack tarballs (${tarballs.join(", ")}); load the one you want by its URL, \`https://github.com/${owner}/${repo}/releases/download/${tag}/<file>\``
	);
}

/**
 * The release tarball cuilo loads for `spec` where attestations are required: `<pack>-<version>.tar.gz` of its tag's
 * release for the pack that `member`, from a namespace, or a `packs/<name>` folder names when the tag names its
 * version, else the release's one pack tarball, from the GitHub API.
 */
export async function githubSpecRelease(
	spec: GitHubSpec,
	member: string | undefined,
	options: NetworkOptions
): Promise<Release> {
	const written = `\`${formatSource(spec)}\``;
	const folder = attestedFolder(spec, written);
	if (folder !== undefined && member !== undefined && folder !== member) {
		throw new SourceError("attestation", `no pack \`${member}\` at ${written}, the folder of the pack \`${folder}\``);
	}
	const pack = folder ?? member;
	const version = pack === undefined ? undefined : tagVersion(spec.reference, pack);
	const file =
		pack !== undefined && version !== undefined
			? `${pack}-${formatVersion(version)}.tar.gz`
			: await releaseTarball(spec, pack, options);
	return releaseOf(spec.owner, spec.repo, spec.reference, file);
}
