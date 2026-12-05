import { describe, expect, test } from "bun:test";
import { readFile } from "node:fs/promises";

import type { HttpFetch } from "fetchzen";
import type { DirectoryIndex } from "../src/index.js";

import {
	DirectoryError,
	fetchDirectoryIndex,
	filterByTier,
	getPack,
	getPackByName,
	latestVersion,
	MAX_INDEX_BYTES,
	packAddCommand,
	parseDirectoryIndex,
	searchPacks,
	tierLabel,
	ValidationError,
	validateDirectoryIndex,
} from "../src/index.js";

const fixture = await readFile(
	new URL("../../../apps/docs/tests/fixtures/directory-index.json", import.meta.url),
	"utf8"
);
const COMMIT = "0123456789abcdef0123456789abcdef01234567";
const SHA_URL = "https://api.github.com/repos/TuentyFaiv/cuilo-directory/commits/index";
const RAW_URL = `https://raw.githubusercontent.com/TuentyFaiv/cuilo-directory/${COMMIT}/index.json`;

interface Asked {
	url: string;
	headers: Headers;
}

/** A fetch that answers `answers` by URL, and HTTP 404 for any other URL, recording what it was asked. */
function serve(answers: Record<string, string | number | Error>): { fetch: HttpFetch; asked: Asked[] } {
	const asked: Asked[] = [];
	const fetch: HttpFetch = (url, init) => {
		asked.push({ url, headers: new Headers(init?.headers) });
		const answer = answers[url] ?? 404;
		if (answer instanceof Error) {
			return Promise.reject(answer);
		}
		return Promise.resolve(
			typeof answer === "number" ? new Response("no", { status: answer }) : new Response(answer, { status: 200 })
		);
	};
	return { fetch, asked };
}

/** The error `promise` rejects with. */
async function rejection(promise: Promise<unknown>): Promise<Error> {
	try {
		await promise;
	} catch (error) {
		return error as Error;
	}
	throw new Error("it resolved");
}

const tampered = (from: string, to: string) => () => parseDirectoryIndex(fixture.replace(from, to));

const MIB = 1_048_576;

/** A body of `size` bytes of spaces, served 1 MiB at a time, that records how much was read and if it was cancelled. */
function largeBody(size: number): { body: ReadableStream<Uint8Array>; read: { bytes: number; cancelled: boolean } } {
	const chunk = new Uint8Array(MIB).fill(0x20);
	const read = { bytes: 0, cancelled: false };
	const body = new ReadableStream<Uint8Array>(
		{
			pull(controller) {
				if (read.bytes >= size) {
					controller.close();
					return;
				}
				read.bytes += chunk.byteLength;
				controller.enqueue(chunk);
			},
			cancel() {
				read.cancelled = true;
			},
		},
		{ highWaterMark: 0 }
	);
	return { body, read };
}

describe("parseDirectoryIndex", () => {
	test("reads the docs site's sample index, from text, bytes or an object", () => {
		const index = parseDirectoryIndex(fixture);

		expect(index.packs.map((pack) => [pack.id, pack.tier])).toEqual([
			["acme/acme-ui", "reviewed"],
			["beta/beta-forms", "signed"],
		]);
		expect(parseDirectoryIndex(new TextEncoder().encode(fixture))).toEqual(index);
		expect(parseDirectoryIndex(JSON.parse(fixture))).toEqual(index);
	});

	test("refuses what the docs site refuses: markup, script URLs, repeated names, other versions and tiers", () => {
		expect(tampered("Cards and forms for Svelte and React.", "<img src=x onerror=alert(1)>")).toThrow(
			"could open an HTML tag"
		);
		expect(tampered('https://github.com/acme/packs"', 'javascript:alert(1)"')).toThrow("is not an `https://` URL");
		expect(tampered('"name": "beta-forms"', '"name": "acme-ui"')).toThrow();
		expect(tampered('"schema_version": 1', '"schema_version": 2')).toThrow("upgrade @cuilo/sdk");
		expect(tampered('"tier": "signed"', '"tier": "trusted"')).toThrow('/packs/1/tier: is "trusted"');
		expect(tampered('"license": "MIT"', '"license": "MIT", "script": "x"')).toThrow("/packs/0/script");
	});

	test("refuses what cuilo's index tests refuse, at each value's pointer", () => {
		const issues = validateDirectoryIndex({
			...JSON.parse(fixture),
			packs: [JSON.parse(fixture).packs[0], JSON.parse(fixture).packs[0]],
		});

		expect(issues).toEqual([
			{ pointer: "/packs/1", keyword: "unique", message: "the index lists `acme/acme-ui` twice" },
		]);
		expect(tampered("Tarjetas y formularios", "Tarjetas\u200by formularios")).toThrow("U+200B");
		expect(tampered('"stacks": ["react", "svelte"]', '"stacks": ["react", "<svelte"]')).toThrow("/packs/0/stacks/1");
		expect(tampered('"id": "acme/acme-ui"', '"id": "acme/other"')).toThrow("`id` does not match");
		expect(tampered('"version": "^4.1"', '"version": "^4.1 && curl"')).toThrow("has a character it cannot have");
		expect(
			tampered(
				'"4f16435ded533568bcd1c9a8e0f7d2b6a3c5e4f1029384756afbecd1203948a7"',
				'"4F16435DED533568BCD1C9A8E0F7D2B6A3C5E4F1029384756AFBECD1203948A7"'
			)
		).toThrow("`signer` is not a key id");
		expect(tampered('"license": "MIT"', '"license": "MIT and more"')).toThrow("is not an SPDX expression");
		expect(tampered(`"commit": "${COMMIT}"`, '"commit": "main"')).toThrow("not a git commit id");
	});

	test("throws a ValidationError listing every issue", () => {
		const error = (() => {
			try {
				parseDirectoryIndex({ schema_version: 1, repository: "x", packs: [{}] });
			} catch (thrown) {
				return thrown as ValidationError;
			}
			throw new Error("accepted");
		})();

		expect(error).toBeInstanceOf(ValidationError);
		expect(error.issues.every((found) => found.pointer.startsWith("/packs/0/"))).toBe(true);
		expect(error.issues.length).toBeGreaterThan(10);
	});

	test("refuses an index larger than cuilo reads", () => {
		expect(() => parseDirectoryIndex(`${fixture}${" ".repeat(16_777_216)}`)).toThrow(RangeError);
	});

	test("takes a pack's `source.github` and `source.folder` only as a listing may set them", () => {
		const github = (repository: string) => tampered('"github": "acme/packs"', `"github": "${repository}"`);
		const folder = (path: string) => tampered('"github": "acme/packs"', `"github": "acme/packs", "folder": "${path}"`);

		for (const repository of [
			"acme/packs/ui",
			"../acme/packs",
			"acme/../..",
			"acme/.packs",
			"acme_corp/packs",
			"acme/",
		]) {
			expect(github(repository)).toThrow("/packs/0/source/github: `source.github`");
		}
		for (const path of ["../ui", "/packs/ui", "packs//ui", "./ui", "packs/..", "packs/ui/"]) {
			expect(folder(path)).toThrow("/packs/0/source/folder: `source.folder`");
		}
		expect(github("Acme-Labs/packs.ts_1")).not.toThrow();
		expect(folder("packs/ui")).not.toThrow();
	});
});

describe("fetchDirectoryIndex", () => {
	test("reads index.json at the index branch's commit and records it", async () => {
		const { fetch, asked } = serve({ [SHA_URL]: `${COMMIT}\n`, [RAW_URL]: fixture });

		const loaded = await fetchDirectoryIndex({ fetch, githubToken: "ghp_test" });

		expect(loaded.commit).toBe(COMMIT);
		expect(loaded.url).toBe(RAW_URL);
		expect(loaded.index.packs).toHaveLength(2);
		expect(asked.map((request) => [request.url, request.headers.get("accept")])).toEqual([
			[SHA_URL, "application/vnd.github.sha"],
			[RAW_URL, "application/json"],
		]);
		expect(asked.map((request) => request.headers.get("authorization"))).toEqual(["Bearer ghp_test", null]);
	});

	test("reads a pinned commit, another repository or a URL without asking GitHub for the branch", async () => {
		const other =
			"https://raw.githubusercontent.com/acme/directory/0123456789abcdef0123456789abcdef01234567/index.json";
		const mirror = "https://mirror.example.dev/index.json";
		const { fetch, asked } = serve({ [RAW_URL]: fixture, [other]: fixture, [mirror]: fixture });

		await fetchDirectoryIndex({ fetch, commit: COMMIT });
		await fetchDirectoryIndex({ fetch, commit: COMMIT, repository: "acme/directory" });
		const mirrored = await fetchDirectoryIndex({ fetch, url: mirror });

		expect(asked.map((request) => request.url)).toEqual([RAW_URL, other, mirror]);
		expect(mirrored.commit).toBeUndefined();
		expect(await rejection(fetchDirectoryIndex({ url: "http://mirror.example.dev/index.json" }))).toBeInstanceOf(
			TypeError
		);
	});

	test("says the directory is missing when GitHub has no repository or index branch", async () => {
		const missing = await rejection(fetchDirectoryIndex(serve({ [SHA_URL]: 422 })));
		const unknown = await rejection(fetchDirectoryIndex(serve({ [SHA_URL]: COMMIT })));

		expect(missing).toBeInstanceOf(DirectoryError);
		expect((missing as DirectoryError).code).toBe("missing");
		expect((missing as DirectoryError).status).toBe(422);
		expect((unknown as DirectoryError).code).toBe("missing");
	});

	test("tells failures, unreachable hosts and invalid indexes apart", async () => {
		const failing = (await rejection(fetchDirectoryIndex(serve({ [SHA_URL]: 503 })))) as DirectoryError;
		const offline = (await rejection(
			fetchDirectoryIndex(serve({ [SHA_URL]: new TypeError("offline") }))
		)) as DirectoryError;
		const invalid = (await rejection(
			fetchDirectoryIndex(serve({ [SHA_URL]: COMMIT, [RAW_URL]: fixture.replace("Cards and", "<script>") }))
		)) as DirectoryError;
		const noCommit = (await rejection(fetchDirectoryIndex(serve({ [SHA_URL]: "<html>" })))) as DirectoryError;

		expect([failing.code, failing.status, failing.message]).toEqual(["http", 503, `${SHA_URL} answered HTTP 503`]);
		expect(offline.code).toBe("network");
		expect(invalid.code).toBe("invalid");
		expect(invalid.cause).toBeInstanceOf(ValidationError);
		expect(noCommit.code).toBe("invalid");
	});

	test("stops reading an index at 16 MiB and cancels the rest of it", async () => {
		const { body, read } = largeBody(4 * MAX_INDEX_BYTES);

		const error = (await rejection(
			fetchDirectoryIndex({ commit: COMMIT, fetch: () => Promise.resolve(new Response(body)) })
		)) as DirectoryError;

		expect(error).toBeInstanceOf(DirectoryError);
		expect([error.code, error.message]).toEqual(["too-large", `${RAW_URL} is larger than ${MAX_INDEX_BYTES} bytes`]);
		expect(read.cancelled).toBe(true);
		expect(read.bytes).toBeLessThanOrEqual(MAX_INDEX_BYTES + MIB);
	});
});

describe("search", () => {
	const index: DirectoryIndex = parseDirectoryIndex(fixture);

	test("finds packs of every tier by every word, ignoring case, as `cuilo pack search` lists them", () => {
		const ids = (query: string, tier?: "signed" | "reviewed") =>
			searchPacks(index, query, tier ? { tier } : {}).map((pack) => pack.id);

		expect(searchPacks(index, "").map((pack) => [pack.id, tierLabel(pack.tier)])).toEqual([
			["acme/acme-ui", "Reviewed"],
			["beta/beta-forms", "Signed, not reviewed"],
		]);
		expect(ids("", "reviewed")).toEqual(["acme/acme-ui"]);
		expect(ids("", "signed")).toEqual(["acme/acme-ui", "beta/beta-forms"]);
		expect(ids("SVELTE card")).toEqual(["acme/acme-ui"]);
		expect(ids("vue")).toEqual(["beta/beta-forms"]);
		expect(ids("vue", "reviewed")).toEqual([]);
		expect(ids("  field\u3000ui  ")).toEqual(["beta/beta-forms"]);
	});

	test("looks packs up by id and name within the tier", () => {
		expect(getPack(index, "acme/acme-ui")?.name).toBe("acme-ui");
		expect(getPack(index, "beta/beta-forms")).toBeUndefined();
		expect(getPack(index, "beta/beta-forms", { tier: "signed" })?.tier).toBe("signed");
		expect(getPackByName(index, "beta-forms", { tier: "signed" })?.id).toBe("beta/beta-forms");
		expect(filterByTier(index.packs, { tier: "signed" })).toHaveLength(2);
	});

	test("takes the newest release as latest, and says how to add a pack", () => {
		const [acme, beta] = index.packs;
		const prerelease = acme && {
			...acme,
			versions: [{ ...acme.versions[0], version: "1.3.0-beta.1" }, ...acme.versions] as typeof acme.versions,
		};

		expect(prerelease && latestVersion(prerelease)?.version).toBe("1.2.0");
		expect(acme && packAddCommand(acme)).toBe("cuilo pack add acme/acme-ui");
		expect(beta && packAddCommand(beta)).toBe("cuilo pack add beta/beta-forms --tier signed");
		expect(tierLabel("signed")).toBe("Signed, not reviewed");
	});
});
