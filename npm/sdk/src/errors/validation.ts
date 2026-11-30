/** One way a value breaks a schema or one of cuilo's rules. */
export interface ValidationIssue {
	/** JSON pointer (RFC 6901) to the value, e.g. `/packs/0/description`; `""` for the whole value. */
	pointer: string;
	/** The schema keyword or cuilo rule that failed, e.g. `pattern` or `plain-text`. */
	keyword: string;
	/** What is wrong, in a sentence. */
	message: string;
}

/** `issues` as lines, each led by its pointer. */
export function formatIssues(issues: readonly ValidationIssue[]): string {
	return issues.map((issue) => `${issue.pointer || "/"}: ${issue.message}`).join("\n");
}

/** A value that is not valid, with every issue found. */
export class ValidationError extends Error {
	/** Every issue found, in document order. */
	readonly issues: readonly ValidationIssue[];

	constructor(what: string, issues: readonly ValidationIssue[]) {
		super(`${what} is invalid:\n${formatIssues(issues)}`);
		this.name = "ValidationError";
		this.issues = issues;
	}
}

/** A JSON Schema this SDK cannot apply faithfully, such as one with a keyword it does not support. */
export class SchemaError extends Error {
	/** JSON pointer to the part of the schema at fault, e.g. `#/$defs/Name/format`. */
	readonly schemaPointer: string;

	constructor(schemaPointer: string, message: string) {
		super(`${schemaPointer}: ${message}`);
		this.name = "SchemaError";
		this.schemaPointer = schemaPointer;
	}
}
