---

title: Políticas del equipo
description: Limita qué packs acepta un proyecto y qué pueden cambiar con un cuilo.policy.toml que protege CODEOWNERS, y parte de una política de toda la organización fijada por su hash.
---

Una política del equipo fija límites que cada plan de un proyecto debe respetar, sin importar quién ejecute cuilo: tú, alguien de tu equipo, CI o un agente de IA. Dice qué packs acepta el proyecto, por origen, firmante y licencia, y lo máximo que esos packs pueden hacer, como en qué rutas escriben o si agregan paquetes. Vive en `cuilo.policy.toml`, en la raíz del proyecto, aparte de `cuilo.json`, para que una persona responsable del código pueda protegerla.

Un plan que rompe una regla queda bloqueado. cuilo igual muestra el plan y cada regla que rompe, y nada lo aplica: ninguna opción pasa por encima de una política.

## El archivo de la política

Todas las reglas son opcionales. Una regla que no escribes permite todo.

```toml
schema_version = 1

[packs]
sources = ["official:", "@acme", "gh:acme/*"]
signers = ["9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364"]
licenses = ["MIT", "Apache-2.0"]

[permissions]
write = ["src/**", "tests/**"]
patches = false
dependencies = true
migrations = false

[[banned]]
ecosystem = "npm"
name = "left-pad"
reason = "unpublished once; use String.prototype.padStart"

[[banned]]
ecosystem = "cargo"
name = "openssl"
version = "<0.10.70"
reason = "use rustls"
```

La [referencia de la política](/es-mx/reference/policy/) lista cada campo. Apunta tu editor a su esquema para tener autocompletado mientras escribes el archivo.

## Qué bloquea cada regla

### Orígenes

`packs.sources` lista de dónde pueden venir los packs. Cada entrada es una de estas:

| Entrada                                                                           | Permite                                                                                       |
| --------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------- |
| `official:`, `path:`, `gh:`, `git:`, `https://`, `registry:`                      | todos los orígenes de ese tipo                                                                |
| `@acme`                                                                           | todos los packs que se cargan por el espacio de nombres `@acme` de los `sources` del proyecto |
| `registry:@acme`                                                                  | todos los elementos de registro del espacio de nombres `@acme` del `registry` del proyecto    |
| un origen con `*`, como `gh:acme/*`, `https://packs.acme.dev/*`, `path:./packs/*` | los orígenes que coinciden, donde `*` vale por cualquier texto                                |
| un origen sin `*`, como `official:ui` o `gh:acme/packs@v1.2.0`                    | solo ese origen                                                                               |

Un pack de un espacio de nombres, como `@acme/ui`, también pasa cuando lo que apunta el espacio de nombres pasa, así que `gh:acme/*` permite `@acme/ui` mientras `cuilo.json` haga que `@acme` apunte a `gh:acme/packs@*`. Si alguien lo apunta a otro lado, el pack se bloquea.

Los dueños y los hosts se escriben completos: `gh:acme*` y `https://*.acme.dev/*` se rechazan, porque `*` podría valer por `acme-evil`. Un `*` nunca vale por un segmento `..`, así que `path:./packs/*` nunca sale de `packs`. Las carpetas se comparan escritas de forma simple: `path:./packs/../../x` es `path:../x`.

cuilo no descarga nada de un origen que la lista deja fuera. Eso aplica a `cuilo pack add`, a `--from` y a los packs que un pack [requiere](/es-mx/packs/write-a-pack/#packs-que-se-basan-en-otros-packs). Las carpetas, los packs oficiales y los packs que ya están en la caché se cargan sin descargar nada, y luego el plan los bloquea.

### Firmantes

`packs.signers` lista ids de llave, los 64 dígitos hexadecimales que imprime `cuilo pack keygen`. Todos los packs, salvo los oficiales, deben traer una firma válida de una de esas llaves. cuilo revisa las firmas de estas llaves aunque tu [configuración de usuario](/es-mx/reference/user-config/#signing) no confíe en ellas, y sigue rechazando las llaves revocadas. Consulta [Firma un pack](/es-mx/packs/signing/).

### Licencias

`packs.licenses` lista los identificadores de licencia SPDX que puede usar el `license` de un pack en su `pack.toml`. cuilo lee la expresión SPDX completa:

| `license` de un pack             | Con `licenses = ["MIT", "Apache-2.0"]`                                          |
| -------------------------------- | ------------------------------------------------------------------------------- |
| `MIT`                            | se permite                                                                      |
| `MIT OR GPL-3.0-only`            | se permite: basta con un lado                                                   |
| `MIT AND GPL-3.0-only`           | se bloquea: los dos lados deben estar permitidos                                |
| `Apache-2.0 WITH LLVM-exception` | se bloquea: lista `"Apache-2.0 WITH LLVM-exception"` para permitir la excepción |
| ninguna, o `MIT/Apache-2.0`      | se bloquea: no tiene licencia, o no es una expresión SPDX                       |

Los identificadores vienen de la lista de licencias de SPDX, escritos como los escribe la lista; los obsoletos, como `GPL-2.0`, se rechazan. Los nombres `LicenseRef-…` tienen que coincidir exactamente.

### Topes

La tabla `[permissions]` pone un tope a lo que cualquier pack puede hacer, sin importar lo que declaren sus propios `permissions` o lo que tú le concedas:

| Campo          | Bloquea                                                                                         |
| -------------- | ----------------------------------------------------------------------------------------------- |
| `write`        | un archivo que se crea, cambia o borra fuera de estos globs                                     |
| `patches`      | con `false`, un parche a un archivo que el proyecto ya tiene, pasos de conexión incluidos       |
| `dependencies` | con `false`, cualquier paquete que agregue una pieza; los que el proyecto ya declara no cuentan |
| `migrations`   | con `false`, una actualización que ejecuta las migraciones de un pack; `--no-migrate` las salta |

### Paquetes prohibidos

Cada entrada `[[banned]]` nombra un paquete por ecosistema (`npm`, `cargo`, `pypi`, `go`, `pub`, `rubygems` o `packagist`) y nombre. Los nombres se comparan como lo hace el registro: los crates ignoran mayúsculas y la diferencia entre `-` y `_`, los nombres de Python siguen PEP 503, y los de npm, pub y Packagist ignoran mayúsculas. Un módulo de Go también prohíbe los paquetes que contiene, así que `github.com/evil/x` prohíbe `github.com/evil/x/sub`, que `go get` agrega al agregar ese módulo.

El nombre y la versión del paquete de una pieza deben seguir la sintaxis de su registro, o el pack no carga, así que el paquete que revisa una prohibición es el que agrega el gestor de paquetes. Consulta [paquetes que importa el código](/es-mx/packs/write-a-pack/#paquetes-que-importa-el-código).

Con `version`, un rango con la sintaxis de Cargo como `<4.17.21`, solo se prohíben esas versiones. Una pieza se bloquea cuando las versiones que permite su requisito incluyen alguna de ellas, así que `<4.17.21` bloquea `^4.17.0` y no bloquea `^4.17.21`. Cuando cuilo no puede leer un requisito, como `latest` de npm o cualquier requisito de Packagist, bloquea la pieza en vez de adivinar.

## Cuando un plan rompe una regla

El plan muestra lo que cambiaría y cada regla que rompe, cada una con la regla y la política que la fijó:

```text
add ui/atom
  create  src/ui/atoms/button/button.svelte
  create  src/ui/atoms/button/index.ts
Blocked by the team policy:
  pack `ui` comes from `official:ui`, which `packs.sources` in `cuilo.policy.toml` does not allow
Nothing was changed: the team policy in cuilo.policy.toml blocks this plan, and no flag overrides it.
```

- El código de salida es `3`, también con `--dry-run`, así que CI puede revisar un plan contra la política.
- `--yes`, `--force`, `--review` y `--verify` no cambian nada: cuilo se detiene antes de preguntar, revisar o ejecutar una verificación.
- Con `--json`, los `violations` del plan listan cada una con su `rule`, `policy`, `pack`, `path` y `message`, junto a `"error"`.
- Por MCP y RPC, `plan_add`, `plan_update`, `plan_adopt` y los demás planes devuelven los mismos `violations`. `apply_plan` y `verify_plan` rechazan el plan.
- `cuilo pack add` y `add_pack` de MCP rechazan un pack cuyo origen, firma o licencia bloquea la política, con el código de salida `3`.
- Si `cuilo.policy.toml` cambia entre el plan y la aplicación, la aplicación se detiene: vuelve a planear.

La política aplica a `cuilo add`, `cuilo adopt` y `cuilo update`, al pack del que viene un plan y a todos los packs que requiere, y a `cuilo pack add`. `cuilo pack capture` escribe tus propios archivos en la carpeta de un pack, así que no se bloquea, pero su plan anota lo que la política bloquearía cuando agregues piezas de ese pack, como un `license` que falta.

Un archivo de política que cuilo no puede leer detiene todos los planes con un error que nombra el archivo y la línea. Lo mismo pasa con una política de la organización que no puede obtener.

## Políticas de la organización

La política de un proyecto puede partir de una política de toda la organización, por su URL HTTPS y su SHA-256:

```toml
schema_version = 1
extends = { url = "https://policies.acme.dev/cuilo.policy.toml", sha256 = "9f2c…" }

[permissions]
write = ["src/ui/**"]
```

La política de la organización es un `cuilo.policy.toml` propio, sin `extends`. Obtén su hash con `shasum -a 256 cuilo.policy.toml`.

### El hash fijado y la caché

- cuilo descarga la política de la organización una vez y la guarda en la carpeta `policies` de su caché (`CUILO_CACHE_DIR`), por su hash. Las ejecuciones siguientes leen esa copia y nunca usan la red mientras el hash fijado no cambie, también sin conexión.
- Una descarga cuyo hash no es el fijado se rechaza y no se guarda. Cuando la organización publique una versión nueva, actualiza `sha256` en `extends`; hasta entonces, cuilo la sigue rechazando.
- Cada lectura vuelve a revisar el hash de la copia en caché. Una copia que cambió se descarga de nuevo, o se rechaza si cuilo no la puede descargar.
- Sin una copia en caché y sin red, todos los planes se detienen con el error de la descarga. Ejecuta una vez con conexión cualquier comando que planee, como `cuilo add <piece> --dry-run`, o pon el archivo en la caché como `policies/<sha256>.toml`.
- `cuilo mcp --read-only` no descarga nada, así que solo usa la copia en caché y lo dice cuando no la hay.
- La descarga usa el mismo cliente HTTPS que los packs: solo HTTPS, los certificados del sistema operativo, a lo más 5 redirecciones, todas a HTTPS, y archivos de hasta 1 MB. El token de `[auth."<host>"]` de tu configuración de usuario va al host de la política, así que un host privado funciona.

### Cómo se combinan las dos

Cada política se revisa por separado, primero la de la organización. Un plan debe cumplir todas las reglas de las dos, así que la política del proyecto solo puede agregar reglas y acotar listas:

| Regla                                                                       | Cuando las dos la definen                    |
| --------------------------------------------------------------------------- | -------------------------------------------- |
| `packs.sources`, `packs.signers`, `packs.licenses`, `permissions.write`     | un pack o una ruta debe pasar las dos listas |
| `permissions.patches`, `permissions.dependencies`, `permissions.migrations` | gana el `false` de cualquiera                |
| `packs.reviewed_only`, `packs.attestations`                                 | gana el `true` de cualquiera                 |
| `banned`                                                                    | aplican las dos listas de prohibiciones      |

Cada violación nombra la política que fijó su regla, la de la organización por su URL, como ``which `packs.sources` in the org policy `https://policies.acme.dev/cuilo.policy.toml` does not allow``.

### La política del proyecto no puede aflojar la de la organización

Cuando la política del proyecto intenta aflojar una regla de la organización, cuilo rechaza la política del proyecto en lugar de ignorar la entrada. El error nombra cada entrada, su regla y la política de la organización. Detiene todos los planes, `cuilo pack add`, `cuilo pack capture` y las herramientas de MCP y RPC, con el código de salida `1`, igual que una política que cuilo no puede leer:

```text
error: `cuilo.policy.toml` sets `permissions.patches = true`, but the org policy `https://policies.acme.dev/cuilo.policy.toml` sets it to false; a project policy can only tighten the org's rules
```

Una entrada se rechaza cuando nada de lo que permite puede pasar la regla de la organización:

| En `cuilo.policy.toml`                                           | Se rechaza cuando la política de la organización                                                                                           |
| ---------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| `permissions.patches`, `.dependencies` o `.migrations` en `true` | la pone en `false`                                                                                                                         |
| `packs.reviewed_only = false` o `packs.attestations = false`     | la pone en `true`                                                                                                                          |
| un id de llave en `packs.signers`                                | lista `packs.signers` sin ese id de llave                                                                                                  |
| una licencia en `packs.licenses`                                 | lista `packs.licenses` sin esa licencia y esa excepción: `Apache-2.0` no es `Apache-2.0 WITH LLVM-exception`                               |
| un glob en `permissions.write`                                   | solo lista globs que no coinciden con ninguna de sus rutas, como `docs/**` bajo `["src/**"]`                                               |
| un tipo u origen en `packs.sources`, como `git:` o `gh:other/*`  | no lista ninguna entrada que coincida con uno de sus orígenes ni un espacio de nombres que apunte a uno, como `["official:", "gh:acme/*"]` |
| un espacio de nombres en `packs.sources`, como `@vendor`         | ni lo lista ni permite adonde lo apunta `cuilo.json`, como `"@vendor": "gh:vendor/packs@*"` bajo `["gh:acme/*"]`                           |

Una entrada que se cruza con la regla de la organización se queda, y solo pasa lo que permiten las dos:

- `gh:` bajo `["gh:acme/*"]` deja pasar solo `gh:acme/…`, y `**/*.ts` bajo `["src/**"]` solo los archivos TypeScript de `src`.
- Una entrada de espacio de nombres se juzga por adonde lo apunta `cuilo.json` cuando cuilo lee las políticas. Un espacio de nombres que `cuilo.json` no asigna podría apuntar a cualquier lado, así que una entrada que podría pasar por él se queda, y cada pack se revisa contra las dos políticas.
- `banned` solo agrega prohibiciones, así que nunca afloja nada.

## Protege la política

Ningún pack, pieza ni parche puede escribir `cuilo.policy.toml`, en ninguna carpeta ni con ninguna combinación de mayúsculas, sin importar lo que declaren sus permisos. Lo mismo vale para la configuración del proyecto, `cuilo.json` y `cuilo.toml`, porque una política confía en los espacios de nombres que asigna: ningún pack puede apuntar `@acme` a otro lado. Las dos protecciones aplican en todo proyecto, con o sin política. Las personas cambian estos archivos con revisión. Haz obligatoria esa revisión con un archivo [CODEOWNERS](https://docs.github.com/es/repositories/managing-your-repositorys-settings-and-features/customizing-your-repository/about-code-owners) y la protección de ramas:

```text
/cuilo.policy.toml  @acme/security
/cuilo.json         @acme/security
```

Protege también `cuilo.json` cuando `packs.sources` lista un espacio de nombres como `@acme`: esa entrada confía en lo que sea que `cuilo.json` le asigne a `@acme`, y una persona todavía puede cambiarlo. Una entrada con el destino del espacio de nombres, como `gh:acme/*`, se mantiene diga lo que diga `cuilo.json`.

Una política guía a cuilo; no aísla a nadie. Quien pueda hacer push al repositorio sin revisión puede cambiar la política, y nada le impide escribir archivos a mano.

## Solo packs revisados

```toml
schema_version = 1

[packs]
reviewed_only = true
```

Con `packs.reviewed_only = true`, cada pack que no sea oficial debe ser uno que el [directorio de la comunidad](/es-mx/packs/directory/#niveles) lista como **Revisado**, firmado con la llave que fija su listado. Un pack que el directorio lista como Firmado, sin revisar, o que no lista, se bloquea, venga de donde venga: también una carpeta, un tag `gh:` o la URL de un tarball. `cuilo pack add acme/acme-ui --tier signed` se rechaza antes de descargar nada.

```text
pack `beta-forms` is not a Reviewed pack of the pack directory, and `packs.reviewed_only` in `cuilo.policy.toml` allows only those
```

cuilo lee el índice del directorio una vez por hora y lo guarda en su caché. Cuando no puede descargarlo y no tiene una copia de la última semana, bloquea todos los packs menos los oficiales, y dice por qué:

```text
cuilo could not read the pack directory (…), so it cannot tell whether pack `acme-ui` is Reviewed, as `packs.reviewed_only` in `cuilo.policy.toml` requires
```

Un pack que el directorio deja de listar como Revisado, porque se quitó o cambió de llave, se bloquea desde el siguiente plan, también al actualizar las piezas que ya tienes de él.

## Solo packs con atestación

```toml
schema_version = 1

[packs]
attestations = true
```

Con `packs.attestations = true`, todo pack que no sea oficial debe venir de un tarball de una versión de un repositorio de GitHub, con una atestación de GitHub de ese repositorio: una URL de un tarball de una versión de GitHub, una fuente `gh:` o un espacio de nombres escrito con `@*`, que entonces cargan el tarball de la versión de su tag, o un pack del directorio cuyo listado apunta a versiones de GitHub. Antes de leer un tarball, cuilo lo comprueba con `gh attestation verify`, así que todos los que trabajan en el proyecto necesitan la [CLI de GitHub](https://cli.github.com), con la sesión iniciada. Una carpeta, una fuente `git:`, un elemento de registro o un tarball en otro lugar se rechaza antes de descargar nada, en todos los comandos y en las herramientas de MCP y RPC:

```text
`path:./packs/mine` is not a release of a GitHub repository, so it has no GitHub attestation, and `packs.attestations` in `cuilo.policy.toml` requires one for every pack but official ones; load the pack from the tarball that `cuilo pack publish` uploads to its repository's release, e.g. `https://github.com/<owner>/<repo>/releases/download/<tag>/<name>-<version>.tar.gz`, or from a `gh:` source
```

Cada plan también revisa la regla, así que un pack que llegó al proyecto sin una atestación que cuilo haya verificado se bloquea ahí, y `cuilo pack capture` lo anota para el pack que escribe:

```text
pack `acme-ui` has no GitHub attestation that cuilo verified, and `packs.attestations` in `cuilo.policy.toml` requires one for every pack but official ones; load it from a release tarball of its GitHub repository, attested by that repository's workflow
```

cuilo guarda cada tarball de versión en su caché, así que un pack fijado carga sin descargarse, pero `gh` lo verifica otra vez cada vez, así que todos siguen necesitando `gh`. Consulta [Exige atestaciones de GitHub](/es-mx/packs/signing/#exige-atestaciones-de-github) para ver qué comprueba cuilo y qué registra `cuilo.lock`. Una política del proyecto no puede apagar la regla bajo una política de la organización que la activa.
