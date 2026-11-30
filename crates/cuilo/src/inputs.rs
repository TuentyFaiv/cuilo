//! Piece inputs from the command line, and prompts for the ones still missing.

use anyhow::{anyhow, bail};
use cuilo_core::model::{Input, Name, PieceManifest, StringDefault};
use cuilo_core::{Value, Values};

use crate::ui::printable_line;

/// Values from the positional name and `key=value` pairs, typed by what the piece declares.
pub fn parse(manifest: &PieceManifest, name: Option<&str>, pairs: &[String]) -> anyhow::Result<Values> {
	let mut values = Values::new();
	if let Some(name) = name {
		if !manifest.inputs.contains_key("name") {
			bail!(
				"piece `{}` has no `name` input; pass inputs with -i key=value",
				manifest.name
			);
		}
		values.insert("name".to_owned(), Value::String(name.to_owned()));
	}
	for pair in pairs {
		let (key, text) = pair
			.split_once('=')
			.ok_or_else(|| anyhow!("expected key=value, found `{pair}`"))?;
		let value = match manifest.inputs.get(key) {
			Some(Input::Bool { .. }) => Value::Bool(match text.to_ascii_lowercase().as_str() {
				"true" | "yes" | "y" | "1" | "on" => true,
				"false" | "no" | "n" | "0" | "off" => false,
				_ => bail!("`{key}` is true or false, not `{text}`"),
			}),
			Some(Input::Number { .. }) => Value::Number(
				text
					.parse()
					.map_err(|_| anyhow!("`{key}` is a whole number, not `{text}`"))?,
			),
			_ => Value::String(text.to_owned()),
		};
		values.insert(key.to_owned(), value);
	}
	Ok(values)
}

/// Asks with `ask` for each input of `variant` that has no value: those without a default, then those whose default
/// derives from another input, offering the derived value, which an empty answer keeps.
pub fn prompt_missing(
	manifest: &PieceManifest,
	variant: Option<&Name>,
	values: &mut Values,
	mut ask: impl FnMut(&str) -> anyhow::Result<String>,
) -> anyhow::Result<()> {
	let (derived, own): (Vec<_>, Vec<_>) = manifest
		.inputs_for(variant)
		.partition(|(_, input)| input.derived_default().is_some());
	for (key, input) in own.into_iter().chain(derived) {
		if values.contains_key(key) {
			continue;
		}
		let offered = match input.derived_default() {
			Some(derived) => match text_value(manifest, values, &derived.from) {
				Some(source) => Some(derived.transform.apply(source)),
				None => continue,
			},
			None => None,
		};
		let (question, has_default, choices) = match input {
			Input::String {
				prompt,
				description,
				default,
				..
			} => (prompt.clone().or_else(|| description.clone()), default.is_some(), None),
			Input::Enum {
				prompt,
				description,
				default,
				choices,
				..
			} => (
				prompt.clone().or_else(|| description.clone()),
				default.is_some(),
				Some(choices.clone()),
			),
			Input::Number {
				prompt,
				description,
				default,
				..
			} => (prompt.clone().or_else(|| description.clone()), default.is_some(), None),
			Input::Bool { .. } => continue,
		};
		if has_default && offered.is_none() {
			continue;
		}
		let label = question.map_or_else(|| key.clone(), |question| question.trim_end_matches('.').to_owned());
		let hint = match (&offered, &choices) {
			(Some(offered), _) => format!(" [{offered}]"),
			(None, Some(choices)) => format!(" ({})", choices.join(", ")),
			(None, None) => String::new(),
		};
		let answer = ask(&format!("{}{}: ", printable_line(&label), printable_line(&hint)))?;
		if answer.is_empty() {
			if offered.is_some() {
				continue;
			}
			bail!("`{key}` is required");
		}
		let pair = format!("{key}={answer}");
		values.extend(parse(manifest, None, &[pair])?);
	}
	Ok(())
}

/// The text the input `name` has so far: its value, else its own text default.
fn text_value<'a>(manifest: &'a PieceManifest, values: &'a Values, name: &str) -> Option<&'a str> {
	match (values.get(name), manifest.inputs.get(name)) {
		(Some(Value::String(text)), _)
		| (
			None,
			Some(Input::String {
				default: Some(StringDefault::Text(text)),
				..
			}),
		) => Some(text),
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// An atom with a `name`, and an `app` for `swiftui` only.
	const ATOM: &str = r#"{"schema_version": 1, "name": "atom", "target": "src",
		"inputs": {
			"name": {"type": "string", "prompt": "Component name", "example": "ExampleAtom"},
			"app": {"type": "string", "prompt": "App name", "example": "ExampleApp", "variants": ["swiftui"]},
			"tests": {"type": "bool"}
		},
		"variants": [{"name": "svelte"}, {"name": "swiftui"}]}"#;

	/// A resource whose `plural` derives from `name`.
	const RESOURCE: &str = r#"{"schema_version": 1, "name": "resource", "target": "src",
		"inputs": {
			"name": {"type": "string", "prompt": "Singular name", "example": "ExampleItem"},
			"plural": {"type": "string", "prompt": "Plural name", "example": "ExampleItems",
				"default": {"from": "name", "transform": "plural"}}
		}}"#;

	/// The questions asked for `manifest`'s `variant` given `values`, answering each with the next of `answers`,
	/// and the values afterwards.
	fn prompted(
		manifest: &str,
		variant: Option<&str>,
		values: &[(&str, &str)],
		answers: &[&str],
	) -> (Vec<String>, Values) {
		let manifest: PieceManifest = serde_json::from_str(manifest).unwrap();
		let variant = variant.map(|variant| Name::new(variant).unwrap());
		let mut values: Values = values
			.iter()
			.map(|(name, value)| ((*name).to_owned(), Value::String((*value).to_owned())))
			.collect();
		let mut questions = Vec::new();
		let mut answers = answers.iter();
		prompt_missing(&manifest, variant.as_ref(), &mut values, |question| {
			questions.push(question.to_owned());
			Ok(answers.next().map(ToString::to_string).unwrap_or_default())
		})
		.unwrap();
		(questions, values)
	}

	#[test]
	fn prompt_missing_should_ask_only_for_the_chosen_variant_s_inputs() {
		let (svelte, _) = prompted(ATOM, Some("svelte"), &[], &["badge"]);
		let (swiftui, values) = prompted(ATOM, Some("swiftui"), &[], &["Shop", "badge"]);

		assert_eq!(svelte, ["Component name: "]);
		assert_eq!(swiftui, ["App name: ", "Component name: "]);
		assert_eq!(values["app"], Value::String("Shop".to_owned()));
	}

	#[test]
	fn prompt_missing_should_offer_a_derived_default_that_an_empty_answer_keeps() {
		let (questions, kept) = prompted(RESOURCE, None, &[], &["blog-post", ""]);
		let (_, typed) = prompted(RESOURCE, None, &[("name", "person")], &["persons"]);

		assert_eq!(questions, ["Singular name: ", "Plural name [blog-posts]: "]);
		assert!(!kept.contains_key("plural"), "{kept:?}");
		assert_eq!(typed["plural"], Value::String("persons".to_owned()));
	}
}
