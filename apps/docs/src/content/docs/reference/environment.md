---

title: Environment variables
description: Every environment variable cuilo and its install scripts read, and what each one changes.
---

cuilo reads few environment variables. Anything that sends credentials or runs programs is set in your [user config](/reference/user-config/), which names variables instead of holding secrets.

cuilo reads these from the environment it starts in, never from project files it reads, such as `cuilo.json`. Whoever starts cuilo sets them: your shell, a CI job, or an agent's [MCP config](/agents/mcp/#the-servers-environment), which a project can carry as `.mcp.json`. That config also chooses the command and `PATH`, so run only MCP servers you trust.

## cuilo

| Variable                          | What it does                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| --------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `CUILO_CONFIG_DIR`                | The folder for your user config, `config.toml`, and `trusted-projects.toml`, the projects you answered the trust question for.                                                                                                                                                                                                                                                                                                                                                         |
| `CUILO_CACHE_DIR`                 | The folder for downloaded packs (`packs/`), the copies `--verify` checks (`verify/`), what the last update check found (`update.json`), and, for each [list of revoked signing keys](/packs/signing/#revoke-a-key), the newest one that verified, with when cuilo checked and downloaded it (`revoked-keys-<hash>.json`, beside a `.lock` file). It must be a full path: cuilo refuses a relative one, which would put the cache inside whatever folder it runs in, such as a project. |
| `CUILO_UPDATES`                   | `auto`, `notify` or `off`, in place of `updates` in your user config: what cuilo does about new releases. See [automatic updates](/install/#automatic-updates). Any letter case works, and empty counts as unset. cuilo ignores any other value, so the config applies, and warns about it at most once a day.                                                                                                                                                                         |
| `CUILO_DIRECTORY_URL`             | Read the pack directory's index from this `https://` URL, or from this file, by its full path, instead of the community directory's. For mirrors and tests. See [List a pack in the directory](/packs/directory/).                                                                                                                                                                                                                                                                     |
| `CUILO_REVOCATIONS_URL`           | Also read a [list of revoked signing keys](/packs/signing/#revoke-a-key) from this `https://` URL, or from this file, by its full path, with its signature at the same place with `.sig` added, and refuse the keys it revokes too. It adds to `https://dl.cuilo.dev/revoked-keys.txt`, which cuilo still downloads, so it can only add revoked keys, never remove the official list's. For mirrors, teams and tests.                                                                  |
| `CUILO_REVOCATIONS_KEY`           | The key id, 64 hex digits, of the key that signs the list `CUILO_REVOCATIONS_URL` names, instead of the cuilo release key; without `CUILO_REVOCATIONS_URL`, it changes nothing. A list the release key signs must not go back from the one built into cuilo. cuilo keeps a copy of each list by its key and place, so one never stands in for another.                                                                                                                                 |
| `CUILO_KEY_PASSWORD`              | The password of the signing key for `cuilo pack keygen` and `cuilo pack build --sign`, which ask for it in a terminal and read it only from here without one. There is no flag for it. See [Publish a pack](/packs/publish/#make-a-signing-key).                                                                                                                                                                                                                                       |
| `CI`                              | When set to a value that is not empty, cuilo never looks for new releases and prints no update notices.                                                                                                                                                                                                                                                                                                                                                                                |
| `NO_COLOR`                        | Turns colors off. Set to any value, even an empty one. Colors are also off when output is not a terminal, and with `--json`.                                                                                                                                                                                                                                                                                                                                                           |
| `LC_ALL`, `LC_MESSAGES`, `LANG`   | Your language for the next steps of plans, which a piece can translate. The first one set and not empty wins, so `es_MX.UTF-8` gives `es-mx`. A Spanish setting without a translation of its own, such as `es` or `es_AR`, gets the piece's Mexican Spanish one; `C`, `POSIX` and languages a piece doesn't translate give English. The rest of cuilo's output is in English.                                                                                                          |
| The variable in `auth.<host>.env` | The token cuilo sends when it downloads a pack from that host, e.g. `GITHUB_TOKEN`. Unset or empty sends no token; a token with spaces or control characters is an error.                                                                                                                                                                                                                                                                                                              |
| `GIT_SSH_COMMAND`, `GIT_SSH`      | When either is set, or git has `core.sshCommand`, cuilo leaves SSH to it for `git:` sources. Otherwise it runs `ssh -o BatchMode=yes -o ConnectTimeout=30`.                                                                                                                                                                                                                                                                                                                            |
| `PATH`                            | Where cuilo finds `git`, `ast-grep`, `gh` for [attestations](/packs/signing/#require-github-attestations), package managers, the checks `--verify` runs, and formatters from your system, such as rustfmt, gofmt, and Ruff or Black without a `.venv`. On Windows, cuilo also reads `PATHEXT` to find shims such as `npm.cmd`.                                                                                                                                                         |

An empty `CUILO_CONFIG_DIR` or `CUILO_CACHE_DIR` counts as unset. Without them, cuilo uses the system's folders:

| Folder | macOS                                            | Linux                                            | Windows                |
| ------ | ------------------------------------------------ | ------------------------------------------------ | ---------------------- |
| Config | `$XDG_CONFIG_HOME/cuilo`, else `~/.config/cuilo` | `$XDG_CONFIG_HOME/cuilo`, else `~/.config/cuilo` | `%APPDATA%\cuilo`      |
| Cache  | `~/Library/Caches/cuilo`                         | `$XDG_CACHE_HOME/cuilo`, else `~/.cache/cuilo`   | `%LOCALAPPDATA%\cuilo` |

`~` is `$HOME`. So cuilo also reads `HOME`, `XDG_CONFIG_HOME`, `XDG_CACHE_HOME`, `APPDATA` and `LOCALAPPDATA`. For the cache, cuilo ignores a relative `XDG_CACHE_HOME`, `HOME` or `LOCALAPPDATA`, so it never keeps its cache in the folder it runs in.

:::caution
`--verify` needs a cache folder that only you can open, with no folder above it that every user can write to. A cache in `/tmp` is refused. If yours is shared, set `CUILO_CACHE_DIR` to a folder of your own and run `chmod 700` on it.
:::

### Proxies and certificates

cuilo's HTTPS client and certificate loader read these, for pack downloads, `cuilo upgrade` and update checks:

| Variable                                                            | What it does                                                                                     |
| ------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------ |
| `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY`, or the same in lower case | An HTTP proxy for downloads. The first valid one, in that order, is used.                        |
| `NO_PROXY`, `no_proxy`                                              | Hosts that skip the proxy.                                                                       |
| `SSL_CERT_FILE`, `SSL_CERT_DIR`                                     | PEM certificates to trust. When either is set, cuilo trusts only these, instead of the system's. |

### Set for the programs cuilo runs

- The checks `--verify` runs get `CI=1` and a `CARGO_TARGET_DIR` inside the cuilo cache.
- `git` for `git:` sources runs with `GIT_TERMINAL_PROMPT=0`, an empty `GIT_ASKPASS` and `SSH_ASKPASS_REQUIRE=never`, so it never prompts.
- `gh`, which checks [attestations](/packs/signing/#require-github-attestations), gets only the minimal environment of your [own tools](/security/#your-own-tools) plus `GH_TOKEN`, `GITHUB_TOKEN`, `GH_CONFIG_DIR` and `DBUS_SESSION_BUS_ADDRESS`, and runs with `GH_PROMPT_DISABLED=1`, `GH_NO_UPDATE_NOTIFIER=1` and `NO_COLOR=1`.

## Install scripts

`install.sh` (macOS and Linux) and `install.ps1` (Windows) read:

| Variable                    | What it does                                                                                                                                                                                                                             |
| --------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `CUILO_VERSION`             | The version to install, e.g. `2.0.0`; a leading `v` is dropped. An argument to `install.sh` or `-Version` for `install.ps1` takes its place. Default: the newest stable release, or the newest pre-release while there is no stable one. |
| `CUILO_INSTALL`             | The install folder. cuilo goes into its `bin` folder. Default: `~/.cuilo`, or `~\.cuilo` on Windows.                                                                                                                                     |
| `CUILO_REQUIRE_SIGNATURE=1` | Refuse to install unless OpenSSL 3.5 or later checks the binary's ML-DSA-87 signature. Without it, the scripts check the SHA-256, and also the signature when they find such an OpenSSL.                                                 |
| `CUILO_OPENSSL`             | The OpenSSL that checks the signature, 3.5 or later. Default: `openssl` on `PATH` when it can, else Homebrew's `openssl@3`, or Git for Windows' own on Windows. macOS's own `openssl` is LibreSSL, which can't.                          |
| `CUILO_NO_MODIFY_PATH=1`    | `install.ps1` only: leave your user `Path` alone. By default it adds the `bin` folder.                                                                                                                                                   |

`install.sh` also reads `HOME` for the default folder and `PATH` to tell you whether to add the `bin` folder to it. `install.ps1` reads `PROCESSOR_ARCHITEW6432` or `PROCESSOR_ARCHITECTURE` to pick the build. See [install](/install/).
