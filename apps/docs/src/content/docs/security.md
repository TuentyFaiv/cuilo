---

title: Security
description: How cuilo limits what packs, projects and agents can do, what it checks before it writes or runs anything, and how to report a vulnerability.
---

cuilo runs code and writes files on your behalf, with packs written by other people. This page describes what it checks, what it never does, and where its limits are.

## Plan first

Every command that changes the project builds a plan first. Nothing is written until you apply it.

- Templates cannot read files or the environment, or run code.
- Formatters run while planning, on each file's text through stdin, so nothing is written before you apply.
- `--dry-run` shows the plan and stops. At a terminal, cuilo asks before it applies unless you pass `--yes`. With `--no-input` or `--json` and no `--yes`, nothing is applied and the exit code is `2`.
- An apply is one transaction, journaled in `.cuilo/history`. If a file changed after the plan was made, the apply stops and nothing is written; plan again.
- Only one cuilo process changes a project at a time. It holds `.cuilo/busy` while it works.
- cuilo never writes through symlinks, and never reads project files through them. The one exception is [import style detection](/guides/stack-detection/#relative-imports-in-generated-code): to read `tsconfig.json` files and the `package.json` files that resolve their `extends`, cuilo follows symlinks and Windows junctions, such as the ones pnpm makes in `node_modules`, but only while every link stays inside the project. cuilo follows these links itself, one folder at a time, and never looks at a path outside the project, so a link cannot make it touch another folder or a network share. Paths cannot leave the project: absolute paths, `..` segments and backslashes are refused. cuilo reads and writes only regular files, never FIFOs, sockets or devices.

Agents get the same rule over MCP: only `apply_plan` writes a plan. See [Connect an agent over MCP](/agents/mcp/).

## What a pack may write

A pack declares the paths it may write as globs in `permissions.write` in its `pack.toml`. A plan that writes anywhere else is rejected, with exit code `3`. A pack that lists packages for the project to install also needs `permissions.dependencies = true`. See the [pack manifest](/reference/pack-manifest/).

Some paths no pack may write, even when it declares them:

- `.git`, the project's Git folder
- `.cuilo`, cuilo's own state
- `cuilo.lock`, the lockfile
- `cuilo.policy.toml`, the [team policy](/guides/team-policies/), in any folder
- `cuilo.json` and `cuilo.toml`, the project config, in any folder, since team policies trust the namespaces it maps

A [registry item](/packs/registry-items/#environment-variables) also cannot place a file at `.env`, `.env.local`, `.envrc` or any other env file but the four example files its `envVars` go into, in any folder and any letter case; cuilo refuses the item.

These stay forbidden in any letter case, such as `.GIT/config` or `Cuilo.LOCK`, also with letters a disk folds into ASCII ones, such as `cuilo.jſon`, which macOS opens as `cuilo.json`, or a dotted `İ`. They also stay forbidden under another name the disk gives the same entry, such as a Windows short name like `GIT~1` or a hard link to the lockfile or to a `cuilo.json` in any folder.

## Risky paths

Some files run as code, change how the project builds, or steer AI agents. Every plan flags a change to one of them with the reason, in any letter case. The flag does not block the plan. It asks you to read that change closely.

| Path                                                                     | Why the plan flags it                    |
| ------------------------------------------------------------------------ | ---------------------------------------- |
| `**/package.json`                                                        | package scripts run on install           |
| `**/.npmrc`                                                              | changes how packages install             |
| `**/*.config.js`, `**/*.config.ts`, `**/*.config.mjs`, `**/*.config.cjs` | build config runs as code                |
| `**/build.rs`                                                            | Cargo build scripts run as code          |
| `**/Cargo.toml`                                                          | changes Rust dependencies and build      |
| `**/pyproject.toml`                                                      | changes Python dependencies and build    |
| `**/Makefile`                                                            | build recipes run as code                |
| `**/Dockerfile`                                                          | container build runs as code             |
| `.github/**`                                                             | CI workflows run with repository secrets |
| `.gitlab-ci.yml`                                                         | CI pipelines run with repository secrets |
| `.husky/**`                                                              | git hooks run on commit                  |
| `.vscode/**`                                                             | editor tasks and settings can run code   |
| `.idea/**`                                                               | editor settings can run code             |
| `.claude/**`, `.cursor/**`, `.codex/**`                                  | AI agent configuration                   |
| `**/AGENTS.md`, `**/CLAUDE.md`                                           | AI agent instructions                    |
| `**/.env*`                                                               | may hold secrets                         |

In `--json` output and over MCP, each flagged change carries this reason in its `risk` field.

## `--verify` and the private copy

`--verify` applies the plan to a throwaway copy of the project and runs the project's own checks there. The [verify guide](/guides/verify/) covers which checks run.

The checks run with the plan's files in place, so code from the pack, such as a `build.rs` or a test, runs as you. That is why:

- cuilo prints the plan first and starts the checks only after you agree, or with `--yes`. This holds with `--dry-run` too. Without a terminal and without `--yes`, nothing runs and the exit code is `2`.
- `--verify` needs a project you trust, since the checks are the project's own code.
- Over MCP, `verify_plan` is marked as not read-only, so clients that honor annotations ask you first.

The copy is kept private:

- Copies live in the `verify` folder of your cuilo cache. On Unix, each copy can be opened only by you.
- cuilo refuses a cache folder that other users can open, and one inside a folder every user can write to, such as `/tmp`. The checks' tools, such as Cargo, read config files from the folders above them. Set `CUILO_CACHE_DIR` to a folder of your own if you need to.
- Every cuilo command, `cuilo mcp` and `cuilo rpc` refuse a relative `CUILO_CACHE_DIR`, which would put the cache inside the folder cuilo runs in, such as a project, whose files an MCP client's config could point it at.
- The copy leaves out `.git`, `.cuilo`, build output and caches. `node_modules`, `.venv` and `venv` are linked, not copied, so a plan that writes into them is refused.
- Each copy is removed when the verification ends. A copy that an interrupted run left behind is removed by a later verification once it is 24 hours old.

:::caution
The copy is not a sandbox. The checks run as you, with your environment variables and network access. cuilo stops a check after 10 minutes. Use `--verify` only with packs you would let run code on your machine.
:::

## Project trust

Formatters and fixing linters that come from the project, or whose config can run code, run only in projects you trust. That covers ESLint, Biome, Prettier, oxfmt, dprint, Ruff and Black, plus the `--verify` checks and the package managers that `--install` runs, which can run the project's `.pnpmfile.cjs`, `yarnPath`, Gemfile, `setup.py` or composer scripts. rustfmt and gofmt need trust too: they come from your system, but project files can choose which one runs, as `rust-toolchain.toml` does for rustup.

- `cuilo add` asks once per project and remembers your answer.
- `cuilo trust` trusts the project without asking. `cuilo trust --revoke` stops trusting it and remembers that answer. Runs with `--no-input`, `--json` and MCP sessions never ask, so they rely on this command.
- Answers are saved in `trusted-projects.toml` next to your user config, by the project's full path. They live outside the project, so a cloned project cannot trust itself.
- `[tools] trust = "always"` or `"never"` in your [user config](/reference/user-config/) skips the question everywhere.
- The question names only formatters cuilo knows, so it shows no text the project wrote.
- Until you trust a project, plans say which files were not formatted.
- Revoking trust also reaches `cuilo mcp` sessions that are already running: on their next call, they stop running the project's tools.

The [formatters and trust guide](/guides/formatters-and-trust/) has the details.

## Your own tools

ast-grep, which runs a pack's `ast_grep` migrations, the external patchers in your [user config](/reference/user-config/), and the Node or Deno that converts [registry items' TypeScript](/packs/registry-items/#javascript-projects) are programs you choose, not the project's. In any project, trusted or not, cuilo keeps the project from steering them:

- They run in your cuilo cache folder, never in the project. So a one-off runner such as `bunx @ast-grep/cli` or `npx` can't pick up a package from the project's `node_modules`. On macOS and Linux, cuilo refuses a cache folder inside a folder every user can write to, such as `/tmp`, because those runners look for packages in the folders above them.
- cuilo finds the program in an absolute `PATH` folder, or takes the full path you give. A relative path, such as `./node_modules/.bin/ast-grep`, is refused. On `PATH`, cuilo skips every folder and program inside the project, including links that lead into it, so a `node_modules/.bin/ast-grep` that `npx`, `pnpm exec` or direnv put first never runs. Install the tool outside the project, or give its full path in your user config.
- They get only the environment variables that locate programs, your home, temporary and cache folders, your language, proxies and certificates, and the homes of package managers and Node.js version managers. Variables such as `NODE_OPTIONS`, `npm_config_*`, tokens and `CUILO_*` never reach them.
- ast-grep gets an empty config of cuilo's own through `--config`, and the rule as a file. Both sit in a throwaway folder that only you can open, removed when ast-grep finishes. ast-grep never reads a project's `sgconfig.yml`, so the project's `customLanguages` can't load a library and its `utilDirs` can't change what a rule matches. The file to migrate still goes through stdin, and ast-grep never writes to the project.

## Signatures and signer pinning

A pack can be signed with ML-DSA-87 (NIST FIPS 204), a post-quantum signature algorithm, which cuilo makes and checks with aws-lc-rs. The signature covers the one-line comment `cuilo pack <name> <version> <digest>` and lives in `pack.sig` at the pack root, or, for a tarball, in the [`.sig` file beside it](/packs/signing/#signatures-beside-a-tarball). It carries the public key that made it, and cuilo trusts keys by their key id, the SHA-256 of that public key. You choose which keys to trust in the `[signing]` table of your user config:

```toml
[signing]
require = true  # refuse unsigned packs and packs signed by keys you have not trusted
keys = { acme = "9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364" }  # key ids
revoked = ["0a9854e7098d4399d04e78a939b38ba1bc445457935a72fe57e054ad0cac1c7b"]  # key ids refused even when the signature is valid
```

- These are always refused: a `pack.sig` that is not a cuilo signature, a signature by a revoked key, and a signature by a trusted key that does not match the pack's files. Revoked keys come from your `revoked` list, from a list built into cuilo, and from the [list the cuilo project publishes](/packs/signing/#revoke-a-key) at `https://dl.cuilo.dev/revoked-keys.txt`, which cuilo downloads at most once a day when a command loads a signed pack that is not official.
- A published list counts only when the cuilo release key signs it, in `revoked-keys.txt.sig`, with the signed comment `cuilo revoked-keys <serial> <YYYY-MM-DD>`, the day it was signed. cuilo refuses a list that is older than its copy or than the list built into it, by serial and then by that day; that revokes other keys under the same serial; or that leaves out a key either revokes. So replaying an older signed list can't take a revocation back, not even into an empty cache. A download that doesn't verify never replaces the copy, and cuilo warns about it. Offline, the copy and the built-in list still apply, and cuilo warns once the copy is more than a week old.
- Every release signs the list again, so cuilo warns when the newest list it has was signed more than 90 days ago: a host that keeps serving an old copy is noticed. A cache file that says cuilo checked later than now counts as stale, and two cuilo commands refreshing at once never put an older list back.
- `CUILO_REVOCATIONS_URL` and `CUILO_REVOCATIONS_KEY` add another list, kept apart from the official one, which cuilo still downloads; it can only add revoked keys, never remove the official list's. cuilo reads them from the environment it starts in, never from project files it reads, so whoever starts cuilo sets them, an [MCP config](#environment-variables) included. In `cuilo mcp` and `cuilo rpc`, the warnings come with the response as `notes`, so the agent can tell you.
- An unsigned pack, or one signed by a key you have not trusted, loads only when `require` is off. It then counts as unsigned.
- A pack from a [namespace written with `@*`](/packs/sources/#namespace), such as `"@acme": "gh:acme/packs@*"`, must be signed by a key you trust even when `require` is off. cuilo picks the newest version tag there, so without a signature anyone who can push a tag to that repository could choose the code you get. The pack there must also have the name you ask for: `@acme/cards` takes only a pack named `cards`, so a tag cannot hand you another pack, signed by a key you trust for that one. This covers `cuilo pack add`, `cuilo update` and packs that another pack requires through the namespace. A namespace pinned to one tag, such as `gh:acme/packs@v1.2.0`, still takes unsigned packs.
- A key id is the SHA-256 of the whole public key, so two keys can't share one, and a key or key id in another format is refused.
- The lockfile records the key id that verified each pack. A later version signed by another key, or not signed, is refused.
- Official packs ship inside cuilo and need no signature.

See [Sign a pack](/packs/signing/).

## GitHub attestations

With `--require-attestation`, `signing.attestations` in your user config or `packs.attestations` in a team policy, every pack except official ones must come from a release tarball of a GitHub repository with a GitHub attestation from that repository, the one the workflow of `cuilo pack ci` makes. See [Require GitHub attestations](/packs/signing/#require-github-attestations).

- cuilo runs `gh attestation verify <tarball> --repo <owner>/<repo> --source-ref refs/tags/<tag> --hostname github.com --format json` before it reads the tarball, and takes the pack only when an attestation from that repository, made on that tag, names the tarball's SHA-256 and names the repository as its source. The repository and the tag come from the tarball's URL, the `gh:` source or the namespace, never from the pack.
- `gh` runs as your other tools do: found on `PATH` outside the project, from your cuilo cache folder, with the tarball in a throwaway folder that only you can open. Its environment is the minimal one above, plus only `GH_TOKEN`, `GITHUB_TOKEN`, `GH_CONFIG_DIR` and `DBUS_SESSION_BUS_ADDRESS`, which its keyring on Linux needs, and cuilo sets `GH_PROMPT_DISABLED=1` and `GH_NO_UPDATE_NOTIFIER=1`. It is stopped after two minutes.
- A folder, a `git:` source, a registry item and a tarball outside GitHub releases are refused before anything downloads, and every release tarball is refused when `gh` is missing. A tarball whose attestation fails is never cached.
- A `gh:` source in a folder loads the release tarball of the pack that folder names, `packs/<name>`, which must hold the pack `<name>`; any other folder is refused.
- `cuilo.lock` records the attesting repository, and only for a pack loaded where an attestation was required. That version loads again only with its attestation, and later versions need one from the same repository, whatever the flags say. cuilo keeps the release tarball in its cache, but `gh` verifies it again every time the pack loads: nothing in the cache counts as verified, so a cache someone else can write can't make a pack count as attested, and neither can editing `cuilo.lock`. Everyone who loads an attested pack needs `gh`.
- The rule holds in the CLI, the MCP and RPC servers, `cuilo update`, `cuilo adopt`, and the packs a pack requires; every plan checks `packs.attestations` again, and `cuilo pack capture` notes it for the pack it writes.

## Lockfile digests

`cuilo.lock` records each pack's source and the SHA-256 digest of its files. The signature file is not part of the digest. Quantum computers don't meaningfully weaken SHA-256, so digests and key ids stay SHA-256 while signatures are ML-DSA-87. A [registry item](/packs/registry-items/#update-an-item)'s pack is pinned by the items cuilo downloaded instead: cuilo builds it in each project, so its files differ between machines, but every machine gets the same items. A pinned one builds only from cached items that still hash to the pin, or from downloaded ones that do.

- A pinned pack loads from the cache, offline.
- A source that now serves different files for the same pin is refused.
- A pack whose files differ from the pinned ones for the same version is refused.
- A lockfile record loads only the pack and version it names.

Official packs are the exception: they ship with cuilo, so a newer cuilo brings their next version. See the [lockfile reference](/reference/lockfile/).

## Reserved official names

The official pack names, `ui` and `backend`, are reserved. A pack from any other source that uses one of them is refused, so a download cannot stand in for an official pack.

## Team policies

A `cuilo.policy.toml` at the project root sets limits that every plan must keep: where packs come from, who signed them, their licenses, the paths they write, patches, new packages and migrations, and packages no piece may add. See [Team policies](/guides/team-policies/).

- A plan that breaks a rule shows every violation, and nothing applies it. The exit code is `3`, also with `--dry-run`, and no flag overrides a policy. Over MCP, `apply_plan` and `verify_plan` refuse such a plan.
- cuilo downloads nothing from a source that `packs.sources` leaves out, including the packs a pack requires and the tags of a namespace. When the policy can't be read, such as an org policy that can't be reached, cuilo loads none of the packs the lockfile pins, and every command that needs the policy fails with its error.
- The keys whose ids `packs.signers` lists verify signatures even when your user config does not trust them. Revoked keys stay refused.
- A project's policy can extend an org policy pinned by its SHA-256. A download with another hash is refused, and the cached copy's hash is checked on every read. A project policy that tries to loosen one of the org's rules is refused with an error that names it.
- No pack or patch writes `cuilo.policy.toml`, `cuilo.json` or `cuilo.toml`, so no pack can point a namespace the policy trusts somewhere else. Protect them with CODEOWNERS, `cuilo.json` above all when the policy lists a namespace such as `@acme`.

## Community directory

The [community directory](/packs/directory/) lists packs hosted elsewhere; it never hosts their code. Its CI merges a listing pull request on its own only when every check passes, and a person reviews the rest. The directory repository's `SECURITY.md` has the full threat model of its workflows.

- Every version a listing points to must be signed by the key the listing pins, and by no other. A listing's key changes only with the maintainer's review, and a new key drops a Reviewed pack to Signed until it is reviewed again.
- Only the people a listing names as maintainers on the base branch change it without a review; a new listing must come from the GitHub owner of its source, or a public member of that organization, and use that owner as its namespace. Pack names are unique, and the official ones are reserved.
- `<namespace>/<name>` loads the exact tarball the directory verified: its digest is pinned, and its listed key is trusted for that pack alone. Packs that no one reviewed load only with `--tier signed` or, in a terminal, after you agree; scripts, agents and MCP get Reviewed packs only. A team policy with `packs.reviewed_only` blocks every other pack.
- A pack the directory removes, or lists with another key, stops verifying in the projects that added it. The directory is how a listing is revoked.
- cuilo reads the index from `raw.githubusercontent.com` over HTTPS, keeps it for an hour and uses a copy up to a week old when the directory cannot be reached. Each index URL has its own copy, so one read from `CUILO_DIRECTORY_URL` never stands in for the community directory's. cuilo refuses an index whose text could hold markup, and cuilo.dev checks it again before it shows anything. cuilo.dev's copy buttons build commands only from pack and piece names and from examples that are one plain word, so no listing's text reaches your shell.
- The directory's CI never runs code from a pull request with write access: an unprivileged job checks the listings with a release of cuilo whose signature the install script verifies, and only a separate job, started by that check, merges. It first checks with GitHub that the pull request changes nothing but listings, still has the commit that was checked, comes from a branch in its author's own repository or in the directory's, and that `main` is still where the check read it.

## Downloads and credentials

- Downloads use HTTPS only and are checked against the operating system's trusted certificates. A download follows at most 5 redirects, and only to HTTPS.
- The HTTPS client, rustls with aws-lc-rs, prefers the hybrid post-quantum key exchange X25519MLKEM768. Hosts that support it, such as cuilo.dev, dl.cuilo.dev and GitHub's release downloads, agree on it, and others fall back to X25519. The certificates that prove a host's identity are still classical.
- Archives are read in memory and never unpacked onto disk. Only regular files are read, so links inside an archive are skipped. An archive may hold up to 20,000 entries and 64 MB of files.
- Credentials come from your user config, never from the project config, so a cloned project cannot send your tokens elsewhere. The config stores only the name of the environment variable that holds the token.
- A token goes only to its own host, never to a host a download redirects to.
- `git:` sources work over SSH only and run your own `git`. cuilo never prompts (SSH runs in batch mode unless you set your own SSH command), stops git after two minutes and uses `git archive`, so nothing is checked out.

See [Pack sources](/packs/sources/).

## Undo and a planted journal

The journal in `.cuilo/history` is project state, and a cloned project can carry one. `cuilo undo` checks the last entry before it writes anything:

- It refuses an entry that names `.git`, `.cuilo`, `cuilo.lock`, `cuilo.policy.toml`, `cuilo.json` or `cuilo.toml`, in any letter case or under another name for the same entry. cuilo never writes those paths, so it did not record that entry. `--force` does not override this. The error tells you to delete the entry from `.cuilo/history` if you did not create it.
- It refuses when a file holds neither what the transaction left there nor, for an interrupted transaction, what it found. `--force` overrides this, and the edits made since are lost.

See the [history guide](/guides/history/).

## Terminal output

Text from packs, projects and other programs is escaped before cuilo prints it. Control characters other than line feeds and tabs, and the characters that reorder text (U+202A to U+202E and U+2066 to U+2069), are shown as escapes such as `\u{1b}`. A pack or project cannot move the cursor, clear lines or rewrite what your terminal shows. Text that must stay on one line also shows line feeds as `\n`.

## Install integrity

Every channel but cargo installs the same binaries, built and attested by GitHub Actions; `cargo install` builds cuilo from source:

| Channel                       | What checks it                                                          |
| ----------------------------- | ----------------------------------------------------------------------- |
| npm, pnpm, bun, yarn          | Lockfile integrity, npm provenance                                      |
| Install script (macOS, Linux) | SHA-256, and the ML-DSA-87 signature when OpenSSL 3.5 or later is there |
| Install script (Windows)      | SHA-256, and the ML-DSA-87 signature when OpenSSL 3.5 or later is there |
| Homebrew                      | The formula's SHA-256                                                   |
| cargo                         | crates.io checksums                                                     |

- The npm package has no dependencies and runs nothing at install time.
- The install scripts download over HTTPS only and follow no redirects. `install.sh` also requires TLS 1.2 or newer. They check the binary's ML-DSA-87 signature with OpenSSL 3.5 or later: `CUILO_OPENSSL` when set, else `openssl` on `PATH` when it can, else Homebrew's `openssl@3`, or Git for Windows' own on Windows. macOS's own `openssl` is LibreSSL, which can't. Without one, they check the SHA-256 only and say so on their last line; `CUILO_REQUIRE_SIGNATURE=1` makes them refuse to install instead.
- `cuilo upgrade` and automatic updates replace only copies the install script made. They replace the binary only when `SHA256SUMS.sig` is a valid signature of the release's `SHA256SUMS` by the release key built into cuilo, and the binary matches its signed checksum. Automatic updates never move to an older release, and `cuilo upgrade` does only with `--version`.
- For other global installs, `cuilo upgrade` runs the package manager that installed them, as a program with fixed arguments and never through a shell, and that package manager checks the download. It runs nothing for a copy from a one-off runner such as `npx`, or one in a project's `node_modules`. Automatic updates never run a package manager.
- cuilo tells a global install by the folder its binary is in, and folder names can mislead. So before it runs a package manager, it asks that package manager where it installs: `npm root -g`, `pnpm root -g`, `bun pm bin -g`, `yarn global dir` or `brew --cellar`, and for cargo `CARGO_INSTALL_ROOT`, `CARGO_HOME` or `~/.cargo`. A copy outside that folder, such as one in a project folder named `yarn/global`, counts as the project's: `cuilo upgrade` says why and prints the command instead of running it.
- The package manager runs in your cuilo cache folder, or your home folder when there is none, never in the folder you run `cuilo upgrade` from. So a cloned project's config, such as Yarn's `yarnPath`, a Cargo alias or `rust-toolchain.toml`, cannot steer it. On Windows, cuilo starts only a program it finds in an absolute `PATH` folder, never one in the current folder or next to cuilo.
- For a cargo install, `cuilo upgrade` runs `cargo install cuilo --locked --version <version>`, which builds from source and checks crates.io's checksums.
- The daily update check only reads which version is newest, from the download host and from GitHub. `updates = "off"` in your user config, or `CUILO_UPDATES=off`, turns it off.
- Each signature's comment, which the signature covers, names its version and file, `cuilo <version> <file>`, or `cuilo <version>` for `SHA256SUMS`, so a signature cannot be reused for another file or version.
- The file that names the newest release is not signed, so a stable cuilo refuses a pre-release named there. Only `--version` moves a stable copy to a pre-release.
- Whoever controls the download host could still name an older release, so updates stop, or a signed release that is not the newest. So before cuilo moves a copy without `--version`, it checks that file against GitHub's releases of `TuentyFaiv/cuilo`, with no token. The stable channel must name the release GitHub marks as latest. The pre-release channel must name the highest version among GitHub's 10 newest releases that are not drafts. When the two disagree about a newer release, cuilo stays where it is and names both, for example `cuilo stays at 2.0.0: dl.cuilo.dev/latest names 2.1.0, but GitHub's newest stable release is 2.0.5.` While GitHub only has a newer release than the file names, as it does while a release is published, the background check names both only once that has lasted a day.
- When GitHub can't be reached, or refuses because its limit of 60 requests an hour without a token is used up, nothing moves: automatic updates install nothing and print why, and `cuilo upgrade` stops with an error. `cuilo upgrade --version <version>` still works, because you choose the version.
- To see where a binary was built: `gh attestation verify $(command -v cuilo) --repo TuentyFaiv/cuilo`.
- Some checks are out of cuilo's hands and stay classical: GitHub's artifact attestations and npm provenance are Sigstore signatures with ECDSA, signed git tags use classical keys, and Homebrew checks the SHA-256 that the tap's formula pins. Only cuilo's own signatures are post-quantum.

Every release file, the binaries, `SHA256SUMS`, `install.sh` and `install.ps1`, is signed with cuilo's release key, an ML-DSA-87 key, in a file beside it: its name with `.sig` added, such as `install.sh.sig`. The public key is in [`crates/cuilo/release-key.pub`](https://github.com/TuentyFaiv/cuilo/blob/main/crates/cuilo/release-key.pub), cuilo.dev serves it for OpenSSL as [`release-key.pem`](/release-key.pem), and [Install](/install/#what-each-channel-checks) shows its key id.

:::note[The limit]
The checksums come from the same host as the binaries, so on their own they only catch a corrupted download. The signature and the attestation are what show a release came from cuilo's release workflow. The first `curl … | sh` trusts the download host over HTTPS, as rustup, Bun and Deno do. For more, check `install.sh` with its signature and OpenSSL 3.5 or later before you run it, and run it with `CUILO_REQUIRE_SIGNATURE=1`:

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

OpenSSL prints `Signature Verified Successfully`. Windows and macOS binaries are not code-signed with Authenticode or Apple notarization yet.
:::

See [Install](/install/).

## Environment variables

cuilo reads its [environment variables](/reference/environment/) from the environment it starts in, never from project files it reads. Whoever starts cuilo controls them, and they matter: `CUILO_CONFIG_DIR`, for one, picks the user config, with your trusted keys, credentials and trust answers. An agent's MCP config can set them for `cuilo mcp`, for example with an `env` block, and a project can carry such a config, such as `.mcp.json`. That config also chooses the command and `PATH`, so it is as trusted as the program it runs: let your client start only MCP servers you trust.

## MCP tool annotations

Every MCP tool carries annotations that tell the client what it does. Read-only tools have `readOnlyHint: true`. `apply_plan` and `undo` write the project, and `verify_plan` runs code from the pack, so all three have `readOnlyHint: false` and `destructiveHint: true`. `verify_plan` changes nothing in the project, but it is marked this way so clients ask you before it runs. `add_pack` and `plan_update` have `openWorldHint: true` because they can download packs.

Annotations and the server's instructions guide agents and clients. They cannot stop an agent that ignores them, so keep your client's approval prompts on. See [Connect an agent over MCP](/agents/mcp/).

## Report a vulnerability

Report vulnerabilities privately through GitHub's advisory form: [github.com/TuentyFaiv/cuilo/security/advisories/new](https://github.com/TuentyFaiv/cuilo/security/advisories/new). Do not open a public issue. Include the cuilo version (`cuilo --version`), your operating system, and the steps or the pack that shows the problem.
