import type { GitHubSpec, GitSpec, PackSpec } from "./spec.js";

import { SourceError } from "../errors/source.js";
import { formatSource, parsePackSpec } from "./spec.js";

/** What a namespace in the project config's `sources` points to. */
export type Namespace =
	/** One version of each pack in it: a folder, a tarball, or a repository at one tag or commit. */
	| { kind: "fixed"; spec: PackSpec }
	/** A `gh:` or `git:` repository written with `@*`, whose version tags each hold a version. */
	| { kind: "tagged"; spec: GitHubSpec | GitSpec };

/** The reference a namespace written with `@*` stands for. */
const ANY_TAG = "*";
const TAGGED_SUFFIX = `@${ANY_TAG}`;

/**
 * The namespace `target`, a value of `sources` in `cuilo.json` such as `gh:acme/packs@v1.2.0` or `gh:acme/packs@*`,
 * read as cuilo reads it; throws a `SourceError` with the code `invalid` otherwise.
 */
export function parseNamespace(target: string): Namespace {
	if (!target.endsWith(TAGGED_SUFFIX)) {
		return { kind: "fixed", spec: parsePackSpec(target) };
	}
	const repository = target.slice(0, -TAGGED_SUFFIX.length);
	let spec: PackSpec | undefined;
	try {
		spec = parsePackSpec(`${repository}@0`);
	} catch {
		spec = undefined;
	}
	if (spec?.kind === "github" || spec?.kind === "git") {
		return { kind: "tagged", spec };
	}
	throw new SourceError(
		"invalid",
		`invalid pack source \`${target}\`: \`@*\` lists the tags of a \`gh:\` or \`git:\` repository, e.g. \`gh:acme/packs@*\``
	);
}

/** The source `namespace` points to at `reference`: a tagged repository at that tag, or a fixed one as it is. */
export function namespaceAt(namespace: Namespace, reference: string): PackSpec {
	const { spec } = namespace;
	return spec.kind === "github" || spec.kind === "git" ? { ...spec, reference } : spec;
}

/** `namespace` as the project config writes it, e.g. `gh:acme/packs@*`. */
export function formatNamespace(namespace: Namespace): string {
	return formatSource(namespace.kind === "tagged" ? namespaceAt(namespace, ANY_TAG) : namespace.spec);
}
