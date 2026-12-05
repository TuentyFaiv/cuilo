---

title: Team policies
description: Limit which packs a project accepts and what they may change with a cuilo.policy.toml that CODEOWNERS protects, and build on an org-wide policy pinned by its hash.
---

A team policy sets limits that every plan in a project must keep, whoever runs cuilo: you, a teammate, CI or an AI agent. It says which packs the project accepts, by source, signer and license, and the most those packs may do, such as which paths they write or whether they add packages. It lives in `cuilo.policy.toml` at the project root, apart from `cuilo.json`, so a code owner can protect it.

A plan that breaks a rule is blocked. cuilo still shows the plan and every rule it breaks, and nothing applies it: no flag overrides a policy.

## The policy file

Every rule is optional. A rule you leave out allows anything.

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

The [policy reference](/reference/policy/) lists every field. Point editors at its schema to get completion while you write the file.

## What each rule blocks

### Sources

`packs.sources` lists where packs may come from. Each entry is one of these:

| Entry                                                                                | Allows                                                                     |
| ------------------------------------------------------------------------------------ | -------------------------------------------------------------------------- |
| `official:`, `path:`, `gh:`, `git:`, `https://`, `registry:`                         | every source of that kind                                                  |
| `@acme`                                                                              | every pack loaded through the namespace `@acme` of the project's `sources` |
| `registry:@acme`                                                                     | every registry item of the namespace `@acme` of the project's `registry`   |
| a source with `*`, such as `gh:acme/*`, `https://packs.acme.dev/*`, `path:./packs/*` | sources that match, where `*` stands for any text                          |
| a source without `*`, such as `official:ui` or `gh:acme/packs@v1.2.0`                | that source only                                                           |

A pack from a namespace such as `@acme/ui` also passes when what the namespace points to passes, so `gh:acme/*` allows `@acme/ui` while `cuilo.json` points `@acme` at `gh:acme/packs@*`. If someone points it elsewhere, the pack is blocked.

Owners and hosts must be written out: `gh:acme*` and `https://*.acme.dev/*` are refused, since `*` could stand for `acme-evil`. A `*` never stands for a `..` segment, so `path:./packs/*` never reaches outside `packs`. Folders compare as written plainly: `path:./packs/../../x` is `path:../x`.

cuilo downloads nothing from a source the list leaves out. That holds for `cuilo pack add`, `--from` and the packs a pack [requires](/packs/write-a-pack/#packs-that-build-on-other-packs). Folders, official packs and packs already in the cache load without a download, and then the plan blocks them.

### Signers

`packs.signers` lists key ids, the 64 hex digits `cuilo pack keygen` prints. Every pack except the official ones must carry a valid signature by one of them. cuilo checks signatures by these keys even when your [user config](/reference/user-config/#signing) does not trust them, and still refuses revoked keys. See [Sign a pack](/packs/signing/).

### Licenses

`packs.licenses` lists the SPDX license identifiers a pack's `license` in `pack.toml` may use. cuilo reads the whole SPDX expression:

| A pack's `license`               | With `licenses = ["MIT", "Apache-2.0"]`                                 |
| -------------------------------- | ----------------------------------------------------------------------- |
| `MIT`                            | allowed                                                                 |
| `MIT OR GPL-3.0-only`            | allowed: one side is enough                                             |
| `MIT AND GPL-3.0-only`           | blocked: both sides must be allowed                                     |
| `Apache-2.0 WITH LLVM-exception` | blocked: list `"Apache-2.0 WITH LLVM-exception"` to allow the exception |
| none, or `MIT/Apache-2.0`        | blocked: no license, or not an SPDX expression                          |

Identifiers come from the SPDX license list, written as the list writes them; deprecated ones such as `GPL-2.0` are refused. `LicenseRef-…` names match exactly.

### Ceilings

The `[permissions]` table caps what any pack may do, whatever its own `permissions` declare or you grant it:

| Field          | Blocks                                                                                    |
| -------------- | ----------------------------------------------------------------------------------------- |
| `write`        | a file created, changed or deleted outside these globs                                    |
| `patches`      | with `false`, a patch to a file the project already has, wiring steps included            |
| `dependencies` | with `false`, any package a piece adds; packages the project already declares don't count |
| `migrations`   | with `false`, an update that runs a pack's migrations; `--no-migrate` skips them          |

### Banned packages

Each `[[banned]]` entry names a package by ecosystem (`npm`, `cargo`, `pypi`, `go`, `pub`, `rubygems` or `packagist`) and name. Names compare as the registry does: crate names ignore case and `-` versus `_`, Python names follow PEP 503, and npm, pub and Packagist names ignore case. A Go module also bans the packages inside it, so `github.com/evil/x` bans `github.com/evil/x/sub`, which `go get` adds by adding that module.

A piece's package name and version must follow the syntax of their registry, or the pack doesn't load, so the package a ban checks is the one the package manager adds. See [packages the code imports](/packs/write-a-pack/#packages-the-code-imports).

With `version`, a range in Cargo's syntax such as `<4.17.21`, only those versions are banned. A piece is blocked when the versions its requirement allows include one of them, so `^4.17.0` is blocked by `<4.17.21` and `^4.17.21` is not. When cuilo cannot read a requirement, such as npm's `latest` or any Packagist requirement, it blocks the piece rather than guess.

## When a plan breaks a rule

The plan shows what it would change and every rule it breaks, each with the rule and the policy that set it:

```text
add ui/atom
  create  src/ui/atoms/button/button.svelte
  create  src/ui/atoms/button/index.ts
Blocked by the team policy:
  pack `ui` comes from `official:ui`, which `packs.sources` in `cuilo.policy.toml` does not allow
Nothing was changed: the team policy in cuilo.policy.toml blocks this plan, and no flag overrides it.
```

- The exit code is `3`, with `--dry-run` too, so CI can check a plan against the policy.
- `--yes`, `--force`, `--review` and `--verify` change nothing: cuilo stops before it asks, reviews or runs a check.
- With `--json`, the plan's `violations` list each one with its `rule`, `policy`, `pack`, `path` and `message`, next to `"error"`.
- Over MCP and RPC, `plan_add`, `plan_update`, `plan_adopt` and the other plans return the same `violations`. `apply_plan` and `verify_plan` refuse the plan.
- `cuilo pack add` and MCP's `add_pack` refuse a pack whose source, signature or license the policy blocks, with exit code `3`.
- If `cuilo.policy.toml` changes between planning and applying, the apply stops: plan again.

The policy applies to `cuilo add`, `cuilo adopt` and `cuilo update`, to the pack a plan comes from and every pack it requires, and to `cuilo pack add`. `cuilo pack capture` writes your own files into a pack folder, so it is not blocked, but its plan notes what the policy would block once you add pieces from that pack, such as a missing `license`.

A policy file that cuilo cannot read stops every plan with an error that names the file and the line. So does an org policy it cannot get.

## Org policies

A project's policy can build on one org-wide policy, by its HTTPS URL and its SHA-256:

```toml
schema_version = 1
extends = { url = "https://policies.acme.dev/cuilo.policy.toml", sha256 = "9f2c…" }

[permissions]
write = ["src/ui/**"]
```

The org policy is a `cuilo.policy.toml` of its own, without `extends`. Get its hash with `shasum -a 256 cuilo.policy.toml`.

### Pinning and the cache

- cuilo downloads the org policy once and keeps it in the `policies` folder of its cache (`CUILO_CACHE_DIR`), by its hash. Later runs read that copy and never reach the network while the pin stays the same, offline too.
- A download whose hash is not the pinned one is refused and not kept. When the org publishes a new version, update `sha256` in `extends`; until then, cuilo keeps refusing it.
- Each read checks the cached copy's hash again. A changed copy is downloaded again, or refused when cuilo cannot download it.
- Without a cached copy and without the network, every plan stops with the download error. Run any planning command once online, such as `cuilo add <piece> --dry-run`, or put the file in the cache as `policies/<sha256>.toml`.
- `cuilo mcp --read-only` downloads nothing, so it uses only the cached copy and says so when there is none.
- The download uses the same HTTPS client as packs: HTTPS only, the operating system's certificates, at most 5 redirects, all to HTTPS, and files up to 1 MB. The `[auth."<host>"]` token in your user config goes to the policy's host, so a private host works.

### How the two combine

Each policy is checked on its own, the org's first. A plan must pass every rule of both, so the project's policy can only add rules and narrow lists:

| Rule                                                                        | When both set it                    |
| --------------------------------------------------------------------------- | ----------------------------------- |
| `packs.sources`, `packs.signers`, `packs.licenses`, `permissions.write`     | a pack or path must pass both lists |
| `permissions.patches`, `permissions.dependencies`, `permissions.migrations` | `false` in either wins              |
| `packs.reviewed_only`, `packs.attestations`                                 | `true` in either wins               |
| `banned`                                                                    | both lists of bans apply            |

Each violation names the policy that set its rule, the org's by its URL, such as ``which `packs.sources` in the org policy `https://policies.acme.dev/cuilo.policy.toml` does not allow``.

### A project policy cannot loosen the org's

When the project's policy tries to loosen a rule of the org's, cuilo refuses the project's policy instead of ignoring the entry. The error names each entry, its rule and the org policy. It stops every plan, `cuilo pack add`, `cuilo pack capture` and the MCP and RPC tools, with exit code `1`, as a policy cuilo cannot read does:

```text
error: `cuilo.policy.toml` sets `permissions.patches = true`, but the org policy `https://policies.acme.dev/cuilo.policy.toml` sets it to false; a project policy can only tighten the org's rules
```

An entry is refused when nothing it allows can pass the org's rule:

| In `cuilo.policy.toml`                                                | Refused when the org policy                                                                                              |
| --------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------ |
| `permissions.patches`, `.dependencies` or `.migrations` set to `true` | sets it to `false`                                                                                                       |
| `packs.reviewed_only = false` or `packs.attestations = false`         | sets it to `true`                                                                                                        |
| a key id in `packs.signers`                                           | lists `packs.signers` without that key id                                                                                |
| a license in `packs.licenses`                                         | lists `packs.licenses` without that license and exception: `Apache-2.0` is not `Apache-2.0 WITH LLVM-exception`          |
| a glob in `permissions.write`                                         | lists only globs that match none of its paths, such as `docs/**` under `["src/**"]`                                      |
| a kind or source in `packs.sources`, such as `git:` or `gh:other/*`   | lists no entry that matches one of its sources and no namespace that points to one, such as `["official:", "gh:acme/*"]` |
| a namespace in `packs.sources`, such as `@vendor`                     | neither lists it nor allows where `cuilo.json` points it, such as `"@vendor": "gh:vendor/packs@*"` under `["gh:acme/*"]` |

An entry that overlaps the org's rule stays, and only what both allow passes:

- `gh:` under `["gh:acme/*"]` lets only `gh:acme/…` through, and `**/*.ts` under `["src/**"]` only the TypeScript files in `src`.
- A namespace entry is judged by where `cuilo.json` points it when cuilo reads the policies. A namespace that `cuilo.json` does not map could point anywhere, so an entry that could pass through it stays, and each pack is checked against both policies.
- `banned` only adds bans, so it never loosens anything.

## Protect the policy

No pack, piece or patch can write `cuilo.policy.toml`, in any folder and any letter case, whatever its permissions declare. The same goes for the project config, `cuilo.json` and `cuilo.toml`, because a policy trusts the namespaces it maps: no pack can point `@acme` somewhere else. Both hold in every project, with or without a policy. People change these files through review. Make the review required with a [CODEOWNERS](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/customizing-your-repository/about-code-owners) file and branch protection:

```text
/cuilo.policy.toml  @acme/security
/cuilo.json         @acme/security
```

Protect `cuilo.json` too when `packs.sources` lists a namespace such as `@acme`: the namespace entry trusts whatever `cuilo.json` points `@acme` at, and a person can still change that. An entry with the namespace's target, such as `gh:acme/*`, holds whatever `cuilo.json` says.

A policy guides cuilo; it does not sandbox anyone. Someone who can push to the repository without review can change the policy, and nothing stops them from writing files by hand.

## Reviewed packs only

```toml
schema_version = 1

[packs]
reviewed_only = true
```

With `packs.reviewed_only = true`, every pack except official ones must be one the [community directory](/packs/directory/#tiers) lists as **Reviewed**, signed by the key its listing pins. A pack the directory lists as Signed, not reviewed, or does not list at all, is blocked, whatever its source: a folder, a `gh:` tag or a tarball URL too. `cuilo pack add acme/acme-ui --tier signed` is refused before anything downloads.

```text
pack `beta-forms` is not a Reviewed pack of the pack directory, and `packs.reviewed_only` in `cuilo.policy.toml` allows only those
```

cuilo reads the directory's index once an hour and keeps it in its cache. When it cannot download it and has no copy from the last week, it blocks every pack but official ones, and says why:

```text
cuilo could not read the pack directory (…), so it cannot tell whether pack `acme-ui` is Reviewed, as `packs.reviewed_only` in `cuilo.policy.toml` requires
```

A pack the directory stops listing as Reviewed, because it was removed or got a new key, is blocked from the next plan on, including updates of the pieces you already have from it.

## Attested packs only

```toml
schema_version = 1

[packs]
attestations = true
```

With `packs.attestations = true`, every pack except official ones must come from a release tarball of a GitHub repository, with a GitHub attestation from that repository: a tarball URL of a GitHub release, a `gh:` source or a namespace written with `@*`, which then load the release tarball of their tag, or a directory pack whose listing points to GitHub releases. Before it reads a tarball, cuilo checks it with `gh attestation verify`, so everyone who works on the project needs the [GitHub CLI](https://cli.github.com), signed in. A folder, a `git:` source, a registry item or a tarball elsewhere is refused before anything downloads, in every command and in the MCP and RPC tools:

```text
`path:./packs/mine` is not a release of a GitHub repository, so it has no GitHub attestation, and `packs.attestations` in `cuilo.policy.toml` requires one for every pack but official ones; load the pack from the tarball that `cuilo pack publish` uploads to its repository's release, e.g. `https://github.com/<owner>/<repo>/releases/download/<tag>/<name>-<version>.tar.gz`, or from a `gh:` source
```

Every plan also checks the rule, so a pack that reached the project without an attestation cuilo verified is blocked there, and `cuilo pack capture` notes it for the pack it writes:

```text
pack `acme-ui` has no GitHub attestation that cuilo verified, and `packs.attestations` in `cuilo.policy.toml` requires one for every pack but official ones; load it from a release tarball of its GitHub repository, attested by that repository's workflow
```

cuilo keeps each release tarball in its cache, so a pinned pack loads without a download, but `gh` verifies it again every time, so everyone still needs `gh`. See [Require GitHub attestations](/packs/signing/#require-github-attestations) for what cuilo checks and what `cuilo.lock` records. A project policy can't turn the rule off under an org policy that sets it.
