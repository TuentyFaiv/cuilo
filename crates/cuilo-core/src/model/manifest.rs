//! `pack.toml` and `piece.toml`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use semver::Version;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::model::{Glob, PackRef, PieceRef, VersionRange};

/// The only manifest schema version this build reads.
pub const SCHEMA_VERSION: u32 = 1;

/// A pack, piece or variant name: lowercase letters, digits and `-`, starting with a letter.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(String);

/// Why a name was rejected.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("`{0}` must be 1-64 lowercase letters, digits or `-`, starting with a letter")]
pub struct NameError(String);

impl Name {
	/// Validates `name`.
	pub fn new(name: &str) -> Result<Self, NameError> {
		let valid = (1..=64).contains(&name.len())
			&& name.starts_with(|c: char| c.is_ascii_lowercase())
			&& name
				.chars()
				.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
			&& !name.ends_with('-')
			&& !name.contains("--");
		if valid {
			Ok(Self(name.to_owned()))
		} else {
			Err(NameError(name.to_owned()))
		}
	}

	/// The name as written.
	#[must_use]
	pub fn as_str(&self) -> &str {
		&self.0
	}
}

impl fmt::Display for Name {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.0)
	}
}

impl fmt::Debug for Name {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(&self.0, f)
	}
}

impl Serialize for Name {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serializer.serialize_str(&self.0)
	}
}

impl<'de> Deserialize<'de> for Name {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		let text = Cow::<str>::deserialize(deserializer)?;
		Self::new(&text).map_err(serde::de::Error::custom)
	}
}

impl JsonSchema for Name {
	fn schema_name() -> Cow<'static, str> {
		"Name".into()
	}

	fn json_schema(_: &mut SchemaGenerator) -> Schema {
		json_schema!({
			"type": "string",
			"pattern": "^[a-z](?:[a-z0-9]|-(?=[a-z0-9])){0,63}$"
		})
	}
}

/// A language tag that translations are keyed by: lowercase, such as `es-mx` or `pt-br`.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Locale(String);

/// Why a locale was rejected.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error(
	"`{0}` must be a lowercase language tag such as `es-mx`: a 2- or 3-letter language, then `-` parts of 2 to 8 letters or digits"
)]
pub struct LocaleError(String);

impl Locale {
	/// Validates `locale`.
	pub fn new(locale: &str) -> Result<Self, LocaleError> {
		let mut parts = locale.split('-');
		let language = parts
			.next()
			.is_some_and(|part| (2..=3).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_lowercase()));
		let rest = parts.all(|part| {
			(2..=8).contains(&part.len())
				&& part
					.bytes()
					.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
		});
		if language && rest && locale.len() <= 35 {
			Ok(Self(locale.to_owned()))
		} else {
			Err(LocaleError(locale.to_owned()))
		}
	}

	/// The tag as written.
	#[must_use]
	pub fn as_str(&self) -> &str {
		&self.0
	}

	/// The locale a POSIX locale setting names, such as `es-mx` for `es_MX.UTF-8` or `pt-br` for `pt_BR@latin`;
	/// `None` for `C`, `POSIX` and anything that is not a language tag.
	#[must_use]
	pub fn from_posix(setting: &str) -> Option<Self> {
		let tag = setting.split(['.', '@']).next().unwrap_or_default();
		if matches!(tag, "C" | "POSIX") {
			return None;
		}
		Self::new(&tag.replace('_', "-").to_ascii_lowercase()).ok()
	}

	/// The language alone, e.g. `es` for `es-mx`.
	#[must_use]
	pub fn language(&self) -> &str {
		self.0.split('-').next().unwrap_or(&self.0)
	}

	/// The one of `available` to show a reader in this locale: the same tag, else its language alone, else the
	/// first other tag of the same language in order, so `es` and `es-ar` readers get `es-mx`; `None` when none
	/// shares the language.
	#[must_use]
	pub fn best_match<'a>(&self, available: impl IntoIterator<Item = &'a Self>) -> Option<&'a Self> {
		let mut same_language: Vec<&Self> = available
			.into_iter()
			.filter(|locale| locale.language() == self.language())
			.collect();
		same_language.sort();
		let exact = same_language.iter().find(|locale| *locale == &self);
		let language = same_language.iter().find(|locale| locale.as_str() == self.language());
		exact.or(language).or(same_language.first()).copied()
	}
}

impl fmt::Display for Locale {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.0)
	}
}

impl fmt::Debug for Locale {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(&self.0, f)
	}
}

impl Serialize for Locale {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serializer.serialize_str(&self.0)
	}
}

impl<'de> Deserialize<'de> for Locale {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		let text = Cow::<str>::deserialize(deserializer)?;
		Self::new(&text).map_err(serde::de::Error::custom)
	}
}

impl JsonSchema for Locale {
	fn schema_name() -> Cow<'static, str> {
		"Locale".into()
	}

	fn json_schema(_: &mut SchemaGenerator) -> Schema {
		json_schema!({
			"description": "A lowercase language tag, such as `es-mx` for Mexican Spanish or `pt-br` for Brazilian Portuguese.",
			"type": "string",
			"pattern": "^[a-z]{2,3}(?:-[a-z0-9]{2,8})*$",
			"maxLength": 35
		})
	}
}

/// `pack.toml`: a pack's name, version and permissions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PackManifest {
	/// Manifest format version; must be `1`.
	pub schema_version: u32,
	/// Lowercase letters, digits and `-`, starting with a letter.
	pub name: Name,
	/// Semantic version of the pack.
	pub version: Version,
	/// One-line summary.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
	/// What the pack is for, as many as apply: `ui`, `backend`, `mobile` or `desktop`, each once, e.g.
	/// `["ui", "mobile"]`. The pack directory lists the pack under each kind.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	#[schemars(extend("uniqueItems" = true))]
	pub kinds: Vec<PackKind>,
	/// SPDX license expression.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub license: Option<String>,
	/// What the pack may do in a project.
	#[serde(default)]
	pub permissions: Permissions,
	/// Other packs this one builds on, each with the versions it accepts in Cargo's syntax, such as
	/// `"@acme/base" = "^1.2"`. A key is `@namespace/pack`, a pack in a namespace of the project's `sources`, or
	/// `official:<name>`, a pack built into cuilo. When the pack loads or updates, cuilo keeps the version
	/// `cuilo.lock` has while every pack's range accepts it, else takes the highest one that does, and records it in
	/// `cuilo.lock`. Pieces can then require their pieces, e.g. `requires = ["@acme/base/button"]`.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub requires: BTreeMap<PackRef, VersionRange>,
	/// Code changes applied when an update crosses a version.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub migrations: Vec<Migration>,
	/// The pack's text in other languages, by locale, e.g. `[translations.es-mx]`. Readers in that locale see it,
	/// and the English text where it gives none.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub translations: BTreeMap<Locale, PackTranslation>,
}

/// What a pack is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PackKind {
	/// User interface code, such as components, screens and their styles, on any platform.
	Ui,
	/// Server code, such as HTTP routes, middleware, errors and database access.
	Backend,
	/// Code for phone and tablet apps, e.g. with Swift, Flutter or Jetpack Compose.
	Mobile,
	/// Code for desktop apps on Windows, macOS or Linux, e.g. with Flutter, Compose Multiplatform or Dioxus.
	Desktop,
}

impl PackKind {
	/// The kind as `pack.toml` writes it.
	#[must_use]
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Ui => "ui",
			Self::Backend => "backend",
			Self::Mobile => "mobile",
			Self::Desktop => "desktop",
		}
	}
}

/// A pack's text in one locale.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PackTranslation {
	/// The pack's `description` in this locale; the pack must have a `description`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
}

/// A piece's text in one locale.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PieceTranslation {
	/// The piece's `description` in this locale; the piece must have a `description`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
	/// Input descriptions in this locale, by input name, e.g. ``name = "Nombre del componente, p. ej.
	/// `status-badge`."``. Each must name an input of the piece that has a `description`.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub inputs: BTreeMap<String, String>,
	/// Step texts in this locale, by the step's `id`, e.g. ``mount-routes = "Monta las rutas con
	/// `app.route(…)`."``; may contain examples, which are replaced as in the English text. Each must name a step
	/// of the piece.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub steps: BTreeMap<Name, String>,
}

/// A change to project code made when an update crosses `to`, shown in the plan like any other change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Migration {
	/// Runs when updating from a version below this one to this one or later.
	pub to: Version,
	/// What it changes, for the plan.
	pub description: String,
	/// Project files it runs on; they must also be in `permissions.write`.
	pub files: Vec<Glob>,
	/// Renames an identifier, matching whole words only.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub rename: Option<Rename>,
	/// An ast-grep rule file in the pack, e.g. `migrations/2.0.0.yml`; needs the `ast-grep` program.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub ast_grep: Option<String>,
}

/// Old and new identifier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rename {
	/// Identifier to replace.
	pub from: String,
	/// Its replacement.
	pub to: String,
}

/// What a pack may do; granted by the user on install.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
	/// Paths the pack may create or modify.
	#[serde(default)]
	pub write: Vec<Glob>,
	/// External commands the pack may run.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub commands: Vec<String>,
	/// Whether the pack may add dependencies.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub dependencies: bool,
}

/// `piece.toml`: one piece's inputs, templates and patches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PieceManifest {
	/// Manifest format version; must be `1`.
	pub schema_version: u32,
	/// Must match its folder; lowercase letters, digits and `-`.
	pub name: Name,
	/// What the piece is for.
	#[serde(default)]
	pub kind: PieceKind,
	/// One-line summary.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
	/// Default output folder, relative to the project root; may contain examples. Empty for the root.
	pub target: String,
	/// Inputs by name.
	#[serde(default)]
	pub inputs: BTreeMap<String, Input>,
	/// Stack-specific template sets, tried in order.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub variants: Vec<Variant>,
	/// Conditions for individual template files.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub files: Vec<FileRule>,
	/// Edits to existing project files.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub patches: Vec<PatchSpec>,
	/// Setup the user does after `cuilo add`, such as mounting new routes; listed as next steps unless
	/// cuilo applies the step's own patches.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub steps: Vec<Step>,
	/// Pieces this one builds on, added first when the project lacks them: a piece of the same pack, e.g.
	/// `error`, or of a pack in `[requires]` of `pack.toml`, e.g. `@acme/base/button`.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub requires: Vec<PieceRef>,
	/// Packages the generated code imports.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub dependencies: Vec<Dependency>,
	/// The piece's description, input descriptions and steps in other languages, by locale, e.g.
	/// `[translations.es-mx]`. Readers in that locale see them, and the English text where they give none.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub translations: BTreeMap<Locale, PieceTranslation>,
}

impl PieceManifest {
	/// The inputs that apply to `variant`, the one the piece renders with, by name.
	pub fn inputs_for<'a>(&'a self, variant: Option<&'a Name>) -> impl Iterator<Item = (&'a String, &'a Input)> {
		self.inputs.iter().filter(move |(_, input)| input.applies_to(variant))
	}

	/// `step`'s text for a reader in `locale`: the translation [`Locale::best_match`] picks among those that give
	/// this step, else the English text.
	#[must_use]
	pub fn step_text<'a>(&'a self, step: &'a Step, locale: Option<&Locale>) -> &'a str {
		let (Some(locale), Some(id)) = (locale, &step.id) else {
			return &step.text;
		};
		let translated = self
			.translations
			.iter()
			.filter(|(_, translation)| translation.steps.contains_key(id))
			.map(|(locale, _)| locale);
		locale
			.best_match(translated)
			.and_then(|chosen| self.translations.get(chosen)?.steps.get(id))
			.map_or(&step.text, String::as_str)
	}
}

/// What a piece is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PieceKind {
	/// A code module such as a component, model or middleware.
	#[default]
	Piece,
	/// A saved set of answers for other pieces.
	Preset,
	/// Project configuration such as lint or CI settings.
	Config,
}

/// One input of a piece.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
	/// Text; with a multi-word `example`, an identifier replaced in every case form.
	String {
		/// Shown in help and schemas.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		description: Option<String>,
		/// Question asked when no value is given.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		prompt: Option<String>,
		/// Text in the templates that this input replaces.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		example: Option<String>,
		/// Value used when none is given: a text, or one derived from another input, e.g. `{ from = "name",
		/// transform = "plural" }`.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		default: Option<StringDefault>,
		/// Variants it applies to, e.g. `["compose", "compose-multiplatform"]`; empty for every variant. Only the
		/// chosen variant's inputs are asked for, checked and recorded in `cuilo.lock`.
		#[serde(default, skip_serializing_if = "Vec::is_empty")]
		variants: Vec<Name>,
	},
	/// `true` or `false`, for conditions.
	Bool {
		/// Shown in help and schemas.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		description: Option<String>,
		/// Question asked when no value is given.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		prompt: Option<String>,
		/// Value used when none is given.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		default: Option<bool>,
		/// Condition on the project's stack that gives the default instead, e.g. `stack.vitest`.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		default_when: Option<String>,
		/// Variants it applies to; empty for every variant.
		#[serde(default, skip_serializing_if = "Vec::is_empty")]
		variants: Vec<Name>,
	},
	/// One of a fixed set of choices, for conditions.
	Enum {
		/// Shown in help and schemas.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		description: Option<String>,
		/// Question asked when no value is given.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		prompt: Option<String>,
		/// Allowed values.
		choices: Vec<String>,
		/// Value used when none is given.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		default: Option<String>,
		/// Variants it applies to; empty for every variant.
		#[serde(default, skip_serializing_if = "Vec::is_empty")]
		variants: Vec<Name>,
	},
	/// A whole number.
	Number {
		/// Shown in help and schemas.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		description: Option<String>,
		/// Question asked when no value is given.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		prompt: Option<String>,
		/// Number in the templates that this input replaces.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		example: Option<i64>,
		/// Value used when none is given.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		default: Option<i64>,
		/// Smallest allowed value.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		min: Option<i64>,
		/// Largest allowed value.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		max: Option<i64>,
		/// Variants it applies to; empty for every variant.
		#[serde(default, skip_serializing_if = "Vec::is_empty")]
		variants: Vec<Name>,
	},
}

impl Input {
	/// Help text.
	#[must_use]
	pub fn description(&self) -> Option<&str> {
		match self {
			Self::String { description, .. }
			| Self::Bool { description, .. }
			| Self::Enum { description, .. }
			| Self::Number { description, .. } => description.as_deref(),
		}
	}

	/// The variants it applies to; empty for every variant.
	#[must_use]
	pub fn variants(&self) -> &[Name] {
		match self {
			Self::String { variants, .. }
			| Self::Bool { variants, .. }
			| Self::Enum { variants, .. }
			| Self::Number { variants, .. } => variants,
		}
	}

	/// Whether it applies to `variant`, the one the piece renders with; `None` for a piece without variants.
	#[must_use]
	pub fn applies_to(&self, variant: Option<&Name>) -> bool {
		let variants = self.variants();
		variants.is_empty() || variant.is_some_and(|variant| variants.contains(variant))
	}

	/// The default derived from another input, if it has one.
	#[must_use]
	pub fn derived_default(&self) -> Option<&DerivedDefault> {
		match self {
			Self::String {
				default: Some(StringDefault::Derived(derived)),
				..
			} => Some(derived),
			_ => None,
		}
	}
}

/// A string input's default: a text, or a value derived from another input.
///
/// Written as a string for a text and as `{ from = "<input>", transform = "<transform>" }` for a derived value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum StringDefault {
	/// This text.
	Text(String),
	/// Another input's value with a transform applied.
	Derived(DerivedDefault),
}

impl<'de> Deserialize<'de> for StringDefault {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		struct DefaultVisitor;

		impl<'de> serde::de::Visitor<'de> for DefaultVisitor {
			type Value = StringDefault;

			fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
				f.write_str("a text, or `{ from = \"<input>\", transform = \"plural\" }`")
			}

			fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<StringDefault, E> {
				Ok(StringDefault::Text(text.to_owned()))
			}

			fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<StringDefault, A::Error> {
				DerivedDefault::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(StringDefault::Derived)
			}
		}

		deserializer.deserialize_any(DefaultVisitor)
	}
}

/// A default derived from another input's value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DerivedDefault {
	/// The input whose value it starts from, e.g. `name`: another string input of the piece, with no derived
	/// default of its own, that applies to every variant this one does.
	pub from: String,
	/// What is done to that value.
	pub transform: Transform,
}

/// A change made to one input's value to give another's default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Transform {
	/// The English plural of the last word, keeping its case and the rest of the value: `blog-post` →
	/// `blog-posts`, `Category` → `Categories`, `box` → `boxes`, `person` → `people`. Words that are already
	/// plural or have no plural, like `news`, stay as they are.
	Plural,
}

impl Transform {
	/// `value` transformed.
	#[must_use]
	pub fn apply(self, value: &str) -> String {
		match self {
			Self::Plural => super::plural(value),
		}
	}

	/// The transform as `piece.toml` writes it.
	#[must_use]
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Plural => "plural",
		}
	}
}

/// A set of templates for one stack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Variant {
	/// Recorded in the lockfile; lowercase letters, digits and `-`.
	pub name: Name,
	/// Project facts that must all hold, e.g. `{ framework = "react" }`.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub when: BTreeMap<Fact, String>,
	/// Template folder inside the piece; defaults to `files/<name>`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub files: Option<String>,
	/// Output folder instead of the piece's `target`, e.g. `lib/ui` for Flutter. A list gives alternatives in order
	/// of preference, none of them the root: the first folder the project has is used, a Gradle module applying a
	/// plugin of the variant's `framework` first, or the first alternative when it has none, e.g.
	/// `["shared", "composeApp"]`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub target: Option<Targets>,
}

/// A kind of project fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Fact {
	/// e.g. `react`, `svelte`, `express`.
	Framework,
	/// e.g. `typescript`, `rust`.
	Language,
	/// e.g. `node`, `bun`, `deno`, `tokio`.
	Runtime,
	/// The library whose conventions database code follows: ORMs, ODMs and query builders,
	/// e.g. `prisma`, `diesel`, `activerecord`. Drivers, SQL and schema files are not part of it.
	Database,
	/// e.g. `tailwind`, `stylex`.
	Styling,
	/// e.g. `bun`, `pnpm`, `cargo`.
	PackageManager,
	/// Test libraries the project installed, e.g. `vitest`, `jest`, `pytest`; built-in runners are not listed.
	Testing,
	/// Formatters and fixing linters the project uses, e.g. `biome`, `prettier`, `eslint`, `ruff`, `rustfmt`.
	Formatter,
	/// How generated JavaScript and TypeScript write relative imports: `imports-extensionless` (`./foo`),
	/// `imports-js` (`./foo.js`) or `imports-ts` (`./foo.ts`), from the `tsconfig.json` that governs the
	/// output folder, or Deno.
	ImportStyle,
}

impl Fact {
	/// The fact's key in conditions and config.
	#[must_use]
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Framework => "framework",
			Self::Language => "language",
			Self::Runtime => "runtime",
			Self::Database => "database",
			Self::Styling => "styling",
			Self::PackageManager => "package_manager",
			Self::Testing => "testing",
			Self::Formatter => "formatter",
			Self::ImportStyle => "import_style",
		}
	}
}

/// Setup the user does after adding a piece; with `patches`, a wiring step cuilo applies when wiring is on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step {
	/// Names the step for its translations, e.g. `mount-routes`; lowercase letters, digits and `-`, unique in the
	/// piece. A step needs one to be translated.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub id: Option<Name>,
	/// The next step shown after `cuilo add`, e.g. ``Mount the routes with `app.route("/example-items", routes)`.``;
	/// may contain examples.
	pub text: String,
	/// Variants it applies to; empty for every variant.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub variants: Vec<Name>,
	/// Condition on inputs or stack facts, e.g. `stack.vitest`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub when: Option<String>,
	/// Edits that do the step, applied all or none, and only with `cuilo add --wire` or `wire = true` in the
	/// user config; the same kinds and fields as `patches`.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub patches: Vec<PatchSpec>,
}

/// A package the generated code imports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
	/// Registry, which also decides the project file the package is added to.
	pub ecosystem: Ecosystem,
	/// Package name, e.g. `zod` or `github.com/google/uuid`.
	pub name: String,
	/// Version requirement in the ecosystem's syntax, e.g. `^4.1`.
	pub version: String,
	/// Cargo features or Python extras, e.g. `["derive"]`.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub features: Vec<String>,
	/// Only needed to develop and test.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub dev: bool,
	/// Variants that need it; empty for every variant.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub variants: Vec<Name>,
	/// Condition on inputs or stack facts.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub when: Option<String>,
}

/// A package registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Ecosystem {
	/// npm (`package.json`), also used by Bun, pnpm, Yarn and Deno.
	Npm,
	/// crates.io (`Cargo.toml`).
	Cargo,
	/// The Python Package Index (`pyproject.toml`).
	Pypi,
	/// Go modules (`go.mod`).
	Go,
	/// pub.dev (`pubspec.yaml`).
	Pub,
	/// The Ruby gem registry (`Gemfile`).
	Rubygems,
	/// Packagist (`composer.json`).
	Packagist,
}

impl Ecosystem {
	/// The project file that lists these dependencies.
	#[must_use]
	pub fn manifest(self) -> &'static str {
		match self {
			Self::Npm => "package.json",
			Self::Cargo => "Cargo.toml",
			Self::Pypi => "pyproject.toml",
			Self::Go => "go.mod",
			Self::Pub => "pubspec.yaml",
			Self::Rubygems => "Gemfile",
			Self::Packagist => "composer.json",
		}
	}
}

/// A condition on one template file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileRule {
	/// Template path inside the variant folder.
	pub path: String,
	/// Condition that keeps the file.
	pub when: String,
}

/// An edit to an existing project file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PatchSpec {
	/// Inserts text next to an anchor line; works in every language.
	Anchor {
		/// Project file to edit, or a list of alternatives in order of preference: the first one the project has
		/// is used. A step's patches, or the piece's own, that share a file must list the same alternatives in the
		/// same order. May contain examples.
		file: Files,
		/// Text the anchor line contains, or a list of alternatives tried in order: the first one in the file
		/// is used, and one on more than one line fails the patch without trying the rest.
		anchor: Anchors,
		/// Where to insert relative to the anchor line.
		#[serde(default)]
		position: Position,
		/// Text to insert; may contain examples.
		insert: String,
		/// Condition that keeps the patch.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		when: Option<String>,
	},
	/// Adds a JavaScript or TypeScript import after the existing imports.
	Import {
		/// Project file to edit, or a list of alternatives in order of preference: the first one the project has
		/// is used. A step's patches, or the piece's own, that share a file must list the same alternatives in the
		/// same order. May contain examples.
		file: Files,
		/// The import statement; may contain examples.
		import: String,
		/// Condition that keeps the patch.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		when: Option<String>,
	},
	/// Adds CSS custom properties to a block such as `:root`, keeping values the project already set.
	CssVars {
		/// Project CSS file to edit, or a list of alternatives in order of preference: the first one the project
		/// has is used. A step's patches, or the piece's own, that share a file must list the same alternatives in
		/// the same order. May contain examples.
		file: Files,
		/// The block's selector or at-rule, e.g. `:root`, `.dark` or `@theme inline`.
		selector: String,
		/// Properties without the leading `--`, e.g. `sidebar-border = "220 13% 91%"`.
		vars: BTreeMap<String, String>,
		/// Condition that keeps the patch.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		when: Option<String>,
	},
	/// Adds declarations and statements to a CSS block, creating it and the blocks around it when missing, and
	/// keeping the properties and statements the block already has.
	CssBlock {
		/// Project CSS file to edit, or a list of alternatives in order of preference: the first one the project
		/// has is used. A step's patches, or the piece's own, that share a file must list the same alternatives in
		/// the same order. May contain examples.
		file: Files,
		/// Headers of the block and of the blocks around it, outermost first, e.g. `["@layer base", "h1"]`. Empty
		/// or left out for the top level, where only `@` statements go: `@import`s after the file's leading imports,
		/// others after its leading statements.
		#[serde(default, skip_serializing_if = "Vec::is_empty")]
		block: Vec<String>,
		/// Declarations and statements in order, without the `;`, e.g. `"font-size: var(--text-2xl)"` or
		/// `"@apply border-border"`.
		declarations: Vec<String>,
		/// Condition that keeps the patch.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		when: Option<String>,
	},
	/// Adds variables to an env example file such as `.env.example`, keeping those it already sets; files that
	/// may hold secrets, such as `.env` or `.env.local`, are refused.
	Env {
		/// The example file, or a list of alternatives in order of preference: the first one the project has is
		/// used. Its name must end in `.example`, `.sample`, `.template` or `.dist`. A step's patches, or the
		/// piece's own, that share a file must list the same alternatives in the same order. May contain examples.
		file: Files,
		/// Example values by variable name, e.g. `APP_URL = "http://localhost:3000"`.
		vars: BTreeMap<String, String>,
		/// Condition that keeps the patch.
		#[serde(default, skip_serializing_if = "Option::is_none")]
		when: Option<String>,
	},
}

impl PatchSpec {
	/// The project file the patch edits, or its alternatives.
	#[must_use]
	pub fn file(&self) -> &Files {
		match self {
			Self::Anchor { file, .. }
			| Self::Import { file, .. }
			| Self::CssVars { file, .. }
			| Self::CssBlock { file, .. }
			| Self::Env { file, .. } => file,
		}
	}

	/// The condition that keeps the patch.
	#[must_use]
	pub fn when(&self) -> Option<&str> {
		match self {
			Self::Anchor { when, .. }
			| Self::Import { when, .. }
			| Self::CssVars { when, .. }
			| Self::CssBlock { when, .. }
			| Self::Env { when, .. } => when.as_deref(),
		}
	}
}

/// The text an anchor line contains, or alternatives in order of preference; never empty.
///
/// Written as a string for one alternative and as a list for several.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchors(Vec<String>);

impl Anchors {
	/// Alternatives in order of preference; `None` when there are none.
	#[must_use]
	pub fn new(alternatives: Vec<String>) -> Option<Self> {
		(!alternatives.is_empty()).then_some(Self(alternatives))
	}

	/// The alternatives in order of preference.
	pub fn iter(&self) -> impl Iterator<Item = &str> {
		self.0.iter().map(String::as_str)
	}
}

impl From<&str> for Anchors {
	fn from(anchor: &str) -> Self {
		Self(vec![anchor.to_owned()])
	}
}

/// The alternatives in backticks, e.g. `` `a`, `b` or `c` ``.
impl fmt::Display for Anchors {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&or_list(&self.0))
	}
}

impl Serialize for Anchors {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serialize_alternatives(&self.0, serializer)
	}
}

impl<'de> Deserialize<'de> for Anchors {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		deserializer
			.deserialize_any(AlternativesVisitor(
				"the anchor text or a non-empty list of alternatives",
			))
			.map(Self)
	}
}

impl JsonSchema for Anchors {
	fn schema_name() -> Cow<'static, str> {
		"Anchors".into()
	}

	fn json_schema(_: &mut SchemaGenerator) -> Schema {
		json_schema!({
			"description": "The text an anchor line contains, or alternatives in order of preference.",
			"anyOf": [
				{
					"description": "Text that exactly one line of the file must contain.",
					"type": "string"
				},
				{
					"description": "Alternatives tried in order: the first one in the file is used, and one on more than one line fails the patch without trying the rest.",
					"type": "array",
					"items": { "type": "string" },
					"minItems": 1
				}
			]
		})
	}
}

/// The project file a patch edits, or alternatives in order of preference; never empty.
///
/// Written as a string for one alternative and as a list for several.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Files(Vec<String>);

impl Files {
	/// Alternatives in order of preference; `None` when there are none.
	#[must_use]
	pub fn new(alternatives: Vec<String>) -> Option<Self> {
		(!alternatives.is_empty()).then_some(Self(alternatives))
	}

	/// The alternatives in order of preference.
	#[must_use]
	pub fn as_slice(&self) -> &[String] {
		&self.0
	}
}

impl From<&str> for Files {
	fn from(file: &str) -> Self {
		Self(vec![file.to_owned()])
	}
}

impl Serialize for Files {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serialize_alternatives(&self.0, serializer)
	}
}

impl<'de> Deserialize<'de> for Files {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		deserializer
			.deserialize_any(AlternativesVisitor(
				"a project file or a non-empty list of alternatives",
			))
			.map(Self)
	}
}

impl JsonSchema for Files {
	fn schema_name() -> Cow<'static, str> {
		"Files".into()
	}

	fn json_schema(_: &mut SchemaGenerator) -> Schema {
		json_schema!({
			"description": "The project file a patch edits, or alternatives in order of preference.",
			"anyOf": [
				{
					"description": "Path from the project root of a file the project must have.",
					"type": "string"
				},
				{
					"description": "Alternatives in order of preference: the first one the project has is used, and on `cuilo update` the one the piece already patched. A step's patches, or the piece's own, that share an alternative must list the same alternatives in the same order, so they all edit the same file.",
					"type": "array",
					"items": { "type": "string" },
					"minItems": 1
				}
			]
		})
	}
}

/// A variant's output folder, or alternatives in order of preference; never empty.
///
/// Written as a string for one folder and as a list for several.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Targets(Vec<String>);

impl Targets {
	/// Alternatives in order of preference; `None` when there are none.
	#[must_use]
	pub fn new(alternatives: Vec<String>) -> Option<Self> {
		(!alternatives.is_empty()).then_some(Self(alternatives))
	}

	/// The alternatives in order of preference.
	#[must_use]
	pub fn as_slice(&self) -> &[String] {
		&self.0
	}
}

impl From<&str> for Targets {
	fn from(target: &str) -> Self {
		Self(vec![target.to_owned()])
	}
}

impl Serialize for Targets {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serialize_alternatives(&self.0, serializer)
	}
}

impl<'de> Deserialize<'de> for Targets {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		deserializer
			.deserialize_any(AlternativesVisitor("a folder or a non-empty list of alternatives"))
			.map(Self)
	}
}

impl JsonSchema for Targets {
	fn schema_name() -> Cow<'static, str> {
		"Targets".into()
	}

	fn json_schema(_: &mut SchemaGenerator) -> Schema {
		json_schema!({
			"description": "The folder the variant writes into, or alternatives in order of preference.",
			"anyOf": [
				{
					"description": "Path from the project root; may contain examples, and `\"\"` is the root itself.",
					"type": "string"
				},
				{
					"description": "Alternatives in order of preference, none of them the root: the first folder the project has is used, a Gradle module applying a plugin of the variant's `framework` first, and the first alternative when it has none, e.g. `[\"shared\", \"composeApp\"]` for the two layouts of Compose Multiplatform. `cuilo.lock` records the folder used, so updates keep it.",
					"type": "array",
					"items": { "type": "string" },
					"minItems": 1
				}
			]
		})
	}
}

/// Writes one alternative as a string and several as a list.
fn serialize_alternatives<S: Serializer>(alternatives: &[String], serializer: S) -> Result<S::Ok, S::Error> {
	match alternatives {
		[one] => serializer.serialize_str(one),
		several => several.serialize(serializer),
	}
}

/// Reads a string or a non-empty list of strings; holds what it expects, for errors.
struct AlternativesVisitor(&'static str);

impl<'de> serde::de::Visitor<'de> for AlternativesVisitor {
	type Value = Vec<String>;

	fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(self.0)
	}

	fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Vec<String>, E> {
		Ok(vec![text.to_owned()])
	}

	fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<String>, A::Error> {
		let mut alternatives = Vec::new();
		while let Some(alternative) = seq.next_element::<String>()? {
			alternatives.push(alternative);
		}
		if alternatives.is_empty() {
			return Err(serde::de::Error::invalid_length(0, &self));
		}
		Ok(alternatives)
	}
}

/// `items` in backticks, e.g. `` `a`, `b` or `c` ``.
pub(crate) fn or_list<T: fmt::Display>(items: &[T]) -> String {
	let mut text = String::new();
	for (i, item) in items.iter().enumerate() {
		let separator = match i {
			0 => "",
			_ if i + 1 == items.len() => " or ",
			_ => ", ",
		};
		text.push_str(separator);
		text.push('`');
		text.push_str(&item.to_string());
		text.push('`');
	}
	text
}

/// A file that two different lists of alternatives in `lists` share, which could send patches meant for one
/// file to two.
pub(crate) fn shared_alternative<'a, T: PartialEq>(lists: &[&'a [T]]) -> Option<&'a T> {
	lists.iter().enumerate().find_map(|(i, list)| {
		lists[i + 1..]
			.iter()
			.filter(|other| other != &list)
			.find_map(|other| list.iter().find(|file| other.contains(file)))
	})
}

/// Where an anchor patch inserts its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Position {
	/// On the lines after the anchor.
	#[default]
	After,
	/// On the lines before the anchor.
	Before,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn name_should_accept_kebab_case() {
		assert!(Name::new("react-component2").is_ok());
	}

	#[test]
	fn name_should_reject_uppercase() {
		assert!(Name::new("Component").is_err());
	}

	#[test]
	fn name_should_reject_double_dash() {
		assert!(Name::new("a--b").is_err());
	}

	#[test]
	fn locale_should_accept_lowercase_language_tags_only() {
		for valid in ["es", "es-mx", "pt-br", "zh-hans-cn", "sr-latn", "es-419"] {
			assert!(Locale::new(valid).is_ok(), "{valid}");
		}
		for invalid in ["", "e", "espa", "es-MX", "es_mx", "es-", "-mx", "es-m", "es-abcdefghi"] {
			assert!(Locale::new(invalid).is_err(), "{invalid}");
		}
	}

	#[test]
	fn locale_from_posix_should_read_the_language_and_territory() {
		for (setting, expected) in [
			("es_MX.UTF-8", Some("es-mx")),
			("es_MX", Some("es-mx")),
			("pt_BR@latin", Some("pt-br")),
			("sr_RS.UTF-8@latin", Some("sr-rs")),
			("es", Some("es")),
			("C", None),
			("C.UTF-8", None),
			("POSIX", None),
			("", None),
			("not a locale", None),
		] {
			assert_eq!(
				Locale::from_posix(setting).as_ref().map(Locale::as_str),
				expected,
				"{setting}"
			);
		}
	}

	fn locales(tags: &[&str]) -> Vec<Locale> {
		tags.iter().map(|tag| Locale::new(tag).unwrap()).collect()
	}

	#[test]
	fn best_match_should_prefer_the_same_tag_then_the_language_then_its_first_region() {
		let best = |reader: &str, available: &[&str]| {
			let available = locales(available);
			Locale::new(reader)
				.unwrap()
				.best_match(&available)
				.map(ToString::to_string)
		};

		assert_eq!(best("es-mx", &["es-mx"]).as_deref(), Some("es-mx"));
		assert_eq!(best("es", &["es-mx"]).as_deref(), Some("es-mx"));
		assert_eq!(best("es-ar", &["es-mx", "pt-br"]).as_deref(), Some("es-mx"));
		assert_eq!(best("es-ar", &["es-mx", "es"]).as_deref(), Some("es"));
		assert_eq!(best("es-mx", &["es-es", "es-mx", "es"]).as_deref(), Some("es-mx"));
		assert_eq!(best("es", &["es-mx", "es-ar"]).as_deref(), Some("es-ar"));
		assert_eq!(best("pt-br", &["es-mx"]), None);
		assert_eq!(best("en-us", &[]), None);
	}

	#[test]
	fn step_text_should_use_the_best_translation_of_that_step_or_the_english_text() {
		let manifest: PieceManifest = toml::from_str(
			"schema_version = 1\nname = \"x\"\ntarget = \"src\"\n\
			 [translations.es-mx.steps]\nmount = \"Monta las rutas.\"\n\
			 [[steps]]\nid = \"mount\"\ntext = \"Mount the routes.\"\n\
			 [[steps]]\nid = \"wire\"\ntext = \"Wire it.\"\n\
			 [[steps]]\ntext = \"Restart.\"\n",
		)
		.unwrap();
		let text = |step: usize, locale: Option<&str>| {
			let locale = locale.map(|locale| Locale::new(locale).unwrap());
			manifest.step_text(&manifest.steps[step], locale.as_ref()).to_owned()
		};

		assert_eq!(text(0, Some("es-mx")), "Monta las rutas.");
		assert_eq!(text(0, Some("es")), "Monta las rutas.");
		assert_eq!(text(0, Some("pt-br")), "Mount the routes.");
		assert_eq!(text(0, None), "Mount the routes.");
		assert_eq!(text(1, Some("es-mx")), "Wire it.");
		assert_eq!(text(2, Some("es-mx")), "Restart.");
	}

	#[test]
	fn string_default_should_be_a_text_or_derived_from_another_input() {
		let manifest: PieceManifest = toml::from_str(
			"schema_version = 1\nname = \"x\"\ntarget = \"src\"\n\
			 [inputs.module]\ntype = \"string\"\ndefault = \"example.com/app\"\n\
			 [inputs.plural]\ntype = \"string\"\ndefault = { from = \"name\", transform = \"plural\" }\n",
		)
		.unwrap();
		let plural = &manifest.inputs["plural"];

		assert_eq!(
			plural.derived_default(),
			Some(&DerivedDefault {
				from: "name".to_owned(),
				transform: Transform::Plural
			})
		);
		assert_eq!(manifest.inputs["module"].derived_default(), None);
		assert_eq!(
			serde_json::to_value(plural).unwrap()["default"],
			serde_json::json!({"from": "name", "transform": "plural"})
		);
		assert_eq!(
			serde_json::to_value(&manifest.inputs["module"]).unwrap()["default"],
			"example.com/app"
		);
		let wrong = toml::from_str::<PieceManifest>(
			"schema_version = 1\nname = \"x\"\ntarget = \"src\"\n[inputs.plural]\ntype = \"string\"\ndefault = 3\n",
		)
		.unwrap_err();
		assert!(wrong.to_string().contains("a text, or `{ from"), "{wrong}");
	}

	#[test]
	fn inputs_for_should_leave_out_the_inputs_of_other_variants() {
		let manifest: PieceManifest = toml::from_str(
			"schema_version = 1\nname = \"x\"\ntarget = \"src\"\n\
			 [inputs.name]\ntype = \"string\"\n\
			 [inputs.package]\ntype = \"string\"\nvariants = [\"compose\"]\n",
		)
		.unwrap();
		let names = |variant: Option<&str>| {
			let variant = variant.map(|variant| Name::new(variant).unwrap());
			manifest
				.inputs_for(variant.as_ref())
				.map(|(name, _)| name.clone())
				.collect::<Vec<_>>()
		};

		assert_eq!(names(Some("compose")), ["name", "package"]);
		assert_eq!(names(Some("svelte")), ["name"]);
		assert_eq!(names(None), ["name"]);
	}

	#[test]
	fn piece_manifest_should_parse_tagged_inputs() {
		let manifest: PieceManifest = toml::from_str(
			r#"
			schema_version = 1
			name = "component"
			target = "src/components"

			[inputs.name]
			type = "string"
			example = "MyExample"

			[inputs.styled]
			type = "bool"
			default = false
			"#,
		)
		.unwrap();

		assert!(matches!(
			manifest.inputs.get("styled"),
			Some(Input::Bool {
				default: Some(false),
				..
			})
		));
	}

	fn anchor_of(patch: &str) -> Result<Anchors, toml::de::Error> {
		let manifest: PieceManifest = toml::from_str(&format!(
			"schema_version = 1\nname = \"x\"\ntarget = \"src\"\n[[patches]]\nkind = \"anchor\"\nfile = \"a.ts\"\ninsert = \"x\"\n{patch}\n"
		))?;
		match manifest.patches.into_iter().next() {
			Some(PatchSpec::Anchor { anchor, .. }) => Ok(anchor),
			other => panic!("expected an anchor patch, got {other:?}"),
		}
	}

	#[test]
	fn anchor_should_accept_one_text_and_write_it_back_as_a_string() {
		let anchor = anchor_of("anchor = \"export default app\"").unwrap();

		assert_eq!(anchor.iter().collect::<Vec<_>>(), ["export default app"]);
		assert_eq!(serde_json::to_value(&anchor).unwrap(), "export default app");
	}

	#[test]
	fn anchor_should_accept_alternatives_in_order() {
		let anchor = anchor_of("anchor = [\"export default app\", \"serve(\"]").unwrap();

		assert_eq!(anchor.iter().collect::<Vec<_>>(), ["export default app", "serve("]);
		assert_eq!(
			serde_json::to_value(&anchor).unwrap(),
			serde_json::json!(["export default app", "serve("])
		);
	}

	#[test]
	fn anchor_should_reject_an_empty_list() {
		let error = anchor_of("anchor = []").unwrap_err();

		assert!(error.to_string().contains("non-empty list of alternatives"), "{error}");
	}

	#[test]
	fn anchors_should_display_as_a_backticked_list() {
		let one = Anchors::from("a");
		let three = Anchors::new(vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]).unwrap();

		assert_eq!(one.to_string(), "`a`");
		assert_eq!(three.to_string(), "`a`, `b` or `c`");
		assert_eq!(Anchors::new(Vec::new()), None);
	}

	fn piece_with_import(file: &str) -> Result<PieceManifest, toml::de::Error> {
		toml::from_str(&format!(
			"schema_version = 1\nname = \"x\"\ntarget = \"src\"\n[[patches]]\nkind = \"import\"\n{file}\nimport = \"import a from 'a';\"\n"
		))
	}

	fn file_of(file: &str) -> Result<Files, toml::de::Error> {
		let manifest = piece_with_import(file)?;
		Ok(manifest.patches[0].file().clone())
	}

	#[test]
	fn file_should_accept_one_path_and_write_it_back_as_a_string() {
		let file = file_of("file = \"src/index.ts\"").unwrap();

		assert_eq!(file.as_slice(), ["src/index.ts"]);
		assert_eq!(serde_json::to_value(&file).unwrap(), "src/index.ts");
	}

	#[test]
	fn file_should_accept_alternatives_in_order_and_write_them_back_as_a_list() {
		let file = file_of("file = [\"src/index.ts\", \"src/index.tsx\"]").unwrap();

		assert_eq!(file.as_slice(), ["src/index.ts", "src/index.tsx"]);
		assert_eq!(
			serde_json::to_value(&file).unwrap(),
			serde_json::json!(["src/index.ts", "src/index.tsx"])
		);
	}

	#[test]
	fn file_should_reject_an_empty_list() {
		let error = file_of("file = []").unwrap_err();

		assert!(
			error
				.to_string()
				.contains("a project file or a non-empty list of alternatives"),
			"{error}"
		);
	}

	#[test]
	fn manifest_should_keep_a_single_file_a_string_when_written_back() {
		let one = toml::to_string(&piece_with_import("file = \"src/index.ts\"").unwrap()).unwrap();
		let two = toml::to_string(&piece_with_import("file = [\"src/index.ts\", \"src/index.tsx\"]").unwrap()).unwrap();

		assert!(one.contains("file = \"src/index.ts\"\n"), "{one}");
		assert!(two.contains("file = [\"src/index.ts\", \"src/index.tsx\"]\n"), "{two}");
		assert_eq!(
			piece_with_import("file = \"src/index.ts\"").unwrap(),
			toml::from_str(&one).unwrap()
		);
	}

	#[test]
	fn shared_alternative_should_find_a_file_that_two_different_lists_share() {
		let entries = ["src/index.ts", "src/index.tsx"];
		let reversed = ["src/index.tsx", "src/index.ts"];

		assert_eq!(
			shared_alternative::<&str>(&[&entries, &entries, &["src/main.ts"]]),
			None
		);
		assert_eq!(
			shared_alternative::<&str>(&[&entries, &["src/main.ts"], &["src/index.tsx"]]),
			Some(&"src/index.tsx")
		);
		assert_eq!(
			shared_alternative::<&str>(&[&entries, &reversed]),
			Some(&"src/index.ts")
		);
	}

	#[test]
	fn piece_manifest_should_reject_unknown_fields() {
		let result =
			toml::from_str::<PieceManifest>("schema_version = 1\nname = \"x\"\ntarget = \"src\"\nunknown = true\n");

		assert!(result.is_err());
	}
}
