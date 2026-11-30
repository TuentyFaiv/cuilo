//! `pack new`: a pack folder with a sample Svelte piece that has a variant and a test, a README, a `.gitignore`
//! and the release workflow of `pack ci`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::{Context as _, anyhow, bail};
use cuilo_core::brand;
use cuilo_core::model::Name;
use cuilo_core::policy;
use cuilo_packs::Library;
use serde_json::json;

use super::ci::{self, Placement};
use super::programs::System;
use super::{Talk, absolute, shown, usage};
use crate::cli::{Kind, NewArgs};
use crate::ui::{Output, ask};

/// The first version of a new pack.
const FIRST_VERSION: &str = "0.1.0";

/// What `pack new` writes into a pack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Answers {
	/// The pack name.
	pub(super) name: Name,
	/// One-line summary.
	pub(super) description: Option<String>,
	/// SPDX license expression.
	pub(super) license: String,
	/// What the pack is for, without repeats.
	pub(super) kinds: Vec<Kind>,
}

/// Runs `pack new`.
pub(super) fn command(args: &NewArgs, root: &Path, talk: Talk) -> anyhow::Result<()> {
	let name = pack_name(&args.name)?;
	let dir = args
		.dir
		.as_ref()
		.map_or_else(|| root.join(name.as_str()), |dir| absolute(root, dir));
	if fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_some()) {
		bail!(
			"`{}` already exists and is not empty; pass another --dir",
			dir.display()
		);
	}
	let answers = if talk.interactive {
		answers(args, name, &mut ask)?
	} else {
		let missing: Vec<&str> = [("--license", args.license.is_none()), ("--kind", args.kinds.is_empty())]
			.iter()
			.filter_map(|(flag, missing)| missing.then_some(*flag))
			.collect();
		if !missing.is_empty() {
			return Err(usage(
				talk,
				&format!("without a terminal, `cuilo pack new` needs {}", missing.join(" and ")),
			));
		}
		answers(args, name, &mut |_| Ok(String::new()))?
	};
	let mut files = files(&answers);
	let placement = Placement::of(&System, &dir);
	if placement.repository {
		files.remove(ci::WORKFLOW_FILE);
	}
	for (path, text) in &files {
		let file = dir.join(path);
		if let Some(parent) = file.parent() {
			fs::create_dir_all(parent).with_context(|| format!("could not create `{}`", parent.display()))?;
		}
		fs::write(&file, text).with_context(|| format!("could not write `{}`", file.display()))?;
	}
	let workflow = files
		.contains_key(ci::WORKFLOW_FILE)
		.then(|| dir.join(ci::WORKFLOW_FILE));
	if talk.json {
		Output::json(&json!({
			"pack": answers.name,
			"dir": dir,
			"files": files.keys().collect::<Vec<_>>(),
			"workflow": workflow,
		}));
		return Ok(());
	}
	println!("Created pack {} in {}:", answers.name, shown(root, &dir));
	for path in files.keys() {
		println!("  {path}");
	}
	println!(
		"\nCheck it and build its tarball with:\n  cuilo pack build {}\nTry the sample piece in a Svelte project with:\n  cuilo add {}/card ProfileCard --from <path to the pack folder>",
		shown(root, &dir),
		answers.name
	);
	if workflow.is_some() {
		println!(
			"\n{} releases the pack from GitHub Actions. {}",
			ci::WORKFLOW_FILE,
			ci::next_steps(&format!("v{FIRST_VERSION}"))
		);
	} else {
		println!(
			"\nThe pack is in the git repository at {}, where GitHub runs only the workflows at the top. Add its release workflow there with:\n  cuilo pack ci {}",
			shown(root, &placement.top),
			shown(root, &dir)
		);
	}
	Ok(())
}

/// `name` when it can name a new pack: a valid name that no official pack has.
fn pack_name(name: &str) -> anyhow::Result<Name> {
	let name = Name::new(name).map_err(|error| anyhow!("invalid pack name: {error}"))?;
	if Library::official()?.get(name.as_str()).is_some() {
		bail!("`{name}` is the name of a pack built into cuilo; choose another, such as `acme-{name}`");
	}
	Ok(name)
}

/// The answers from `args`, asking with `ask` for what they leave out.
fn answers(args: &NewArgs, name: Name, ask: &mut dyn FnMut(&str) -> anyhow::Result<String>) -> anyhow::Result<Answers> {
	let description = match &args.description {
		Some(description) => Some(description.clone()),
		None => Some(ask("One-line description (empty for none): ")?).filter(|text| !text.is_empty()),
	};
	if let Some(description) = &description
		&& description.chars().any(char::is_control)
	{
		bail!("the description must be one line of text");
	}
	let license = match &args.license {
		Some(license) => license.clone(),
		None => Some(ask("License, as an SPDX expression [MIT]: ")?)
			.filter(|text| !text.is_empty())
			.unwrap_or_else(|| "MIT".to_owned()),
	};
	if let Err(reason) = policy::check_expression(&license) {
		bail!(
			"`{}` is not a valid SPDX license expression: {reason}",
			license.escape_debug()
		);
	}
	let mut kinds = args.kinds.clone();
	if kinds.is_empty() {
		let answer = ask("What is it for? ui, backend, mobile, desktop; several with commas: ")?;
		for word in answer.split(',').map(str::trim).filter(|word| !word.is_empty()) {
			kinds.push(
				<Kind as clap::ValueEnum>::from_str(word, true)
					.map_err(|_| anyhow!("`{word}` is not ui, backend, mobile or desktop"))?,
			);
		}
		if kinds.is_empty() {
			bail!("name at least one of ui, backend, mobile or desktop");
		}
	}
	let mut seen = Vec::new();
	kinds.retain(|kind| {
		let new = !seen.contains(kind);
		seen.push(*kind);
		new
	});
	Ok(Answers {
		name,
		description,
		license,
		kinds,
	})
}

/// `text` as a TOML basic string, quotes included.
fn toml_string(text: &str) -> String {
	let mut quoted = String::with_capacity(text.len() + 2);
	quoted.push('"');
	for c in text.chars() {
		match c {
			'"' => quoted.push_str("\\\""),
			'\\' => quoted.push_str("\\\\"),
			c if c.is_control() => {
				let _ = write!(quoted, "\\u{:04X}", u32::from(c));
			}
			c => quoted.push(c),
		}
	}
	quoted.push('"');
	quoted
}

/// The files of a new pack at the top of its repository, by path inside its folder.
pub(super) fn files(answers: &Answers) -> BTreeMap<&'static str, String> {
	BTreeMap::from([
		(ci::WORKFLOW_FILE, ci::render_top(&answers.name)),
		("pack.toml", pack_toml(answers)),
		("README.md", readme(answers)),
		(".gitignore", "/dist/\n".to_owned()),
		("pieces/card/piece.toml", piece_toml()),
		(
			"pieces/card/files/svelte/example-card/example-card.svelte",
			CARD_SVELTE.to_owned(),
		),
		(
			"pieces/card/files/svelte/example-card/example-card.test.ts",
			CARD_TEST.to_owned(),
		),
		("pieces/card/files/svelte/example-card/index.ts", CARD_INDEX.to_owned()),
	])
}

fn pack_toml(answers: &Answers) -> String {
	let mut text = format!(
		"#:schema {}\nschema_version = 1\nname = \"{}\"\nversion = \"{FIRST_VERSION}\"\n",
		brand::schema_url("pack.schema.json"),
		answers.name
	);
	if let Some(description) = &answers.description {
		let _ = writeln!(text, "description = {}", toml_string(description));
	}
	let kinds: Vec<String> = answers
		.kinds
		.iter()
		.map(|kind| toml_string(&kind_name(*kind)))
		.collect();
	let _ = write!(
		text,
		"kinds = [{}]\nlicense = {}\n\n[permissions]\nwrite = [\"src/lib/components/**\"]\n\n[requires]\n",
		kinds.join(", "),
		toml_string(&answers.license)
	);
	text
}

/// The kind as `pack.toml` writes it.
fn kind_name(kind: Kind) -> String {
	<Kind as clap::ValueEnum>::to_possible_value(&kind)
		.map(|value| value.get_name().to_owned())
		.unwrap_or_default()
}

fn piece_toml() -> String {
	format!(
		r#"#:schema {}
schema_version = 1
name = "card"
description = "A card with a title and content."
target = "src/lib/components"

[inputs.name]
type = "string"
description = "Component name, e.g. `profile-card`."
example = "ExampleCard"

[inputs.tests]
type = "bool"
description = "Add a test file; on by default when the project uses Vitest."
prompt = "Add tests?"
default_when = "stack.vitest"

[[variants]]
name = "svelte"
when = {{ framework = "svelte", language = "typescript" }}

[[files]]
path = "example-card/example-card.test.ts"
when = "tests"
"#,
		brand::schema_url("piece.schema.json")
	)
}

fn readme(answers: &Answers) -> String {
	let name = &answers.name;
	let description = answers
		.description
		.as_ref()
		.map_or_else(String::new, |description| format!("{description}\n\n"));
	format!(
		r"# {name}

{description}A pack for [cuilo](https://cuilo.dev). Its pieces:

- `card`: a card with a title and content, for Svelte with TypeScript.

## Try it

In a Svelte project, with this folder next to it:

```sh
cuilo add {name}/card ProfileCard --from ../{name}
```

## Build and publish

```sh
cuilo pack build                # check the pack and write dist/{name}-<version>.tar.gz
cuilo pack keygen               # once: a key to sign your builds
cuilo pack build --sign pack    # build again, signed
cuilo pack publish              # a GitHub Release with the tarball, its SHA-256 and its signature
```

Or let GitHub Actions do it with the workflow of `cuilo pack ci`: once the secrets `CUILO_PACK_KEY` and
`CUILO_KEY_PASSWORD` are set, it builds, signs, attests and publishes each version tag you push.

See [Publish a pack](https://cuilo.dev/packs/publish/).

## License

{}
",
		answers.license
	)
}

const CARD_SVELTE: &str = r#"<script lang="ts">
	import type { Snippet } from "svelte";

	interface Props {
		/** Shown at the top of the card. */
		title: string;
		children?: Snippet;
	}

	let { title, children }: Props = $props();
</script>

<article class="example-card">
	<h2>{title}</h2>
	{@render children?.()}
</article>

<style>
	.example-card {
		padding: 1rem;
		border: 1px solid #e4e4e7;
		border-radius: 0.75rem;
	}
</style>
"#;

const CARD_TEST: &str = r#"import { render } from "svelte/server";
import { describe, expect, it } from "vitest";

import ExampleCard from "./example-card.svelte";

describe("ExampleCard", () => {
	it("renders its title", () => {
		const { body } = render(ExampleCard, { props: { title: "Hello" } });

		expect(body).toContain("Hello");
	});
});
"#;

const CARD_INDEX: &str = "export { default as ExampleCard } from \"./example-card.svelte\";\n";

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap;

	use cuilo_core::Pack;

	use super::*;

	fn sample() -> Answers {
		Answers {
			name: Name::new("acme-ui").unwrap(),
			description: Some("Cards for \"Acme\" apps.".to_owned()),
			license: "MIT OR Apache-2.0".to_owned(),
			kinds: vec![Kind::Ui, Kind::Mobile],
		}
	}

	/// Every file but the workflow, which `ci` tests, with its path as a heading, the version of cuilo replaced so
	/// the snapshot outlives a release.
	fn listing(files: &BTreeMap<&str, String>) -> String {
		files
			.iter()
			.filter(|(path, _)| **path != ci::WORKFLOW_FILE)
			.map(|(path, text)| format!("==> {path} <==\n{text}"))
			.collect::<Vec<_>>()
			.join("\n")
			.replace(env!("CARGO_PKG_VERSION"), "[version]")
	}

	#[test]
	fn files_should_scaffold_a_pack() {
		insta::assert_snapshot!(listing(&files(&sample())));
	}

	#[test]
	fn files_should_add_the_release_workflow_of_a_pack_at_the_top_of_its_repository() {
		let files = files(&sample());

		assert_eq!(files[ci::WORKFLOW_FILE], ci::render_top(&sample().name));
		assert!(files[ci::WORKFLOW_FILE].contains("tags: [\"v*\"]"));
	}

	#[test]
	fn files_should_load_as_a_pack_that_renders_with_example_inputs() {
		let files: BTreeMap<String, Vec<u8>> = files(&sample())
			.into_iter()
			.filter(|(path, _)| !path.starts_with('.'))
			.map(|(path, text)| (path.to_owned(), text.into_bytes()))
			.collect();

		let pack = Pack::from_files(files).unwrap();
		let rendered = pack.render_examples().unwrap();

		assert_eq!(pack.manifest().license.as_deref(), Some("MIT OR Apache-2.0"));
		assert_eq!(pack.manifest().description.as_deref(), Some("Cards for \"Acme\" apps."));
		assert!(pack.manifest().requires.is_empty());
		assert_eq!(rendered.len(), 1);
		assert_eq!(rendered[0].files.len(), 3);
	}

	#[test]
	fn answers_should_take_only_a_valid_spdx_expression() {
		let licensed = |license: &str| {
			let args = NewArgs {
				name: "acme-ui".to_owned(),
				dir: None,
				description: Some("Cards.".to_owned()),
				license: Some(license.to_owned()),
				kinds: vec![Kind::Ui],
			};
			answers(&args, Name::new("acme-ui").unwrap(), &mut |_| Ok(String::new()))
				.map(|answers| answers.license)
				.map_err(|error| error.to_string())
		};

		assert_eq!(
			licensed("(MIT AND BSD-3-Clause) OR GPL-2.0-or-later").unwrap(),
			"(MIT AND BSD-3-Clause) OR GPL-2.0-or-later"
		);
		assert_eq!(
			licensed("GPL-2.0").unwrap_err(),
			"`GPL-2.0` is not a valid SPDX license expression: `GPL-2.0` is deprecated in the SPDX license list; did you mean `GPL-2.0-only`?"
		);
		assert!(licensed("MIT; rm -rf").is_err());
	}

	#[test]
	fn pack_name_should_refuse_official_and_invalid_names() {
		assert_eq!(pack_name("acme-ui").unwrap().as_str(), "acme-ui");
		assert!(pack_name("ui").unwrap_err().to_string().contains("built into cuilo"));
		assert!(pack_name("Acme UI").is_err());
	}

	#[test]
	fn answers_should_ask_for_what_the_flags_leave_out() {
		let args = NewArgs {
			name: "acme-ui".to_owned(),
			dir: None,
			description: None,
			license: None,
			kinds: Vec::new(),
		};
		let mut questions = Vec::new();
		let mut replies = ["Cards.", "", "ui, backend, ui"].into_iter();

		let answers = answers(&args, Name::new("acme-ui").unwrap(), &mut |question| {
			questions.push(question.to_owned());
			Ok(replies.next().unwrap_or_default().to_owned())
		})
		.unwrap();

		assert_eq!(questions.len(), 3);
		assert_eq!(answers.description.as_deref(), Some("Cards."));
		assert_eq!(answers.license, "MIT");
		assert_eq!(answers.kinds, [Kind::Ui, Kind::Backend]);
	}
}
