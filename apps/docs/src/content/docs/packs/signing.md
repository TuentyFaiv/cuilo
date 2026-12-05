---

title: Sign a pack
description: Sign packs with post-quantum ML-DSA-87 keys, trust and revoke keys by their key id, require GitHub attestations, and see how cuilo.lock holds later versions to the same key and repository.
---

A pack can carry a signature in `pack.sig` at its root. cuilo signs with ML-DSA-87 (NIST FIPS 204), a post-quantum signature algorithm. The signature covers one line of text with the pack's name, version and digest, so it proves who published exactly these files. Official packs ship inside cuilo and need no signature.

`cuilo pack keygen` and `cuilo pack build --sign` make the key and the signature for you, beside the tarball they build; see [Publish a pack](/packs/publish/). The steps below sign a pack you publish as a git tag, with `cuilo pack sign`.

## Sign a pack

1. Create a key pair once:

   ```sh
   cuilo pack keygen
   ```

   It writes the secret key, `pack.key`, and the public key, `pack.pub`, into the `keys` folder of your cuilo config folder, never into a pack, and prints the key id, 64 hex digits. See [Make a signing key](/packs/publish/#make-a-signing-key).

2. Sign the pack, in the pack folder, then commit `pack.sig` and tag that commit:

   ```sh
   cuilo pack sign
   ```

   ```text
   Signed acme-ui 0.1.1 with the key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364
     signature  pack.sig
     digest     sha256:78bc34d94a9b0207331fe92275cbfa9895eaf5d88425e6bb961af16ccc3a27e6  (what cuilo.lock pins)

   Commit `pack.sig` and tag that commit; a `gh:` or `git:` source of the tag loads it signed.
   ```

   It checks the pack as `cuilo pack build` does, and signs with the key `pack keygen` made; `--key` names another, by its file or name. The signature covers the line `cuilo pack <name> <version> <digest>`, not the files' bytes. The digest is the SHA-256 of every file in the folder except the entries at its root whose names start with `.`, such as `.github/` and `.gitignore`, the `dist` folder and `pack.sig`, which is what a `gh:` or `git:` source of the tag and the release tarball hold.

3. Add the key id to `signing.keys` in your user config, as shown in [trust keys](#trust-keys), push the tag and load the pack from it to check it:

   ```sh
   cuilo pack add gh:acme/acme-ui@v0.1.1
   ```

   ```text
   Loaded acme-ui 0.1.1 from gh:acme/acme-ui@v0.1.1 (signed by key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364)
   ```

A folder on your machine loads with every file but `.git` and `.DS_Store`, so `pack.sig` matches it only when the folder holds nothing a tag leaves out, such as `.gitignore` or `dist`; `cuilo pack sign` names what it holds, and you can [try the tarball](/packs/publish/#try-the-tarball) instead.

Sign the same files you publish: build from a clean checkout of the commit you tag, without untracked files in the pack folder. After you publish, `cuilo pack add <source>` should report your key.

:::caution
A signature names the pack's version and digest. After you change a file or the version, run `cuilo pack sign` again. An old signature fails with `the signature by key … does not match its files`.
:::

## Signatures beside a tarball

A `.tar.gz` or `.tgz` source can carry its signature in a file of its own, its name with `.sig` added: `acme-ui-0.1.0.tar.gz.sig` beside a tarball on your machine, or the tarball's URL with `.sig` added to its path for an HTTPS tarball, which cuilo downloads with the same credentials. It signs the same line as `pack.sig`, which wins when the archive has one. A file there that is not a cuilo signature, such as a server's error page, counts as no signature. `cuilo pack build --sign` writes this file.

## The signature file

A signature file is four lines of text, about 9.7 KB:

```text
cuilo signature 1
key ml-dsa-87:LlZKXBta27a814pq5Lwv15jIwxbJ…
comment cuilo pack acme-ui 0.1.1 sha256:78bc34d94a9b0207331fe92275cbfa9895eaf5d88425e6bb961af16ccc3a27e6
signature /lI6LMwnmd01z6BR+/DIoqzBVxsUoaUY…
```

- `key` is the public key that made the signature. cuilo computes its key id, checks that you trust that id and that it is not revoked, and only then checks the signature.
- `comment` is one line that the signature covers too. For a pack it is `cuilo pack <name> <version> <digest>`, the digest that `cuilo.lock` pins, so a signature can't be moved to another pack, another version or other files.
- `signature` is the ML-DSA-87 signature, in base64, of the first three lines, each with its line break, followed by the signed file. A pack's signature signs no file after them, since its comment holds the digest.

## Trust keys

Signatures are checked against keys in your [user config](/reference/user-config/#signing), `config.toml` in your cuilo config folder. Projects cannot add keys.

```toml
[signing]
require = true  # refuse unsigned packs and packs signed by keys you have not trusted
keys = { acme = "9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364" }  # key ids, by a name you choose
revoked = ["0a9854e7098d4399d04e78a939b38ba1bc445457935a72fe57e054ad0cac1c7b"]  # key ids refused even when the signature is valid
```

You trust a key by its key id, never by its public key: the SHA-256 of the one line in its `.pub` file, without the line break, in 64 hex digits, as `cuilo pack keygen` and `cuilo pack build --sign` print it. Letter case does not matter. Each signature carries its public key, and cuilo computes the id from it. Anything else, such as a key or a 16-digit key id from cuilo 2.0.0-alpha.2 or earlier, is refused:

```text
error: `signing.keys.acme` is `1C507A396C8260A0`, not a key id: the 64 hex digits `cuilo pack keygen` prints
```

What happens to a pack from any source other than cuilo itself:

| The pack                                       | `require = false` (default) | `require = true` |
| ---------------------------------------------- | --------------------------- | ---------------- |
| Has no `pack.sig`                              | Loads, unsigned             | Refused          |
| Is signed by a key not in `signing.keys`       | Loads, unsigned             | Refused          |
| Is signed by a trusted key, and it matches     | Loads, signed               | Loads, signed    |
| Is signed by a trusted key, and does not match | Refused                     | Refused          |
| Is signed by a revoked key                     | Refused                     | Refused          |
| Has a `pack.sig` that is not a cuilo signature | Refused                     | Refused          |

A pack from a [namespace written with `@*`](/packs/sources/#namespace) is refused in the first two rows even with `require = false`, because cuilo picks among that repository's tags.

`cuilo pack add` says which case applies, e.g. `(signed by key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364)` or `(not signed by a trusted key)`. The refusals read:

```text
error: pack `acme-ui` is not signed, and your user config requires signed packs
error: pack `acme-ui`: signed by key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364, which you have not trusted; add it to `signing.keys` in your user config
error: pack `acme-ui`: the signature by key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364 does not match its files
error: pack `acme-ui`: signed by key 9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364, which is revoked
```

## What the lockfile records

When you apply a plan from a signed pack, `cuilo.lock` records the key id of the key that signed it. A key id is the SHA-256 of the whole public key, so it names exactly one key:

```toml
[[pack]]
name = "acme-ui"
version = "0.1.1"
source = "gh:acme/acme-ui@v0.1.1"
digest = "sha256:78bc34d94a9b0207331fe92275cbfa9895eaf5d88425e6bb961af16ccc3a27e6"
signer = "9e8ac644550e5835eb4e92c32ac31829b84c7181ceac788485c76b001b4fa364"
```

From then on, `cuilo add`, `cuilo adopt` and `cuilo update` accept that pack only when the same key signed it. A later version signed by another key is refused, even if you trust both keys, and so is a version without a trusted signature:

```text
error: pack `acme-ui` was signed by the key 9e8ac644…, but this version is signed by the key 82a7be40…
error: pack `acme-ui` was signed by the key 9e8ac644…, but this version is not signed by a trusted key
```

A pack pinned without a signer can move to a signed version. See the [lockfile reference](/reference/lockfile/).

## Revoke a key

Add its key id to `signing.revoked` in your user config. Letter case does not matter. cuilo then refuses every pack signed by that key, even when you trust it and the signature is valid.

cuilo also refuses every key the cuilo project revokes, from two lists:

- **The built-in list.** Each build carries the list as it was when the build was made, and always applies it, offline too.
- **The published list.** The first time a command loads a signed pack that is not official, cuilo downloads `https://dl.cuilo.dev/revoked-keys.txt` and its signature, `revoked-keys.txt.sig`, at most once a day. It keeps the newest list that verifies in its cache folder, with when it downloaded it, and applies it as well.

A downloaded list counts only when the cuilo release key, the key that signs every release's `SHA256SUMS`, signs it with the signed comment `cuilo revoked-keys <serial> <YYYY-MM-DD>`: its serial and the day it was signed, in UTC, written exactly so. Lists go by serial, then by that day. A downloaded list replaces cuilo's copy only when it is not older than the copy and still revokes every key the copy revokes. It must not go back from the built-in list either, so even with no copy, an older list is refused. So no one who can serve files in place of `dl.cuilo.dev`, or write to cuilo's cache folder, can take a revocation back with an older signed list. cuilo ignores any other download, keeps its copy and warns:

```text
warning: the list of revoked signing keys downloaded from https://dl.cuilo.dev/revoked-keys.txt does not verify with the cuilo release key (its signature does not match it), so cuilo ignored it and keeps checking packs against its copy, serial 3, downloaded 2 days ago, and the list built into it
warning: the list of revoked signing keys downloaded from https://dl.cuilo.dev/revoked-keys.txt has serial 2, lower than serial 3 that cuilo already has, so cuilo ignored it: an older list could take back a revocation
warning: the list of revoked signing keys downloaded from https://dl.cuilo.dev/revoked-keys.txt has serial 1, lower than serial 2 of the list built into cuilo, so cuilo ignored it: an older list could take back a revocation
warning: the list of revoked signing keys downloaded from https://dl.cuilo.dev/revoked-keys.txt, serial 4, leaves out 0a9854e7098d4399d04e78a939b38ba1bc445457935a72fe57e054ad0cac1c7b that serial 3 revokes, so cuilo ignored it: a revoked key stays revoked
warning: the list of revoked signing keys downloaded from https://dl.cuilo.dev/revoked-keys.txt, serial 3, was signed on 2026-11-01, before cuilo's copy of that serial, signed on 2026-11-28, so cuilo ignored it and keeps checking packs against its copy
```

When cuilo can't download the list, offline for instance, it keeps checking packs against its copy and the built-in list, and your work goes on. Once its copy is more than a week old, every command that checks a signed pack warns:

```text
warning: cuilo last downloaded the list of revoked signing keys from https://dl.cuilo.dev/revoked-keys.txt 8 days ago and could not refresh it since (the last try: …), so a key revoked after that still verifies; it checks packs against that copy and the list built into it
```

Without any copy, the warning says `cuilo has not downloaded the list of revoked signing keys from … since it first tried, 8 days ago`.

The cuilo project signs the list again with every release, even when no key changed. So when the newest list cuilo has was signed more than 90 days ago, its host may be serving an old copy, however often cuilo downloads it, and cuilo warns:

```text
warning: the newest list of revoked signing keys cuilo has from https://dl.cuilo.dev/revoked-keys.txt, serial 3, was signed on 2026-08-01, 119 days ago, so a key revoked since then may still verify: a list kept up to date is signed again sooner, so its host may be serving an old copy
```

The cache file holds when cuilo last checked and downloaded the list. When it says a time later than now, because the clock went back or someone changed the file, cuilo counts its copy as stale, checks for a new list at once and warns:

```text
warning: `/Users/you/Library/Caches/cuilo/revoked-keys-ffe33f07674b03d6.json` says cuilo checked the list of revoked signing keys from https://dl.cuilo.dev/revoked-keys.txt later than now, so cuilo counts its copy as stale and checks for a new one: the clock went back, or someone changed that file
```

Two cuilo commands that refresh the list at the same time never put an older one back: each keeps the newer of its own and the one the other wrote. `cuilo mcp --read-only` reads only the cached copy. In `cuilo mcp` and `cuilo rpc`, these warnings come with the response as its `notes`, instead of on stderr, so the agent can tell you.

[`CUILO_REVOCATIONS_URL` and `CUILO_REVOCATIONS_KEY`](/reference/environment/) add another list, such as a mirror's or your team's, signed by the key whose key id `CUILO_REVOCATIONS_KEY` holds, else by the cuilo release key. cuilo downloads it and keeps it apart, beside the official one, which it still downloads: the other list can only add revoked keys, never remove the official list's. cuilo reads both from the environment it starts in, never from project files it reads. Whoever starts cuilo sets them, an agent's [MCP config](/agents/mcp/#the-servers-environment) included, and that config also chooses the command, so run only MCP servers you trust.

The list is plain text. `#` starts a comment, the first other line is `serial <N>`, a whole number above 0 without leading zeros, and every other line is a key id, 64 hex digits:

```text
# Keys the cuilo project revokes.
serial 3
0a9854e7098d4399d04e78a939b38ba1bc445457935a72fe57e054ad0cac1c7b # leaked
```

## Require GitHub attestations

A signature shows who published a pack. A [GitHub attestation](https://cli.github.com/manual/gh_attestation_verify) shows where its release tarball was built: by a GitHub Actions workflow of the pack's own repository. The workflow that [`cuilo pack ci`](/packs/publish/) adds attests the tarball that `cuilo pack publish` uploads, `<name>-<version>.tar.gz`, with `actions/attest-build-provenance`.

Require attestations in any of three ways:

- pass `--require-attestation` to `cuilo add`, `cuilo adopt`, `cuilo update` or `cuilo pack add`;
- set `attestations = true` under `[signing]` in your [user config](/reference/user-config/#signingattestations), for every command and the MCP and RPC servers;
- set `packs.attestations = true` in a [team policy](/guides/team-policies/#attested-packs-only), for everyone who works on the project.

Then every pack except official ones must come from a release tarball on GitHub:

| Source                                                                                     | What cuilo loads                                                                      |
| ------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------- |
| a tarball URL of a GitHub release, `https://github.com/<owner>/<repo>/releases/download/…` | that tarball                                                                          |
| a [directory](/packs/directory/) pack                                                      | the release tarball the directory lists, when that is on GitHub                       |
| `gh:<owner>/<repo>@<tag>`                                                                  | the one pack tarball of that tag's GitHub release, instead of GitHub's source archive |
| `gh:<owner>/<repo>/packs/<name>@<tag>`                                                     | `<name>-<version>.tar.gz` from that tag's release, which must hold the pack `<name>`  |
| `@acme/ui@v1.2.0` from a [namespace written with `@*`](/packs/sources/#namespace)          | `ui-1.2.0.tar.gz` from the release `v1.2.0` of the namespace's repository             |
| `@acme/ui` from a namespace pinned to one tag, such as `gh:acme/packs@ui/v1.2.0`           | `ui-1.2.0.tar.gz` from that release, else its one pack tarball, whatever its name     |

A `gh:` source in any other folder is refused, since a release has a tarball for each pack, not for each folder; load the pack from its release tarball's URL instead.

Before it reads the tarball, cuilo checks it with the GitHub CLI, signed in:

```sh
gh attestation verify <tarball> --repo <owner>/<repo> --source-ref refs/tags/<tag> --hostname github.com --format json
```

It takes the pack only when `gh` verifies an attestation from that repository, made on the release's tag by any of its workflows, whose subject is the tarball's SHA-256, and whose certificate names the repository as its source. A folder, a `git:` source, a registry item or a tarball elsewhere is refused before anything downloads, and so is every release tarball when `gh` is missing:

```text
error: `path:./packs/mine` is not a release of a GitHub repository, so it has no GitHub attestation, and `--require-attestation` requires one for every pack but official ones; load the pack from the tarball that `cuilo pack publish` uploads to its repository's release, e.g. `https://github.com/<owner>/<repo>/releases/download/<tag>/<name>-<version>.tar.gz`, or from a `gh:` source
error: `--require-attestation` requires a GitHub attestation of `https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz`, which cuilo checks with the GitHub CLI, but `gh` is not on PATH; install it from https://cli.github.com and sign in with `gh auth login`
error: `https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz` has no GitHub attestation from `acme/packs` that verifies, and `--require-attestation` requires one; `gh attestation verify` says: … The release must be built and attested in `acme/packs` with `actions/attest-build-provenance`, as the workflow of `cuilo pack ci` does, and `gh` must be signed in (`gh auth status`)
error: no GitHub attestation from `acme/packs` names the SHA-256 … of `https://github.com/acme/packs/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz`, and `--require-attestation` requires one: the tarball was changed after it was attested, or never attested
```

Official packs ship inside cuilo and need no attestation. `gh` runs as cuilo's [other tools](/security/#your-own-tools) do: found on `PATH` outside the project, from cuilo's cache folder, with a minimal environment.

### Attestations in the lockfile

`cuilo.lock` records the repository whose attestation cuilo verified, as `attested = "acme/packs"` beside `digest` and `signer`. From then on, that pack is held to it, as to its signer: the pinned version loads again only from its attested release tarball, with or without `--require-attestation`, and `cuilo update` takes a later version only with an attestation from the same repository:

```text
error: pack `acme-ui` was attested by the GitHub repository `acme/packs`, but this version is attested by `other/packs`
```

cuilo keeps the release tarball in its cache, by the pack's digest, and `gh` verifies it again every time the pack loads where an attestation is required, as for every version `cuilo.lock` records as attested. Nothing in the cache counts as verified on its own, so everyone who loads an attested pack needs `gh`, signed in, teammates and CI too; the kept tarball only spares the download. A pack loaded where no attestation is required doesn't count as attested, even when cuilo verified its tarball before, so `cuilo.lock` records `attested` only for packs loaded with one.

A `gh:` source, or a namespace written with `@*`, pinned while attestations were not required was pinned from GitHub's source archive of the tag. cuilo leaves out of it what `cuilo pack build` leaves out of the release tarball, the entries at the pack's root whose names start with `.` and its `dist` folder, so it keeps its pin once attestations are required when the release tarball was built from that tag. When the files differ, it no longer matches `cuilo.lock`: remove its pieces with `cuilo remove --pack <name>` and add them again.
