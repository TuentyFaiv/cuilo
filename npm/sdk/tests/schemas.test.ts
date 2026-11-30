import { describe, expect, test } from "bun:test";
import { readdir, readFile } from "node:fs/promises";

import {
	assertValid,
	bundledSchema,
	CUILO_VERSION,
	checkSchema,
	fetchSchema,
	RequestError,
	SCHEMA_NAMES,
	SchemaError,
	SUPPORTED_KEYWORDS,
	schemaUrl,
	ValidationError,
	validate,
	validatePackManifest,
	validatePieceManifest,
	validatePolicy,
	validateProjectConfig,
} from "../src/index.js";
import { schemaKeywords } from "../src/schema/validator.js";

const ROOT = new URL("../../../", import.meta.url);
const SITE_SCHEMAS = new URL("apps/docs/public/schemas/", ROOT);

const readJson = async (url: URL): Promise<unknown> => JSON.parse(await readFile(url, "utf8"));

/** Every schema file the docs site publishes, for every version. */
async function publishedSchemas(): Promise<URL[]> {
	const folders = await readdir(SITE_SCHEMAS);
	const files = await Promise.all(
		folders.map(async (folder) =>
			(await readdir(new URL(`${folder}/`, SITE_SCHEMAS))).map((file) => new URL(`${folder}/${file}`, SITE_SCHEMAS))
		)
	);
	return files.flat().filter((file) => file.pathname.endsWith(".schema.json"));
}

describe("bundled schemas", () => {
	test("are the schemas cuilo.dev publishes for the version the SDK names", async () => {
		for (const name of SCHEMA_NAMES) {
			const published = await readJson(new URL(`v${CUILO_VERSION}/${name}.schema.json`, SITE_SCHEMAS));

			expect(bundledSchema(name)).toEqual(published as Record<string, unknown>);
		}
	});

	test("use exactly the keywords the validator supports, and every one loads", () => {
		const used = new Set(SCHEMA_NAMES.flatMap((name) => schemaKeywords(bundledSchema(name))));

		expect([...used].sort()).toEqual([...SUPPORTED_KEYWORDS].sort());
		for (const name of SCHEMA_NAMES) {
			expect(() => checkSchema(bundledSchema(name))).not.toThrow();
		}
	});

	test("every schema of every published version loads", async () => {
		const files = await publishedSchemas();

		expect(files.length).toBeGreaterThan(SCHEMA_NAMES.length);
		for (const file of files) {
			const schema = await readJson(file);
			expect(
				schemaKeywords(schema).filter((keyword) => !(SUPPORTED_KEYWORDS as readonly string[]).includes(keyword))
			).toEqual([]);
			expect(() => checkSchema(schema)).not.toThrow();
		}
	});

	test("have their URLs on cuilo.dev", () => {
		expect(schemaUrl("pack")).toBe(`https://cuilo.dev/schemas/v${CUILO_VERSION}/pack.schema.json`);
		expect(schemaUrl("policy", "latest")).toBe("https://cuilo.dev/schemas/latest/policy.schema.json");
	});
});

describe("the official packs", () => {
	test("have manifests valid against the bundled schemas", async () => {
		const packs = new URL("packs/", ROOT);
		for (const pack of await readdir(packs)) {
			const manifest = Bun.TOML.parse(await readFile(new URL(`${pack}/pack.toml`, packs), "utf8"));
			expect(validatePackManifest(manifest)).toEqual([]);
			for (const piece of await readdir(new URL(`${pack}/pieces/`, packs))) {
				const text = await readFile(new URL(`${pack}/pieces/${piece}/piece.toml`, packs), "utf8");
				expect({ piece, issues: validatePieceManifest(Bun.TOML.parse(text)) }).toEqual({ piece, issues: [] });
			}
		}
	});
});

describe("validation", () => {
	test("reports each issue at its JSON pointer with a message", () => {
		const issues = validatePackManifest({
			schema_version: -1,
			name: "Acme UI",
			version: "1.0",
			kinds: ["ui", "spaceship"],
			surprise: true,
		});

		expect(issues).toEqual([
			{ pointer: "/schema_version", keyword: "minimum", message: "must be at least 0" },
			{ pointer: "/schema_version", keyword: "format", message: "must be a whole number from 0 to 4294967295" },
			{
				pointer: "/name",
				keyword: "pattern",
				message: '"Acme UI" does not match the pattern `^[a-z](?:[a-z0-9]|-(?=[a-z0-9])){0,63}$`',
			},
			expect.objectContaining({ pointer: "/version", keyword: "pattern" }),
			{
				pointer: "/kinds/1",
				keyword: "oneOf",
				message: 'is "spaceship", but must be one of "ui", "backend", "mobile", "desktop"',
			},
			{ pointer: "/surprise", keyword: "false", message: "is not an allowed property" },
		]);
	});

	test("reports a missing property at its pointer and a wrong type with what it got", () => {
		expect(validatePackManifest({ schema_version: 1, version: "1.0.0" })).toEqual([
			{ pointer: "/name", keyword: "required", message: "is required" },
		]);
		expect(validatePackManifest({ schema_version: "1", name: "acme", version: "1.0.0" })).toEqual([
			{ pointer: "/schema_version", keyword: "type", message: "must be a whole number, not a string" },
		]);
	});

	test("reports the issues of the one form of a nullable value that fits it", () => {
		const issues = validateProjectConfig({ sources: { "@acme": 3 }, registry: { aliases: { ui: null, extra: 1 } } });

		expect(issues.map((found) => `${found.pointer} ${found.keyword}`)).toEqual([
			"/sources/@acme type",
			"/registry/aliases/extra false",
		]);
	});

	test("refuses repeated items where a schema wants them unique", () => {
		const issues = validatePackManifest({ schema_version: 1, name: "acme", version: "1.0.0", kinds: ["ui", "ui"] });

		expect(issues).toEqual([{ pointer: "/kinds/1", keyword: "uniqueItems", message: "repeats item 0" }]);
	});

	test("reads a team policy", () => {
		expect(validatePolicy({ schema_version: 1, packs: { reviewed_only: true } })).toEqual([]);
		expect(validatePolicy({ schema_version: 1, packs: { reviewed_only: "yes" } })).toEqual([
			{ pointer: "/packs/reviewed_only", keyword: "type", message: "must be `true` or `false` or null, not a string" },
		]);
	});

	test("asserts a valid value and throws every issue otherwise", () => {
		const schema = bundledSchema("pack");

		expect(() => assertValid(schema, { schema_version: 1, name: "acme", version: "1.0.0" })).not.toThrow();
		try {
			assertValid(schema, { name: 3 }, "`pack.toml`");
			throw new Error("not thrown");
		} catch (error) {
			expect(error).toBeInstanceOf(ValidationError);
			expect((error as ValidationError).issues.length).toBeGreaterThan(1);
			expect((error as Error).message).toStartWith("`pack.toml` is invalid:\n/schema_version: is required");
		}
	});
});

describe("the validator", () => {
	const dialect = "https://json-schema.org/draft/2020-12/schema";

	test("fails loudly on a keyword, format, dialect or reference it does not support", () => {
		const refused = (schema: unknown) => {
			try {
				checkSchema(schema);
			} catch (error) {
				expect(error).toBeInstanceOf(SchemaError);
				return (error as SchemaError).message;
			}
			throw new Error("accepted");
		};

		expect(refused({ $schema: dialect, properties: { a: { enum: [1] } } })).toStartWith("#/properties/a/enum:");
		expect(refused({ type: "string", format: "email" })).toContain("unsupported format");
		expect(refused({ $schema: "http://json-schema.org/draft-07/schema#" })).toContain("only JSON Schema");
		expect(refused({ $ref: "https://cuilo.dev/schemas/latest/pack.schema.json" })).toContain("within the schema");
		expect(refused({ $ref: "#/$defs/Missing" })).toContain("points to nothing");
		expect(refused({ items: [{ type: "string" }] })).toContain("2020-12");
		expect(refused({ pattern: "(" })).toContain("regular expression");
	});

	test("keeps failing on a schema it refused, without caching half of it", () => {
		const schema = { properties: { a: { type: "string" }, b: { not: {} } } };

		expect(() => validate(schema, {})).toThrow(SchemaError);
		expect(() => validate(schema, {})).toThrow(SchemaError);
	});

	test("follows references, boolean schemas and recursion", () => {
		const schema = {
			$defs: { Tree: { type: "object", properties: { children: { type: "array", items: { $ref: "#/$defs/Tree" } } } } },
			$ref: "#/$defs/Tree",
		};

		expect(validate(schema, { children: [{ children: [] }] })).toEqual([]);
		expect(validate(schema, { children: [{ children: [3] }] })).toEqual([
			{ pointer: "/children/0/children/0", keyword: "type", message: "must be an object, not a whole number" },
		]);
		expect(validate(false, 1)).toEqual([{ pointer: "", keyword: "false", message: "is not allowed here" }]);
	});

	test("escapes property names in pointers", () => {
		const schema = { type: "object", additionalProperties: false };

		expect(validate(schema, { "a/b~c": 1 })).toEqual([
			{ pointer: "/a~1b~0c", keyword: "false", message: "is not an allowed property" },
		]);
	});

	test("counts characters, not UTF-16 units, and reads TOML integers given as bigint", () => {
		expect(validate({ type: "string", maxLength: 1 }, "😀")).toEqual([]);
		expect(validate({ type: "integer", format: "uint32" }, 3n)).toEqual([]);
		expect(validate({ type: "integer", format: "uint32" }, 2n ** 40n)).toHaveLength(1);
	});

	test("bounds int64 as -(2**63) <= v < 2**63, compares big integers exactly and refuses numbers JSON cannot hold", () => {
		const int64 = { type: "integer", format: "int64" };
		const unique = { type: "array", uniqueItems: true };

		expect(validate(int64, -(2 ** 63))).toEqual([]);
		expect(validate(int64, 2 ** 63)).toHaveLength(1);
		expect(validate(int64, -(2n ** 63n))).toEqual([]);
		expect(validate(int64, 2n ** 63n - 1n)).toEqual([]);
		expect(validate(int64, 2n ** 63n)).toHaveLength(1);
		expect(validate(int64, -(2n ** 63n) - 1n)).toHaveLength(1);
		for (const value of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
			expect(validate({ type: "number" }, value)).toEqual([
				{ pointer: "", keyword: "type", message: "must be a number, not a value JSON cannot hold" },
			]);
		}
		expect(validate(unique, [2n ** 60n, 2n ** 60n + 1n])).toEqual([]);
		expect(validate(unique, [2 ** 60, 2n ** 60n])).toHaveLength(1);
		expect(validate({ const: 2 ** 60 }, 2n ** 60n + 1n)).toHaveLength(1);
		expect(validate({ const: 3 }, 3n)).toEqual([]);
	});

	test("stops reading a schema at 1 MiB and cancels the rest", async () => {
		let cancelled = false;
		let sent = 0;
		const chunk = new Uint8Array(65_536).fill(0x20);
		const body = new ReadableStream<Uint8Array>(
			{
				pull(controller) {
					if (sent >= 4 * 1_048_576) {
						controller.close();
						return;
					}
					sent += chunk.byteLength;
					controller.enqueue(chunk);
				},
				cancel() {
					cancelled = true;
				},
			},
			{ highWaterMark: 0 }
		);

		const error = await fetchSchema("pack", { fetch: () => Promise.resolve(new Response(body)) }).catch(
			(thrown: unknown) => thrown
		);

		expect(error).toBeInstanceOf(RequestError);
		expect((error as RequestError).code).toBe("too-large");
		expect(cancelled).toBe(true);
		expect(sent).toBeLessThanOrEqual(1_048_576 + chunk.byteLength);
	});

	test("accepts a schema the caller fetched from cuilo.dev", async () => {
		const asked: string[] = [];
		const schema = await fetchSchema("pack", {
			version: "2.0.0-alpha.1",
			fetch: (url) => {
				asked.push(url);
				return Promise.resolve(Response.json(bundledSchema("pack")));
			},
		});

		expect(asked).toEqual(["https://cuilo.dev/schemas/v2.0.0-alpha.1/pack.schema.json"]);
		expect(validatePackManifest({ schema_version: 1, name: "acme", version: "1.0.0" }, { schema })).toEqual([]);
	});
});
