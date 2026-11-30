import { trimWhitespace, utf8Length } from "../text.js";

/** The longest license expression cuilo accepts. */
const MAX_LICENSE = 100;

const TOKENS = /\(|\)|[^\s()]+/gu;
const LICENSE = /^(?:(?:DocumentRef-[A-Za-z0-9.-]+:)?LicenseRef-[A-Za-z0-9.-]+|[A-Za-z0-9.-]+\+?)$/;
const EXCEPTION = /^(?:(?:DocumentRef-[A-Za-z0-9.-]+:)?AdditionRef-[A-Za-z0-9.-]+|[A-Za-z0-9.-]+)$/;
const OPERATORS: ReadonlySet<string> = new Set(["AND", "OR", "WITH"]);

/** Reads an SPDX expression's tokens from `at`, returning where the part it read ends, or -1 when it is invalid. */
type Reader = (tokens: readonly string[], at: number) => number;

const identifier = (pattern: RegExp, token: string | undefined) =>
	token !== undefined && !OPERATORS.has(token) && pattern.test(token);

/** A license, a license `WITH` an exception, or a parenthesized expression. */
const factor: Reader = (tokens, at) => {
	if (tokens[at] === "(") {
		const end = expression(tokens, at + 1);
		return end !== -1 && tokens[end] === ")" ? end + 1 : -1;
	}
	if (!identifier(LICENSE, tokens[at])) {
		return -1;
	}
	const operator = at + 1;
	if (tokens[operator] !== "WITH") {
		return operator;
	}
	const exception = operator + 1;
	return identifier(EXCEPTION, tokens[exception]) ? exception + 1 : -1;
};

/** Parts that `read` reads, joined by `operator`. */
function joined(read: Reader, operator: string): Reader {
	return (tokens, at) => {
		let end = read(tokens, at);
		while (end !== -1 && tokens[end] === operator) {
			end = read(tokens, end + 1);
		}
		return end;
	};
}

const term = joined(factor, "AND");
const disjunction = joined(term, "OR");

/** Terms joined by `OR`: a whole expression. */
function expression(tokens: readonly string[], at: number): number {
	return disjunction(tokens, at);
}

/**
 * Why `license` is not an SPDX license expression cuilo could accept, or `undefined`. Only its syntax is checked:
 * cuilo also checks each identifier against the SPDX license list, which this SDK does not bundle.
 */
export function licenseProblem(license: string): string | undefined {
	if (trimWhitespace(license) !== license || license === "" || utf8Length(license) > MAX_LICENSE) {
		return `\`license\` must be an SPDX expression of at most ${MAX_LICENSE} characters, such as \`MIT\``;
	}
	const tokens = license.match(TOKENS) ?? [];
	return expression(tokens, 0) === tokens.length ? undefined : `\`license\` \`${license}\` is not an SPDX expression`;
}
