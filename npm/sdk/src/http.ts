import { bare, Http, ServiceError } from "fetchzen";

import type { HttpFetch } from "fetchzen";

/** How the SDK reaches the network; every request goes through fetchzen. */
export interface NetworkOptions {
	/** The `fetch` to send requests with instead of the global one, e.g. a fake in tests or one that caches. */
	fetch?: HttpFetch;
	/** A GitHub token, sent only to `api.github.com`, for private repositories and a higher rate limit. */
	githubToken?: string;
	/** How many milliseconds each request may take; 15 000 by default. */
	timeout?: number;
	/** Aborts every request. */
	signal?: AbortSignal;
}

/** The GitHub REST API. */
export const GITHUB_API = "https://api.github.com";

/** The most bytes the SDK reads of one answer of the GitHub API: 16 MiB. */
export const MAX_API_BYTES = 16_777_216;

const TIMEOUT_MS = 15_000;

/** Why a request failed: the server answered with an error, no server answered, or the answer was too large. */
export type RequestErrorCode = "http" | "network" | "too-large";

/** A request that failed, with the HTTP status when a server answered. */
export class RequestError extends Error {
	/** What went wrong. */
	readonly code: RequestErrorCode;
	/** The status the server answered; `undefined` when none answered. */
	readonly status: number | undefined;

	constructor(url: string, code: RequestErrorCode, details: { status?: number; limit?: number; cause?: unknown } = {}) {
		const reason = details.cause instanceof Error ? details.cause.message : String(details.cause);
		const messages: Readonly<Record<RequestErrorCode, string>> = {
			http: `${url} answered HTTP ${details.status}`,
			network: `${url} could not be reached: ${reason}`,
			"too-large": `${url} is larger than ${details.limit} bytes`,
		};
		super(messages[code], { cause: details.cause });
		this.name = "RequestError";
		this.code = code;
		this.status = details.status;
	}
}

/** Two URL path segments, `owner/repo`, each percent-encoded. */
export function repositoryPath(owner: string, repo: string): string {
	return `${encodeURIComponent(owner)}/${encodeURIComponent(repo)}`;
}

function headers(url: string, accept: string, options: NetworkOptions): Record<string, string> {
	const sent: Record<string, string> = { accept };
	if (options.githubToken && url.startsWith(`${GITHUB_API}/`)) {
		sent.authorization = `Bearer ${options.githubToken}`;
	}
	return sent;
}

function failure(url: string, error: unknown, options: NetworkOptions): unknown {
	if (options.signal?.aborted || error instanceof RequestError) {
		return error;
	}
	if (error instanceof ServiceError) {
		error.response?.body?.cancel().catch(() => undefined);
		return new RequestError(url, "http", { status: error.response?.status ?? error.status, cause: error });
	}
	return new RequestError(url, "network", { cause: error });
}

/** All of `body`, reading no more than `limit` bytes: past that, cancels it and throws a `RequestError`. */
async function readAtMost(url: string, body: ReadableStream<Uint8Array> | null, limit: number): Promise<Uint8Array> {
	if (!body) {
		return new Uint8Array();
	}
	const reader = body.getReader();
	const chunks: Uint8Array[] = [];
	let length = 0;
	for (;;) {
		// biome-ignore lint/performance/noAwaitInLoops: each chunk is read after the one before, to stop at the limit
		const { done, value } = await reader.read();
		if (done) {
			break;
		}
		length += value.byteLength;
		if (length > limit) {
			await reader.cancel().catch(() => undefined);
			throw new RequestError(url, "too-large", { limit });
		}
		chunks.push(value);
	}
	const bytes = new Uint8Array(length);
	let offset = 0;
	for (const chunk of chunks) {
		bytes.set(chunk, offset);
		offset += chunk.byteLength;
	}
	return bytes;
}

/**
 * The body at `url`, asking for `accept`, read as it arrives and never past `limit` bytes; throws a `RequestError`
 * unless the server answers with a 2xx status and at most `limit` bytes.
 */
export async function getBytes(
	url: string,
	accept: string,
	limit: number,
	options: NetworkOptions
): Promise<Uint8Array> {
	const client = Http.create("", {
		preset: bare,
		cache: false,
		fetch: options.fetch,
		timeout: options.timeout ?? TIMEOUT_MS,
	});
	try {
		const body = await client.get(url, {
			headers: headers(url, accept, options),
			responseType: "stream",
			signal: options.signal,
		});
		return await readAtMost(url, body, limit);
	} catch (error) {
		throw failure(url, error, options);
	}
}

// biome-ignore lint/style/useNamingConvention: the platform's option name
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** The UTF-8 text at `url`, of at most `limit` bytes. */
export async function getText(url: string, accept: string, limit: number, options: NetworkOptions): Promise<string> {
	return decoder.decode(await getBytes(url, accept, limit, options));
}
