import type { ValidationIssue } from "../errors/validation.js";
import type { DirectoryIndex } from "./types.js";

import { ValidationError } from "../errors/validation.js";
import { directoryIndexSchema } from "../schema/bundled.js";
import { validate } from "../schema/validator.js";
import { utf8Length } from "../text.js";
import { DIRECTORY_INDEX_SCHEMA_VERSION } from "../version.js";
import { indexIssues } from "./rules.js";

/** The largest `index.json` this SDK reads, as cuilo does: 16 MiB. */
export const MAX_INDEX_BYTES = 16_777_216;

/** Options for checking a directory index. */
export interface IndexCheckOptions {
	/** The schema to check it against instead of the bundled one, e.g. one fetched from cuilo.dev. */
	schema?: unknown;
}

// biome-ignore lint/style/useNamingConvention: the platform's option name
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === "object" && value !== null && !Array.isArray(value);

/**
 * Every issue of `value` as a directory index: the schema's, then, once it fits the schema, the rules cuilo reads an
 * index with. An index of another `schema_version` reports only that, since its fields may differ.
 */
export function validateDirectoryIndex(value: unknown, options: IndexCheckOptions = {}): ValidationIssue[] {
	const version = isRecord(value) ? value.schema_version : undefined;
	if (typeof version === "number" && version !== DIRECTORY_INDEX_SCHEMA_VERSION) {
		return indexIssues({ schema_version: version, repository: "", packs: [] });
	}
	const issues = validate(options.schema ?? directoryIndexSchema, value);
	return issues.length > 0 ? issues : indexIssues(value as DirectoryIndex);
}

/** `input` as JSON text: bytes must be UTF-8 and at most `MAX_INDEX_BYTES`. */
function text(input: string | ArrayBuffer | Uint8Array): string {
	if (typeof input === "string") {
		if (utf8Length(input) > MAX_INDEX_BYTES) {
			throw new RangeError(`the directory index is larger than ${MAX_INDEX_BYTES} bytes`);
		}
		return input;
	}
	if (input.byteLength > MAX_INDEX_BYTES) {
		throw new RangeError(`the directory index is larger than ${MAX_INDEX_BYTES} bytes`);
	}
	return decoder.decode(input);
}

/**
 * `input` as a checked directory index: JSON text or bytes of at most 16 MiB, or an object already parsed. Throws a
 * `ValidationError` with every issue when it is not one, a `RangeError` when it is too large, and a `SyntaxError` or
 * `TypeError` when it is not JSON in UTF-8.
 */
export function parseDirectoryIndex(
	input: string | ArrayBuffer | Uint8Array | object,
	options: IndexCheckOptions = {}
): DirectoryIndex {
	const value: unknown =
		typeof input === "string" || input instanceof ArrayBuffer || input instanceof Uint8Array
			? JSON.parse(text(input))
			: input;
	const issues = validateDirectoryIndex(value, options);
	if (issues.length > 0) {
		throw new ValidationError("the directory index", issues);
	}
	return value as DirectoryIndex;
}
