import type { DirectoryIndex, Tier } from "../directory/types.js";
import type { NetworkOptions } from "../http.js";
import type { AttestedRelease } from "./attestation.js";
import type { Namespace } from "./namespace.js";
import type { AliasSpec, ListedSpec, PackSource, PackSpec, RegistrySpec } from "./spec.js";

import { fetchDirectoryIndex } from "../directory/read.js";
import { latestVersion, meetsTier, tierLabel } from "../directory/search.js";
import { SourceError } from "../errors/source.js";
import { compareVersions, parseVersion } from "../semver.js";
import { attestedFolder, githubRelease, githubSpecRelease, notAttestable } from "./attestation.js";
import { formatNamespace, namespaceAt, parseNamespace } from "./namespace.js";
import { archiveUrl, formatSource, githubApiArchiveUrl, parsePackSpec, parseSource, signatureUrl } from "./spec.js";
import { fetchGitHubTags, versionTags } from "./tags.js";

/** The parts of a project config, `cuilo.json`, that resolving sources reads. */
export interface ProjectSources {
	/** Pack namespaces, e.g. `{ "@acme": "gh:acme/packs@v1.2.0" }`. */
	sources?: Readonly<Record<string, string>>;
	registry?: {
		/** Registry item URLs by namespace, e.g. `{ "@acme": "https://acme.dev/r/{name}.json" }`. */
		namespaces?: Readonly<Record<string, string>>;
	};
}

/** How to resolve a source. */
export interface ResolveOptions extends NetworkOptions {
	/** The project config, for `@namespace/pack` and `registry:@namespace/name` sources. */
	config?: ProjectSources;
	/** The directory index for `<namespace>/<pack>` sources; fetched from GitHub when they need it and it is not given. */
	index?: DirectoryIndex;
	/** The lowest tier a `<namespace>/<pack>` source may have: `reviewed`, the default, or `signed`. */
	tier?: Tier;
	/**
	 * Resolve as cuilo does when it requires attestations, with `--require-attestation`, `signing.attestations` or a
	 * team policy: every pack but an official one must come from a GitHub release tarball, so a `gh:` source, or a
	 * namespace that points to one, resolves to the tarball of its tag's release, and any other source throws a
	 * `SourceError` with the code `attestation`.
	 */
	attestation?: boolean;
}

/** A source resolved to what to download. */
export interface ResolvedSource {
	status: "resolved";
	/** The source as cuilo records it in `cuilo.lock`, e.g. `@acme/ui@v2.0.0` for a tag a namespace chose. */
	source: string;
	/** `archive` for a GitHub repository at a tag or commit, `tarball` for an HTTPS tarball, `registry-item` for JSON. */
	kind: "archive" | "tarball" | "registry-item";
	/** What to download. */
	url: string;
	/** For a GitHub repository, its archive through the GitHub API, which takes a token for private repositories. */
	apiUrl?: string;
	/** For a tarball, the signature cuilo reads beside it when it holds no `pack.sig`. */
	signatureUrl?: string;
	/** The folder of the archive the pack is in, from `gh:owner/repo/folder@tag`. */
	folder?: string;
	/** For a namespace, the pack asked for: `packs/<member>/` in the archive, else the pack at its root by that name. */
	member?: string;
	/** For a namespace written with `@*`, the tag chosen or asked for. */
	tag?: string;
	/** For a directory listing, what the directory pins: the pack must have this digest and be signed by the key with
	 * this id. */
	listing?: { id: string; tier: Tier; version: string; digest: string; signer: string };
	/** With the `attestation` option, the release tarball `url` is, which a GitHub attestation must name. */
	attestation?: AttestedRelease;
}

/** A source that only cuilo itself can load, with why. */
export interface UnresolvedSource {
	status: "unresolved";
	source: string;
	/** `official` packs ship inside cuilo, `path` sources are on the user's disk, and `git` sources need git and SSH. */
	reason: "official" | "path" | "git";
	message: string;
}

/** What a source resolves to. */
export type Resolution = ResolvedSource | UnresolvedSource;

const MESSAGES: Readonly<Record<UnresolvedSource["reason"], string>> = {
	official: "official packs ship inside the cuilo binary, so there is nothing to download",
	path: "folder and tarball paths are on the user's disk, which only cuilo reads",
	git: "`git:` sources are fetched with the user's git over SSH, which only cuilo runs",
};

const unresolved = (source: string, reason: UnresolvedSource["reason"]): UnresolvedSource => ({
	status: "unresolved",
	source,
	reason,
	message: MESSAGES[reason],
});

/** The download of `inner`, a source a namespace points to or a plain one, recorded as `source`. */
function download(inner: PackSpec, source: string, extra: Partial<ResolvedSource>): Resolution {
	switch (inner.kind) {
		case "github":
			return {
				status: "resolved",
				source,
				kind: "archive",
				url: archiveUrl(inner) ?? "",
				apiUrl: githubApiArchiveUrl(inner),
				...(inner.dir === undefined ? {} : { folder: inner.dir }),
				...extra,
			};
		case "tarball":
			return {
				status: "resolved",
				source,
				kind: "tarball",
				url: inner.url,
				signatureUrl: signatureUrl(inner.url),
				...extra,
			};
		case "git":
			return unresolved(source, "git");
		case "path":
			return unresolved(source, "path");
		default:
			return unresolved(source, "official");
	}
}

/**
 * The release tarball cuilo loads for `inner` where attestations are required, recorded as `source`; for a `gh:`
 * source, of the pack `extra.member` names. Throws a `SourceError` when no attestation can name it.
 */
async function attested(
	inner: PackSpec,
	source: string,
	extra: Partial<ResolvedSource>,
	options: ResolveOptions
): Promise<ResolvedSource> {
	let release: (AttestedRelease & { url: string }) | undefined;
	if (inner.kind === "github") {
		release = await githubSpecRelease(inner, extra.member, options);
	} else if (inner.kind === "tarball") {
		release = githubRelease(inner.url);
	}
	if (!release) {
		throw notAttestable(`\`${formatSource(inner)}\``);
	}
	const { url, ...attestation } = release;
	return { status: "resolved", source, kind: "tarball", url, signatureUrl: signatureUrl(url), ...extra, attestation };
}

/**
 * Refuses `spec`, a source of any kind but official or listed, unless it can come from a GitHub release tarball: a
 * `gh:` source at the root of its repository or in a `packs/<name>` folder, a tarball of a GitHub release, or a
 * namespace that points to one of them.
 */
function requireAttestable(spec: PackSpec, config: ProjectSources | undefined): void {
	let target = spec;
	let written = `\`${formatSource(spec)}\``;
	if (spec.kind === "alias") {
		const namespace = namespaceOf(spec, config);
		target = namespace.kind === "tagged" ? namespaceAt(namespace, "<tag>") : namespace.spec;
		written = `\`${formatSource(spec)}\` (\`${formatNamespace(namespace)}\`)`;
	}
	if (target.kind === "github") {
		attestedFolder(target, written);
	} else if (!(target.kind === "tarball" && githubRelease(target.url))) {
		throw notAttestable(written);
	}
}

function registryUrl(spec: RegistrySpec, config: ProjectSources | undefined): string {
	if (spec.item.startsWith("https://")) {
		return spec.item;
	}
	const slash = spec.item.indexOf("/");
	const [namespace, name] = [spec.item.slice(0, slash), spec.item.slice(slash + 1)];
	const template = config?.registry?.namespaces?.[namespace];
	if (template === undefined) {
		throw new SourceError(
			"registry",
			`registry item: \`${namespace}\` is not in \`registry.namespaces\` of the project config`
		);
	}
	const url = template.replaceAll("{name}", name);
	if (!url.startsWith("https://")) {
		throw new SourceError("registry", `registry item: namespace \`${namespace}\` is not an HTTPS URL`);
	}
	return url;
}

function namespaceOf(spec: AliasSpec, config: ProjectSources | undefined): Namespace {
	const target = config?.sources?.[spec.namespace];
	if (target === undefined) {
		throw new SourceError(
			"unknown-namespace",
			`namespace \`${spec.namespace}\` is not configured; add it to \`sources\` in the project config`
		);
	}
	return parseNamespace(target);
}

/** The newest version tag of `spec`'s pack in the tagged namespace `namespace`. */
async function newestTag(spec: AliasSpec, namespace: Namespace, options: ResolveOptions): Promise<string | undefined> {
	if (namespace.spec.kind !== "github") {
		return;
	}
	const tags = await fetchGitHubTags(namespace.spec.owner, namespace.spec.repo, options);
	const newest = versionTags(tags, spec.pack).at(-1);
	if (!newest) {
		throw new SourceError(
			"no-tags",
			`\`${formatNamespace(namespace)}\` has no version tags for \`${formatSource(spec)}\``
		);
	}
	return newest.tag;
}

async function resolveAlias(spec: AliasSpec, options: ResolveOptions): Promise<Resolution> {
	const source = formatSource(spec);
	const namespace = namespaceOf(spec, options.config);
	if (namespace.kind === "tagged" && spec.reference === undefined) {
		const tag = await newestTag(spec, namespace, options);
		return tag === undefined ? unresolved(source, "git") : resolveAlias({ ...spec, reference: tag }, options);
	}
	if (namespace.kind === "fixed" && spec.reference !== undefined) {
		throw new SourceError(
			"namespace",
			`\`${source}\` names a tag, but namespace \`${spec.namespace}\` points to one version, \`${formatSource(namespace.spec)}\`; write it with \`@*\`, e.g. \`gh:acme/packs@*\`, to choose among its tags`
		);
	}
	const inner = spec.reference === undefined ? namespace.spec : namespaceAt(namespace, spec.reference);
	if (inner.kind === "official" || inner.kind === "registry" || inner.kind === "alias") {
		throw new SourceError(
			"namespace",
			`namespace \`${spec.namespace}\` must point to a folder, \`gh:\`, \`git:\` or \`https://\` source`
		);
	}
	const tag = namespace.kind === "tagged" && spec.reference !== undefined ? { tag: spec.reference } : {};
	return options.attestation
		? await attested(inner, source, { member: spec.pack, ...tag }, options)
		: download(inner, source, { member: spec.pack, ...tag });
}

function chosenVersion(spec: ListedSpec, pack: DirectoryIndex["packs"][number]) {
	if (spec.version === undefined) {
		const latest = latestVersion(pack);
		if (!latest) {
			throw new SourceError("version", `the pack directory lists no version of \`${spec.id}\``);
		}
		return latest;
	}
	const wanted = parseVersion(spec.version);
	const found = pack.versions.find((listed) => {
		const version = parseVersion(listed.version);
		return wanted && version && compareVersions(wanted, version) === 0;
	});
	if (!found) {
		const listed = pack.versions.map((version) => version.version).join(", ");
		throw new SourceError(
			"version",
			`the pack directory lists no version ${spec.version} of \`${spec.id}\`; it lists ${listed}`
		);
	}
	return found;
}

async function resolveListed(spec: ListedSpec, options: ResolveOptions): Promise<Resolution> {
	const index = options.index ?? (await fetchDirectoryIndex(options)).index;
	const pack = index.packs.find((listed) => listed.id === spec.id);
	if (!pack) {
		throw new SourceError(
			"not-listed",
			`the pack directory lists no \`${spec.id}\`; find packs with \`cuilo pack search\``
		);
	}
	if (!meetsTier(pack.tier, options.tier)) {
		throw new SourceError(
			"tier",
			`\`${spec.id}\` is ${tierLabel(pack.tier)} in the pack directory: it passed the directory's automatic checks, but no one reviewed it; pass \`tier: "signed"\` to load packs that are signed but not reviewed`
		);
	}
	const chosen = chosenVersion(spec, pack);
	let tarball: PackSpec | undefined;
	try {
		tarball = parsePackSpec(chosen.source);
	} catch {
		tarball = undefined;
	}
	if (tarball?.kind !== "tarball") {
		throw new SourceError(
			"version",
			`the pack directory lists \`${spec.id}\` ${chosen.version} at \`${chosen.source}\`, which is not an \`https://\` tarball`
		);
	}
	const listing = { id: spec.id, tier: pack.tier, version: chosen.version, digest: chosen.digest, signer: pack.signer };
	return options.attestation
		? await attested(tarball, tarball.url, { listing }, options)
		: download(tarball, tarball.url, { listing });
}

/**
 * What `source` downloads, as cuilo resolves it: a GitHub repository to its archive, an HTTPS tarball to itself and
 * its `.sig`, a registry item to its URL, `@namespace/pack` through the project config's `sources` (listing a
 * GitHub repository's tags for a namespace written with `@*`), and `<namespace>/<pack>` to the tarball, digest and key
 * the directory pins. Official packs, paths and `git:` sources resolve to an `UnresolvedSource` saying why. With
 * `attestation`, every source but an official pack resolves to a GitHub release tarball or throws. Throws a
 * `SourceError` for a source cuilo would refuse.
 */
export async function resolveSource(source: string | PackSource, options: ResolveOptions = {}): Promise<Resolution> {
	const spec = typeof source === "string" ? parseSource(source) : source;
	const text = formatSource(spec);
	if (options.attestation && spec.kind !== "official" && spec.kind !== "listed") {
		requireAttestable(spec, options.config);
	}
	switch (spec.kind) {
		case "official":
			return unresolved(text, "official");
		case "path":
			return unresolved(text, "path");
		case "registry":
			return { status: "resolved", source: text, kind: "registry-item", url: registryUrl(spec, options.config) };
		case "alias":
			return await resolveAlias(spec, options);
		case "listed":
			return await resolveListed(spec, options);
		default:
			return options.attestation ? await attested(spec, text, {}, options) : download(spec, text, {});
	}
}
