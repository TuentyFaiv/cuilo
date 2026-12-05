---

title: Seguridad
description: Cómo limita cuilo lo que hacen los packs, los proyectos y los agentes, qué revisa antes de escribir o ejecutar algo y cómo reportar una vulnerabilidad.
---

cuilo ejecuta código y escribe archivos por ti, con packs escritos por otras personas. Esta página explica qué revisa, qué nunca hace y dónde están sus límites.

## Primero el plan

Cada comando que cambia el proyecto arma primero un plan. No se escribe nada hasta que lo apliques.

- Las plantillas no pueden leer archivos ni el entorno, ni ejecutar código.
- Los formateadores se ejecutan al planear, sobre el texto de cada archivo por stdin, así que no se escribe nada antes de que apliques.
- `--dry-run` muestra el plan y se detiene. En una terminal, cuilo pregunta antes de aplicar, salvo que pases `--yes`. Con `--no-input` o `--json` y sin `--yes`, no se aplica nada y el código de salida es `2`.
- Cada aplicación es una sola transacción, registrada en la bitácora `.cuilo/history`. Si un archivo cambió después de crear el plan, la aplicación se detiene y no se escribe nada; vuelve a planear.
- Solo un proceso de cuilo cambia un proyecto a la vez. Mientras trabaja, mantiene `.cuilo/busy`.
- cuilo nunca escribe a través de enlaces simbólicos ni lee archivos del proyecto a través de ellos. La única excepción es la [detección del estilo de imports](/es-mx/guides/stack-detection/#imports-relativos-en-el-código-generado): para leer archivos `tsconfig.json` y los `package.json` que resuelven sus `extends`, cuilo sigue enlaces simbólicos y uniones de directorio (junctions) de Windows, como los que pnpm crea en `node_modules`, pero solo mientras cada enlace quede dentro del proyecto. cuilo sigue estos enlaces por su cuenta, carpeta por carpeta, y nunca consulta una ruta fuera del proyecto, así que un enlace no puede hacer que toque otra carpeta ni un recurso compartido de red. Las rutas no pueden salir del proyecto: se rechazan las rutas absolutas, los segmentos `..` y las barras invertidas. cuilo solo lee y escribe archivos regulares, nunca FIFOs, sockets ni dispositivos.

Los agentes siguen la misma regla por MCP: solo `apply_plan` escribe un plan. Consulta [Conecta un agente por MCP](/es-mx/agents/mcp/).

## Qué puede escribir un pack

Un pack declara las rutas en las que puede escribir como globs en `permissions.write` de su `pack.toml`. Un plan que escribe en cualquier otro lugar se rechaza con el código de salida `3`. Un pack que lista paquetes para que el proyecto los instale también necesita `permissions.dependencies = true`. Consulta el [manifiesto del pack](/es-mx/reference/pack-manifest/).

Hay rutas en las que ningún pack puede escribir, aunque las declare:

- `.git`, la carpeta de Git del proyecto
- `.cuilo`, el estado propio de cuilo
- `cuilo.lock`, el lockfile
- `cuilo.policy.toml`, la [política del equipo](/es-mx/guides/team-policies/), en cualquier carpeta
- `cuilo.json` y `cuilo.toml`, la configuración del proyecto, en cualquier carpeta, porque las políticas del equipo confían en los espacios de nombres que asigna

Un [elemento de registro](/es-mx/packs/registry-items/#variables-de-entorno) tampoco puede poner un archivo en `.env`, `.env.local`, `.envrc` ni otro archivo de entorno que no sea uno de los cuatro archivos de ejemplo donde van sus `envVars`, en cualquier carpeta y con cualquier combinación de mayúsculas; cuilo rechaza el elemento.

Siguen prohibidas con cualquier combinación de mayúsculas y minúsculas, como `.GIT/config` o `Cuilo.LOCK`, también con letras que un disco equipara a letras ASCII, como `cuilo.jſon`, que macOS abre como `cuilo.json`, o una `İ` con punto. También siguen prohibidas con otro nombre que el disco resuelva a la misma entrada, como un nombre corto de Windows tipo `GIT~1` o un enlace duro al lockfile o a un `cuilo.json` de cualquier carpeta.

## Rutas riesgosas

Algunos archivos se ejecutan como código, cambian cómo se compila el proyecto o dan instrucciones a los agentes de IA. Cada plan marca un cambio en uno de ellos y dice por qué, sin importar mayúsculas o minúsculas. La marca no bloquea el plan. Te pide que leas ese cambio con cuidado.

| Ruta                                                                     | Por qué el plan la marca                                         |
| ------------------------------------------------------------------------ | ---------------------------------------------------------------- |
| `**/package.json`                                                        | los scripts del paquete se ejecutan al instalar                  |
| `**/.npmrc`                                                              | cambia cómo se instalan los paquetes                             |
| `**/*.config.js`, `**/*.config.ts`, `**/*.config.mjs`, `**/*.config.cjs` | la configuración de build se ejecuta como código                 |
| `**/build.rs`                                                            | los scripts de build de Cargo se ejecutan como código            |
| `**/Cargo.toml`                                                          | cambia las dependencias y el build de Rust                       |
| `**/pyproject.toml`                                                      | cambia las dependencias y el build de Python                     |
| `**/Makefile`                                                            | las recetas de build se ejecutan como código                     |
| `**/Dockerfile`                                                          | el build del contenedor se ejecuta como código                   |
| `.github/**`                                                             | los workflows de CI se ejecutan con los secretos del repositorio |
| `.gitlab-ci.yml`                                                         | los pipelines de CI se ejecutan con los secretos del repositorio |
| `.husky/**`                                                              | los hooks de git se ejecutan al hacer commit                     |
| `.vscode/**`                                                             | las tareas y la configuración del editor pueden ejecutar código  |
| `.idea/**`                                                               | la configuración del editor puede ejecutar código                |
| `.claude/**`, `.cursor/**`, `.codex/**`                                  | configuración de agentes de IA                                   |
| `**/AGENTS.md`, `**/CLAUDE.md`                                           | instrucciones para agentes de IA                                 |
| `**/.env*`                                                               | puede contener secretos                                          |

En la salida de `--json` y por MCP, cada cambio marcado trae esta razón en su campo `risk`.

## `--verify` y la copia privada

`--verify` aplica el plan a una copia desechable del proyecto y ahí ejecuta las comprobaciones del propio proyecto. La [guía de verificación](/es-mx/guides/verify/) explica qué comprobaciones se ejecutan.

Las comprobaciones se ejecutan con los archivos del plan en su lugar, así que el código del pack, como un `build.rs` o una prueba, se ejecuta como tú. Por eso:

- cuilo imprime el plan primero y arranca las comprobaciones solo después de que aceptes, o con `--yes`. Esto también aplica con `--dry-run`. Sin terminal y sin `--yes`, no se ejecuta nada y el código de salida es `2`.
- `--verify` necesita un proyecto en el que confíes, porque las comprobaciones son código del propio proyecto.
- Por MCP, `verify_plan` está marcada como no de solo lectura, así que los clientes que respetan las anotaciones te preguntan primero.

La copia se mantiene privada:

- Las copias viven en la carpeta `verify` de tu caché de cuilo. En Unix, solo tú puedes abrir cada copia.
- cuilo rechaza una carpeta de caché que otros usuarios pueden abrir, y también una que esté dentro de una carpeta en la que todos pueden escribir, como `/tmp`. Las herramientas de las comprobaciones, como Cargo, leen archivos de configuración de las carpetas superiores. Si lo necesitas, define `CUILO_CACHE_DIR` con una carpeta tuya.
- Todos los comandos de cuilo, `cuilo mcp` y `cuilo rpc` rechazan un `CUILO_CACHE_DIR` relativo, que pondría la caché dentro de la carpeta en la que corre cuilo, como un proyecto, a cuyos archivos podría apuntarla la configuración de un cliente MCP.
- La copia deja fuera `.git`, `.cuilo`, la salida del build y las cachés. `node_modules`, `.venv` y `venv` se enlazan en vez de copiarse, así que se rechaza un plan que escriba dentro de ellas.
- Cada copia se borra cuando termina la verificación. Si una ejecución interrumpida deja una copia, una verificación posterior la borra cuando cumple 24 horas.

:::caution
La copia no es un sandbox. Las comprobaciones se ejecutan como tú, con tus variables de entorno y acceso a la red. cuilo detiene una comprobación después de 10 minutos. Usa `--verify` solo con packs a los que dejarías ejecutar código en tu máquina.
:::

## Confianza en el proyecto

Los formateadores y los linters con corrección automática que vienen del proyecto, o cuya configuración puede ejecutar código, solo se ejecutan en proyectos en los que confías. Eso incluye ESLint, Biome, Prettier, oxfmt, dprint, Ruff y Black, además de las comprobaciones de `--verify` y los gestores de paquetes que ejecuta `--install`, que pueden ejecutar el `.pnpmfile.cjs`, el `yarnPath`, el Gemfile, el `setup.py` o los scripts de composer del proyecto. rustfmt y gofmt también necesitan confianza: vienen de tu sistema, pero los archivos del proyecto pueden elegir cuál se ejecuta, como hace `rust-toolchain.toml` con rustup.

- `cuilo add` pregunta una vez por proyecto y recuerda tu respuesta.
- `cuilo trust` confía en el proyecto sin preguntar. `cuilo trust --revoke` deja de confiar en él y recuerda esa respuesta. Las ejecuciones con `--no-input` o `--json` y las sesiones MCP nunca preguntan, así que dependen de este comando.
- Las respuestas se guardan en `trusted-projects.toml`, junto a tu configuración de usuario, según la ruta completa del proyecto. Viven fuera del proyecto, así que un proyecto clonado no puede confiar en sí mismo.
- `[tools] trust = "always"` o `"never"` en tu [configuración de usuario](/es-mx/reference/user-config/) evita la pregunta en todos lados.
- La pregunta solo nombra formateadores que cuilo conoce, así que no muestra ningún texto escrito por el proyecto.
- Mientras no confíes en un proyecto, los planes dicen qué archivos no se formatearon.
- Revocar la confianza también llega a las sesiones de `cuilo mcp` que ya están corriendo: en su siguiente llamada, dejan de ejecutar las herramientas del proyecto.

La [guía de formateadores y confianza](/es-mx/guides/formatters-and-trust/) tiene los detalles.

## Tus propias herramientas

ast-grep, que corre las migraciones `ast_grep` de un pack, los parcheadores externos de tu [configuración de usuario](/es-mx/reference/user-config/), y el Node o Deno que convierte el [TypeScript de los elementos de registro](/es-mx/packs/registry-items/#proyectos-en-javascript) son programas que tú eliges, no el proyecto. En cualquier proyecto, confíes en él o no, cuilo evita que el proyecto los dirija:

- Corren en tu carpeta de caché de cuilo, nunca en el proyecto. Así, un ejecutor de un solo uso como `bunx @ast-grep/cli` o `npx` no puede tomar un paquete del `node_modules` del proyecto. En macOS y Linux, cuilo rechaza una carpeta de caché dentro de una carpeta en la que todos los usuarios pueden escribir, como `/tmp`, porque esos ejecutores buscan paquetes en las carpetas de arriba.
- cuilo busca el programa en una carpeta absoluta del `PATH`, o usa la ruta completa que le des. Una ruta relativa, como `./node_modules/.bin/ast-grep`, se rechaza. En el `PATH`, cuilo se salta toda carpeta y todo programa dentro del proyecto, incluidos los enlaces que llevan a él, así que nunca corre un `node_modules/.bin/ast-grep` que `npx`, `pnpm exec` o direnv pongan primero. Instala la herramienta fuera del proyecto, o da su ruta completa en tu configuración de usuario.
- Solo reciben las variables de entorno que ubican los programas, tu carpeta personal, las carpetas temporales y de caché, tu idioma, los proxies y los certificados, y las carpetas de los gestores de paquetes y de versiones de Node.js. Variables como `NODE_OPTIONS`, `npm_config_*`, los tokens y las `CUILO_*` nunca les llegan.
- ast-grep recibe una configuración vacía propia de cuilo con `--config`, y la regla como archivo. Los dos están en una carpeta desechable que solo tú puedes abrir y que se borra cuando ast-grep termina. ast-grep nunca lee el `sgconfig.yml` de un proyecto, así que sus `customLanguages` no pueden cargar una biblioteca y sus `utilDirs` no pueden cambiar lo que encuentra una regla. El archivo que se migra sigue pasando por stdin, y ast-grep nunca escribe en el proyecto.

## Firmas y firmantes fijados

Un pack se puede firmar con ML-DSA-87 (NIST FIPS 204), un algoritmo de firma poscuántico, que cuilo usa para firmar y revisar con aws-lc-rs. La firma cubre el comentario de una línea `cuilo pack <name> <version> <digest>` y vive en `pack.sig`, en la raíz del pack, o, para un tarball, en el [archivo `.sig` que está junto a él](/es-mx/packs/signing/#firmas-junto-a-un-tarball). Lleva la llave pública que la hizo, y cuilo confía en las llaves por su id de llave, el SHA-256 de esa llave pública. Tú eliges en qué llaves confiar, en la tabla `[signing]` de tu configuración de usuario:

```toml
[signing]
require = true  # refuse unsigned packs and packs signed by keys you have not trusted
keys = { acme = "9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364" }  # key ids
revoked = ["0a9854e7098d4399d04e78a939b38ba1bc445457935a72fe57e054ad0cac1c7b"]  # key ids refused even when the signature is valid
```

- Esto siempre se rechaza: un `pack.sig` que no es una firma de cuilo, una firma hecha con una llave revocada y una firma hecha con una llave de confianza que no coincide con los archivos del pack. Las llaves revocadas vienen de tu lista `revoked`, de una lista integrada en cuilo y de la [lista que publica el proyecto cuilo](/es-mx/packs/signing/#revoca-una-llave) en `https://dl.cuilo.dev/revoked-keys.txt`, que cuilo descarga como mucho una vez al día cuando un comando carga un pack firmado que no es oficial.
- Una lista publicada solo cuenta si la firma la llave de las versiones de cuilo, en `revoked-keys.txt.sig`, con el comentario firmado `cuilo revoked-keys <serial> <AAAA-MM-DD>`, el día en que se firmó. cuilo rechaza una lista anterior a su copia o a la lista integrada en cuilo, por número de serie y luego por ese día; que revoca otras llaves con el mismo número de serie; o que deja fuera una llave que revoca cualquiera de las dos. Así, repetir una lista firmada anterior no puede deshacer una revocación, ni siquiera con la caché vacía. Una descarga que no se verifica nunca reemplaza la copia, y cuilo lo advierte. Sin conexión, siguen valiendo la copia y la lista integrada, y cuilo advierte cuando la copia tiene más de una semana.
- Cada versión vuelve a firmar la lista, así que cuilo advierte cuando la lista más reciente que tiene se firmó hace más de 90 días: se nota un host que sigue sirviendo una copia vieja. Un archivo de caché que dice que cuilo revisó la lista después de la hora actual cuenta como viejo, y dos comandos de cuilo que la actualizan a la vez nunca devuelven una lista anterior.
- `CUILO_REVOCATIONS_URL` y `CUILO_REVOCATIONS_KEY` agregan otra lista, guardada aparte de la oficial, que cuilo sigue descargando; solo puede agregar llaves revocadas, nunca quitar las de la oficial. cuilo las lee del entorno en el que se inicia, nunca de los archivos del proyecto que lee, así que las define quien inicia cuilo, incluida una [configuración MCP](#variables-de-entorno). En `cuilo mcp` y `cuilo rpc`, las advertencias llegan con la respuesta como `notes`, para que el agente te las cuente.
- Un pack sin firma, o firmado con una llave en la que no has confiado, solo se carga cuando `require` está desactivado. En ese caso cuenta como sin firma.
- Un pack de un [espacio de nombres escrito con `@*`](/es-mx/packs/sources/#espacio-de-nombres), como `"@acme": "gh:acme/packs@*"`, debe estar firmado con una llave de confianza aunque `require` esté desactivado. cuilo elige ahí el tag de versión más reciente, así que sin firma cualquiera que pueda subir un tag a ese repositorio podría elegir el código que recibes. El pack de ahí también debe tener el nombre que pides: `@acme/cards` solo acepta un pack llamado `cards`, así que un tag no puede darte otro pack, firmado con una llave en la que confías para ese otro. Esto cubre `cuilo pack add`, `cuilo update` y los packs que otro pack requiere por ese espacio de nombres. Un espacio de nombres fijado a un tag, como `gh:acme/packs@v1.2.0`, sigue aceptando packs sin firma.
- Un id de llave es el SHA-256 de la llave pública completa, así que dos llaves no pueden compartir uno, y se rechaza una llave o un id de llave en otro formato.
- El lockfile registra el id de la llave que verificó cada pack. Se rechaza una versión posterior firmada con otra llave, o sin firma.
- Los packs oficiales vienen dentro de cuilo y no necesitan firma.

Consulta [Firma un pack](/es-mx/packs/signing/).

## Atestaciones de GitHub

Con `--require-attestation`, `signing.attestations` en tu configuración de usuario o `packs.attestations` en una política del equipo, todo pack que no sea oficial debe venir de un tarball de una versión de un repositorio de GitHub con una atestación de GitHub de ese repositorio, la que hace el workflow de `cuilo pack ci`. Consulta [Exige atestaciones de GitHub](/es-mx/packs/signing/#exige-atestaciones-de-github).

- cuilo corre `gh attestation verify <tarball> --repo <owner>/<repo> --source-ref refs/tags/<tag> --hostname github.com --format json` antes de leer el tarball, y acepta el pack solo cuando una atestación de ese repositorio, hecha en ese tag, nombra el SHA-256 del tarball y nombra el repositorio como su origen. El repositorio y el tag salen de la URL del tarball, de la fuente `gh:` o del espacio de nombres, nunca del pack.
- `gh` corre como tus demás herramientas: lo encuentra en el `PATH` fuera del proyecto, desde tu carpeta de caché de cuilo, con el tarball en una carpeta desechable que solo tú puedes abrir. Su entorno es el mínimo de arriba, más solo `GH_TOKEN`, `GITHUB_TOKEN`, `GH_CONFIG_DIR` y `DBUS_SESSION_BUS_ADDRESS`, que su llavero en Linux necesita, y cuilo define `GH_PROMPT_DISABLED=1` y `GH_NO_UPDATE_NOTIFIER=1`. Se detiene a los dos minutos.
- Una carpeta, una fuente `git:`, un elemento de registro y un tarball fuera de las versiones de GitHub se rechazan antes de descargar nada, y todo tarball de una versión se rechaza cuando falta `gh`. Un tarball cuya atestación falla nunca se guarda en caché.
- Una fuente `gh:` en una carpeta carga el tarball de la versión del pack que nombra esa carpeta, `packs/<name>`, que debe tener el pack `<name>`; cualquier otra carpeta se rechaza.
- `cuilo.lock` registra el repositorio que lo atestiguó, y solo para un pack que cargó cuando se exigía una atestación. Esa versión vuelve a cargar solo con su atestación, y las versiones posteriores necesitan una del mismo repositorio, digan lo que digan las opciones. cuilo guarda el tarball de la versión en su caché, pero `gh` lo verifica otra vez cada vez que carga el pack: nada en la caché cuenta como verificado, así que una caché en la que alguien más puede escribir no puede hacer que un pack cuente como atestiguado, y tampoco puede hacerlo editar `cuilo.lock`. Todos los que cargan un pack atestiguado necesitan `gh`.
- La regla vale en la CLI, en los servidores de MCP y RPC, en `cuilo update`, en `cuilo adopt` y en los packs que requiere un pack; cada plan vuelve a revisar `packs.attestations`, y `cuilo pack capture` lo anota para el pack que escribe.

## Hashes del lockfile

`cuilo.lock` registra el origen de cada pack y el hash SHA-256 de sus archivos. El archivo de firma no forma parte del hash. Las computadoras cuánticas no debilitan SHA-256 de forma importante, así que los hashes y los ids de llave siguen siendo SHA-256, mientras que las firmas son ML-DSA-87. El pack de un [elemento de registro](/es-mx/packs/registry-items/#actualiza-un-elemento) se fija en cambio por los elementos que cuilo descargó: cuilo lo arma en cada proyecto, así que sus archivos cambian de una máquina a otra, pero todas reciben los mismos elementos. Uno fijado solo se arma con elementos en caché cuyo hash siga siendo el fijado, o con elementos descargados que lo tengan.

- Un pack fijado se carga desde la caché, sin conexión.
- Se rechaza un origen que ahora sirve otros archivos para la misma referencia fijada.
- Se rechaza un pack cuyos archivos no coinciden con los fijados para la misma versión.
- Un registro del lockfile solo carga el pack y la versión que nombra.

Los packs oficiales son la excepción: vienen con cuilo, así que una versión más nueva de cuilo trae su siguiente versión. Consulta la [referencia del lockfile](/es-mx/reference/lockfile/).

## Nombres oficiales reservados

Los nombres de los packs oficiales, `ui` y `backend`, están reservados. Se rechaza un pack de cualquier otro origen que use uno de ellos, así que una descarga no puede hacerse pasar por un pack oficial.

## Políticas del equipo

Un `cuilo.policy.toml` en la raíz del proyecto fija límites que cada plan debe respetar: de dónde vienen los packs, quién los firmó, sus licencias, las rutas en las que escriben, los parches, los paquetes nuevos y las migraciones, y los paquetes que ninguna pieza puede agregar. Consulta [Políticas del equipo](/es-mx/guides/team-policies/).

- Un plan que rompe una regla muestra cada violación, y nada lo aplica. El código de salida es `3`, también con `--dry-run`, y ninguna opción pasa por encima de una política. Por MCP, `apply_plan` y `verify_plan` rechazan ese plan.
- cuilo no descarga nada de un origen que `packs.sources` deja fuera, incluidos los packs que requiere un pack y las etiquetas de un espacio de nombres. Cuando la política no se puede leer, como una política de la organización a la que no se llega, cuilo no carga ninguno de los packs que fija el lockfile, y cada comando que necesita la política falla con su error.
- Las llaves cuyos ids lista `packs.signers` verifican firmas aunque tu configuración de usuario no confíe en ellas. Las llaves revocadas se siguen rechazando.
- La política de un proyecto puede partir de una política de la organización fijada por su SHA-256. Una descarga con otro hash se rechaza, y el hash de la copia en caché se revisa en cada lectura. Una política del proyecto que intenta aflojar una regla de la organización se rechaza con un error que la nombra.
- Ningún pack ni parche escribe `cuilo.policy.toml`, `cuilo.json` ni `cuilo.toml`, así que ningún pack puede apuntar a otro lado un espacio de nombres en el que confía la política. Protégelos con CODEOWNERS, sobre todo `cuilo.json` cuando la política lista un espacio de nombres como `@acme`.

## Directorio de la comunidad

El [directorio de la comunidad](/es-mx/packs/directory/) lista packs hospedados en otro lado; nunca hospeda su código. Su CI integra solo un pull request de listado cuando pasan todas las revisiones, y una persona revisa el resto. El `SECURITY.md` del repositorio del directorio tiene el modelo de amenazas completo de sus workflows.

- Cada versión a la que apunta un listado debe estar firmada con la llave que fija el listado, y con ninguna otra. La llave de un listado solo cambia con la revisión del mantenedor, y una llave nueva baja un pack Revisado a Firmado hasta que se revise otra vez.
- Solo las personas que un listado nombra como mantenedores en la rama base lo cambian sin revisión; un listado nuevo debe venir del dueño en GitHub de su origen, o de un miembro público de esa organización, y usar a ese dueño como espacio de nombres. Los nombres de pack son únicos, y los oficiales están reservados.
- `<namespace>/<name>` carga el tarball exacto que verificó el directorio: su hash queda fijado, y su llave listada es de confianza solo para ese pack. Los packs que nadie revisó se cargan solo con `--tier signed` o, en una terminal, después de que aceptes; los scripts, los agentes y MCP reciben solo packs revisados. Una política del equipo con `packs.reviewed_only` bloquea cualquier otro pack.
- Un pack que el directorio quita, o que lista con otra llave, deja de verificarse en los proyectos que lo agregaron. El directorio es la forma de revocar un listado.
- cuilo lee el índice de `raw.githubusercontent.com` por HTTPS, lo guarda una hora y usa una copia de hasta una semana cuando no puede llegar al directorio. Cada URL de índice tiene su propia copia, así que uno leído de `CUILO_DIRECTORY_URL` nunca ocupa el lugar del índice del directorio de la comunidad. cuilo rechaza un índice cuyo texto podría contener marcado, y cuilo.dev lo revisa otra vez antes de mostrar nada. Los botones de copiar de cuilo.dev arman los comandos solo con nombres de packs y piezas y con ejemplos de una sola palabra simple, así que el texto de ningún listado llega a tu shell.
- El CI del directorio nunca ejecuta código de un pull request con permisos de escritura: un job sin privilegios revisa los listados con una versión de cuilo cuya firma verifica el script de instalación, y solo un job aparte, que inicia esa revisión, integra. Antes comprueba con GitHub que el pull request no cambia nada más que listados, todavía tiene el commit que se revisó, viene de una rama en un repositorio propio de su autor o en el del directorio, y que `main` sigue donde la revisión la leyó.

## Descargas y credenciales

- Las descargas solo usan HTTPS y se validan contra los certificados de confianza del sistema operativo. Una descarga sigue como máximo 5 redirecciones, y solo a HTTPS.
- El cliente HTTPS, rustls con aws-lc-rs, prefiere el intercambio de llaves poscuántico híbrido X25519MLKEM768. Los hosts que lo admiten, como cuilo.dev, dl.cuilo.dev y las descargas de versiones de GitHub, lo acuerdan, y los demás vuelven a X25519. Los certificados que prueban la identidad de un host siguen siendo clásicos.
- Los archivos comprimidos se leen en memoria y nunca se extraen en disco. Solo se leen archivos regulares, así que se omiten los enlaces que haya dentro. Un archivo comprimido puede tener hasta 20,000 entradas y 64 MB de archivos.
- Las credenciales vienen de tu configuración de usuario, nunca de la configuración del proyecto, así que un proyecto clonado no puede mandar tus tokens a otro lado. La configuración solo guarda el nombre de la variable de entorno que contiene el token.
- Un token solo va a su propio host, nunca a un host al que redirija una descarga.
- Los orígenes `git:` solo funcionan por SSH y ejecutan tu propio `git`. cuilo nunca te pide nada en pantalla (SSH corre en modo batch, salvo que definas tu propio comando de SSH), detiene git después de dos minutos y usa `git archive`, así que no hace checkout de nada.

Consulta [Orígenes de packs](/es-mx/packs/sources/).

## Deshacer y bitácoras sembradas

La bitácora en `.cuilo/history` es estado del proyecto, y un proyecto clonado puede traer una. `cuilo undo` revisa la última entrada antes de escribir algo:

- Rechaza una entrada que nombra `.git`, `.cuilo`, `cuilo.lock`, `cuilo.policy.toml`, `cuilo.json` o `cuilo.toml`, con cualquier combinación de mayúsculas y minúsculas o con otro nombre para la misma entrada. cuilo nunca escribe en esas rutas, así que esa entrada no la registró cuilo. `--force` no cambia esto. El error te dice que borres la entrada de `.cuilo/history` si no la creaste tú.
- Se niega cuando un archivo no tiene ni lo que dejó la transacción ni, si la transacción se interrumpió, lo que encontró. `--force` pasa por encima de esto, y se pierden las ediciones hechas desde entonces.

Consulta la [guía del historial](/es-mx/guides/history/).

## Salida en la terminal

El texto de packs, proyectos y otros programas se escapa antes de que cuilo lo imprima. Los caracteres de control, salvo los saltos de línea y los tabuladores, y los caracteres que reordenan el texto (U+202A a U+202E y U+2066 a U+2069) se muestran como secuencias de escape, como `\u{1b}`. Un pack o un proyecto no puede mover el cursor, borrar líneas ni reescribir lo que muestra tu terminal. El texto que debe quedar en una sola línea también muestra los saltos de línea como `\n`.

## Integridad de la instalación

Todos los canales menos cargo instalan los mismos binarios, compilados por GitHub Actions con su atestación; `cargo install` compila cuilo desde el código:

| Canal                                | Qué lo verifica                                                   |
| ------------------------------------ | ----------------------------------------------------------------- |
| npm, pnpm, bun, yarn                 | Integridad del lockfile, procedencia de npm (provenance)          |
| Script de instalación (macOS, Linux) | SHA-256, y la firma ML-DSA-87 cuando está OpenSSL 3.5 o posterior |
| Script de instalación (Windows)      | SHA-256, y la firma ML-DSA-87 cuando está OpenSSL 3.5 o posterior |
| Homebrew                             | El SHA-256 de la fórmula                                          |
| cargo                                | Las sumas de verificación de crates.io                            |

- El paquete de npm no tiene dependencias y no ejecuta nada al instalarse.
- Los scripts de instalación solo descargan por HTTPS y no siguen redirecciones. `install.sh` además exige TLS 1.2 o más reciente. Revisan la firma ML-DSA-87 del binario con OpenSSL 3.5 o posterior: `CUILO_OPENSSL` si está definida, si no `openssl` en el `PATH` si puede, si no el `openssl@3` de Homebrew, o el de Git for Windows en Windows. El `openssl` propio de macOS es LibreSSL, que no puede. Sin uno, solo revisan el SHA-256 y lo dicen en su última línea; con `CUILO_REQUIRE_SIGNATURE=1`, en cambio, se niegan a instalar.
- `cuilo upgrade` y las actualizaciones automáticas solo reemplazan copias que instaló el script de instalación. Reemplazan el binario solo cuando `SHA256SUMS.sig` es una firma válida del `SHA256SUMS` de la versión hecha con la llave de publicación integrada en cuilo, y el binario coincide con su checksum firmado. Las actualizaciones automáticas nunca bajan a una versión anterior, y `cuilo upgrade` solo lo hace con `--version`.
- Para otras instalaciones globales, `cuilo upgrade` corre el gestor de paquetes que las instaló, como un programa con argumentos fijos y nunca a través de un shell, y ese gestor de paquetes revisa la descarga. No corre nada para una copia de un ejecutor de un solo uso como `npx`, ni para una en el `node_modules` de un proyecto. Las actualizaciones automáticas nunca corren un gestor de paquetes.
- cuilo reconoce una instalación global por la carpeta en la que está su binario, y los nombres de carpeta pueden engañar. Por eso, antes de correr un gestor de paquetes, le pregunta dónde instala: `npm root -g`, `pnpm root -g`, `bun pm bin -g`, `yarn global dir` o `brew --cellar`, y para cargo `CARGO_INSTALL_ROOT`, `CARGO_HOME` o `~/.cargo`. Una copia fuera de esa carpeta, como una en una carpeta de proyecto llamada `yarn/global`, cuenta como del proyecto: `cuilo upgrade` explica por qué e imprime el comando en vez de correrlo.
- El gestor de paquetes corre en tu carpeta de caché de cuilo, o en tu carpeta personal si no la hay, nunca en la carpeta desde la que corres `cuilo upgrade`. Así, la configuración de un proyecto clonado, como el `yarnPath` de Yarn, un alias de Cargo o `rust-toolchain.toml`, no puede dirigirlo. En Windows, cuilo solo inicia un programa que encuentra en una carpeta absoluta del `PATH`, nunca uno en la carpeta actual ni junto a cuilo.
- Para una instalación con cargo, `cuilo upgrade` corre `cargo install cuilo --locked --version <version>`, que compila desde el código y revisa las sumas de verificación de crates.io.
- La búsqueda diaria de actualizaciones solo lee cuál es la versión más reciente, en el host de descarga y en GitHub. `updates = "off"` en tu configuración de usuario, o `CUILO_UPDATES=off`, la desactiva.
- El comentario de cada firma, que la firma también cubre, nombra su versión y su archivo, `cuilo <version> <file>`, o `cuilo <version>` para `SHA256SUMS`, así que no se puede reutilizar para otro archivo u otra versión.
- El archivo que nombra la versión más reciente no está firmado, así que un cuilo estable rechaza una versión preliminar que aparezca ahí. Solo `--version` lleva una copia estable a una versión preliminar.
- Aun así, quien controle el host de descarga podría nombrar una versión anterior, para que las actualizaciones se detengan, o una versión firmada que no es la más reciente. Por eso, antes de mover una copia sin `--version`, cuilo compara ese archivo con las versiones publicadas en GitHub de `TuentyFaiv/cuilo`, sin token. El canal estable debe nombrar la versión que GitHub marca como la más reciente. El canal de versiones preliminares debe nombrar la versión más alta entre las 10 más recientes de GitHub que no son borradores. Cuando los dos no coinciden sobre una versión más nueva, cuilo se queda donde está y nombra ambas, por ejemplo `cuilo stays at 2.0.0: dl.cuilo.dev/latest names 2.1.0, but GitHub's newest stable release is 2.0.5.` Mientras GitHub solo tenga una versión más nueva que la que nombra el archivo, como pasa mientras se publica una versión, la búsqueda en segundo plano nombra ambas solo cuando eso ya duró un día.
- Cuando no se puede llegar a GitHub, o lo rechaza porque se agotó su límite de 60 solicitudes por hora sin token, nada se mueve: las actualizaciones automáticas no instalan nada y dicen por qué, y `cuilo upgrade` se detiene con un error. `cuilo upgrade --version <version>` sigue funcionando, porque tú eliges la versión.
- Para ver dónde se compiló un binario: `gh attestation verify $(command -v cuilo) --repo TuentyFaiv/cuilo`.
- Algunas revisiones no dependen de cuilo y siguen siendo clásicas: las atestaciones de artefactos de GitHub y la procedencia de npm son firmas de Sigstore con ECDSA, los tags de git firmados usan llaves clásicas, y Homebrew revisa el SHA-256 que fija la fórmula del tap. Solo las firmas propias de cuilo son poscuánticas.

Cada archivo de una versión publicada, los binarios, `SHA256SUMS`, `install.sh` e `install.ps1`, se firma con la llave de publicación de cuilo, una llave ML-DSA-87, en un archivo junto a él: su nombre con `.sig` agregado, como `install.sh.sig`. La llave pública está en [`crates/cuilo/release-key.pub`](https://github.com/TuentyFaiv/cuilo/blob/main/crates/cuilo/release-key.pub), cuilo.dev la sirve para OpenSSL como [`release-key.pem`](/release-key.pem), e [Instalación](/es-mx/install/#qué-revisa-cada-canal) muestra su id de llave.

:::note[El límite]
Las sumas de verificación vienen del mismo host que los binarios, así que por sí solas solo detectan una descarga corrupta. La firma y la atestación son las que demuestran que una versión salió del workflow de publicación de cuilo. El primer `curl … | sh` confía en el host de descarga por HTTPS, como hacen rustup, Bun y Deno. Si quieres ir más allá, revisa `install.sh` con su firma y OpenSSL 3.5 o posterior antes de correrlo, y ejecútalo con `CUILO_REQUIRE_SIGNATURE=1`:

```sh
curl --proto '=https' --tlsv1.2 -fsSLO https://dl.cuilo.dev/install.sh
curl --proto '=https' --tlsv1.2 -fsSLO https://dl.cuilo.dev/install.sh.sig
curl --proto '=https' --tlsv1.2 -fsSLO https://cuilo.dev/release-key.pem
head -n 3 install.sh.sig > message && cat install.sh >> message
sed -n 4p install.sh.sig | cut -c 11- | openssl base64 -d -A > signature
openssl pkeyutl -verify -pubin -inkey release-key.pem -rawin -in message -sigfile signature
sed -n 3p install.sh.sig   # comment cuilo <version> install.sh
CUILO_REQUIRE_SIGNATURE=1 sh install.sh
```

OpenSSL imprime `Signature Verified Successfully`. Los binarios de Windows y macOS todavía no tienen firma de código con Authenticode ni notarización de Apple.
:::

Consulta [Instalación](/es-mx/install/).

## Variables de entorno

cuilo lee sus [variables de entorno](/es-mx/reference/environment/) del entorno en el que se inicia, nunca de los archivos del proyecto que lee. Las controla quien inicia cuilo, y pesan: `CUILO_CONFIG_DIR`, por ejemplo, elige la configuración de usuario, con tus llaves de confianza, tus credenciales y tus respuestas sobre confianza. La configuración MCP de un agente puede definirlas para `cuilo mcp`, por ejemplo con un bloque `env`, y un proyecto puede traer una configuración así, como `.mcp.json`. Esa configuración también elige el comando y el `PATH`, así que merece la misma confianza que el programa que ejecuta: deja que tu cliente inicie solo servidores MCP en los que confíes.

## Anotaciones de las herramientas MCP

Cada herramienta MCP trae anotaciones que le dicen al cliente qué hace. Las herramientas de solo lectura tienen `readOnlyHint: true`. `apply_plan` y `undo` escriben en el proyecto, y `verify_plan` ejecuta código del pack, así que las tres tienen `readOnlyHint: false` y `destructiveHint: true`. `verify_plan` no cambia nada en el proyecto, pero se marca así para que los clientes te pregunten antes de ejecutarla. `add_pack` y `plan_update` tienen `openWorldHint: true` porque pueden descargar packs.

Las anotaciones y las instrucciones del servidor guían a los agentes y a los clientes. No pueden detener a un agente que las ignora, así que deja activadas las solicitudes de aprobación de tu cliente. Consulta [Conecta un agente por MCP](/es-mx/agents/mcp/).

## Reporta una vulnerabilidad

Reporta las vulnerabilidades en privado con el formulario de avisos de seguridad de GitHub: [github.com/TuentyFaiv/cuilo/security/advisories/new](https://github.com/TuentyFaiv/cuilo/security/advisories/new). No abras un issue público. Incluye la versión de cuilo (`cuilo --version`), tu sistema operativo y los pasos o el pack que muestran el problema.
