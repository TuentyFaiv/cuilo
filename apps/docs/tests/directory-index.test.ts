import { describe, expect, test } from "bun:test";
import { readFile } from "node:fs/promises";

import { parseDirectoryIndex } from "@cuilo/sdk";

import type { DirectorySources } from "../src/directory-index";

import { communityPack } from "../src/community";
import snapshot from "../src/data/directory.json" with { type: "json" };
import { loadDirectory } from "../src/directory-index";

const fixture = await readFile(new URL("fixtures/directory-index.json", import.meta.url), "utf8");
const COMMIT = "0123456789abcdef0123456789abcdef01234567";

/** Sources that answer GitHub with `answers`, by URL, and HTTP 404 for any other URL, recording what was asked. */
function sources(
	answers: Record<string, string | number>,
	env: Record<string, string> = {},
	asked: { url: string; authorization: string | null }[] = []
): DirectorySources {
	const fetch: NonNullable<DirectorySources["fetch"]> = (url, init) => {
		asked.push({ url, authorization: new Headers(init?.headers).get("authorization") });
		const answer = answers[url] ?? 404;
		const response =
			typeof answer === "number" ? new Response("no", { status: answer }) : new Response(answer, { status: 200 });
		return Promise.resolve(response);
	};
	return { env, fetch, readFile: () => Promise.resolve(fixture), snapshot };
}

/** `fixture` with `from` replaced by `to`, read as the site reads an index. */
const tampered = (from: string, to: string) => () => parseDirectoryIndex(fixture.replace(from, to));

const SHA_URL = "https://api.github.com/repos/TuentyFaiv/cuilo-directory/commits/index";
const RAW_URL = `https://raw.githubusercontent.com/TuentyFaiv/cuilo-directory/${COMMIT}/index.json`;

describe("the index, as @cuilo/sdk checks it", () => {
	test("reads the sample index", () => {
		const index = parseDirectoryIndex(fixture);

		expect(index.packs.map((pack) => [pack.id, pack.tier])).toEqual([
			["acme/acme-ui", "reviewed"],
			["beta/beta-forms", "signed"],
		]);
	});

	test("refuses markup, script URLs, repeated names and other schema versions", () => {
		expect(tampered("Cards and forms for Svelte and React.", "<img src=x onerror=alert(1)>")).toThrow(
			"/packs/0/description: `description` has `<`"
		);
		expect(tampered('https://github.com/acme/packs"', 'javascript:alert(1)"')).toThrow("/packs/0/homepage");
		expect(tampered('"name": "beta-forms"', '"name": "acme-ui"')).toThrow();
		expect(tampered('"schema_version": 1', '"schema_version": 2')).toThrow("schema_version");
		expect(tampered('"tier": "signed"', '"tier": "trusted"')).toThrow("/packs/1/tier");
		expect(tampered('"license": "MIT"', '"license": "MIT", "script": "x"')).toThrow("/packs/0/script");
	});

	test("applies cuilo's rules where the site's own were looser or stricter", () => {
		const inputs = (count: number) => {
			const index = JSON.parse(fixture);
			const [input] = index.packs[0].pieces[0].inputs;
			index.packs[0].pieces[0].inputs = Array.from({ length: count }, (_, at) => ({ ...input, name: `input-${at}` }));
			return () => parseDirectoryIndex(index);
		};

		expect(inputs(50)).not.toThrow();
		expect(inputs(51)).toThrow("inputs or variants number more than 50");
		expect(tampered('"homepage": "https://github.com/acme/packs"', '"homepage": null')).not.toThrow();
		expect(tampered(`"commit": "${COMMIT}"`, `"commit": "${COMMIT.toUpperCase()}"`)).not.toThrow();
	});
});

describe("loadDirectory", () => {
	test("reads index.json at the index branch's commit and records it, with the token for the GitHub API only", async () => {
		const asked: { url: string; authorization: string | null }[] = [];
		const answers = { [SHA_URL]: `${COMMIT}\n`, [RAW_URL]: fixture };

		const loaded = await loadDirectory(sources(answers, { GITHUB_TOKEN: "ghp_test" }, asked));

		expect(loaded.origin).toBe("github");
		expect(loaded.commit).toBe(COMMIT);
		expect(loaded.index.packs).toHaveLength(2);
		expect(asked).toEqual([
			{ url: SHA_URL, authorization: "Bearer ghp_test" },
			{ url: RAW_URL, authorization: null },
		]);
	});

	test("uses the committed empty snapshot while the directory does not exist", async () => {
		const loaded = await loadDirectory(sources({}, { CUILO_DIRECTORY_STRICT: "1" }));

		expect(loaded.origin).toBe("snapshot");
		expect(loaded.index.packs).toHaveLength(0);
		expect(loaded.reason).toContain("no index yet");
	});

	test("falls back to the snapshot when GitHub fails, unless the build is strict", async () => {
		const failing = { [SHA_URL]: 503 };
		const invalid = { [SHA_URL]: COMMIT, [RAW_URL]: fixture.replace("Cards and", "<script>") };

		const lenient = await loadDirectory(sources(failing));

		expect(lenient.origin).toBe("snapshot");
		expect(lenient.reason).toContain("HTTP 503");
		expect(loadDirectory(sources(failing, { CUILO_DIRECTORY_STRICT: "1" }))).rejects.toThrow(
			"CUILO_DIRECTORY_STRICT=1"
		);
		expect(loadDirectory(sources(invalid, { CUILO_DIRECTORY_STRICT: "1" }))).rejects.toThrow("invalid");
		expect(loadDirectory(sources({}, { CUILO_DIRECTORY_COMMIT: "main", CUILO_DIRECTORY_STRICT: "1" }))).rejects.toThrow(
			"`main` is not a commit id"
		);
		expect((await loadDirectory(sources({}, { CUILO_DIRECTORY_COMMIT: "main" }))).origin).toBe("snapshot");
	});

	test("reads a local index or the snapshot when told to", async () => {
		const asked: { url: string; authorization: string | null }[] = [];
		const file = await loadDirectory(
			sources({}, { CUILO_DIRECTORY_INDEX: "tests/fixtures/directory-index.json", CUILO_DIRECTORY_COMMIT: COMMIT })
		);
		const pinned = await loadDirectory(sources({ [RAW_URL]: fixture }, { CUILO_DIRECTORY_COMMIT: COMMIT }, asked));
		const empty = await loadDirectory(sources({}, { CUILO_DIRECTORY_INDEX: "snapshot" }));

		expect([file.origin, file.commit]).toEqual(["file", COMMIT]);
		expect([pinned.origin, pinned.commit]).toEqual(["github", COMMIT]);
		expect(asked.map((request) => request.url)).toEqual([RAW_URL]);
		expect([empty.origin, empty.index.packs.length]).toEqual(["snapshot", 0]);
	});
});

describe("communityPack", () => {
	test("shows a listed pack with its tier, latest version and the flags that load it", () => {
		const [reviewed, signed] = parseDirectoryIndex(fixture).packs.map((entry) => communityPack(entry, COMMIT));

		expect(reviewed?.id).toBe("acme/acme-ui");
		expect(reviewed?.version).toBe("1.2.0");
		expect(reviewed?.source).toBe("gh:acme/packs");
		expect(reviewed?.listing?.commit).toBe(COMMIT);
		expect(signed?.tier).toBe("signed");
		expect(signed?.source).toBe("https://packs.beta.dev/beta-forms-0.3.0.tar.gz");
		expect(signed?.pieces[0]?.dependencies[0]?.variants).toBeNull();
	});

	test("takes the newest version that is not a pre-release as latest, as cuilo does", () => {
		const [entry] = parseDirectoryIndex(fixture).packs;
		if (!entry) {
			throw new Error("the fixture lists no pack");
		}
		const [newest, older] = entry.versions;
		const versioned = (...versions: string[]) =>
			communityPack({
				...entry,
				homepage: null,
				versions: versions.map(
					(version, at) => ({ ...(at === 0 ? newest : older), version }) as (typeof entry.versions)[0]
				),
			});

		expect(versioned("1.3.0-beta.1", "1.2.0").version).toBe("1.2.0");
		expect(versioned("1.3.0+build-5", "1.2.0").version).toBe("1.3.0+build-5");
		expect(versioned("1.3.0-beta.1", "1.3.0-alpha.1").version).toBe("1.3.0-beta.1");
		expect(versioned("1.2.0").listing?.homepage).toBeUndefined();
	});
});
