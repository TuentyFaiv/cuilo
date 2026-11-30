import type { DirectoryErrorCode } from "../errors/source.js";
import type { NetworkOptions } from "../http.js";
import type { DirectoryIndex } from "./types.js";

import { DirectoryError } from "../errors/source.js";
import { GITHUB_API, getBytes, getText, RequestError, repositoryPath } from "../http.js";
import { MAX_INDEX_BYTES, parseDirectoryIndex } from "./parse.js";
import { isRepository } from "./rules.js";

/** The community directory's repository on GitHub. */
export const DIRECTORY_REPOSITORY = "TuentyFaiv/cuilo-directory";

/** The branch of the directory that holds only `index.json`, which its CI writes. */
export const DIRECTORY_INDEX_BRANCH = "index";

const RAW = "https://raw.githubusercontent.com";
const NOT_FOUND = 404;
const NO_SUCH_COMMIT = 422;
const COMMIT = /^[0-9a-f]{40}$/;
/** The most bytes read of the GitHub API's answer naming a commit, which is 40 hex digits. */
const MAX_COMMIT_BYTES = 1024;

/** Where to read the directory index from, and how. */
export interface FetchIndexOptions extends NetworkOptions {
	/** Read `index.json` from this `https://` URL instead of the community directory on GitHub. */
	url?: string;
	/** Read the `index` branch at this commit instead of asking GitHub which commit it is at. */
	commit?: string;
	/** The directory repository, `owner/name`, instead of `TuentyFaiv/cuilo-directory`. */
	repository?: string;
	/** The schema to check the index against instead of the bundled one. */
	schema?: unknown;
}

/** A checked directory index and where it was read. */
export interface LoadedDirectory {
	index: DirectoryIndex;
	/** The URL `index.json` was read from. */
	url: string;
	/** The commit of the `index` branch it was read at, when read from GitHub. */
	commit?: string;
}

function code(error: RequestError, github: boolean): DirectoryErrorCode {
	if (error.code !== "http") {
		return error.code;
	}
	return github && (error.status === NOT_FOUND || error.status === NO_SUCH_COMMIT) ? "missing" : "http";
}

/** Runs `request`, turning a failed request into a `DirectoryError`. */
async function directoryRequest<T>(request: () => Promise<T>, github: boolean): Promise<T> {
	try {
		return await request();
	} catch (error) {
		if (!(error instanceof RequestError)) {
			throw error;
		}
		throw new DirectoryError(code(error, github), error.message, { cause: error, status: error.status });
	}
}

async function indexCommit(owner: string, name: string, options: NetworkOptions): Promise<string> {
	const url = `${GITHUB_API}/repos/${repositoryPath(owner, name)}/commits/${DIRECTORY_INDEX_BRANCH}`;
	const answer = await directoryRequest(
		() => getText(url, "application/vnd.github.sha", MAX_COMMIT_BYTES, options),
		true
	);
	const commit = answer.trim();
	if (!COMMIT.test(commit)) {
		throw new DirectoryError("invalid", `${url} gave no commit`);
	}
	return commit;
}

async function download(url: string, github: boolean, options: FetchIndexOptions): Promise<DirectoryIndex> {
	const bytes = await directoryRequest(() => getBytes(url, "application/json", MAX_INDEX_BYTES, options), github);
	try {
		return parseDirectoryIndex(bytes, { schema: options.schema });
	} catch (error) {
		const reason = error instanceof Error ? error.message : String(error);
		throw new DirectoryError("invalid", `${url}: ${reason}`, { cause: error });
	}
}

/**
 * Reads and checks the community directory's index as cuilo.dev does: asks the GitHub API which commit the `index`
 * branch is at, then reads `index.json` at that commit from raw.githubusercontent.com, so the result names the
 * commit it shows. With `url`, reads that `index.json` instead. Throws a `DirectoryError`, with the code `missing`
 * when GitHub answers that the directory or its `index` branch does not exist yet.
 */
export async function fetchDirectoryIndex(options: FetchIndexOptions = {}): Promise<LoadedDirectory> {
	if (options.url !== undefined) {
		if (!options.url.startsWith("https://")) {
			throw new TypeError(`the directory index URL must be an \`https://\` URL, not \`${options.url}\``);
		}
		return { index: await download(options.url, false, options), url: options.url };
	}
	const repository = options.repository ?? DIRECTORY_REPOSITORY;
	if (!isRepository(repository)) {
		throw new TypeError(`\`${repository}\` is not a GitHub repository, \`owner/name\``);
	}
	if (options.commit !== undefined && !COMMIT.test(options.commit)) {
		throw new TypeError(`\`${options.commit}\` is not a commit id`);
	}
	const [owner = "", name = ""] = repository.split("/");
	const commit = options.commit ?? (await indexCommit(owner, name, options));
	const url = `${RAW}/${repositoryPath(owner, name)}/${commit}/index.json`;
	return { index: await download(url, true, options), url, commit };
}
