---

title: Elementos de registro
description: Carga elementos en el formato registry-item.json como packs y define dónde van sus archivos con los ajustes de registry en cuilo.json.
---

Un origen `registry:` carga un elemento de registro (registry item) en el formato `registry-item.json` y lo convierte en un pack. El elemento y cada elemento que requiere se vuelven piezas, así que los revisas, aplicas, deshaces y actualizas como cualquier otra pieza.

## Agrega un elemento

Pasa la URL HTTPS del elemento; su ruta tiene que terminar en `.json`:

```sh
cuilo add card --from registry:https://acme.dev/r/card.json
```

El pack se llama `registry-<item>`, aquí `registry-card`, y cada pieza lleva el nombre de su elemento. Los nombres de los elementos usan letras minúsculas, dígitos y `-`, con un máximo de 56 caracteres.

Para usar nombres cortos, asocia un espacio de nombres a una plantilla de URL en `cuilo.json`, donde `{name}` representa el elemento:

```json
{
	"registry": {
		"namespaces": { "@acme": "https://acme.dev/r/{name}.json" }
	}
}
```

Después, `registry:@acme/card` carga `https://acme.dev/r/card.json`. Un espacio de nombres tiene que dar una URL HTTPS. Los espacios de nombres del registro no son los mismos que los espacios de nombres de [`sources`](/es-mx/packs/sources/#espacio-de-nombres) para packs.

Los registros privados usan la tabla `auth` de tu configuración de usuario, con el host de cada URL como clave; consulta [orígenes privados](/es-mx/packs/sources/#orígenes-privados).

## Qué arma cuilo

Toma este elemento en `https://acme.dev/r/card.json`:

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

- Los `registryDependencies` también se vuelven piezas, y `card` las requiere. Un nombre sin URL, como `utils`, se descarga de junto al elemento que lo requiere: `https://acme.dev/r/utils.json`. Una dependencia también puede ser una URL HTTPS o `@namespace/name`. Un elemento puede traer como máximo 48 elementos.
- `dependencies` y `devDependencies` son paquetes de npm que lista el plan. `clsx@^2.1` pide `^2.1`; un paquete sin versión pide `latest`.
- Los archivos sin `content` se omiten.
- `cssVars`, `css` y `tailwind` se vuelven parches sobre la hoja de estilos del proyecto, y `envVars` un parche sobre su archivo de ejemplo de entorno; consulta [estilos](#estilos) y [variables de entorno](#variables-de-entorno).
- La versión del pack es `0.0.0-h` seguida de 12 dígitos hexadecimales de un hash de los elementos tal como cuilo los descargó, y `cuilo.lock` fija el pack por ese hash. Lo que cuilo arma con los elementos depende de tu proyecto y del runtime que convierte su TypeScript, así que alguien de tu equipo con otra hoja de estilos u otro runtime obtiene la misma versión y el mismo digest de los mismos elementos. Consulta [actualiza un elemento](#actualiza-un-elemento).
- El pack solo puede escribir los archivos que coloca, más la hoja de estilos y los archivos de ejemplo de entorno que parchea.

En un proyecto con carpeta `src` y sin ajustes de `registry`, `card.tsx` queda en `src/components/ui/card.tsx`, su import dice `import { cn } from "@/lib/utils"` y se quita el `"use client"` del principio.

## Dónde van los archivos

El `type` de cada archivo elige un alias:

| `type`                                 | Alias        | Por defecto       |
| -------------------------------------- | ------------ | ----------------- |
| `registry:ui`                          | `ui`         | `@/components/ui` |
| `registry:component`, `registry:block` | `components` | `@/components`    |
| `registry:lib`                         | `lib`        | `@/lib`           |
| `registry:hook`                        | `hooks`      | `@/hooks`         |

Los demás tipos necesitan un `target` en el elemento. Un `target` que empieza con `@components/`, `@ui/`, `@lib/` o `@hooks/` va bajo ese alias; si no, es una ruta desde la raíz del proyecto, sin el `~/` inicial si lo tiene. Una ruta que se sale del proyecto se rechaza, igual que un archivo de entorno; consulta [variables de entorno](#variables-de-entorno).

cuilo convierte un alias en una carpeta con `compilerOptions.paths` de `tsconfig.json`, o de `jsconfig.json`, cuando alguno coincide. Así, con `"~molecules/*": ["./src/ui/molecules/*"]` y el alias `~molecules`, los archivos quedan en `src/ui/molecules/`. Si no, `@/` y `~/` significan `src/` cuando el proyecto tiene una carpeta `src`, y la raíz del proyecto cuando no la tiene.

Los imports escritos como especificadores `@/…` entre comillas, incluidos los `@/registry/<style>/…`, se reescriben con los alias del proyecto: `@/lib/utils` a `utils`; `@/lib/…` a `lib`; `@/hooks/…` a `hooks`; `@/ui/…` y `@/components/ui/…` a `ui`; y los demás `@/components/…` a `components`. Los demás imports `@/` se quedan como están.

### Proyectos en JavaScript

Los elementos de registro suelen estar en TypeScript. En un proyecto que es solo JavaScript, cuilo convierte sus archivos `.ts`, `.tsx`, `.mts` y `.cts` con la eliminación de tipos de un runtime de JavaScript de tu máquina, y los coloca como `.js`, `.jsx`, `.mjs` y `.cjs`. Un proyecto es solo JavaScript cuando su `components.json` define `"tsx": false`, o cuando tiene un `package.json` pero no tiene `tsconfig.json`, configuración de Deno ni el paquete `typescript`, como en la [detección del stack](/es-mx/guides/stack-detection/). Los elementos cuyos archivos son JavaScript funcionan en cualquier proyecto, y los archivos de declaraciones como `types.d.ts` se colocan tal cual.

cuilo prueba primero el runtime del proyecto, como lo decide la detección del stack, y luego Node, Deno y Bun:

| Runtime | Convierte con                                                                                     |
| ------- | ------------------------------------------------------------------------------------------------- |
| Node    | `stripTypeScriptTypes` de `node:module`, en Node 22.13 o posterior                                |
| Deno    | la misma función, en Deno 2.8.2 o posterior                                                       |
| Bun     | nada todavía: a Bun le falta la función, y su transpilador quita los comentarios y compila el JSX |

El runtime corre como una de [tus propias herramientas](/es-mx/security/#tus-propias-herramientas): en una carpeta desechable de tu caché de cuilo, con un entorno mínimo y con los archivos por stdin, que lee y nunca ejecuta. Un runtime dentro del proyecto, como uno en `node_modules/.bin`, se omite.

La eliminación de tipos convierte cada tipo en espacios. Luego cuilo quita esos espacios, y las líneas que solo tenían tipos junto con el comentario de documentación que tienen encima; el resto del archivo queda como estaba, comentarios incluidos. Así, este `utils.ts`:

```ts
import { clsx, type ClassValue } from "clsx";

/** What `cn` takes. */
type Inputs = ClassValue[];

// Joins class names.
export function cn(...inputs: Inputs): string {
	return clsx(inputs);
}
```

se vuelve este `utils.js`:

```js
import { clsx } from "clsx";

// Joins class names.
export function cn(...inputs) {
	return clsx(inputs);
}
```

Los imports siguen a la conversión:

- Un import de solo tipos se va, igual que un nombre que solo usan los tipos, lleve `type` o no; un nombre que solo aparece en cadenas, texto de plantillas, expresiones regulares y comentarios cuenta como no usado. Un import cuyos nombres se van todos se va completo, como hace TypeScript salvo que `verbatimModuleSyntax` esté activo.
- Un import que nombra un archivo con su extensión de TypeScript toma la de JavaScript: `./title.ts` se vuelve `./title.js` y `./card.tsx` se vuelve `./card.jsx`, y `./card.js`, escrito para `card.tsx`, se vuelve `./card.jsx`. Los imports sin extensión siguen sin ella, y se aplica el [estilo de imports](/es-mx/guides/stack-detection/#imports-relativos-en-el-código-generado) del proyecto, como en cualquier pieza.

La pieza de cada elemento convertido recibe un siguiente paso que nombra el runtime y los archivos, como ``Revisa el JavaScript que cuilo convirtió del TypeScript de `utils` con la eliminación de tipos de Node: `src/lib/utils.js`.``

cuilo rechaza el elemento, y nombra el archivo y el motivo, cuando:

- Un archivo `.tsx` tiene JSX. La eliminación de tipos lee TypeScript sin JSX, y cuilo todavía no quita los tipos por su cuenta, así que la mayoría de los componentes necesitan TypeScript en el proyecto. Un archivo `.tsx` sin JSX, como un hook, sí se convierte.
- Un archivo usa TypeScript que hay que compilar: `enum`, `namespace`, propiedades de parámetro como `constructor(private x: number)`, `import x = require()`, `export =` y aserciones `<T>valor`.
- Ningún runtime puede convertirlo: el mensaje lista lo que encontró cuilo, como ``… found none to use: `node` is not installed; Bun 1.4.4 has no type stripping. Install one of them, or add TypeScript to the project to use this item``.

Para usar un elemento así, agrega TypeScript al proyecto.

## Estilos

cuilo parchea los estilos de un elemento en la hoja de estilos del proyecto: `registry.css` cuando está definido y el archivo existe; si no, el `tailwind.css` del `components.json` del proyecto; y si no, el archivo CSS más cercano a la raíz que carga Tailwind (`@import "tailwindcss"` o `@tailwind`), sin entrar en carpetas ocultas, de compilación ni `node_modules`. La versión de Tailwind sale de ese archivo; si no, de la versión de `tailwindcss` en `package.json`; y si no, de un archivo `tailwind.config.*`, que significa v3.

Cada parche conserva lo que la hoja de estilos ya define: una variable, propiedad o sentencia que ya tiene se queda como está, así que el valor del elemento no reemplaza el tuyo, y `cuilo remove` nunca la saca. Cuando la última declaración de un bloque no tiene `;`, como en `h1 { color: red }`, el parche la agrega junto con sus propias líneas, así que la hoja de estilos sigue siendo válida y quitar el elemento la deja como estaba. `cuilo update` reemplaza las regiones que insertó cuilo, y `cuilo undo` las quita.

### Variables CSS

Los `cssVars` entran como [parches `css_vars`](/es-mx/packs/write-a-pack/#parches): `light` en `:root`, `dark` en `.dark` y `theme` en `@theme inline`. En Tailwind v3, que no tiene `@theme`, las variables `theme` se vuelven un siguiente paso.

### CSS

Cada regla de `css` se vuelve un [parche `css_block`](/es-mx/packs/write-a-pack/#parches) que crea los bloques que le faltan a la hoja de estilos, así que `"@layer base": { "h1": { "font-size": "var(--text-2xl)" } }` agrega `font-size` a `h1` dentro de `@layer base`.

- Una clave con un objeto vacío es una sentencia: `"@plugin \"@tailwindcss/typography\"": {}` al inicio, o `"@apply border-border": {}` dentro de una regla. Al inicio, los `@import` van después de los imports iniciales del archivo, y las demás sentencias después de sus sentencias iniciales.
- En Tailwind v4, los `@keyframes` van dentro de `@theme inline`, como lo describe el formato. Si no, se quedan en el nivel superior.
- Un valor que no es un texto ni un objeto, y el texto que se saldría de su regla, se vuelven un siguiente paso.

### Configuración de Tailwind

Tailwind v4 se configura en CSS, así que cuilo convierte `tailwind.config` a su forma en CSS donde esa forma está bien definida:

| `tailwind.config`                                      | Se vuelve                                                               |
| ------------------------------------------------------ | ----------------------------------------------------------------------- |
| `theme.extend.colors`, `fontFamily`, `borderRadius`, … | variables en `@theme inline`, como `--color-brand` y `--animate-wiggle` |
| `theme.extend.keyframes`                               | `@keyframes` en `@theme inline`                                         |
| `plugins` escritos como `require("name")` o `"name"`   | `@plugin "name";` al inicio                                             |
| `content`                                              | nada: Tailwind v4 encuentra solo las fuentes del proyecto               |

- Las claves de `theme.extend` que convierte cuilo son `colors`, `fontFamily`, `fontSize`, `fontWeight`, `letterSpacing`, `lineHeight`, `screens`, `containers`, `spacing`, `borderRadius`, `boxShadow`, `dropShadow`, `blur`, `aspectRatio`, `transitionTimingFunction` y `animation`, cada una a su espacio de nombres de Tailwind v4: `--color-*`, `--font-*`, `--text-*`, `--font-weight-*`, `--tracking-*`, `--leading-*`, `--breakpoint-*`, `--container-*`, `--spacing-*`, `--radius-*`, `--shadow-*`, `--drop-shadow-*`, `--blur-*`, `--aspect-*`, `--ease-*` y `--animate-*`.
- Los colores anidados unen sus claves, y `DEFAULT` toma el nombre del padre: `{ "sidebar": { "DEFAULT": "…", "border": "…" } }` da `--color-sidebar` y `--color-sidebar-border`. Una lista de `fontFamily` se une con comas, y un `fontSize` de `[tamaño, { "lineHeight": … }]` también da `--text-<nombre>--line-height`.
- Lo demás no tiene una sola forma en CSS y se vuelve un siguiente paso: las claves de `theme` fuera de `extend`, que reemplazan los valores por defecto de Tailwind; `darkMode`; los plugins con opciones; las demás claves de `theme.extend`; y `DEFAULT` fuera de `colors`.

En Tailwind v3, `tailwind` se vuelve un siguiente paso con la configuración que hay que combinar en `tailwind.config.*`. Los parches de cuilo editan líneas y bloques CSS; combinar con ellos en un objeto de JavaScript podría repetir una clave, lo que reemplaza la tuya sin avisar, o romper la sintaxis del archivo, así que cuilo te deja ese archivo a ti.

### Sin hoja de estilos

Cuando cuilo no encuentra una hoja de estilos, el CSS del elemento se vuelve un siguiente paso. Define `registry.css` y corre `cuilo update` para que cuilo lo aplique.

## Variables de entorno

Los `envVars` van al archivo de ejemplo de entorno del proyecto: el primero que tenga de `.env.example`, `.env.sample`, `.env.template` y `.env.dist`, como un [parche `env`](/es-mx/packs/write-a-pack/#parches). Las variables que el archivo ya define conservan su valor, y el plan las nombra, p. ej. ``.env.example: already sets `DATABASE_URL`, so cuilo kept the values there``. cuilo nunca escribe `.env`, `.env.local` ni otro archivo que pueda tener secretos, y rechaza un elemento cuyos `files` apunten a uno, en cualquier carpeta y con cualquier combinación de mayúsculas, con ``registry item: `env` targets `.env.local`, an env file, which can hold secrets; …``; solo los cuatro archivos de ejemplo pueden ser un `target`. Cuando el proyecto no tiene un archivo de ejemplo, las variables se vuelven un siguiente paso, igual que las variables cuyo nombre o valor no cabe en un archivo de entorno, como `MY-VAR`.

## Ajustes en cuilo.json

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

- `aliases` define `components`, `ui`, `lib`, `utils` y `hooks`. Los que no definas toman por defecto `@/components`, `<components>/ui`, `@/lib`, `<lib>/utils` y `@/hooks`.
- `css` es la hoja de estilos a la que van el CSS, las variables CSS y la configuración de Tailwind de los elementos. Solo se usa cuando el archivo existe. Cuando no está definido, cuilo encuentra la hoja de estilos como lo describe [estilos](#estilos).
- `server_components: true` conserva las directivas `"use client"`, para proyectos con React Server Components.
- `namespaces` asocia `@namespace` a una plantilla de URL con `{name}`.

Todas las claves están en la [referencia de configuración](/es-mx/reference/configuration/#registry).

## Lo que cuilo te deja a ti

Lo que cuilo no puede aplicar se vuelve un siguiente paso de la pieza del elemento, que aparece después de `cuilo add`, en español de México para los locales en español, con el CSS, la configuración o las variables que tienes que agregar tú. Por ejemplo, en un proyecto con Tailwind v3:

```text
Next steps:
  1. Combina tú la configuración de Tailwind de `card` en `tailwind.config.ts`; cuilo no edita configuración en JavaScript: ``{"theme":{"extend":{"colors":{"brand":"var(--brand)"}}}}``
```

## Actualiza un elemento

La versión sale de los elementos, así que cuando el registro cambia uno, corre `cuilo update` con el mismo origen para volver a descargarlo y fusionarlo como cualquier otro pack:

```sh
cuilo update registry-card --from registry:https://acme.dev/r/card.json
```

cuilo guarda los elementos que descarga en la carpeta `registry` de tu caché de packs, por su hash, así que la versión que fija `cuilo.lock` se vuelve a armar sin red y después de que el registro la cambió; `cuilo update` la necesita para fusionar tus ediciones, y `cuilo remove` para quitar lo que agregaron sus piezas. Los elementos en caché se usan solo mientras su hash siga siendo el fijado. Donde faltan, cuilo vuelve a descargar los elementos y rechaza los que difieren de lo fijado:

```text
error: `registry:https://acme.dev/r/card.json` changed: the lockfile pinned sha256:7ed4…, the source now has sha256:45ad…
```

Cada comando también avisa cuando la versión fijada no se puede cargar así, ya que entonces `update` y `remove` trabajan sin ella.

:::note
cuilo arma los packs de registro y no llevan firma, así que se rechazan cuando tu configuración de usuario define `signing.require = true`. Consulta [firma un pack](/es-mx/packs/signing/).
:::
