---

title: Actualiza el código generado
description: Mueve tus piezas a una nueva versión del pack con cuilo update, que fusiona los cambios del pack con los archivos que editaste.
---

`cuilo update <pack>` mueve todas las piezas que tu proyecto tiene de un pack a otra versión de ese pack. Arma un solo plan para todas. Tú revisas el plan y, al aplicarlo, se escribe una sola transacción que [`cuilo undo`](/es-mx/reference/cli/undo/) puede revertir.

## Cómo funciona la fusión

Cuando cuilo escribe un archivo, `cuilo.lock` guarda el SHA-256 de lo que escribió como el `base` del archivo, y `.cuilo/objects/` conserva una copia de ese contenido. Al actualizar, cuilo genera la nueva versión con las entradas, la variante y el stack que registró el lockfile. Luego compara tres versiones de cada archivo: el original que escribió cuilo, el archivo como está ahora y la nueva versión.

| El archivo desde que se generó | Qué hace la actualización                                              |
| ------------------------------ | ---------------------------------------------------------------------- |
| Sin editar                     | Toma la nueva versión, o borra el archivo si la nueva versión lo quitó |
| Editado en otras líneas        | Fusiona ambos, línea por línea                                         |
| Editado en las mismas líneas   | Conflicto: consulta [Conflictos](#conflictos)                          |
| Editado, y el pack lo quitó    | Se queda como lo dejaste y deja de rastrearse                          |
| Lo borraste tú                 | Sigue borrado                                                          |

La actualización también crea los archivos nuevos de esta versión y agrega las piezas que ahora requiere. Las entradas se conservan, y las entradas nuevas toman su valor predeterminado. El texto que un parche insertó en tus propios archivos se reemplaza, a menos que lo hayas editado; el texto que el archivo ya tenía antes de la pieza, del que el parche solo dependía, se queda. Eso incluye la conexión de una pieza que agregaste con `--wire`. Una pieza que agregaste sin conexión nunca la recibe en una actualización. Cuando un parche de conexión ya no encaja, por ejemplo porque cambiaste su línea de ancla, la actualización deja ese archivo como está y anota el motivo. Una pieza que la nueva versión quitó conserva sus archivos. El plan anota las piezas quitadas y los parches que dejó sin tocar.

Si `.cuilo/` no tiene la copia de un original, por ejemplo en un clon recién hecho (la carpeta no se incluye en los commits), cuilo la reconstruye generando la versión anterior desde el origen que guarda el lockfile. Solo usa el archivo reconstruido si su hash coincide con `base`. Si ninguna de las dos opciones funciona, un archivo editado no se puede fusionar:

```text
The plan was rejected:
  src/cards/profile-card.tsx: you edited this file and its original is not available to merge with; choose markers, ours or theirs
```

## Ejecuta una actualización

Pasa el nombre del pack y, con `--from`, el origen de la nueva versión. Aquí, la carpeta de un pack local pasó de 1.0.0 a 1.1.0, y tú habías agregado un import al archivo generado:

```sh
cuilo update cards --from ./packs/cards --dry-run
```

```text
update cards 1.0.0 → 1.1.0
  modify  src/cards/profile-card.tsx
  modify  src/app.tsx
Packages to add (offered after applying; --install adds them without asking):
  npm      clsx ^2.1
Notes:
  src/cards/profile-card.tsx: the update changes this file, so its migrations did not run here
  cuilo.lock: migration to 1.1.0: `legacyTheme` is now `theme` (1 file(s) changed)
```

`--dry-run` se detiene después del plan, y `--diff` agrega el diff de cada archivo que cambia. Vuelve a ejecutar el comando sin `--dry-run` para aplicarlo: cuilo pregunta primero, y `--yes` se salta la pregunta. Tu import se queda, y la nueva prop del pack se fusiona con el archivo.

El origen debe contener el mismo pack. cuilo rechaza un origen con otro pack, y también un pack cuyos archivos cambiaron sin una nueva versión:

```text
error: pack `cards` 1.0.0 differs from the version in the lockfile; it was changed without a new version
```

Sin `--from`, cuilo usa la versión más reciente que tiene cargada. En los packs oficiales (`ui`, `backend`), es la versión que viene integrada en tu cuilo, así que al actualizar cuilo llega su siguiente versión. En otros packs, pasa `--from` con el nuevo tag, URL o carpeta. Después de la actualización, el lockfile registra ese origen. Consulta [Orígenes de packs](/es-mx/packs/sources/).

El plan lista los paquetes que agrega la nueva versión, o todos cuando no se puede cargar la versión anterior para comparar. Consulta [Paquetes que necesita una pieza](/es-mx/guides/dependencies/).

## Conflictos

Un conflicto es una región donde tú y la nueva versión cambiaron las mismas líneas, o líneas contiguas. Por defecto, la actualización rechaza todo el plan y sale con el código `3`:

```text
The plan was rejected:
  src/cards/profile-card.tsx: 1 region(s) conflict with your edits; choose markers, ours or theirs to resolve them
```

`--on-conflict` elige qué hacer en su lugar:

| Valor     | Qué pasa en cada región en conflicto                          |
| --------- | ------------------------------------------------------------- |
| `refuse`  | Se rechaza el plan (el valor predeterminado)                  |
| `markers` | Ambas versiones se escriben entre marcadores al estilo de Git |
| `ours`    | Se conservan tus líneas                                       |
| `theirs`  | Se toman las líneas de la nueva versión                       |

Los cambios fuera de las regiones en conflicto se fusionan en todos los modos. Con `markers`, el plan muestra `1 conflict(s)` junto al archivo, y el archivo recibe las tres versiones:

```sh
cuilo update cards --from ./packs/cards --on-conflict markers
```

```text
<<<<<<< yours
			<h2 className="title">{title}</h2>
||||||| original
			<h2>{title}</h2>
=======
			<h2>{title}</h2>
			{subtitle && <p>{subtitle}</p>}
>>>>>>> cards 1.1.0
```

Edita el archivo para quedarte con lo que quieras y quita los marcadores.

Cuando el original no está disponible, `ours` conserva tu archivo completo, `theirs` toma el archivo nuevo completo y `markers` pone las dos versiones completas entre marcadores. En un archivo binario que cambiaron ambos lados, solo funcionan `ours` o `theirs`.

## Revisa fragmento por fragmento

`--review` te pregunta por cada fragmento de cada cambio antes de mostrar el plan, como `git add -p`:

```text
modify src/cards/profile-card.tsx
@@ -3,6 +3,7 @@
 
 export interface ProfileCardProps {
 	title: string;
+	subtitle?: string;
 }
 
 export function ProfileCard({ title }: ProfileCardProps) {
Keep this hunk? [y]es, [n]o, [a]ll in file, [d]rop rest of file, [q]uit:
```

`a` conserva el resto de los fragmentos del archivo, `d` los omite y `q` omite todo lo que queda en el plan. Luego cuilo muestra el plan reducido y pregunta `Apply these changes? [y/N]`.

Un fragmento omitido cuenta como una edición tuya, así que las actualizaciones posteriores lo siguen omitiendo. Un archivo nuevo omitido queda fuera del lockfile, así que la siguiente actualización te lo vuelve a ofrecer. `--review` necesita una terminal. Con el valor predeterminado `refuse`, un plan con conflictos se rechaza antes de que empiece la revisión, así que primero elige otro valor de `--on-conflict`.

## Migraciones

Un pack puede incluir migraciones para código que no es suyo, como renombrar una prop en todos los lugares donde se usa. Una migración se ejecuta cuando la actualización cruza su versión, y sus ediciones aparecen en el plan como cualquier otro cambio. Los archivos que cambia la propia actualización se omiten, con una nota.

Las migraciones `rename` vienen integradas. Las migraciones `ast_grep` necesitan el programa `ast-grep`, y sin él se rechaza el plan:

```text
The plan was rejected:
  cuilo.lock: this migration needs `ast-grep`; install it, set `ast_grep` in your user config, or update without migrations
```

ast-grep corre en tu carpeta de caché de cuilo, con una configuración vacía propia de cuilo y pocas variables de entorno, así que el `sgconfig.yml` y el `node_modules` del proyecto no pueden cambiar lo que hace, ni siquiera con `bunx @ast-grep/cli`. Consulta [tus propias herramientas](/es-mx/security/#tus-propias-herramientas).

`--no-migrate` actualiza sin ejecutarlas. Aun así, el lockfile registra la nueva versión, así que una actualización posterior tampoco las ejecuta. Para escribir migraciones, consulta [Escribe un pack](/es-mx/packs/write-a-pack/).

## Comprueba el resultado

Después de aplicar, [`cuilo status`](/es-mx/reference/cli/status/) muestra un archivo fusionado como `modified`. Su base ahora es la nueva versión, y tus ediciones siguen ahí:

```text
modified  src/cards/profile-card.tsx
```

[`cuilo why`](/es-mx/reference/cli/why/) te dice quién escribió una línea:

```text
src/cards/profile-card.tsx:2 is yours: added or changed since generation; cards 1.1.0 piece `card`
src/cards/profile-card.tsx:6 is from the pack (line 5 of the original); cards 1.1.0 piece `card`
```

`cuilo undo` restaura la versión anterior de cada archivo y del lockfile. Para ejecutar las revisiones del proyecto antes de aplicar, agrega `--verify`. Consulta [Verifica un plan](/es-mx/guides/verify/). Para ver todas las opciones, consulta la [referencia de `cuilo update`](/es-mx/reference/cli/update/).

## Propón tus ediciones al pack

Cuando una edición que hiciste en un archivo generado le serviría a todos los que usan el pack, `cuilo pack propose` la convierte de vuelta en una edición de las plantillas del propio pack. Nombra la pieza como en [`cuilo remove`](/es-mx/reference/cli/remove/): `pack/piece`, el nombre de una pieza con su entrada `name`, el id de una instancia de `cuilo status --json`, o todas las piezas de un pack con `--pack`. Aquí un átomo del pack oficial `ui` en un proyecto de SvelteKit recibió un tono nuevo:

```sh
cuilo pack propose ui/atom status-badge
```

```text
Wrote .cuilo/proposals/ui-atom-ac558820d1.patch: your edits to ui/atom status-badge, on the templates of ui 0.3.0 (official:ui).
Mapped, each rendered back to your lines with the piece's inputs:
  pieces/atom/files/svelte/example-atom/example-atom.svelte
    src/ui/atoms/status-badge/status-badge.svelte:2, `statusBadge` → `exampleAtom` (name), `StatusBadge` → `ExampleAtom` (name)
    src/ui/atoms/status-badge/status-badge.svelte:37
Needs a hand edit, not in the patch:
  src/ui/atoms/status-badge/status-badge.svelte:20 (pieces/atom/files/svelte/example-atom/example-atom.svelte): the template edit does not render back to your lines: they hold an example or an `@cuilo` directive of the template, or text that the inputs' values do not explain
    --- a/src/ui/atoms/status-badge/status-badge.svelte
    +++ b/src/ui/atoms/status-badge/status-badge.svelte
    @@ -16,7 +17,7 @@
    ...
The patch's paths are in the pack's folder, where `pack.toml` is; apply it there with `git apply`.
```

El parche es un diff unificado de las plantillas de la versión que fija `cuilo.lock`, con las rutas como las acomoda el repositorio del pack, como `pieces/atom/files/svelte/…`. Un preámbulo con `#` lista las ediciones que hay que hacer a mano, con sus diffs, y `git apply` lo salta. Nada cambia en el proyecto: el parche va a `.cuilo/proposals/`, o al archivo que nombra `--out`, y `--json` reporta lo mismo en JSON.

### Cómo se mapean las ediciones a las plantillas

cuilo compara cada archivo generado con lo que escribió, la copia en `.cuilo/objects` o el original reconstruido desde la versión fijada, como en una actualización, y mapea cada fragmento que cambió a las líneas de la plantilla de las que salió. Un archivo que solo difiere en sus finales de línea, como lo deja un checkout con `core.autocrlf`, cuenta como sin editar, y el parche conserva los finales de línea de la propia plantilla.

- El texto simple se mapea línea por línea, y el texto que una línea ya tenía conserva cómo lo escribe la plantilla.
- El valor de una entrada en texto nuevo, en cualquiera de las formas que escribe el reemplazo de la plantilla (`status-badge`, `StatusBadge`, `STATUS_BADGE` o el valor de una entrada `plural`), se vuelve el ejemplo que lo genera. Cuenta cuando es una palabra por sí sola o el principio o el final de un identificador, como en `useStatusBadge`. El valor de un ejemplo numérico o de una sola palabra cuenta solo como palabra completa.

Después cuilo comprueba cada mapeo: genera la plantilla editada con las entradas y la variante de la pieza y revisa que devuelva tus líneas. Con `--pack`, las ediciones de varias piezas pueden caer en una misma plantilla, así que cuilo vuelve a comprobar la plantilla combinada para cada una de esas piezas. Una edición que cuilo no puede mapear sin ambigüedad, o que no pasa la comprobación, aparece como una edición a mano, con su diff, y queda fuera del parche. Eso pasa cuando:

- un valor puede salir de más de un ejemplo, como `card`, que sale tanto de `myCard` como de `my-card`, o cuando los valores se traslapan, o un valor está dentro de una palabra más larga;
- las líneas nuevas caen junto a un bloque `@cuilo if`, donde podrían ir dentro o fuera de él;
- el estilo de imports de cuilo o tu formateador cambiaron las líneas después de generarlas;
- las líneas nuevas agregan un import relativo con la extensión que escribe el estilo de imports de tu proyecto, como `./format.js`: la plantilla debe importar `./format`, para que cada proyecto reciba su propio estilo;
- las líneas nuevas tienen un ejemplo tal cual, o una directiva `@cuilo`;
- la edición de otra pieza cambia las mismas líneas de la plantilla de otra forma, o la plantilla combinada ya no devuelve tus líneas.

Algunas ediciones nunca se proponen, y la salida las lista así: las ediciones al texto que los parches de una pieza insertaron en otros archivos (imports, anclas, CSS y variables de entorno), los archivos que agregaste entre los archivos de la pieza y los archivos generados que borraste. El texto que el parche de otra pieza insertó en un archivo generado no cuenta como tu edición.

Las piezas de [elementos de registro](/es-mx/packs/registry-items/) no se pueden proponer. cuilo arma su pack a partir de los elementos en cada proyecto, así que un parche de ese pack no se aplicaría a los elementos de origen. `cuilo pack propose` lista sus archivos editados en `Not proposed:`, no escribe ningún parche y te deja las ediciones para que las mandes a quienes mantienen los elementos.

### Abre un pull request

`--pr` abre el parche como un pull request en el repositorio del pack con la CLI de GitHub, `gh`, desde tu fork, como lo hace [`cuilo pack publish --list`](/es-mx/packs/directory/):

| El pack viene de                                                                           | El pull request va a                                                                  |
| ------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------- |
| Los packs oficiales                                                                        | `TuentyFaiv/cuilo`, en `packs/<pack>/`                                                |
| `gh:owner/repo/folder@tag`                                                                 | Ese repositorio y esa carpeta                                                         |
| Un espacio de nombres en `sources` que apunta a un repositorio `gh:`, con `@*` o en un tag | Ese repositorio, en `packs/<pack>/` o en su raíz, como lo carga el espacio de nombres |
| Un pack que el directorio de la comunidad lista desde un repositorio de GitHub             | El repositorio y la carpeta de su listado                                             |

El repositorio sale de la fuente desde la que cuilo cargó el pack, nunca de `cuilo.lock`. Si `cuilo.lock` registra otra fuente para la versión fijada, `cuilo pack propose` igual mapea tus ediciones y escribe el parche, y avisa con las dos fuentes, que `--json` incluye en `notes`. Entonces `--pr` no abre ningún pull request: el lockfile pudo haber sido editado, así que cuilo lo dice con las dos fuentes, termina con `1` y conserva el parche. cuilo corre el `gh` de tu `PATH` y nunca uno dentro del proyecto, como `node_modules/.bin/gh`. Antes de escribir nada, cuilo lee cada plantilla de la rama por defecto del repositorio. Una plantilla que cambió desde la versión que fijaste, o que ya no está, queda fuera del pull request, con una nota: cuilo nunca sobrescribe trabajo más nuevo del pack. Luego cuilo muestra el parche y pregunta `Open this pull request?`. Sin una terminal, pasa `--yes`. El pull request nombra la pieza, la versión del pack y las ediciones que hay que hacer a mano.

Los packs de una carpeta, de un repositorio `git:` o de un tarball simple no pueden usar `--pr`. cuilo dice por qué, termina con `1` y conserva el parche, para que lo mandes a quienes mantienen el pack. `cuilo pack propose` no tiene herramienta MCP ni método RPC, porque corre `gh` y usa la red: córrelo en una terminal. Para ver todas las opciones, consulta la [referencia de `cuilo pack propose`](/es-mx/reference/cli/pack/#cuilo-pack-propose).
