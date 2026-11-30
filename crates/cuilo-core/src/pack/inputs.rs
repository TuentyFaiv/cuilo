//! Resolves the values given to a piece against its inputs.

use std::collections::BTreeMap;

use crate::model::{Input, Name, Stack, StringDefault, Value, Values, or_list, words};
use crate::template::Expr;

const MAX_TEXT_LEN: usize = 256;

/// Why the given values do not fit the piece's inputs.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InputError {
	/// A value for an input the piece does not have.
	#[error("unknown input `{0}`")]
	Unknown(String),
	/// A value for an input of other variants than the one the piece renders with.
	#[error("input `{name}` does not apply to the `{variant}` variant, only to {}", or_list(.variants))]
	NotForVariant {
		/// Input name.
		name: String,
		/// The variant the piece renders with.
		variant: String,
		/// The variants the input applies to.
		variants: Vec<Name>,
	},
	/// A required input without a value.
	#[error("input `{0}` is required")]
	Missing(String),
	/// A value of the wrong type.
	#[error("input `{name}` expects {expected}")]
	WrongType {
		/// Input name.
		name: String,
		/// Expected type.
		expected: &'static str,
	},
	/// An enum value outside its choices.
	#[error("input `{name}` must be one of: {choices}")]
	NotAChoice {
		/// Input name.
		name: String,
		/// Allowed values.
		choices: String,
	},
	/// A number outside its bounds.
	#[error("input `{name}` must be between {min} and {max}")]
	OutOfRange {
		/// Input name.
		name: String,
		/// Lower bound.
		min: i64,
		/// Upper bound.
		max: i64,
	},
	/// An identifier with characters other than letters, digits, spaces, `-` and `_`, or the `.` and `/`
	/// its example uses.
	#[error(
		"input `{0}` must be an identifier: letters, digits, spaces, `-` or `_` (and `.` or `/` where its example uses them), starting with a letter"
	)]
	NotAnIdentifier(String),
	/// Text with control characters or over the length limit.
	#[error("input `{0}` must be single-line text up to {MAX_TEXT_LEN} characters")]
	InvalidText(String),
}

/// Checks `given` against the inputs that apply to `variant`, filling in defaults, some of which depend on `stack`
/// and some on other inputs; the inputs of other variants get no value.
pub(crate) fn resolve(
	inputs: &BTreeMap<String, Input>,
	given: &Values,
	stack: &Stack,
	variant: Option<&Name>,
) -> Result<Values, InputError> {
	for name in given.keys() {
		let input = inputs.get(name).ok_or_else(|| InputError::Unknown(name.clone()))?;
		if !input.applies_to(variant) {
			return Err(InputError::NotForVariant {
				name: name.clone(),
				variant: variant.map(ToString::to_string).unwrap_or_default(),
				variants: input.variants().to_vec(),
			});
		}
	}

	let applying = || inputs.iter().filter(|(_, input)| input.applies_to(variant));
	let mut values = Values::new();
	for (name, input) in applying().filter(|(_, input)| input.derived_default().is_none()) {
		let value = match given.get(name) {
			Some(value) => check(name, input, value)?,
			None => default(input, stack).ok_or_else(|| InputError::Missing(name.clone()))?,
		};
		values.insert(name.clone(), value);
	}
	for (name, input) in applying() {
		let Some(derived) = input.derived_default() else {
			continue;
		};
		let value = match (given.get(name), values.get(&derived.from)) {
			(Some(value), _) => value.clone(),
			(None, Some(Value::String(source))) => Value::String(derived.transform.apply(source)),
			(None, _) => return Err(InputError::Missing(name.clone())),
		};
		values.insert(name.clone(), check(name, input, &value)?);
	}
	Ok(values)
}

fn default(input: &Input, stack: &Stack) -> Option<Value> {
	match input {
		Input::String {
			default: Some(StringDefault::Text(text)),
			..
		} => Some(Value::String(text.clone())),
		Input::String { .. } => None,
		Input::Enum { default, .. } => default.clone().map(Value::String),
		Input::Bool {
			default_when: Some(condition),
			..
		} => Some(Value::Bool(
			Expr::parse(condition).is_ok_and(|condition| condition.eval(&stack.condition_values())),
		)),
		Input::Bool { default, .. } => Some(Value::Bool(default.unwrap_or(false))),
		Input::Number { default, .. } => default.map(Value::Number),
	}
}

/// Checks `value` against `input`, the input named `name`.
pub(super) fn check(name: &str, input: &Input, value: &Value) -> Result<Value, InputError> {
	let wrong = |expected| InputError::WrongType {
		name: name.to_owned(),
		expected,
	};
	match (input, value) {
		(Input::String { example, .. }, Value::String(text)) => {
			let identifier = example.as_deref().filter(|example| words(example).len() >= 2);
			if identifier.is_some_and(|example| !is_identifier(text, example)) {
				return Err(InputError::NotAnIdentifier(name.to_owned()));
			}
			if text.chars().count() > MAX_TEXT_LEN || text.chars().any(char::is_control) {
				return Err(InputError::InvalidText(name.to_owned()));
			}
			Ok(value.clone())
		}
		(Input::Bool { .. }, Value::Bool(_)) => Ok(value.clone()),
		(Input::Enum { choices, .. }, Value::String(choice)) => {
			if choices.contains(choice) {
				Ok(value.clone())
			} else {
				Err(InputError::NotAChoice {
					name: name.to_owned(),
					choices: choices.join(", "),
				})
			}
		}
		(Input::Number { min, max, .. }, Value::Number(number)) => {
			let (min, max) = (min.unwrap_or(i64::MIN), max.unwrap_or(i64::MAX));
			if (min..=max).contains(number) {
				Ok(value.clone())
			} else {
				Err(InputError::OutOfRange {
					name: name.to_owned(),
					min,
					max,
				})
			}
		}
		(Input::String { .. }, _) => Err(wrong("text")),
		(Input::Bool { .. }, _) => Err(wrong("true or false")),
		(Input::Enum { .. }, _) => Err(wrong("one of its choices")),
		(Input::Number { .. }, _) => Err(wrong("a whole number")),
	}
}

fn is_identifier(text: &str, example: &str) -> bool {
	let separator = |c: char| matches!(c, '.' | '/') && example.contains(c);
	text.starts_with(|c: char| c.is_ascii_alphabetic())
		&& text
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_') || separator(c))
		&& !text.split(separator).any(str::is_empty)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Inputs as `piece.toml` declares them under `[inputs]`.
	fn declared(toml: &str) -> BTreeMap<String, Input> {
		toml::from_str(toml).unwrap()
	}

	fn inputs() -> BTreeMap<String, Input> {
		declared(
			"[name]\ntype = \"string\"\nexample = \"MyExample\"\n\
			 [styled]\ntype = \"bool\"\n\
			 [style]\ntype = \"enum\"\nchoices = [\"css\", \"scss\"]\ndefault = \"css\"\n",
		)
	}

	fn given(name: &str) -> Values {
		Values::from([("name".to_owned(), Value::String(name.to_owned()))])
	}

	fn text(value: &str) -> Value {
		Value::String(value.to_owned())
	}

	fn resolve_any(inputs: &BTreeMap<String, Input>, given: &Values) -> Result<Values, InputError> {
		resolve(inputs, given, &Stack::default(), None)
	}

	#[test]
	fn resolve_should_fill_defaults() {
		let values = resolve_any(&inputs(), &given("User Card")).unwrap();

		assert_eq!(values.get("style"), Some(&text("css")));
	}

	#[test]
	fn resolve_should_default_bools_to_false() {
		let values = resolve_any(&inputs(), &given("Card")).unwrap();

		assert_eq!(values.get("styled"), Some(&Value::Bool(false)));
	}

	#[test]
	fn resolve_should_require_inputs_without_default() {
		assert_eq!(
			resolve_any(&inputs(), &Values::new()),
			Err(InputError::Missing("name".to_owned()))
		);
	}

	#[test]
	fn resolve_should_reject_unknown_input() {
		let mut values = given("Card");
		values.insert("extra".to_owned(), Value::Bool(true));

		assert_eq!(
			resolve_any(&inputs(), &values),
			Err(InputError::Unknown("extra".to_owned()))
		);
	}

	#[test]
	fn resolve_should_reject_path_like_identifier() {
		assert_eq!(
			resolve_any(&inputs(), &given("../evil")),
			Err(InputError::NotAnIdentifier("name".to_owned()))
		);
	}

	fn module_input() -> BTreeMap<String, Input> {
		declared("[module]\ntype = \"string\"\nexample = \"example.com/app\"\n")
	}

	#[test]
	fn default_when_should_follow_the_stack() {
		let inputs = declared("[tests]\ntype = \"bool\"\ndefault = true\ndefault_when = \"stack.vitest || stack.rust\"\n");
		let mut vitest = Stack::default();
		vitest.insert(crate::model::Fact::Testing, "vitest");

		let with = resolve(&inputs, &Values::new(), &vitest, None).unwrap();
		let without = resolve_any(&inputs, &Values::new()).unwrap();
		let chosen = resolve_any(&inputs, &Values::from([("tests".to_owned(), Value::Bool(true))])).unwrap();

		assert_eq!(with["tests"], Value::Bool(true));
		assert_eq!(without["tests"], Value::Bool(false));
		assert_eq!(chosen["tests"], Value::Bool(true));
	}

	fn module(value: &str) -> Result<Values, InputError> {
		resolve_any(&module_input(), &Values::from([("module".to_owned(), text(value))]))
	}

	#[test]
	fn resolve_should_allow_separators_the_example_uses() {
		assert!(module("github.com/acme/shop").is_ok());
		assert!(resolve_any(&inputs(), &given("acme.card")).is_err());
	}

	#[test]
	fn resolve_should_reject_empty_segments_between_separators() {
		for value in ["github.com//shop", "github.com/../etc", "github.com/shop/"] {
			assert_eq!(
				module(value),
				Err(InputError::NotAnIdentifier("module".to_owned())),
				"{value}"
			);
		}
	}

	#[test]
	fn resolve_should_reject_value_outside_choices() {
		let mut values = given("Card");
		values.insert("style".to_owned(), text("less"));

		assert!(matches!(
			resolve_any(&inputs(), &values),
			Err(InputError::NotAChoice { .. })
		));
	}

	/// An atom's inputs: `app` for `swiftui` and `flutter`, `package` for both Compose variants.
	fn atom() -> BTreeMap<String, Input> {
		declared(
			"[name]\ntype = \"string\"\nexample = \"ExampleAtom\"\n\
			 [app]\ntype = \"string\"\nexample = \"ExampleApp\"\ndefault = \"app\"\nvariants = [\"swiftui\", \"flutter\"]\n\
			 [package]\ntype = \"string\"\nexample = \"com.example.app\"\ndefault = \"com.example.app\"\n\
			 variants = [\"compose\", \"compose-multiplatform\"]\n",
		)
	}

	fn variant(name: &str) -> Name {
		Name::new(name).unwrap()
	}

	#[test]
	fn resolve_should_give_values_only_to_the_inputs_of_the_chosen_variant() {
		let svelte = resolve(&atom(), &given("Badge"), &Stack::default(), Some(&variant("svelte"))).unwrap();
		let compose = resolve(&atom(), &given("Badge"), &Stack::default(), Some(&variant("compose"))).unwrap();

		assert_eq!(svelte.keys().collect::<Vec<_>>(), ["name"]);
		assert_eq!(compose.keys().collect::<Vec<_>>(), ["name", "package"]);
		assert_eq!(compose["package"], text("com.example.app"));
	}

	#[test]
	fn resolve_should_refuse_an_input_of_another_variant_naming_the_variant() {
		let mut values = given("Badge");
		values.insert("package".to_owned(), text("dev.acme.shop"));

		let error = resolve(&atom(), &values, &Stack::default(), Some(&variant("svelte"))).unwrap_err();

		assert_eq!(
			error.to_string(),
			"input `package` does not apply to the `svelte` variant, only to `compose` or `compose-multiplatform`"
		);
		assert!(
			resolve(
				&atom(),
				&values,
				&Stack::default(),
				Some(&variant("compose-multiplatform"))
			)
			.is_ok()
		);
	}

	/// A resource's `name`, and `plural` derived from it.
	fn resource() -> BTreeMap<String, Input> {
		declared(
			"[name]\ntype = \"string\"\nexample = \"ExampleItem\"\n\
			 [plural]\ntype = \"string\"\nexample = \"ExampleItems\"\ndefault = { from = \"name\", transform = \"plural\" }\n",
		)
	}

	#[test]
	fn a_derived_default_should_follow_its_input_unless_given() {
		let derived = resolve_any(&resource(), &given("blog-post")).unwrap();
		let mut values = given("person");
		values.insert("plural".to_owned(), text("persons"));
		let given_plural = resolve_any(&resource(), &values).unwrap();

		assert_eq!(derived["plural"], text("blog-posts"));
		assert_eq!(
			resolve_any(&resource(), &given("Category")).unwrap()["plural"],
			text("Categories")
		);
		assert_eq!(given_plural["plural"], text("persons"));
		assert_eq!(
			resolve_any(&resource(), &Values::new()),
			Err(InputError::Missing("name".to_owned()))
		);
	}

	#[test]
	fn a_derived_default_should_be_checked_like_a_given_value() {
		let long = "a".repeat(MAX_TEXT_LEN);

		assert_eq!(
			resolve_any(&resource(), &given(&long)),
			Err(InputError::InvalidText("plural".to_owned()))
		);
	}
}
