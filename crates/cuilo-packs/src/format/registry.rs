//! Items in the `registry-item.json` format as packs: the item and the items it requires become pieces
//! of one pack, with files placed and imports rewritten for the project's `registry` config, CSS and Tailwind
//! config patched into its stylesheet, and environment variables added to its env example file. In a
//! JavaScript-only project, TypeScript files become JavaScript through the type stripping of the user's runtimes.
//!
//! What cuilo builds follows the project and the runtime, so the pack's version and digest come from the items as
//! downloaded, which every machine agrees on.

mod javascript;
mod style;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;

use cuilo_core::model::Digest;
use cuilo_core::strip::{Runtime, Runtimes, StripTypes};
use cuilo_core::workspace::{RegistryConfig, parse_jsonc};
use serde::{Deserialize, Serialize};

use crate::SourceError;
use javascript::Placed;
use style::{Json, Parts, Tailwind};

const MAX_ITEMS: usize = 48;
/// Env example files, in order of preference; cuilo never writes `.env` itself.
const ENV_EXAMPLES: [&str; 4] = [".env.example", ".env.sample", ".env.template", ".env.dist"];

/// One registry item, as `registry-item.json` describes it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
	name: String,
	#[serde(default)]
	description: Option<String>,
	#[serde(default)]
	dependencies: Vec<String>,
	#[serde(default)]
	dev_dependencies: Vec<String>,
	#[serde(default)]
	registry_dependencies: Vec<String>,
	#[serde(default)]
	files: Vec<ItemFile>,
	#[serde(default)]
	css_vars: Option<serde_json::Value>,
	#[serde(default)]
	css: Option<Json>,
	#[serde(default)]
	tailwind: Option<Json>,
	#[serde(default)]
	env_vars: Option<Json>,
}

#[derive(Debug, Deserialize)]
struct ItemFile {
	path: String,
	#[serde(default)]
	content: Option<String>,
	#[serde(rename = "type")]
	kind: String,
	#[serde(default)]
	target: Option<String>,
}

/// Where a project puts registry items and how their imports read, from its `registry` config.
#[derive(Clone, Debug)]
pub struct Project {
	server_components: bool,
	aliases: Aliases,
	namespaces: BTreeMap<String, String>,
	/// Folder that `@/` points to, e.g. `src/`, or empty for the project root.
	base: String,
	/// The stylesheet for CSS, CSS variables and Tailwind v4 config, when it exists.
	css: Option<String>,
	/// The Tailwind major the project uses.
	tailwind: Option<Tailwind>,
	/// Whether the project has one of [`ENV_EXAMPLES`].
	env_example: bool,
	/// Why the project is JavaScript only, when it is.
	javascript: Option<&'static str>,
	/// `tsconfig.json` path aliases as (alias prefix, project folder), longest first.
	paths: Vec<(String, String)>,
	/// What converts TypeScript files when the project is JavaScript only.
	strip: Arc<dyn StripTypes>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Aliases {
	components: String,
	ui: String,
	lib: String,
	utils: String,
	hooks: String,
}

impl Project {
	/// The project at `root` with its `registry` config; unset aliases use the format's defaults.
	#[must_use]
	pub fn new(root: &Path, config: &RegistryConfig) -> Self {
		let set = &config.aliases;
		let components = set.components.clone().unwrap_or_else(|| "@/components".to_owned());
		let lib = set.lib.clone().unwrap_or_else(|| "@/lib".to_owned());
		let aliases = Aliases {
			ui: set.ui.clone().unwrap_or_else(|| format!("{components}/ui")),
			utils: set.utils.clone().unwrap_or_else(|| format!("{lib}/utils")),
			hooks: set.hooks.clone().unwrap_or_else(|| "@/hooks".to_owned()),
			components,
			lib,
		};
		let css = style::stylesheet(root, config);
		Self {
			tailwind: style::tailwind(root, css.as_deref()),
			css,
			env_example: ENV_EXAMPLES.iter().any(|file| root.join(file).is_file()),
			javascript: javascript_only(root),
			server_components: config.server_components,
			aliases,
			namespaces: config.namespaces.clone(),
			paths: ts_paths(root),
			strip: Arc::new(Runtimes::new(Some(runtime(root))).outside(root)),
			base: if root.join("src").is_dir() {
				"src/".to_owned()
			} else {
				String::new()
			},
		}
	}

	/// Converts TypeScript files with `strip` instead of the user's own runtimes.
	#[must_use]
	pub fn with_strip(mut self, strip: Arc<dyn StripTypes>) -> Self {
		self.strip = strip;
		self
	}

	/// Whether `specifier` names a file of the project rather than a package: a relative path, `@/`, `~`, `#`, or
	/// one of the project's aliases.
	fn is_local(&self, specifier: &str) -> bool {
		let aliases = &self.aliases;
		[".", "/", "~", "#", "@/"]
			.iter()
			.any(|prefix| specifier.starts_with(prefix))
			|| [
				&aliases.components,
				&aliases.ui,
				&aliases.lib,
				&aliases.utils,
				&aliases.hooks,
			]
			.into_iter()
			.chain(self.paths.iter().map(|(prefix, _)| prefix))
			.any(|alias| !alias.is_empty() && specifier.starts_with(alias.as_str()))
	}

	/// The URL of an item reference: an HTTPS URL, `@namespace/name` from the config, or a bare name
	/// next to the item that requires it.
	fn url(&self, reference: &str, beside: Option<&str>) -> Result<String, SourceError> {
		if reference.starts_with("https://") {
			return Ok(reference.to_owned());
		}
		if let Some((namespace, name)) = reference.split_once('/').filter(|_| reference.starts_with('@')) {
			let template = self.namespaces.get(namespace).ok_or_else(|| {
				SourceError::Registry(format!(
					"`{namespace}` is not in `registry.namespaces` of the project config"
				))
			})?;
			let url = template.replace("{name}", name);
			return if url.starts_with("https://") {
				Ok(url)
			} else {
				Err(SourceError::Registry(format!(
					"namespace `{namespace}` is not an HTTPS URL"
				)))
			};
		}
		match beside.and_then(|url| url.rsplit_once('/')) {
			Some((folder, _)) if is_name(reference) => Ok(format!("{folder}/{reference}.json")),
			_ => Err(SourceError::Registry(format!(
				"`{reference}` must be an HTTPS URL or `@namespace/name`"
			))),
		}
	}

	/// The project folder an alias such as `@/components/ui` points to, with a trailing `/`: through
	/// the project's `tsconfig.json` paths when one matches, else `@/` and `~/` mean the source folder.
	fn folder(&self, alias: &str) -> String {
		let alias = alias.trim_end_matches("/*").trim_end_matches('/');
		for (prefix, folder) in &self.paths {
			let prefix = prefix.trim_end_matches('/');
			if let Some(rest) = alias.strip_prefix(prefix)
				&& (rest.is_empty() || rest.starts_with('/'))
			{
				return format!("{}/", format!("{folder}{rest}").trim_end_matches('/'));
			}
		}
		let rest = alias
			.strip_prefix("@/")
			.or_else(|| alias.strip_prefix("~/"))
			.unwrap_or(alias);
		format!("{}{}/", self.base, rest.trim_matches('/'))
	}
}

/// Why the project at `root` is JavaScript only, as cuilo's stack detection decides it: `components.json` sets
/// `"tsx": false`, or it has a `package.json` but no `tsconfig.json`, Deno config or `typescript` package. `None`
/// for TypeScript projects.
fn javascript_only(root: &Path) -> Option<&'static str> {
	let read = |file: &str| std::fs::read_to_string(root.join(file)).ok();
	if let Some(tsx) = read("components.json")
		.and_then(|text| parse_jsonc(&text))
		.and_then(|components| components["tsx"].as_bool())
	{
		return (!tsx).then_some("its `components.json` sets `\"tsx\": false`");
	}
	if ["tsconfig.json", "deno.json", "deno.jsonc"]
		.iter()
		.any(|file| root.join(file).is_file())
	{
		return None;
	}
	let package = read("package.json").and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())?;
	let typescript = [
		"dependencies",
		"devDependencies",
		"peerDependencies",
		"optionalDependencies",
	]
	.iter()
	.any(|section| package[section].get("typescript").is_some());
	(!typescript).then_some("it has no `tsconfig.json` and no `typescript` package")
}

/// The JavaScript runtime the project at `root` uses, as stack detection decides it: Deno with a Deno config, Bun
/// with a Bun lockfile, `bunfig.toml`, `@types/bun` or `packageManager` naming it, else Node.
fn runtime(root: &Path) -> Runtime {
	if ["deno.json", "deno.jsonc"].iter().any(|file| root.join(file).is_file()) {
		return Runtime::Deno;
	}
	let package = std::fs::read_to_string(root.join("package.json"))
		.ok()
		.and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
		.unwrap_or_default();
	let declared = package["packageManager"]
		.as_str()
		.is_some_and(|manager| manager.split('@').next() == Some("bun"));
	let typed = ["dependencies", "devDependencies"]
		.iter()
		.any(|section| package[section].get("@types/bun").is_some());
	let files = ["bun.lock", "bun.lockb", "bunfig.toml"]
		.iter()
		.any(|file| root.join(file).is_file());
	if declared || typed || files {
		Runtime::Bun
	} else {
		Runtime::Node
	}
}

/// Path aliases from `tsconfig.json` or `jsconfig.json`, e.g. `~molecules/*` → `src/ui/molecules/`.
fn ts_paths(root: &Path) -> Vec<(String, String)> {
	let Some(config) = ["tsconfig.json", "jsconfig.json"]
		.iter()
		.find_map(|file| std::fs::read_to_string(root.join(file)).ok())
		.and_then(|text| parse_jsonc(&text))
	else {
		return Vec::new();
	};
	let options = &config["compilerOptions"];
	let base = options["baseUrl"]
		.as_str()
		.unwrap_or(".")
		.trim_start_matches("./")
		.trim_matches('/');
	let mut paths: Vec<(String, String)> = options["paths"]
		.as_object()
		.into_iter()
		.flatten()
		.filter_map(|(pattern, targets)| {
			let target = targets.as_array()?.first()?.as_str()?;
			let target = target
				.trim_start_matches("./")
				.trim_end_matches('*')
				.trim_end_matches('/');
			let folder = [base, target]
				.iter()
				.filter(|part| !part.is_empty() && **part != ".")
				.copied()
				.collect::<Vec<_>>()
				.join("/");
			let safe = !folder.split('/').any(|part| part == "..") && !folder.starts_with('/');
			safe.then(|| (pattern.trim_end_matches('*').trim_end_matches('/').to_owned(), folder))
		})
		.collect();
	paths.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
	paths
}

/// The registry items one reference reaches, by URL, as downloaded. The pack built from them is pinned by their
/// [`Self::digest`] rather than by the files it has, which follow the project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Items(BTreeMap<String, String>);

impl Items {
	/// The hash of every item with its URL; the same items give the same digest on every machine.
	pub(crate) fn digest(&self) -> Digest {
		Digest::of_files(self.0.iter().map(|(url, text)| (url.as_str(), text.as_bytes())))
	}

	/// The item downloaded from `url`.
	pub(crate) fn get(&self, url: &str) -> Option<&str> {
		self.0.get(url).map(String::as_str)
	}
}

/// A registry pack built for one project.
#[derive(Debug)]
pub(crate) struct Built {
	/// The pack's files.
	pub files: BTreeMap<String, Vec<u8>>,
	/// The items it was built from, which pin it.
	pub items: Items,
}

/// The pack for the item at `reference` and every item it requires, fetched with `get`.
pub(crate) fn pack_files(
	reference: &str,
	project: &Project,
	get: &dyn Fn(&str) -> Result<Vec<u8>, SourceError>,
) -> Result<Built, SourceError> {
	let fetched = fetch(reference, project, get)?;
	let mut files = BTreeMap::new();
	let mut writes = BTreeSet::new();
	let mut has_dependencies = false;
	let mut pieces = Vec::with_capacity(fetched.items.len());
	let mut placed = Vec::new();
	for (index, (item, url)) in fetched.items.iter().zip(&fetched.urls).enumerate() {
		let (mut piece, depends) = piece_manifest(item, url, &fetched.names, project);
		has_dependencies |= depends;
		let parts = Parts {
			css_vars: item.css_vars.as_ref(),
			css: item.css.as_ref(),
			tailwind: item.tailwind.as_ref().and_then(|tailwind| tailwind.get("config")),
		};
		let (style, styled) = style::convert(&item.name, &parts, project.css.as_deref(), project.tailwind.as_ref());
		piece.push_str(&style.patches);
		if styled && let Some(css) = &project.css {
			writes.insert(css.clone());
		}
		let mut steps = style.steps;
		if let Some(vars) = &item.env_vars {
			let (patch, env_steps) = env_vars(&item.name, vars, project.env_example);
			if !patch.is_empty() {
				writes.extend(ENV_EXAMPLES.iter().map(|file| (*file).to_owned()));
			}
			piece.push_str(&patch);
			steps.extend(env_steps);
		}
		for file in &item.files {
			let Some(content) = &file.content else {
				continue;
			};
			let content = rewrite_imports(content, &project.aliases);
			placed.push(Placed {
				item: index,
				path: file.path.clone(),
				target: target(project, file)?,
				content: if project.server_components {
					content
				} else {
					drop_use_client(&content)
				},
			});
		}
		pieces.push((piece, steps));
	}
	if let Some(reason) = project.javascript {
		let names: Vec<&str> = fetched.items.iter().map(|item| item.name.as_str()).collect();
		for (index, step) in javascript::convert(&mut placed, &names, project, reason)? {
			pieces[index].1.push(step);
		}
	}
	for file in placed {
		files.insert(
			format!("pieces/{}/files/{}", fetched.items[file.item].name, file.target),
			file.content.into_bytes(),
		);
		writes.insert(file.target);
	}
	for (item, (mut piece, steps)) in fetched.items.iter().zip(pieces) {
		piece.push_str(&steps_tables(&steps));
		files.insert(format!("pieces/{}/piece.toml", item.name), piece.into_bytes());
	}
	let main = &fetched.items[0];
	let description = main
		.description
		.clone()
		.unwrap_or_else(|| format!("registry item `{}`", main.name));
	let write_paths: Vec<String> = writes.iter().map(|path| quote(path)).collect();
	let body = format!(
		"description = {}\n\n[permissions]\nwrite = [{}]\ndependencies = {has_dependencies}\n",
		quote(&description),
		write_paths.join(", ")
	);
	let manifest = format!(
		"schema_version = 1\nname = {}\nversion = \"0.0.0-h{}\"\n{body}",
		quote(&format!("registry-{}", main.name)),
		&fetched.downloaded.digest().hex()[..12],
	);
	files.insert("pack.toml".to_owned(), manifest.into_bytes());
	Ok(Built {
		files,
		items: fetched.downloaded,
	})
}

/// A next step of a registry piece, in English and Mexican Spanish.
#[derive(Debug)]
struct Step {
	id: &'static str,
	en: String,
	es: String,
}

impl Step {
	fn new(id: &'static str, en: String, es: String) -> Self {
		Self { id, en, es }
	}
}

/// `[[steps]]` tables and their Mexican Spanish translations.
fn steps_tables(steps: &[Step]) -> String {
	if steps.is_empty() {
		return String::new();
	}
	let mut tables = String::new();
	for step in steps {
		let _ = write!(
			tables,
			"\n[[steps]]\nid = \"{}\"\ntext = {}\n",
			step.id,
			quote(&step.en)
		);
	}
	tables.push_str("\n[translations.es-mx.steps]\n");
	for step in steps {
		let _ = writeln!(tables, "{} = {}", step.id, quote(&step.es));
	}
	tables
}

/// An `env` patch for an item's `envVars` when the project has an env example file, and steps for the variables
/// it can't take: all of them without that file, and those whose name or value would break it.
fn env_vars(item: &str, vars: &Json, has_example: bool) -> (String, Vec<Step>) {
	let (vars, broken): (Vec<EnvVar<'_>>, Vec<EnvVar<'_>>) = vars
		.entries()
		.iter()
		.filter_map(|(name, value)| match value {
			Json::Null => Some((name.as_str(), "")),
			value => Some((name.as_str(), value.scalar()?)),
		})
		.partition(|(name, value)| is_env_name(name) && !value.contains(['\n', '\r', '\0']));
	let listed = |vars: &[EnvVar<'_>]| {
		vars
			.iter()
			.map(|(name, value)| format!("`{name}={}`", value.escape_debug()))
			.collect::<Vec<_>>()
			.join(", ")
	};
	let mut patch = String::new();
	let mut steps = Vec::new();
	if has_example && !vars.is_empty() {
		let entries: Vec<String> = vars
			.iter()
			.map(|(name, value)| format!("{} = {}", quote(name), quote(value)))
			.collect();
		let files: Vec<String> = ENV_EXAMPLES.iter().map(|file| quote(file)).collect();
		patch = format!(
			"\n[[patches]]\nkind = \"env\"\nfile = [{}]\nvars = {{ {} }}\n",
			files.join(", "),
			entries.join(", ")
		);
	} else if !vars.is_empty() {
		let listed = listed(&vars);
		steps.push(Step::new(
			"env",
			format!(
				"Set the environment variables of `{item}`, e.g. in `.env.local`: {listed}. cuilo adds them to `.env.example` when the project has one, and never writes `.env` files."
			),
			format!(
				"Define las variables de entorno de `{item}`, p. ej. en `.env.local`: {listed}. cuilo las agrega a `.env.example` cuando el proyecto tiene uno, y nunca escribe archivos `.env`."
			),
		));
	}
	if !broken.is_empty() {
		let listed = listed(&broken);
		steps.push(Step::new(
			"env-unsupported",
			format!("cuilo could not add these environment variables of `{item}`, whose name or value an env file can't hold as written: {listed}."),
			format!("cuilo no pudo agregar estas variables de entorno de `{item}`, cuyo nombre o valor no cabe tal cual en un archivo de entorno: {listed}."),
		));
	}
	(patch, steps)
}

/// An environment variable's name and example value.
type EnvVar<'a> = (&'a str, &'a str);

/// Whether `name` is an environment variable name an env file takes, e.g. `DATABASE_URL`.
fn is_env_name(name: &str) -> bool {
	name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
		&& name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Every item reached from one reference, in the order fetched.
struct Fetched {
	items: Vec<Item>,
	/// The URL each item came from.
	urls: Vec<String>,
	/// The item name each fetched URL served.
	names: BTreeMap<String, String>,
	/// Every item fetched, as downloaded.
	downloaded: Items,
}

fn fetch(
	reference: &str,
	project: &Project,
	get: &dyn Fn(&str) -> Result<Vec<u8>, SourceError>,
) -> Result<Fetched, SourceError> {
	let mut queue: VecDeque<(String, Option<String>)> = VecDeque::from([(reference.to_owned(), None)]);
	let mut seen = BTreeSet::new();
	let mut items: Vec<Item> = Vec::new();
	let mut urls = Vec::new();
	let mut names = BTreeMap::new();
	let mut downloaded = BTreeMap::new();
	while let Some((next, beside)) = queue.pop_front() {
		let url = project.url(&next, beside.as_deref())?;
		if !seen.insert(url.clone()) {
			continue;
		}
		if seen.len() > MAX_ITEMS {
			return Err(SourceError::Registry(format!("more than {MAX_ITEMS} registry items")));
		}
		let text =
			String::from_utf8(get(&url)?).map_err(|_| SourceError::Registry(format!("`{url}` is not UTF-8 text")))?;
		let item: Item = serde_json::from_str(&text).map_err(|error| SourceError::Registry(format!("`{url}`: {error}")))?;
		downloaded.insert(url.clone(), text);
		if !is_name(&item.name) {
			return Err(SourceError::Registry(format!(
				"`{url}`: item name `{}` is not a plain name",
				item.name
			)));
		}
		names.insert(url.clone(), item.name.clone());
		if items.iter().all(|known| known.name != item.name) {
			queue.extend(
				item
					.registry_dependencies
					.iter()
					.map(|dependency| (dependency.clone(), Some(url.clone()))),
			);
			urls.push(url);
			items.push(item);
		}
	}
	Ok(Fetched {
		items,
		urls,
		names,
		downloaded: Items(downloaded),
	})
}

/// The `piece.toml` of one item, and whether it lists packages.
fn piece_manifest(item: &Item, url: &str, names: &BTreeMap<String, String>, project: &Project) -> (String, bool) {
	let mut piece = format!("schema_version = 1\nname = {}\ntarget = \"\"\n", quote(&item.name));
	if let Some(description) = &item.description {
		let _ = writeln!(piece, "description = {}", quote(description));
	}
	let requires: BTreeSet<String> = item
		.registry_dependencies
		.iter()
		.filter_map(|reference| names.get(&project.url(reference, Some(url)).ok()?))
		.filter(|name| **name != item.name)
		.map(|name| quote(name))
		.collect();
	if !requires.is_empty() {
		let _ = writeln!(
			piece,
			"requires = [{}]",
			requires.into_iter().collect::<Vec<_>>().join(", ")
		);
	}
	let mut depends = false;
	for (packages, dev) in [(&item.dependencies, false), (&item.dev_dependencies, true)] {
		for package in packages {
			let (name, version) = split_package(package);
			let _ = write!(
				piece,
				"\n[[dependencies]]\necosystem = \"npm\"\nname = {}\nversion = {}\n",
				quote(name),
				quote(version)
			);
			if dev {
				piece.push_str("dev = true\n");
			}
			depends = true;
		}
	}
	(piece, depends)
}

/// Where a file goes in the project, following the format's rules for each file type.
fn target(project: &Project, file: &ItemFile) -> Result<String, SourceError> {
	let name = file.path.rsplit('/').next().unwrap_or(&file.path);
	let aliases = &project.aliases;
	let path = match &file.target {
		Some(target) if !target.is_empty() => {
			let placeholders = [
				("@components/", &aliases.components),
				("@ui/", &aliases.ui),
				("@lib/", &aliases.lib),
				("@hooks/", &aliases.hooks),
			];
			placeholders
				.iter()
				.find_map(|(placeholder, alias)| {
					target
						.strip_prefix(placeholder)
						.map(|rest| format!("{}{rest}", project.folder(alias)))
				})
				.unwrap_or_else(|| target.trim_start_matches("~/").to_owned())
		}
		_ => {
			let folder = match file.kind.as_str() {
				"registry:ui" => &aliases.ui,
				"registry:lib" => &aliases.lib,
				"registry:hook" => &aliases.hooks,
				"registry:component" | "registry:block" => &aliases.components,
				kind => {
					return Err(SourceError::Registry(format!(
						"`{}` has type `{kind}` but no `target`",
						file.path
					)));
				}
			};
			format!("{}{name}", project.folder(folder))
		}
	};
	let valid = !path.is_empty()
		&& !path.starts_with('/')
		&& path
			.split('/')
			.all(|part| !part.is_empty() && part != "." && part != "..");
	if !valid {
		return Err(SourceError::Registry(format!(
			"`{}` targets an unsafe path `{path}`",
			file.path
		)));
	}
	if is_env_file(&path) {
		return Err(SourceError::Registry(format!(
			"`{}` targets `{path}`, an env file, which can hold secrets; cuilo never writes `.env` files, and adds an item's variables to the project's `.env.example` through its `envVars`",
			file.path
		)));
	}
	Ok(path)
}

/// Whether `path` is an env file other than one of [`ENV_EXAMPLES`], e.g. `.env`, `apps/web/.env.local` or `.ENVRC`.
fn is_env_file(path: &str) -> bool {
	let name = path.rsplit('/').next().unwrap_or(path);
	name.to_ascii_lowercase().starts_with(".env") && !ENV_EXAMPLES.contains(&name)
}

/// Points quoted `@/…` imports, from the registry or the format's default aliases, at the project's aliases.
fn rewrite_imports(content: &str, aliases: &Aliases) -> String {
	let mut output = String::with_capacity(content.len());
	let mut rest = content;
	while let Some(at) = [rest.find("\"@/"), rest.find("'@/")].into_iter().flatten().min() {
		let quote = &rest[at..=at];
		output.push_str(&rest[..=at]);
		rest = &rest[at + 1..];
		let end = rest.find(quote).filter(|end| !rest[..*end].contains('\n'));
		let Some(end) = end else {
			continue;
		};
		let specifier = &rest[..end];
		output.push_str(&rewrite_specifier(specifier, aliases).unwrap_or_else(|| specifier.to_owned()));
		rest = &rest[end..];
	}
	output.push_str(rest);
	output
}

fn rewrite_specifier(specifier: &str, aliases: &Aliases) -> Option<String> {
	let path = match specifier.strip_prefix("@/registry/") {
		Some(registry) => registry.split_once('/')?.1.to_owned(),
		None => specifier.strip_prefix("@/")?.to_owned(),
	};
	let (kind, name) = path.split_once('/')?;
	Some(match (kind, name) {
		("lib", "utils") => aliases.utils.clone(),
		("lib", _) => format!("{}/{name}", aliases.lib),
		("hooks", _) => format!("{}/{name}", aliases.hooks),
		("ui", _) => format!("{}/{name}", aliases.ui),
		("components", rest) => match rest.strip_prefix("ui/") {
			Some(ui) => format!("{}/{ui}", aliases.ui),
			None => format!("{}/{rest}", aliases.components),
		},
		_ => return None,
	})
}

/// Removes a leading `"use client"` directive, which only React Server Components projects need.
fn drop_use_client(content: &str) -> String {
	let trimmed = content.trim_start();
	for directive in ["\"use client\"", "'use client'"] {
		if let Some(rest) = trimmed.strip_prefix(directive) {
			return rest.trim_start_matches(';').trim_start_matches(['\r', '\n']).to_owned();
		}
	}
	content.to_owned()
}

/// `name` and version of an npm dependency such as `@scope/pkg@^1.2`; `latest` when none is given.
fn split_package(package: &str) -> (&str, &str) {
	match package.rfind('@') {
		Some(at) if at > 0 => (&package[..at], &package[at + 1..]),
		_ => (package, "latest"),
	}
}

fn quote(text: &str) -> String {
	let mut quoted = String::with_capacity(text.len() + 2);
	quoted.push('"');
	for c in text.chars() {
		match c {
			'"' => quoted.push_str("\\\""),
			'\\' => quoted.push_str("\\\\"),
			'\n' => quoted.push_str("\\n"),
			'\r' => quoted.push_str("\\r"),
			'\t' => quoted.push_str("\\t"),
			c if c.is_control() => {
				let _ = write!(quoted, "\\u{:04X}", u32::from(c));
			}
			c => quoted.push(c),
		}
	}
	quoted.push('"');
	quoted
}

fn is_name(text: &str) -> bool {
	(1..=56).contains(&text.len())
		&& text.starts_with(|c: char| c.is_ascii_lowercase())
		&& text
			.chars()
			.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
pub(crate) mod tests {
	use super::*;
	use cuilo_core::RelPath;
	use cuilo_core::strip::{Attempt, Converted, Refusal, StripError, Unavailable};
	use cuilo_core::workspace::RegistryAliases;

	pub(crate) const BUTTON: &str = r#"{"name":"button","dependencies":["cn","radix-ui@^1.4"],"registryDependencies":["utils"],"files":[{"path":"registry/default/ui/button.tsx","type":"registry:ui","content":"\"use client\"\n\nimport { cn } from \"@/registry/default/lib/utils\"\nimport { useX } from '@/hooks/use-x'\nexport const label = \"@/not/an/alias\"\n"}],"type":"registry:ui"}"#;
	pub(crate) const UTILS: &str = r#"{"name":"utils","dependencies":["cn"],"files":[{"path":"registry/default/lib/utils.ts","type":"registry:lib","content":"export { cn } from \"cn\"\n"}],"cssVars":{"light":{"x":"1"}},"type":"registry:lib"}"#;
	pub(crate) const BUTTON_URL: &str = "https://registry.example/r/button.json";

	pub(crate) fn serve(url: &str) -> Result<Vec<u8>, SourceError> {
		match url {
			"https://registry.example/r/button.json" => Ok(BUTTON.as_bytes().to_vec()),
			"https://registry.example/r/utils.json" => Ok(UTILS.as_bytes().to_vec()),
			_ => Err(SourceError::NotFound(url.to_owned())),
		}
	}

	fn project(config: &RegistryConfig, src: bool) -> (tempfile::TempDir, Project) {
		let dir = tempfile::tempdir().unwrap();
		if src {
			std::fs::create_dir(dir.path().join("src")).unwrap();
		}
		let project = Project::new(dir.path(), config);
		(dir, project)
	}

	fn text(files: &BTreeMap<String, Vec<u8>>, path: &str) -> String {
		String::from_utf8(files[path].clone()).unwrap()
	}

	#[test]
	fn pack_files_should_place_files_and_require_items_beside_it() {
		let (_dir, project) = project(&RegistryConfig::default(), true);

		let files = pack_files(BUTTON_URL, &project, &serve).unwrap().files;

		assert_eq!(
			files.keys().collect::<Vec<_>>(),
			[
				"pack.toml",
				"pieces/button/files/src/components/ui/button.tsx",
				"pieces/button/piece.toml",
				"pieces/utils/files/src/lib/utils.ts",
				"pieces/utils/piece.toml",
			]
		);
		let piece = text(&files, "pieces/button/piece.toml");
		assert!(piece.contains("requires = [\"utils\"]"), "{piece}");
		assert!(piece.contains("name = \"radix-ui\"\nversion = \"^1.4\""), "{piece}");
		assert!(piece.contains("name = \"cn\"\nversion = \"latest\""), "{piece}");
	}

	#[test]
	fn pack_files_should_rewrite_imports_for_the_projects_aliases() {
		let config = RegistryConfig {
			server_components: true,
			aliases: RegistryAliases {
				components: Some("~/ui-kit".to_owned()),
				utils: Some("~/lib/cn".to_owned()),
				hooks: Some("~/hooks".to_owned()),
				..RegistryAliases::default()
			},
			..RegistryConfig::default()
		};
		let (_dir, project) = project(&config, false);

		let files = pack_files(BUTTON_URL, &project, &serve).unwrap().files;

		assert_eq!(
			text(&files, "pieces/button/files/ui-kit/ui/button.tsx"),
			"\"use client\"\n\nimport { cn } from \"~/lib/cn\"\nimport { useX } from '~/hooks/use-x'\nexport const label = \"@/not/an/alias\"\n"
		);
	}

	#[test]
	fn pack_files_should_drop_use_client_outside_server_components() {
		let (_dir, project) = project(&RegistryConfig::default(), false);

		let files = pack_files(BUTTON_URL, &project, &serve).unwrap().files;

		assert!(text(&files, "pieces/button/files/components/ui/button.tsx").starts_with("import { cn }"));
	}

	#[test]
	fn pack_files_should_list_what_it_did_not_apply_as_translated_steps() {
		let (_dir, project) = project(&RegistryConfig::default(), false);

		let files = pack_files(BUTTON_URL, &project, &serve).unwrap().files;

		let manifest = text(&files, "pack.toml");
		assert!(manifest.contains("name = \"registry-button\""), "{manifest}");
		assert!(manifest.contains("version = \"0.0.0-h"), "{manifest}");
		let utils = text(&files, "pieces/utils/piece.toml");
		assert!(
			utils.contains("[[steps]]\nid = \"stylesheet\"\ntext = \"cuilo found no stylesheet for the CSS of `utils`"),
			"{utils}"
		);
		assert!(utils.contains("``:root { --x: 1; }``"), "{utils}");
		assert!(
			utils.contains("[translations.es-mx.steps]\nstylesheet = \"cuilo no encontró"),
			"{utils}"
		);
	}

	/// Finds no runtime: Node is missing and Bun has no type stripping.
	#[derive(Debug)]
	struct NoRuntime;

	impl StripTypes for NoRuntime {
		fn strip(&self, _sources: &[&str]) -> Result<Converted, StripError> {
			Err(StripError::NoRuntime(vec![
				Attempt {
					runtime: Runtime::Node,
					reason: Unavailable::Missing,
				},
				Attempt {
					runtime: Runtime::Bun,
					reason: Unavailable::NoStripping {
						version: "1.4.4".to_owned(),
					},
				},
			]))
		}
	}

	/// Converts with Deno by dropping `: string`, or refuses the first source that holds `refuse`.
	#[derive(Debug, Default)]
	struct Fake {
		refuse: Option<(&'static str, Refusal)>,
		seen: std::sync::Mutex<Vec<String>>,
	}

	impl StripTypes for Fake {
		fn strip(&self, sources: &[&str]) -> Result<Converted, StripError> {
			self
				.seen
				.lock()
				.unwrap()
				.extend(sources.iter().map(|source| (*source).to_owned()));
			if let Some((needle, reason)) = &self.refuse
				&& let Some(file) = sources.iter().position(|source| source.contains(needle))
			{
				return Err(StripError::Refused {
					runtime: Runtime::Deno,
					file,
					reason: reason.clone(),
				});
			}
			Ok(Converted {
				runtime: Runtime::Deno,
				files: sources.iter().map(|source| source.replace(": string", "")).collect(),
			})
		}
	}

	/// A JavaScript-only project, by its `package.json`, with `src/`.
	fn javascript_project(strip: Arc<dyn StripTypes>) -> (tempfile::TempDir, Project) {
		let dir = tempfile::tempdir().unwrap();
		std::fs::create_dir(dir.path().join("src")).unwrap();
		std::fs::write(dir.path().join("package.json"), r#"{"dependencies": {"react": "19"}}"#).unwrap();
		let project = Project::new(dir.path(), &RegistryConfig::default()).with_strip(strip);
		(dir, project)
	}

	fn item_with(files: &[(&str, &str, &str)]) -> String {
		let files: Vec<serde_json::Value> = files
			.iter()
			.map(|(path, kind, content)| serde_json::json!({ "path": path, "type": kind, "content": content }))
			.collect();
		serde_json::json!({ "name": "card", "files": files }).to_string()
	}

	#[test]
	fn pack_files_should_refuse_typescript_and_name_the_runtimes_when_none_strips_types() {
		for (file, content, reason) in [
			(
				"package.json",
				"{\"dependencies\": {\"react\": \"19\"}}",
				"it has no `tsconfig.json` and no `typescript` package",
			),
			(
				"components.json",
				"{\"tsx\": false}",
				"its `components.json` sets `\"tsx\": false`",
			),
		] {
			let dir = tempfile::tempdir().unwrap();
			std::fs::write(dir.path().join(file), content).unwrap();
			let project = Project::new(dir.path(), &RegistryConfig::default()).with_strip(Arc::new(NoRuntime));

			let error = pack_files(BUTTON_URL, &project, &serve).unwrap_err().to_string();

			assert_eq!(
				error,
				format!(
					"registry item: `button` needs TypeScript: its file `registry/default/ui/button.tsx` is TypeScript, and this project is JavaScript only, as {reason}. cuilo converts TypeScript to JavaScript with the type stripping of Node 22.13 or later or Deno 2.8.2 or later, and found none to use: `node` is not installed; Bun 1.4.4 has no type stripping. Install one of them, or add TypeScript to the project to use this item"
				)
			);
		}
	}

	#[test]
	fn pack_files_should_convert_typescript_renaming_files_and_the_imports_that_name_them() {
		let strip = Arc::new(Fake::default());
		let (_dir, project) = javascript_project(strip.clone());
		let item = item_with(&[
			(
				"ui/card.tsx",
				"registry:ui",
				"import { title } from \"./title.ts\"\nimport { Body } from \"./body.js\"\nimport { cn } from \"@/registry/new-york/lib/cn.ts\"\nimport { twMerge } from \"tailwind-merge.ts\"\nexport const card = (name: string) => [title, Body, cn, twMerge, name]\n",
			),
			("ui/title.ts", "registry:ui", "export const title: string = \"Card\"\n"),
			("ui/body.tsx", "registry:ui", "export const Body = 1\n"),
			(
				"ui/card.d.ts",
				"registry:ui",
				"export declare const card: (name: string) => unknown[]\n",
			),
			("ui/legacy.js", "registry:ui", "export { title } from \"./title.ts\"\n"),
		]);

		let files = pack_files("https://registry.example/r/card.json", &project, &|_| {
			Ok(item.as_bytes().to_vec())
		})
		.unwrap()
		.files;

		assert_eq!(
			files.keys().collect::<Vec<_>>(),
			[
				"pack.toml",
				"pieces/card/files/src/components/ui/body.jsx",
				"pieces/card/files/src/components/ui/card.d.ts",
				"pieces/card/files/src/components/ui/card.jsx",
				"pieces/card/files/src/components/ui/legacy.js",
				"pieces/card/files/src/components/ui/title.js",
				"pieces/card/piece.toml",
			]
		);
		assert_eq!(
			text(&files, "pieces/card/files/src/components/ui/card.jsx"),
			"import { title } from \"./title.js\"\nimport { Body } from \"./body.jsx\"\nimport { cn } from \"@/lib/cn.js\"\nimport { twMerge } from \"tailwind-merge.ts\"\nexport const card = (name) => [title, Body, cn, twMerge, name]\n"
		);
		assert_eq!(
			text(&files, "pieces/card/files/src/components/ui/legacy.js"),
			"export { title } from \"./title.js\"\n"
		);
		assert_eq!(
			text(&files, "pieces/card/files/src/components/ui/card.d.ts"),
			"export declare const card: (name: string) => unknown[]\n"
		);
		assert_eq!(strip.seen.lock().unwrap().len(), 3, "it converted a declaration file");
		let piece = text(&files, "pieces/card/piece.toml");
		assert!(
			piece.contains("id = \"javascript\"\ntext = \"Check the JavaScript that cuilo converted from the TypeScript of `card` with Deno's type stripping: `src/components/ui/card.jsx`, `src/components/ui/title.js`, `src/components/ui/body.jsx`.\""),
			"{piece}"
		);
		assert!(
			piece.contains("javascript = \"Revisa el JavaScript que cuilo convirtió del TypeScript de `card` con la eliminación de tipos de Deno: `src/components/ui/card.jsx`, `src/components/ui/title.js`, `src/components/ui/body.jsx`.\""),
			"{piece}"
		);
		assert!(
			text(&files, "pack.toml").contains("\"src/components/ui/card.jsx\""),
			"the pack may not write the files it places"
		);
		cuilo_core::Pack::from_files(files).expect("a converted item is a valid pack");
	}

	#[test]
	fn pack_files_should_refuse_typescript_the_runtime_cannot_strip() {
		for (path, refusal, why) in [
			(
				"ui/tone.ts",
				Refusal::Unsupported("TypeScript enum is not supported in strip-only mode".to_owned()),
				"Deno's type stripping can't convert it: it uses TypeScript that needs compiling, such as `enum`, `namespace` or parameter properties (TypeScript enum is not supported in strip-only mode). Add TypeScript to the project",
			),
			(
				"ui/card.tsx",
				Refusal::Syntax("Expression expected".to_owned()),
				"Deno's type stripping can't convert it: it has JSX, and the type stripping of Node and Deno reads TypeScript without JSX (Expression expected). cuilo doesn't convert TSX with JSX yet; add TypeScript to the project",
			),
			(
				"ui/broken.ts",
				Refusal::Syntax("Expected ';'".to_owned()),
				"Deno's type stripping can't read it: Expected ';'. Add TypeScript to the project",
			),
		] {
			let strip = Arc::new(Fake {
				refuse: Some(("refuse me", refusal)),
				..Fake::default()
			});
			let (_dir, project) = javascript_project(strip);
			let item = item_with(&[
				("ui/fine.ts", "registry:ui", "export const fine = 1\n"),
				(path, "registry:ui", "// refuse me\n"),
			]);

			let error = pack_files("https://registry.example/r/card.json", &project, &|_| {
				Ok(item.as_bytes().to_vec())
			})
			.unwrap_err();

			assert_eq!(
				error.to_string(),
				format!(
					"registry item: `card` needs TypeScript: its file `{path}` is TypeScript, and this project is JavaScript only, as it has no `tsconfig.json` and no `typescript` package. {why} to use this item"
				)
			);
		}
	}

	#[test]
	fn pack_files_should_refuse_files_that_convert_to_the_same_name() {
		let (_dir, project) = javascript_project(Arc::new(Fake::default()));
		let item = item_with(&[
			("ui/card.ts", "registry:ui", "export const a = 1\n"),
			("ui/card.js", "registry:ui", "export const b = 2\n"),
		]);

		let error = pack_files("https://registry.example/r/card.json", &project, &|_| {
			Ok(item.as_bytes().to_vec())
		})
		.unwrap_err();

		assert_eq!(
			error.to_string(),
			"registry item: `card`: its files `ui/card.ts` and `ui/card.js` would both be `src/components/ui/card.js` in JavaScript"
		);
	}

	#[test]
	fn pack_files_should_leave_typescript_alone_in_a_typescript_project() {
		let strip = Arc::new(NoRuntime);
		let dir = tempfile::tempdir().unwrap();
		std::fs::write(dir.path().join("package.json"), "{}").unwrap();
		std::fs::write(dir.path().join("tsconfig.json"), "{}").unwrap();
		let project = Project::new(dir.path(), &RegistryConfig::default()).with_strip(strip);

		let files = pack_files(BUTTON_URL, &project, &serve).unwrap().files;

		assert!(files.contains_key("pieces/button/files/components/ui/button.tsx"));
	}

	#[test]
	fn runtime_should_follow_the_projects_deno_or_bun_files_else_node() {
		let runtime_of = |files: &[(&str, &str)]| {
			let dir = tempfile::tempdir().unwrap();
			for (file, text) in files {
				std::fs::write(dir.path().join(file), text).unwrap();
			}
			runtime(dir.path())
		};

		assert_eq!(runtime_of(&[("package.json", "{}")]), Runtime::Node);
		assert_eq!(runtime_of(&[("package.json", "{}"), ("bun.lock", "")]), Runtime::Bun);
		assert_eq!(
			runtime_of(&[("package.json", r#"{"packageManager": "bun@1.4.4"}"#)]),
			Runtime::Bun
		);
		assert_eq!(
			runtime_of(&[("package.json", r#"{"devDependencies": {"@types/bun": "1"}}"#)]),
			Runtime::Bun
		);
		assert_eq!(runtime_of(&[("deno.json", "{}"), ("bun.lock", "")]), Runtime::Deno);
	}

	#[test]
	fn pack_files_should_take_javascript_items_in_a_javascript_project() {
		let dir = tempfile::tempdir().unwrap();
		std::fs::write(dir.path().join("package.json"), "{}").unwrap();
		std::fs::write(dir.path().join("jsconfig.json"), "{}").unwrap();
		let project = Project::new(dir.path(), &RegistryConfig::default());
		let item =
			r#"{"name":"badge","files":[{"path":"ui/badge.jsx","type":"registry:ui","content":"export const Badge = 1\n"}]}"#;

		let files = pack_files("https://registry.example/r/badge.json", &project, &|_| {
			Ok(item.as_bytes().to_vec())
		})
		.unwrap()
		.files;

		assert!(
			files.contains_key("pieces/badge/files/components/ui/badge.jsx"),
			"{:?}",
			files.keys()
		);
	}

	#[test]
	fn env_vars_should_patch_an_example_file_and_never_a_real_one() {
		let item = r#"{"name":"mail","envVars":{"SMTP_URL":"smtp://localhost","EMPTY":null,"MY-VAR":"x"}}"#;
		let get = |_: &str| Ok(item.as_bytes().to_vec());
		let dir = tempfile::tempdir().unwrap();
		std::fs::write(dir.path().join(".env"), "SMTP_URL=secret\n").unwrap();

		let without = pack_files(
			"https://r.example/mail.json",
			&Project::new(dir.path(), &RegistryConfig::default()),
			&get,
		)
		.unwrap()
		.files;
		std::fs::write(dir.path().join(".env.sample"), "").unwrap();
		let with = pack_files(
			"https://r.example/mail.json",
			&Project::new(dir.path(), &RegistryConfig::default()),
			&get,
		)
		.unwrap()
		.files;

		let piece = text(&without, "pieces/mail/piece.toml");
		assert!(!piece.contains("kind = \"env\""), "{piece}");
		assert!(piece.contains("`SMTP_URL=smtp://localhost`, `EMPTY=`"), "{piece}");
		let piece = text(&with, "pieces/mail/piece.toml");
		assert!(
			piece.contains("kind = \"env\"\nfile = [\".env.example\", \".env.sample\", \".env.template\", \".env.dist\"]\nvars = { \"SMTP_URL\" = \"smtp://localhost\", \"EMPTY\" = \"\" }"),
			"{piece}"
		);
		assert!(!piece.contains("id = \"env\""), "{piece}");
		assert!(
			piece.contains("id = \"env-unsupported\"\ntext = \"cuilo could not add these environment variables of `mail`, whose name or value an env file can't hold as written: `MY-VAR=x`.\""),
			"{piece}"
		);
		assert!(text(&with, "pack.toml").contains("\".env.sample\""));
		assert!(!text(&with, "pack.toml").contains("\".env\""));
		assert_eq!(
			text(&without, "pack.toml").lines().nth(2),
			text(&with, "pack.toml").lines().nth(2),
			"the version follows the item, not what cuilo builds from it"
		);
		cuilo_core::Pack::from_files(without).expect("a piece of steps only is a valid pack");
		cuilo_core::Pack::from_files(with).expect("an env patch is a valid pack");
	}

	#[test]
	fn tailwind_v3_should_leave_the_config_to_the_user_and_keep_keyframes_at_the_top() {
		let dir = tempfile::tempdir().unwrap();
		std::fs::create_dir(dir.path().join("src")).unwrap();
		std::fs::write(dir.path().join("src/index.css"), "@tailwind base;\n").unwrap();
		std::fs::write(dir.path().join("tailwind.config.js"), "module.exports = {}\n").unwrap();
		let project = Project::new(dir.path(), &RegistryConfig::default());
		let item = r#"{"name":"wiggle","cssVars":{"theme":{"--animate-wiggle":"wiggle 1s"}},"css":{"@keyframes wiggle":{"50%":{"transform":"rotate(3deg)"}}},"tailwind":{"config":{"theme":{"extend":{"colors":{"x":"red"}}}}}}"#;

		let files = pack_files("https://r.example/wiggle.json", &project, &|_| {
			Ok(item.as_bytes().to_vec())
		})
		.unwrap()
		.files;

		let piece = text(&files, "pieces/wiggle/piece.toml");
		assert!(
			piece.contains(
				"file = \"src/index.css\"\nblock = [\"@keyframes wiggle\", \"50%\"]\ndeclarations = [\"transform: rotate(3deg)\"]"
			),
			"{piece}"
		);
		assert!(
			piece.contains("Merge the Tailwind config of `wiggle` into `tailwind.config.js` yourself"),
			"{piece}"
		);
		assert!(piece.contains("``{\\\"theme\\\":{\\\"extend\\\""), "{piece}");
		assert!(piece.contains("id = \"theme-variables\""), "{piece}");
		assert!(
			!piece.contains("selector = \"@theme") && !piece.contains("[\"@theme"),
			"{piece}"
		);
	}

	#[test]
	fn css_vars_should_become_patches_when_the_stylesheet_exists() {
		let config = RegistryConfig {
			css: Some(RelPath::new("src/app.css").unwrap()),
			..RegistryConfig::default()
		};
		let dir = tempfile::tempdir().unwrap();
		std::fs::create_dir(dir.path().join("src")).unwrap();
		std::fs::write(dir.path().join("src/app.css"), ":root {}\n").unwrap();
		let project = Project::new(dir.path(), &config);

		let files = pack_files(BUTTON_URL, &project, &serve).unwrap().files;

		let utils = text(&files, "pieces/utils/piece.toml");
		assert!(
			utils.contains("kind = \"css_vars\"\nfile = \"src/app.css\"\nselector = \":root\"\nvars = { \"x\" = \"1\" }"),
			"{utils}"
		);
		assert!(!utils.contains("[[steps]]"), "{utils}");
		let manifest = text(&files, "pack.toml");
		assert!(manifest.contains("\"src/app.css\""), "{manifest}");
	}

	#[test]
	fn project_url_should_use_namespaces_and_refuse_bare_names_at_the_top() {
		let config = RegistryConfig {
			namespaces: BTreeMap::from([
				("@acme".to_owned(), "https://acme.dev/r/{name}.json".to_owned()),
				("@plain".to_owned(), "http://x/{name}".to_owned()),
			]),
			..RegistryConfig::default()
		};
		let (_dir, project) = project(&config, false);

		assert_eq!(project.url("@acme/card", None).unwrap(), "https://acme.dev/r/card.json");
		assert_eq!(
			project.url("utils", Some("https://acme.dev/r/card.json")).unwrap(),
			"https://acme.dev/r/utils.json"
		);
		assert!(project.url("@plain/card", None).is_err());
		assert!(project.url("@other/card", None).is_err());
		assert!(project.url("card", None).is_err());
	}

	#[test]
	fn aliases_should_resolve_through_tsconfig_paths() {
		let dir = tempfile::tempdir().unwrap();
		std::fs::create_dir(dir.path().join("src")).unwrap();
		std::fs::write(
			dir.path().join("tsconfig.json"),
			r#"{
				// comments are allowed
				"compilerOptions": { "baseUrl": ".", "paths": {
					"~molecules/*": ["./src/ui/molecules/*"],
					"~utils/*": ["./src/logic/utils/*"],
					"~escape/*": ["../outside/*"],
				} }
			}"#,
		)
		.unwrap();
		let config = RegistryConfig {
			aliases: RegistryAliases {
				components: Some("~molecules".to_owned()),
				ui: Some("~molecules".to_owned()),
				utils: Some("~utils/shadcn".to_owned()),
				..RegistryAliases::default()
			},
			..RegistryConfig::default()
		};
		let project = Project::new(dir.path(), &config);

		let files = pack_files(BUTTON_URL, &project, &serve).unwrap().files;

		assert!(
			files.contains_key("pieces/button/files/src/ui/molecules/button.tsx"),
			"{:?}",
			files.keys()
		);
		assert!(text(&files, "pieces/button/files/src/ui/molecules/button.tsx").contains("from \"~utils/shadcn\""));
		assert_eq!(project.folder("~escape/x"), "src/~escape/x/");
	}

	#[test]
	fn target_should_refuse_paths_outside_the_project() {
		let (_dir, project) = project(&RegistryConfig::default(), false);
		let file = ItemFile {
			path: "x".to_owned(),
			content: Some(String::new()),
			kind: "registry:file".to_owned(),
			target: Some("../../.bashrc".to_owned()),
		};

		assert!(target(&project, &file).is_err());
	}

	#[test]
	fn target_should_refuse_env_files_but_the_examples_env_vars_patch() {
		let (_dir, project) = project(&RegistryConfig::default(), false);
		let file = |kind: &str, path: &str, target: Option<&str>| ItemFile {
			path: path.to_owned(),
			content: Some(String::new()),
			kind: kind.to_owned(),
			target: target.map(str::to_owned),
		};
		let refused = |file: &ItemFile| target(&project, file).map_err(|error| error.to_string());

		for env in [
			".env",
			".env.local",
			"apps/web/.ENV.Production",
			"~/.envrc",
			".env.example.local",
		] {
			assert!(
				refused(&file("registry:file", "env", Some(env))).is_err(),
				"`{env}` is an env file"
			);
		}
		assert_eq!(
			refused(&file("registry:ui", "registry/ui/.Env", None)),
			Err(
				"registry item: `registry/ui/.Env` targets `components/ui/.Env`, an env file, which can hold secrets; cuilo never writes `.env` files, and adds an item's variables to the project's `.env.example` through its `envVars`"
					.to_owned()
			)
		);
		assert_eq!(
			refused(&file("registry:file", "env", Some("apps/web/.env.example"))).as_deref(),
			Ok("apps/web/.env.example")
		);
	}

	#[test]
	fn rewrite_imports_should_ignore_apostrophes_in_text() {
		let (_dir, project) = project(&RegistryConfig::default(), false);
		let aliases = Aliases {
			ui: "~/ui".to_owned(),
			..project.aliases
		};

		let rewritten = rewrite_imports(
			"// don't\nimport { B } from \"@/registry/x/ui/button\"\n// it's\n",
			&aliases,
		);

		assert_eq!(rewritten, "// don't\nimport { B } from \"~/ui/button\"\n// it's\n");
	}

	#[test]
	fn split_package_should_keep_scopes() {
		assert_eq!(
			split_package("@radix-ui/react-slot@1.2"),
			("@radix-ui/react-slot", "1.2")
		);
		assert_eq!(
			split_package("@radix-ui/react-slot"),
			("@radix-ui/react-slot", "latest")
		);
	}
}
