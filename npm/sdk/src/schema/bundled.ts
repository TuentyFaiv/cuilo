import type { JsonSchemaObject } from "./validator.js";

import config from "../../../../apps/docs/public/schemas/v2.0.0-alpha.2/config.schema.json" with { type: "json" };
import directoryIndex from "../../../../apps/docs/public/schemas/v2.0.0-alpha.2/directory-index.schema.json" with {
	type: "json",
};
import listing from "../../../../apps/docs/public/schemas/v2.0.0-alpha.2/listing.schema.json" with { type: "json" };
import lock from "../../../../apps/docs/public/schemas/v2.0.0-alpha.2/lock.schema.json" with { type: "json" };
import pack from "../../../../apps/docs/public/schemas/v2.0.0-alpha.2/pack.schema.json" with { type: "json" };
import piece from "../../../../apps/docs/public/schemas/v2.0.0-alpha.2/piece.schema.json" with { type: "json" };
import policy from "../../../../apps/docs/public/schemas/v2.0.0-alpha.2/policy.schema.json" with { type: "json" };
import userConfig from "../../../../apps/docs/public/schemas/v2.0.0-alpha.2/user-config.schema.json" with {
	type: "json",
};
import { CUILO_VERSION, SCHEMAS_URL } from "../version.js";

/** The name of one of cuilo's published JSON Schemas, as in `pack.schema.json`. */
export type SchemaName =
	| "config"
	| "directory-index"
	| "listing"
	| "lock"
	| "pack"
	| "piece"
	| "policy"
	| "user-config";

/** Every schema this SDK bundles, by name. */
export const SCHEMA_NAMES: readonly SchemaName[] = [
	"config",
	"directory-index",
	"listing",
	"lock",
	"pack",
	"piece",
	"policy",
	"user-config",
];

/** `cuilo.json` or `cuilo.toml`, the project config. */
export const configSchema: JsonSchemaObject = config;
/** The community directory's `index.json`. */
export const directoryIndexSchema: JsonSchemaObject = directoryIndex;
/** A directory listing, `listings/<namespace>/<name>.toml`. */
export const listingSchema: JsonSchemaObject = listing;
/** `cuilo.lock`. */
export const lockSchema: JsonSchemaObject = lock;
/** `pack.toml`. */
export const packSchema: JsonSchemaObject = pack;
/** `piece.toml`. */
export const pieceSchema: JsonSchemaObject = piece;
/** `cuilo.policy.toml`, a team policy. */
export const policySchema: JsonSchemaObject = policy;
/** The user config, `config.toml` in cuilo's config folder. */
export const userConfigSchema: JsonSchemaObject = userConfig;

/** The bundled schema called `name`, as published for cuilo `CUILO_VERSION`. */
export function bundledSchema(name: SchemaName): JsonSchemaObject {
	const schemas: Readonly<Record<SchemaName, JsonSchemaObject>> = {
		config,
		"directory-index": directoryIndex,
		listing,
		lock,
		pack,
		piece,
		policy,
		"user-config": userConfig,
	};
	return schemas[name];
}

/** Where cuilo.dev publishes the schema `name` of cuilo `version`, or of the newest release with `latest`. */
export function schemaUrl(name: SchemaName, version: string = CUILO_VERSION): string {
	const folder = version === "latest" ? "latest" : `v${version}`;
	return `${SCHEMAS_URL}/${folder}/${name}.schema.json`;
}
