---

title: Update generated code
description: Move pieces to a new pack version with cuilo update, which merges the pack's changes into the files you edited.
---

`cuilo update <pack>` moves every piece your project has from a pack to another version of that pack. It builds one plan for all of them. You review the plan, and applying it writes one transaction that [`cuilo undo`](/reference/cli/undo/) can revert.

## How the merge works

When cuilo writes a file, `cuilo.lock` records the SHA-256 of what it wrote as the file's `base`, and `.cuilo/objects/` keeps a copy of that content. On update, cuilo renders the new version with the inputs, variant and stack the lockfile recorded. Then it compares three versions of each file: the original cuilo wrote, the file as it is now, and the new version.

| The file since generation       | What the update does                                                     |
| ------------------------------- | ------------------------------------------------------------------------ |
| Unedited                        | Takes the new version, or deletes the file if the new version dropped it |
| Edited on other lines           | Merges both, line by line                                                |
| Edited on the same lines        | Conflict: see [Conflicts](#conflicts)                                    |
| Edited, and dropped by the pack | Stays as you left it and is no longer tracked                            |
| Deleted by you                  | Stays deleted                                                            |

The update also creates files new in this version and adds pieces it newly requires. Inputs carry over, and new inputs take their defaults. Text a patch inserted into your own files is replaced, unless you edited it; text the file already had before the piece, which the patch only relied on, stays. That includes the wiring of a piece you added with `--wire`. A piece you added without wiring never gets it from an update. When a wiring patch no longer fits, for example because you changed its anchor line, the update leaves that file as it is and notes why. A piece the new version dropped keeps its files. The plan notes the dropped pieces and the patches it left alone.

If `.cuilo/` has no copy of an original, for example in a fresh clone (the folder is not committed), cuilo rebuilds it by rendering the old version from the source in the lockfile. It uses the rebuilt file only if its hash matches `base`. When neither works, an edited file cannot be merged:

```text
The plan was rejected:
  src/cards/profile-card.tsx: you edited this file and its original is not available to merge with; choose markers, ours or theirs
```

## Run an update

Pass the pack name and, with `--from`, the source of the new version. Here a local pack folder moved from 1.0.0 to 1.1.0, and you had added an import to the generated file:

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

`--dry-run` stops after the plan, and `--diff` adds the diff of each changed file. Run the command again without `--dry-run` to apply it: cuilo asks first, and `--yes` skips the question. Your import stays, and the new prop from the pack is merged in.

The source must hold the same pack. A source with another pack is refused, and so is a pack whose files changed without a new version:

```text
error: pack `cards` 1.0.0 differs from the version in the lockfile; it was changed without a new version
```

Without `--from`, cuilo uses the newest version it has loaded. For the official packs (`ui`, `backend`), that is the version built into your cuilo, so upgrading cuilo brings their next version. For other packs, pass `--from` with the new tag, URL or folder. After the update, the lockfile records that source. See [Pack sources](/packs/sources/).

The plan lists the packages the new version adds, or all of them when the old version cannot be loaded to compare. See [Packages a piece needs](/guides/dependencies/).

## Conflicts

A conflict is a region where you and the new version changed the same lines, or lines next to each other. By default the update refuses the whole plan and exits with code `3`:

```text
The plan was rejected:
  src/cards/profile-card.tsx: 1 region(s) conflict with your edits; choose markers, ours or theirs to resolve them
```

`--on-conflict` picks what to do instead:

| Value     | What happens in each conflicting region             |
| --------- | --------------------------------------------------- |
| `refuse`  | The plan is rejected (the default)                  |
| `markers` | Both versions are written between Git-style markers |
| `ours`    | Your lines are kept                                 |
| `theirs`  | The new version's lines are taken                   |

Changes outside the conflicting regions merge in every mode. With `markers`, the plan shows `1 conflict(s)` next to the file, and the file gets the three versions:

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

Edit the file to keep what you want and remove the markers.

When the original is not available, `ours` keeps your whole file, `theirs` takes the whole new file, and `markers` puts both whole versions between markers. For a binary file that both sides changed, only `ours` or `theirs` work.

## Review hunk by hunk

`--review` asks about every hunk of every change before the plan is shown, like `git add -p`:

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

`a` keeps the rest of the file's hunks, `d` skips them, and `q` skips everything left in the plan. Then cuilo shows the narrowed plan and asks `Apply these changes? [y/N]`.

A skipped hunk counts as your edit, so later updates keep it skipped. A skipped new file is left out of the lockfile, so the next update offers it again. `--review` needs a terminal. With the default `refuse`, a plan with conflicts is rejected before the review starts, so pick another `--on-conflict` value first.

## Migrations

A pack can ship migrations for code it does not own, such as renaming a prop everywhere it is used. A migration runs when the update crosses its version, and its edits appear in the plan like any other change. Files the update itself changes are skipped, with a note.

`rename` migrations are built in. `ast_grep` migrations need the `ast-grep` program, and without it the plan is rejected:

```text
The plan was rejected:
  cuilo.lock: this migration needs `ast-grep`; install it, set `ast_grep` in your user config, or update without migrations
```

ast-grep runs in your cuilo cache folder, with an empty config of cuilo's own and few environment variables, so the project's `sgconfig.yml` and `node_modules` can't change what it does, even through `bunx @ast-grep/cli`. See [your own tools](/security/#your-own-tools).

`--no-migrate` updates without running them. The lockfile then records the new version, so a later update does not run them either. To write migrations, see [Write a pack](/packs/write-a-pack/).

## Check the result

After applying, [`cuilo status`](/reference/cli/status/) shows a merged file as `modified`. Its base is now the new version, and your edits are still in it:

```text
modified  src/cards/profile-card.tsx
```

[`cuilo why`](/reference/cli/why/) tells you who wrote a line:

```text
src/cards/profile-card.tsx:2 is yours: added or changed since generation; cards 1.1.0 piece `card`
src/cards/profile-card.tsx:6 is from the pack (line 5 of the original); cards 1.1.0 piece `card`
```

`cuilo undo` restores the previous version of every file and the lockfile. To run the project's checks before applying, add `--verify`. See [Verify a plan](/guides/verify/). For every flag, see the [`cuilo update` reference](/reference/cli/update/).

## Propose your edits upstream

When an edit you made to a generated file would help everyone who uses the pack, `cuilo pack propose` turns it back into an edit of the pack's own templates. Name the piece as for [`cuilo remove`](/reference/cli/remove/): `pack/piece`, a piece name and its `name` input, an instance id from `cuilo status --json`, or every piece of a pack with `--pack`. Here an atom from the official `ui` pack in a SvelteKit project got a new tone:

```sh
cuilo pack propose ui/atom status-badge
```

```text
Wrote .cuilo/proposals/ui-atom-ac558820d1.patch: your edits to ui/atom status-badge, on the templates of ui 0.2.0 (official:ui).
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

The patch is a unified diff of the templates of the version `cuilo.lock` pins, with paths as the pack's repository lays them out, such as `pieces/atom/files/svelte/…`. A `#` preamble lists the edits that need a hand edit, with their diffs, and `git apply` skips it. Nothing in the project changes: the patch goes to `.cuilo/proposals/`, or to the file `--out` names, and `--json` reports the same as JSON.

### How edits map onto templates

cuilo compares each generated file with what it wrote, the copy in `.cuilo/objects` or the original rebuilt from the pinned version as for an update, and maps each changed hunk onto the template lines it came from. A file that differs only in its line endings, as a `core.autocrlf` checkout leaves it, counts as unedited, and the patch keeps the template's own line endings.

- Plain text maps line for line, and text a line already had keeps the template's own spelling.
- An input's value in new text, in any case form the template replacement writes (`status-badge`, `StatusBadge`, `STATUS_BADGE`, or the value of a `plural` input), becomes the example that renders to it. It counts when it's a word of its own or the start or end of an identifier, as in `useStatusBadge`. The value of a number or one-word example counts only as a whole word.

Then cuilo proves each mapping: it renders the edited template with the piece's inputs and variant and checks that it gives your lines back. With `--pack`, edits of several pieces can land in one template, so cuilo proves the combined template again for every one of those pieces. An edit that cuilo can't map unambiguously, or that fails the proof, is listed as needing a hand edit, with its diff, and stays out of the patch. That happens when:

- a value could come from more than one example, as `card` comes from both `myCard` and `my-card`, or when values overlap, or a value sits inside a longer word;
- new lines fall next to an `@cuilo if` block, where they could go inside or outside it;
- cuilo's import style or your formatter changed the lines after rendering;
- the new lines add a relative import with the extension your project's import style writes, such as `./format.js`: the template should import `./format`, so that each project gets its own style;
- the new lines hold an example itself, or an `@cuilo` directive;
- another piece's edit changes the same template lines differently, or the combined template no longer renders back to your lines.

Some edits are never proposed, and the output lists them as such: edits to the text a piece's patches inserted into other files (imports, anchors, CSS and env variables), files you added among the piece's files, and generated files you deleted. Text that another piece's patch inserted into a generated file doesn't count as your edit.

Pieces from [registry items](/packs/registry-items/) can't be proposed at all. cuilo builds their pack from the items in each project, so a patch of that pack wouldn't apply to the items upstream. `cuilo pack propose` lists their edited files under `Not proposed:`, writes no patch, and leaves the edits for you to send to the items' maintainers.

### Open a pull request

`--pr` opens the patch as a pull request on the pack's repository with the GitHub CLI, `gh`, from your fork, as [`cuilo pack publish --list`](/packs/directory/) does:

| The pack comes from                                                                 | The pull request goes to                                                      |
| ----------------------------------------------------------------------------------- | ----------------------------------------------------------------------------- |
| The official packs                                                                  | `TuentyFaiv/cuilo`, in `packs/<pack>/`                                        |
| `gh:owner/repo/folder@tag`                                                          | That repository and folder                                                    |
| A namespace in `sources` that points to a `gh:` repository, with `@*` or at one tag | That repository, in `packs/<pack>/` or at its root, as the namespace loads it |
| A pack the community directory lists from a GitHub repository                       | The repository and folder of its listing                                      |

The repository comes from the source cuilo loaded the pack from, never from `cuilo.lock`. If `cuilo.lock` records another source for the pinned version, `cuilo pack propose` still maps your edits and writes the patch, and warns with both sources, which `--json` lists under `notes`. `--pr` then opens no pull request: the lockfile may have been edited, so cuilo says so with both sources, exits with `1` and keeps the patch. cuilo runs the `gh` on your `PATH` and never one inside the project, such as `node_modules/.bin/gh`. Before it writes anything, cuilo reads each template from the repository's default branch. A template that changed since the version you pinned, or that is gone, is left out of the pull request, with a note: cuilo never overwrites newer work upstream. Then cuilo shows the patch and asks `Open this pull request?`. Without a terminal, pass `--yes`. The pull request names the piece, the pack version and the edits that need a hand edit.

Packs from a folder, a `git:` repository or a plain tarball can't use `--pr`. cuilo says why, exits with `1` and keeps the patch, for you to send to the pack's maintainers. `cuilo pack propose` has no MCP tool or RPC method, since it runs `gh` and reaches the network: run it in a terminal. For every flag, see the [`cuilo pack propose` reference](/reference/cli/pack/#cuilo-pack-propose).
