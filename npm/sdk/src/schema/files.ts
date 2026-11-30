import type { Listing } from "../directory/types.js";
import type { ValidationIssue } from "../errors/validation.js";
import type { NetworkOptions } from "../http.js";
import type { SchemaName } from "./bundled.js";
import type { JsonSchemaObject } from "./validator.js";

import { listingIssues } from "../directory/rules.js";
import { getText } from "../http.js";
import {
	configSchema,
	listingSchema,
	lockSchema,
	packSchema,
	pieceSchema,
	policySchema,
	schemaUrl,
	userConfigSchema,
} from "./bundled.js";
import { checkSchema, validate } from "./validator.js";

/** The most bytes `fetchSchema` reads of a schema: 1 MiB, many times the largest cuilo publishes. */
const MAX_SCHEMA_BYTES = 1_048_576;

/** Which schema to check a file against. */
export interface FileCheckOptions {
	/** A schema to use instead of the bundled one, e.g. another version's, fetched from cuilo.dev. */
	schema?: unknown;
}

/** The issues of `value`, a parsed `cuilo.json` or `cuilo.toml`, against the project config schema. */
export function validateProjectConfig(value: unknown, options: FileCheckOptions = {}): ValidationIssue[] {
	return validate(options.schema ?? configSchema, value);
}

/** The issues of `value`, a parsed user config, against its schema. */
export function validateUserConfig(value: unknown, options: FileCheckOptions = {}): ValidationIssue[] {
	return validate(options.schema ?? userConfigSchema, value);
}

/** The issues of `value`, a parsed `cuilo.lock`, against its schema. */
export function validateLockfile(value: unknown, options: FileCheckOptions = {}): ValidationIssue[] {
	return validate(options.schema ?? lockSchema, value);
}

/** The issues of `value`, a parsed `pack.toml`, against its schema. */
export function validatePackManifest(value: unknown, options: FileCheckOptions = {}): ValidationIssue[] {
	return validate(options.schema ?? packSchema, value);
}

/** The issues of `value`, a parsed `piece.toml`, against its schema. */
export function validatePieceManifest(value: unknown, options: FileCheckOptions = {}): ValidationIssue[] {
	return validate(options.schema ?? pieceSchema, value);
}

/** The issues of `value`, a parsed `cuilo.policy.toml`, against its schema. */
export function validatePolicy(value: unknown, options: FileCheckOptions = {}): ValidationIssue[] {
	return validate(options.schema ?? policySchema, value);
}

/** Which schema to check a listing against, and where it sits. */
export interface ListingCheckOptions extends FileCheckOptions {
	/** Its path in the directory repository, e.g. `listings/acme/acme-ui.toml`, which must match its id. */
	path?: string;
}

/**
 * The issues of `value`, a parsed directory listing: its schema's, then, once it fits the schema, the rules the
 * directory checks listings with, such as plain-text descriptions and `https://` URLs.
 */
export function validateListing(value: unknown, options: ListingCheckOptions = {}): ValidationIssue[] {
	const issues = validate(options.schema ?? listingSchema, value);
	return issues.length > 0 ? issues : listingIssues(value as Listing, options.path);
}

/** Which version of a schema to fetch, and how. */
export interface FetchSchemaOptions extends NetworkOptions {
	/** The cuilo version, e.g. `2.0.0-alpha.1`, or `latest`; the SDK's `CUILO_VERSION` by default. */
	version?: string;
}

/**
 * Fetches the schema `name` of a cuilo version from cuilo.dev, and checks the validator can apply it, so it can be
 * passed as `schema` to the `validate…` functions. Throws a `RequestError` when the request fails or the schema is
 * larger than 1 MiB, and a `SchemaError` when it uses a keyword the SDK lacks.
 */
export async function fetchSchema(name: SchemaName, options: FetchSchemaOptions = {}): Promise<JsonSchemaObject> {
	const text = await getText(schemaUrl(name, options.version), "application/json", MAX_SCHEMA_BYTES, options);
	const schema: unknown = JSON.parse(text);
	checkSchema(schema);
	return schema as JsonSchemaObject;
}
