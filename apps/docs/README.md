# cuilo.dev docs

Astro + Starlight, in English and Spanish (`src/content/docs/es-mx/`), served as static files from Cloudflare
Workers.

```bash
bun run docs           # from the repository root: dev server
bun run docs:build     # type check and build into apps/docs/dist
cargo xtask docs       # regenerate the CLI and schema reference and src/data/packs.json
```

The CLI reference, the file references and `src/data/packs.json` are generated; CI fails when they differ from the
code (`cargo xtask docs --check`).

## Navigation

The header tabs come from the sections in `src/sections.ts`, keyed by path prefix. The sidebar groups live in
`astro.config.mjs`, and `src/route-data.ts` shows each page only its own section's groups, with Previous and Next
links that stay inside the section. When a page moves, add its old URL to `public/_redirects`, with and without the
trailing slash.

## Pack directory

`src/components/packs/` draws the directory and the pack pages from `src/data/packs.json`. The generator copies each
pack's `kinds` and every description's translations from the manifests, keeps each piece's inputs in its manifest's
order, and records an example per variant: the files `cuilo add --dry-run` plans for it in an empty project. The pack
page shows the folder of the example whose variant comes first in priority as the piece's output folder. Pages in
another locale show the manifests' translations for it, and English where a pack has none; `llms.txt` stays English.
`src/packs.ts` derives the rest, such as official packs being Built in. The directory keeps its search, filters and
sort in the URL's query, and a pack page keeps its tab in the hash (`#tab-stacks`).

`src/stack-priority.ts` is the one order the site lists stacks in, in the finder, the directory, the pack pages and
`llms.txt`: Svelte, Astro, the Rust stacks (Leptos, Dioxus, Yew, Axum) and SwiftUI first, then the other UI stacks,
then the other backend stacks. The finder lists pieces by the same order, so it starts on a Svelte piece. Variants
for one stack with one ORM, such as `hono-drizzle`, count as that stack (Hono) in chips, filters and counts, and show
their own name (`Hono · Drizzle`) where the site names the variant.

### Community packs

The community packs come from the directory's `index.json`, which `cuilo directory index` builds in
[TuentyFaiv/cuilo-directory](https://github.com/TuentyFaiv/cuilo-directory) and commits to its `index` branch.
`src/directory.ts` reads it once per build with [`@cuilo/sdk`](../../npm/sdk/), a workspace dependency, so the site
checks the index with the same rules as cuilo: `fetchDirectoryIndex` asks the GitHub API for the `index` branch's
commit, fetches `index.json` at that commit from `raw.githubusercontent.com`, and refuses any string that could hold
markup. `src/directory-index.ts` picks the index for the build, from the variables below or the snapshot, and
`src/community.ts` turns each entry into a pack the directory and pack pages show, with its tier and the version
`latestVersion` picks; `src/pages/directory/[namespace]/[name].astro` gives each its page. The directory names the
commit it shows. The copy commands come from `src/pieces.ts`, which puts nothing but plain words into a command.

The site imports the SDK from its source, `npm/sdk/src`, through `paths` in `tsconfig.json`, so the build and the tests
need no build of the SDK first.

| Variable                 | What it does                                                                                                         |
| ------------------------ | -------------------------------------------------------------------------------------------------------------------- |
| `CUILO_DIRECTORY_INDEX`  | Read this local `index.json` instead of GitHub, e.g. `tests/fixtures/directory-index.json`; `snapshot` for no packs. |
| `CUILO_DIRECTORY_COMMIT` | Read `index.json` at this commit of the directory, or record it for a local file, instead of the `index` branch's.   |
| `CUILO_DIRECTORY_STRICT` | `1` fails the build when the index cannot be fetched or is invalid. Set it for production builds.                    |
| `GITHUB_TOKEN`           | Optional; sent to the GitHub API only, for a higher rate limit.                                                      |

While the directory or its `index` branch does not exist, GitHub answers 404 and the build uses the committed empty
snapshot, `src/data/directory.json`, even in strict mode. Any other failure uses the snapshot too, with a warning, so
local and preview builds work offline, unless `CUILO_DIRECTORY_STRICT=1` makes it fail, so a production deploy never
silently drops the community packs. The directory's CI calls the production build's deploy hook after each new index.

`bun test apps/docs/tests` runs the loader's tests against `tests/fixtures/directory-index.json`; to see the fixture's
packs on the site, build with `CUILO_DIRECTORY_INDEX=$PWD/apps/docs/tests/fixtures/directory-index.json`, and add
`CUILO_DIRECTORY_COMMIT=0123456789abcdef0123456789abcdef01234567` to see the commit too.

The site has no native `<select>`: `src/components/select-menu.astro` is the one select the finder, the directory's
sort and the language and theme pickers share.

## Controls

Inputs, select triggers and button-like actions take their size, radius, border, background and focus ring from the
`--cu-control-*` tokens and the `.cu-control` classes in `src/styles/theme.css`. There are two sizes: the default
(2.5rem) for fields, toolbars, the mobile menu and the hero's actions, and `cu-control--compact` (2rem) for the header
and for actions inside cards and lists. Controls in one row use the same size. Text fields and the selects beside them
use 1rem type, which keeps iOS Safari from zooming in on focus. Icon-only links and pickers, such as the header's
GitHub and theme icons, are `cu-control--ghost`: no border or fill until hovered.

## Deployment

[Workers Builds](https://developers.cloudflare.com/workers/ci-cd/builds/) builds and deploys the site from GitHub: a
push to `main` deploys `cuilo.dev`, and a push to any other branch builds a private preview. Nothing is deployed by
hand.

The settings live in the Cloudflare dashboard (**Workers & Pages** → `cuilo` → **Settings** → **Builds**):

| Setting           | Production                                                                                            | Previews                      |
| ----------------- | ----------------------------------------------------------------------------------------------------- | ----------------------------- |
| Branch            | `main`                                                                                                | every other branch            |
| Root directory    | `/` (the repository root, where `bun.lock` and `bunfig.toml` are)                                     | `/`                           |
| Build command     | `bun run docs:build`                                                                                  | `bun run docs:build`          |
| Deploy command    | `bun run docs:deploy`                                                                                 | `bun run docs:deploy-preview` |
| Build watch paths | Include `apps/docs/*`, `npm/sdk/*`, `package.json`, `bun.lock`, `bunfig.toml`, `npm/cli/package.json` | the same                      |

Workers Builds runs `bun install --frozen-lockfile` before the build command, with the Bun version from
`packageManager` in the root `package.json`.

`wrangler.jsonc` attaches the `cuilo.dev` custom domain on every production deploy. Other branches deploy as
[Worker Previews](https://developers.cloudflare.com/workers/previews/) on `workers.dev`, which stay private through
Cloudflare Access: on the Worker, enable Access for preview URLs only, with a policy that allows only the maintainer's
email.
