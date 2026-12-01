# Releasing cuilo

A release starts when a maintainer pushes a `v<version>` tag that matches the Cargo workspace version.
`.github/workflows/release.yml` then:

1. **check**: fails unless the tag equals `cargo xtask version`, and runs `cargo xtask release-check`. That
   check fails while the channels disagree (npm name, download host, release key, target list) or while something
   still blocks a release (no release key, or a reserved `.invalid` download host).
2. **build**: builds `cuilo-<target>[.exe]` for every target in `crates/xtask/src/release.rs` with
   `--profile dist`, and runs each native binary once.
3. **release** (waits for the `release` environment): writes `SHA256SUMS`, attests every binary with GitHub
   artifact attestations, and signs `SHA256SUMS`, every binary and both install scripts with minisign. Each
   signature's trusted comment names the version and file (`cuilo 2.0.0 cuilo-x86_64-pc-windows-msvc.exe`), so
   a signature can't be reused for another file or version. Then it publishes the GitHub Release (a pre-release for
   `-alpha`, `-beta`, …), which is the mirror and the home of the attestations. A stable version below the highest
   stable release already on GitHub, such as a backport, gets `--latest=false`, so it doesn't become GitHub's latest.
4. **cloudflare** (waits for `release`): uploads the version to the R2 bucket under `v<version>/`, never replacing
   a file already there. Then it moves the channels (`latest-pre` for every newer version, `latest` only for
   stable ones) and the root install scripts forward. Last, it installs the release through the public URL with
   `CUILO_REQUIRE_SIGNATURE=1`.
5. **revocations** (waits for `release`): runs `.github/workflows/revocations.yml`, which signs the
   [revocation list](#revoke-a-signing-key) again, dated today, so cuilo can tell a fresh list from a frozen one.
6. **npm**, **crates**, **homebrew** (each waits for `release`): publish the platform packages and then the
   wrapper with provenance, publish the crates, and open a pull request with the new formula on the tap. The formula
   points at the Cloudflare files. All nine npm packages get one dist-tag: `latest`, or `next` for a pre-release once
   npm's `latest` is a stable release (the `0.0.0` placeholders don't count).

## The download host

```text
https://<download host>/
  install.sh, install.ps1 (+ .minisig)    newest scripts; cached 5 minutes
  latest                                  newest stable version; cached 1 minute
  latest-pre                              newest version, pre-releases included
  v2.0.0/                                 one folder per version, never changed
    cuilo-<target>[.exe] (+ .minisig)
    SHA256SUMS, SHA256SUMS.minisig
    install.sh, install.ps1 (+ .minisig)  the scripts as they were for this version
```

`v<version>/install.sh` is `install/install.sh` at the tag, byte for byte, and pack authors' release workflows pin
its SHA-256: each cuilo binary carries the hash of the `install/install.sh` it was built with, and `cuilo pack ci`
writes it into the workflow with the version. Replacing that file would break every workflow pinned to the version.

## JSON Schemas

The docs site publishes the JSON Schemas of cuilo's files for every version, and the reference pages, the
[JSON Schemas](https://cuilo.dev/reference/schemas/) page and `cuilo pack capture`'s `#:schema` lines point at them:

```text
https://cuilo.dev/schemas/
  v2.0.0-alpha.1/                     one folder per version, never changed once released
    config.schema.json, user-config.schema.json, lock.schema.json, pack.schema.json, piece.schema.json,
    policy.schema.json (from 2.0.0-alpha.2)
  latest/                             a copy of the newest released version's folder
```

The site deploys from `main` with only the current tree, so the folders are committed under
`apps/docs/public/schemas/`. `cargo xtask docs` keeps them:

- It writes `schemas/` (which `cargo xtask schema` regenerates from the Rust types) as the folder of the version
  being prepared: the newest section of the English changelog, e.g. `## 2.0.0-alpha.2 (unreleased)`.
- It copies the newest released version's folder to `latest/`.
- It refuses to change the folder of a version whose heading has a release date. To change the schemas after a
  release, add the next version's `(unreleased)` section to both changelogs first.
- It fails when a version in the changelog has no folder. Restore one from its tag, e.g.
  `git show v2.0.0-alpha.1:schemas/pack.schema.json > apps/docs/public/schemas/v2.0.0-alpha.1/pack.schema.json`.

CI runs `cargo xtask docs --check`, which fails when the prepared version's folder or `latest/` is missing or stale.
`cargo xtask release-check` fails while the changelog's newest section is not the workspace version, or while
`apps/docs/public/schemas/v<version>/` differs from `schemas/`. cuilo itself writes
`https://cuilo.dev/schemas/v<its version>/…` (`brand::schema_url`), so a released binary's URLs always exist.

## What protects users

| Threat                                             | What stops it                                                                                                                                                                                                                                                                                                       |
| -------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Someone on the network reads or changes a download | HTTPS only, TLS 1.2 or newer, no redirects: `curl --proto '=https' --tlsv1.2`, PowerShell with TLS 1.2 and `-MaximumRedirection 0`, cuilo's own HTTPS client. The domain adds HSTS, DNSSEC and CAA records (setup below).                                                                                           |
| A changed or swapped binary on the host            | Every binary is signed with a key the host never sees. `cuilo upgrade`, automatic updates and `cargo binstall` require the signature, and the install scripts check it when `minisign` is installed (`CUILO_REQUIRE_SIGNATURE=1` makes it required).                                                                |
| An old, vulnerable release offered as the newest   | `cuilo upgrade` and automatic updates never go down, and each signature names its version, so an old signed file can't stand in for a new one.                                                                                                                                                                      |
| A channel file frozen, or naming another release   | The channel files aren't signed, so before moving a copy cuilo checks them against GitHub's releases: `latest` against the release GitHub marks as latest, `latest-pre` against the highest of the 10 newest non-draft releases. When they disagree, or GitHub can't be asked, cuilo stays where it is and says so. |
| A published version changed later                  | The R2 bucket lock on `v` and the workflow's never-replace upload; immutable GitHub Releases; npm and crates.io never accept the same version twice.                                                                                                                                                                |
| An old revocation list replayed, or one frozen     | Each signature names the list's serial and the day it was signed. cuilo never takes a list older than its copy or the list built into it, and warns when its newest list was signed more than 90 days ago; every release signs the list again.                                                                      |
| A leaked CI credential                             | Every publishing job waits for your approval of the `release` environment, and each token can reach one bucket, tap or package and nothing else.                                                                                                                                                                    |
| A half-downloaded `curl … \| sh`                   | install.sh runs everything inside `main`, so a cut-off script runs nothing.                                                                                                                                                                                                                                         |

What remains: the first `curl … | sh` trusts the download host over HTTPS, as rustup, Bun and Deno do. A user who
wants more can download `install.sh` and `install.sh.minisig`, check them with
`minisign -V -P <key> -m install.sh`, and run the script with `CUILO_REQUIRE_SIGNATURE=1`. Or they can use npm
(provenance) or Homebrew (pinned digests). Windows and macOS binaries are not code-signed with Authenticode or
Apple notarization yet; that takes paid certificates.

## One-time setup (owner)

- [x] **Release key.** On your machine: `minisign -G -W -p release.pub -s release.key` (unencrypted, because
  the CI secret is the protection). Put the key line of `release.pub` (the second line) into
  `crates/cuilo/release-key.pub` and `crates/cuilo-packs/release-key.pub` (which checks the
  [revocation list](#revoke-a-signing-key)), `release_key="…"` in `install/install.sh`, `$ReleaseKey = '…'` in
  `install/install.ps1` and `pubkey = "…"` in `crates/cuilo/Cargo.toml`; `cargo xtask release-check` lists any you
  missed. Publish the key in the README and docs too, so users can check it against more than one place. Keep
  `release.key` offline as a backup.
- [ ] **Cloudflare domain.** Add the domain to Cloudflare, then:
  - turn on DNSSEC and add its DS record at the registrar;
  - under SSL/TLS, turn on Always Use HTTPS, set the minimum TLS version to 1.2, turn on TLS 1.3, and enable HSTS
    (max-age 1 year, include subdomains, preload). `.dev` and `.app` domains are HTTPS-only for browsers already;
  - add CAA records that allow only the certificate authorities Cloudflare uses, plus an `iodef` address to hear
    about refused requests;
  - protect the Cloudflare account with a hardware security key, and keep its members to the people who release.
- [ ] **R2 bucket.** Create a bucket (e.g. `cuilo-releases`), connect the custom domain `dl.cuilo.dev`
  under Settings → Public access, and leave the `r2.dev` URL off. Add a bucket lock rule for the prefix `v` with
  indefinite retention, so no published version can be changed or deleted. Add a Cache Rule for that hostname
  (eligible for cache, respect origin headers); the workflow sets `Cache-Control` on every file.
- [ ] **R2 token.** Create an R2 API token with _Object Read & Write_ on that bucket only.
- [x] **Download host in the code.** `brand::DOWNLOAD_URL` is `https://dl.cuilo.dev`, with copies in
  `install/install.sh`, `install/install.ps1` and the `pkg-url` in `crates/cuilo/Cargo.toml`. If it changes,
  `cargo xtask release-check` lists any copy you missed.
- [ ] **`release` environment** (repository settings → Environments): required reviewer = you; deployment tags
  `v*` and the branch `main`, from which `revocations.yml` publishes the [revocation list](#revoke-a-signing-key), as every release does. Secrets: `MINISIGN_SECRET_KEY` (the full `release.key` file), `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID`,
  `R2_SECRET_ACCESS_KEY`, and `HOMEBREW_TAP_TOKEN` (a fine-grained token with _contents_ and _pull requests_
  write access to `tuentyfaiv/homebrew-tap` only). Variable: `R2_BUCKET`.
- [ ] **Immutable releases** (repository settings → General → Releases) so a published release cannot be edited.
- [ ] **Tag protection**: a ruleset that only lets maintainers create `v*` tags.
- [ ] **Homebrew tap**: create the public repository `tuentyfaiv/homebrew-tap`; the release job adds `Formula/cuilo.rb`
  through a pull request. `HOMEBREW_TAP_TOKEN` needs write access to its contents and pull requests.
- [ ] **npm**: create the free npm organization `cuilo`, which owns the `@cuilo` scope. Trusted publishing can only
  be set on a package that exists, so claim the nine names first with `0.0.0` placeholders: a `package.json` with
  the name, version `0.0.0`, a description, the license and the repository, plus a README saying the release
  workflow publishes the real package. Sign in with `npm login` and run `npm publish <dir> --access public` for each.
  Then, on npmjs.com, add the trusted publisher to each package (repository `TuentyFaiv/cuilo`, workflow
  `release.yml`, environment `release`), set its publishing access to require two-factor authentication and disallow
  tokens, and `npm logout`. The release workflow publishes every real version, as `latest` until 2.0 is stable.
- [ ] **crates.io**: likewise, claim `cuilo-core`, `cuilo-packs`, `cuilo-rpc`, `cuilo-mcp` and `cuilo` with `0.0.0`
  placeholders, each an empty library with its own `[workspace]` table. Create an API token that expires within a
  day, with only the `publish-new` and `yank` scopes, and run `cargo publish --allow-dirty` in each. Add the trusted
  publisher (workflow `release.yml`, environment `release`) to each crate, yank the placeholders
  (`cargo yank --version 0.0.0 <crate>`) so nothing installs them, and revoke the token.

- [ ] **v1 users**: once the first release is out, point the v1 package at the new one with
  `npm deprecate @tuentyfaiv/cli "Moved to @cuilo/cli (Cuilo v2): https://cuilo.dev"`.

## Each release

1. Run `cargo xtask docs`, so `apps/docs/public/schemas/v<version>/` matches `schemas/` (see
   [JSON Schemas](#json-schemas)). Then bump `version` in the root `Cargo.toml` (`[workspace.package]` and the
   `cuilo-*` dependency pins) and `npm/cli/package.json`, replace "unreleased" ("sin publicar" in es-MX) in the
   version's changelog headings with the release date, and run `cargo xtask docs` again to move `latest/`;
   `cargo xtask release-check` lists anything missed. The version's section of the English changelog becomes the
   GitHub Release notes (`cargo xtask release-notes` prints them).
2. Run `cargo xtask ci`, review, commit and push.
3. Tag the reviewed commit (`git tag -s v<version> && git push origin v<version>`), then approve the `release`
   environment for each job. Once Cloudflare, npm and crates.io have the version, the workflow runs the install smoke
   test (`.github/workflows/install-smoke.yml`): fresh macOS, Ubuntu and Windows runners install it with the install
   script, npm, pnpm, Bun, Yarn and `cargo binstall` (and `cargo install` on Ubuntu), check `cuilo --version`, and
   plan a piece offline.
4. Merge the tap pull request, then run the smoke test again with Homebrew:
   `gh workflow run install-smoke.yml -f version=<version>`. It fails until the tap has that version.

A bad release, such as one the smoke test fails on, is never replaced: publish a fixed version. Until then, a channel
file can be pointed back at the previous version by hand. `cuilo upgrade` and automatic updates then stay where they
are, and the install scripts install that one. While GitHub still lists the bad release as the newest, cuilo also
prints that the channel and GitHub disagree; to quiet that, make the previous release GitHub's latest again
(`gh release edit v<previous> --latest`).

A release of an older line published after a newer one, such as 2.0.6 tagged after 2.1.0, must not become GitHub's
latest either, or stable copies stay where they are until the next release. The release job takes care of that: it
lists GitHub's releases that are neither drafts nor pre-releases, compares their `v<major>.<minor>.<patch>` tags as
semver, and passes `--latest=false` to `gh release create` when one is higher than the tagged version. When there is
no stable release yet, or the tagged version is the highest, GitHub marks it as latest as usual. If GitHub can't list
the releases, the step fails before it creates the release, so rerun the job.

## Verifying a release

```sh
key="$(cat crates/cuilo/release-key.pub)"
minisign -V -P "$key" -m cuilo-aarch64-apple-darwin   # prints the trusted comment: version and file
minisign -V -P "$key" -m SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify cuilo-aarch64-apple-darwin --repo TuentyFaiv/cuilo
```

The checksums alone only catch a corrupted download, because they come from the same host as the binaries. The
signature and the attestation are what show a release came from this repository's workflow.

To check later that a version still installs and runs through every channel, run the smoke test as in step 4 of
[Each release](#each-release).

## Revoke a signing key

When a pack's signing key leaks, or its owner asks, revoke it for every cuilo user. Until the list reaches them, a user
can refuse it right away with `signing.revoked` in their user config.

1. Add its key id, the 16 hex digits minisign prints (`cuilo pack add` shows it as `signed by key …`), to
   `crates/cuilo-packs/revoked-keys.txt`, one per line, with a `#` comment saying why, and raise the `serial` line by
   one (a whole number, no leading zeros). Never take a key out: cuilo refuses a list whose serial is lower than the
   one it has or the one built into it, that revokes other keys under the same serial, or that leaves out a key
   either revokes, so an old signed list can't be replayed to take a revocation back.
   `cargo xtask revocation-comment crates/cuilo-packs/revoked-keys.txt` reads the file as cuilo does and prints the
   trusted comment it would be signed with today.
2. Merge it into `main`. `.github/workflows/revocations.yml` runs on every push to `main` that changes the file:
   - **check** reads the list as cuilo does, without credentials;
   - **publish** waits for your approval of the `release` environment and reads the list published in the bucket.
     It refuses to go back from it (a lower serial, other keys under its serial, or a key left out), signs the list
     with `MINISIGN_SECRET_KEY` and the trusted comment `cuilo revoked-keys <serial> <YYYY-MM-DD>`, the day it signs in UTC,
     which cuilo checks exactly, uploads `revoked-keys.txt` and `revoked-keys.txt.minisig` with
     `Cache-Control: no-cache`, so the two are always read as a pair, and checks the signature of what
     `dl.cuilo.dev` then serves. One upload runs at a time.

   To publish the same list again, such as after a failed upload, run it by hand:
   `gh workflow run revocations.yml --ref main`. It publishes only from `main` and release tags.
3. cuilo downloads the list at most once a day, when a command loads a signed pack that is not official, and refuses
   the key from then on; the next release also builds the list in, so a fresh install refuses it before its first
   download. A list that does not verify, or goes back, never replaces cuilo's copy, and cuilo warns about it; offline,
   it keeps its copy and the built-in list, and warns once its copy is more than a week old.

The list is signed again on every release: the release workflow's **revocations** job calls the same workflow, with
the same check, key and upload. A release signs whichever of its own list and the published one the other does not
go back from, so a release from an older commit, such as a backport, signs the published list again rather than
failing or going back; two lists that each leave out a key of the other stop it. When the published list can't be
read for any reason other than there being none yet, the job stops instead of checking against nothing. The serial
stays the same: under one serial, the later day is newer, and cuilo replaces its copy only with a list signed on the
same day or later. cuilo warns when the newest list it has was signed more than 90 days ago, so if 60 days pass
without a release, run `gh workflow run revocations.yml --ref main` to sign it again.

Check what users get:

```sh
curl -fsS https://dl.cuilo.dev/revoked-keys.txt -o revoked-keys.txt
curl -fsS https://dl.cuilo.dev/revoked-keys.txt.minisig -o revoked-keys.txt.minisig
minisign -V -P "$(cat crates/cuilo/release-key.pub)" -m revoked-keys.txt   # prints `cuilo revoked-keys <serial> <day>`
```

`CUILO_REVOCATIONS_URL` and `CUILO_REVOCATIONS_KEY` add another list for mirrors, teams and tests; cuilo still
downloads the official one, so they can only revoke more keys. They come from the environment cuilo starts in, never
from a file cuilo reads in the project.

## SDK releases

`@cuilo/sdk` (`npm/sdk`) has its own `0.x` versions and tags, `sdk-v<version>`, so its API can change without a CLI
release. `.github/workflows/sdk-release.yml` runs on those tags; the CLI's `v*` tags never match them.

1. **check**: fails unless the tag is `sdk-v` followed by `version` in `npm/sdk/package.json`. Then, without
   credentials or a cache, it runs `bun install --frozen-lockfile`, the SDK's tests, type check and build, and
   `npm pack`.
2. **npm** (waits for the `release` environment): publishes that tarball with provenance through trusted publishing.
   It installs and runs nothing from the repository. The dist-tag is `latest`, or `next` for a pre-release once npm's
   `latest` is a stable release (the `0.0.0` placeholder doesn't count).

Each SDK version bundles the JSON Schemas of one cuilo version from `apps/docs/public/schemas/v<version>/`, named by
`CUILO_VERSION` in `npm/sdk/src/version.ts`, which also records the directory index `schema_version` it reads. To move
the SDK to a newer cuilo version, change `CUILO_VERSION` and the import paths in `npm/sdk/src/schema/bundled.ts` once
that version is released, so its folder no longer changes. The SDK's tests fail while the bundled schemas differ from
that folder, or while any published schema uses a keyword the validator doesn't support.

### One-time setup

- [ ] **npm name**: trusted publishing can only be set on a package that exists, so the first publish is a `0.0.0`
  placeholder of `@cuilo/sdk` that you publish by hand, as for the CLI packages (see **npm** under
  [One-time setup](#one-time-setup-owner)): a `package.json` with the name, version `0.0.0`, a description, the
  license and the repository, plus a README saying the release workflow publishes the real package. Sign in with
  `npm login` and run `npm publish <dir> --access public`. Then, on npmjs.com, add the trusted publisher (repository
  `TuentyFaiv/cuilo`, workflow `sdk-release.yml`, environment `release`), set publishing access to require two-factor
  authentication and disallow tokens, and `npm logout`.
- [ ] **`release` environment**: add `sdk-v*` to its deployment tags, next to `v*`.
- [ ] **Tag protection**: add `sdk-v*` to the ruleset that lets only maintainers create `v*` tags.

### Each SDK release

1. Bump `version` in `npm/sdk/package.json`. Run `bun test npm/sdk`, `bun run --filter @cuilo/sdk typecheck` and
   `bun run --filter @cuilo/sdk build`, then review, commit and push.
2. Tag the reviewed commit (`git tag -s sdk-v<version> && git push origin sdk-v<version>`), then approve the `release`
   environment for the npm job.
