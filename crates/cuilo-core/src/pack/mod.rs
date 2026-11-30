//! Packs: loading and validating them, resolving inputs and rendering pieces.

mod dependency;
mod examples;
mod inputs;
mod render;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) use dependency::is_bare_python_version;
pub use examples::{ExampleError, ExampleRender};
pub use inputs::InputError;
pub(crate) use inputs::resolve as resolve_inputs;
pub use render::{MajorMismatch, RenderError};
pub(crate) use render::{
	RenderRequest, Rendered, RenderedFile, RenderedPatch, RenderedStep, TemplateContext, own_targets, render, target,
	template_context, variant,
};

use crate::model::{
	Dependency, Digest, Input, Locale, Name, PackManifest, PatchSpec, PieceManifest, RelPath, SCHEMA_VERSION,
	StringDefault, Targets, Value, Variant, shared_alternative, words,
};
use crate::template::{self, Example, Expr, Replacer};

const PACK_MANIFEST: &str = "pack.toml";
/// The pack's minisign signature, kept out of its digest.
pub const SIGNATURE_FILE: &str = "pack.minisig";
const MAX_SIGNATURE_SIZE: usize = 4096;
const MIGRATIONS_DIR: &str = "migrations/";
const MAX_RULE_SIZE: usize = 64 * 1024;
const PIECE_MANIFEST: &str = "piece.toml";
const PIECES_DIR: &str = "pieces";
const DEFAULT_FILES_DIR: &str = "files";
const MAX_FILES: usize = 4096;
const MAX_FILE_SIZE: u64 = 1024 * 1024;
const MAX_PACK_SIZE: u64 = 64 * 1024 * 1024;
const STACK_PREFIX: &str = "stack.";

/// A loaded, validated pack.
#[derive(Clone, Debug)]
pub struct Pack {
	manifest: PackManifest,
	pieces: BTreeMap<Name, Piece>,
	digest: Digest,
	source: Option<String>,
	signature: Option<String>,
	signer: Option<String>,
	attested: Option<String>,
	rules: BTreeMap<String, String>,
}

/// A loaded, validated piece.
#[derive(Clone, Debug)]
pub struct Piece {
	manifest: PieceManifest,
	templates: BTreeMap<String, Vec<u8>>,
}

/// Why a pack could not be loaded.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PackError {
	/// Reading a file failed.
	#[error("could not read `{path}`: {source}")]
	Io {
		/// The file.
		path: PathBuf,
		/// The cause.
		source: std::io::Error,
	},
	/// Packs may not contain symlinks.
	#[error("`{0}` is a symlink; packs may not contain symlinks")]
	Symlink(PathBuf),
	/// Too many or too large files.
	#[error("pack exceeds a limit: {0}")]
	Limit(String),
	/// A file path that is not portable or escapes the pack.
	#[error("invalid file path `{0}` in pack")]
	BadPath(String),
	/// `pack.toml` is missing.
	#[error("`{PACK_MANIFEST}` not found")]
	MissingManifest,
	/// A manifest is not valid TOML for its schema.
	#[error("`{file}`: {message}")]
	Parse {
		/// Manifest path inside the pack.
		file: String,
		/// Parser message.
		message: String,
	},
	/// A manifest uses a schema version this build does not read.
	#[error("`{file}` uses schema_version {version}; this cuilo reads version {SCHEMA_VERSION}")]
	UnsupportedSchema {
		/// Manifest path inside the pack.
		file: String,
		/// Version found.
		version: u32,
	},
	/// A manifest or template is inconsistent.
	#[error("`{file}`: {message}")]
	Invalid {
		/// File inside the pack.
		file: String,
		/// What is wrong.
		message: String,
	},
}

impl Pack {
	/// Loads a pack folder from disk.
	pub fn load(dir: &Path) -> Result<Self, PackError> {
		Self::from_files(Self::read_files(dir, &|_| false)?)
	}

	/// The files of the pack folder `dir` as [`Self::load`] reads them, with its limits, by `/`-separated path;
	/// files and folders whose path `skip` accepts are left out.
	pub fn read_files(dir: &Path, skip: &dyn Fn(&str) -> bool) -> Result<BTreeMap<String, Vec<u8>>, PackError> {
		let mut files = BTreeMap::new();
		let mut total = 0;
		read_dir(dir, "", skip, &mut files, &mut total)?;
		Ok(files)
	}

	/// Builds a pack from its files, keyed by `/`-separated paths relative to the pack root.
	pub fn from_files(mut files: BTreeMap<String, Vec<u8>>) -> Result<Self, PackError> {
		if files.len() > MAX_FILES {
			return Err(PackError::Limit(format!("more than {MAX_FILES} files")));
		}
		for path in files.keys() {
			RelPath::new(path).map_err(|_| PackError::BadPath(path.clone()))?;
		}

		let manifest: PackManifest = parse(
			PACK_MANIFEST,
			files.get(PACK_MANIFEST).ok_or(PackError::MissingManifest)?,
		)?;
		check_schema(PACK_MANIFEST, manifest.schema_version)?;
		validate_pack_manifest(&manifest)?;
		let signature = files
			.remove(SIGNATURE_FILE)
			.map(|bytes| {
				if bytes.len() > MAX_SIGNATURE_SIZE {
					return Err(invalid(SIGNATURE_FILE, "too large for a signature"));
				}
				String::from_utf8(bytes).map_err(|_| invalid(SIGNATURE_FILE, "not UTF-8 text"))
			})
			.transpose()?;
		let digest = Digest::of_files(files.iter().map(|(path, bytes)| (path.as_str(), bytes.as_slice())));

		let rules = migration_rules(&manifest, &files)?;
		let mut grouped: BTreeMap<String, BTreeMap<String, Vec<u8>>> = BTreeMap::new();
		for (path, bytes) in files {
			if let Some((piece, rest)) = path.strip_prefix("pieces/").and_then(|rest| rest.split_once('/')) {
				grouped
					.entry(piece.to_owned())
					.or_default()
					.insert(rest.to_owned(), bytes);
			}
		}

		let mut pieces = BTreeMap::new();
		for (folder, mut piece_files) in grouped {
			let manifest_path = format!("{PIECES_DIR}/{folder}/{PIECE_MANIFEST}");
			let bytes = piece_files
				.remove(PIECE_MANIFEST)
				.ok_or_else(|| invalid(&manifest_path, "missing piece manifest"))?;
			let piece = Piece::new(&manifest_path, &folder, parse(&manifest_path, &bytes)?, piece_files)?;
			pieces.insert(piece.manifest.name.clone(), piece);
		}
		let pack = Self {
			manifest,
			pieces,
			digest,
			source: None,
			signature,
			signer: None,
			attested: None,
			rules,
		};
		pack.validate_links()?;
		Ok(pack)
	}

	/// The same pack, remembering where it came from, e.g. `gh:acme/packs@v1.2.0`.
	#[must_use]
	pub fn with_source(mut self, source: impl Into<String>) -> Self {
		self.source = Some(source.into());
		self
	}

	/// Where the pack came from, if known.
	#[must_use]
	pub fn source(&self) -> Option<&str> {
		self.source.as_deref()
	}

	/// SHA-256 of every file in the pack except its signature, or of the source it was built from, for a pack
	/// built in each project such as a registry item.
	#[must_use]
	pub fn digest(&self) -> Digest {
		self.digest
	}

	/// The ast-grep rule at `path` inside the pack, e.g. `migrations/2.0.0.yml`.
	#[must_use]
	pub fn migration_rule(&self, path: &str) -> Option<&str> {
		self.rules.get(path).map(String::as_str)
	}

	/// The contents of `pack.minisig`, if the pack is signed.
	#[must_use]
	pub fn signature(&self) -> Option<&str> {
		self.signature.as_deref()
	}

	/// What a signature covers: the name, version and digest, one line.
	#[must_use]
	pub fn signed_message(&self) -> String {
		format!(
			"cuilo pack {} {} {}\n",
			self.manifest.name, self.manifest.version, self.digest
		)
	}

	/// The same pack, verified as signed by `key`, a minisign public key as the user config writes it.
	#[must_use]
	pub fn with_signer(mut self, key: impl Into<String>) -> Self {
		self.signer = Some(key.into());
		self
	}

	/// The same pack, pinned by `digest` instead of the hash of its files: for a pack that cuilo builds in each
	/// project from a source every machine gets alike, such as a registry item. A signature covers the hash of the
	/// files, so the pack keeps none.
	#[must_use]
	pub fn with_digest(mut self, digest: Digest) -> Self {
		self.digest = digest;
		self.signature = None;
		self.signer = None;
		self.attested = None;
		self
	}

	/// The trusted public key whose signature was verified, if any; the whole key, since the 8-byte
	/// key id minisign prints is only a label that any other key can carry.
	#[must_use]
	pub fn signer(&self) -> Option<&str> {
		self.signer.as_deref()
	}

	/// The same pack, its release tarball verified as attested by a workflow of the GitHub repository `repository`,
	/// written `owner/name`.
	#[must_use]
	pub fn with_attestation(mut self, repository: impl Into<String>) -> Self {
		self.attested = Some(repository.into());
		self
	}

	/// The GitHub repository, `owner/name`, whose attestation of the pack's release tarball cuilo verified, if any.
	#[must_use]
	pub fn attested(&self) -> Option<&str> {
		self.attested.as_deref()
	}

	/// Checks what pieces declare about each other and the pack.
	fn validate_links(&self) -> Result<(), PackError> {
		for piece in self.pieces.values() {
			let file = format!("{PIECES_DIR}/{}/{PIECE_MANIFEST}", piece.manifest.name);
			for required in &piece.manifest.requires {
				match required.pack() {
					None if !self.pieces.contains_key(required.piece()) => {
						return Err(invalid(&file, &format!("requires unknown piece `{required}`")));
					}
					Some(pack) if !self.manifest.requires.contains_key(pack) => {
						return Err(invalid(
							&file,
							&format!(
								"requires `{required}`, but `pack.toml` does not require the pack `{pack}`; add it to `[requires]` with the versions it accepts"
							),
						));
					}
					_ => {}
				}
			}
			if !piece.manifest.dependencies.is_empty() && !self.manifest.permissions.dependencies {
				return Err(invalid(
					&file,
					"declares dependencies, but `pack.toml` does not set `permissions.dependencies`",
				));
			}
			let mut path = Vec::new();
			self
				.check_cycle(&piece.manifest.name, &mut path)
				.map_err(|cycle| invalid(&file, &format!("requires itself through {cycle}")))?;
		}
		Ok(())
	}

	fn check_cycle<'a>(&'a self, name: &'a Name, path: &mut Vec<&'a Name>) -> Result<(), String> {
		if path.contains(&name) {
			path.push(name);
			let names: Vec<String> = path.iter().map(|name| format!("`{name}`")).collect();
			return Err(names.join(" → "));
		}
		path.push(name);
		let local = self
			.pieces
			.get(name)
			.map(|piece| piece.manifest.requires.as_slice())
			.unwrap_or_default()
			.iter()
			.filter(|required| required.pack().is_none());
		for required in local {
			self.check_cycle(required.piece(), path)?;
		}
		path.pop();
		Ok(())
	}

	/// `pack.toml`.
	#[must_use]
	pub fn manifest(&self) -> &PackManifest {
		&self.manifest
	}

	/// A piece by name.
	#[must_use]
	pub fn piece(&self, name: &str) -> Option<&Piece> {
		self
			.pieces
			.iter()
			.find(|(key, _)| key.as_str() == name)
			.map(|(_, piece)| piece)
	}

	/// Every piece, by name.
	pub fn pieces(&self) -> impl Iterator<Item = &Piece> {
		self.pieces.values()
	}
}

impl Piece {
	fn new(
		manifest_path: &str,
		folder: &str,
		manifest: PieceManifest,
		templates: BTreeMap<String, Vec<u8>>,
	) -> Result<Self, PackError> {
		check_schema(manifest_path, manifest.schema_version)?;
		if manifest.name.as_str() != folder {
			return Err(invalid(
				manifest_path,
				&format!("name `{}` must match its folder `{folder}`", manifest.name),
			));
		}
		let piece = Self { manifest, templates };
		piece.validate(manifest_path)?;
		Ok(piece)
	}

	/// `piece.toml`.
	#[must_use]
	pub fn manifest(&self) -> &PieceManifest {
		&self.manifest
	}

	/// Template folder for `variant`, or the default folder when the piece has no variants.
	#[must_use]
	pub(crate) fn files_dir(variant: Option<&Variant>) -> String {
		variant.map_or_else(
			|| DEFAULT_FILES_DIR.to_owned(),
			|variant| {
				variant
					.files
					.clone()
					.unwrap_or_else(|| format!("{DEFAULT_FILES_DIR}/{}", variant.name))
			},
		)
	}

	/// The template at `path` in the piece's folder, e.g. `files/svelte/card.svelte`.
	#[must_use]
	pub(crate) fn template(&self, path: &str) -> Option<&[u8]> {
		self.templates.get(path).map(Vec::as_slice)
	}

	/// Templates in `dir`, keyed by path relative to `dir`.
	pub(crate) fn templates_in<'a>(&'a self, dir: &'a str) -> impl Iterator<Item = (&'a str, &'a [u8])> + 'a {
		self.templates.iter().filter_map(move |(path, bytes)| {
			path
				.strip_prefix(dir)
				.and_then(|rest| rest.strip_prefix('/'))
				.map(|rest| (rest, bytes.as_slice()))
		})
	}

	/// Examples of the piece's inputs, paired with `values`.
	#[must_use]
	pub(crate) fn examples<'a>(&'a self, values: &'a BTreeMap<String, Value>) -> Vec<Example<'a>> {
		self
			.manifest
			.inputs
			.iter()
			.filter_map(|(name, input)| {
				let example: Cow<'a, str> = match input {
					Input::String {
						example: Some(example), ..
					} => Cow::Borrowed(example),
					Input::Number {
						example: Some(example), ..
					} => Cow::Owned(example.to_string()),
					_ => return None,
				};
				Some(Example {
					input: name,
					text: example,
					value: values.get(name)?,
				})
			})
			.collect()
	}

	/// Checks that the inputs' examples can be replaced together.
	fn check_examples(&self, file: &str) -> Result<(), PackError> {
		let self_values: BTreeMap<String, Value> = self
			.manifest
			.inputs
			.iter()
			.filter_map(|(name, input)| match input {
				Input::String {
					example: Some(example), ..
				} => Some((name.clone(), Value::String(example.clone()))),
				Input::Number {
					example: Some(example), ..
				} => Some((name.clone(), Value::Number(*example))),
				_ => None,
			})
			.collect();
		Replacer::new(&self.examples(&self_values)).map_err(|error| invalid(file, &error.to_string()))?;
		Ok(())
	}

	fn validate(&self, file: &str) -> Result<(), PackError> {
		let manifest = &self.manifest;
		for (name, input) in &manifest.inputs {
			validate_input(file, name, input)?;
		}
		validate_piece_translations(file, manifest)?;

		self.check_examples(file)?;

		validate_targets(file, manifest)?;

		let known: BTreeSet<&str> = manifest.inputs.keys().map(String::as_str).collect();
		let check_names = |where_: &str, expr: &Expr| -> Result<(), PackError> {
			match expr
				.names()
				.into_iter()
				.find(|name| !known.contains(name) && !name.starts_with(STACK_PREFIX))
			{
				Some(name) => Err(invalid(where_, &format!("condition uses unknown input `{name}`"))),
				None => Ok(()),
			}
		};
		let check_when = |when: &str| {
			let condition = Expr::parse(when).map_err(|error| invalid(file, &error.to_string()))?;
			check_names(file, &condition)
		};

		let mut variant_names = BTreeSet::new();
		let dirs: Vec<String> = if manifest.variants.is_empty() {
			vec![Self::files_dir(None)]
		} else {
			manifest
				.variants
				.iter()
				.map(|variant| Self::files_dir(Some(variant)))
				.collect()
		};
		for variant in &manifest.variants {
			if !variant_names.insert(&variant.name) {
				return Err(invalid(file, &format!("variant `{}` is declared twice", variant.name)));
			}
		}
		for dir in &dirs {
			let other_work = !manifest.patches.is_empty() || !manifest.steps.is_empty() || !manifest.dependencies.is_empty();
			if self.templates_in(dir).next().is_none() && !other_work {
				return Err(invalid(file, &format!("template folder `{dir}` is empty or missing")));
			}
		}

		for rule in &manifest.files {
			check_when(&rule.when)?;
			let exists = dirs
				.iter()
				.any(|dir| self.templates_in(dir).any(|(path, _)| path == rule.path));
			if !exists {
				return Err(invalid(file, &format!("file rule `{}` matches no template", rule.path)));
			}
		}

		for patches in std::iter::once(&manifest.patches).chain(manifest.steps.iter().map(|step| &step.patches)) {
			validate_patch_files(file, patches)?;
			patches.iter().filter_map(PatchSpec::when).try_for_each(check_when)?;
		}
		let check_limits = |what: &str, variants: &[Name], when: Option<&str>| {
			if let Some(unknown) = variants.iter().find(|name| !variant_names.contains(name)) {
				return Err(invalid(file, &format!("{what} names unknown variant `{unknown}`")));
			}
			when.map_or(Ok(()), check_when)
		};
		for (name, input) in &manifest.inputs {
			check_limits(&format!("input `{name}`"), input.variants(), None)?;
		}
		validate_derived_defaults(file, manifest)?;
		let mut step_ids = BTreeSet::new();
		for step in &manifest.steps {
			if step.text.trim().is_empty() {
				return Err(invalid(file, "a step has no text"));
			}
			if let Some(id) = &step.id
				&& !step_ids.insert(id)
			{
				return Err(invalid(file, &format!("two steps have the id `{id}`")));
			}
			check_limits("a step", &step.variants, step.when.as_deref())?;
		}
		for dependency in &manifest.dependencies {
			validate_dependency(file, dependency)?;
			let what = format!("dependency `{}`", dependency.name);
			check_limits(&what, &dependency.variants, dependency.when.as_deref())?;
		}

		for (path, bytes) in &self.templates {
			if !dirs.iter().any(|dir| path.starts_with(&format!("{dir}/"))) {
				continue;
			}
			if template::is_binary(bytes) {
				continue;
			}
			let text = std::str::from_utf8(bytes).map_err(|_| invalid(path, "not valid UTF-8"))?;
			for condition in template::conditions(text).map_err(|error| invalid(path, &error.to_string()))? {
				check_names(path, &condition)?;
			}
		}
		Ok(())
	}
}

/// Checks the output folders of a piece and its variants: project paths, and alternatives that are listed once and
/// leave out the root, which every project has.
fn validate_targets(file: &str, manifest: &PieceManifest) -> Result<(), PackError> {
	let folder = |target: &str| {
		RelPath::new(target)
			.map(|_| ())
			.map_err(|error| invalid(file, &format!("target: {error}")))
	};
	if !manifest.target.is_empty() {
		folder(&manifest.target)?;
	}
	for variant in &manifest.variants {
		let alternatives = variant.target.as_ref().map(Targets::as_slice).unwrap_or_default();
		for (i, target) in alternatives.iter().enumerate() {
			if target.is_empty() && alternatives.len() > 1 {
				return Err(invalid(
					file,
					&format!(
						"variant `{}` lists the project root `\"\"` among its targets, which only a single target can be",
						variant.name
					),
				));
			}
			if alternatives[..i].contains(target) {
				return Err(invalid(
					file,
					&format!("variant `{}` lists the target `{target}` twice", variant.name),
				));
			}
			if !target.is_empty() {
				folder(target)?;
			}
		}
	}
	Ok(())
}

/// Checks what `pack.toml` says about itself: each kind once, and translations of text it has.
fn validate_pack_manifest(manifest: &PackManifest) -> Result<(), PackError> {
	let kinds = &manifest.kinds;
	if let Some((_, kind)) = kinds.iter().enumerate().find(|(i, kind)| kinds[..*i].contains(kind)) {
		return Err(invalid(
			PACK_MANIFEST,
			&format!("`kinds` lists `{}` twice", kind.as_str()),
		));
	}
	for (locale, translation) in &manifest.translations {
		check_translated(
			PACK_MANIFEST,
			locale,
			"the pack",
			manifest.description.as_deref(),
			translation.description.as_deref(),
		)?;
	}
	Ok(())
}

/// Checks the inputs whose default derives from another: that one is another string input whose own default is not
/// derived, and it applies to every variant the derived one does.
fn validate_derived_defaults(file: &str, manifest: &PieceManifest) -> Result<(), PackError> {
	for (name, input) in &manifest.inputs {
		let Some(derived) = input.derived_default() else {
			continue;
		};
		let fail = |reason: &str| {
			invalid(
				file,
				&format!("input `{name}` derives its default from `{}`, {reason}", derived.from),
			)
		};
		let source = manifest.inputs.get(&derived.from).filter(|_| derived.from != *name);
		let Some(source) = source else {
			return Err(fail("which is not another input of the piece"));
		};
		if !matches!(source, Input::String { .. }) {
			return Err(fail("which is not a string input"));
		}
		if source.derived_default().is_some() {
			return Err(fail("whose own default is derived"));
		}
		let covered = source.variants().is_empty()
			|| (!input.variants().is_empty()
				&& input
					.variants()
					.iter()
					.all(|variant| source.variants().contains(variant)));
		if !covered {
			return Err(fail("which does not apply to every variant this input does"));
		}
	}
	Ok(())
}

/// Checks a piece's translations: each translates text the piece has, and names inputs and steps it declares.
fn validate_piece_translations(file: &str, manifest: &PieceManifest) -> Result<(), PackError> {
	for (locale, translation) in &manifest.translations {
		for (id, text) in &translation.steps {
			if !manifest.steps.iter().any(|step| step.id.as_ref() == Some(id)) {
				return Err(invalid(
					file,
					&format!("translation `{locale}` translates unknown step `{id}`; give the step `id = \"{id}\"`"),
				));
			}
			if text.trim().is_empty() {
				return Err(invalid(
					file,
					&format!("translation `{locale}` gives step `{id}` an empty text"),
				));
			}
		}
		check_translated(
			file,
			locale,
			"the piece",
			manifest.description.as_deref(),
			translation.description.as_deref(),
		)?;
		for (name, text) in &translation.inputs {
			let input = manifest.inputs.get(name).ok_or_else(|| {
				invalid(
					file,
					&format!("translation `{locale}` describes unknown input `{name}`"),
				)
			})?;
			check_translated(
				file,
				locale,
				&format!("input `{name}`"),
				input.description(),
				Some(text),
			)?;
		}
	}
	Ok(())
}

/// Checks one translated description of `owner`: not blank, and of a description `owner` has.
fn check_translated(
	file: &str,
	locale: &Locale,
	owner: &str,
	original: Option<&str>,
	translated: Option<&str>,
) -> Result<(), PackError> {
	let Some(translated) = translated else {
		return Ok(());
	};
	if translated.trim().is_empty() {
		return Err(invalid(
			file,
			&format!("translation `{locale}` gives {owner} an empty description"),
		));
	}
	if original.is_none() {
		return Err(invalid(
			file,
			&format!("translation `{locale}` describes {owner}, which has no `description` to translate"),
		));
	}
	Ok(())
}

/// Checks every migration and returns the ast-grep rules they use, by path.
fn migration_rules(
	manifest: &PackManifest,
	files: &BTreeMap<String, Vec<u8>>,
) -> Result<BTreeMap<String, String>, PackError> {
	let mut rules = BTreeMap::new();
	for migration in &manifest.migrations {
		let fail = |reason: &str| invalid(PACK_MANIFEST, &format!("migration to {}: {reason}", migration.to));
		if migration.to > manifest.version {
			return Err(fail("`to` is newer than the pack"));
		}
		if migration.files.is_empty() {
			return Err(fail("`files` is empty"));
		}
		match (&migration.rename, &migration.ast_grep) {
			(Some(rename), None) => {
				if !crate::migrate::is_identifier(&rename.from) || !crate::migrate::is_identifier(&rename.to) {
					return Err(fail("`rename` takes plain identifiers"));
				}
			}
			(None, Some(path)) => {
				let bytes = path
					.strip_prefix(MIGRATIONS_DIR)
					.and_then(|_| files.get(path))
					.ok_or_else(|| {
						fail(&format!(
							"`ast_grep` must name a file under `{MIGRATIONS_DIR}` in the pack"
						))
					})?;
				if bytes.len() > MAX_RULE_SIZE {
					return Err(fail("the rule file is too large"));
				}
				let rule = String::from_utf8(bytes.clone()).map_err(|_| fail("the rule file is not UTF-8"))?;
				rules.insert(path.clone(), rule);
			}
			_ => return Err(fail("needs exactly one of `rename` or `ast_grep`")),
		}
	}
	Ok(rules)
}

/// Checks the files of `patches`, the piece's own or one step's: every alternative is a project path listed once,
/// and patches that share an alternative list the same ones in the same order.
fn validate_patch_files(file: &str, patches: &[PatchSpec]) -> Result<(), PackError> {
	for patch in patches {
		let alternatives = patch.file().as_slice();
		for (i, alternative) in alternatives.iter().enumerate() {
			RelPath::new(alternative).map_err(|error| invalid(file, &format!("patch file: {error}")))?;
			if alternatives[..i].contains(alternative) {
				return Err(invalid(file, &format!("patch file lists `{alternative}` twice")));
			}
		}
	}
	let lists: Vec<&[String]> = patches.iter().map(|patch| patch.file().as_slice()).collect();
	match shared_alternative(&lists) {
		Some(shared) => Err(invalid(
			file,
			&format!(
				"two patches list `{shared}` among different file alternatives; give them the same list, in the same order"
			),
		)),
		None => Ok(()),
	}
}

/// Names and versions end up as package-manager arguments, so only plain characters are allowed, in the syntax of
/// the package's registry.
fn validate_dependency(file: &str, dependency: &Dependency) -> Result<(), PackError> {
	let plain = |text: &str, max: usize, extra: &str| {
		(1..=max).contains(&text.len())
			&& !text.starts_with(['-', '.'])
			&& text.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
	};
	let Dependency {
		ecosystem,
		name,
		version,
		..
	} = dependency;
	if !plain(name, 214, "@/._-") {
		return Err(invalid(
			file,
			&format!("dependency name `{name}` is not a plain package name"),
		));
	}
	if let Some(rule) = dependency::name_rule(*ecosystem, name) {
		return Err(invalid(
			file,
			&format!("dependency name `{name}` is not a package name of its registry: {rule}"),
		));
	}
	if let Some(feature) = dependency.features.iter().find(|feature| !plain(feature, 64, "-_")) {
		return Err(invalid(
			file,
			&format!("dependency `{name}` has an invalid feature `{feature}`"),
		));
	}
	let rule = if plain(version, 64, ".^~<>=!*,| +-_") && version.trim() == version {
		dependency::version_rule(*ecosystem, version)
	} else {
		Some(
			"use up to 64 letters, digits, spaces and `.^~<>=!*,|+-_`, not starting with `-` or `.` and without a space at either end",
		)
	};
	if let Some(rule) = rule {
		return Err(invalid(
			file,
			&format!("dependency `{name}` has an invalid version `{version}`: {rule}"),
		));
	}
	Ok(())
}

fn validate_input(file: &str, name: &str, input: &Input) -> Result<(), PackError> {
	let valid_name = name.starts_with(|c: char| c.is_ascii_alphabetic())
		&& name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
		&& name.len() <= 64;
	if !valid_name {
		return Err(invalid(
			file,
			&format!("input name `{name}` must be letters, digits or `_`, starting with a letter"),
		));
	}
	match input {
		Input::String {
			example: Some(example),
			default,
			..
		} => {
			if example.trim().is_empty() {
				return Err(invalid(file, &format!("input `{name}` has an empty example")));
			}
			let multi_word = words(example).len() >= 2;
			if multi_word && words(example).concat().len() != example.chars().filter(|c| c.is_alphanumeric()).count() {
				return Err(invalid(file, &format!("input `{name}` example must be an identifier")));
			}
			if let Some(StringDefault::Text(default)) = default {
				inputs::check(name, input, &Value::String(default.clone()))
					.map_err(|error| invalid(file, &format!("default: {error}")))?;
			}
		}
		Input::Bool {
			default_when: Some(condition),
			..
		} => {
			Expr::parse(condition).map_err(|error| invalid(file, &format!("input `{name}` default_when: {error}")))?;
		}
		Input::Enum { choices, default, .. } => {
			if choices.is_empty() {
				return Err(invalid(file, &format!("input `{name}` needs at least one choice")));
			}
			if default.as_ref().is_some_and(|default| !choices.contains(default)) {
				return Err(invalid(
					file,
					&format!("input `{name}` default is not one of its choices"),
				));
			}
		}
		Input::Number { min, max, default, .. } => {
			let (low, high) = (min.unwrap_or(i64::MIN), max.unwrap_or(i64::MAX));
			if low > high || default.is_some_and(|default| !(low..=high).contains(&default)) {
				return Err(invalid(
					file,
					&format!("input `{name}` has inconsistent bounds or default"),
				));
			}
		}
		Input::String { example: None, .. } | Input::Bool { .. } => {}
	}
	Ok(())
}

fn read_dir(
	root: &Path,
	prefix: &str,
	skip: &dyn Fn(&str) -> bool,
	files: &mut BTreeMap<String, Vec<u8>>,
	total: &mut u64,
) -> Result<(), PackError> {
	let dir = if prefix.is_empty() {
		root.to_path_buf()
	} else {
		root.join(prefix)
	};
	let io = |path: &Path| {
		let path = path.to_path_buf();
		move |source| PackError::Io { path, source }
	};
	let mut entries: Vec<_> = fs::read_dir(&dir)
		.map_err(io(&dir))?
		.collect::<Result<_, _>>()
		.map_err(io(&dir))?;
	entries.sort_by_key(fs::DirEntry::file_name);

	for entry in entries {
		let path = entry.path();
		let name = entry
			.file_name()
			.into_string()
			.map_err(|_| PackError::BadPath(path.display().to_string()))?;
		if name == ".git" || name == ".DS_Store" {
			continue;
		}
		let relative = if prefix.is_empty() {
			name
		} else {
			format!("{prefix}/{name}")
		};
		if skip(&relative) {
			continue;
		}
		let kind = entry.file_type().map_err(io(&path))?;
		if kind.is_symlink() {
			return Err(PackError::Symlink(path));
		}
		if kind.is_dir() {
			read_dir(root, &relative, skip, files, total)?;
			continue;
		}
		let size = entry.metadata().map_err(io(&path))?.len();
		if size > MAX_FILE_SIZE {
			return Err(PackError::Limit(format!(
				"`{relative}` is larger than {MAX_FILE_SIZE} bytes"
			)));
		}
		*total += size;
		if *total > MAX_PACK_SIZE {
			return Err(PackError::Limit(format!("pack is larger than {MAX_PACK_SIZE} bytes")));
		}
		if files.len() >= MAX_FILES {
			return Err(PackError::Limit(format!("more than {MAX_FILES} files")));
		}
		files.insert(relative, fs::read(&path).map_err(io(&path))?);
	}
	Ok(())
}

fn parse<T: serde::de::DeserializeOwned>(file: &str, bytes: &[u8]) -> Result<T, PackError> {
	let text = std::str::from_utf8(bytes).map_err(|_| invalid(file, "not valid UTF-8"))?;
	toml::from_str(text).map_err(|error| PackError::Parse {
		file: file.to_owned(),
		message: error.message().to_owned(),
	})
}

fn check_schema(file: &str, version: u32) -> Result<(), PackError> {
	if version == SCHEMA_VERSION {
		Ok(())
	} else {
		Err(PackError::UnsupportedSchema {
			file: file.to_owned(),
			version,
		})
	}
}

fn invalid(file: &str, message: &str) -> PackError {
	PackError::Invalid {
		file: file.to_owned(),
		message: message.to_owned(),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const PACK: &str = "schema_version = 1\nname = \"p\"\nversion = \"1.0.0\"\n";
	const PIECE: &str =
		"schema_version = 1\nname = \"thing\"\ntarget = \"src\"\n[inputs.name]\ntype = \"string\"\nexample = \"MyThing\"\n";

	fn files(extra: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
		let mut files = BTreeMap::from([
			("pack.toml".to_owned(), PACK.as_bytes().to_vec()),
			("pieces/thing/piece.toml".to_owned(), PIECE.as_bytes().to_vec()),
			(
				"pieces/thing/files/MyThing.ts".to_owned(),
				b"export const myThing = 1;\n".to_vec(),
			),
		]);
		for (path, text) in extra {
			files.insert((*path).to_owned(), text.as_bytes().to_vec());
		}
		files
	}

	fn error(files: BTreeMap<String, Vec<u8>>) -> String {
		Pack::from_files(files).map(|_| ()).unwrap_err().to_string()
	}

	#[test]
	fn from_files_should_load_a_valid_pack() {
		assert!(Pack::from_files(files(&[])).unwrap().piece("thing").is_some());
	}

	#[test]
	fn from_files_should_require_pack_manifest() {
		let mut files = files(&[]);
		files.remove("pack.toml");

		assert!(matches!(Pack::from_files(files), Err(PackError::MissingManifest)));
	}

	#[test]
	fn from_files_should_reject_future_schema() {
		let files = files(&[("pack.toml", "schema_version = 2\nname = \"p\"\nversion = \"1.0.0\"\n")]);

		assert!(matches!(
			Pack::from_files(files),
			Err(PackError::UnsupportedSchema { version: 2, .. })
		));
	}

	#[test]
	fn from_files_should_reject_piece_name_not_matching_folder() {
		let files = files(&[("pieces/other/piece.toml", PIECE), ("pieces/other/files/x.ts", "x")]);

		assert!(error(files).contains("must match its folder"));
	}

	#[test]
	fn from_files_should_reject_condition_on_unknown_input() {
		let files = files(&[("pieces/thing/files/MyThing.ts", "x(); // @cuilo if typo\n")]);

		assert!(error(files).contains("unknown input `typo`"));
	}

	fn piece(name: &str, extra: &str) -> (String, String) {
		(
			format!("pieces/{name}/piece.toml"),
			format!("schema_version = 1\nname = \"{name}\"\ntarget = \"src\"\n{extra}"),
		)
	}

	fn pack_with(pieces: &[(String, String)]) -> BTreeMap<String, Vec<u8>> {
		let mut files = files(&[]);
		for (path, text) in pieces {
			files.insert(path.clone(), text.as_bytes().to_vec());
			let template = path.replace("piece.toml", "files/x.ts");
			files.insert(template, b"x\n".to_vec());
		}
		files
	}

	#[test]
	fn from_files_should_reject_unknown_required_piece() {
		let files = pack_with(&[piece("a", "requires = [\"missing\"]\n")]);

		assert!(error(files).contains("requires unknown piece `missing`"));
	}

	#[test]
	fn from_files_should_take_pieces_of_required_packs_only_when_pack_toml_requires_them() {
		let mut required = pack_with(&[piece("a", "requires = [\"@acme/base/button\"]\n")]);
		required.insert(
			"pack.toml".to_owned(),
			format!("{PACK}[requires]\n\"@acme/base\" = \"^1.2\"\n").into_bytes(),
		);
		let missing = pack_with(&[piece("a", "requires = [\"@acme/base/button\"]\n")]);

		let pack = Pack::from_files(required).unwrap();

		assert_eq!(pack.manifest().requires.len(), 1);
		assert_eq!(
			pack.piece("a").unwrap().manifest().requires[0].to_string(),
			"@acme/base/button"
		);
		assert!(
			error(missing).contains("does not require the pack `@acme/base`"),
			"the pack must require `@acme/base`"
		);
	}

	#[test]
	fn from_files_should_reject_requirements_that_are_not_namespaces_or_official_packs() {
		for (text, expected) in [
			(
				"[requires]\n\"./base\" = \"^1\"\n",
				"`@namespace/pack` or `official:<name>`",
			),
			("[requires]\n\"@acme/base\" = \"one\"\n", "not a version range"),
		] {
			let files = files(&[("pack.toml", &format!("{PACK}{text}"))]);

			assert!(error(files).contains(expected), "{text}");
		}
	}

	#[test]
	fn from_files_should_reject_required_cycles() {
		let files = pack_with(&[piece("a", "requires = [\"b\"]\n"), piece("b", "requires = [\"a\"]\n")]);

		assert!(error(files).contains("requires itself"));
	}

	#[test]
	fn from_files_should_reject_dependency_names_that_look_like_flags() {
		let mut files = pack_with(&[piece(
			"a",
			"[[dependencies]]\necosystem = \"npm\"\nname = \"--registry=evil\"\nversion = \"1\"\n",
		)]);
		files.insert(
			"pack.toml".to_owned(),
			b"schema_version = 1\nname = \"p\"\nversion = \"1.0.0\"\n[permissions]\ndependencies = true\n".to_vec(),
		);

		assert!(error(files).contains("not a plain package name"));
	}

	/// Why a pack whose piece adds the `ecosystem` package `name` at `version` fails to load, if it does.
	fn dependency_error(ecosystem: &str, name: &str, version: &str) -> Option<String> {
		let mut files = pack_with(&[piece(
			"a",
			&format!("[[dependencies]]\necosystem = \"{ecosystem}\"\nname = \"{name}\"\nversion = \"{version}\"\n"),
		)]);
		files.insert(
			"pack.toml".to_owned(),
			format!("{PACK}[permissions]\ndependencies = true\n").into_bytes(),
		);
		Pack::from_files(files).err().map(|error| error.to_string())
	}

	#[test]
	fn from_files_should_reject_a_python_version_that_would_join_the_name() {
		for (name, version) in [
			("ev", "il>=1"),
			("request", "s==2.0"),
			("httpx", " >=0.28"),
			("httpx", "0.28,<1"),
		] {
			let error = dependency_error("pypi", name, version);

			assert!(
				error
					.as_deref()
					.is_some_and(|error| error.contains(&format!("dependency `{name}` has an invalid version"))),
				"{name} {version}: {error:?}"
			);
		}
		for version in [
			">=0.28",
			"~=2.2",
			"==1.4.*",
			">=1.0, !=1.6.3",
			"< 2",
			"===1.0",
			"0.28.1",
			"1!2.0.post1",
		] {
			assert_eq!(dependency_error("pypi", "httpx", version), None, "{version}");
		}
	}

	#[test]
	fn from_files_should_reject_names_and_versions_their_registry_reads_differently() {
		for (ecosystem, name, version) in [
			("npm", "evil@1", "^1"),
			("npm", "@evil", "^1"),
			("npm", "@evil/x/y", "^1"),
			("cargo", "evil@1", "1"),
			("cargo", "serde", "il"),
			("pypi", "evil/x", ">=1"),
			("pypi", "ev_", ">=1"),
			("go", "github.com/evil/x@v1", "v1.0.0"),
			("go", "uuid", "v1.6.0"),
			("go", "github.com/google/uuid", "latest"),
			("go", "github.com/google/uuid", "1.6.0"),
			("pub", "Material-UI", "^1.1.0"),
			("pub", "material_ui", "il"),
			("rubygems", "evil/x", "~> 1.2"),
			("rubygems", "rails", "il"),
			("packagist", "laravel", "^3.0"),
			("packagist", "evil/x/y", "^3.0"),
		] {
			assert!(
				dependency_error(ecosystem, name, version).is_some(),
				"{ecosystem} {name} {version}"
			);
		}
		for (ecosystem, name, version) in [
			("npm", "@testing-library/svelte", "^5.2"),
			("npm", "lodash", "latest"),
			("npm", "drizzle-orm", ">=0.45 <1 || 2.x"),
			("cargo", "serde_json", "1"),
			("cargo", "sqlx", ">=0.4, <0.6"),
			("go", "github.com/google/uuid", "v1.6.0"),
			("go", "gorm.io/driver/postgres", "v0.0.0-20210101000000-abcdef123456"),
			("pub", "material_ui", "^1.1.0"),
			("pub", "drift", ">=2.20.0 <3.0.0"),
			("pub", "drift", "any"),
			("rubygems", "rails", "~> 7.1"),
			("rubygems", "rails", ">= 7.0, < 8"),
			("rubygems", "rails", "7.1.0.rc1"),
			("packagist", "monolog/monolog", "^3.0"),
		] {
			assert_eq!(
				dependency_error(ecosystem, name, version),
				None,
				"{ecosystem} {name} {version}"
			);
		}
	}

	#[test]
	fn digest_should_change_with_any_file() {
		let before = Pack::from_files(files(&[])).unwrap().digest();
		let after = Pack::from_files(files(&[("pieces/thing/files/extra.ts", "y\n")]))
			.unwrap()
			.digest();

		assert_ne!(before, after);
	}

	#[test]
	fn from_files_should_allow_stack_conditions() {
		let files = files(&[("pieces/thing/files/MyThing.ts", "x(); // @cuilo if stack.tailwind\n")]);

		assert!(Pack::from_files(files).is_ok());
	}

	#[test]
	fn from_files_should_reject_escaping_file_path() {
		let files = files(&[("pieces/thing/files/../../evil", "x")]);

		assert!(matches!(Pack::from_files(files), Err(PackError::BadPath(_))));
	}

	#[test]
	fn from_files_should_reject_unclosed_block() {
		let files = files(&[("pieces/thing/files/MyThing.ts", "// @cuilo if name\nx\n")]);

		assert!(error(files).contains("never closed"));
	}

	#[test]
	fn from_files_should_reject_file_rule_without_template() {
		let piece = format!("{PIECE}[[files]]\npath = \"missing.ts\"\nwhen = \"name\"\n");
		let files = files(&[("pieces/thing/piece.toml", &piece)]);

		assert!(error(files).contains("matches no template"));
	}

	#[test]
	fn from_files_should_check_target_alternatives() {
		let variant = |target: &str| format!("{PIECE}[[variants]]\nname = \"kmp\"\ntarget = {target}\n");
		let with = |target: &str| {
			let piece = variant(target);
			files(&[
				("pieces/thing/piece.toml", &piece),
				("pieces/thing/files/kmp/x.kt", "x"),
			])
		};
		let invalid = [
			("[\"shared\", \"shared\"]", "lists the target `shared` twice"),
			("[\"shared\", \"\"]", "lists the project root"),
			("[\"shared\", \"../app\"]", "target:"),
			("[]", "non-empty list"),
		];

		for (target, expected) in invalid {
			let message = error(with(target));
			assert!(message.contains(expected), "{target}: {message}");
		}
		assert!(Pack::from_files(with("[\"shared\", \"composeApp\"]")).is_ok());
		assert!(Pack::from_files(with("\"\"")).is_ok());
	}

	#[test]
	fn from_files_should_check_steps() {
		let invalid = [
			("[[steps]]\ntext = \" \"\n", "a step has no text"),
			(
				"[[steps]]\ntext = \"x\"\nvariants = [\"vue\"]\n",
				"a step names unknown variant `vue`",
			),
			("[[steps]]\ntext = \"x\"\nwhen = \"typo\"\n", "unknown input `typo`"),
			(
				"[[steps]]\ntext = \"x\"\n[[steps.patches]]\nkind = \"import\"\nfile = \"../index.ts\"\nimport = \"import a from 'a';\"\n",
				"patch file",
			),
			(
				"[[steps]]\ntext = \"x\"\n[[steps.patches]]\nkind = \"import\"\nfile = \"src/index.ts\"\nimport = \"import a from 'a';\"\nwhen = \"typo\"\n",
				"unknown input `typo`",
			),
		];

		for (steps, expected) in invalid {
			let piece = format!("{PIECE}{steps}");
			let message = error(files(&[("pieces/thing/piece.toml", &piece)]));
			assert!(message.contains(expected), "{steps}: {message}");
		}
	}

	fn import(file: &str) -> String {
		format!("[[steps.patches]]\nkind = \"import\"\nfile = {file}\nimport = \"import a from 'a';\"\n")
	}

	const ENTRIES: &str = "[\"src/index.ts\", \"src/index.tsx\"]";

	#[test]
	fn from_files_should_check_file_alternatives() {
		let step = "[[steps]]\ntext = \"x\"\n";
		let invalid = [
			(import("[\"src/index.ts\", \"../index.ts\"]"), "patch file"),
			(
				import("[\"src/index.ts\", \"src/index.ts\"]"),
				"lists `src/index.ts` twice",
			),
			(
				format!("{}{}", import(ENTRIES), import("\"src/index.tsx\"")),
				"two patches list `src/index.tsx` among different file alternatives",
			),
			(
				format!("{}{}", import(ENTRIES), import("[\"src/index.tsx\", \"src/index.ts\"]")),
				"two patches list `src/index.ts` among different file alternatives",
			),
		];

		for (patches, expected) in invalid {
			let piece = format!("{PIECE}{step}{patches}");
			let message = error(files(&[("pieces/thing/piece.toml", &piece)]));
			assert!(message.contains(expected), "{patches}: {message}");
		}
		let own = format!(
			"{PIECE}{}{}",
			import(ENTRIES).replace("steps.patches", "patches"),
			import("\"src/index.tsx\"").replace("steps.patches", "patches")
		);
		assert!(error(files(&[("pieces/thing/piece.toml", &own)])).contains("among different file alternatives"));
	}

	#[test]
	fn from_files_should_allow_the_same_alternatives_in_one_step_and_others_in_another() {
		let piece = format!(
			"{PIECE}[[steps]]\ntext = \"x\"\n{}{}{}[[steps]]\ntext = \"y\"\n{}",
			import(ENTRIES),
			import(ENTRIES),
			import("\"src/main.ts\""),
			import("\"src/index.tsx\"")
		);

		assert!(Pack::from_files(files(&[("pieces/thing/piece.toml", &piece)])).is_ok());
	}

	#[test]
	fn from_files_should_read_kinds_and_translations() {
		let pack = format!(
			"{PACK}description = \"Cards.\"\nkinds = [\"ui\", \"mobile\"]\n[translations.es-mx]\ndescription = \"Tarjetas.\"\n"
		);
		let piece = PIECE.replace("example =", "description = \"Name.\"\nexample =");
		let piece = format!(
			"description = \"A thing.\"\n{piece}[translations.es-mx]\ndescription = \"Una cosa.\"\n[translations.es-mx.inputs]\nname = \"Nombre.\"\n"
		);
		let loaded = Pack::from_files(files(&[("pack.toml", &pack), ("pieces/thing/piece.toml", &piece)])).unwrap();
		let locale = Locale::new("es-mx").unwrap();

		assert_eq!(
			loaded.manifest().kinds,
			[crate::model::PackKind::Ui, crate::model::PackKind::Mobile]
		);
		assert_eq!(
			loaded.manifest().translations[&locale].description.as_deref(),
			Some("Tarjetas.")
		);
		let translation = &loaded.piece("thing").unwrap().manifest().translations[&locale];
		assert_eq!(translation.description.as_deref(), Some("Una cosa."));
		assert_eq!(translation.inputs["name"], "Nombre.");
	}

	#[test]
	fn from_files_should_check_kinds_and_pack_translations() {
		let invalid = [
			("kinds = [\"ui\", \"ui\"]\n", "`kinds` lists `ui` twice"),
			("kinds = [\"web\"]\n", "unknown variant `web`"),
			(
				"[translations.es-MX]\ndescription = \"x\"\n",
				"`es-MX` must be a lowercase language tag",
			),
			(
				"[translations.es-mx]\ndescription = \"Tarjetas.\"\n",
				"translation `es-mx` describes the pack, which has no `description` to translate",
			),
			(
				"description = \"Cards.\"\n[translations.es-mx]\ndescription = \" \"\n",
				"translation `es-mx` gives the pack an empty description",
			),
			("[translations.es-mx]\nsummary = \"x\"\n", "unknown field `summary`"),
		];

		for (extra, expected) in invalid {
			let message = error(files(&[("pack.toml", &format!("{PACK}{extra}"))]));
			assert!(message.contains(expected), "{extra}: {message}");
		}
	}

	#[test]
	fn from_files_should_check_piece_translations() {
		let invalid = [
			(
				"[translations.es-mx.inputs]\nsize = \"Tamaño.\"\n",
				"translation `es-mx` describes unknown input `size`",
			),
			(
				"[translations.es-mx.inputs]\nname = \"Nombre.\"\n",
				"translation `es-mx` describes input `name`, which has no `description` to translate",
			),
			(
				"[translations.es-mx]\ndescription = \"Una cosa.\"\n",
				"translation `es-mx` describes the piece, which has no `description` to translate",
			),
			(
				"[translations.pt-br-]\ndescription = \"x\"\n",
				"`pt-br-` must be a lowercase language tag",
			),
		];

		for (extra, expected) in invalid {
			let message = error(files(&[("pieces/thing/piece.toml", &format!("{PIECE}{extra}"))]));
			assert!(message.contains(expected), "{extra}: {message}");
		}
	}

	/// The errors loading `PIECE` with `extra` and variants `kmp` and `swift` gives, one per entry of `cases`.
	fn piece_errors(cases: &[(&str, &str)]) {
		for (extra, expected) in cases {
			let piece = format!(
				"{PIECE}{extra}\n[[variants]]\nname = \"kmp\"\nfiles = \"files\"\n[[variants]]\nname = \"swift\"\nfiles = \"files\"\n"
			);
			let message = error(files(&[("pieces/thing/piece.toml", &piece)]));
			assert!(message.contains(expected), "{extra}: {message}");
		}
	}

	#[test]
	fn from_files_should_check_the_variants_an_input_applies_to() {
		piece_errors(&[(
			"[inputs.package]\ntype = \"string\"\ndefault = \"x\"\nvariants = [\"kmp\", \"compose\"]\n",
			"input `package` names unknown variant `compose`",
		)]);
		let without_variants = format!("{PIECE}[inputs.app]\ntype = \"string\"\ndefault = \"x\"\nvariants = [\"swift\"]\n");
		assert!(
			error(files(&[("pieces/thing/piece.toml", &without_variants)]))
				.contains("input `app` names unknown variant `swift`")
		);
	}

	#[test]
	fn from_files_should_check_derived_defaults() {
		let derived = |from: &str, variants: &str| {
			format!(
				"[inputs.plural]\ntype = \"string\"\ndefault = {{ from = \"{from}\", transform = \"plural\" }}\n{variants}"
			)
		};
		let only_kmp = "[inputs.app]\ntype = \"string\"\ndefault = \"x\"\nvariants = [\"kmp\"]\n";
		piece_errors(&[
			(
				&derived("missing", ""),
				"input `plural` derives its default from `missing`, which is not another input",
			),
			(
				&derived("plural", ""),
				"derives its default from `plural`, which is not another input",
			),
			(
				&format!("{}[inputs.tests]\ntype = \"bool\"\n", derived("tests", "")),
				"derives its default from `tests`, which is not a string input",
			),
			(
				&format!("{}{}", derived("app", ""), only_kmp),
				"derives its default from `app`, which does not apply to every variant this input does",
			),
			(
				&format!(
					"{}[inputs.other]\ntype = \"string\"\ndefault = {{ from = \"name\", transform = \"plural\" }}\n",
					derived("other", "")
				),
				"derives its default from `other`, whose own default is derived",
			),
			(
				"[inputs.plural]\ntype = \"string\"\ndefault = { from = \"name\", transform = \"singular\" }\n",
				"unknown variant `singular`",
			),
			(
				"[inputs.plural]\ntype = \"string\"\ndefault = { from = \"name\" }\n",
				"missing field `transform`",
			),
		]);
		let fine = format!(
			"{PIECE}{}{only_kmp}\n[[variants]]\nname = \"kmp\"\nfiles = \"files\"\n",
			derived("app", "variants = [\"kmp\"]\n")
		);
		assert!(Pack::from_files(files(&[("pieces/thing/piece.toml", &fine)])).is_ok());
	}

	#[test]
	fn from_files_should_check_step_ids_and_their_translations() {
		let step = |id: &str| format!("[[steps]]\nid = \"{id}\"\ntext = \"Mount `MyThing`.\"\n");
		let translated = |id: &str, text: &str| format!("[translations.es-mx.steps]\n{id} = \"{text}\"\n");
		for (extra, expected) in [
			(
				format!("{}{}", step("mount"), step("mount")),
				"two steps have the id `mount`",
			),
			(
				format!("{}{}", translated("wire", "Conecta."), step("mount")),
				"translation `es-mx` translates unknown step `wire`; give the step `id = \"wire\"`",
			),
			(
				format!("{}{}", translated("mount", " "), step("mount")),
				"translation `es-mx` gives step `mount` an empty text",
			),
			(step("Mount"), "`Mount` must be 1-64 lowercase letters"),
		] {
			let piece = format!("{PIECE}{extra}");
			let message = error(files(&[("pieces/thing/piece.toml", &piece)]));
			assert!(message.contains(expected), "{extra}: {message}");
		}
		let fine = format!("{PIECE}{}{}", translated("mount", "Monta `MyThing`."), step("mount"));
		assert!(Pack::from_files(files(&[("pieces/thing/piece.toml", &fine)])).is_ok());
	}

	#[test]
	fn from_files_should_reject_enum_default_outside_choices() {
		let piece = format!("{PIECE}[inputs.style]\ntype = \"enum\"\nchoices = [\"css\"]\ndefault = \"less\"\n");
		let files = files(&[("pieces/thing/piece.toml", &piece)]);

		assert!(error(files).contains("default is not one of its choices"));
	}

	#[cfg(unix)]
	#[test]
	fn load_should_reject_symlinks() {
		let dir = tempfile::tempdir().unwrap();
		std::fs::write(dir.path().join("pack.toml"), PACK).unwrap();
		std::os::unix::fs::symlink("/etc/hosts", dir.path().join("link")).unwrap();

		assert!(matches!(Pack::load(dir.path()), Err(PackError::Symlink(_))));
	}
}
