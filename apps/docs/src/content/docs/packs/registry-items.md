---

title: Registry items
description: Load items in the registry-item.json format as packs, and set where their files go with the registry settings in cuilo.json.
---

A `registry:` source loads an item in the `registry-item.json` format and turns it into a pack. The item and every item it requires become pieces, so you review, apply, undo and update them like any other piece.

## Add an item

Give the item's HTTPS URL; its path must end in `.json`:

```sh
cuilo add card --from registry:https://acme.dev/r/card.json
```

The pack is named `registry-<item>`, here `registry-card`, and each piece is named after its item. Item names are lowercase letters, digits and `-`, up to 56 characters.

To use short names, map a namespace to a URL template in `cuilo.json`, where `{name}` stands for the item:

```json
{
	"registry": {
		"namespaces": { "@acme": "https://acme.dev/r/{name}.json" }
	}
}
```

Then `registry:@acme/card` loads `https://acme.dev/r/card.json`. A namespace must give an HTTPS URL. Registry namespaces are separate from the [`sources`](/packs/sources/#namespace) namespaces for packs.

Private registries use the `auth` table of your user config, keyed by the host of each URL; see [private sources](/packs/sources/#private-sources).

## What cuilo builds

Take this item at `https://acme.dev/r/card.json`:

```json
{
	"name": "card",
	"type": "registry:ui",
	"dependencies": ["clsx@^2.1"],
	"registryDependencies": ["utils"],
	"files": [
		{
			"path": "registry/default/ui/card.tsx",
			"type": "registry:ui",
			"content": "\"use client\"\n\nimport { cn } from \"@/registry/default/lib/utils\"\n…"
		}
	]
}
```

- `registryDependencies` become pieces too, and `card` requires them. A name without a URL, like `utils`, is fetched from beside the item that requires it: `https://acme.dev/r/utils.json`. A dependency can also be an HTTPS URL or `@namespace/name`. One item can pull in at most 48 items.
- `dependencies` and `devDependencies` are npm packages the plan lists. `clsx@^2.1` asks for `^2.1`; a package without a version asks for `latest`.
- Files without `content` are skipped.
- `cssVars`, `css` and `tailwind` become patches on the project's stylesheet, and `envVars` a patch on its env example file; see [styles](#styles) and [environment variables](#environment-variables).
- The pack's version is `0.0.0-h` followed by 12 hex digits of a hash of the items as cuilo downloaded them, and `cuilo.lock` pins the pack by that hash. What cuilo builds from the items follows your project and the runtime that converts their TypeScript, so a teammate with another stylesheet or runtime gets the same version and digest from the same items. See [update an item](#update-an-item).
- The pack may write only the files it places, plus the stylesheet and env example files it patches.

In a project with a `src` folder and no `registry` settings, `card.tsx` lands at `src/components/ui/card.tsx`, its import reads `import { cn } from "@/lib/utils"`, and the leading `"use client"` is removed.

## Where files go

Each file's `type` picks an alias:

| `type`                                 | Alias        | Default           |
| -------------------------------------- | ------------ | ----------------- |
| `registry:ui`                          | `ui`         | `@/components/ui` |
| `registry:component`, `registry:block` | `components` | `@/components`    |
| `registry:lib`                         | `lib`        | `@/lib`           |
| `registry:hook`                        | `hooks`      | `@/hooks`         |

Other types need a `target` in the item. A `target` that starts with `@components/`, `@ui/`, `@lib/` or `@hooks/` goes under that alias; otherwise it is a path from the project root, with any leading `~/` removed. A path that leaves the project is refused, and so is an env file; see [environment variables](#environment-variables).

cuilo turns an alias into a folder through `compilerOptions.paths` in `tsconfig.json`, or `jsconfig.json`, when one matches. So with `"~molecules/*": ["./src/ui/molecules/*"]` and the alias `~molecules`, files land in `src/ui/molecules/`. Otherwise `@/` and `~/` mean `src/` when the project has a `src` folder, and the project root when it does not.

Imports written as quoted `@/…` specifiers, including `@/registry/<style>/…`, are rewritten to the project's aliases: `@/lib/utils` to `utils`; `@/lib/…` to `lib`; `@/hooks/…` to `hooks`; `@/ui/…` and `@/components/ui/…` to `ui`; and other `@/components/…` to `components`. Other `@/` imports stay as written.

### JavaScript projects

Registry items are usually TypeScript. In a project that is JavaScript only, cuilo converts their `.ts`, `.tsx`, `.mts` and `.cts` files with the type stripping of a JavaScript runtime on your machine, and places them as `.js`, `.jsx`, `.mjs` and `.cjs`. A project is JavaScript only when its `components.json` sets `"tsx": false`, or when it has a `package.json` but no `tsconfig.json`, Deno config or `typescript` package, as in [stack detection](/guides/stack-detection/). Items whose files are JavaScript work in any project, and declaration files such as `types.d.ts` are placed as they are.

cuilo tries the project's runtime first, as stack detection decides it, then Node, Deno and Bun:

| Runtime | Converts with                                                                                |
| ------- | -------------------------------------------------------------------------------------------- |
| Node    | `stripTypeScriptTypes` from `node:module`, in Node 22.13 or later                            |
| Deno    | the same function, in Deno 2.8.2 or later                                                    |
| Bun     | nothing yet: Bun lacks the function, and its transpiler drops comments and compiles JSX away |

The runtime runs as one of [your own tools](/security/#your-own-tools): in a throwaway folder of your cuilo cache, with a minimal environment, and with the files on stdin, which it reads and never runs. A runtime inside the project, such as one in `node_modules/.bin`, is skipped.

Type stripping turns each type into spaces. cuilo then removes those spaces, and the lines that held only types along with the doc comment above them; the rest of the file stays as it was, comments included. So this `utils.ts`:

```ts
import { clsx, type ClassValue } from "clsx";

/** What `cn` takes. */
type Inputs = ClassValue[];

// Joins class names.
export function cn(...inputs: Inputs): string {
	return clsx(inputs);
}
```

becomes this `utils.js`:

```js
import { clsx } from "clsx";

// Joins class names.
export function cn(...inputs) {
	return clsx(inputs);
}
```

Imports follow the conversion:

- A type-only import goes, as does a name that only types use, written with `type` or not; a name that appears only in strings, template text, regular expressions and comments counts as unused. An import whose names all go goes whole, as TypeScript does unless `verbatimModuleSyntax` is on.
- An import that names a file by its TypeScript extension takes the JavaScript one: `./title.ts` becomes `./title.js` and `./card.tsx` becomes `./card.jsx`, and `./card.js`, written for `card.tsx`, becomes `./card.jsx`. Imports without an extension keep none, and the project's [import style](/guides/stack-detection/#relative-imports-in-generated-code) applies as for any piece.

Each converted item's piece gets a next step that names the runtime and the files, such as ``Check the JavaScript that cuilo converted from the TypeScript of `utils` with Node's type stripping: `src/lib/utils.js`.``

cuilo refuses the item, naming the file and why, when:

- A `.tsx` file has JSX. Type stripping reads TypeScript without JSX, and cuilo doesn't strip types itself yet, so most components need TypeScript in the project. A `.tsx` file without JSX, such as a hook, converts.
- A file uses TypeScript that needs compiling: `enum`, `namespace`, parameter properties such as `constructor(private x: number)`, `import x = require()`, `export =` and `<T>value` assertions.
- No runtime can convert: the message lists what cuilo found, as in ``… found none to use: `node` is not installed; Bun 1.4.4 has no type stripping. Install one of them, or add TypeScript to the project to use this item``.

To use such an item, add TypeScript to the project.

## Styles

cuilo patches an item's styles into the project's stylesheet: `registry.css` when it is set and the file exists, else the `tailwind.css` of the project's `components.json`, else the CSS file nearest the root that loads Tailwind (`@import "tailwindcss"` or `@tailwind`), skipping hidden, build and `node_modules` folders. The Tailwind version comes from that file, else from the `tailwindcss` version in `package.json`, else from a `tailwind.config.*` file, which means v3.

Every patch keeps what the stylesheet already sets: a variable, property or statement it has stays as it is, so the item's value doesn't replace yours, and `cuilo remove` never takes it out. When a block's last declaration has no `;`, as in `h1 { color: red }`, the patch adds it with its own lines, so the stylesheet stays valid and removing the item restores it as it was. `cuilo update` replaces the regions cuilo inserted, and `cuilo undo` takes them out.

### CSS variables

`cssVars` go in as [`css_vars` patches](/packs/write-a-pack/#patches): `light` into `:root`, `dark` into `.dark` and `theme` into `@theme inline`. On Tailwind v3, which has no `@theme`, the `theme` variables become a next step.

### CSS

Each rule of `css` becomes a [`css_block` patch](/packs/write-a-pack/#patches) that creates the blocks the stylesheet lacks, so `"@layer base": { "h1": { "font-size": "var(--text-2xl)" } }` adds `font-size` to `h1` inside `@layer base`.

- A key with an empty object is a statement: `"@plugin \"@tailwindcss/typography\"": {}` at the top, or `"@apply border-border": {}` inside a rule. At the top, `@import`s go after the file's leading imports, and other statements after its leading statements.
- On Tailwind v4, `@keyframes` go into `@theme inline`, as the format describes. Otherwise they stay at the top level.
- A value that isn't a string or an object, and text that would break out of its rule, become a next step.

### Tailwind config

Tailwind v4 is configured in CSS, so cuilo maps `tailwind.config` to its CSS form where that is well defined:

| `tailwind.config`                                      | Becomes                                                                      |
| ------------------------------------------------------ | ---------------------------------------------------------------------------- |
| `theme.extend.colors`, `fontFamily`, `borderRadius`, … | variables in `@theme inline`, such as `--color-brand` and `--animate-wiggle` |
| `theme.extend.keyframes`                               | `@keyframes` in `@theme inline`                                              |
| `plugins` written as `require("name")` or `"name"`     | `@plugin "name";` at the top                                                 |
| `content`                                              | nothing: Tailwind v4 finds the project's sources itself                      |

- The `theme.extend` keys cuilo maps are `colors`, `fontFamily`, `fontSize`, `fontWeight`, `letterSpacing`, `lineHeight`, `screens`, `containers`, `spacing`, `borderRadius`, `boxShadow`, `dropShadow`, `blur`, `aspectRatio`, `transitionTimingFunction` and `animation`, each to its Tailwind v4 namespace: `--color-*`, `--font-*`, `--text-*`, `--font-weight-*`, `--tracking-*`, `--leading-*`, `--breakpoint-*`, `--container-*`, `--spacing-*`, `--radius-*`, `--shadow-*`, `--drop-shadow-*`, `--blur-*`, `--aspect-*`, `--ease-*` and `--animate-*`.
- Nested colors join their keys, and `DEFAULT` takes the parent's name: `{ "sidebar": { "DEFAULT": "…", "border": "…" } }` gives `--color-sidebar` and `--color-sidebar-border`. A `fontFamily` list is joined with commas, and a `fontSize` of `[size, { "lineHeight": … }]` also gives `--text-<name>--line-height`.
- The rest has no single CSS form and becomes a next step: `theme` keys outside `extend`, which replace Tailwind's defaults; `darkMode`; plugins with options; other `theme.extend` keys; and `DEFAULT` outside `colors`.

On Tailwind v3, `tailwind` becomes a next step with the config to merge into `tailwind.config.*`. cuilo's patches edit lines and CSS blocks; merging into a JavaScript object with them could repeat a key, which silently replaces yours, or break the file's syntax, so cuilo leaves that file to you.

### No stylesheet

When cuilo finds no stylesheet, the item's CSS becomes a next step. Set `registry.css` and run `cuilo update` to have cuilo apply it.

## Environment variables

`envVars` go into the project's env example file: the first of `.env.example`, `.env.sample`, `.env.template` and `.env.dist` that it has, as an [`env` patch](/packs/write-a-pack/#patches). Variables the file already sets keep their value, and the plan names them, e.g. ``.env.example: already sets `DATABASE_URL`, so cuilo kept the values there``. cuilo never writes `.env`, `.env.local` or another file that may hold secrets, and refuses an item whose `files` target one, in any folder and any letter case, with ``registry item: `env` targets `.env.local`, an env file, which can hold secrets; …``; only the four example files can be a target. When the project has no example file, the variables become a next step, as do variables whose name or value an env file can't hold, such as `MY-VAR`.

## Settings in cuilo.json

```json
{
	"registry": {
		"aliases": { "components": "@/components", "utils": "@/lib/utils" },
		"css": "src/app/globals.css",
		"server_components": true,
		"namespaces": { "@acme": "https://acme.dev/r/{name}.json" }
	}
}
```

- `aliases` sets `components`, `ui`, `lib`, `utils` and `hooks`. Unset ones default to `@/components`, `<components>/ui`, `@/lib`, `<lib>/utils` and `@/hooks`.
- `css` is the stylesheet that items' CSS, CSS variables and Tailwind config go into. It is used only when the file exists. When it is not set, cuilo finds the stylesheet as [styles](#styles) describes.
- `server_components: true` keeps `"use client"` directives, for projects with React Server Components.
- `namespaces` maps `@namespace` to a URL template with `{name}`.

Every key is in the [configuration reference](/reference/configuration/#registry).

## What cuilo leaves to you

What cuilo can't apply becomes a next step of the item's piece, listed after `cuilo add` and in Mexican Spanish for Spanish locales, with the CSS, config or variables to add yourself. For example, in a project on Tailwind v3:

```text
Next steps:
  1. Merge the Tailwind config of `card` into `tailwind.config.ts` yourself; cuilo doesn't edit JavaScript config: ``{"theme":{"extend":{"colors":{"brand":"var(--brand)"}}}}``
```

## Update an item

The version comes from the items, so when the registry changes one, run `cuilo update` with the same source to fetch it again and merge it like any other pack:

```sh
cuilo update registry-card --from registry:https://acme.dev/r/card.json
```

cuilo keeps the items it downloads in the `registry` folder of your pack cache, by their hash, so the version `cuilo.lock` pins builds again offline and after the registry changed it; `cuilo update` needs it to merge your edits, and `cuilo remove` to take out what its pieces added. Cached items are used only while they still hash to the pin. Where they are missing, cuilo downloads the items again and refuses ones that differ from the pin:

```text
error: `registry:https://acme.dev/r/card.json` changed: the lockfile pinned sha256:7ed4…, the source now has sha256:45ad…
```

Each command also warns when the pinned version can't be loaded this way, since `update` and `remove` then work without it.

:::note
Registry packs are built by cuilo and carry no signature, so they are refused when your user config sets `signing.require = true`. See [signing](/packs/signing/).
:::
