//! `index.json`, which the directory's CI builds from the listings and the packs themselves and publishes for cuilo
//! and cuilo.dev to read. Every string in it is checked when it is built and again when it is read.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use semver::Version;
use serde::{Deserialize, Serialize};

use super::listing::{self, Listing, ListingId, ListingSource, is_namespace};
use super::{Tier, text};
use crate::model::{Digest, Ecosystem, Fact, Input, Locale, Name, PackKind, PieceKind, StringDefault, Transform};
use crate::pack::Pack;

/// The only `schema_version` of `index.json` this cuilo reads.
pub const INDEX_SCHEMA_VERSION: u32 = 1;

/// The largest `index.json` cuilo reads.
pub const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;

/// The most versions the index keeps of one pack, newest first.
pub const MAX_VERSIONS: usize = 100;

/// Limits on what the index takes from a pack, beyond which a version is refused.
const MAX_PIECES: usize = 200;
const MAX_INPUTS: usize = 50;
const MAX_VARIANTS: usize = 50;
const MAX_DEPENDENCIES: usize = 100;
const MAX_CHOICES: usize = 50;
const MAX_GLOBS: usize = 50;
const MAX_PIECE_DESCRIPTION: usize = 300;
const MAX_INPUT_DESCRIPTION: usize = 300;
const MAX_DEFAULT: usize = 200;
const MAX_URL: usize = 512;

/// The project facts that make up a stack; others, such as `database`, are needs.
const STACK_FACTS: [Fact; 3] = [Fact::Framework, Fact::Language, Fact::Runtime];

/// The community directory's published index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Index {
	/// Format version; `1`.
	pub schema_version: u32,
	/// The directory repository it was built from, `owner/name`.
	pub repository: String,
	/// The commit of the listings it was built from, if known.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub commit: Option<String>,
	/// Every listed pack with at least one verified version, by id.
	pub packs: Vec<IndexedPack>,
}

/// One listed pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IndexedPack {
	/// `<namespace>/<name>`, e.g. `acme/acme-ui`.
	pub id: String,
	/// The namespace, from the listing.
	pub namespace: String,
	/// The pack name, from the listing and every version's `pack.toml`.
	pub name: Name,
	/// How far the directory vouches for it.
	pub tier: Tier,
	/// From the listing.
	pub description: String,
	/// The pack's own descriptions in other languages, from its newest version's `pack.toml`, by locale.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub translations: BTreeMap<Locale, Described>,
	/// From the listing.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub homepage: Option<String>,
	/// From the listing, which matches every version's `pack.toml`.
	pub license: String,
	/// From the listing.
	pub maintainers: Vec<String>,
	/// The listing's source.
	pub source: ListingSource,
	/// The key that signed every version.
	pub signer: Signer,
	/// What the newest version is for.
	pub kinds: Vec<PackKind>,
	/// The frameworks, or else languages, the newest version's variants are for, e.g. `["react", "svelte"]`.
	pub stacks: Vec<String>,
	/// The newest version's permissions.
	pub permissions: IndexedPermissions,
	/// Every verified version, newest first.
	pub versions: Vec<IndexedVersion>,
	/// The newest version's pieces, by name.
	pub pieces: Vec<IndexedPiece>,
}

/// A description and nothing else, as translations carry it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Described {
	/// The text.
	pub description: String,
}

/// The key that signs a pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Signer {
	/// The minisign public key.
	pub key: String,
	/// Its key id, as minisign prints it.
	pub id: String,
}

/// What a pack may do in a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IndexedPermissions {
	/// Globs of the paths it may write.
	pub write: Vec<String>,
	/// Whether its pieces may add packages.
	pub dependencies: bool,
}

/// One verified version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IndexedVersion {
	/// From its `pack.toml`.
	pub version: Version,
	/// The `https://` tarball it loads from, with its signature beside it.
	pub source: String,
	/// SHA-256 of its files, as `cuilo.lock` pins it.
	pub digest: Digest,
}

/// One piece of a pack's newest version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IndexedPiece {
	/// The piece name.
	pub name: Name,
	/// What it is for.
	pub kind: PieceKind,
	/// From its `piece.toml`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
	/// Its description in other languages, by locale.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub translations: BTreeMap<Locale, Described>,
	/// Its inputs, `name` first, then by name.
	pub inputs: Vec<IndexedInput>,
	/// Its variants' names, in the order it declares them.
	pub variants: Vec<Name>,
	/// Project facts beyond the stack that every variant needs, e.g. `database`.
	pub needs: Vec<Fact>,
	/// The packages it may add.
	pub dependencies: Vec<IndexedDependency>,
}

/// One input of a piece.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IndexedInput {
	/// The input name.
	pub name: String,
	/// `string`, `bool`, `enum` or `number`.
	#[serde(rename = "type")]
	pub kind: InputKind,
	/// From its `piece.toml`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
	/// Its description in other languages, by locale.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub translations: BTreeMap<Locale, Described>,
	/// The value it takes when none is given: a string, `true` or `false`, or a number.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub default: Option<serde_json::Value>,
	/// A default taken from another input.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub derived: Option<Derived>,
	/// An enum's choices.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub choices: Vec<String>,
	/// Whether `cuilo add` needs a value for it.
	pub required: bool,
	/// The variants it applies to; empty for every one.
	pub variants: Vec<Name>,
}

/// An input's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
	/// Text.
	String,
	/// `true` or `false`.
	Bool,
	/// One of its choices.
	Enum,
	/// A whole number.
	Number,
}

/// A default derived from another input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Derived {
	/// The other input.
	pub from: String,
	/// What is done to its value.
	pub transform: Transform,
}

/// A package a piece may add.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IndexedDependency {
	/// Its registry.
	pub ecosystem: Ecosystem,
	/// Its name.
	pub name: String,
	/// The versions it requires.
	pub version: String,
	/// Whether it is a development dependency.
	pub dev: bool,
	/// The variants that add it; empty for every one.
	pub variants: Vec<Name>,
}

impl Index {
	/// An index of `packs` built from the listings of `repository` at `commit`, sorted by id.
	#[must_use]
	pub fn new(repository: &str, commit: Option<String>, mut packs: Vec<IndexedPack>) -> Self {
		packs.sort_by(|a, b| a.id.cmp(&b.id));
		Self {
			schema_version: INDEX_SCHEMA_VERSION,
			repository: repository.to_owned(),
			commit,
			packs,
		}
	}

	/// Reads and checks `bytes`, refusing an index any string of which a listing could not have put there.
	pub fn parse(bytes: &[u8]) -> Result<Self, String> {
		if bytes.len() > MAX_INDEX_BYTES {
			return Err(format!("the index is larger than {MAX_INDEX_BYTES} bytes"));
		}
		let index: Self = serde_json::from_slice(bytes).map_err(|error| format!("the index is not valid: {error}"))?;
		if index.schema_version != INDEX_SCHEMA_VERSION {
			return Err(format!(
				"the index has `schema_version` {}, but this cuilo reads only {INDEX_SCHEMA_VERSION}; upgrade cuilo",
				index.schema_version
			));
		}
		index.check()?;
		Ok(index)
	}

	/// The index as it is published: pretty JSON ending with a newline, the same for the same packs.
	#[must_use]
	pub fn to_json(&self) -> String {
		let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
		text.push('\n');
		text
	}

	/// The pack listed as `id`.
	#[must_use]
	pub fn get(&self, id: &ListingId) -> Option<&IndexedPack> {
		let id = id.to_string();
		self.packs.iter().find(|pack| pack.id == id)
	}

	/// The pack listed with the pack name `name`; names are unique in the directory.
	#[must_use]
	pub fn named(&self, name: &str) -> Option<&IndexedPack> {
		self.packs.iter().find(|pack| pack.name.as_str() == name)
	}

	/// The packs whose id, name, description, kinds, stacks or piece names hold every word of `query`, ignoring
	/// case; every pack for an empty query.
	#[must_use]
	pub fn search(&self, query: &str) -> Vec<&IndexedPack> {
		let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
		self
			.packs
			.iter()
			.filter(|pack| {
				let text = pack.search_text();
				words.iter().all(|word| text.contains(word.as_str()))
			})
			.collect()
	}

	/// Checks every pack and that ids and names are unique.
	fn check(&self) -> Result<(), String> {
		let mut ids = BTreeSet::new();
		let mut names = BTreeSet::new();
		for pack in &self.packs {
			pack
				.check()
				.map_err(|error| format!("the index entry `{}`: {error}", pack.id.escape_debug()))?;
			if !ids.insert(pack.id.as_str()) || !names.insert(pack.name.as_str()) {
				return Err(format!("the index lists `{}` twice", pack.id));
			}
		}
		if let Some(commit) = &self.commit
			&& !(commit.len() == 40 && commit.chars().all(|c| c.is_ascii_hexdigit()))
		{
			return Err("the index's `commit` is not a git commit id".to_owned());
		}
		Ok(())
	}
}

impl IndexedPack {
	/// The entry for `listing` at `tier`, signed by the key with id `key_id`, from its verified versions, each with
	/// the tarball it loaded from; the newest gives the pieces. Refused when a version's strings could not go into
	/// the index.
	pub fn new(listing: &Listing, tier: Tier, key_id: &str, versions: &[(Pack, String)]) -> Result<Self, String> {
		let mut versions: Vec<&(Pack, String)> = versions.iter().collect();
		versions.sort_by(|(a, _), (b, _)| b.manifest().version.cmp(&a.manifest().version));
		versions.dedup_by(|(a, _), (b, _)| a.manifest().version == b.manifest().version);
		versions.truncate(MAX_VERSIONS);
		let (newest, _) = versions.first().ok_or("no version verified")?;
		let manifest = newest.manifest();
		let pieces: Vec<IndexedPiece> = newest.pieces().map(|piece| indexed_piece(piece.manifest())).collect();
		let mut stacks = BTreeSet::new();
		for piece in newest.pieces() {
			for variant in &piece.manifest().variants {
				let stack = variant
					.when
					.get(&Fact::Framework)
					.or_else(|| variant.when.get(&Fact::Language));
				if let Some(stack) = stack {
					stacks.insert(stack.trim().to_owned());
				}
			}
		}
		let pack = Self {
			id: listing.id().to_string(),
			namespace: listing.namespace.clone(),
			name: listing.name.clone(),
			tier,
			description: listing.description.clone(),
			translations: manifest
				.translations
				.iter()
				.filter_map(|(locale, translation)| Some((locale.clone(), described(translation.description.as_deref())?)))
				.collect(),
			homepage: listing.homepage.clone(),
			license: listing.license.clone(),
			maintainers: listing.maintainers.clone(),
			source: listing.source.clone(),
			signer: Signer {
				key: listing.signer.clone(),
				id: key_id.to_owned(),
			},
			kinds: manifest.kinds.clone(),
			stacks: stacks.into_iter().collect(),
			permissions: IndexedPermissions {
				write: manifest.permissions.write.iter().map(ToString::to_string).collect(),
				dependencies: manifest.permissions.dependencies,
			},
			versions: versions
				.iter()
				.map(|(pack, source)| IndexedVersion {
					version: pack.manifest().version.clone(),
					source: source.clone(),
					digest: pack.digest(),
				})
				.collect(),
			pieces,
		};
		pack.check()?;
		Ok(pack)
	}

	/// The newest version that is not a pre-release, else the newest.
	#[must_use]
	pub fn latest(&self) -> Option<&IndexedVersion> {
		self
			.versions
			.iter()
			.find(|version| version.version.pre.is_empty())
			.or_else(|| self.versions.first())
	}

	/// The words `cuilo pack search` looks in, lowercased.
	fn search_text(&self) -> String {
		let mut words = vec![self.id.clone(), self.description.clone()];
		words.extend(self.kinds.iter().map(|kind| kind.as_str().to_owned()));
		words.extend(self.stacks.iter().cloned());
		words.extend(self.pieces.iter().map(|piece| piece.name.to_string()));
		words.join(" ").to_lowercase()
	}

	/// Checks every string and limit, as the index is built and read.
	fn check(&self) -> Result<(), String> {
		let id: ListingId = self.id.parse()?;
		if id.namespace != self.namespace || id.name != self.name || !is_namespace(&self.namespace) {
			return Err("`id` does not match `namespace` and `name`".to_owned());
		}
		text::plain("`description`", &self.description, listing::MAX_DESCRIPTION)?;
		check_translations(&self.translations, listing::MAX_DESCRIPTION)?;
		if let Some(homepage) = &self.homepage {
			text::https_url("`homepage`", homepage, MAX_URL)?;
		}
		listing::check_license(&self.license)?;
		if self.maintainers.is_empty() || !self.maintainers.iter().all(|login| text::is_login(login)) {
			return Err("`maintainers` must be GitHub logins".to_owned());
		}
		check_source(&self.source)?;
		if !text::is_public_key(&self.signer.key) || !text::is_key_id(&self.signer.id) {
			return Err("`signer` is not a minisign key with its id".to_owned());
		}
		for stack in &self.stacks {
			text::token("a stack", stack, 64, is_fact_char)?;
		}
		if self.permissions.write.len() > MAX_GLOBS {
			return Err(format!("`permissions.write` has more than {MAX_GLOBS} globs"));
		}
		for glob in &self.permissions.write {
			text::token("a `permissions.write` glob", glob, 200, is_glob_char)?;
		}
		if self.versions.is_empty() || self.versions.len() > MAX_VERSIONS {
			return Err(format!("`versions` must list 1 to {MAX_VERSIONS} versions"));
		}
		for version in &self.versions {
			text::https_url("a version's `source`", &version.source, MAX_URL)?;
		}
		if self.pieces.len() > MAX_PIECES {
			return Err(format!("it has more than {MAX_PIECES} pieces"));
		}
		self.pieces.iter().try_for_each(IndexedPiece::check)
	}
}

impl IndexedPiece {
	fn check(&self) -> Result<(), String> {
		let field = |what: &str| format!("piece `{}`'s {what}", self.name);
		if let Some(description) = &self.description {
			text::plain(&field("description"), description, MAX_PIECE_DESCRIPTION)?;
		}
		check_translations(&self.translations, MAX_PIECE_DESCRIPTION)?;
		if self.inputs.len() > MAX_INPUTS || self.variants.len() > MAX_VARIANTS {
			return Err(field(&format!("inputs or variants number more than {MAX_INPUTS}")));
		}
		if self.dependencies.len() > MAX_DEPENDENCIES {
			return Err(field(&format!("packages number more than {MAX_DEPENDENCIES}")));
		}
		for input in &self.inputs {
			text::token(&field("input name"), &input.name, 64, is_identifier_char)?;
			if let Some(description) = &input.description {
				text::plain(&field("input description"), description, MAX_INPUT_DESCRIPTION)?;
			}
			check_translations(&input.translations, MAX_INPUT_DESCRIPTION)?;
			match &input.default {
				None | Some(serde_json::Value::Bool(_) | serde_json::Value::Number(_)) => {}
				Some(serde_json::Value::String(text)) if text.is_empty() => {}
				Some(serde_json::Value::String(text)) => text::plain(&field("input default"), text, MAX_DEFAULT)?,
				Some(_) => return Err(field("input default is not a string, bool or number")),
			}
			if let Some(derived) = &input.derived {
				text::token(&field("input default"), &derived.from, 64, is_identifier_char)?;
			}
			if input.choices.len() > MAX_CHOICES {
				return Err(field(&format!("input has more than {MAX_CHOICES} choices")));
			}
			for choice in &input.choices {
				text::plain(&field("input choice"), choice, MAX_DEFAULT)?;
			}
		}
		for dependency in &self.dependencies {
			text::token(&field("package name"), &dependency.name, 214, is_package_char)?;
			text::token(&field("package version"), &dependency.version, 100, is_requirement_char)?;
		}
		Ok(())
	}
}

/// A piece's manifest as the index shows it, with its strings trimmed.
fn indexed_piece(piece: &crate::model::PieceManifest) -> IndexedPiece {
	let mut inputs: Vec<IndexedInput> = piece
		.inputs
		.iter()
		.map(|(name, input)| indexed_input(piece, name, input))
		.collect();
	inputs.sort_by_key(|input| (input.name != "name", input.name.clone()));
	let mut needs = piece.variants.iter().map(|variant| {
		variant
			.when
			.keys()
			.copied()
			.filter(|fact| !STACK_FACTS.contains(fact))
			.collect::<BTreeSet<Fact>>()
	});
	let needs = needs
		.next()
		.map(|first| needs.fold(first, |all, facts| all.intersection(&facts).copied().collect()))
		.unwrap_or_default();
	IndexedPiece {
		name: piece.name.clone(),
		kind: piece.kind,
		description: piece.description.as_deref().and_then(trimmed),
		translations: piece
			.translations
			.iter()
			.filter_map(|(locale, translation)| Some((locale.clone(), described(translation.description.as_deref())?)))
			.collect(),
		inputs,
		variants: piece.variants.iter().map(|variant| variant.name.clone()).collect(),
		needs: needs.into_iter().collect(),
		dependencies: piece
			.dependencies
			.iter()
			.map(|dependency| IndexedDependency {
				ecosystem: dependency.ecosystem,
				name: dependency.name.trim().to_owned(),
				version: dependency.version.trim().to_owned(),
				dev: dependency.dev,
				variants: dependency.variants.clone(),
			})
			.collect(),
	}
}

/// One input as the index shows it.
fn indexed_input(piece: &crate::model::PieceManifest, name: &str, input: &Input) -> IndexedInput {
	let (kind, default, derived, choices) = match input {
		Input::String { default, .. } => match default {
			Some(StringDefault::Text(text)) => (
				InputKind::String,
				Some(serde_json::Value::from(text.trim())),
				None,
				vec![],
			),
			Some(StringDefault::Derived(derived)) => (
				InputKind::String,
				None,
				Some(Derived {
					from: derived.from.clone(),
					transform: derived.transform,
				}),
				vec![],
			),
			None => (InputKind::String, None, None, vec![]),
		},
		Input::Bool { default, .. } => (InputKind::Bool, default.map(serde_json::Value::from), None, vec![]),
		Input::Enum { default, choices, .. } => (
			InputKind::Enum,
			default.as_deref().map(|choice| serde_json::Value::from(choice.trim())),
			None,
			choices.iter().map(|choice| choice.trim().to_owned()).collect(),
		),
		Input::Number { default, .. } => (InputKind::Number, default.map(serde_json::Value::from), None, vec![]),
	};
	let required = kind != InputKind::Bool && default.is_none() && derived.is_none();
	IndexedInput {
		name: name.to_owned(),
		kind,
		description: input.description().and_then(trimmed),
		translations: piece
			.translations
			.iter()
			.filter_map(|(locale, translation)| {
				Some((
					locale.clone(),
					described(translation.inputs.get(name).map(String::as_str))?,
				))
			})
			.collect(),
		default,
		derived,
		choices,
		required,
		variants: input.variants().to_vec(),
	}
}

/// `text` trimmed, unless that leaves nothing.
fn trimmed(text: &str) -> Option<String> {
	let text = text.trim();
	(!text.is_empty()).then(|| text.to_owned())
}

fn described(text: Option<&str>) -> Option<Described> {
	Some(Described {
		description: trimmed(text?)?,
	})
}

fn check_translations(translations: &BTreeMap<Locale, Described>, max: usize) -> Result<(), String> {
	for (locale, translated) in translations {
		text::plain(&format!("the `{locale}` description"), &translated.description, max)?;
	}
	Ok(())
}

/// Checks an entry's source as a listing's is checked, since cuilo builds GitHub API paths from its repository and
/// folder.
fn check_source(source: &ListingSource) -> Result<(), String> {
	if let Some(repository) = &source.github
		&& !listing::is_repository(repository)
	{
		return Err(format!(
			"`source.github` `{}` is not a GitHub repository, `owner/name`",
			repository.escape_debug()
		));
	}
	if let Some(folder) = &source.folder
		&& !listing::is_folder(folder)
	{
		return Err(format!(
			"`source.folder` `{}` is not a folder in the repository, such as `packs/ui`",
			folder.escape_debug()
		));
	}
	if source.tarballs.len() > listing::MAX_TARBALLS {
		return Err("`source.tarballs` lists too many URLs".to_owned());
	}
	for url in &source.tarballs {
		text::https_url("`source.tarballs`", url, MAX_URL)?;
	}
	Ok(())
}

fn is_fact_char(c: char) -> bool {
	c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+')
}

fn is_identifier_char(c: char) -> bool {
	c.is_ascii_alphanumeric() || matches!(c, '-' | '_')
}

fn is_glob_char(c: char) -> bool {
	c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '*' | '?' | '{' | '}' | ',' | '[' | ']' | '!')
}

fn is_package_char(c: char) -> bool {
	c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '@' | '~' | '+' | ':')
}

fn is_requirement_char(c: char) -> bool {
	c.is_ascii_alphanumeric()
		|| matches!(
			c,
			'-' | '_' | '.' | '*' | '^' | '~' | '<' | '>' | '=' | '!' | ',' | ' ' | '|' | '+'
		)
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap as Files;

	use super::super::listing::tests::{KEY, listing_text};
	use super::*;

	const KEY_ID: &str = "4F16435DED533568";

	fn pack(version: &str, description: &str) -> Pack {
		let files = Files::from([
			(
				"pack.toml".to_owned(),
				format!("schema_version = 1\nname = \"acme-ui\"\nversion = \"{version}\"\ndescription = \"Cards.\"\nkinds = [\"ui\"]\nlicense = \"MIT\"\n\n[permissions]\nwrite = [\"src/**\"]\n\n[translations.es-mx]\ndescription = \"Tarjetas.\"\n")
					.into_bytes(),
			),
			(
				"pieces/card/piece.toml".to_owned(),
				format!("schema_version = 1\nname = \"card\"\ndescription = \"{description}\"\ntarget = \"src\"\n\n[inputs.tests]\ntype = \"bool\"\ndefault = true\n\n[inputs.name]\ntype = \"string\"\ndescription = \"Component name, e.g. `user-card`.\"\n\n[[variants]]\nname = \"svelte\"\nwhen = {{ framework = \"svelte\" }}\n").into_bytes(),
			),
			("pieces/card/files/svelte/card.svelte".to_owned(), b"<div></div>\n".to_vec()),
		]);
		Pack::from_files(files).unwrap()
	}

	fn listing() -> Listing {
		Listing::parse("listings/acme/acme-ui.toml", &listing_text("")).unwrap()
	}

	fn url(version: &str) -> String {
		format!("https://github.com/acme/packs/releases/download/v{version}/acme-ui-{version}.tar.gz")
	}

	#[test]
	fn an_entry_should_take_its_pieces_from_the_newest_version_and_list_versions_newest_first() {
		let versions = [
			(pack("1.0.0", "Old card."), url("1.0.0")),
			(pack("1.2.0", "A card."), url("1.2.0")),
			(pack("1.3.0-beta.1", "Next card."), url("1.3.0-beta.1")),
		];

		let entry = IndexedPack::new(&listing(), Tier::Signed, KEY_ID, &versions).unwrap();

		let shown: Vec<String> = entry
			.versions
			.iter()
			.map(|version| version.version.to_string())
			.collect();
		assert_eq!(shown, ["1.3.0-beta.1", "1.2.0", "1.0.0"]);
		assert_eq!(
			entry.latest().map(|version| version.version.to_string()).as_deref(),
			Some("1.2.0")
		);
		assert_eq!(entry.pieces[0].description.as_deref(), Some("Next card."));
		let inputs: Vec<&str> = entry.pieces[0].inputs.iter().map(|input| input.name.as_str()).collect();
		assert_eq!(inputs, ["name", "tests"]);
		assert!(entry.pieces[0].inputs[0].required);
		assert_eq!(entry.stacks, ["svelte"]);
		assert_eq!(
			entry.translations[&Locale::new("es-mx").unwrap()].description,
			"Tarjetas."
		);
		assert_eq!(entry.signer.key, KEY);
	}

	#[test]
	fn an_entry_should_refuse_a_version_whose_strings_could_carry_markup() {
		let versions = [(pack("1.0.0", "<img src=x onerror=alert(1)>"), url("1.0.0"))];

		let error = IndexedPack::new(&listing(), Tier::Signed, KEY_ID, &versions).unwrap_err();

		assert!(error.starts_with("piece `card`'s description has `<`"), "{error}");
	}

	#[test]
	fn the_index_should_be_the_same_for_the_same_packs_whatever_their_order() {
		let first = IndexedPack::new(
			&listing(),
			Tier::Reviewed,
			KEY_ID,
			&[(pack("1.0.0", "A card."), url("1.0.0"))],
		)
		.unwrap();
		let mut other_listing = listing();
		other_listing.namespace = "beta".to_owned();
		other_listing.name = Name::new("beta-ui").unwrap();
		let mut second = first.clone();
		second.id = "beta/beta-ui".to_owned();
		second.namespace = "beta".to_owned();
		second.name = other_listing.name.clone();

		let one = Index::new("TuentyFaiv/cuilo-directory", None, vec![second.clone(), first.clone()]).to_json();
		let two = Index::new("TuentyFaiv/cuilo-directory", None, vec![first, second]).to_json();

		assert_eq!(one, two);
		let parsed = Index::parse(one.as_bytes()).unwrap();
		assert_eq!(parsed.to_json(), one);
		assert_eq!(parsed.search("SVELTE card").len(), 2);
		assert_eq!(parsed.search("beta").len(), 1);
		assert_eq!(parsed.search("vue").len(), 0);
	}

	#[test]
	fn parse_should_refuse_an_index_with_markup_a_listing_could_not_have_written() {
		let entry = IndexedPack::new(
			&listing(),
			Tier::Signed,
			KEY_ID,
			&[(pack("1.0.0", "A card."), url("1.0.0"))],
		)
		.unwrap();
		let index = Index::new("TuentyFaiv/cuilo-directory", None, vec![entry]);
		let json = index.to_json();

		let tampered = json.replace("Cards for Svelte.", "<script>alert(1)</script>");
		let linked = json.replace(
			"\"license\": \"MIT\"",
			"\"homepage\": \"javascript:alert(1)\",\n      \"license\": \"MIT\"",
		);
		let doubled = Index {
			packs: vec![index.packs[0].clone(), index.packs[0].clone()],
			..index.clone()
		}
		.to_json();

		assert!(
			Index::parse(tampered.as_bytes())
				.unwrap_err()
				.contains("could open an HTML tag")
		);
		assert!(
			Index::parse(linked.as_bytes())
				.unwrap_err()
				.contains("is not an `https://` URL")
		);
		assert!(
			Index::parse(doubled.as_bytes())
				.unwrap_err()
				.contains("lists `acme/acme-ui` twice")
		);
		assert!(
			Index::parse(b"{\"schema_version\": 2, \"repository\": \"x\", \"packs\": []}")
				.unwrap_err()
				.contains("upgrade cuilo")
		);
	}

	#[test]
	fn parse_should_refuse_source_paths_a_listing_could_not_have_written() {
		let entry = IndexedPack::new(
			&listing(),
			Tier::Signed,
			KEY_ID,
			&[(pack("1.0.0", "A card."), url("1.0.0"))],
		)
		.unwrap();
		let with = |github: &str, folder: Option<&str>| {
			let mut entry = entry.clone();
			entry.source.github = Some(github.to_owned());
			entry.source.folder = folder.map(str::to_owned);
			Index::new("TuentyFaiv/cuilo-directory", None, vec![entry]).to_json()
		};

		assert!(Index::parse(with("acme/packs", Some("packs/ui")).as_bytes()).is_ok());
		for (github, folder) in [
			("acme/..", None),
			("../packs", None),
			("acme/packs/../../orgs", None),
			("acme", None),
			("-acme/packs", None),
			("acme/.packs", None),
			("acme/packs", Some("../../../user")),
			("acme/packs", Some("packs/../..")),
			("acme/packs", Some("/packs/ui")),
			("acme/packs", Some("packs/./ui")),
			("acme/packs", Some("packs//ui")),
			("acme/packs", Some("packs/ui/")),
		] {
			assert!(
				Index::parse(with(github, folder).as_bytes()).is_err(),
				"{github} {folder:?}"
			);
		}
	}
}
