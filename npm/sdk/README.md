# @cuilo/sdk

A TypeScript SDK for [cuilo](https://cuilo.dev): read the community pack directory, parse and resolve pack sources exactly as cuilo does, and validate cuilo's files against their JSON Schemas. It runs in Node 20+, Bun and the browser, and depends only on [fetchzen](https://www.npmjs.com/package/fetchzen).

```sh
npm install @cuilo/sdk
```

## The community directory

```ts
import { fetchDirectoryIndex, packAddCommand, searchPacks, tierLabel } from "@cuilo/sdk";

const { index, commit } = await fetchDirectoryIndex();
for (const pack of searchPacks(index, "svelte card")) {
	console.log(pack.id, tierLabel(pack.tier), packAddCommand(pack));
}
```

`fetchDirectoryIndex` reads `index.json` the way cuilo.dev does: it asks the GitHub API which commit the directory's `index` branch is at, then reads the file at that commit, so you know which commit you show. Pass `url` to read another `index.json`, or call `parseDirectoryIndex` with text or an object you already have. The index is checked with cuilo's own rules: plain-text descriptions, `https://` URLs only, repositories and folders as listings write them, and limits on every list. The SDK stops reading any answer at a limit, 16 MiB for the index, so a server can't make it read without end.

`searchPacks` lists packs of every tier, as `cuilo pack search` does; show each one's tier with `tierLabel(pack.tier)`, or pass `{ tier }` for only that tier and above. `getPack` and `filterByTier` return Reviewed packs unless you pass `{ tier: "signed" }`, as `cuilo pack add` loads them.

## Pack sources

```ts
import { parseSource, resolveSource } from "@cuilo/sdk";

parseSource("gh:acme/packs/ui@v1.2.0"); // { kind: "github", owner: "acme", repo: "packs", dir: "ui", reference: "v1.2.0" }

const config = { sources: { "@acme": "gh:acme/packs@*" } }; // from cuilo.json
await resolveSource("@acme/cards", { config });
// { status: "resolved", source: "@acme/cards@v1.3.0", kind: "archive", url: "https://codeload.github.com/…", … }
```

`resolveSource` turns a source into the URLs to download: GitHub repositories, HTTPS tarballs with their `.minisig`, registry items, namespaces from `cuilo.json` (listing a repository's tags for `@*`), and directory listings with the digest and key the directory pins. Official packs, folders and `git:` sources only load in cuilo, so they resolve to `{ status: "unresolved", reason }`. With `{ attestation: true }`, it resolves as cuilo does when it requires attestations: a `gh:` source resolves to its tag's release tarball, with the repository and tag its GitHub attestation must name, and a source no attestation can name throws.

## Validation

```ts
import { validatePackManifest } from "@cuilo/sdk";

validatePackManifest(manifest);
// [{ pointer: "/name", keyword: "pattern", message: "\"Acme UI\" does not match the pattern `…`" }]
```

The SDK bundles the JSON Schemas of cuilo `CUILO_VERSION` and validates with a small built-in validator for exactly the keywords those schemas use. It throws a `SchemaError` on any other keyword, so a schema it can't apply faithfully never passes silently. Pass `{ schema }` to check against another version, such as one from `fetchSchema("pack", { version: "2.0.0-alpha.1" })`.

cuilo's manifests, policies and listings are TOML. The SDK has no TOML parser, so parse the file first, for example with `Bun.TOML.parse` or a TOML library, and pass the result.

## Versions

The SDK has its own `0.x` versions, and its API can change between them. Each version names the cuilo version whose schemas it bundles (`CUILO_VERSION`) and the directory index format it reads (`DIRECTORY_INDEX_SCHEMA_VERSION`).

See the [SDK reference](https://cuilo.dev/reference/sdk/) for every function. MIT licensed.
