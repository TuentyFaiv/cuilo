---

title: SDK de TypeScript
description: Lee el directorio de packs de la comunidad, resuelve orígenes de packs y valida los archivos de cuilo desde TypeScript o JavaScript, en Node, Bun y el navegador, con @cuilo/sdk.
---

`@cuilo/sdk` es una biblioteca para herramientas alrededor de cuilo, como extensiones de editor, páginas web, bots y revisiones de CI. Lee el [directorio de packs de la comunidad](/es-mx/packs/directory/), lee y resuelve [orígenes de packs](/es-mx/packs/sources/) exactamente como cuilo, y valida los archivos de cuilo contra sus [esquemas JSON](/es-mx/reference/schemas/). Funciona en Node 20 o más reciente, Bun y el navegador, y su única dependencia es [fetchzen](https://www.npmjs.com/package/fetchzen), que manda sus peticiones.

```sh
npm install @cuilo/sdk
```

El SDK tiene sus propias versiones `0.x`, que se publican aparte de cuilo, así que su API todavía puede cambiar de una a otra. Cada versión dice qué lee:

| Constante                        | Qué es                                                                      |
| -------------------------------- | --------------------------------------------------------------------------- |
| `CUILO_VERSION`                  | La versión de cuilo cuyos esquemas JSON incluye, p. ej. `2.0.0-beta.0`.     |
| `DIRECTORY_INDEX_SCHEMA_VERSION` | El único `schema_version` del `index.json` del directorio que lee, hoy `1`. |

## El directorio de la comunidad

```ts
import { fetchDirectoryIndex, getPack, packAddCommand, searchPacks, tierLabel } from "@cuilo/sdk";

const { index, commit } = await fetchDirectoryIndex();

for (const pack of searchPacks(index, "svelte card")) {
	console.log(`${pack.id} (${tierLabel(pack.tier)}): ${pack.description}`);
	console.log(`  ${packAddCommand(pack)}`);
}

const cards = getPack(index, "acme/acme-ui", { tier: "signed" });
```

`fetchDirectoryIndex()` lee el índice como lo hace cuilo.dev: le pregunta a la API de GitHub en qué commit está la rama `index` del directorio, luego lee `index.json` en ese commit desde `raw.githubusercontent.com` y devuelve `{ index, url, commit }`, así que una página puede decir qué commit muestra. Los dos servidores les responden a los navegadores. Acepta estas opciones:

| Opción        | Qué hace                                                                                          |
| ------------- | ------------------------------------------------------------------------------------------------- |
| `url`         | Lee esta URL `https://` en su lugar, como un espejo. Entonces no hay `commit`.                    |
| `commit`      | Lee la rama `index` en este commit en lugar de preguntarle a GitHub en cuál está.                 |
| `repository`  | Otro repositorio de directorio, `owner/name`, en lugar de `TuentyFaiv/cuilo-directory`.           |
| `githubToken` | Un token que solo se manda a `api.github.com`, para un límite de peticiones más alto.             |
| `fetch`       | El `fetch` con el que se mandan las peticiones, como uno falso en pruebas o uno que guarda caché. |
| `timeout`     | Cuántos milisegundos puede tardar cada petición; 15 000 de forma predeterminada.                  |
| `signal`      | Un `AbortSignal` que cancela las peticiones.                                                      |
| `schema`      | El esquema contra el que se revisa el índice en lugar del incluido.                               |

Cada índice se revisa dos veces: contra `directory-index.schema.json` y luego con las reglas con las que cuilo lee un índice. Las descripciones deben ser una línea de texto plano sin caracteres de control, sin caracteres de formato invisibles y sin un `<` que pueda abrir una etiqueta HTML; las URL deben ser URL `https://` simples; el `source.github` de un pack debe ser un repositorio de GitHub, `owner/name`, y su `source.folder` una carpeta de nombres simples como `packs/ui`, como en un listado; los nombres de paquetes, los globs y los stacks solo pueden tener los caracteres que cuilo permite; cada lista tiene el límite de cuilo; y los ids y los nombres no se repiten. Así, una página puede mostrar lo que tiene el índice sin escaparlo antes como marcado. Las licencias se revisan como expresiones SPDX, pero solo su sintaxis: cuilo además revisa cada identificador contra la lista de licencias SPDX, que el SDK no incluye.

Para leer un índice que ya tienes, pásale su texto, sus bytes o el objeto ya leído a `parseDirectoryIndex()`, que devuelve el índice o lanza un `ValidationError` con cada problema. `validateDirectoryIndex()` devuelve los problemas en su lugar.

`fetchDirectoryIndex()` lanza un `DirectoryError`, cuyo `code` dice por qué:

| `code`      | Cuándo                                                                                 |
| ----------- | -------------------------------------------------------------------------------------- |
| `missing`   | GitHub respondió que el directorio o su rama `index` no existen (404, 422).            |
| `http`      | Un servidor respondió con otro error; `status` tiene el estado HTTP.                   |
| `network`   | Ningún servidor respondió, o la petición tardó demasiado.                              |
| `too-large` | El índice pesa más de 16 MiB, lo más que lee cuilo; el SDK deja de leer ahí.           |
| `invalid`   | El índice no cumple el esquema o las reglas de cuilo; `cause` es el `ValidationError`. |

### Encontrar packs

| Función                                      | Qué devuelve                                                                                                                                                                        |
| -------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `searchPacks(index, query, { tier })`        | Los packs de todos los niveles cuyo id, descripción, tipos, stacks o nombres de piezas tienen cada palabra de `query`, sin importar mayúsculas, como los lista `cuilo pack search`. |
| `getPack(index, id, { tier })`               | El pack listado como `id`, como `acme/acme-ui`.                                                                                                                                     |
| `getPackByName(index, name, { tier })`       | El pack con ese nombre, que no se repite en el directorio.                                                                                                                          |
| `filterByTier(packs, { tier })`              | Los packs de ese nivel o uno más alto.                                                                                                                                              |
| `latestVersion(pack)`                        | La versión que carga `cuilo pack add` de forma predeterminada: la más nueva que no es preliminar, o si no, la más nueva.                                                            |
| `packAddCommand(pack)`                       | `cuilo pack add <id>`, con `--tier signed` para un pack que nadie revisó.                                                                                                           |
| `tierLabel(tier)`, `meetsTier(tier, lowest)` | Cómo nombra el directorio un nivel, como `Signed, not reviewed`, y si un nivel es igual a otro o más alto.                                                                          |

`tier` es el nivel más bajo que se incluye. `searchPacks()` lista todos los niveles salvo que pases uno, como `cuilo pack search`, así que muestra el nivel de cada pack con `tierLabel(pack.tier)`. En las demás es `reviewed` de forma predeterminada, como en `cuilo pack add`; pasa `{ tier: "signed" }` para también recibir los packs que pasaron las revisiones automáticas del directorio pero que nadie revisó. Consulta [Revisado y Firmado](/es-mx/packs/directory/).

## Orígenes de packs

```ts
import { formatSource, parseSource, resolveSource } from "@cuilo/sdk";

parseSource("gh:acme/packs/ui@v1.2.0");
// { kind: "github", owner: "acme", repo: "packs", dir: "ui", reference: "v1.2.0" }

parseSource("acme/acme-ui@1.2.0");
// { kind: "listed", id: "acme/acme-ui", namespace: "acme", name: "acme-ui", version: "1.2.0" }

formatSource(parseSource("ui")); // "official:ui"

const config = { sources: { "@acme": "gh:acme/packs@*" } }; // lo que tiene cuilo.json
const resolved = await resolveSource("@acme/cards", { config });
// { status: "resolved", source: "@acme/cards@v1.3.0", kind: "archive", url: "https://codeload.github.com/…", … }
```

`parseSource()` lee cada forma de [Orígenes de packs](/es-mx/packs/sources/) con las mismas reglas de cuilo, y un listado del directorio, `<namespace>/<pack>` con un `@<version>` opcional, cuando el texto no es otro origen. Lanza un `SourceError` con la razón de cuilo, como ``invalid pack source `gh:acme/packs`: expected `gh:owner/repo[/folder]@tag` ``. `parsePackSpec()` lee solo las formas de origen, `formatSource()` vuelve a escribir un origen como lo registra cuilo, y `parseNamespace()`, `namespaceAt()` y `formatNamespace()` leen los valores de `sources` en `cuilo.json`, `@*` incluido.

`resolveSource(source, options)` dice qué descarga un origen, sin git y sin sistema de archivos:

| Origen                                           | Se resuelve a                                                                                                                                                                                                                                                                                   |
| ------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `gh:owner/repo[/folder]@ref`                     | `kind: "archive"`: el archivo en `codeload.github.com`, `apiUrl` para el archivo de la API de GitHub, que acepta un token, y la carpeta en `folder`. La firma es el `pack.sig` de adentro.                                                                                                      |
| `https://…/pack.tar.gz`                          | `kind: "tarball"`: el tarball, y `signatureUrl`, el `.sig` de al lado que cuilo lee cuando el tarball no tiene `pack.sig`.                                                                                                                                                                      |
| `registry:https://….json`, `registry:@acme/card` | `kind: "registry-item"`: la URL del elemento, con `registry.namespaces` de la configuración del proyecto para un espacio de nombres.                                                                                                                                                            |
| `@acme/ui`, `@acme/ui@v1.2.0`                    | Con `sources` de la configuración del proyecto, y `member: "ui"`. Para un espacio de nombres escrito con `@*`, el tag de versión más nuevo según la API de GitHub, registrado como `@acme/ui@v1.3.0`, o el tag que nombres.                                                                     |
| `acme/acme-ui`, `acme/acme-ui@1.2.0`             | El tarball que verificó el directorio, con `listing`: el id, el nivel, la versión, el hash y el id de la llave de firma que fija, `signer`. El índice se descarga salvo que pases `index`.                                                                                                      |
| `ui`, `./packs/mine`, `git:…`                    | `status: "unresolved"`, con `reason` `official`, `path` o `git` y un mensaje: los packs oficiales vienen dentro de cuilo, las carpetas están en el disco del usuario y `git:` necesita git por SSH. Un espacio de nombres que apunta a una carpeta o a un repositorio `git:` se resuelve igual. |

Acepta `config` (el `cuilo.json` ya leído, por sus `sources` y su `registry.namespaces`), `index`, `tier` para los listados del directorio (`reviewed` de forma predeterminada), `attestation` y las opciones de red de `fetchDirectoryIndex()`. Lanza un `SourceError` donde cuilo rechazaría el origen, con un `code`: `invalid`, `unknown-namespace`, `namespace`, `registry`, `no-tags`, `not-listed`, `tier`, `version`, `attestation` o `fetch`.

Una página en el navegador solo puede descargar una URL si su servidor permite peticiones de otros sitios. La API de GitHub y `raw.githubusercontent.com` lo permiten, pero revisa los servidores de los archivos y de los releases antes de descargarlos desde una página.

### Cuando se exigen atestaciones

Pasa `attestation: true` para resolver como cuilo cuando se [exigen atestaciones](/es-mx/packs/signing/#exige-atestaciones-de-github), con `--require-attestation`, `signing.attestations` o una política del equipo: cada pack que no es oficial debe venir de un tarball de un release de un repositorio de GitHub, así que el resultado es `kind: "tarball"` con `attestation`, el `repository` (en minúsculas), el `tag` y el `file` que debe nombrar la atestación de GitHub.

| Origen                                                | Se resuelve a                                                                                                                                                                                                                    |
| ----------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `gh:owner/repo@tag`, `gh:owner/repo/packs/<name>@tag` | El release de `tag`: `<pack>-<version>.tar.gz` cuando el tag nombra una versión del pack que pide un espacio de nombres o la carpeta `packs/<name>`, o si no, el único tarball de pack del release, que nombra la API de GitHub. |
| `https://github.com/…/releases/download/…`            | El tarball tal cual.                                                                                                                                                                                                             |
| Un espacio de nombres, o un listado del directorio    | A lo que apunta, como arriba; el tarball de un listado debe estar en los releases de GitHub.                                                                                                                                     |
| Cualquier otro origen                                 | Un `SourceError` con el código `attestation`: carpetas, `git:`, elementos de registro, tarballs en otro lado y carpetas de `gh:` que no son `packs/<name>`. Los packs oficiales siguen `unresolved`.                             |

Cuando el release no tiene `<pack>-<version>.tar.gz`, cuilo descarga en su lugar el único tarball de pack del release; el SDK nombra el archivo sin revisar que exista. El SDK no revisa atestaciones: antes de confiar en el tarball, revísalo como cuilo, con `gh attestation verify <file> --repo <repository> --source-ref refs/tags/<tag>`.

### Tags de versión y releases

| Función                                                                        | Qué hace                                                                                                                                                                                                                                             |
| ------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `fetchGitHubTags(owner, repo, options)`                                        | Los tags de un repositorio de GitHub, según la API de GitHub, como los lista cuilo. Rechaza un `owner/repo` que no es un repositorio de GitHub antes de cualquier petición.                                                                          |
| `versionTags(tags, member)`                                                    | Las versiones que lee de los tags un espacio de nombres escrito con `@*`, de la más baja a la más alta: los tags `<member>/v…` del miembro si tiene, o si no, los tags `v…`. Se salta un tag que ningún origen puede nombrar, como `v1.0.1+build.5`. |
| `listingReleases(listing, tags)`                                               | Para un listado cuyo origen es un repositorio de GitHub, cada tarball de release y su `.sig` que crea `cuilo pack publish`, del más nuevo al más viejo.                                                                                              |
| `fetchListingReleases(listing, options)`                                       | Lo mismo, con los tags de la API de GitHub.                                                                                                                                                                                                          |
| `releaseTagPrefix(name, folder)`, `releaseUrl(repository, tag, name, version)` | Cómo nombra `cuilo pack publish` los tags y los tarballs de release de un pack.                                                                                                                                                                      |
| `parseVersion()`, `compareVersions()`, `formatVersion()`                       | Versiones semánticas leídas y ordenadas como lo hace cuilo: de forma estricta, sin `v`, y con los metadatos de compilación comparados al final.                                                                                                      |

## Validación

```ts
import { validatePackManifest } from "@cuilo/sdk";

const manifest = Bun.TOML.parse(await Bun.file("pack.toml").text());
const issues = validatePackManifest(manifest);
// [{ pointer: "/name", keyword: "pattern", message: "\"Acme UI\" does not match the pattern `^[a-z]…`" }]
```

El SDK incluye los esquemas JSON de cuilo `CUILO_VERSION`, los que lista la página de [esquemas JSON](/es-mx/reference/schemas/). Cada función devuelve todos los problemas, en el orden del documento, como `{ pointer, keyword, message }`, donde `pointer` es un JSON pointer al valor, como `/packs/0/description`. Una lista vacía quiere decir que el valor es válido.

| Función                    | Revisa                                                                                                                                                                 |
| -------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `validateProjectConfig()`  | `cuilo.json` o `cuilo.toml`.                                                                                                                                           |
| `validateUserConfig()`     | La configuración de usuario.                                                                                                                                           |
| `validateLockfile()`       | `cuilo.lock`.                                                                                                                                                          |
| `validatePackManifest()`   | `pack.toml`.                                                                                                                                                           |
| `validatePieceManifest()`  | `piece.toml`.                                                                                                                                                          |
| `validatePolicy()`         | `cuilo.policy.toml`.                                                                                                                                                   |
| `validateListing()`        | Un [listado del directorio](/es-mx/reference/directory-listing/), también con las reglas del directorio, y con `path`, que esté en `listings/<namespace>/<name>.toml`. |
| `validateDirectoryIndex()` | El `index.json` del directorio, también con las reglas de cuilo.                                                                                                       |

Cada una acepta `{ schema }` para revisar contra otro esquema, como el de otra versión de cuilo: `fetchSchema("pack", { version: "2.0.0-alpha.1" })` descarga uno de cuilo.dev, y `schemaUrl(name, version)` da su URL. `validate(schema, value)` y `assertValid(schema, value)` funcionan con cualquiera de ellos, y los incluidos se exportan como `packSchema`, `pieceSchema`, `configSchema`, etc., o por nombre con `bundledSchema()`.

Los manifiestos, las políticas y los listados de cuilo son TOML. El SDK no tiene un lector de TOML, así que primero lee el archivo y pasa el resultado: con `Bun.TOML.parse` en Bun, o con una biblioteca de TOML en Node y el navegador. Un entero de TOML que el lector devuelve como `bigint` cuenta como entero.

### Qué acepta el validador

El validador viene dentro del SDK y acepta exactamente las partes de JSON Schema 2020-12 que usan los esquemas de cuilo:

- `$schema`, `$defs`, `$ref` dentro del esquema, `title`, `description`, `default`;
- `type`, `const`, `anyOf`, `oneOf`;
- `properties`, `patternProperties`, `additionalProperties`, `required`;
- `items`, `minItems`, `uniqueItems`;
- `pattern`, `minLength`, `maxLength`, contados en caracteres;
- `minimum`, y `format` para `uint32` e `int64`, que revisa como cuilo lee esos números: un `int64` es al menos -2<sup>63</sup> y menor que 2<sup>63</sup>.

`JSON.parse` convierte `1.0` y `1e3` en los enteros `1` y `1000`, así que el validador no los distingue de enteros y los acepta donde cuilo los rechaza, y redondea los enteros más allá de 2<sup>53</sup>. Pasa los enteros como `bigint` para revisarlos con exactitud, como puede devolverlos un lector de TOML.

Un esquema con cualquier otra palabra clave o formato, otro dialecto o una referencia a otro documento se rechaza con un `SchemaError` que nombra la parte del esquema, así que un esquema que el SDK no puede aplicar fielmente nunca deja pasar valores sin avisar. `checkSchema()` hace solo esa revisión, y `SUPPORTED_KEYWORDS` y `SUPPORTED_FORMATS` listan lo que acepta.

## Errores

| Clase             | Se lanza cuando                                                                                                                         |
| ----------------- | --------------------------------------------------------------------------------------------------------------------------------------- |
| `ValidationError` | Un valor no es válido, en `parseDirectoryIndex()` y `assertValid()`; `issues` lista cada problema.                                      |
| `SchemaError`     | Un esquema usa algo que el validador no acepta; `schemaPointer` dice dónde.                                                             |
| `SourceError`     | Un origen no es válido o no se puede resolver; `code` dice por qué.                                                                     |
| `DirectoryError`  | No se puede leer el índice del directorio; `code` dice por qué.                                                                         |
| `RequestError`    | Falló otra petición, como la de `fetchSchema()`; `code` es `http`, `network` o `too-large`, y `status` tiene el estado HTTP, si lo hay. |

El SDK lee cada respuesta a medida que llega y se detiene en un límite: 16 MiB para el índice del directorio y para cada respuesta de la API de GitHub, como los tags de un repositorio, y 1 MiB para un esquema. Más allá, la petición falla con el código `too-large`.
