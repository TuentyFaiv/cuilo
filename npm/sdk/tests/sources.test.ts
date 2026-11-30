import { describe, expect, test } from "bun:test";
import { readFile } from "node:fs/promises";

import type { HttpFetch } from "fetchzen";
import type { DirectoryIndex, PackSpec } from "../src/index.js";

import {
	archiveUrl,
	fetchGitHubTags,
	fetchListingReleases,
	formatNamespace,
	formatSource,
	listingReleases,
	namespaceAt,
	parseDirectoryIndex,
	parseListedSource,
	parseNamespace,
	parsePackSpec,
	parseSource,
	RequestError,
	resolveSource,
	SourceError,
	signatureUrl,
	versionTags,
} from "../src/index.js";
import cases from "./fixtures/rust-cases.json" with { type: "json" };

const fixture = await readFile(
	new URL("../../../apps/docs/tests/fixtures/directory-index.json", import.meta.url),
	"utf8"
);
const index: DirectoryIndex = parseDirectoryIndex(fixture);

/** A fetch that answers `answers` by URL as JSON, and HTTP 404 for any other URL. */
function serve(answers: Record<string, unknown>): { fetch: HttpFetch; asked: string[] } {
	const asked: string[] = [];
	const fetch: HttpFetch = (url) => {
		asked.push(url);
		return Promise.resolve(url in answers ? Response.json(answers[url]) : new Response("no", { status: 404 }));
	};
	return { fetch, asked };
}

/** The refs the GitHub API lists for `tags`. */
const refs = (...tags: string[]) => tags.map((tag) => ({ ref: `refs/tags/${tag}`, object: { sha: "0" } }));

/** The `SourceError` `promise` rejects with. */
async function rejection(promise: Promise<unknown>): Promise<SourceError> {
	try {
		await promise;
	} catch (error) {
		if (error instanceof SourceError) {
			return error;
		}
		throw error;
	}
	throw new Error("it resolved");
}

describe("the same cases as cuilo's Rust tests", () => {
	test(cases.parse.from, () => {
		for (const { source, spec } of cases.parse.cases) {
			expect(parsePackSpec(source)).toEqual(spec as PackSpec);
		}
	});

	test(cases.roundTrip.from, () => {
		for (const source of cases.roundTrip.sources) {
			expect(formatSource(parsePackSpec(source))).toBe(source);
		}
	});

	test(cases.invalid.from, () => {
		for (const source of cases.invalid.sources) {
			expect(() => parsePackSpec(source)).toThrow(SourceError);
		}
	});

	test(cases.archive.from, () => {
		for (const { source, url } of cases.archive.cases) {
			expect(archiveUrl(parsePackSpec(source))).toBe(url);
		}
	});

	test(cases.namespaces.from, () => {
		for (const target of cases.namespaces.fixed) {
			expect(parseNamespace(target).kind).toBe("fixed");
		}
		for (const { target, at, source, written } of cases.namespaces.tagged) {
			const namespace = parseNamespace(target);
			expect(namespace.kind).toBe("tagged");
			expect(formatSource(namespaceAt(namespace, at))).toBe(source);
			expect(formatNamespace(namespace)).toBe(written);
		}
		for (const target of cases.namespaces.invalid) {
			expect(() => parseNamespace(target)).toThrow(SourceError);
		}
	});

	test(cases.versionTags.from, () => {
		for (const [member, expected] of Object.entries(cases.versionTags.members)) {
			const found = versionTags(cases.versionTags.tags, member).map(({ version, tag }) => `${version} ${tag}`);
			expect(found).toEqual(expected);
		}
	});

	test(cases.listingIds.from, () => {
		for (const id of cases.listingIds.valid) {
			expect(parseListedSource(id)?.id).toBe(id);
		}
		for (const id of cases.listingIds.invalid) {
			expect(parseListedSource(id)).toBeUndefined();
		}
	});
});

describe("parsing sources", () => {
	test("explains each refusal as cuilo does", () => {
		const reason = (source: string) => {
			try {
				parsePackSpec(source);
			} catch (error) {
				return (error as Error).message;
			}
			return "accepted";
		};

		expect(reason("gh:acme/packs")).toBe("invalid pack source `gh:acme/packs`: expected `gh:owner/repo[/folder]@tag`");
		expect(reason("git:https://x.dev/a.git@v1")).toContain("`git:` sources use SSH");
		expect(reason("http://x.dev/a.tgz")).toContain("packs are only downloaded over HTTPS");
		expect(reason("https://x.dev/a.zip")).toContain("tarball URLs must end in `.tar.gz` or `.tgz`");
		expect(reason("@acme")).toContain("expected `@namespace/pack`");
		expect(reason("@acme/ui@..")).toContain("expected `@namespace/pack@tag`");
		expect(reason("@Acme/ui")).toContain("plain lowercase names");
		expect(reason("official:UI")).toContain("official packs have plain lowercase names");
		expect(reason("Acme")).toContain("not an official pack name");
		expect(reason("")).toContain("1 to 512 printable characters");
		expect(reason(`gh:a/b@${"x".repeat(510)}`)).toContain("1 to 512 printable characters");
		expect(reason("ui\u0007")).toContain("printable");
	});

	test("reads the forms cuilo's code reads beyond its tests", () => {
		expect(parsePackSpec("gh:acme/packs/ui/@v1")).toEqual({
			kind: "github",
			owner: "acme",
			repo: "packs",
			dir: "ui",
			reference: "v1",
		});
		expect(parsePackSpec("path:")).toEqual({ kind: "path", path: "" });
		expect(parsePackSpec(".\\packs\\mine")).toEqual({ kind: "path", path: ".\\packs\\mine" });
		expect(parsePackSpec("https://x.dev/UI.TGZ?token=1")).toEqual({
			kind: "tarball",
			url: "https://x.dev/UI.TGZ?token=1",
		});
		expect(() => parsePackSpec("gh:acme/packs/@v1")).toThrow(SourceError);
		expect(() => parsePackSpec("gh:acme/.packs@v1")).toThrow(SourceError);
		expect(() => parsePackSpec("registry:https://x.dev/a b.json")).toThrow(SourceError);
		expect(() => parsePackSpec("git:ssh://@v1")).toThrow(SourceError);
	});

	test("falls back to a directory listing, with or without `v` before its version", () => {
		expect(parseSource("acme/acme-ui")).toEqual({
			kind: "listed",
			id: "acme/acme-ui",
			namespace: "acme",
			name: "acme-ui",
		});
		expect(parseSource("acme/acme-ui@v1.2.0")).toMatchObject({ kind: "listed", version: "1.2.0" });
		expect(() => parseSource("acme/acme-ui@latest")).toThrow("not an official pack name");
		expect(parseSource("ui")).toEqual({ kind: "official", name: "ui" });
	});

	test("puts a tarball's signature beside it, before any query", () => {
		expect(signatureUrl("https://x.dev/a.tgz")).toBe("https://x.dev/a.tgz.minisig");
		expect(signatureUrl("https://x.dev/a.tgz?t=1#x")).toBe("https://x.dev/a.tgz.minisig?t=1#x");
	});
});

describe("resolveSource", () => {
	const config = {
		sources: {
			"@acme": "gh:acme/packs@v1.2.0",
			"@tagged": "gh:acme/core@*",
			"@gitlab": "git:git@gitlab.com:acme/packs.git@*",
			"@vendor": "./vendor",
			"@tarball": "https://acme.dev/packs-1.0.0.tar.gz",
			"@bad": "registry:@acme/card",
		},
		registry: { namespaces: { "@acme": "https://acme.dev/r/{name}.json", "@plain": "http://acme.dev/{name}" } },
	};

	test("resolves GitHub repositories, tarballs and registry items to their URLs", async () => {
		expect(await resolveSource("gh:acme/packs/ui@v1.2.0")).toEqual({
			status: "resolved",
			source: "gh:acme/packs/ui@v1.2.0",
			kind: "archive",
			url: "https://codeload.github.com/acme/packs/tar.gz/v1.2.0",
			apiUrl: "https://api.github.com/repos/acme/packs/tarball/v1.2.0",
			folder: "ui",
		});
		expect(await resolveSource("https://acme.dev/ui-1.0.0.tgz")).toMatchObject({
			kind: "tarball",
			signatureUrl: "https://acme.dev/ui-1.0.0.tgz.minisig",
		});
		expect(await resolveSource("registry:@acme/card", { config })).toMatchObject({
			kind: "registry-item",
			url: "https://acme.dev/r/card.json",
		});
		expect((await rejection(resolveSource("registry:@plain/card", { config }))).message).toContain("not an HTTPS URL");
		expect((await rejection(resolveSource("registry:@other/card", { config }))).code).toBe("registry");
	});

	test("says why official packs, paths and git sources only load in cuilo", async () => {
		expect(await resolveSource("ui")).toMatchObject({
			status: "unresolved",
			reason: "official",
			source: "official:ui",
		});
		expect(await resolveSource("./packs/mine")).toMatchObject({ reason: "path", source: "path:./packs/mine" });
		expect(await resolveSource("git:git@github.com:acme/packs.git@v1")).toMatchObject({ reason: "git" });
		expect(await resolveSource("@vendor/ui", { config })).toMatchObject({ reason: "path", source: "@vendor/ui" });
		expect(await resolveSource("@gitlab/ui", { config })).toMatchObject({ reason: "git" });
	});

	test("resolves a namespace through the project config", async () => {
		expect(await resolveSource("@acme/ui", { config })).toMatchObject({
			source: "@acme/ui",
			url: "https://codeload.github.com/acme/packs/tar.gz/v1.2.0",
			member: "ui",
		});
		expect(await resolveSource("@tarball/ui", { config })).toMatchObject({
			kind: "tarball",
			member: "ui",
			signatureUrl: "https://acme.dev/packs-1.0.0.tar.gz.minisig",
		});
		expect(await resolveSource("@tagged/core@v1.0.0", { config })).toMatchObject({
			source: "@tagged/core@v1.0.0",
			url: "https://codeload.github.com/acme/core/tar.gz/v1.0.0",
			tag: "v1.0.0",
		});
		expect((await rejection(resolveSource("@acme/ui@v1.3.0", { config }))).message).toContain("points to one version");
		expect((await rejection(resolveSource("@missing/ui", { config }))).message).toBe(
			"namespace `@missing` is not configured; add it to `sources` in the project config"
		);
		expect((await rejection(resolveSource("@bad/ui", { config }))).code).toBe("namespace");
	});

	test("skips tags that are not references, such as a newer version with build metadata", async () => {
		const tags = "https://api.github.com/repos/acme/core/git/matching-refs/tags";

		const resolved = await resolveSource("@tagged/core", {
			config,
			...serve({ [tags]: refs("v1.0.0", "v1.0.1+build.5") }),
		});

		expect(resolved).toMatchObject({ source: "@tagged/core@v1.0.0", tag: "v1.0.0" });
		expect(versionTags(["v1.0.0", "v1.0.1+build.5"], "core").map(({ tag }) => tag)).toEqual(["v1.0.0"]);
		expect(versionTags(["core/v1.0.0", "core/v1.0.1+build.5", "v2.0.0"], "core").map(({ tag }) => tag)).toEqual([
			"core/v1.0.0",
		]);
		expect(versionTags(["core/v2.0.0+exp", "v1.0.0"], "core")).toEqual([]);
	});

	test("picks the newest version tag of a namespace written with `@*` from the GitHub API", async () => {
		const tags = "https://api.github.com/repos/acme/core/git/matching-refs/tags";
		const { fetch, asked } = serve({ [tags]: refs("v1.0.0", "v2.0.0", "v1.5.0", "other/v9.0.0") });

		const resolved = await resolveSource("@tagged/core", { config, fetch });

		expect(asked).toEqual([tags]);
		expect(resolved).toMatchObject({ source: "@tagged/core@v2.0.0", tag: "v2.0.0", member: "core" });
		const none = await rejection(resolveSource("@tagged/core", { config, ...serve({ [tags]: refs("latest") }) }));
		expect(none.message).toBe("`gh:acme/core@*` has no version tags for `@tagged/core`");
		expect((await rejection(resolveSource("@tagged/core", { config, ...serve({}) }))).code).toBe("fetch");
	});

	test("resolves a listed pack to the tarball, digest and key the directory pins, at Reviewed by default", async () => {
		const resolved = await resolveSource("acme/acme-ui", { index });

		expect(resolved).toEqual({
			status: "resolved",
			source: "https://github.com/acme/packs/releases/download/v1.2.0/acme-ui-1.2.0.tar.gz",
			kind: "tarball",
			url: "https://github.com/acme/packs/releases/download/v1.2.0/acme-ui-1.2.0.tar.gz",
			signatureUrl: "https://github.com/acme/packs/releases/download/v1.2.0/acme-ui-1.2.0.tar.gz.minisig",
			listing: {
				id: "acme/acme-ui",
				tier: "reviewed",
				version: "1.2.0",
				digest: "sha256:78bc34d94a9b0207331fe92275cbfa9895eaf5d88425e6bb961af16ccc3a27e6",
				signer: { key: "RWRoNVPtXUMWT93TXAEzSgMQZZO8ItvIHAOjovCmL8xjnEh0Jbz/QIcL", id: "4F16435DED533568" },
			},
		});
		expect(await resolveSource("acme/acme-ui@v1.1.0", { index })).toMatchObject({ listing: { version: "1.1.0" } });
		expect((await rejection(resolveSource("beta/beta-forms", { index }))).code).toBe("tier");
		expect(await resolveSource("beta/beta-forms", { index, tier: "signed" })).toMatchObject({ kind: "tarball" });
		expect((await rejection(resolveSource("acme/acme-ui@2.0.0", { index }))).message).toContain(
			"it lists 1.2.0, 1.1.0"
		);
		expect((await rejection(resolveSource("acme/nothing", { index }))).code).toBe("not-listed");
	});

	test("fetches the directory index when a listed pack needs it and none is given", async () => {
		const sha = "https://api.github.com/repos/TuentyFaiv/cuilo-directory/commits/index";
		const commit = "0123456789abcdef0123456789abcdef01234567";
		const raw = `https://raw.githubusercontent.com/TuentyFaiv/cuilo-directory/${commit}/index.json`;
		const fetch: HttpFetch = (url) =>
			Promise.resolve(
				new Response(url === sha ? commit : url === raw ? fixture : "no", {
					status: url === sha || url === raw ? 200 : 404,
				})
			);

		expect(await resolveSource("acme/acme-ui", { fetch })).toMatchObject({ listing: { version: "1.2.0" } });
	});
});

describe("resolveSource where attestations are required", () => {
	const config = {
		sources: {
			"@acme": "gh:acme/packs@v1.2.0",
			"@tagged": "gh:acme/core@*",
			"@cards": "gh:acme/packs/packs/cards@*",
			"@src": "gh:acme/packs/src/ui@*",
			"@vendor": "./vendor",
			"@gitlab": "git:git@gitlab.com:acme/packs.git@*",
			"@mirror": "https://acme.dev/packs-1.0.0.tar.gz",
			"@released": "https://github.com/acme/packs/releases/download/v1.0.0/packs-1.0.0.tar.gz",
		},
	};
	const RELEASE_API = "https://api.github.com/repos/acme/packs/releases/tags/v1.2.0";
	const DOWNLOAD = "https://github.com/acme/packs/releases/download";

	/** Resolves `source` with attestations required, answering the GitHub API with `answers`. */
	const attested = (source: string, answers: Record<string, unknown> = {}) => {
		const network = serve(answers);
		return { asked: network.asked, resolved: resolveSource(source, { attestation: true, config, index, ...network }) };
	};

	test("resolves a `gh:` source to the one pack tarball of its tag's release, from the GitHub API", async () => {
		const assets = ["acme-ui-1.2.0.tar.gz", "acme-ui-1.2.0.tar.gz.minisig", "notes.txt", "acme-ui-1.1.0.tar.gz"];
		const { asked, resolved } = attested("gh:acme/packs@v1.2.0", {
			[RELEASE_API]: { assets: assets.map((name) => ({ name })) },
		});

		expect(await resolved).toEqual({
			status: "resolved",
			source: "gh:acme/packs@v1.2.0",
			kind: "tarball",
			url: `${DOWNLOAD}/v1.2.0/acme-ui-1.2.0.tar.gz`,
			signatureUrl: `${DOWNLOAD}/v1.2.0/acme-ui-1.2.0.tar.gz.minisig`,
			attestation: { repository: "acme/packs", tag: "v1.2.0", file: "acme-ui-1.2.0.tar.gz" },
		});
		expect(asked).toEqual([RELEASE_API]);
	});

	test("names the tarball of the pack a namespace or a `packs/<name>` folder asks for", async () => {
		const tags = "https://api.github.com/repos/acme/core/git/matching-refs/tags";
		const named = async (source: string, answers: Record<string, unknown> = {}) => {
			const { asked, resolved } = attested(source, answers);
			const { url, member, attestation } = (await resolved) as { url: string; member?: string; attestation: unknown };
			return { url, member, attestation, asked };
		};

		expect(await named("@acme/ui")).toEqual({
			url: `${DOWNLOAD}/v1.2.0/ui-1.2.0.tar.gz`,
			member: "ui",
			attestation: { repository: "acme/packs", tag: "v1.2.0", file: "ui-1.2.0.tar.gz" },
			asked: [],
		});
		expect(await named("@tagged/core", { [tags]: refs("v1.0.0", "v2.0.0") })).toMatchObject({
			url: "https://github.com/acme/core/releases/download/v2.0.0/core-2.0.0.tar.gz",
			asked: [tags],
		});
		expect((await named("@tagged/core@core/v1.1.0")).url).toBe(
			"https://github.com/acme/core/releases/download/core/v1.1.0/core-1.1.0.tar.gz"
		);
		expect(await named("gh:Acme/packs/packs/cards@cards/v1.0.0")).toEqual({
			url: "https://github.com/Acme/packs/releases/download/cards/v1.0.0/cards-1.0.0.tar.gz",
			member: undefined,
			attestation: { repository: "acme/packs", tag: "cards/v1.0.0", file: "cards-1.0.0.tar.gz" },
			asked: [],
		});
		expect((await named("@cards/cards@cards/v1.0.0")).url).toBe(`${DOWNLOAD}/cards/v1.0.0/cards-1.0.0.tar.gz`);
		expect((await rejection(attested("@cards/ui@ui/v1.0.0").resolved)).message).toBe(
			"no pack `ui` at `gh:acme/packs/packs/cards@ui/v1.0.0`, the folder of the pack `cards`"
		);
	});

	test("resolves a tarball of a GitHub release as it is, also through a namespace or the directory", async () => {
		const tarball = `${DOWNLOAD}/v1.0.0/packs-1.0.0.tar.gz`;
		const release = { repository: "acme/packs", tag: "v1.0.0", file: "packs-1.0.0.tar.gz" };

		expect(await attested(tarball).resolved).toMatchObject({ kind: "tarball", url: tarball, attestation: release });
		expect(await attested("@released/ui").resolved).toMatchObject({ url: tarball, member: "ui", attestation: release });
		expect(await attested("acme/acme-ui").resolved).toMatchObject({
			url: `${DOWNLOAD}/v1.2.0/acme-ui-1.2.0.tar.gz`,
			listing: { id: "acme/acme-ui", version: "1.2.0" },
			attestation: { repository: "acme/packs", tag: "v1.2.0", file: "acme-ui-1.2.0.tar.gz" },
		});
	});

	test("refuses every source no GitHub attestation can name, before any request, as cuilo does", async () => {
		const refused = [
			"./packs/mine",
			"git:git@github.com:acme/packs.git@v1",
			"registry:https://acme.dev/r/card.json",
			"https://acme.dev/ui-1.0.0.tgz",
			"gh:acme/packs/src/ui@v1.0.0",
			"@vendor/ui",
			"@gitlab/ui",
			"@mirror/ui",
			"@src/ui",
		];

		for (const source of refused) {
			const { asked, resolved } = attested(source);
			expect({ source, code: (await rejection(resolved)).code, asked }).toEqual({
				source,
				code: "attestation",
				asked: [],
			});
		}
		expect((await rejection(attested("@vendor/ui").resolved)).message).toStartWith(
			"`@vendor/ui` (`path:./vendor`) is not a release of a GitHub repository, so it has no GitHub attestation, and the `attestation` option requires one for every pack but official ones"
		);
		expect((await rejection(attested("@src/ui").resolved)).message).toStartWith(
			"`@src/ui` (`gh:acme/packs/src/ui@*`) loads the folder `src/ui` of `acme/packs`, and the `attestation` option requires a GitHub attestation of a release tarball"
		);
		expect((await rejection(attested("beta/beta-forms").resolved)).code).toBe("tier");
		const signed = resolveSource("beta/beta-forms", { attestation: true, index, tier: "signed" });
		expect((await rejection(signed)).message).toStartWith(
			"`https://packs.beta.dev/beta-forms-0.3.0.tar.gz` is not a release of a GitHub repository"
		);
		expect(await attested("ui").resolved).toMatchObject({ status: "unresolved", reason: "official" });
	});

	test("refuses a release without one pack tarball for its tag, with cuilo's messages", async () => {
		const answered = async (body: unknown) =>
			rejection(attested("gh:acme/packs@v1.2.0", body === undefined ? {} : { [RELEASE_API]: body }).resolved);
		const several = { assets: [{ name: "acme-ui-1.2.0.tar.gz" }, { name: "acme-forms-1.2.0.tgz" }] };

		expect((await answered({ assets: [] })).message).toBe(
			"the GitHub release `v1.2.0` of `acme/packs` has no pack tarball, such as the `<name>-<version>.tar.gz` that `cuilo pack publish` uploads, so there is no attestation of `gh:acme/packs@v1.2.0` to check"
		);
		expect((await answered(several)).message).toBe(
			"the GitHub release `v1.2.0` of `acme/packs` has several pack tarballs (acme-ui-1.2.0.tar.gz, acme-forms-1.2.0.tgz); load the one you want by its URL, `https://github.com/acme/packs/releases/download/v1.2.0/<file>`"
		);
		expect((await answered(undefined)).code).toBe("fetch");
		const { asked, resolved } = attested("gh:acme_corp/packs@v1.2.0");
		expect([(await rejection(resolved)).code, asked]).toEqual(["invalid", []]);
	});
});

describe("listing releases", () => {
	const listing = { name: "cards", source: { github: "acme/packs", folder: "packs/cards" } };

	test("turns a repository's tags into release tarballs and signatures, newest first", () => {
		const releases = listingReleases(listing, [
			"v9.0.0",
			"cards/v1.0.0",
			"cards/v1.10.0",
			"cards/v1.2.0-beta.1",
			"cards/x",
		]);

		expect(releases.map((release) => release.tag)).toEqual(["cards/v1.10.0", "cards/v1.2.0-beta.1", "cards/v1.0.0"]);
		expect(releases[0]).toEqual({
			version: "1.10.0",
			tag: "cards/v1.10.0",
			url: "https://github.com/acme/packs/releases/download/cards/v1.10.0/cards-1.10.0.tar.gz",
			signatureUrl: "https://github.com/acme/packs/releases/download/cards/v1.10.0/cards-1.10.0.tar.gz.minisig",
		});
		expect(listingReleases({ name: "ui", source: { github: "acme/ui" } }, ["v1.0.0", "ui/v2.0.0"])).toHaveLength(1);
		expect(
			listingReleases({ name: "ui", source: { github: "acme/ui", folder: "src/ui" } }, ["ui/v2.0.0"])
		).toHaveLength(1);
		expect(listingReleases({ name: "ui", source: { tarballs: [] } }, ["v1.0.0"])).toEqual([]);
	});

	test("refuses a repository that is not `owner/name` before it asks the GitHub API", async () => {
		const { fetch, asked } = serve({});
		const network = { fetch, githubToken: "ghp_test" };
		const repositories = [
			["acme/../..", "x"],
			["acme", "packs/../../user"],
			["acme", ".."],
			["acme", "packs?per_page=1"],
			["acme_corp", "packs"],
			["", "packs"],
			["acme", ""],
		];

		for (const [owner = "", repo = ""] of repositories) {
			expect({ owner, repo, code: (await rejection(fetchGitHubTags(owner, repo, network))).code }).toEqual({
				owner,
				repo,
				code: "invalid",
			});
		}
		const listed = { name: "ui", source: { github: "acme/../../users" } };
		expect((await rejection(fetchListingReleases(listed, network))).code).toBe("invalid");
		expect(() => listingReleases({ name: "ui", source: { github: "acme/packs/ui" } }, ["v1.0.0"])).toThrow(SourceError);
		const underscored = { sources: { "@corp": "gh:acme_corp/packs@*" } };
		expect((await rejection(resolveSource("@corp/ui", { config: underscored, ...network }))).code).toBe("invalid");
		expect(asked).toEqual([]);
	});

	test("stops reading the tags at 16 MiB and cancels the rest", async () => {
		let cancelled = false;
		let sent = 0;
		const chunk = new Uint8Array(1_048_576).fill(0x20);
		const body = new ReadableStream<Uint8Array>(
			{
				pull(controller) {
					if (sent >= 2 * 16_777_216) {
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

		const error = await rejection(
			fetchGitHubTags("acme", "packs", { fetch: () => Promise.resolve(new Response(body)) })
		);

		expect(error.code).toBe("fetch");
		expect(error.cause).toBeInstanceOf(RequestError);
		expect((error.cause as RequestError).code).toBe("too-large");
		expect(cancelled).toBe(true);
		expect(sent).toBeLessThanOrEqual(16_777_216 + chunk.byteLength);
	});

	test("lists the tags through the GitHub API", async () => {
		const { fetch, asked } = serve({
			"https://api.github.com/repos/acme/packs/git/matching-refs/tags": refs("cards/v1.0.0"),
		});

		const releases = await fetchListingReleases(listing, { fetch });

		expect(asked).toEqual(["https://api.github.com/repos/acme/packs/git/matching-refs/tags"]);
		expect(releases.map((release) => release.version)).toEqual(["1.0.0"]);
	});
});
