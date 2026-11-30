import { describe, expect, test } from "bun:test";
import { readdir, readFile } from "node:fs/promises";

import { licenseProblem } from "../src/directory/spdx.js";
import { compareVersions, formatVersion, parseVersion, validateListing } from "../src/index.js";
import { httpsUrl, isKeyId, isLogin, isPublicKey, plain } from "../src/text.js";
import cases from "./fixtures/rust-cases.json" with { type: "json" };

const KEY = "RWRoNVPtXUMWT93TXAEzSgMQZZO8ItvIHAOjovCmL8xjnEh0Jbz/QIcL";
/** What only Node has: its modules, `require`, `process` and `Buffer`. */
const NODE_ONLY = /from "node:|require\(|\bprocess\.|\bBuffer\b/;

describe("text rules, as cuilo's Rust tests check them", () => {
	test(cases.plainText.from, () => {
		for (const text of cases.plainText.valid) {
			expect(plain("`description`", text, cases.plainText.max)).toBeUndefined();
		}
		for (const text of cases.plainText.invalid) {
			expect({ text, problem: plain("`description`", text, cases.plainText.max) }).toMatchObject({
				problem: expect.any(String),
			});
		}
		const { text, max, message } = cases.plainText.tooLong;
		expect(plain("`description`", text, max)).toBe(message);
	});

	test(cases.httpsUrls.from, () => {
		for (const url of cases.httpsUrls.valid) {
			expect(httpsUrl("`homepage`", url, cases.httpsUrls.max)).toBeUndefined();
		}
		for (const url of cases.httpsUrls.invalid) {
			expect({ url, problem: httpsUrl("`homepage`", url, cases.httpsUrls.max) }).toMatchObject({
				problem: expect.any(String),
			});
		}
	});

	test(cases.keys.from, () => {
		const { logins, publicKeys, keyIds } = cases.keys;

		expect(logins.valid.every(isLogin)).toBe(true);
		expect(logins.invalid.some(isLogin)).toBe(false);
		expect(publicKeys.valid.every(isPublicKey)).toBe(true);
		expect(publicKeys.invalid.some(isPublicKey)).toBe(false);
		expect(keyIds.valid.every(isKeyId)).toBe(true);
		expect(keyIds.invalid.some(isKeyId)).toBe(false);
	});
});

describe("versions", () => {
	test("are read as strictly as Rust's semver crate reads them", () => {
		for (const text of ["1.2.3", "0.0.0", "1.0.0-alpha.1", "1.0.0-0.3.7", "1.0.0+build.007", "1.0.0-x-y.1+z"]) {
			expect(formatVersion(parseVersion(text) ?? { major: 0n, minor: 0n, patch: 0n, pre: [], build: [] })).toBe(text);
		}
		for (const text of [
			"v1.2.3",
			"1.2",
			"01.2.3",
			"1.2.3-01",
			"1.2.3-",
			"1.2.3+",
			"1.2.3-a..b",
			" 1.2.3",
			"1.2.3+a+b",
		]) {
			expect({ text, parsed: parseVersion(text) }).toEqual({ text, parsed: undefined });
		}
		expect(parseVersion("18446744073709551615.0.0")?.major).toBe(18_446_744_073_709_551_615n);
		expect(parseVersion("18446744073709551616.0.0")).toBeUndefined();
	});

	test("order as SemVer orders them, with build metadata last", () => {
		const ordered = [
			"1.0.0-alpha",
			"1.0.0-alpha.1",
			"1.0.0-alpha.beta",
			"1.0.0-beta",
			"1.0.0-beta.2",
			"1.0.0-beta.11",
			"1.0.0-rc.1",
			"1.0.0",
			"1.0.0+1",
			"1.0.0+01",
			"1.0.0+a",
			"1.2.0",
			"1.10.0",
		];
		const versions = ordered.map((text) => parseVersion(text));
		const sorted = [...versions].sort((a, b) => (a && b ? compareVersions(a, b) : 0));

		expect(sorted.map((version) => version && formatVersion(version))).toEqual(ordered);
	});
});

describe("licenses", () => {
	test("take SPDX expression syntax", () => {
		for (const license of [
			"MIT",
			"Apache-2.0 OR MIT",
			"(MIT AND BSD-3-Clause) OR GPL-2.0+",
			"Apache-2.0 WITH LLVM-exception",
		]) {
			expect(licenseProblem(license)).toBeUndefined();
		}
		for (const license of [
			"",
			" MIT",
			"the MIT one",
			"MIT and Apache-2.0",
			"(MIT",
			"MIT OR",
			"MIT WITH",
			"x".repeat(101),
		]) {
			expect({ license, problem: licenseProblem(license) }).toMatchObject({ problem: expect.any(String) });
		}
	});
});

describe("validateListing, with the cases of cuilo's listing tests", () => {
	const listing = (changes: Record<string, unknown> = {}) => ({
		schema_version: 1,
		namespace: "acme",
		name: "acme-ui",
		description: "Cards for Svelte.",
		license: "MIT",
		maintainers: ["acme-dev"],
		signer: KEY,
		source: { github: "acme/packs" },
		...changes,
	});
	const messages = (value: unknown, path?: string) =>
		validateListing(value, path === undefined ? {} : { path }).map((found) => `${found.pointer}: ${found.message}`);

	test("takes a listing at its path", () => {
		expect(messages(listing(), "listings/acme/acme-ui.toml")).toEqual([]);
	});

	test("refuses a listing elsewhere or with bad fields", () => {
		expect(messages(listing(), "listings/acme/other.toml")).toEqual([
			": it lists `acme/acme-ui`, so it belongs at `listings/acme/acme-ui.toml`; move it there, or fix `namespace` and `name`",
		]);
		expect(messages(listing({ pieces: 3 }))).toEqual(["/pieces: is not an allowed property"]);
		expect(messages(listing({ description: "<script>alert(1)</script>" }))[0]).toContain("could open an HTML tag");
		expect(messages(listing({ maintainers: [] }))).toEqual([
			"/maintainers: `maintainers` must name 1 to 10 GitHub logins",
		]);
		expect(messages(listing({ license: "the MIT one" }))[0]).toContain("is not an SPDX expression");
		expect(messages(listing({ signer: "RW0" }))[0]).toContain("`signer` is not a minisign public key");
		expect(messages(listing({ homepage: "javascript:alert(1)" }))[0]).toContain("is not an `https://` URL");
		const both = listing({ source: { github: "acme/packs", tarballs: ["https://acme.dev/ui.tar.gz"] } });
		expect(messages(both)[0]).toContain("sets both `github` and `tarballs`");
	});

	test("checks tarball sources and maintainers like the directory", () => {
		const tarballs = (urls: string[]) => listing({ source: { tarballs: urls } });

		expect(messages(tarballs(["https://acme.dev/ui-1.0.0.tgz", "https://acme.dev/ui-1.1.0.tar.gz?x=1"]))).toEqual([]);
		expect(messages(tarballs(["https://acme.dev/ui.zip"]))[0]).toContain("does not end in `.tar.gz` or `.tgz`");
		expect(messages(tarballs(["https://acme.dev/ui.tgz", "https://acme.dev/ui.tgz"]))[0]).toContain("twice");
		expect(messages(listing({ source: { tarballs: ["https://a.dev/u.tgz"], folder: "packs" } }))[0]).toContain(
			"goes with `source.github` only"
		);
		expect(messages(listing({ maintainers: ["acme-dev", "Acme-Dev"] }))[0]).toContain("twice");
		expect(messages(listing({ schema_version: 2 }))[0]).toContain("reads only 1");
	});
});

describe("the package", () => {
	test("loads nothing from Node in what browsers run", async () => {
		const source = new URL("../src/", import.meta.url);
		const files = (await readdir(source, { recursive: true })).filter((file) => file.endsWith(".ts"));

		for (const file of files) {
			const text = await readFile(new URL(file, source), "utf8");
			expect({ file, node: NODE_ONLY.test(text) }).toEqual({ file, node: false });
		}
	});
});
