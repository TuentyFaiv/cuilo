import { DirectoryError, fetchDirectoryIndex, parseDirectoryIndex } from "@cuilo/sdk";

import type { DirectoryIndex, NetworkOptions } from "@cuilo/sdk";

const COMMIT = /^[0-9a-f]{40}$/;

/** The index the site shows and where it came from. */
export interface LoadedDirectory {
	index: DirectoryIndex;
	/** The commit of the directory's `index` branch it was read at; for a local file, `CUILO_DIRECTORY_COMMIT`. */
	commit?: string;
	/** `github` when fetched at a commit, `file` for `CUILO_DIRECTORY_INDEX`, `snapshot` for the committed empty one. */
	origin: "github" | "file" | "snapshot";
	/** Why the snapshot stands in, when it does. */
	reason?: string;
}

/** What loading the index reads from its surroundings, so tests can answer for it. */
export interface DirectorySources {
	env: Record<string, string | undefined>;
	/** The `fetch` that reaches GitHub; the global one when left out. */
	fetch?: NetworkOptions["fetch"];
	readFile: (path: string) => Promise<string>;
	snapshot: object;
}

/** The index `CUILO_DIRECTORY_INDEX` names, with `CUILO_DIRECTORY_COMMIT` as its commit when that is one. */
async function fromFile(sources: DirectorySources, path: string): Promise<LoadedDirectory> {
	const commit = sources.env.CUILO_DIRECTORY_COMMIT?.trim();
	return {
		index: parseDirectoryIndex(await sources.readFile(path)),
		commit: commit && COMMIT.test(commit) ? commit : undefined,
		origin: "file",
	};
}

/**
 * The directory index for the build, checked by `@cuilo/sdk` with cuilo's own rules: the file `CUILO_DIRECTORY_INDEX`
 * names, else `index.json` at the commit `CUILO_DIRECTORY_COMMIT` names or the `index` branch is at, fetched from
 * GitHub. When the directory or its index does not exist yet, the committed empty snapshot stands in; when anything
 * else fails, it stands in too, unless `CUILO_DIRECTORY_STRICT=1`, which production builds set, makes the build fail.
 */
export async function loadDirectory(sources: DirectorySources): Promise<LoadedDirectory> {
	const { env } = sources;
	const snapshot = (reason: string): LoadedDirectory => ({
		index: parseDirectoryIndex(sources.snapshot),
		origin: "snapshot",
		reason,
	});
	if (env.CUILO_DIRECTORY_INDEX === "snapshot") {
		return snapshot("CUILO_DIRECTORY_INDEX=snapshot");
	}
	if (env.CUILO_DIRECTORY_INDEX) {
		return await fromFile(sources, env.CUILO_DIRECTORY_INDEX);
	}
	try {
		const { index, commit } = await fetchDirectoryIndex({
			commit: env.CUILO_DIRECTORY_COMMIT?.trim() || undefined,
			githubToken: env.GITHUB_TOKEN || undefined,
			fetch: sources.fetch,
		});
		return { index, commit, origin: "github" };
	} catch (error) {
		const reason = error instanceof Error ? error.message : String(error);
		if (error instanceof DirectoryError && error.code === "missing") {
			return snapshot(`the directory has no index yet (${reason})`);
		}
		if (env.CUILO_DIRECTORY_STRICT === "1") {
			throw new Error(`could not read the community directory, and CUILO_DIRECTORY_STRICT=1: ${reason}`, {
				cause: error,
			});
		}
		return snapshot(reason);
	}
}
