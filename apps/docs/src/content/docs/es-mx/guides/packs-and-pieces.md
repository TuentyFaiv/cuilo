---

title: Packs y piezas
description: Los packs oficiales y sus piezas, y cómo nombrar una pieza, definir sus entradas, elegir una variante, decidir a dónde van sus archivos y quitarla de nuevo.
---

Un pack es un conjunto versionado de piezas. Una pieza es una cosa que puedes generar, como un componente o un recurso REST. Esta guía cubre los packs oficiales y las opciones que comparten todas las piezas.

## Los packs oficiales

`cuilo pack list` muestra los packs que puedes usar en el proyecto actual:

```sh
cuilo pack list
```

```text
backend 0.3.0  official:backend
  database, error, middleware, resource
ui 0.3.0  official:ui
  atom, molecule, organism
```

Los packs oficiales vienen dentro del binario de cuilo, así que un cuilo más nuevo trae su siguiente versión. Sus nombres, `ui` y `backend`, están reservados. Un pack de cualquier otro origen tiene que usar otro nombre.

| Pieza                | Qué genera                                                                   | Carpeta por defecto     |
| -------------------- | ---------------------------------------------------------------------------- | ----------------------- |
| `ui/atom`            | El bloque de UI más pequeño, como un badge, un ícono o una etiqueta          | `src/ui/atoms`          |
| `ui/molecule`        | Un grupo pequeño de átomos con una sola tarea, como un campo con su etiqueta | `src/ui/molecules`      |
| `ui/organism`        | Una sección propia de una interfaz, hecha de moléculas, como un encabezado   | `src/ui/organisms`      |
| `backend/resource`   | Un recurso REST por capas: modelo, repositorio, servicio, rutas y pruebas    | `src/modules/<plural>`  |
| `backend/error`      | Errores de la aplicación con formato problem details de RFC 9457             | `src/shared`            |
| `backend/middleware` | Middleware que propaga o crea un encabezado de la solicitud                  | `src/shared/middleware` |
| `backend/database`   | La conexión que usan los repositorios del ORM, leída de `DATABASE_URL`       | `src/shared`            |

Algunas variantes usan su propia carpeta. Por ejemplo, Flutter escribe en `lib/`, Axum en `src/` y las variantes de Go en `internal/`. Las páginas de [ui](/es-mx/directory/ui/) y [backend](/es-mx/directory/backend/) listan cada stack y cada carpeta.

## Nombra una pieza

Escribe una pieza como `pack/piece`. Si solo un pack cargado tiene una pieza con ese nombre, puedes omitir el pack:

```sh
cuilo add atom status-badge
```

Si varios packs la tienen, cuilo se detiene y te pide escribirla como `pack/piece`.

## Define las entradas

`cuilo pack show <pack>` lista cada pieza con sus entradas y variantes:

```sh
cuilo pack show backend
```

```text
backend 0.3.0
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

El argumento después de la pieza llena su entrada `name`. Puedes escribirlo con cualquier combinación de mayúsculas y minúsculas, así que `blog-post` y `BlogPost` dan los mismos archivos. Define las demás entradas con `-i key=value`, una vez por entrada. Las entradas de verdadero o falso aceptan `true` o `false`, `yes` o `no`, `y` o `n`, `1` o `0`, y `on` u `off`.

En un proyecto de Hono con TypeScript y Vitest 5, que el plan no vuelve a listar porque el proyecto ya lo declara:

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
  1. Registra el manejador de errores en el archivo que crea tu app de Hono, con `app.onError(errorHandler)`.
  2. Monta las rutas en el archivo que crea tu app de Hono, con `app.route("/blog-posts", blogPostRoutes(new BlogPostService(new InMemoryBlogPostRepository())))`.
```

La parte `(with error)` significa que `resource` se apoya en la pieza `error`. cuilo agrega `error` primero cuando el proyecto todavía no la tiene, y le pasa las entradas que comparten, como `tests`. Los siguientes pasos son lo que te queda por hacer; consulta [siguientes pasos y conexión](#siguientes-pasos-y-conexión).

Si omites una entrada que no tiene valor por defecto, cuilo te la pide en una terminal. También te pide una entrada cuyo valor por defecto sale de otra entrada, y te ofrece ese valor entre corchetes: `plural` toma por defecto el plural de `name`, y Enter lo conserva.

```text
Singular name, e.g. `blog-post`: blog-post
Plural name for routes, tables and folders [blog-posts]:
```

El plural sigue las reglas del inglés para la última palabra: `category` da `categories`, `box` da `boxes` y `person` da `people`. Una palabra que ya está en plural, como `posts` o `news`, se queda igual. Solo cambia la última palabra, así que a un compuesto dale tú su plural, como en `-i plural=mothers-in-law`.

Con `--no-input`, o sin una terminal, las entradas con valor por defecto lo toman, y cuilo se detiene cuando falta una que no lo tiene:

```text
error: input `name` is required
```

Una entrada puede aplicar solo a algunas variantes, como `module`, la ruta del módulo de Go, de arriba. cuilo la pide, la revisa y la registra en `cuilo.lock` solo con esas variantes, y la rechaza con las demás:

```text
error: input `module` does not apply to the `hono` variant, only to `chi`, `echo` or `echo-v5`
```

cuilo nunca pregunta por las entradas de verdadero o falso. Toman su valor por defecto, y algunos valores por defecto dependen del stack. Por ejemplo, `tests` está activada cuando el proyecto puede correr las pruebas, como un proyecto de TypeScript con Vitest.

## Elige una variante

Cada pieza elige una variante según el [stack detectado](/es-mx/guides/stack-detection/). Para usar otra, pasa su nombre tal como aparece en `cuilo pack show`:

```sh
cuilo add ui/atom status-badge --variant svelte --dry-run
```

```text
add ui/atom
  create  src/ui/atoms/status-badge/status-badge.svelte
  create  src/ui/atoms/status-badge/index.ts
```

## Elige a dónde van los archivos

cuilo elige la carpeta en este orden:

1. `--target` en la línea de comandos.
2. `paths` en `cuilo.json`.
3. La carpeta propia de la variante, si tiene una; si lista alternativas, la primera que tiene el proyecto.
4. La carpeta por defecto de la pieza.

```sh
cuilo add ui/atom status-badge --target src/ui/badges --dry-run
```

```text
add ui/atom
  create  src/ui/badges/status-badge/status-badge.module.css
  create  src/ui/badges/status-badge/status-badge.tsx
  create  src/ui/badges/status-badge/index.ts
```

Para fijar una carpeta en cada ejecución, agrega `paths` a `cuilo.json`. Usa `defaults` para definir valores de entradas. Las claves son nombres de piezas sin el pack:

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

Un valor que pasas con `-i` tiene prioridad sobre `defaults`. Consulta la [referencia de `cuilo.json`](/es-mx/reference/configuration/).

:::caution
Un pack solo puede escribir en las rutas que permite su `pack.toml`. El pack `ui` permite `src/ui/**` y las carpetas que usan sus variantes de Flutter, Compose y SwiftUI. Una carpeta fuera de esas rutas hace que se rechace el plan con el código de salida 3:

```text
The plan was rejected:
  src/components/status-badge/status-badge.module.css: the pack does not declare permission to write here
  src/components/status-badge/status-badge.tsx: the pack does not declare permission to write here
  src/components/status-badge/index.ts: the pack does not declare permission to write here
```
:::

## Siguientes pasos y conexión

Parte de la configuración vive en tus propios archivos, como registrar un manejador de errores o montar rutas nuevas en el archivo de entrada de la app. cuilo la lista en `Next steps:`, al final de la salida, una vez que aplica el plan. Con `--dry-run`, aparece después del plan. Los pasos salen en tu idioma cuando la pieza los traduce, como lo hacen los packs oficiales para el español de México; consulta [`LANG`](/es-mx/reference/environment/).

Con `--wire`, cuilo hace los pasos que puede como parches dentro del plan, así que los revisas junto con los demás cambios. En el proyecto de Hono de arriba, cuyo `src/index.ts` es el que escribe `create-hono`:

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

Estos imports no llevan extensión porque este proyecto los resuelve como lo hace un bundler. Donde su `tsconfig.json` usa `NodeNext`, como en las plantillas de Node.js y Vercel de create-hono, terminan en `.js`, tanto en el archivo de entrada parcheado como en los archivos generados. Consulta [imports relativos en el código generado](/es-mx/guides/stack-detection/#imports-relativos-en-el-código-generado).

Para conectar siempre, define `wire = true` en tu [configuración de usuario](/es-mx/reference/user-config/). `--no-wire` lo desactiva en una ejecución.

```toml title="config.toml"
wire = true
```

cuilo aplica los parches de un paso todos o ninguno. Si uno no se puede aplicar, por ejemplo cuando `src/index.ts` no tiene una línea que exporte o sirva la app, cuilo te deja ese paso a ti: lo lista y anota el motivo.

```text
Notes:
  src/index.ts: no line contains `export default app`, `export const handler = handle(app)`, `fire(app)` or `serve(`; wire it by hand
```

En el pack oficial `backend`, cuilo puede conectar el `src/index.ts` o `src/index.tsx` de Hono, el `app/main.py` de FastAPI y las declaraciones de módulo en el `src/main.rs` de Axum. En Hono, eso cubre todas las plantillas de `create-hono` con uno de esos archivos de entrada: Node.js, Bun, Cloudflare Workers, Vercel, AWS Lambda, Lambda@Edge y Fastly (`src/index.ts`), y Cloudflare Pages y Cloudflare Workers + Vite (`src/index.tsx`). Un proyecto con los dos archivos recibe la conexión en `src/index.ts`. Las plantillas con otro archivo de entrada listan los pasos de Hono: Deno (`main.ts`), Next.js y HonoX. La plantilla de Netlify no tiene `package.json` ni `deno.json`, así que cuilo no detecta Hono en ella. Los demás pasos, como los de Express y Go, que no tienen un archivo de entrada convencional, siempre se listan.

- La conexión solo se aplica a las piezas que están en su carpeta por defecto, porque los imports que agrega apuntan ahí. Con `--target` o `paths`, los pasos se listan.
- `cuilo adopt` no lista pasos ni conecta nada.
- `cuilo update` mantiene al día la conexión que aplicó cuilo en el archivo donde la aplicó, y nunca conecta una pieza que agregaste sin ella. Consulta [actualizaciones](/es-mx/guides/updates/).

## Quita una pieza

`cuilo remove` vuelve a sacar del proyecto una pieza generada. Nómbrala como lo hiciste con `cuilo add`. En el proyecto de Hono de arriba, después de `cuilo add backend/resource blog-post --wire`:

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

El plan parte de lo que `cuilo.lock` registró de la pieza:

- **Sus archivos** se borran mientras conservan lo que escribió cuilo, que cuilo compara con el hash de `cuilo.lock`. Un archivo que editaste se queda, aparece en `Kept:` y cuilo deja de seguirlo. Cuando alguna región de la pieza se queda, como se explica abajo, sus archivos también se quedan, incluso los que no editaste, para que una línea que se queda nunca apunte a un archivo borrado. Las carpetas que los borrados dejan vacías también se van.
- **Las regiones que insertó** en otros archivos, como los imports y la línea `app.route(…)` de `src/index.ts`, se sacan del lugar donde cuilo las insertó. `cuilo.lock` registra el lugar de cada región por las dos líneas de cada lado, así que cuilo saca esa copia y nunca el mismo texto en otra parte, como `PORT=3000` dentro de `APP_PORT=3000` o un `color: red;` de otro bloque de CSS. Si editaste una de las regiones de la pieza, o las líneas de ambos lados, de modo que cuilo ya no puede saber qué copia insertó, todas las regiones de esa pieza en ese archivo se quedan, para que un archivo nunca conserve una línea sin el import que necesita. Una región de la que depende una pieza que conservas se queda, y esa pieza se hace cargo de ella, así que la región se va cuando quitas esa pieza. El texto que el archivo ya tenía antes de agregar la pieza, como un import que escribiste tú, nunca se saca. Cuando quitas varias piezas a la vez y una de ellas conserva sus regiones en un archivo, también se quedan ahí las regiones de las otras de las que depende. cuilo encuentra cada región por la copia que guarda en `.cuilo/objects`; en un clon recién hecho, que no tiene `.cuilo/`, reconstruye desde la pieza las regiones de los parches `anchor` e `import`, y una región de CSS o de env que no puede reconstruir se queda.
- **`cuilo.lock`** quita la pieza, y quita un pack cuando el proyecto ya no tiene piezas de él y ningún otro pack lo requiere.
- **Los paquetes** que importa la pieza, como `zod`, siguen instalados. Cuando el proyecto declara uno que ninguna pieza que conservas lista, un siguiente paso lo nombra, como en ``Remove `zod` from package.json if nothing else uses it``.
- **Nada más** cambia: cuilo solo toca los archivos y las regiones que `cuilo.lock` registró de la pieza.

Si editaste un archivo, el plan lo lista:

```text
Kept:
  src/modules/blog-posts/blog-post.service.ts: you edited it, so it stays and cuilo stops tracking it
```

Si editaste una línea, el plan conserva las regiones de esa pieza en el archivo y sus archivos. En un proyecto de Hono donde solo ejecutaste `cuilo add backend/error --wire` y luego cambiaste la línea `app.onError(errorHandler);` que conectó en `src/index.ts`, `cuilo remove backend/error` lista:

```text
Kept:
  src/index.ts: you edited a region `backend/error` (error-765780867f) inserted here, or the lines around it, so all its regions here stay
  src/shared/error-handler.ts: kept because `src/index.ts` keeps this piece's edited lines; cuilo stops tracking it
  src/shared/errors.ts: kept because `src/index.ts` keeps this piece's edited lines; cuilo stops tracking it
```

`--diff` muestra las líneas que saca cada cambio, `--review` te deja conservar algunas fragmento por fragmento y `--yes` aplica sin preguntar. `cuilo undo` devuelve los archivos, las regiones y `cuilo.lock`. La [política del equipo](/es-mx/guides/team-policies/) aplica como en cualquier plan, y ningún borrado elimina ni edita `cuilo.policy.toml`, `cuilo.lock`, `.cuilo/` ni `.git/`. Con `--json`, el plan también lista en `removed` los ids de las instancias que quita, y en `kept` lo que se queda, cada uno con su `path`, su `kind` (`file` o `region`) y un `reason`.

### Nombra la pieza que quitas

- `pack/piece` o el nombre de una pieza, como en `cuilo add`, y luego el valor de su entrada `name`: `cuilo remove resource blog-post`. Coincide en cualquier forma de escritura, así que `BlogPost` también sirve.
- Omite el nombre cuando el proyecto tiene una sola instancia de la pieza. Si tiene varias, cuilo las lista y se detiene.
- El id de una instancia, como lo muestra `cuilo status --json` en `instance`: `cuilo remove resource-d2d5ce89a7`.
- `--pack <pack>` en lugar de una pieza quita todas las piezas de ese pack, como en `cuilo remove --pack backend`.

### Piezas que otras piezas requieren

`backend/resource` requiere `backend/error`, por eso `cuilo add` agregó las dos. Mientras quede un `resource`, cuilo se niega a quitar `error`, termina con `1` y nombra las piezas que lo requieren:

```text
error: other pieces require what you are removing: `backend/resource blog-post` (resource-d2d5ce89a7) requires `backend/error` (error-eed4a2fdfe); remove those first, or remove them too with --with-dependents
```

`--with-dependents` las quita en un solo plan, junto con las piezas que requieren a esas:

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

Quitar `resource` conserva `error`, que tu propio código también puede usar; el siguiente paso de arriba te avisa cuando ya nada lo requiere. cuilo lee lo que requiere cada pieza de su pack, en la versión que fija `cuilo.lock` o, si no, la más nueva que tiene, como los packs oficiales del binario. Cuando no tiene ninguna versión de un pack, el plan anota que no pudo revisar las piezas de ese pack.

## Usa otros packs

`--from <source>` carga un pack antes de generar a partir de él:

```sh
cuilo add mine/note release-plan --from ./packs/mine
```

Cuando aplicas ese plan, `cuilo.lock` fija el pack. A partir de ahí, `cuilo pack list` lo muestra, y los comandos siguientes lo encuentran por su nombre sin `--from`.

`cuilo pack add <source>` carga y verifica un pack sin generar nada:

```sh
cuilo pack add ./packs/mine
```

```text
Loaded mine 0.1.0 from path:./packs/mine (not signed by a trusted key)
```

Un origen puede ser una carpeta, un tag de GitHub (`gh:`), un repositorio de git por SSH (`git:`), un tarball por HTTPS, un elemento de registro (`registry:`) o un espacio de nombres de `cuilo.json`. Consulta [Orígenes de packs](/es-mx/packs/sources/), [Firma un pack](/es-mx/packs/signing/) y [Escribe un pack](/es-mx/packs/write-a-pack/).

### Packs que requieren otros packs

Un pack puede basarse en otros packs, que nombra con un espacio de nombres de tu `cuilo.json`, como `@acme/base`, o como pack oficial, como `official:ui`. cuilo los carga junto con el pack, y `cuilo pack add` lista a qué se resolvió cada requisito:

```text
Loaded acme-ui 0.1.0 from path:./packs/acme-ui (not signed by a trusted key)
Requires:
  acme-ui requires @acme/base ^1.2: acme-base 1.3.0 from @acme/base (not signed by a trusted key)
```

Cuando una pieza requiere una pieza de un pack requerido, `cuilo add` agrega ambas en un mismo plan, como en `add acme-ui/card (with acme-base/button)`. `cuilo.lock` fija cada pack requerido con el rango que lo trajo, y `cuilo update` los mantiene dentro de los rangos. Cuando ninguna versión cumple con todos los packs, o falta un espacio de nombres, cuilo no cambia nada y dice qué packs y rangos chocan. Consulta [packs que se basan en otros packs](/es-mx/packs/write-a-pack/#packs-que-se-basan-en-otros-packs).
