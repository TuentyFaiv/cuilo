---

title: Firma un pack
description: Firma packs con llaves poscuánticas ML-DSA-87, confía en llaves y revócalas por su id de llave, exige atestaciones de GitHub, y mira cómo cuilo.lock ata las versiones posteriores a la misma llave y el mismo repositorio.
---

Un pack puede llevar una firma en `pack.sig`, en su raíz. cuilo firma con ML-DSA-87 (NIST FIPS 204), un algoritmo de firma poscuántico. La firma cubre una línea de texto con el nombre, la versión y el digest del pack, así que demuestra quién publicó exactamente estos archivos. Los packs oficiales vienen dentro de cuilo y no necesitan firma.

`cuilo pack keygen` y `cuilo pack build --sign` crean la llave y la firma por ti, junto al tarball que construyen; consulta [Publica un pack](/es-mx/packs/publish/). Los pasos de abajo firman, con `cuilo pack sign`, un pack que publicas como tag de git.

## Firma un pack

1. Crea un par de llaves una sola vez:

   ```sh
   cuilo pack keygen
   ```

   Escribe la llave secreta, `pack.key`, y la pública, `pack.pub`, en la carpeta `keys` de tu carpeta de configuración de cuilo, nunca dentro de un pack, e imprime el id de llave, de 64 dígitos hexadecimales. Consulta [Crea una llave de firma](/es-mx/packs/publish/#crea-una-llave-de-firma).

2. Firma el pack, en la carpeta del pack, y luego haz commit de `pack.sig` y ponle un tag a ese commit:

   ```sh
   cuilo pack sign
   ```

   ```text
   Signed acme-ui 0.1.1 with the key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364
     signature  pack.sig
     digest     sha256:78bc34d94a9b0207331fe92275cbfa9895eaf5d88425e6bb961af16ccc3a27e6  (what cuilo.lock pins)

   Commit `pack.sig` and tag that commit; a `gh:` or `git:` source of the tag loads it signed.
   ```

   Revisa el pack como lo hace `cuilo pack build` y firma con la llave que creó `pack keygen`; `--key` nombra otra, por su archivo o su nombre. La firma cubre la línea `cuilo pack <name> <version> <digest>`, no los bytes de los archivos. El digest es el SHA-256 de todos los archivos de la carpeta excepto las entradas de su raíz cuyo nombre empieza con `.`, como `.github/` y `.gitignore`, la carpeta `dist` y `pack.sig`, que es lo que contienen un origen `gh:` o `git:` del tag y el tarball de la versión.

3. Agrega el id de llave a `signing.keys` en tu configuración de usuario, como se muestra en [llaves de confianza](#llaves-de-confianza), sube el tag y carga el pack desde él para comprobarlo:

   ```sh
   cuilo pack add gh:acme/acme-ui@v0.1.1
   ```

   ```text
   Loaded acme-ui 0.1.1 from gh:acme/acme-ui@v0.1.1 (signed by key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364)
   ```

Una carpeta en tu máquina carga con todos sus archivos excepto `.git` y `.DS_Store`, así que `pack.sig` solo coincide con ella cuando la carpeta no tiene nada de lo que un tag deja fuera, como `.gitignore` o `dist`; `cuilo pack sign` nombra lo que tiene, y también puedes [probar el tarball](/es-mx/packs/publish/#prueba-el-tarball).

Firma los mismos archivos que publicas: construye desde un checkout limpio del commit al que le pones el tag, sin archivos sin seguimiento en la carpeta del pack. Después de publicar, `cuilo pack add <source>` debería mostrar tu llave.

:::caution
Una firma nombra la versión y el digest del pack. Después de cambiar un archivo o la versión, vuelve a correr `cuilo pack sign`. Una firma vieja falla con `the signature by key … does not match its files`.
:::

## Firmas junto a un tarball

Un origen `.tar.gz` o `.tgz` puede llevar su firma en un archivo aparte, con su nombre más `.sig`: `acme-ui-0.1.0.tar.gz.sig` junto a un tarball en tu máquina, o la URL del tarball con `.sig` agregado a su ruta para un tarball por HTTPS, que cuilo descarga con las mismas credenciales. Firma la misma línea que `pack.sig`, que gana cuando el archivo comprimido trae uno. Un archivo ahí que no es una firma de cuilo, como la página de error de un servidor, cuenta como sin firma. `cuilo pack build --sign` escribe este archivo.

## El archivo de firma

Un archivo de firma tiene cuatro líneas de texto, de unos 9.7 KB:

```text
cuilo signature 1
key ml-dsa-87:LlZKXBta27a814pq5Lwv15jIwxbJ…
comment cuilo pack acme-ui 0.1.1 sha256:78bc34d94a9b0207331fe92275cbfa9895eaf5d88425e6bb961af16ccc3a27e6
signature /lI6LMwnmd01z6BR+/DIoqzBVxsUoaUY…
```

- `key` es la llave pública que hizo la firma. cuilo calcula su id de llave, revisa que confíes en ese id y que no esté revocado, y solo entonces revisa la firma.
- `comment` es una línea que la firma también cubre. Para un pack es `cuilo pack <name> <version> <digest>`, el digest que fija `cuilo.lock`, así que una firma no se puede mover a otro pack, a otra versión ni a otros archivos.
- `signature` es la firma ML-DSA-87, en base64, de las primeras tres líneas, cada una con su salto de línea, seguidas del archivo firmado. La firma de un pack no firma ningún archivo después de ellas, porque su comentario ya lleva el digest.

## Llaves de confianza

Las firmas se comparan con las llaves de tu [configuración de usuario](/es-mx/reference/user-config/#signing), `config.toml` en tu carpeta de configuración de cuilo. Los proyectos no pueden agregar llaves.

```toml
[signing]
require = true  # refuse unsigned packs and packs signed by keys you have not trusted
keys = { acme = "9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364" }  # key ids, by a name you choose
revoked = ["0a9854e7098d4399d04e78a939b38ba1bc445457935a72fe57e054ad0cac1c7b"]  # key ids refused even when the signature is valid
```

Confías en una llave por su id de llave, nunca por su llave pública: el SHA-256 de la única línea de su archivo `.pub`, sin el salto de línea, en 64 dígitos hexadecimales, como lo imprimen `cuilo pack keygen` y `cuilo pack build --sign`. No importan las mayúsculas o minúsculas. Cada firma lleva su llave pública, y cuilo calcula el id a partir de ella. Cualquier otra cosa, como una llave o un id de llave de 16 dígitos de cuilo 2.0.0-alpha.2 o anterior, se rechaza:

```text
error: `signing.keys.acme` is `1C507A396C8260A0`, not a key id: the 64 hex digits `cuilo pack keygen` prints
```

Qué pasa con un pack de cualquier origen que no sea el propio cuilo:

| El pack                                                  | `require = false` (por defecto) | `require = true`   |
| -------------------------------------------------------- | ------------------------------- | ------------------ |
| No tiene `pack.sig`                                      | Carga como no firmado           | Se rechaza         |
| Está firmado por una llave que no está en `signing.keys` | Carga como no firmado           | Se rechaza         |
| Está firmado por una llave de confianza y coincide       | Carga como firmado              | Carga como firmado |
| Está firmado por una llave de confianza y no coincide    | Se rechaza                      | Se rechaza         |
| Está firmado por una llave revocada                      | Se rechaza                      | Se rechaza         |
| Tiene un `pack.sig` que no es una firma de cuilo         | Se rechaza                      | Se rechaza         |

Un pack de un [espacio de nombres escrito con `@*`](/es-mx/packs/sources/#espacio-de-nombres) se rechaza en las dos primeras filas aunque `require = false`, porque cuilo elige entre los tags de ese repositorio.

`cuilo pack add` indica qué caso aplica, por ejemplo `(signed by key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364)` o `(not signed by a trusted key)`. Los rechazos dicen:

```text
error: pack `acme-ui` is not signed, and your user config requires signed packs
error: pack `acme-ui`: signed by key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364, which you have not trusted; add it to `signing.keys` in your user config
error: pack `acme-ui`: the signature by key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364 does not match its files
error: pack `acme-ui`: signed by key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364, which is revoked
```

## Qué registra el lockfile

Cuando aplicas un plan de un pack firmado, `cuilo.lock` registra el id de la llave que lo firmó. Un id de llave es el SHA-256 de la llave pública completa, así que nombra exactamente una llave:

```toml
[[pack]]
name = "acme-ui"
version = "0.1.1"
source = "gh:acme/acme-ui@v0.1.1"
digest = "sha256:78bc34d94a9b0207331fe92275cbfa9895eaf5d88425e6bb961af16ccc3a27e6"
signer = "9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364"
```

A partir de ahí, `cuilo add`, `cuilo adopt` y `cuilo update` solo aceptan ese pack cuando lo firmó la misma llave. Una versión posterior firmada por otra llave se rechaza, aunque confíes en las dos, y lo mismo pasa con una versión que no tiene una firma de confianza:

```text
error: pack `acme-ui` was signed by the key 9e8ac644…, but this version is signed by the key 82a7be40…
error: pack `acme-ui` was signed by the key 9e8ac644…, but this version is not signed by a trusted key
```

Un pack fijado sin firmante sí puede pasar a una versión firmada. Consulta la [referencia del lockfile](/es-mx/reference/lockfile/).

## Revoca una llave

Agrega su id de llave a `signing.revoked` en tu configuración de usuario. No importan las mayúsculas o minúsculas. Desde ese momento, cuilo rechaza todos los packs firmados con esa llave, aunque confíes en ella y la firma sea válida.

cuilo también rechaza todas las llaves que revoca el proyecto cuilo, de dos listas:

- **La lista integrada.** Cada build trae la lista tal como estaba cuando se hizo, y siempre la aplica, también sin conexión.
- **La lista publicada.** La primera vez que un comando carga un pack firmado que no es oficial, cuilo descarga `https://dl.cuilo.dev/revoked-keys.txt` y su firma, `revoked-keys.txt.sig`, como mucho una vez al día. Guarda en su carpeta de caché la lista más reciente que se verifica, con cuándo la descargó, y también la aplica.

Una lista descargada solo cuenta si la firma la llave de las versiones de cuilo, la que firma el `SHA256SUMS` de cada versión, con el comentario firmado `cuilo revoked-keys <serial> <AAAA-MM-DD>`: su número de serie y el día en que se firmó, en UTC, escritos justo así. Las listas se ordenan por número de serie y luego por ese día. Una lista descargada reemplaza la copia de cuilo solo si no es anterior a la copia y sigue revocando todas las llaves que revoca la copia. Tampoco puede retroceder respecto a la lista integrada, así que una lista anterior se rechaza incluso sin copia. Así, nadie que pueda servir archivos en lugar de `dl.cuilo.dev`, o escribir en la carpeta de caché de cuilo, puede deshacer una revocación con una lista firmada anterior. cuilo ignora cualquier otra descarga, conserva su copia y advierte:

```text
warning: the list of revoked signing keys downloaded from https://dl.cuilo.dev/revoked-keys.txt does not verify with the cuilo release key (its signature does not match it), so cuilo ignored it and keeps checking packs against its copy, serial 3, downloaded 2 days ago, and the list built into it
warning: the list of revoked signing keys downloaded from https://dl.cuilo.dev/revoked-keys.txt has serial 2, lower than serial 3 that cuilo already has, so cuilo ignored it: an older list could take back a revocation
warning: the list of revoked signing keys downloaded from https://dl.cuilo.dev/revoked-keys.txt has serial 1, lower than serial 2 of the list built into cuilo, so cuilo ignored it: an older list could take back a revocation
warning: the list of revoked signing keys downloaded from https://dl.cuilo.dev/revoked-keys.txt, serial 4, leaves out 0a9854e7098d4399d04e78a939b38ba1bc445457935a72fe57e054ad0cac1c7b that serial 3 revokes, so cuilo ignored it: a revoked key stays revoked
warning: the list of revoked signing keys downloaded from https://dl.cuilo.dev/revoked-keys.txt, serial 3, was signed on 2026-11-01, before cuilo's copy of that serial, signed on 2026-11-28, so cuilo ignored it and keeps checking packs against its copy
```

Cuando cuilo no puede descargar la lista, por ejemplo sin conexión, sigue revisando los packs con su copia y la lista integrada, y tu trabajo sigue. Cuando su copia tiene más de una semana, cada comando que revisa un pack firmado advierte:

```text
warning: cuilo last downloaded the list of revoked signing keys from https://dl.cuilo.dev/revoked-keys.txt 8 days ago and could not refresh it since (the last try: …), so a key revoked after that still verifies; it checks packs against that copy and the list built into it
```

Sin ninguna copia, la advertencia dice `cuilo has not downloaded the list of revoked signing keys from … since it first tried, 8 days ago`.

El proyecto cuilo vuelve a firmar la lista con cada versión, aunque no cambie ninguna llave. Así que, cuando la lista más reciente que tiene cuilo se firmó hace más de 90 días, puede que su host esté sirviendo una copia vieja, por más seguido que cuilo la descargue, y cuilo advierte:

```text
warning: the newest list of revoked signing keys cuilo has from https://dl.cuilo.dev/revoked-keys.txt, serial 3, was signed on 2026-08-01, 119 days ago, so a key revoked since then may still verify: a list kept up to date is signed again sooner, so its host may be serving an old copy
```

El archivo de caché guarda cuándo cuilo revisó y descargó la lista por última vez. Cuando dice una hora posterior a la actual, porque el reloj se atrasó o alguien cambió el archivo, cuilo considera vieja su copia, busca una lista nueva de inmediato y advierte:

```text
warning: `/Users/you/Library/Caches/cuilo/revoked-keys-ffe33f07674b03d6.json` says cuilo checked the list of revoked signing keys from https://dl.cuilo.dev/revoked-keys.txt later than now, so cuilo counts its copy as stale and checks for a new one: the clock went back, or someone changed that file
```

Dos comandos de cuilo que actualizan la lista al mismo tiempo nunca devuelven una anterior: cada uno conserva la más reciente entre la suya y la que escribió el otro. `cuilo mcp --read-only` solo lee la copia en caché. En `cuilo mcp` y `cuilo rpc`, estas advertencias llegan con la respuesta como sus `notes`, en lugar de en stderr, para que el agente te las cuente.

[`CUILO_REVOCATIONS_URL` y `CUILO_REVOCATIONS_KEY`](/es-mx/reference/environment/) agregan otra lista, como la de un espejo o la de tu equipo, firmada con la llave cuyo id de llave tiene `CUILO_REVOCATIONS_KEY`, o si no, con la llave de las versiones de cuilo. cuilo la descarga y la guarda aparte, junto a la oficial, que sigue descargando: la otra lista solo puede agregar llaves revocadas, nunca quitar las de la oficial. cuilo lee ambas del entorno en el que se inicia, nunca de los archivos del proyecto que lee. Las define quien inicia cuilo, incluida la [configuración MCP](/es-mx/agents/mcp/#el-entorno-del-servidor) de un agente, y esa configuración también elige el comando, así que solo ejecuta servidores MCP en los que confíes.

La lista es texto plano. `#` empieza un comentario, la primera otra línea es `serial <N>`, un número entero mayor que 0 sin ceros a la izquierda, y cada una de las demás es un id de llave, de 64 dígitos hexadecimales:

```text
# Keys the cuilo project revokes.
serial 3
0a9854e7098d4399d04e78a939b38ba1bc445457935a72fe57e054ad0cac1c7b # leaked
```

## Exige atestaciones de GitHub

Una firma muestra quién publicó un pack. Una [atestación de GitHub](https://cli.github.com/manual/gh_attestation_verify) muestra dónde se construyó el tarball de su versión: en un workflow de GitHub Actions del propio repositorio del pack. El workflow que agrega [`cuilo pack ci`](/es-mx/packs/publish/) atestigua el tarball que sube `cuilo pack publish`, `<name>-<version>.tar.gz`, con `actions/attest-build-provenance`.

Exige atestaciones de cualquiera de estas tres formas:

- pasa `--require-attestation` a `cuilo add`, `cuilo adopt`, `cuilo update` o `cuilo pack add`;
- define `attestations = true` bajo `[signing]` en tu [configuración de usuario](/es-mx/reference/user-config/#signingattestations), para todos los comandos y los servidores de MCP y RPC;
- define `packs.attestations = true` en una [política del equipo](/es-mx/guides/team-policies/#solo-packs-con-atestación), para todos los que trabajan en el proyecto.

Entonces todo pack que no sea oficial debe venir de un tarball de una versión en GitHub:

| Fuente                                                                                                  | Qué carga cuilo                                                                                                |
| ------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| una URL de un tarball de una versión de GitHub, `https://github.com/<owner>/<repo>/releases/download/…` | ese tarball                                                                                                    |
| un pack del [directorio](/es-mx/packs/directory/)                                                       | el tarball de la versión que lista el directorio, cuando está en GitHub                                        |
| `gh:<owner>/<repo>@<tag>`                                                                               | el único tarball de pack de la versión de GitHub de ese tag, en lugar del archivo del código que genera GitHub |
| `gh:<owner>/<repo>/packs/<name>@<tag>`                                                                  | `<name>-<version>.tar.gz` de la versión de ese tag, que debe tener el pack `<name>`                            |
| `@acme/ui@v1.2.0` de un [espacio de nombres escrito con `@*`](/es-mx/packs/sources/#espacio-de-nombres) | `ui-1.2.0.tar.gz` de la versión `v1.2.0` del repositorio del espacio de nombres                                |
| `@acme/ui` de un espacio de nombres fijado a un tag, como `gh:acme/packs@ui/v1.2.0`                     | `ui-1.2.0.tar.gz` de esa versión, si no su único tarball de pack, se llame como se llame                       |

Una fuente `gh:` en cualquier otra carpeta se rechaza, porque una versión tiene un tarball por pack, no por carpeta; carga el pack desde la URL del tarball de su versión.

Antes de leer el tarball, cuilo lo comprueba con la CLI de GitHub, con la sesión iniciada:

```sh
gh attestation verify <tarball> --repo <owner>/<repo> --source-ref refs/tags/<tag> --hostname github.com --format json
```

Acepta el pack solo cuando `gh` verifica una atestación de ese repositorio, hecha en el tag de la versión por cualquiera de sus workflows, cuyo sujeto es el SHA-256 del tarball y cuyo certificado nombra el repositorio como su origen. Una carpeta, una fuente `git:`, un elemento de registro o un tarball en otro lugar se rechaza antes de descargar nada, y lo mismo pasa con todo tarball de una versión cuando falta `gh`:

```text
error: `path:./packs/mine` is not a release of a GitHub repository, so it has no GitHub attestation, and `--require-attestation` requires one for every pack but official ones; load the pack from the tarball that `cuilo pack publish` uploads to its repository's release, e.g. `https://github.com/<owner>/<repo>/releases/download/<tag>/<name>-<version>.tar.gz`, or from a `gh:` source
error: `--require-attestation` requires a GitHub attestation of `https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz`, which cuilo checks with the GitHub CLI, but `gh` is not on PATH; install it from https://cli.github.com and sign in with `gh auth login`
error: `https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz` has no GitHub attestation from `acme/packs` that verifies, and `--require-attestation` requires one; `gh attestation verify` says: … The release must be built and attested in `acme/packs` with `actions/attest-build-provenance`, as the workflow of `cuilo pack ci` does, and `gh` must be signed in (`gh auth status`)
error: no GitHub attestation from `acme/packs` names the SHA-256 … of `https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz`, and `--require-attestation` requires one: the tarball was changed after it was attested, or never attested
```

Los packs oficiales vienen dentro de cuilo y no necesitan atestación. `gh` corre como tus [demás herramientas](/es-mx/security/#tus-propias-herramientas): lo encuentra en el `PATH` fuera del proyecto, desde la carpeta de caché de cuilo, con un entorno mínimo.

### Las atestaciones en el lockfile

`cuilo.lock` registra el repositorio cuya atestación verificó cuilo, como `attested = "acme/packs"` junto a `digest` y `signer`. A partir de ahí, ese pack queda atado a él, como a su firmante: la versión fijada vuelve a cargar solo desde el tarball atestiguado de su versión, con o sin `--require-attestation`, y `cuilo update` acepta una versión posterior solo con una atestación del mismo repositorio:

```text
error: pack `acme-ui` was attested by the GitHub repository `acme/packs`, but this version is attested by `other/packs`
```

cuilo guarda el tarball de la versión en su caché, por el digest del pack, y `gh` lo verifica otra vez cada vez que el pack carga cuando se exige una atestación, como pasa con toda versión que `cuilo.lock` registra como atestiguada. Nada en la caché cuenta como verificado por sí solo, así que todos los que cargan un pack atestiguado necesitan `gh`, con la sesión iniciada, también tu equipo y CI; el tarball guardado solo ahorra la descarga. Un pack que carga cuando no se exige atestación no cuenta como atestiguado, aunque cuilo haya verificado antes su tarball, así que `cuilo.lock` registra `attested` solo para los packs que cargaron con una.

Una fuente `gh:`, o un espacio de nombres escrito con `@*`, fijada cuando no se exigían atestaciones quedó fijada desde el archivo del código del tag que genera GitHub. cuilo deja fuera de él lo que `cuilo pack build` deja fuera del tarball de la versión, las entradas de la raíz del pack cuyo nombre empieza con `.` y su carpeta `dist`, así que conserva lo fijado cuando se exigen atestaciones si el tarball de la versión se construyó desde ese tag. Cuando los archivos no son los mismos, ya no coincide con `cuilo.lock`: quita sus piezas con `cuilo remove --pack <name>` y vuelve a agregarlas.
