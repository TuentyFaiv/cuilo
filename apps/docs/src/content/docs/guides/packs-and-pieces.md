---

title: Packs and pieces
description: The official packs and their pieces, and how to name a piece, set its inputs, pick a variant, choose where its files go and remove it again.
---

A pack is a versioned set of pieces. A piece is one thing you can generate, such as a component or a REST resource. This guide covers the official packs and the options every piece shares.

## The official packs

`cuilo pack list` shows the packs you can use in the current project:

```sh
cuilo pack list
```

```text
backend 0.2.0  official:backend
  database, error, middleware, resource
ui 0.2.0  official:ui
  atom, molecule, organism
```

The official packs ship inside the cuilo binary, so a newer cuilo brings their next version. Their names, `ui` and `backend`, are reserved. A pack from any other source must use another name.

| Piece                | What it generates                                                         | Default folder          |
| -------------------- | ------------------------------------------------------------------------- | ----------------------- |
| `ui/atom`            | The smallest UI building block, such as a badge, icon or label            | `src/ui/atoms`          |
| `ui/molecule`        | A small group of atoms with one job, such as a labelled field             | `src/ui/molecules`      |
| `ui/organism`        | A distinct section of an interface built from molecules, such as a header | `src/ui/organisms`      |
| `backend/resource`   | A REST resource in layers: model, repository, service, routes and tests   | `src/modules/<plural>`  |
| `backend/error`      | Application errors rendered as RFC 9457 problem details                   | `src/shared`            |
| `backend/middleware` | Middleware that propagates or creates a request header                    | `src/shared/middleware` |
| `backend/database`   | The connection the ORM repositories use, read from `DATABASE_URL`         | `src/shared`            |

Some variants use their own folder. For example, Flutter writes to `lib/`, Axum to `src/` and the Go variants to `internal/`. The [ui](/directory/ui/) and [backend](/directory/backend/) pages list every stack and folder.

## Name a piece

Write a piece as `pack/piece`. If only one loaded pack has a piece with that name, you can leave out the pack:

```sh
cuilo add atom status-badge
```

If several packs have it, cuilo stops and tells you to write it as `pack/piece`.

## Set inputs

`cuilo pack show <pack>` lists each piece with its inputs and variants:

```sh
cuilo pack show backend
```

```text
backend 0.2.0
Layered backend pieces: REST resources, problem-details errors, middleware and database connections for Axum, Hono, Express, FastAPI, chi and Echo.

backend/database  The database connection the `resource` repositories use, read from `DATABASE_URL`: an sqlx pool, a Drizzle or Prisma client, SQLAlchemy sessions or a GORM connection.
  variants: hono-drizzle, hono-prisma, express-drizzle, express-prisma, axum, fastapi, chi, echo, echo-v5

backend/error  Application errors rendered as RFC 9457 problem details, with the framework's error handler.
  -i tests=…  Add tests; on by default when the project can run them.
  variants: hono, express, axum, fastapi, chi, echo, echo-v5

backend/middleware  Middleware that propagates or creates a request header, e.g. `request-id`, and exposes it to handlers.
  -i name=…  Header name without `x-`, e.g. `request-id` or `correlation-id`.
  -i tests=…  Add tests; on by default when the project can run them.
  variants: hono, express, axum, fastapi, chi, echo, echo-v5

backend/resource  A REST resource in layers: model, repository, service, routes and tests; adds the `error` piece if missing.
  -i module=…  Go module path from `go.mod`. (only chi, echo, echo-v5)
  -i name=…  Singular name, e.g. `blog-post`.
  -i plural=…  Plural name for routes, tables and folders, e.g. `blog-posts`; by default, the plural of `name`.
  -i tests=…  Add tests; on by default when the project can run them.
  variants: hono, express, axum, fastapi, chi, echo, echo-v5
```

The argument after the piece fills its `name` input. You can write it in any case form, so `blog-post` and `BlogPost` give the same files. Set the other inputs with `-i key=value`, once per input. True-or-false inputs accept `true` or `false`, `yes` or `no`, `y` or `n`, `1` or `0`, and `on` or `off`.

In a Hono project with TypeScript and Vitest 5, which the plan doesn't list again since the project declares it:

```sh
cuilo add backend/resource blog-post --dry-run
```

```text
add backend/resource (with error)
  create  src/shared/error-handler.ts
  create  src/shared/errors.test.ts
  create  src/shared/errors.ts
  create  src/modules/blog-posts/blog-post.model.ts
  create  src/modules/blog-posts/blog-post.repository.ts
  create  src/modules/blog-posts/blog-post.routes.test.ts
  create  src/modules/blog-posts/blog-post.routes.ts
  create  src/modules/blog-posts/blog-post.service.test.ts
  create  src/modules/blog-posts/blog-post.service.ts
Packages to add (offered after applying; --install adds them without asking):
  npm      zod ^4.1
Next steps:
  1. Register the error handler in the file that creates your Hono app, with `app.onError(errorHandler)`.
  2. Mount the routes in the file that creates your Hono app, with `app.route("/blog-posts", blogPostRoutes(new BlogPostService(new InMemoryBlogPostRepository())))`.
```

The `(with error)` part means `resource` builds on the `error` piece. cuilo adds `error` first when the project does not have it yet, and passes on the inputs they share, such as `tests`. The next steps are what is left for you to do; see [next steps and wiring](#next-steps-and-wiring).

If you leave out an input that has no default, cuilo asks for it in a terminal. It also asks for an input whose default comes from another input, offering that default in brackets: `plural` defaults to the plural of `name`, and Enter keeps it.

```text
Singular name, e.g. `blog-post`: blog-post
Plural name for routes, tables and folders [blog-posts]:
```

The plural follows English rules for the last word: `category` gives `categories`, `box` gives `boxes` and `person` gives `people`. A word that is already plural, like `posts` or `news`, stays as it is. Only the last word changes, so give a compound its plural yourself, as in `-i plural=mothers-in-law`.

With `--no-input`, or without a terminal, inputs with a default take it, and cuilo stops when one without a default is missing:

```text
error: input `name` is required
```

An input can apply to some variants only, like `module`, the Go module path, above. cuilo asks for it, checks it and records it in `cuilo.lock` only with those variants, and refuses it with the others:

```text
error: input `module` does not apply to the `hono` variant, only to `chi`, `echo` or `echo-v5`
```

cuilo never asks about true-or-false inputs. They take their default, and some defaults depend on the stack. For example, `tests` is on when the project can run the tests, such as a TypeScript project with Vitest.

## Choose a variant

Each piece picks a variant from the [detected stack](/guides/stack-detection/). To use another one, pass its name from `cuilo pack show`:

```sh
cuilo add ui/atom status-badge --variant svelte --dry-run
```

```text
add ui/atom
  create  src/ui/atoms/status-badge/status-badge.svelte
  create  src/ui/atoms/status-badge/index.ts
```

## Choose where files go

cuilo picks the folder in this order:

1. `--target` on the command line.
2. `paths` in `cuilo.json`.
3. The variant's own folder, if it has one; when it lists alternatives, the first one the project has.
4. The piece's default folder.

```sh
cuilo add ui/atom status-badge --target src/ui/badges --dry-run
```

```text
add ui/atom
  create  src/ui/badges/status-badge/status-badge.module.css
  create  src/ui/badges/status-badge/status-badge.tsx
  create  src/ui/badges/status-badge/index.ts
```

To set a folder for every run, add `paths` to `cuilo.json`. Use `defaults` to set input values. The keys are piece names without the pack:

```json title="cuilo.json"
{
	"paths": { "atom": "src/ui/primitives" },
	"defaults": { "atom": { "tests": true } }
}
```

```sh
cuilo add ui/atom status-badge --dry-run
```

```text
add ui/atom
  create  src/ui/primitives/status-badge/status-badge.module.css
  create  src/ui/primitives/status-badge/status-badge.test.tsx
  create  src/ui/primitives/status-badge/status-badge.tsx
  create  src/ui/primitives/status-badge/index.ts
Packages to add (offered after applying; --install adds them without asking):
  npm      vitest ^4.0 (dev)
  npm      @testing-library/react ^16.3 (dev)
  npm      @testing-library/dom ^10.4 (dev)
```

A value you pass with `-i` wins over `defaults`. See the [`cuilo.json` reference](/reference/configuration/).

:::caution
A pack can write only to the paths its `pack.toml` allows. The `ui` pack allows `src/ui/**` and the folders its Flutter, Compose and SwiftUI variants use. A folder outside them rejects the plan with exit code 3:

```text
The plan was rejected:
  src/components/status-badge/status-badge.module.css: the pack does not declare permission to write here
  src/components/status-badge/status-badge.tsx: the pack does not declare permission to write here
  src/components/status-badge/index.ts: the pack does not declare permission to write here
```
:::

## Next steps and wiring

Some setup lives in your own files, such as registering an error handler or mounting new routes in the app's entry file. cuilo lists it under `Next steps:`, at the end of the output, once the plan is applied. With `--dry-run`, it comes after the plan. The steps come in your language when the piece translates them, as the official packs do for Mexican Spanish; see [`LANG`](/reference/environment/).

With `--wire`, cuilo does the steps it can as patches in the plan instead, so you review them with the other changes. In the Hono project above, whose `src/index.ts` is the one `create-hono` writes:

```sh
cuilo add backend/resource blog-post --wire --dry-run --diff
```

```text
add backend/resource (with error)
  create  src/shared/error-handler.ts
  …
  create  src/modules/blog-posts/blog-post.service.ts
  modify  src/index.ts
      @@ -1,9 +1,16 @@
       import { Hono } from 'hono'
      +import { errorHandler } from "./shared/error-handler";
      +import { blogPostRoutes } from "./modules/blog-posts/blog-post.routes";
      +import { BlogPostService } from "./modules/blog-posts/blog-post.service";
      +import { InMemoryBlogPostRepository } from "./modules/blog-posts/blog-post.repository";
       
       const app = new Hono()
      +app.onError(errorHandler);
       
       app.get('/', (c) => {
         return c.text('Hello Hono!')
       })
       
      +app.route("/blog-posts", blogPostRoutes(new BlogPostService(new InMemoryBlogPostRepository())));
      +
       export default app
Packages to add (offered after applying; --install adds them without asking):
  npm      zod ^4.1
```

These imports have no extension because this project resolves them like a bundler does. Where its `tsconfig.json` uses `NodeNext`, as in create-hono's Node.js and Vercel templates, they end in `.js`, in the patched entry file and in the generated files alike. See [relative imports in generated code](/guides/stack-detection/#relative-imports-in-generated-code).

To wire every time, set `wire = true` in your [user config](/reference/user-config/). `--no-wire` turns it off for one run.

```toml title="config.toml"
wire = true
```

cuilo applies a step's patches all or none. When one cannot apply, for example when `src/index.ts` has no line that exports or serves the app, cuilo leaves that step to you: it lists the step and notes why.

```text
Notes:
  src/index.ts: no line contains `export default app`, `export const handler = handle(app)`, `fire(app)` or `serve(`; wire it by hand
```

In the official `backend` pack, cuilo can wire Hono's `src/index.ts` or `src/index.tsx`, FastAPI's `app/main.py` and the module declarations in Axum's `src/main.rs`. For Hono, that covers every `create-hono` template with one of those entry files: Node.js, Bun, Cloudflare Workers, Vercel, AWS Lambda, Lambda@Edge and Fastly (`src/index.ts`), and Cloudflare Pages and Cloudflare Workers + Vite (`src/index.tsx`). A project with both files gets the wiring in `src/index.ts`. The templates with another entry file list the Hono steps instead: Deno (`main.ts`), Next.js and HonoX. Netlify's template has neither a `package.json` nor a `deno.json`, so cuilo does not detect Hono there. The other steps, such as those for Express and Go, which have no conventional entry file, are always listed.

- Wiring applies only to pieces in their default folder, since the imports it adds point there. With `--target` or `paths`, the steps are listed.
- `cuilo adopt` lists no steps and wires nothing.
- `cuilo update` keeps the wiring cuilo applied up to date in the file it wired, and never wires a piece you added without it. See [updates](/guides/updates/).

## Remove a piece

`cuilo remove` takes a generated piece out of the project again. Name it as you did for `cuilo add`. In the Hono project above, after `cuilo add backend/resource blog-post --wire`:

```sh
cuilo remove backend/resource blog-post --dry-run
```

```text
remove backend/resource blog-post
  modify  src/index.ts
  delete  src/modules/blog-posts/blog-post.model.ts
  delete  src/modules/blog-posts/blog-post.repository.ts
  delete  src/modules/blog-posts/blog-post.routes.test.ts
  delete  src/modules/blog-posts/blog-post.routes.ts
  delete  src/modules/blog-posts/blog-post.service.test.ts
  delete  src/modules/blog-posts/blog-post.service.ts
Next steps:
  1. Nothing requires `backend/error` (error-eed4a2fdfe) any more; remove it with `cuilo remove error-eed4a2fdfe` if you no longer use it.
```

The plan works from what `cuilo.lock` recorded for the piece:

- **Its files** are deleted while they still hold what cuilo wrote, which cuilo checks against the hash in `cuilo.lock`. A file you edited stays, listed under `Kept:`, and cuilo stops tracking it. When any region of the piece stays, as below, its files stay too, even the ones you did not edit, so a line that stays never points at a deleted file. Folders the deletions leave empty go too.
- **The regions it inserted** into other files, such as the imports and the `app.route(…)` line in `src/index.ts`, are taken out where cuilo inserted them. `cuilo.lock` records each region's place by the two lines on either side of it, so cuilo takes out that copy and never the same text somewhere else, such as `PORT=3000` inside `APP_PORT=3000` or a `color: red;` in another CSS block. If you edited one of the piece's regions, or the lines on both sides of it, so that cuilo can no longer tell which copy it inserted, every region of that piece in that file stays, so a file never keeps a line without the import it needs. A region that a piece you keep relies on stays, and that piece takes it over, so the region goes when you remove that piece. Text the file had before the piece was added, such as an import you wrote, is never taken out. When you remove several pieces at once and one of them keeps its regions in a file, the regions of the others that it relies on there stay too. cuilo finds each region by the copy it keeps in `.cuilo/objects`; in a fresh clone, which has no `.cuilo/`, it rebuilds the regions of `anchor` and `import` patches from the piece, and a CSS or env region it cannot rebuild stays.
- **`cuilo.lock`** drops the piece, and drops a pack once the project has no pieces from it and no other pack requires it.
- **Packages** the piece imports, such as `zod`, stay installed. When the project declares one that no piece you keep lists, a next step names it, as in ``Remove `zod` from package.json if nothing else uses it``.
- **Nothing else** changes: cuilo touches only the files and regions `cuilo.lock` recorded for the piece.

With a file you edited, the plan lists it:

```text
Kept:
  src/modules/blog-posts/blog-post.service.ts: you edited it, so it stays and cuilo stops tracking it
```

With a line you edited, the plan keeps that piece's regions in the file and its files. In a Hono project where you ran only `cuilo add backend/error --wire` and then changed the `app.onError(errorHandler);` line it wired into `src/index.ts`, `cuilo remove backend/error` lists:

```text
Kept:
  src/index.ts: you edited a region `backend/error` (error-765780867f) inserted here, or the lines around it, so all its regions here stay
  src/shared/error-handler.ts: kept because `src/index.ts` keeps this piece's edited lines; cuilo stops tracking it
  src/shared/errors.ts: kept because `src/index.ts` keeps this piece's edited lines; cuilo stops tracking it
```

`--diff` shows the lines each change takes out, `--review` lets you keep some of them hunk by hunk, and `--yes` applies without asking. `cuilo undo` brings back the files, the regions and `cuilo.lock`. The [team policy](/guides/team-policies/) applies as to any plan, and no removal deletes or edits `cuilo.policy.toml`, `cuilo.lock`, `.cuilo/` or `.git/`. With `--json`, the plan also lists the instance ids it removes as `removed`, and what stays as `kept`, each with its `path`, its `kind` (`file` or `region`) and a `reason`.

### Name the piece to remove

- `pack/piece` or a piece name, as for `cuilo add`, then the value of its `name` input: `cuilo remove resource blog-post`. Any case form matches, so `BlogPost` works too.
- Leave out the name when the project has one instance of the piece. With several, cuilo lists them and stops.
- An instance id, as `cuilo status --json` shows it under `instance`: `cuilo remove resource-d2d5ce89a7`.
- `--pack <pack>` instead of a piece removes every piece from that pack, as in `cuilo remove --pack backend`.

### Pieces that other pieces require

`backend/resource` requires `backend/error`, which is why `cuilo add` added both. While a `resource` stays, cuilo refuses to remove `error`, exits with `1` and names the pieces that require it:

```text
error: other pieces require what you are removing: `backend/resource blog-post` (resource-d2d5ce89a7) requires `backend/error` (error-eed4a2fdfe); remove those first, or remove them too with --with-dependents
```

`--with-dependents` removes them in one plan, together with the pieces that require those:

```sh
cuilo remove backend/error --with-dependents --dry-run
```

```text
remove backend/error (with backend/resource blog-post)
  modify  src/index.ts
  …
  delete  src/shared/errors.ts
Notes:
  cuilo.lock: no pack requires `backend` any more and the project has no pieces from it, so cuilo.lock drops it
Next steps:
  1. Remove `vitest` and `zod` from package.json if nothing else uses them; cuilo does not uninstall packages.
```

Removing `resource` keeps `error`, which your own code may use too; the next step above says when nothing requires it any more. cuilo reads what each piece requires from its pack, at the version `cuilo.lock` pins or else the newest one it has, such as the official packs in the binary. When it has no version of a pack at all, the plan notes that it could not check that pack's pieces.

## Use other packs

`--from <source>` loads a pack before generating from it:

```sh
cuilo add mine/note release-plan --from ./packs/mine
```

Once you apply that plan, `cuilo.lock` pins the pack. After that, `cuilo pack list` shows it, and later commands find it by name without `--from`.

`cuilo pack add <source>` loads and verifies a pack without generating anything:

```sh
cuilo pack add ./packs/mine
```

```text
Loaded mine 0.1.0 from path:./packs/mine (not signed by a trusted key)
```

A source can be a folder, a GitHub tag (`gh:`), a git repository over SSH (`git:`), an HTTPS tarball, a registry item (`registry:`) or a namespace from `cuilo.json`. See [Pack sources](/packs/sources/), [Signing](/packs/signing/) and [Write a pack](/packs/write-a-pack/).

### Packs that require other packs

A pack can build on other packs, which it names by a namespace of your `cuilo.json`, such as `@acme/base`, or as an official pack, such as `official:ui`. cuilo loads them with the pack, and `cuilo pack add` lists what each requirement resolved to:

```text
Loaded acme-ui 0.1.0 from path:./packs/acme-ui (not signed by a trusted key)
Requires:
  acme-ui requires @acme/base ^1.2: acme-base 1.3.0 from @acme/base (not signed by a trusted key)
```

When a piece requires a piece of a required pack, `cuilo add` adds both in one plan, as in `add acme-ui/card (with acme-base/button)`. `cuilo.lock` pins each required pack with the range that brought it in, and `cuilo update` keeps them within the ranges. When no version satisfies every pack, or a namespace is missing, cuilo changes nothing and says which packs and ranges clash. See [packs that build on other packs](/packs/write-a-pack/#packs-that-build-on-other-packs).
