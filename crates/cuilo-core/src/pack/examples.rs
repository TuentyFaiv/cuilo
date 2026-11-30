//! Rendering every piece of a pack in every variant with example inputs, as `cuilo pack build` checks a pack
//! before packaging it.

use std::collections::BTreeSet;
use std::fmt;

use super::{Pack, Piece, RenderRequest, Rendered, RenderedPatch, render, resolve_inputs};
use crate::model::{Input, Name, RelPath, Stack, Value, Values, Variant};

/// Text given to a string input that has no example and no default.
const PLACEHOLDER: &str = "example";

/// One piece rendered in one of its variants with example inputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExampleRender {
	/// The piece.
	pub piece: Name,
	/// The variant, if the piece has variants.
	pub variant: Option<Name>,
	/// Every file it creates or patches, sorted; with bool inputs, from both their on and off renderings.
	pub files: Vec<RelPath>,
}

/// A piece that does not render in one variant with example inputs.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub struct ExampleError {
	/// The piece.
	pub piece: Name,
	/// The variant it fails in, if the piece has variants.
	pub variant: Option<Name>,
	/// What fails.
	pub reason: String,
}

impl fmt::Display for ExampleError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "piece `{}`", self.piece)?;
		if let Some(variant) = &self.variant {
			write!(f, " in variant `{variant}`")?;
		}
		write!(f, " fails with example inputs: {}", self.reason)
	}
}

impl Pack {
	/// Renders every piece in every variant, or once without variants, with example inputs: each input's
	/// `example`, else its default, else its first choice or smallest allowed number, with every bool input on and
	/// then off, and the variant's `when` facts as the project's stack. Also checks that `permissions.write` allows
	/// every file the pieces create or patch, wiring steps included. Returns every failure, not only the first.
	pub fn render_examples(&self) -> Result<Vec<ExampleRender>, Vec<ExampleError>> {
		let mut rendered = Vec::new();
		let mut errors = Vec::new();
		for piece in self.pieces() {
			let variants: Vec<Option<&Variant>> = if piece.manifest().variants.is_empty() {
				vec![None]
			} else {
				piece.manifest().variants.iter().map(Some).collect()
			};
			for variant in variants {
				match self.render_example(piece, variant) {
					Ok(files) => rendered.push(ExampleRender {
						piece: piece.manifest().name.clone(),
						variant: variant.map(|variant| variant.name.clone()),
						files,
					}),
					Err(reason) => errors.push(ExampleError {
						piece: piece.manifest().name.clone(),
						variant: variant.map(|variant| variant.name.clone()),
						reason,
					}),
				}
			}
		}
		if errors.is_empty() { Ok(rendered) } else { Err(errors) }
	}

	/// The files `piece` creates or patches in `variant`, or why it does not render.
	fn render_example(&self, piece: &Piece, variant: Option<&Variant>) -> Result<Vec<RelPath>, String> {
		let manifest = piece.manifest();
		let name = variant.map(|variant| &variant.name);
		let mut stack = Stack::default();
		for (fact, value) in variant.map(|variant| &variant.when).into_iter().flatten() {
			stack.insert(*fact, value);
		}
		let has_bools = manifest
			.inputs_for(name)
			.any(|(_, input)| matches!(input, Input::Bool { .. }));
		let switches: &[bool] = if has_bools { &[true, false] } else { &[true] };
		let mut files = BTreeSet::new();
		for &on in switches {
			let given = example_values(piece, name, on);
			let values = resolve_inputs(&manifest.inputs, &given, &stack, name).map_err(|error| error.to_string())?;
			let output = render(&RenderRequest {
				piece,
				values: &values,
				stack: &stack,
				variant: variant.map(|variant| variant.name.as_str()),
				target: None,
				locale: None,
			})
			.map_err(|error| error.to_string())?;
			for path in written(&output) {
				if !self.manifest().permissions.allows_write(path) {
					return Err(format!(
						"it writes `{path}`, which `permissions.write` in `pack.toml` does not allow"
					));
				}
				files.insert(path.clone());
			}
		}
		Ok(files.into_iter().collect())
	}
}

/// Every file `rendered` creates, and every file its patches and its steps' patches may edit.
fn written(rendered: &Rendered) -> impl Iterator<Item = &RelPath> {
	let patches = rendered
		.patches
		.iter()
		.chain(rendered.steps.iter().flat_map(|step| &step.patches));
	rendered
		.files
		.iter()
		.map(|file| &file.path)
		.chain(patches.flat_map(RenderedPatch::files))
}

/// Example values for the inputs of `piece` that apply to `variant`, with every bool set to `on`; inputs with a
/// default and no example are left to their default.
fn example_values(piece: &Piece, variant: Option<&Name>, on: bool) -> Values {
	piece
		.manifest()
		.inputs_for(variant)
		.filter_map(|(name, input)| {
			let value = match input {
				Input::String {
					example: Some(example), ..
				} => Value::String(example.clone()),
				Input::String { default: None, .. } => Value::String(PLACEHOLDER.to_owned()),
				Input::Number {
					example: Some(example), ..
				} => Value::Number(*example),
				Input::Number {
					default: None,
					min,
					max,
					..
				} => {
					let smallest = min.unwrap_or(0);
					Value::Number(max.map_or(smallest, |max| smallest.min(max)))
				}
				Input::Enum {
					default: None, choices, ..
				} => Value::String(choices.first()?.clone()),
				Input::Bool { .. } => Value::Bool(on),
				Input::String { .. } | Input::Number { .. } | Input::Enum { .. } => return None,
			};
			Some((name.clone(), value))
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap;

	use super::*;

	const PACK: &str = "schema_version = 1\nname = \"acme-ui\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\n\n[permissions]\nwrite = [\"src/lib/components/**\"]\n";
	const PIECE: &str = r#"schema_version = 1
name = "card"
target = "src/lib/components"

[inputs.name]
type = "string"
example = "ExampleCard"

[inputs.tests]
type = "bool"

[[variants]]
name = "svelte"
when = { framework = "svelte" }

[[files]]
path = "example-card/example-card.test.ts"
when = "tests"
"#;

	fn pack(piece: &str, files: &[(&str, &str)]) -> Pack {
		let mut all = BTreeMap::from([
			("pack.toml".to_owned(), PACK.as_bytes().to_vec()),
			("pieces/card/piece.toml".to_owned(), piece.as_bytes().to_vec()),
		]);
		for (path, text) in files {
			all.insert(format!("pieces/card/files/{path}"), text.as_bytes().to_vec());
		}
		Pack::from_files(all).unwrap()
	}

	#[test]
	fn render_examples_should_list_the_files_of_every_variant_with_bools_on_and_off() {
		let pack = pack(
			PIECE,
			&[
				("svelte/example-card/example-card.svelte", "<p>ExampleCard</p>\n"),
				(
					"svelte/example-card/example-card.test.ts",
					"// @cuilo if stack.svelte\nok\n// @cuilo end\n",
				),
			],
		);

		let rendered = pack.render_examples().unwrap();

		assert_eq!(
			rendered,
			[ExampleRender {
				piece: Name::new("card").unwrap(),
				variant: Some(Name::new("svelte").unwrap()),
				files: vec![
					RelPath::new("src/lib/components/example-card/example-card.svelte").unwrap(),
					RelPath::new("src/lib/components/example-card/example-card.test.ts").unwrap(),
				],
			}]
		);
	}

	#[test]
	fn render_examples_should_report_every_variant_that_fails() {
		let piece =
			format!("{PIECE}\n[[variants]]\nname = \"astro\"\nwhen = {{ framework = \"astro\" }}\ntarget = \"src/pages\"\n");
		let pack = pack(
			&piece,
			&[
				("svelte/example-card/example-card.svelte", "<p>ExampleCard</p>\n"),
				("svelte/example-card/example-card.test.ts", "ok\n"),
				("astro/example-card/example-card.astro", "<p>ExampleCard</p>\n"),
				("astro/example-card/example-card.test.ts", "ok\n"),
			],
		);

		let errors = pack.render_examples().unwrap_err();

		assert_eq!(
			errors.iter().map(ToString::to_string).collect::<Vec<_>>(),
			[
				"piece `card` in variant `astro` fails with example inputs: it writes `src/pages/example-card/example-card.astro`, which `permissions.write` in `pack.toml` does not allow"
			]
		);
	}

	#[test]
	fn render_examples_should_refuse_files_outside_the_write_permission() {
		let piece = PIECE.replace("target = \"src/lib/components\"", "target = \"lib\"");
		let pack = pack(
			&piece,
			&[
				("svelte/example-card/example-card.svelte", "x\n"),
				("svelte/example-card/example-card.test.ts", "ok\n"),
			],
		);

		let errors = pack.render_examples().unwrap_err();

		assert_eq!(
			errors[0].to_string(),
			"piece `card` in variant `svelte` fails with example inputs: it writes `lib/example-card/example-card.svelte`, which `permissions.write` in `pack.toml` does not allow"
		);
	}
}
