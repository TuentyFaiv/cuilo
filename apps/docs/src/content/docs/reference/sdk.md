---

title: TypeScript SDK
description: Read the community pack directory, resolve pack sources and validate cuilo's files from TypeScript or JavaScript, in Node, Bun and the browser, with @cuilo/sdk.
---

`@cuilo/sdk` is a library for tools built around cuilo, such as editor extensions, web pages, bots and CI checks. It reads the [community pack directory](/packs/directory/), parses and resolves [pack sources](/packs/sources/) exactly as cuilo does, and validates cuilo's files against their [JSON Schemas](/reference/schemas/). It runs in Node 20 or newer, Bun and the browser, and its only dependency is [fetchzen](https://www.npmjs.com/package/fetchzen), which sends its requests.

```sh
npm install @cuilo/sdk
```

The SDK has its own `0.x` versions, released apart from cuilo, so its API can still change from one to the next. Each version says what it reads:

| Constant                         | What it is                                                                     |
| -------------------------------- | ------------------------------------------------------------------------------ |
| `CUILO_VERSION`                  | The cuilo version whose JSON Schemas it bundles, e.g. `2.0.0-beta.0`.          |
| `DIRECTORY_INDEX_SCHEMA_VERSION` | The only `schema_version` of the directory's `index.json` it reads, today `1`. |

## The community directory

```ts
import { fetchDirectoryIndex, getPack, packAddCommand, searchPacks, tierLabel } from "@cuilo/sdk";

const { index, commit } = await fetchDirectoryIndex();

for (const pack of searchPacks(index, "svelte card")) {
	console.log(`${pack.id} (${tierLabel(pack.tier)}): ${pack.description}`);
	console.log(`  ${packAddCommand(pack)}`);
}

const cards = getPack(index, "acme/acme-ui", { tier: "signed" });
```

`fetchDirectoryIndex()` reads the index as cuilo.dev does: it asks the GitHub API which commit the directory's `index` branch is at, then reads `index.json` at that commit from `raw.githubusercontent.com`, and returns `{ index, url, commit }`, so a page can say which commit it shows. Both hosts answer browsers. It takes these options:

| Option        | What it does                                                                         |
| ------------- | ------------------------------------------------------------------------------------ |
| `url`         | Reads this `https://` URL instead, such as a mirror. `commit` is then left out.      |
| `commit`      | Reads the `index` branch at this commit instead of asking GitHub which one it is at. |
| `repository`  | Another directory repository, `owner/name`, instead of `TuentyFaiv/cuilo-directory`. |
| `githubToken` | A token sent only to `api.github.com`, for a higher rate limit.                      |
| `fetch`       | The `fetch` to send requests with, such as a fake one in tests or one that caches.   |
| `timeout`     | How many milliseconds each request may take; 15 000 by default.                      |
| `signal`      | An `AbortSignal` that cancels the requests.                                          |
| `schema`      | The schema to check the index against instead of the bundled one.                    |

Every index is checked twice: against `directory-index.schema.json`, then with the rules cuilo reads an index with. Descriptions must be one line of plain text with no control characters, no invisible formatting characters and no `<` that could open an HTML tag; URLs must be plain `https://` URLs; a pack's `source.github` must be a GitHub repository, `owner/name`, and its `source.folder` a folder of plain names such as `packs/ui`, as in a listing; package names, globs and stacks may hold only the characters cuilo allows; every list has cuilo's limit; and ids and names are unique. So a page can show what the index holds without escaping it for markup first. Licenses are checked as SPDX expressions, but only their syntax: cuilo also checks each identifier against the SPDX license list, which the SDK doesn't bundle.

To read an index you already have, pass its text, its bytes or the parsed object to `parseDirectoryIndex()`, which returns the index or throws a `ValidationError` with every issue. `validateDirectoryIndex()` returns the issues instead.

`fetchDirectoryIndex()` throws a `DirectoryError`, whose `code` says why:

| `code`      | When                                                                                |
| ----------- | ----------------------------------------------------------------------------------- |
| `missing`   | GitHub answered that the directory or its `index` branch does not exist (404, 422). |
| `http`      | A server answered with another error; `status` has the HTTP status.                 |
| `network`   | No server answered, or the request timed out.                                       |
| `too-large` | The index is larger than 16 MiB, the most cuilo reads; the SDK stops reading there. |
| `invalid`   | The index broke the schema or cuilo's rules; `cause` is the `ValidationError`.      |

### Finding packs

| Function                                     | What it returns                                                                                                                                           |
| -------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `searchPacks(index, query, { tier })`        | The packs of every tier whose id, description, kinds, stacks or piece names hold every word of `query`, ignoring case, as `cuilo pack search` lists them. |
| `getPack(index, id, { tier })`               | The pack listed as `id`, such as `acme/acme-ui`.                                                                                                          |
| `getPackByName(index, name, { tier })`       | The pack with that pack name, which is unique in the directory.                                                                                           |
| `filterByTier(packs, { tier })`              | The packs at the tier or above.                                                                                                                           |
| `latestVersion(pack)`                        | The version `cuilo pack add` loads by default: the newest that is not a pre-release, else the newest.                                                     |
| `packAddCommand(pack)`                       | `cuilo pack add <id>`, with `--tier signed` for a pack no one reviewed.                                                                                   |
| `tierLabel(tier)`, `meetsTier(tier, lowest)` | How the directory names a tier, such as `Signed, not reviewed`, and whether one is at another or above.                                                   |

`tier` is the lowest tier to include. `searchPacks()` lists every tier unless you pass one, as `cuilo pack search` does, so show each pack's tier with `tierLabel(pack.tier)`. The others default to `reviewed`, as `cuilo pack add` does; pass `{ tier: "signed" }` to also get packs that passed the directory's automatic checks but that no one reviewed. See [Reviewed and Signed](/packs/directory/).

## Pack sources

```ts
import { formatSource, parseSource, resolveSource } from "@cuilo/sdk";

parseSource("gh:acme/packs/ui@v1.2.0");
// { kind: "github", owner: "acme", repo: "packs", dir: "ui", reference: "v1.2.0" }

parseSource("acme/acme-ui@1.2.0");
// { kind: "listed", id: "acme/acme-ui", namespace: "acme", name: "acme-ui", version: "1.2.0" }

formatSource(parseSource("ui")); // "official:ui"

const config = { sources: { "@acme": "gh:acme/packs@*" } }; // what cuilo.json holds
const resolved = await resolveSource("@acme/cards", { config });
// { status: "resolved", source: "@acme/cards@v1.3.0", kind: "archive", url: "https://codeload.github.com/…", … }
```

`parseSource()` reads every form in [Pack sources](/packs/sources/) with cuilo's own rules, and a directory listing, `<namespace>/<pack>` with an optional `@<version>`, when the text is no other source. It throws a `SourceError` with cuilo's reason, such as ``invalid pack source `gh:acme/packs`: expected `gh:owner/repo[/folder]@tag` ``. `parsePackSpec()` reads only the source forms, `formatSource()` writes a source back as cuilo records it, and `parseNamespace()`, `namespaceAt()` and `formatNamespace()` read the values of `sources` in `cuilo.json`, including `@*`.

`resolveSource(source, options)` says what a source downloads, without git and without a filesystem:

| Source                                           | Resolves to                                                                                                                                                                                                                                                      |
| ------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `gh:owner/repo[/folder]@ref`                     | `kind: "archive"`: the archive on `codeload.github.com`, `apiUrl` for the GitHub API's archive, which takes a token, and the `folder`. The signature is the `pack.sig` inside.                                                                                   |
| `https://…/pack.tar.gz`                          | `kind: "tarball"`: the tarball, and `signatureUrl`, the `.sig` beside it that cuilo reads when the tarball has no `pack.sig`.                                                                                                                                    |
| `registry:https://….json`, `registry:@acme/card` | `kind: "registry-item"`: the item's URL, through `registry.namespaces` in the project config for a namespace.                                                                                                                                                    |
| `@acme/ui`, `@acme/ui@v1.2.0`                    | Through `sources` in the project config, with `member: "ui"`. For a namespace written with `@*`, the newest version tag from the GitHub API, recorded as `@acme/ui@v1.3.0`, or the tag you name.                                                                 |
| `acme/acme-ui`, `acme/acme-ui@1.2.0`             | The tarball the directory verified, with `listing`: the id, tier, version, digest and the key id of the signing key it pins, `signer`. The index is fetched unless you pass `index`.                                                                             |
| `ui`, `./packs/mine`, `git:…`                    | `status: "unresolved"`, with `reason` `official`, `path` or `git` and a message: official packs ship inside cuilo, folders are on the user's disk, and `git:` needs git over SSH. A namespace pointing at a folder or a `git:` repository resolves the same way. |

It takes `config` (the parsed `cuilo.json`, for its `sources` and `registry.namespaces`), `index`, `tier` for directory listings (`reviewed` by default), `attestation`, and the network options of `fetchDirectoryIndex()`. It throws a `SourceError` where cuilo would refuse the source, with a `code`: `invalid`, `unknown-namespace`, `namespace`, `registry`, `no-tags`, `not-listed`, `tier`, `version`, `attestation` or `fetch`.

A browser page can download a URL only if its host allows requests from other sites. The GitHub API and `raw.githubusercontent.com` do, but check the hosts of archives and release files before you download them from a page.

### Where attestations are required

Pass `attestation: true` to resolve as cuilo does when [attestations are required](/packs/signing/#require-github-attestations), by `--require-attestation`, `signing.attestations` or a team policy: every pack but an official one must come from a release tarball of a GitHub repository, so the result is `kind: "tarball"` with `attestation`, the `repository` (in lowercase), `tag` and `file` that the GitHub attestation must name.

| Source                                                | Resolves to                                                                                                                                                                                                       |
| ----------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `gh:owner/repo@tag`, `gh:owner/repo/packs/<name>@tag` | The release of `tag`: `<pack>-<version>.tar.gz` when the tag names a version of the pack that a namespace or the `packs/<name>` folder asks for, else the release's one pack tarball, which the GitHub API names. |
| `https://github.com/…/releases/download/…`            | The tarball as it is.                                                                                                                                                                                             |
| A namespace, or a directory listing                   | What it points to, as above; a listing's tarball must be on GitHub's releases.                                                                                                                                    |
| Any other source                                      | A `SourceError` with the code `attestation`: folders, `git:`, registry items, tarballs elsewhere, and `gh:` folders other than `packs/<name>`. Official packs stay `unresolved`.                                  |

When the release has no `<pack>-<version>.tar.gz`, cuilo downloads the release's one pack tarball instead; the SDK names the file without checking that it exists. The SDK doesn't check attestations: before you trust the tarball, check it as cuilo does, with `gh attestation verify <file> --repo <repository> --source-ref refs/tags/<tag>`.

### Version tags and releases

| Function                                                                       | What it does                                                                                                                                                                                                       |
| ------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `fetchGitHubTags(owner, repo, options)`                                        | A GitHub repository's tags, from the GitHub API, as cuilo lists them. It refuses an `owner/repo` that is not a GitHub repository before any request.                                                               |
| `versionTags(tags, member)`                                                    | The versions a namespace written with `@*` reads from tags, lowest first: the member's own `<member>/v…` tags when it has any, else the `v…` tags. A tag no source can name, such as `v1.0.1+build.5`, is skipped. |
| `listingReleases(listing, tags)`                                               | For a listing whose source is a GitHub repository, each release tarball and `.sig` that `cuilo pack publish` creates, newest first.                                                                                |
| `fetchListingReleases(listing, options)`                                       | The same, with the tags from the GitHub API.                                                                                                                                                                       |
| `releaseTagPrefix(name, folder)`, `releaseUrl(repository, tag, name, version)` | How `cuilo pack publish` names a pack's tags and release tarballs.                                                                                                                                                 |
| `parseVersion()`, `compareVersions()`, `formatVersion()`                       | Semantic versions read and ordered as cuilo does: strictly, with no `v`, and build metadata compared last.                                                                                                         |

## Validation

```ts
import { validatePackManifest } from "@cuilo/sdk";

const manifest = Bun.TOML.parse(await Bun.file("pack.toml").text());
const issues = validatePackManifest(manifest);
// [{ pointer: "/name", keyword: "pattern", message: "\"Acme UI\" does not match the pattern `^[a-z]…`" }]
```

The SDK bundles the JSON Schemas of cuilo `CUILO_VERSION`, the ones the [JSON Schemas](/reference/schemas/) page lists. Each function returns every issue, in document order, as `{ pointer, keyword, message }`, where `pointer` is a JSON pointer to the value, such as `/packs/0/description`. An empty list means the value is valid.

| Function                   | Checks                                                                                                                                                      |
| -------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `validateProjectConfig()`  | `cuilo.json` or `cuilo.toml`.                                                                                                                               |
| `validateUserConfig()`     | The user config.                                                                                                                                            |
| `validateLockfile()`       | `cuilo.lock`.                                                                                                                                               |
| `validatePackManifest()`   | `pack.toml`.                                                                                                                                                |
| `validatePieceManifest()`  | `piece.toml`.                                                                                                                                               |
| `validatePolicy()`         | `cuilo.policy.toml`.                                                                                                                                        |
| `validateListing()`        | A [directory listing](/reference/directory-listing/), also with the directory's rules, and with `path`, that it sits at `listings/<namespace>/<name>.toml`. |
| `validateDirectoryIndex()` | The directory's `index.json`, also with cuilo's rules.                                                                                                      |

Each takes `{ schema }` to check against another schema, such as another cuilo version's: `fetchSchema("pack", { version: "2.0.0-alpha.1" })` downloads one from cuilo.dev, and `schemaUrl(name, version)` gives its URL. `validate(schema, value)` and `assertValid(schema, value)` work with any of them, and the bundled ones are exported as `packSchema`, `pieceSchema`, `configSchema` and so on, or by name with `bundledSchema()`.

cuilo's manifests, policies and listings are TOML. The SDK has no TOML parser, so parse the file first and pass the result: with `Bun.TOML.parse` in Bun, or with a TOML library in Node and the browser. A TOML integer that the parser returns as a `bigint` counts as an integer.

### What the validator supports

The validator is built into the SDK and supports exactly the parts of JSON Schema 2020-12 that cuilo's schemas use:

- `$schema`, `$defs`, `$ref` within the schema, `title`, `description`, `default`;
- `type`, `const`, `anyOf`, `oneOf`;
- `properties`, `patternProperties`, `additionalProperties`, `required`;
- `items`, `minItems`, `uniqueItems`;
- `pattern`, `minLength`, `maxLength`, counted in characters;
- `minimum`, and `format` for `uint32` and `int64`, which it checks as cuilo reads such numbers: an `int64` is at least -2<sup>63</sup> and below 2<sup>63</sup>.

`JSON.parse` turns `1.0` and `1e3` into the integers `1` and `1000`, so the validator can't tell them from integers and accepts them where cuilo refuses them, and it rounds integers past 2<sup>53</sup>. Pass integers as `bigint` to check them exactly, as a TOML parser may return them.

A schema with any other keyword or format, another dialect or a reference to another document is refused with a `SchemaError` that names the part of the schema, so a schema the SDK can't apply faithfully never passes values silently. `checkSchema()` makes that check alone, and `SUPPORTED_KEYWORDS` and `SUPPORTED_FORMATS` list what it supports.

## Errors

| Class             | Thrown when                                                                                                                            |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| `ValidationError` | A value is invalid, by `parseDirectoryIndex()` and `assertValid()`; `issues` lists every issue.                                        |
| `SchemaError`     | A schema uses what the validator doesn't support; `schemaPointer` names where.                                                         |
| `SourceError`     | A source is invalid or can't be resolved; `code` says why.                                                                             |
| `DirectoryError`  | The directory index can't be read; `code` says why.                                                                                    |
| `RequestError`    | Another request failed, such as `fetchSchema()`; `code` is `http`, `network` or `too-large`, and `status` has the HTTP status, if any. |

The SDK reads each answer as it arrives and stops at a limit: 16 MiB for the directory index and for each answer of the GitHub API, such as a repository's tags, and 1 MiB for a schema. Past it, the request fails with the code `too-large`.
