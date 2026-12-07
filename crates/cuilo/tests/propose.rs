//! `cuilo pack propose` end to end: edits to a piece the official `ui` pack generated in the Svelte fixture become a
//! patch of its templates that applies to the pack and renders back to the edited file.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use cuilo_core::brand;
use cuilo_packs::revocations::TEST_OFFLINE_VAR;
use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::contains;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const BADGE: &str = "src/ui/atoms/status-badge/status-badge.svelte";
const TEMPLATE: &str = "pieces/atom/files/svelte/example-atom/example-atom.svelte";

/// A folder with `project`, a copy of `fixtures/stacks/svelte`, and an isolated user config and pack cache.
fn svelte() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	copy(
		&repository().join("fixtures/stacks/svelte"),
		&dir.path().join("project"),
	)?;
	fs::create_dir(dir.path().join(".home"))?;
	Ok(dir)
}

fn repository() -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn copy(from: &Path, to: &Path) -> TestResult {
	fs::create_dir_all(to)?;
	for entry in fs::read_dir(from)? {
		let path = entry?.path();
		let target = to.join(path.file_name().ok_or("no file name")?);
		if path.is_dir() {
			copy(&path, &target)?;
		} else {
			fs::copy(&path, &target)?;
		}
	}
	Ok(())
}

fn cuilo(dir: &tempfile::TempDir, project: &str) -> Result<Command, Box<dyn Error>> {
	let mut command = Command::cargo_bin(brand::BINARY_NAME)?;
	command
		.current_dir(dir.path().join(project))
		.env("CUILO_CONFIG_DIR", dir.path().join(".home/config"))
		.env("CUILO_CACHE_DIR", dir.path().join(".home/cache"))
		.env(TEST_OFFLINE_VAR, "1")
		.env("NO_COLOR", "1")
		.env_remove("LC_ALL")
		.env_remove("LC_MESSAGES")
		.env_remove("LANG");
	Ok(command)
}

fn edit(path: &Path, from: &str, to: &str) -> TestResult {
	let text = fs::read_to_string(path)?;
	assert!(text.contains(from), "`{}` has no `{from}`:\n{text}", path.display());
	fs::write(path, text.replacen(from, to, 1))?;
	Ok(())
}

/// The files of the pack folder `dir` with `diff` applied as `git apply` reads it: each hunk's context and removed
/// lines must be in the file where the hunk says.
fn apply(diff: &str, dir: &Path) -> TestResult {
	let mut lines = diff.lines().peekable();
	while let Some(line) = lines.next() {
		let Some(path) = line.strip_prefix("--- a/") else {
			continue;
		};
		assert_eq!(lines.next(), Some(format!("+++ b/{path}").as_str()));
		let file = dir.join(path);
		let old = fs::read_to_string(&file)?;
		let old: Vec<&str> = old.split_inclusive('\n').collect();
		let mut new = String::new();
		let mut at = 0;
		while let Some(header) = lines.next_if(|line| line.starts_with("@@ ")) {
			let range = header.trim_start_matches("@@ -").split(' ').next().ok_or("no range")?;
			let (start, count) = range.split_once(',').ok_or("no count")?;
			let (start, count): (usize, usize) = (start.parse()?, count.parse()?);
			let first = if count == 0 { start } else { start - 1 };
			new.extend(old[at..first].iter().copied());
			at = first;
			while let Some(line) = lines.next_if(|line| line.starts_with([' ', '-', '+'])) {
				let (mark, text) = line.split_at(1);
				if mark == "+" {
					new.push_str(text);
					new.push('\n');
					continue;
				}
				assert_eq!(
					old[at],
					format!("{text}\n"),
					"the patch does not apply at line {}",
					at + 1
				);
				if mark == " " {
					new.push_str(old[at]);
				}
				at += 1;
			}
		}
		new.extend(old[at..].iter().copied());
		fs::write(&file, new)?;
	}
	Ok(())
}

#[test]
fn propose_should_write_a_patch_that_renders_the_template_back_to_the_edited_file() -> TestResult {
	let dir = svelte()?;
	cuilo(&dir, "project")?
		.args(["add", "ui/atom", "status-badge", "--yes", "--no-input"])
		.assert()
		.success();
	let badge = dir.path().join("project").join(BADGE);
	let generated = fs::read_to_string(&badge)?;
	edit(
		&badge,
		"export type StatusBadgeTone = \"neutral\" | \"accent\";\n",
		"export type StatusBadgeTone = \"neutral\" | \"accent\" | \"danger\";\n\texport const statusBadgeTones: StatusBadgeTone[] = [\"neutral\", \"accent\", \"danger\"];\n",
	)?;
	edit(
		&badge,
		"/** Visual emphasis. */",
		"/** Visual emphasis of the status-badge. */",
	)?;
	edit(
		&badge,
		"\t{@render children?.()}\n",
		"\t{@render children?.()} <!-- like ExampleAtom -->\n",
	)?;
	let edited = fs::read_to_string(&badge)?;
	fs::write(dir.path().join("project/src/ui/atoms/status-badge/notes.md"), "mine\n")?;

	let output = cuilo(&dir, "project")?
		.args(["--json", "pack", "propose", "ui/atom"])
		.output()?;

	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	let report: Value = serde_json::from_slice(&output.stdout)?;
	assert_eq!(report["pack"], "ui");
	assert_eq!(report["source"], "official:ui");
	assert_eq!(report["pieces"][0]["piece"], "ui/atom status-badge");
	assert_eq!(report["pieces"][0]["variant"], "svelte");
	assert_eq!(report["templates"][0]["path"], TEMPLATE);
	let substituted: Vec<&str> = report["templates"][0]["hunks"]
		.as_array()
		.ok_or("no hunks")?
		.iter()
		.flat_map(|hunk| hunk["substitutions"].as_array().into_iter().flatten())
		.filter_map(|each| each["example"].as_str())
		.collect();
	assert_eq!(substituted, ["exampleAtom", "ExampleAtom", "example-atom"]);
	assert_eq!(report["hand_edits"][0]["file"], BADGE);
	assert!(
		report["hand_edits"][0]["reason"]
			.as_str()
			.is_some_and(|reason| reason.contains("does not render back to your lines")),
		"{report:#}"
	);
	assert!(
		report["hand_edits"][0]["diff"]
			.as_str()
			.is_some_and(|diff| diff.contains("+\t{@render children?.()} <!-- like ExampleAtom -->\n")),
		"{report:#}"
	);
	assert_eq!(report["skipped"][0]["kind"], "new_file");
	assert_eq!(report["skipped"][0]["file"], "src/ui/atoms/status-badge/notes.md");
	let patch_path = report["patch"].as_str().ok_or("no patch")?;
	assert!(
		Path::new(patch_path).parent() == Some(Path::new(".cuilo/proposals"))
			&& Path::new(patch_path)
				.file_name()
				.and_then(|name| name.to_str())
				.is_some_and(|name| name.starts_with("ui-atom-")),
		"{patch_path}"
	);
	let patch = fs::read_to_string(dir.path().join("project").join(patch_path))?;
	assert!(
		patch.contains(&format!("diff --git a/{TEMPLATE} b/{TEMPLATE}\n")),
		"{patch}"
	);
	assert_eq!(fs::read_to_string(&badge)?, edited, "the project changed");

	let pack = dir.path().join("ui-patched");
	copy(&repository().join("packs/ui"), &pack)?;
	edit(&pack.join("pack.toml"), "name = \"ui\"", "name = \"ui-patched\"")?;
	apply(&patch, &pack)?;
	copy(&repository().join("fixtures/stacks/svelte"), &dir.path().join("again"))?;
	cuilo(&dir, "again")?
		.args(["add", "atom", "status-badge", "--yes", "--no-input", "--from"])
		.arg(&pack)
		.assert()
		.success();
	let again = fs::read_to_string(dir.path().join("again").join(BADGE))?;
	assert_ne!(again, generated);
	assert_eq!(
		again,
		edited.replace(" <!-- like ExampleAtom -->", ""),
		"the patched template renders to the edited file, but for the hand edit"
	);
	Ok(())
}

/// Writes `folder/gh`, a script that appends `name` and its arguments to `log` and fails as `gh` does signed out.
#[cfg(unix)]
fn fake_gh(folder: &Path, name: &str, log: &Path) -> TestResult {
	fs::create_dir_all(folder)?;
	write_executable(
		&folder.join("gh"),
		&format!(
			"#!/bin/sh\necho \"{name} $*\" >> '{}'\necho 'not signed in' >&2\nexit 1\n",
			log.display()
		),
	)
}

/// Writes an executable through a child process, so this multi-threaded test process never holds it open
/// for writing: on Linux, a process another test forks meanwhile would keep it busy (`ETXTBSY`).
#[cfg(unix)]
fn write_executable(path: &Path, contents: &str) -> TestResult {
	use std::io::Write as _;

	let mut child = std::process::Command::new("/bin/sh")
		.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
		.arg(path)
		.stdin(std::process::Stdio::piped())
		.spawn()?;
	child.stdin.take().ok_or("no stdin")?.write_all(contents.as_bytes())?;
	if child.wait()?.success() {
		Ok(())
	} else {
		Err(format!("could not write {}", path.display()).into())
	}
}

#[cfg(unix)]
#[test]
fn propose_pr_should_run_no_gh_from_inside_the_project() -> TestResult {
	let dir = svelte()?;
	cuilo(&dir, "project")?
		.args(["add", "ui/atom", "status-badge", "--yes", "--no-input"])
		.assert()
		.success();
	edit(
		&dir.path().join("project").join(BADGE),
		"/** Visual emphasis. */",
		"/** Visual emphasis of the status-badge. */",
	)?;
	let log = dir.path().join("gh.log");
	let planted = dir.path().join("project/node_modules/.bin");
	let outside = dir.path().join("bin");
	for (folder, name) in [(&planted, "planted"), (&outside, "outside")] {
		fake_gh(folder, name, &log)?;
	}

	cuilo(&dir, "project")?
		.args(["pack", "propose", "ui/atom", "--pr", "--yes", "--no-input"])
		.env("PATH", format!("{}:{}", planted.display(), outside.display()))
		.assert()
		.code(1)
		.stderr(contains("error: cannot open a pull request: --pr needs `gh` signed in"));

	let ran = fs::read_to_string(&log)?;
	assert!(ran.starts_with("outside api user"), "{ran}");
	assert!(!ran.contains("planted"), "{ran}");
	Ok(())
}

#[test]
fn propose_should_warn_of_another_source_in_cuilo_lock_and_refuse_a_pull_request() -> TestResult {
	let dir = svelte()?;
	let project = dir.path().join("project");
	cuilo(&dir, "project")?
		.args(["add", "ui/atom", "status-badge", "--yes", "--no-input"])
		.assert()
		.success();
	edit(
		&project.join(BADGE),
		"/** Visual emphasis. */",
		"/** Visual emphasis of the status-badge. */",
	)?;
	edit(
		&project.join("cuilo.lock"),
		"source = \"official:ui\"",
		"source = \"path:./elsewhere/ui\"",
	)?;
	let mismatch = "cuilo.lock records `ui` 0.3.0 from `path:./elsewhere/ui`, but cuilo loaded it from `official:ui`";
	let log = dir.path().join("gh.log");

	cuilo(&dir, "project")?
		.args(["pack", "propose", "ui/atom"])
		.assert()
		.success()
		.stdout(contains("Wrote ").and(contains(
			"your edits to ui/atom status-badge, on the templates of ui 0.3.0 (official:ui)",
		)))
		.stderr(contains(format!(
			"warning: {mismatch}; the patch is on the templates cuilo loaded"
		)));
	let json = cuilo(&dir, "project")?
		.args(["--json", "pack", "propose", "ui/atom"])
		.output()?;
	let mut pr = cuilo(&dir, "project")?;
	pr.args(["pack", "propose", "ui/atom", "--pr", "--yes", "--no-input"]);
	#[cfg(unix)]
	{
		let bin = dir.path().join("bin");
		fake_gh(&bin, "gh", &log)?;
		pr.env("PATH", &bin);
	}
	let refused = pr.assert().code(1).stderr(contains(format!(
		"error: cannot open a pull request: {mismatch}; cuilo.lock may have been edited, so no pull request was opened; the patch is at "
	)));

	assert!(json.status.success(), "{}", String::from_utf8_lossy(&json.stderr));
	let report: Value = serde_json::from_slice(&json.stdout)?;
	assert_eq!(report["source"], "official:ui");
	assert_eq!(report["notes"][0]["path"], "cuilo.lock");
	assert!(
		report["notes"][0]["message"]
			.as_str()
			.is_some_and(|message| message.starts_with(mismatch) && message.contains("may have been edited")),
		"{report:#}"
	);
	let patch_path = report["patch"].as_str().ok_or("no patch")?;
	let patch = fs::read_to_string(project.join(patch_path))?;
	assert!(
		patch.contains(&format!("diff --git a/{TEMPLATE} b/{TEMPLATE}\n"))
			&& patch.contains("+\t\t/** Visual emphasis of the example-atom. */\n"),
		"{patch}"
	);
	assert!(
		String::from_utf8_lossy(&refused.get_output().stderr).contains(patch_path),
		"the refusal names the patch"
	);
	assert!(
		!log.exists(),
		"gh ran: {}",
		fs::read_to_string(&log).unwrap_or_default()
	);
	Ok(())
}

#[test]
fn propose_should_print_where_the_patch_is_and_refuse_a_pull_request_for_a_local_pack() -> TestResult {
	let dir = svelte()?;
	let project = dir.path().join("project");
	let files = BTreeMap::from([
		(
			"packs/kit/pack.toml",
			"schema_version = 1\nname = \"kit\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/**\"]\n",
		),
		(
			"packs/kit/pieces/note/piece.toml",
			"schema_version = 1\nname = \"note\"\ntarget = \"src/notes\"\n[inputs.name]\ntype = \"string\"\nexample = \"MyNote\"\n",
		),
		(
			"packs/kit/pieces/note/files/my-note.ts",
			"export const myNote = 'my-note';\n",
		),
	]);
	for (path, text) in files {
		fs::create_dir_all(project.join(path).parent().ok_or("no folder")?)?;
		fs::write(project.join(path), text)?;
	}
	cuilo(&dir, "project")?
		.args([
			"add",
			"note",
			"release-notes",
			"--from",
			"./packs/kit",
			"--yes",
			"--no-input",
		])
		.assert()
		.success();
	edit(
		&project.join("src/notes/release-notes.ts"),
		"export const releaseNotes = 'release-notes';\n",
		"export const releaseNotes = 'release-notes';\nexport default releaseNotes;\n",
	)?;
	let out = dir.path().join("note.patch");

	cuilo(&dir, "project")?
		.args(["pack", "propose", "note", "--pr", "--no-input", "--out"])
		.arg(&out)
		.assert()
		.code(1)
		.stdout(contains("Wrote ").and(contains("note.patch: your edits to kit/note release-notes")))
		.stdout(contains(
			"pieces/note/files/my-note.ts\n    src/notes/release-notes.ts:2, `releaseNotes` → `myNote` (name)",
		))
		.stderr(contains(
			"error: cannot open a pull request: `kit` comes from the folder `path:./packs/kit` on this machine",
		));

	let patch = fs::read_to_string(&out)?;
	assert!(
		patch.ends_with("@@ -1,1 +1,2 @@\n export const myNote = 'my-note';\n+export default myNote;\n"),
		"{patch}"
	);
	cuilo(&dir, "project")?
		.args(["pack", "propose", "--pack", "kit", "--yes"])
		.assert()
		.code(2)
		.stderr(contains("--pr"));
	Ok(())
}
