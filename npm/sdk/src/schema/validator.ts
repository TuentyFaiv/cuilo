import type { ValidationIssue } from "../errors/validation.js";

import { SchemaError, ValidationError } from "../errors/validation.js";

/** A JSON Schema object, as parsed from JSON. */
export type JsonSchemaObject = { readonly [keyword: string]: unknown };

/** The JSON Schema dialect cuilo's schemas declare, and the only one this validator reads. */
export const SCHEMA_DIALECT = "https://json-schema.org/draft/2020-12/schema";

/** Every keyword the validator supports: exactly the ones cuilo's published schemas use. */
export const SUPPORTED_KEYWORDS = [
	"$defs",
	"$ref",
	"$schema",
	"additionalProperties",
	"anyOf",
	"const",
	"default",
	"description",
	"format",
	"items",
	"maxLength",
	"minItems",
	"minLength",
	"minimum",
	"oneOf",
	"pattern",
	"patternProperties",
	"properties",
	"required",
	"title",
	"type",
	"uniqueItems",
] as const;

/** Every `format` the validator checks, as cuilo reads such numbers. */
export const SUPPORTED_FORMATS = ["int64", "uint32"] as const;

type TypeName = "array" | "boolean" | "integer" | "null" | "number" | "object" | "string";
type Format = (typeof SUPPORTED_FORMATS)[number];

const TYPE_NAMES: ReadonlySet<string> = new Set<TypeName>([
	"array",
	"boolean",
	"integer",
	"null",
	"number",
	"object",
	"string",
]);
const KEYWORDS: ReadonlySet<string> = new Set(SUPPORTED_KEYWORDS);
const FORMATS: ReadonlySet<string> = new Set(SUPPORTED_FORMATS);
const UINT32_MAX = 4_294_967_295;
/** 2**63: an int64 is at least its negative and below it. */
const INT64_BOUND = 9_223_372_036_854_775_808n;
/** The longest string a message quotes in full. */
const MAX_QUOTED = 80;

/** A compiled schema node; boolean schemas compile to `always`. */
interface Node {
	pointer: string;
	always?: boolean;
	ref?: Node;
	refText?: string;
	types?: readonly TypeName[];
	constant?: { value: unknown };
	pattern?: { source: string; regex: RegExp };
	minLength?: number;
	maxLength?: number;
	minimum?: number;
	minItems?: number;
	uniqueItems?: boolean;
	format?: Format;
	properties?: ReadonlyMap<string, Node>;
	patternProperties?: readonly { source: string; regex: RegExp; node: Node }[];
	additionalProperties?: Node;
	required?: readonly string[];
	items?: Node;
	anyOf?: readonly Node[];
	oneOf?: readonly Node[];
}

/** Compiled schemas, by the schema object they came from; filled only once a whole schema compiles. */
const compiled = new WeakMap<object, Node>();

/** What compiling one schema shares: its root, for references, and the nodes compiled so far. */
interface Context {
	root: JsonSchemaObject;
	seen: Map<object, Node>;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === "object" && value !== null && !Array.isArray(value);

const escapePointer = (segment: string) => segment.replaceAll("~", "~0").replaceAll("/", "~1");
const child = (pointer: string, segment: string | number) => `${pointer}/${escapePointer(String(segment))}`;

/** `value` as a message shows it: JSON, cut short when long. */
function shown(value: unknown): string {
	const text = typeof value === "bigint" ? value.toString() : (JSON.stringify(value) ?? String(value));
	return text.length > MAX_QUOTED ? `${text.slice(0, MAX_QUOTED)}…` : text;
}

function regex(pointer: string, source: unknown): { source: string; regex: RegExp } {
	if (typeof source !== "string") {
		throw new SchemaError(pointer, "a pattern must be a string");
	}
	try {
		return { source, regex: new RegExp(source, "u") };
	} catch (error) {
		throw new SchemaError(pointer, `\`${source}\` is not an ECMAScript regular expression: ${String(error)}`);
	}
}

function count(pointer: string, value: unknown): number {
	if (typeof value !== "number" || !Number.isInteger(value) || value < 0) {
		throw new SchemaError(pointer, "must be a whole number of at least 0");
	}
	return value;
}

function types(pointer: string, value: unknown): TypeName[] {
	const list = Array.isArray(value) ? value : [value];
	if (list.length === 0 || !list.every((name) => typeof name === "string" && TYPE_NAMES.has(name))) {
		throw new SchemaError(pointer, `\`type\` must name JSON types, not ${shown(value)}`);
	}
	return list as TypeName[];
}

function schemaList(pointer: string, value: unknown, context: Context): Node[] {
	if (!Array.isArray(value) || value.length === 0) {
		throw new SchemaError(pointer, "must be a non-empty array of schemas");
	}
	return value.map((schema, index) => compileNode(schema, child(pointer, index), context));
}

function schemaMap(pointer: string, value: unknown, context: Context): Map<string, Node> {
	if (!isRecord(value)) {
		throw new SchemaError(pointer, "must be an object of schemas");
	}
	return new Map(
		Object.entries(value).map(([key, schema]) => [key, compileNode(schema, child(pointer, key), context)])
	);
}

/** One segment of the JSON pointer in `ref`, decoded. */
function unescapeSegment(pointer: string, ref: string, segment: string): string {
	try {
		return decodeURIComponent(segment).replaceAll("~1", "/").replaceAll("~0", "~");
	} catch {
		throw new SchemaError(pointer, `\`${ref}\` is not a valid JSON pointer`);
	}
}

/** The schema `$ref` points to in the schema being compiled. */
function target(pointer: string, ref: unknown, context: Context): { schema: unknown; at: string } {
	if (typeof ref !== "string" || !ref.startsWith("#")) {
		throw new SchemaError(pointer, `only references within the schema are supported, not ${shown(ref)}`);
	}
	const fragment = ref.slice(1);
	if (fragment !== "" && !fragment.startsWith("/")) {
		throw new SchemaError(pointer, `\`${ref}\` is not a JSON pointer; anchors are not supported`);
	}
	let schema: unknown = context.root;
	for (const segment of fragment === "" ? [] : fragment.slice(1).split("/")) {
		const key = unescapeSegment(pointer, ref, segment);
		schema = isRecord(schema) || Array.isArray(schema) ? (schema as Record<string, unknown>)[key] : undefined;
		if (schema === undefined) {
			throw new SchemaError(pointer, `\`${ref}\` points to nothing in the schema`);
		}
	}
	return { schema, at: ref };
}

type Compile = (node: Node, value: unknown, pointer: string, context: Context) => void;
type Keyword = (typeof SUPPORTED_KEYWORDS)[number];

/** How each keyword but `default`, which may hold anything, compiles into a node. */
const COMPILERS: Readonly<Record<Exclude<Keyword, "default">, Compile>> = {
	// biome-ignore lint/style/useNamingConvention: a JSON Schema keyword
	$defs: (_, value, pointer, context) => {
		schemaMap(pointer, value, context);
	},
	// biome-ignore lint/style/useNamingConvention: a JSON Schema keyword
	$ref: (node, value, pointer, context) => {
		const { schema, at } = target(pointer, value, context);
		node.refText = at;
		node.ref = compileNode(schema, at, context);
	},
	// biome-ignore lint/style/useNamingConvention: a JSON Schema keyword
	$schema: (_, value, pointer) => {
		if (value !== SCHEMA_DIALECT) {
			throw new SchemaError(pointer, `only JSON Schema ${SCHEMA_DIALECT} is supported, not ${shown(value)}`);
		}
	},
	additionalProperties: (node, value, pointer, context) => {
		node.additionalProperties = compileNode(value, pointer, context);
	},
	anyOf: (node, value, pointer, context) => {
		node.anyOf = schemaList(pointer, value, context);
	},
	const: (node, value) => {
		node.constant = { value };
	},
	description: (_, value, pointer) => {
		if (typeof value !== "string") {
			throw new SchemaError(pointer, "must be a string");
		}
	},
	format: (node, value, pointer) => {
		if (typeof value !== "string" || !FORMATS.has(value)) {
			throw new SchemaError(pointer, `unsupported format ${shown(value)}; supported: ${SUPPORTED_FORMATS.join(", ")}`);
		}
		node.format = value as Format;
	},
	items: (node, value, pointer, context) => {
		if (Array.isArray(value)) {
			throw new SchemaError(pointer, "an array of `items` is not JSON Schema 2020-12");
		}
		node.items = compileNode(value, pointer, context);
	},
	maxLength: (node, value, pointer) => {
		node.maxLength = count(pointer, value);
	},
	minItems: (node, value, pointer) => {
		node.minItems = count(pointer, value);
	},
	minLength: (node, value, pointer) => {
		node.minLength = count(pointer, value);
	},
	minimum: (node, value, pointer) => {
		if (typeof value !== "number") {
			throw new SchemaError(pointer, "must be a number");
		}
		node.minimum = value;
	},
	oneOf: (node, value, pointer, context) => {
		node.oneOf = schemaList(pointer, value, context);
	},
	pattern: (node, value, pointer) => {
		node.pattern = regex(pointer, value);
	},
	patternProperties: (node, value, pointer, context) => {
		node.patternProperties = [...schemaMap(pointer, value, context)].map(([source, schema]) => ({
			...regex(child(pointer, source), source),
			node: schema,
		}));
	},
	properties: (node, value, pointer, context) => {
		node.properties = schemaMap(pointer, value, context);
	},
	required: (node, value, pointer) => {
		if (!(Array.isArray(value) && value.every((name) => typeof name === "string"))) {
			throw new SchemaError(pointer, "must be an array of property names");
		}
		node.required = value;
	},
	title: (_, value, pointer) => {
		if (typeof value !== "string") {
			throw new SchemaError(pointer, "must be a string");
		}
	},
	type: (node, value, pointer) => {
		node.types = types(pointer, value);
	},
	uniqueItems: (node, value, pointer) => {
		if (typeof value !== "boolean") {
			throw new SchemaError(pointer, "must be `true` or `false`");
		}
		node.uniqueItems = value;
	},
};

function compileNode(schema: unknown, pointer: string, context: Context): Node {
	if (typeof schema === "boolean") {
		return { pointer, always: schema };
	}
	if (!isRecord(schema)) {
		throw new SchemaError(pointer, `a schema must be an object or a boolean, not ${shown(schema)}`);
	}
	const known = context.seen.get(schema);
	if (known) {
		return known;
	}
	const node: Node = { pointer };
	context.seen.set(schema, node);
	for (const [keyword, value] of Object.entries(schema)) {
		if (!KEYWORDS.has(keyword)) {
			throw new SchemaError(
				child(pointer, keyword),
				`unsupported keyword \`${keyword}\`; @cuilo/sdk validates only ${SUPPORTED_KEYWORDS.join(", ")}`
			);
		}
		if (keyword !== "default") {
			COMPILERS[keyword as Exclude<Keyword, "default">](node, value, child(pointer, keyword), context);
		}
	}
	return node;
}

/** The compiled form of `schema`, compiled once and kept only when all of it compiles. */
function compileRoot(schema: unknown): Node {
	if (typeof schema === "boolean") {
		return { pointer: "#", always: schema };
	}
	if (!isRecord(schema)) {
		throw new SchemaError("#", `a schema must be an object or a boolean, not ${shown(schema)}`);
	}
	const known = compiled.get(schema);
	if (known) {
		return known;
	}
	const node = compileNode(schema, "#", { root: schema, seen: new Map() });
	compiled.set(schema, node);
	return node;
}

function typeOf(value: unknown): TypeName | "unknown" {
	if (value === null) {
		return "null";
	}
	if (Array.isArray(value)) {
		return "array";
	}
	if (typeof value === "bigint" || (typeof value === "number" && Number.isInteger(value))) {
		return "integer";
	}
	if (typeof value === "number") {
		return Number.isFinite(value) ? "number" : "unknown";
	}
	const name = typeof value;
	return name === "boolean" || name === "string" || name === "object" ? name : "unknown";
}

function hasType(name: TypeName, value: unknown): boolean {
	const actual = typeOf(value);
	return name === actual || (name === "number" && actual === "integer");
}

const ARTICLES: Readonly<Record<TypeName | "unknown", string>> = {
	array: "an array",
	boolean: "`true` or `false`",
	integer: "a whole number",
	null: "null",
	number: "a number",
	object: "an object",
	string: "a string",
	unknown: "a value JSON cannot hold",
};

const isNumeric = (value: unknown): value is number | bigint => typeof value === "number" || typeof value === "bigint";

/** Whether two numbers are the same value, comparing a `bigint` exactly rather than rounded to a `number`. */
function sameNumber(a: number | bigint, b: number | bigint): boolean {
	if (typeof a === "number" && typeof b === "number") {
		return a === b;
	}
	const whole = typeof a === "bigint" ? a : (b as bigint);
	const other = typeof a === "bigint" ? b : a;
	return typeof other === "bigint" ? other === whole : Number.isInteger(other) && BigInt(other) === whole;
}

function equal(a: unknown, b: unknown): boolean {
	if (isNumeric(a) && isNumeric(b)) {
		return sameNumber(a, b);
	}
	if (Array.isArray(a) && Array.isArray(b)) {
		return a.length === b.length && a.every((item, index) => equal(item, b[index]));
	}
	if (isRecord(a) && isRecord(b)) {
		const keys = Object.keys(a);
		return keys.length === Object.keys(b).length && keys.every((key) => Object.hasOwn(b, key) && equal(a[key], b[key]));
	}
	return a === b;
}

interface Check {
	node: Node;
	value: unknown;
	pointer: string;
	issues: ValidationIssue[];
}

const issue = (check: Check, keyword: string, message: string, pointer = check.pointer) =>
	check.issues.push({ pointer, keyword, message });

function checkString(check: Check, text: string): void {
	const { node } = check;
	const { length } = [...text];
	if (node.minLength !== undefined && length < node.minLength) {
		issue(
			check,
			"minLength",
			node.minLength === 1 ? "must not be empty" : `must have at least ${node.minLength} characters`
		);
	}
	if (node.maxLength !== undefined && length > node.maxLength) {
		issue(check, "maxLength", `must have at most ${node.maxLength} characters`);
	}
	if (node.pattern && !node.pattern.regex.test(text)) {
		issue(check, "pattern", `${shown(text)} does not match the pattern \`${node.pattern.source}\``);
	}
}

/** Whether `value` fits `format`; comparing a `number` with a `bigint` bound is exact, so 2**63 itself is refused. */
function fitsFormat(format: Format, value: number | bigint): boolean {
	const whole = typeof value === "bigint" || Number.isInteger(value);
	if (format === "uint32") {
		return whole && value >= 0 && value <= UINT32_MAX;
	}
	return whole && -INT64_BOUND <= value && value < INT64_BOUND;
}

function checkNumber(check: Check, value: number | bigint): void {
	const { node } = check;
	if (node.minimum !== undefined && value < node.minimum) {
		issue(check, "minimum", `must be at least ${node.minimum}`);
	}
	if (node.format && !fitsFormat(node.format, value)) {
		const range = node.format === "uint32" ? `from 0 to ${UINT32_MAX}` : "that fits in 64 bits";
		issue(check, "format", `must be a whole number ${range}`);
	}
}

/** Checks the property `key` of the object `check` looks at against what its schema says of that name. */
function checkProperty(check: Check, key: string, value: unknown): void {
	const { node, issues } = check;
	const pointer = child(check.pointer, key);
	const named = node.properties?.get(key);
	const patterned = node.patternProperties?.filter((entry) => entry.regex.test(key)) ?? [];
	if (named) {
		checkNode({ node: named, value, pointer, issues });
	}
	for (const entry of patterned) {
		checkNode({ node: entry.node, value, pointer, issues });
	}
	if (!named && patterned.length === 0 && node.additionalProperties) {
		const message = node.patternProperties ? "is not an allowed property name" : "is not an allowed property";
		checkNode({ node: node.additionalProperties, value, pointer, issues }, message);
	}
}

function checkObject(check: Check, object: Record<string, unknown>): void {
	for (const name of check.node.required ?? []) {
		if (!Object.hasOwn(object, name)) {
			issue(check, "required", "is required", child(check.pointer, name));
		}
	}
	for (const [key, value] of Object.entries(object)) {
		checkProperty(check, key, value);
	}
}

function checkArray(check: Check, array: readonly unknown[]): void {
	const { node, pointer, issues } = check;
	if (node.minItems !== undefined && array.length < node.minItems) {
		issue(check, "minItems", `must have at least ${node.minItems} item${node.minItems === 1 ? "" : "s"}`);
	}
	if (node.uniqueItems) {
		for (const [index, item] of array.entries()) {
			const first = array.findIndex((other) => equal(other, item));
			if (first < index) {
				issue(check, "uniqueItems", `repeats item ${first}`, child(pointer, index));
			}
		}
	}
	if (node.items) {
		for (const [index, item] of array.entries()) {
			checkNode({ node: node.items, value: item, pointer: child(pointer, index), issues });
		}
	}
}

/** What a branch of `anyOf` or `oneOf` accepts, for a message. */
function describe(node: Node): string {
	if (node.refText) {
		return node.refText.split("/").at(-1) ?? node.refText;
	}
	if (node.constant) {
		return shown(node.constant.value);
	}
	return node.types?.join(" or ") ?? node.pointer;
}

/** The issues a failed `anyOf` or `oneOf` reports: the one branch whose type fits, else what the branches accept. */
function branchIssues(check: Check, keyword: string, branches: readonly Node[], results: ValidationIssue[][]) {
	const constants = branches.every((branch) => branch.constant);
	if (constants) {
		issue(check, keyword, `is ${shown(check.value)}, but must be one of ${branches.map(describe).join(", ")}`);
		return;
	}
	const fitting = results.filter(
		(issues) =>
			!issues.some(
				(found) => found.pointer === check.pointer && (found.keyword === "type" || found.keyword === "const")
			)
	);
	const [only] = fitting;
	if (fitting.length === 1 && only) {
		check.issues.push(...only);
		return;
	}
	issue(check, keyword, `must be one of: ${branches.map(describe).join(", ")}`);
}

function checkBranches(check: Check): void {
	const { node, value, pointer } = check;
	for (const [keyword, branches] of [
		["anyOf", node.anyOf],
		["oneOf", node.oneOf],
	] as const) {
		if (!branches) {
			continue;
		}
		const results = branches.map((branch) => {
			const issues: ValidationIssue[] = [];
			checkNode({ node: branch, value, pointer, issues });
			return issues;
		});
		const passed = results.filter((issues) => issues.length === 0).length;
		if (passed === 0) {
			branchIssues(check, keyword, branches, results);
		} else if (keyword === "oneOf" && passed > 1) {
			issue(check, keyword, `matches ${passed} of its forms, but must match exactly one`);
		}
	}
}

function checkNode(check: Check, falseMessage = "is not allowed here"): void {
	const { node, value } = check;
	if (node.always !== undefined) {
		if (!node.always) {
			issue(check, "false", falseMessage);
		}
		return;
	}
	if (node.ref) {
		checkNode({ ...check, node: node.ref });
	}
	if (node.types && !node.types.some((name) => hasType(name, value))) {
		const wanted = node.types.map((name) => ARTICLES[name]).join(" or ");
		issue(check, "type", `must be ${wanted}, not ${ARTICLES[typeOf(value)]}`);
		return;
	}
	if (node.constant && !equal(node.constant.value, value)) {
		issue(check, "const", `is ${shown(value)}, but must be ${shown(node.constant.value)}`);
	}
	if (typeof value === "string") {
		checkString(check, value);
	} else if (typeof value === "number" || typeof value === "bigint") {
		checkNumber(check, value);
	} else if (Array.isArray(value)) {
		checkArray(check, value);
	} else if (isRecord(value)) {
		checkObject(check, value);
	}
	checkBranches(check);
}

/**
 * Checks that the validator can apply `schema` faithfully: JSON Schema 2020-12 with only the keywords and formats
 * cuilo's schemas use, and references within the schema. Throws a `SchemaError` naming the first part it cannot.
 */
export function checkSchema(schema: unknown): void {
	compileRoot(schema);
}

/**
 * Every issue of `value` against `schema`, in document order; empty when `value` is valid. A `number` with no
 * fraction counts as an integer, so `1.0` and `1e3` from `JSON.parse` pass where cuilo's serde refuses them, and
 * integers past 2**53 are already rounded; pass a `bigint` for an exact check.
 */
export function validate(schema: unknown, value: unknown): ValidationIssue[] {
	const issues: ValidationIssue[] = [];
	checkNode({ node: compileRoot(schema), value, pointer: "", issues });
	return issues;
}

/** Throws a `ValidationError` listing every issue unless `value` is valid against `schema`. */
export function assertValid<T = unknown>(schema: unknown, value: unknown, what = "the value"): asserts value is T {
	const issues = validate(schema, value);
	if (issues.length > 0) {
		throw new ValidationError(what, issues);
	}
}

const SCHEMA_MAPS: ReadonlySet<string> = new Set(["$defs", "patternProperties", "properties"]);
const SCHEMA_LISTS: ReadonlySet<string> = new Set(["anyOf", "oneOf"]);
const SCHEMA_VALUES: ReadonlySet<string> = new Set(["additionalProperties", "items"]);

/** The schemas inside `value`, the value of `keyword`. */
function subschemas(keyword: string, value: unknown): unknown[] {
	if (SCHEMA_MAPS.has(keyword)) {
		return isRecord(value) ? Object.values(value) : [];
	}
	if (SCHEMA_LISTS.has(keyword)) {
		return Array.isArray(value) ? value : [];
	}
	return SCHEMA_VALUES.has(keyword) ? [value] : [];
}

/** Every keyword `schema` uses, sorted; for checking a new schema against `SUPPORTED_KEYWORDS`. */
export function schemaKeywords(schema: unknown): string[] {
	const found = new Set<string>();
	const pending: unknown[] = [schema];
	while (pending.length > 0) {
		const node = pending.pop();
		for (const [keyword, value] of Object.entries(isRecord(node) ? node : {})) {
			found.add(keyword);
			pending.push(...subschemas(keyword, value));
		}
	}
	return [...found].sort();
}
