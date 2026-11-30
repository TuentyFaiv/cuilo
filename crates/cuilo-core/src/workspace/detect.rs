//! Project model: the detected stack and environment variable names.

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::{BTreeMap, BTreeSet};

use super::config::is_plain_name;
use super::{ProjectConfig, Workspace, WorkspaceError};
use crate::model::{Ecosystem, Fact, RelPath, Stack};

/// What cuilo knows about a project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ProjectModel {
	/// Stack facts.
	pub stack: Stack,
	/// Environment variable names from `.env.example`; values are never read.
	pub env: BTreeSet<String>,
}

/// Detects stack facts for one ecosystem.
pub(crate) trait Detector {
	/// Adds the facts this detector finds.
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError>;
}

/// Every built-in detector.
pub(crate) fn detectors() -> Vec<Box<dyn Detector>> {
	vec![
		Box::new(JavaScript),
		Box::new(Rust),
		Box::new(Python),
		Box::new(Go),
		Box::new(Dart),
		Box::new(Ruby),
		Box::new(Php),
		Box::new(Jvm),
		Box::new(Swift),
		Box::new(Formatters),
	]
}

/// Detects the project model, then applies config overrides.
pub(crate) fn detect(workspace: &Workspace, config: &ProjectConfig) -> Result<ProjectModel, WorkspaceError> {
	let mut stack = Stack::default();
	for detector in detectors() {
		detector.detect(workspace, &mut stack)?;
	}
	for (fact, values) in &config.stack {
		stack.set(*fact, values.iter().cloned());
	}
	if !config.stack.contains_key(&Fact::ImportStyle)
		&& let Some(style) = super::import_style(workspace, None, &stack)
	{
		stack.set_import_style(style);
	}
	Ok(ProjectModel {
		stack,
		env: env_keys(workspace)?,
	})
}

fn read_text(workspace: &Workspace, path: &'static str) -> Result<Option<String>, WorkspaceError> {
	Ok(
		workspace
			.read(&RelPath::constant(path))?
			.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
	)
}

fn exists(workspace: &Workspace, path: &'static str) -> Result<bool, WorkspaceError> {
	workspace.exists(&RelPath::constant(path))
}

fn any_exists(workspace: &Workspace, paths: &[&'static str]) -> Result<bool, WorkspaceError> {
	for path in paths {
		if exists(workspace, path)? {
			return Ok(true);
		}
	}
	Ok(false)
}

fn env_keys(workspace: &Workspace) -> Result<BTreeSet<String>, WorkspaceError> {
	let Some(text) = read_text(workspace, ".env.example")? else {
		return Ok(BTreeSet::new());
	};
	Ok(
		text
			.lines()
			.filter_map(|line| {
				let line = line.trim().strip_prefix("export ").unwrap_or(line.trim());
				let (key, _) = line.split_once('=')?;
				let key = key.trim();
				(!key.is_empty() && !key.starts_with('#') && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
					.then(|| key.to_owned())
			})
			.collect(),
	)
}

fn insert_named(stack: &mut Stack, fact: Fact, names: &BTreeSet<String>, table: &[(&str, &str)]) {
	for (name, value) in table {
		if names.contains(*name) {
			stack.insert(fact, value);
		}
	}
}

fn insert_contained(stack: &mut Stack, fact: Fact, text: &str, table: &[(&str, &str)]) {
	for (needle, value) in table {
		if text.contains(needle) {
			stack.insert(fact, value);
		}
	}
}

fn toml_get<'a>(table: &'a toml::Table, path: &[&str]) -> Option<&'a toml::Value> {
	let (first, rest) = path.split_first()?;
	rest.iter().try_fold(table.get(*first)?, |value, key| value.get(*key))
}

fn toml_keys(value: Option<&toml::Value>) -> impl Iterator<Item = &String> {
	value
		.and_then(toml::Value::as_table)
		.into_iter()
		.flat_map(toml::Table::keys)
}

fn toml_strings(value: Option<&toml::Value>) -> impl Iterator<Item = &str> {
	value
		.and_then(toml::Value::as_array)
		.into_iter()
		.flatten()
		.filter_map(toml::Value::as_str)
}

fn json_keys<'a>(manifest: &'a Json, sections: &'a [&str]) -> impl Iterator<Item = String> + 'a {
	sections
		.iter()
		.filter_map(|section| manifest.get(section)?.as_object())
		.flat_map(|deps| deps.keys().cloned())
}

/// Parses JSON with comments and trailing commas, as in `deno.jsonc` or `tsconfig.json`.
#[must_use]
pub fn parse_jsonc(text: &str) -> Option<Json> {
	let mut stripped = String::with_capacity(text.len());
	let mut chars = text.chars().peekable();
	let mut in_string = false;
	while let Some(c) = chars.next() {
		if in_string {
			stripped.push(c);
			match c {
				'\\' => stripped.extend(chars.next()),
				'"' => in_string = false,
				_ => {}
			}
			continue;
		}
		match c {
			'"' => {
				in_string = true;
				stripped.push(c);
			}
			'/' if chars.peek() == Some(&'/') => while chars.next_if(|&next| next != '\n').is_some() {},
			'/' if chars.peek() == Some(&'*') => {
				chars.next();
				let mut previous = ' ';
				for next in chars.by_ref() {
					if previous == '*' && next == '/' {
						break;
					}
					previous = next;
				}
			}
			',' => {
				let rest = chars.clone().find(|next| !next.is_whitespace());
				if !matches!(rest, Some('}' | ']')) {
					stripped.push(c);
				}
			}
			_ => stripped.push(c),
		}
	}
	serde_json::from_str(&stripped).ok()
}

struct JavaScript;

const JS_FRAMEWORKS: [(&str, &str); 26] = [
	("react", "react"),
	("next", "next"),
	("svelte", "svelte"),
	("@sveltejs/kit", "sveltekit"),
	("astro", "astro"),
	("vue", "vue"),
	("nuxt", "nuxt"),
	("solid-js", "solid"),
	("@solidjs/start", "solidstart"),
	("@angular/core", "angular"),
	("@builder.io/qwik", "qwik"),
	("@tanstack/react-start", "tanstack-start"),
	("react-router", "react-router"),
	("lit", "lit"),
	("express", "express"),
	("fastify", "fastify"),
	("hono", "hono"),
	("@hono/hono", "hono"),
	("elysia", "elysia"),
	("@nestjs/core", "nestjs"),
	("@fresh/core", "fresh"),
	("react-native", "react-native"),
	("expo", "expo"),
	("electron", "electron"),
	("@tauri-apps/api", "tauri"),
	("preact", "preact"),
];

const JS_STYLING: [(&str, &str); 8] = [
	("tailwindcss", "tailwind"),
	("@stylexjs/stylex", "stylex"),
	("sass", "sass"),
	("styled-components", "styled-components"),
	("@emotion/react", "emotion"),
	("@vanilla-extract/css", "vanilla-extract"),
	("@pandacss/dev", "panda"),
	("unocss", "unocss"),
];

const JS_TESTING: [(&str, &str); 8] = [
	("vitest", "vitest"),
	("jest", "jest"),
	("mocha", "mocha"),
	("ava", "ava"),
	("jasmine", "jasmine"),
	("karma", "karma"),
	("@playwright/test", "playwright"),
	("@web/test-runner", "web-test-runner"),
];

const PYTHON_TESTING: [(&str, &str); 1] = [("pytest", "pytest")];

/// Formatter packages; dprint counts only with a config file, since it formats nothing without one.
const JS_FORMATTERS: [(&str, &str); 4] = [
	("@biomejs/biome", "biome"),
	("prettier", "prettier"),
	("eslint", "eslint"),
	("oxfmt", "oxfmt"),
];

const PYTHON_FORMATTERS: [(&str, &str); 2] = [("ruff", "ruff"), ("black", "black")];

/// Config files that show a project uses a formatter, whatever its language.
const FORMATTER_CONFIGS: [(&str, &[&str]); 7] = [
	("biome", &["biome.json", "biome.jsonc"]),
	(
		"prettier",
		&[
			".prettierrc",
			".prettierrc.json",
			".prettierrc.json5",
			".prettierrc.yaml",
			".prettierrc.yml",
			".prettierrc.toml",
			".prettierrc.js",
			".prettierrc.cjs",
			".prettierrc.mjs",
			"prettier.config.js",
			"prettier.config.cjs",
			"prettier.config.mjs",
			"prettier.config.ts",
		],
	),
	(
		"eslint",
		&[
			"eslint.config.js",
			"eslint.config.mjs",
			"eslint.config.cjs",
			"eslint.config.ts",
			"eslint.config.mts",
			"eslint.config.cts",
			".eslintrc",
			".eslintrc.js",
			".eslintrc.cjs",
			".eslintrc.json",
			".eslintrc.yaml",
			".eslintrc.yml",
		],
	),
	("oxfmt", &[".oxfmtrc.json", ".oxfmtrc.jsonc"]),
	(
		"dprint",
		&["dprint.json", ".dprint.json", "dprint.jsonc", ".dprint.jsonc"],
	),
	("ruff", &["ruff.toml", ".ruff.toml"]),
	("rustfmt", &["rustfmt.toml", ".rustfmt.toml"]),
];

const JS_DATABASES: [(&str, &str); 9] = [
	("prisma", "prisma"),
	("@prisma/client", "prisma"),
	("drizzle-orm", "drizzle"),
	("typeorm", "typeorm"),
	("sequelize", "sequelize"),
	("@mikro-orm/core", "mikro-orm"),
	("kysely", "kysely"),
	("mongoose", "mongoose"),
	("surrealdb", "surrealdb"),
];

const PACKAGE_SECTIONS: [&str; 4] = [
	"dependencies",
	"devDependencies",
	"peerDependencies",
	"optionalDependencies",
];

/// Packages whose major version adds `<framework>-v<major>`, since their majors need different code. The major
/// comes from the ranges `package.json` and Deno imports declare or, when none names one major, from the installed
/// package and then the lockfiles.
const JS_MAJORS: [(&str, &str); 1] = [("solid-js", "solid")];

/// The largest installed `package.json` read for its version, in bytes.
const MAX_INSTALLED_MANIFEST: u64 = 1024 * 1024;
/// The largest lockfile read for a version, in bytes.
const MAX_LOCKFILE: u64 = 32 * 1024 * 1024;

/// How a lockfile gives the major it locks for a package: its text, the package and the ranges the project
/// declares for it.
type LockedMajor = fn(&str, &str, &[&str]) -> Option<String>;

/// Lockfiles that give the installed major, with the package manager that writes each; the project's package
/// manager's comes first, then the others in this order.
const LOCKFILES: [(&str, &str, LockedMajor); 5] = [
	("bun.lock", "bun", bun_locked_major),
	("pnpm-lock.yaml", "pnpm", pnpm_locked_major),
	("yarn.lock", "yarn", yarn_locked_major),
	("package-lock.json", "npm", npm_locked_major),
	("deno.lock", "deno", deno_locked_major),
];

impl Detector for JavaScript {
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError> {
		let package_text = read_text(workspace, "package.json")?;
		let deno_text = match read_text(workspace, "deno.json")? {
			Some(text) => Some(text),
			None => read_text(workspace, "deno.jsonc")?,
		};
		if package_text.is_none() && deno_text.is_none() {
			return Ok(());
		}
		let package = package_text
			.and_then(|text| serde_json::from_str::<Json>(&text).ok())
			.unwrap_or_default();
		let deno = deno_text.is_some();
		let imports: Vec<String> = deno_text
			.as_deref()
			.and_then(parse_jsonc)
			.and_then(|config| {
				let imports = config.get("imports")?.as_object()?;
				Some(imports.values().filter_map(Json::as_str).map(str::to_owned).collect())
			})
			.unwrap_or_default();

		let mut names: BTreeSet<String> = json_keys(&package, &PACKAGE_SECTIONS).collect();
		names.extend(imports.iter().filter_map(|specifier| specifier_package(specifier)));

		insert_named(stack, Fact::Framework, &names, &JS_FRAMEWORKS);
		insert_named(stack, Fact::Styling, &names, &JS_STYLING);
		insert_named(stack, Fact::Database, &names, &JS_DATABASES);
		insert_named(stack, Fact::Testing, &names, &JS_TESTING);
		insert_named(stack, Fact::Formatter, &names, &JS_FORMATTERS);
		if package.get("prettier").is_some() {
			stack.insert(Fact::Formatter, "prettier");
		}

		let typescript = deno || names.contains("typescript") || exists(workspace, "tsconfig.json")?;
		stack.insert(Fact::Language, if typescript { "typescript" } else { "javascript" });

		let declared = package
			.get("packageManager")
			.and_then(Json::as_str)
			.and_then(|value| value.split('@').next())
			.filter(|name| is_plain_name(name))
			.map(str::to_owned);
		let bun = declared.as_deref() == Some("bun")
			|| names.contains("@types/bun")
			|| any_exists(workspace, &["bun.lock", "bun.lockb", "bunfig.toml"])?;
		let runtime = if deno {
			"deno"
		} else if bun {
			"bun"
		} else {
			"node"
		};
		stack.insert(Fact::Runtime, runtime);

		let manager = match declared {
			Some(manager) => manager,
			None if any_exists(workspace, &["bun.lock", "bun.lockb"])? => "bun".to_owned(),
			None if exists(workspace, "pnpm-lock.yaml")? => "pnpm".to_owned(),
			None if exists(workspace, "yarn.lock")? => "yarn".to_owned(),
			None if exists(workspace, "package-lock.json")? => "npm".to_owned(),
			None if deno => "deno".to_owned(),
			None => "npm".to_owned(),
		};
		stack.insert(Fact::PackageManager, &manager);

		for (name, framework) in JS_MAJORS.iter().filter(|(name, _)| names.contains(*name)) {
			let ranges = declared_ranges(&package, &imports, name);
			let mut majors: BTreeSet<String> = ranges
				.iter()
				.filter_map(|range| range_major(range))
				.map(str::to_owned)
				.collect();
			if majors.is_empty() {
				majors.extend(installed_major(workspace, name, &ranges, &manager));
			}
			for major in majors {
				stack.insert(Fact::Framework, &format!("{framework}-v{major}"));
			}
		}
		Ok(())
	}
}

/// The ranges of `name` that the sections of `package.json` and the Deno `imports` declare.
fn declared_ranges<'a>(package: &'a Json, imports: &'a [String], name: &str) -> Vec<&'a str> {
	let mut ranges: Vec<&str> = PACKAGE_SECTIONS
		.iter()
		.filter_map(|section| package.get(section)?.get(name)?.as_str())
		.collect();
	ranges.extend(imports.iter().filter_map(|specifier| specifier_range(specifier, name)));
	ranges
}

/// The major of `name` installed in the project: the version in `node_modules/<name>/package.json`, or else the
/// one the first lockfile that knows locks, the package manager's lockfile first. Files it cannot read count as
/// absent.
fn installed_major(workspace: &Workspace, name: &str, ranges: &[&str], manager: &str) -> Option<String> {
	if let Ok(path) = RelPath::new(&format!("node_modules/{name}/package.json"))
		&& let Some(text) = read_optional(workspace, &path, MAX_INSTALLED_MANIFEST)
		&& let Some(major) = serde_json::from_str::<Json>(&text).ok().and_then(|manifest| {
			manifest
				.get("version")?
				.as_str()
				.and_then(version_major)
				.map(str::to_owned)
		}) {
		return Some(major);
	}
	let (own, others): (Vec<_>, Vec<_>) = LOCKFILES.iter().partition(|(_, owner, _)| *owner == manager);
	own.into_iter().chain(others).find_map(|(file, _, locked_major)| {
		let text = read_optional(workspace, &RelPath::constant(file), MAX_LOCKFILE)?;
		locked_major(&text, name, ranges)
	})
}

/// Like [`read_regular`], for a file detection can do without: `None` also when it cannot be read.
fn read_optional(workspace: &Workspace, path: &RelPath, limit: u64) -> Option<String> {
	let bytes = workspace.read_limited(path, limit).ok()??;
	Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The text of the regular file at `path`, of at most `limit` bytes; `None` when it is missing, larger, not a
/// regular file, or a symlink or under one, as packages in pnpm's `node_modules` are.
fn read_regular(workspace: &Workspace, path: &RelPath, limit: u64) -> Result<Option<String>, WorkspaceError> {
	match workspace.read_limited(path, limit) {
		Ok(bytes) => Ok(bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())),
		Err(
			WorkspaceError::Symlink(_)
			| WorkspaceError::NotADir(_)
			| WorkspaceError::NotAFile(_)
			| WorkspaceError::Special(_),
		) => Ok(None),
		Err(error) => Err(error),
	}
}

/// The major of an installed version, e.g. `2` for `2.0.4`, `2.0.0-beta.3` or pnpm's `1.9.5(seroval@1.3.2)`;
/// `None` for anything else, such as `link:../solid`.
fn version_major(version: &str) -> Option<&str> {
	let version = version.trim().trim_matches(['"', '\'']);
	let digits = version.bytes().take_while(u8::is_ascii_digit).count();
	(digits > 0 && version[digits..].starts_with('.')).then(|| &version[..digits])
}

/// The major `bun.lock` locks for `name` at the root of `node_modules`.
fn bun_locked_major(text: &str, name: &str, _: &[&str]) -> Option<String> {
	let lock = parse_jsonc(text)?;
	let resolution = lock.get("packages")?.get(name)?.get(0)?.as_str()?;
	version_major(resolution.strip_prefix(name)?.strip_prefix('@')?).map(str::to_owned)
}

/// The parts of `package-lock.json` that give an installed version.
#[derive(Deserialize)]
struct PackageLock {
	/// Lockfile versions 2 and 3, by path, e.g. `node_modules/solid-js`.
	#[serde(default)]
	packages: BTreeMap<String, Locked>,
	/// Lockfile version 1, by name.
	#[serde(default)]
	dependencies: BTreeMap<String, Locked>,
}

/// One package in `package-lock.json`.
#[derive(Deserialize)]
struct Locked {
	/// The installed version; links have none.
	version: Option<String>,
}

/// The major `package-lock.json` locks for `name` at the root of `node_modules`.
fn npm_locked_major(text: &str, name: &str, _: &[&str]) -> Option<String> {
	let lock: PackageLock = serde_json::from_str(text).ok()?;
	let locked = match lock.packages.get(&format!("node_modules/{name}")) {
		Some(locked) => locked,
		None => lock.dependencies.get(name)?,
	};
	version_major(locked.version.as_deref()?).map(str::to_owned)
}

/// The major `pnpm-lock.yaml` locks for `name` as a dependency of the root project: under `importers` in lockfile
/// versions 5, 6 and 9, and at the top level in single-project versions 5 and 6.
fn pnpm_locked_major(text: &str, name: &str, _: &[&str]) -> Option<String> {
	["dependencies", "devDependencies", "optionalDependencies"]
		.into_iter()
		.find_map(|section| {
			[
				&["importers", ".", section, name, "version"][..],
				&["importers", ".", section, name],
				&[section, name, "version"],
				&[section, name],
			]
			.into_iter()
			.find_map(|path| yaml_scalar(text, path))
			.and_then(version_major)
		})
		.map(str::to_owned)
}

/// The major `yarn.lock`, classic or Berry, locks for one of `ranges` of `name`, or else the one major all its
/// entries for `name` share.
fn yarn_locked_major(text: &str, name: &str, ranges: &[&str]) -> Option<String> {
	let mut locked: Vec<(Vec<&str>, &str)> = Vec::new();
	let mut entry: Vec<&str> = Vec::new();
	for line in text.lines() {
		if line.trim().is_empty() || line.trim_start().starts_with('#') {
			continue;
		}
		if !line.starts_with([' ', '\t']) {
			entry = line
				.trim_end()
				.trim_end_matches(':')
				.split(',')
				.filter_map(|descriptor| {
					let range = descriptor
						.trim()
						.trim_matches('"')
						.strip_prefix(name)?
						.strip_prefix('@')?;
					Some(range.strip_prefix("npm:").unwrap_or(range))
				})
				.collect();
			continue;
		}
		let version = line
			.strip_prefix("  ")
			.filter(|rest| !rest.starts_with([' ', '\t']))
			.and_then(|rest| rest.strip_prefix("version"))
			.and_then(|rest| rest.strip_prefix(':').or_else(|| rest.strip_prefix(' ')));
		if let Some(version) = version.filter(|_| !entry.is_empty()) {
			locked.push((std::mem::take(&mut entry), version.trim()));
		}
	}
	locked_major(&locked, ranges)
}

/// The major `deno.lock` locks for one of `ranges` of the npm package `name`, or else the one major all its
/// specifiers for `name` share; `specifiers` is at the top level from lockfile version 4, under `packages` in 3.
fn deno_locked_major(text: &str, name: &str, ranges: &[&str]) -> Option<String> {
	let lock: Json = serde_json::from_str(text).ok()?;
	let specifiers = match lock.get("specifiers") {
		Some(specifiers) => specifiers,
		None => lock.get("packages")?.get("specifiers")?,
	};
	let locked: Vec<(Vec<&str>, &str)> = specifiers
		.as_object()?
		.iter()
		.filter_map(|(specifier, version)| {
			let range = specifier_range(specifier, name)?;
			let version = version.as_str()?;
			let version = version
				.strip_prefix("npm:")
				.and_then(|rest| rest.strip_prefix(name)?.strip_prefix('@'))
				.unwrap_or(version);
			Some((vec![range], version))
		})
		.collect();
	locked_major(&locked, ranges)
}

/// The major of the version `locked`, as `(ranges, version)`, has for one of `ranges`, or else the one major all of
/// its versions share.
fn locked_major(locked: &[(Vec<&str>, &str)], ranges: &[&str]) -> Option<String> {
	if let Some((_, version)) = locked
		.iter()
		.find(|(locked_ranges, _)| locked_ranges.iter().any(|range| ranges.contains(range)))
	{
		return version_major(version).map(str::to_owned);
	}
	let majors: BTreeSet<&str> = locked
		.iter()
		.filter_map(|(_, version)| version_major(version))
		.collect();
	match majors.into_iter().collect::<Vec<_>>()[..] {
		[major] => Some(major.to_owned()),
		_ => None,
	}
}

/// The scalar at `path` in block-style YAML such as `pnpm-lock.yaml`, unquoted; `None` when a key is missing or its
/// value is not a scalar.
fn yaml_scalar<'a>(text: &'a str, path: &[&str]) -> Option<&'a str> {
	let mut lines = text.lines().filter(|line| {
		let line = line.trim_start();
		!line.is_empty() && !line.starts_with('#')
	});
	let mut parent: Option<usize> = None;
	let mut value = None;
	for wanted in path {
		let mut children = None;
		value = loop {
			let line = lines.next()?;
			let indent = line.len() - line.trim_start().len();
			if parent.is_some_and(|parent| indent <= parent) || children.is_some_and(|children| indent < children) {
				return None;
			}
			if *children.get_or_insert(indent) != indent {
				continue;
			}
			if let Some((key, rest)) = yaml_entry(line.trim_start())
				&& key == *wanted
			{
				parent = Some(indent);
				break Some(rest);
			}
		};
	}
	value.filter(|value| !value.is_empty())
}

/// The key and the unquoted value of a YAML mapping entry, e.g. `("version", "2.0.4")` for `version: '2.0.4'`.
fn yaml_entry(line: &str) -> Option<(&str, &str)> {
	let (key, value) = match line.find(": ") {
		Some(at) => (&line[..at], &line[at + 2..]),
		None => (line.strip_suffix(':')?, ""),
	};
	Some((unquote(key), unquote(value)))
}

/// `text` trimmed and without the single or double quotes around it.
fn unquote(text: &str) -> &str {
	let text = text.trim();
	['\'', '"']
		.into_iter()
		.find_map(|quote| text.strip_prefix(quote)?.strip_suffix(quote))
		.unwrap_or(text)
}

/// The one major an npm range allows, e.g. `1` for `^1.9.5`, `~1.8`, `1.x` or `1.9.20`; a range that spans majors,
/// a tag such as `latest` and a protocol such as `catalog:` or `workspace:` give none.
fn range_major(range: &str) -> Option<&str> {
	let version = range.trim().trim_start_matches(['^', '~', '=', 'v']);
	let one_version = version
		.bytes()
		.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+' | b'*'));
	let (major, rest) = version.split_at(version.bytes().take_while(u8::is_ascii_digit).count());
	(one_version && !major.is_empty() && (rest.is_empty() || rest.starts_with('.'))).then_some(major)
}

/// The range of the npm package `name` in a specifier, e.g. `^2.0.0` in `npm:solid-js@^2.0.0/web`; empty when it
/// names none, as `npm:solid-js` does.
fn specifier_range<'a>(specifier: &'a str, name: &str) -> Option<&'a str> {
	let rest = specifier
		.strip_prefix("npm:")?
		.trim_start_matches('/')
		.strip_prefix(name)?;
	match rest.strip_prefix('@') {
		Some(range) => range.split('/').next(),
		None => (rest.is_empty() || rest.starts_with('/')).then_some(""),
	}
}

/// The package name in an `npm:` or `jsr:` specifier, e.g. `jsr:@hono/hono@^4` → `@hono/hono`.
fn specifier_package(specifier: &str) -> Option<String> {
	let rest = specifier
		.strip_prefix("npm:")
		.or_else(|| specifier.strip_prefix("jsr:"))?
		.trim_start_matches('/');
	let (scope, rest) = match rest.strip_prefix('@') {
		Some(scoped) => {
			let (scope, rest) = scoped.split_once('/')?;
			(Some(scope), rest)
		}
		None => (None, rest),
	};
	let name = rest.split(['@', '/']).next().filter(|name| !name.is_empty())?;
	Some(scope.map_or_else(|| name.to_owned(), |scope| format!("@{scope}/{name}")))
}

struct Rust;

const RUST_FRAMEWORKS: [(&str, &str); 13] = [
	("axum", "axum"),
	("actix-web", "actix-web"),
	("rocket", "rocket"),
	("poem", "poem"),
	("warp", "warp"),
	("tauri", "tauri"),
	("leptos", "leptos"),
	("dioxus", "dioxus"),
	("yew", "yew"),
	("bevy", "bevy"),
	("gpui", "gpui"),
	("gpui-kit", "gpui-kit"),
	("gpui-component", "gpui-component"),
];

const RUST_RUNTIMES: [(&str, &str); 1] = [("tokio", "tokio")];

const RUST_DATABASES: [(&str, &str); 4] = [
	("diesel", "diesel"),
	("sea-orm", "seaorm"),
	("sqlx", "sqlx"),
	("surrealdb", "surrealdb"),
];

impl Detector for Rust {
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError> {
		let Some(text) = read_text(workspace, "Cargo.toml")? else {
			return Ok(());
		};
		stack.insert(Fact::Language, "rust");
		stack.insert(Fact::PackageManager, "cargo");
		stack.insert(Fact::Formatter, "rustfmt");
		let Ok(manifest) = toml::from_str::<toml::Table>(&text) else {
			return Ok(());
		};
		let names = cargo_dependencies(&manifest);
		insert_named(stack, Fact::Framework, &names, &RUST_FRAMEWORKS);
		insert_named(stack, Fact::Runtime, &names, &RUST_RUNTIMES);
		insert_named(stack, Fact::Database, &names, &RUST_DATABASES);
		if names.contains("gpui-kit") {
			stack.insert(Fact::Framework, "gpui");
		}
		Ok(())
	}
}

/// Crate names of every dependency, following `package = "…"` renames.
fn cargo_dependencies(manifest: &toml::Table) -> BTreeSet<String> {
	[
		&["dependencies"][..],
		&["dev-dependencies"],
		&["build-dependencies"],
		&["workspace", "dependencies"],
	]
	.into_iter()
	.filter_map(|path| toml_get(manifest, path)?.as_table())
	.flatten()
	.map(|(key, value)| {
		value
			.get("package")
			.and_then(toml::Value::as_str)
			.unwrap_or(key)
			.to_owned()
	})
	.collect()
}

struct Python;

const PYTHON_FRAMEWORKS: [(&str, &str); 11] = [
	("fastapi", "fastapi"),
	("django", "django"),
	("flask", "flask"),
	("litestar", "litestar"),
	("starlette", "starlette"),
	("sanic", "sanic"),
	("aiohttp", "aiohttp"),
	("quart", "quart"),
	("falcon", "falcon"),
	("tornado", "tornado"),
	("pyramid", "pyramid"),
];

const PYTHON_DATABASES: [(&str, &str); 5] = [
	("sqlalchemy", "sqlalchemy"),
	("sqlmodel", "sqlmodel"),
	("tortoise-orm", "tortoise"),
	("peewee", "peewee"),
	("beanie", "beanie"),
];

impl Detector for Python {
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError> {
		let pyproject = read_text(workspace, "pyproject.toml")?;
		let requirements = read_text(workspace, "requirements.txt")?;
		let pipfile = read_text(workspace, "Pipfile")?;
		if pyproject.is_none() && requirements.is_none() && pipfile.is_none() {
			return Ok(());
		}
		stack.insert(Fact::Language, "python");

		let pyproject = pyproject.and_then(|text| toml::from_str::<toml::Table>(&text).ok());
		let mut requirements_list: Vec<String> = requirements
			.iter()
			.flat_map(|text| text.lines())
			.map(str::trim)
			.filter(|line| !line.starts_with(['#', '-']))
			.map(str::to_owned)
			.collect();
		if let Some(pyproject) = &pyproject {
			requirements_list.extend(pyproject_requirements(pyproject));
		}
		if let Some(pipfile) = pipfile.and_then(|text| toml::from_str::<toml::Table>(&text).ok()) {
			for section in ["packages", "dev-packages"] {
				requirements_list.extend(toml_keys(pipfile.get(section)).cloned());
			}
		}
		let names: BTreeSet<String> = requirements_list.iter().filter_map(|line| python_name(line)).collect();
		insert_named(stack, Fact::Framework, &names, &PYTHON_FRAMEWORKS);
		if names.contains("django") {
			stack.insert(Fact::Database, "django-orm");
		}
		insert_named(stack, Fact::Database, &names, &PYTHON_DATABASES);
		insert_named(stack, Fact::Testing, &names, &PYTHON_TESTING);
		insert_named(stack, Fact::Formatter, &names, &PYTHON_FORMATTERS);
		for tool in ["ruff", "black"] {
			if pyproject
				.as_ref()
				.is_some_and(|pyproject| toml_get(pyproject, &["tool", tool]).is_some())
			{
				stack.insert(Fact::Formatter, tool);
			}
		}

		let poetry = pyproject
			.as_ref()
			.is_some_and(|pyproject| toml_get(pyproject, &["tool", "poetry"]).is_some());
		let manager = if exists(workspace, "uv.lock")? {
			"uv"
		} else if poetry || exists(workspace, "poetry.lock")? {
			"poetry"
		} else if exists(workspace, "pdm.lock")? {
			"pdm"
		} else if exists(workspace, "Pipfile")? {
			"pipenv"
		} else {
			"pip"
		};
		stack.insert(Fact::PackageManager, manager);
		Ok(())
	}
}

/// Requirements from PEP 621, PEP 735 dependency groups and Poetry tables.
fn pyproject_requirements(pyproject: &toml::Table) -> Vec<String> {
	let mut found: Vec<String> = toml_strings(toml_get(pyproject, &["project", "dependencies"]))
		.map(str::to_owned)
		.collect();
	for table in ["project.optional-dependencies", "dependency-groups"] {
		let path: Vec<&str> = table.split('.').collect();
		if let Some(groups) = toml_get(pyproject, &path).and_then(toml::Value::as_table) {
			found.extend(
				groups
					.values()
					.flat_map(|group| toml_strings(Some(group)))
					.map(str::to_owned),
			);
		}
	}
	for path in [
		&["tool", "poetry", "dependencies"][..],
		&["tool", "poetry", "dev-dependencies"],
	] {
		found.extend(toml_keys(toml_get(pyproject, path)).cloned());
	}
	if let Some(groups) = toml_get(pyproject, &["tool", "poetry", "group"]).and_then(toml::Value::as_table) {
		found.extend(
			groups
				.values()
				.flat_map(|group| toml_keys(group.get("dependencies")))
				.cloned(),
		);
	}
	found
}

/// The normalized (PEP 503) project name at the start of a requirement, e.g. `Django[argon2]>=5` → `django`.
fn python_name(requirement: &str) -> Option<String> {
	let name: String = requirement
		.trim()
		.chars()
		.take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
		.collect();
	if name.is_empty() {
		return None;
	}
	let mut normalized = String::with_capacity(name.len());
	for c in name.chars() {
		if matches!(c, '-' | '_' | '.') {
			if !normalized.ends_with('-') {
				normalized.push('-');
			}
		} else {
			normalized.push(c.to_ascii_lowercase());
		}
	}
	Some(normalized)
}

struct Go;

const GO_FRAMEWORKS: [(&str, &str); 8] = [
	("github.com/gin-gonic/gin", "gin"),
	("github.com/labstack/echo", "echo"),
	("github.com/gofiber/fiber", "fiber"),
	("github.com/go-chi/chi", "chi"),
	("github.com/gorilla/mux", "gorilla-mux"),
	("github.com/beego/beego", "beego"),
	("github.com/kataras/iris", "iris"),
	("github.com/cloudwego/hertz", "hertz"),
];

const GO_DATABASES: [(&str, &str); 2] = [("gorm.io/gorm", "gorm"), ("entgo.io/ent", "ent")];

/// Modules whose major version adds `<framework>-v<major>`, since their majors need different code: the
/// `/v<major>` their path ends in or, for a path without one, the major of the version required, as in
/// `v3.3.10+incompatible`.
const GO_MAJORS: [(&str, &str); 1] = [("github.com/labstack/echo", "echo")];

impl Detector for Go {
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError> {
		let Some(text) = read_text(workspace, "go.mod")? else {
			return Ok(());
		};
		stack.insert(Fact::Language, "go");
		stack.insert(Fact::PackageManager, "go");
		stack.insert(Fact::Formatter, "gofmt");
		let requirements = go_requirements(&text);
		for (fact, table) in [
			(Fact::Framework, &GO_FRAMEWORKS[..]),
			(Fact::Database, &GO_DATABASES[..]),
		] {
			for (prefix, value) in table {
				let required = requirements.keys().any(|module| {
					module
						.strip_prefix(prefix)
						.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
				});
				if required {
					stack.insert(fact, value);
				}
			}
		}
		for (prefix, framework) in GO_MAJORS {
			let majors = requirements.iter().filter_map(|(module, version)| {
				let rest = module.strip_prefix(prefix)?;
				let major = match rest.strip_prefix("/v") {
					Some(major) => major,
					None if rest.is_empty() => version_major(version.strip_prefix('v')?)?,
					None => return None,
				};
				(!major.is_empty() && major.bytes().all(|byte| byte.is_ascii_digit())).then_some(major)
			});
			for major in majors {
				stack.insert(Fact::Framework, &format!("{framework}-v{major}"));
			}
		}
		Ok(())
	}
}

/// Module paths in `require` lines and blocks of a `go.mod`.
fn go_modules(text: &str) -> BTreeSet<String> {
	go_requirements(text).into_keys().collect()
}

/// The modules in `require` lines and blocks of a `go.mod`, with the version each requires, empty when the line
/// names none.
fn go_requirements(text: &str) -> BTreeMap<String, String> {
	let mut required = BTreeMap::new();
	let mut in_block = false;
	let mut require = |line: &str| {
		let mut words = line.split_whitespace();
		if let Some(module) = words.next() {
			required.insert(module.to_owned(), words.next().unwrap_or_default().to_owned());
		}
	};
	for line in text.lines() {
		let line = line.split("//").next().unwrap_or_default().trim();
		if in_block {
			if line == ")" {
				in_block = false;
			} else {
				require(line);
			}
		} else if let Some(rest) = line.strip_prefix("require") {
			let rest = rest.trim();
			if rest.starts_with('(') {
				in_block = true;
			} else {
				require(rest);
			}
		}
	}
	required
}

struct Dart;

const DART_DATABASES: [(&str, &str); 5] = [
	("drift", "drift"),
	("isar", "isar"),
	("objectbox", "objectbox"),
	("hive", "hive"),
	("floor", "floor"),
];

impl Detector for Dart {
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError> {
		let Some(text) = read_text(workspace, "pubspec.yaml")? else {
			return Ok(());
		};
		stack.insert(Fact::Language, "dart");
		stack.insert(Fact::PackageManager, "pub");
		if text.lines().any(|line| line.trim() == "sdk: flutter") {
			stack.insert(Fact::Framework, "flutter");
		}
		insert_named(stack, Fact::Database, &pubspec_dependencies(&text), &DART_DATABASES);
		Ok(())
	}
}

/// Package names under `dependencies` and `dev_dependencies` in a `pubspec.yaml`.
fn pubspec_dependencies(text: &str) -> BTreeSet<String> {
	let mut names = BTreeSet::new();
	let mut in_dependencies = false;
	for line in text.lines() {
		if line.trim().is_empty() || line.trim_start().starts_with('#') {
			continue;
		}
		if !line.starts_with([' ', '\t']) {
			in_dependencies = matches!(line.trim_end(), "dependencies:" | "dev_dependencies:");
			continue;
		}
		let nested = line.strip_prefix("  ").filter(|rest| !rest.starts_with([' ', '\t']));
		if let Some((name, _)) = nested.filter(|_| in_dependencies).and_then(|rest| rest.split_once(':')) {
			names.insert(name.trim().to_owned());
		}
	}
	names
}

struct Ruby;

const RUBY_DATABASES: [(&str, &str); 4] = [
	("activerecord", "activerecord"),
	("sequel", "sequel"),
	("rom-sql", "rom"),
	("mongoid", "mongoid"),
];

const RUBY_FRAMEWORKS: [(&str, &str); 5] = [
	("rails", "rails"),
	("sinatra", "sinatra"),
	("hanami", "hanami"),
	("roda", "roda"),
	("grape", "grape"),
];

impl Detector for Ruby {
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError> {
		let Some(text) = read_text(workspace, "Gemfile")? else {
			return Ok(());
		};
		stack.insert(Fact::Language, "ruby");
		stack.insert(Fact::PackageManager, "bundler");
		let names = gem_names(&text);
		insert_named(stack, Fact::Framework, &names, &RUBY_FRAMEWORKS);
		insert_named(stack, Fact::Database, &names, &RUBY_DATABASES);
		if names.contains("rails") {
			stack.insert(Fact::Database, "activerecord");
		}
		Ok(())
	}
}

/// Gem names in a `Gemfile`'s `gem "name"` lines.
fn gem_names(text: &str) -> BTreeSet<String> {
	text
		.lines()
		.filter_map(|line| {
			let rest = line.trim().strip_prefix("gem")?.trim_start_matches(['(', ' ', '\t']);
			let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
			let name = rest[1..].split(quote).next()?;
			(!name.is_empty()).then(|| name.to_owned())
		})
		.collect()
}

struct Php;

const PHP_FRAMEWORKS: [(&str, &str); 7] = [
	("laravel/framework", "laravel"),
	("symfony/framework-bundle", "symfony"),
	("slim/slim", "slim"),
	("cakephp/cakephp", "cakephp"),
	("codeigniter4/framework", "codeigniter"),
	("yiisoft/yii2", "yii"),
	("laminas/laminas-mvc", "laminas"),
];

const PHP_DATABASES: [(&str, &str); 2] = [("doctrine/orm", "doctrine"), ("illuminate/database", "eloquent")];

impl Detector for Php {
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError> {
		let Some(text) = read_text(workspace, "composer.json")? else {
			return Ok(());
		};
		stack.insert(Fact::Language, "php");
		stack.insert(Fact::PackageManager, "composer");
		let manifest = serde_json::from_str::<Json>(&text).unwrap_or_default();
		let names: BTreeSet<String> = json_keys(&manifest, &["require", "require-dev"]).collect();
		insert_named(stack, Fact::Framework, &names, &PHP_FRAMEWORKS);
		insert_named(stack, Fact::Database, &names, &PHP_DATABASES);
		if names.contains("laravel/framework") {
			stack.insert(Fact::Database, "eloquent");
		}
		Ok(())
	}
}

struct Jvm;

const GRADLE_FILES: [&str; 5] = [
	"build.gradle.kts",
	"build.gradle",
	"gradle/libs.versions.toml",
	"app/build.gradle.kts",
	"app/build.gradle",
];

const JVM_FRAMEWORKS: [(&str, &str); 16] = [
	("org.springframework.boot", "spring-boot"),
	("io.quarkus", "quarkus"),
	("io.micronaut", "micronaut"),
	("io.helidon", "helidon"),
	("io.vertx", "vertx"),
	("io.javalin", "javalin"),
	("io.dropwizard", "dropwizard"),
	("io.ktor", "ktor"),
	("com.android.application", "android"),
	("com.android.library", "android"),
	("com.android.tools.build", "android"),
	("org.jetbrains.compose", "compose-multiplatform"),
	("org.jetbrains.compose", "compose"),
	("androidx.compose", "compose"),
	("kotlin(\"multiplatform\")", "kotlin-multiplatform"),
	("org.jetbrains.kotlin.multiplatform", "kotlin-multiplatform"),
];

const JVM_DATABASES: [(&str, &str); 8] = [
	("org.hibernate", "hibernate"),
	("org.jetbrains.exposed", "exposed"),
	("org.jooq", "jooq"),
	("org.mybatis", "mybatis"),
	("spring-boot-starter-data-jpa", "spring-data-jpa"),
	("spring-data-jpa", "spring-data-jpa"),
	("androidx.room", "room"),
	("app.cash.sqldelight", "sqldelight"),
];

impl Detector for Jvm {
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError> {
		let mut gradle = Vec::new();
		for path in GRADLE_FILES {
			gradle.extend(read_text(workspace, path)?);
		}
		let maven = read_text(workspace, "pom.xml")?;
		let manager = match (gradle.is_empty(), &maven) {
			(false, _) => "gradle",
			(true, Some(_)) => "maven",
			(true, None) => return Ok(()),
		};
		stack.insert(Fact::PackageManager, manager);
		let text = gradle.into_iter().chain(maven).collect::<Vec<_>>().join("\n");
		let kotlin = ["kotlin(", "org.jetbrains.kotlin", "kotlin-stdlib"]
			.iter()
			.any(|needle| text.contains(needle));
		stack.insert(Fact::Language, if kotlin { "kotlin" } else { "java" });
		insert_contained(stack, Fact::Framework, &text, &JVM_FRAMEWORKS);
		insert_contained(stack, Fact::Database, &text, &JVM_DATABASES);
		Ok(())
	}
}

/// The Gradle plugins, by id, one of which a module applies when it builds a framework's code, as `(framework,
/// plugins)`: Compose Multiplatform's plugin or the Compose compiler.
const MODULE_PLUGINS: [(&str, &[&str]); 1] = [(
	"compose-multiplatform",
	&["org.jetbrains.compose", "org.jetbrains.kotlin.plugin.compose"],
)];

/// The largest Gradle build script or version catalog read to find a module's plugins, in bytes.
const MAX_BUILD_SCRIPT: u64 = 1024 * 1024;

/// Whether the Gradle module in `folder` applies one of the plugins [`MODULE_PLUGINS`] lists for `framework`, as
/// `build.gradle.kts` or `build.gradle` there declares; `false` for a framework it lists none for.
pub(crate) fn module_builds(workspace: &Workspace, folder: &RelPath, framework: &str) -> Result<bool, WorkspaceError> {
	let Some((_, wanted)) = MODULE_PLUGINS.iter().find(|(name, _)| *name == framework) else {
		return Ok(false);
	};
	let mut scripts = Vec::new();
	for name in ["build.gradle.kts", "build.gradle"] {
		scripts.extend(read_regular(
			workspace,
			&folder.join(&RelPath::constant(name)),
			MAX_BUILD_SCRIPT,
		)?);
	}
	if scripts.is_empty() {
		return Ok(false);
	}
	let catalog = read_regular(
		workspace,
		&RelPath::constant("gradle/libs.versions.toml"),
		MAX_BUILD_SCRIPT,
	)?
	.and_then(|text| toml::from_str::<toml::Table>(&text).ok())
	.unwrap_or_default();
	Ok(
		scripts
			.iter()
			.flat_map(|script| gradle_plugins(script, &catalog))
			.any(|id| wanted.contains(&id.as_str())),
	)
}

/// The ids of the plugins a Gradle build script applies: in its `plugins` blocks by `id("…")`, `kotlin("…")` or a
/// `libs.plugins` alias that `catalog` resolves, except with `apply false` or `.apply(false)`, also on the next line,
/// and anywhere by `apply(plugin = "…")` or `apply plugin: "…"`.
fn gradle_plugins(script: &str, catalog: &toml::Table) -> BTreeSet<String> {
	let script = gradle_without_comments(script);
	let mut ids = BTreeSet::new();
	for block in plugins_blocks(&script) {
		for statement in plugin_statements(block) {
			if applies_false(&statement) {
				continue;
			}
			ids.extend(quoted_after(&statement, "id", &['(']).map(str::to_owned));
			ids.extend(quoted_after(&statement, "kotlin", &['(']).map(|name| format!("org.jetbrains.kotlin.{name}")));
			ids.extend(catalog_aliases(&statement).filter_map(|alias| catalog_plugin(catalog, alias)));
		}
	}
	ids.extend(quoted_after(&script, "plugin", &['=', ':']).map(str::to_owned));
	ids
}

/// The statements of a `plugins` block, split at line ends and `;`, where a line that starts with `.`, or follows
/// one that ends with `.`, continues the statement before it, as `.apply(false)` on its own line does.
fn plugin_statements(block: &str) -> Vec<String> {
	let mut lines: Vec<String> = Vec::new();
	for line in block.lines().map(str::trim).filter(|line| !line.is_empty()) {
		match lines.last_mut() {
			Some(last) if line.starts_with('.') || last.ends_with('.') => {
				last.push(' ');
				last.push_str(line);
			}
			_ => lines.push(line.to_owned()),
		}
	}
	lines
		.iter()
		.flat_map(|line| line.split(';'))
		.map(str::to_owned)
		.collect()
}

/// Whether a `plugins` statement declares its plugin without applying it, with `apply false`, `.apply(false)` or
/// `.apply false`.
fn applies_false(statement: &str) -> bool {
	statement.match_indices("apply").any(|(at, word)| {
		let own_word = statement[..at]
			.chars()
			.next_back()
			.is_none_or(|c| c == '.' || !continues_name(c));
		let rest = statement[at + word.len()..].trim_start_matches(|c: char| c.is_whitespace() || c == '(');
		own_word
			&& rest
				.strip_prefix("false")
				.is_some_and(|rest| !rest.starts_with(continues_name))
	})
}

/// The bodies of the `plugins { … }` blocks in `script`.
fn plugins_blocks(script: &str) -> Vec<&str> {
	script
		.match_indices("plugins")
		.filter(|(at, _)| !script[..*at].chars().next_back().is_some_and(continues_name))
		.filter_map(|(at, word)| {
			let body = script[at + word.len()..].trim_start().strip_prefix('{')?;
			let mut depth = 1_usize;
			let end = body.char_indices().find_map(|(index, c)| {
				match c {
					'{' => depth += 1,
					'}' => depth -= 1,
					_ => {}
				}
				(depth == 0).then_some(index)
			});
			Some(&body[..end.unwrap_or(body.len())])
		})
		.collect()
}

/// The quoted strings right after the word `word` in `text`, past whitespace and the characters in `between`, e.g.
/// `x` in `id("x")` for `id` and `(`.
fn quoted_after<'a>(text: &'a str, word: &'a str, between: &'a [char]) -> impl Iterator<Item = &'a str> + 'a {
	text
		.match_indices(word)
		.filter(|(at, _)| !text[..*at].chars().next_back().is_some_and(continues_name))
		.filter_map(move |(at, _)| {
			let rest = text[at + word.len()..].trim_start_matches(|c: char| c.is_whitespace() || between.contains(&c));
			let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
			let rest = &rest[1..];
			rest.find(quote).map(|end| &rest[..end])
		})
}

/// The aliases after each `libs.plugins.` in `text`, e.g. `compose.multiplatform` in
/// `alias(libs.plugins.compose.multiplatform)` or `id(libs.plugins.compose.multiplatform.get().pluginId)`.
fn catalog_aliases(text: &str) -> impl Iterator<Item = &str> {
	const ACCESSOR: &str = "libs.plugins.";
	text
		.match_indices(ACCESSOR)
		.filter(|(at, _)| !text[..*at].chars().next_back().is_some_and(continues_name))
		.map(|(at, _)| {
			let rest = &text[at + ACCESSOR.len()..];
			let end = rest
				.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.')))
				.unwrap_or(rest.len());
			let alias = rest[..end].trim_end_matches('.');
			alias.strip_suffix(".get").unwrap_or(alias)
		})
}

/// The id of the plugin `alias` names in the `[plugins]` of a version catalog, where `-`, `_` and `.` in aliases
/// are the same, as Gradle's accessors make them.
fn catalog_plugin(catalog: &toml::Table, alias: &str) -> Option<String> {
	let key = |alias: &str| -> String {
		alias
			.chars()
			.map(|c| {
				if matches!(c, '-' | '_') {
					'.'
				} else {
					c.to_ascii_lowercase()
				}
			})
			.collect()
	};
	let wanted = key(alias);
	let (_, plugin) = catalog
		.get("plugins")?
		.as_table()?
		.iter()
		.find(|(alias, _)| key(alias) == wanted)?;
	match plugin {
		toml::Value::String(notation) => notation.split(':').next().map(str::to_owned),
		plugin => plugin.get("id")?.as_str().map(str::to_owned),
	}
}

/// Whether `c` can continue a name, so a word right after it is not a word of its own.
fn continues_name(c: char) -> bool {
	c.is_alphanumeric() || matches!(c, '_' | '.' | '$')
}

/// A Kotlin or Groovy script without its `//` and `/* */` comments; strings are kept.
fn gradle_without_comments(script: &str) -> String {
	let mut kept = String::with_capacity(script.len());
	let mut chars = script.chars().peekable();
	let mut quote = None;
	while let Some(c) = chars.next() {
		if let Some(open) = quote {
			kept.push(c);
			if c == '\\' {
				kept.extend(chars.next());
			} else if c == open {
				quote = None;
			}
			continue;
		}
		match c {
			'"' | '\'' => {
				quote = Some(c);
				kept.push(c);
			}
			'/' if chars.peek() == Some(&'/') => while chars.next_if(|&next| next != '\n').is_some() {},
			'/' if chars.peek() == Some(&'*') => {
				chars.next();
				let mut previous = ' ';
				for next in chars.by_ref() {
					if previous == '*' && next == '/' {
						break;
					}
					previous = next;
				}
				kept.push(' ');
			}
			_ => kept.push(c),
		}
	}
	kept
}

struct Swift;

const SWIFT_FRAMEWORKS: [(&str, &str); 2] = [
	("vapor/vapor", "vapor"),
	("hummingbird-project/hummingbird", "hummingbird"),
];

const SWIFT_DATABASES: [(&str, &str); 3] = [
	("vapor/fluent", "fluent"),
	("groue/GRDB.swift", "grdb"),
	("realm/realm-swift", "realm"),
];

impl Detector for Swift {
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError> {
		let package = read_text(workspace, "Package.swift")?;
		let cocoapods = exists(workspace, "Podfile")?;
		let xcode = workspace
			.list(None)?
			.iter()
			.any(|name| name.ends_with(".xcodeproj") || name.ends_with(".xcworkspace"));
		if package.is_none() && !cocoapods && !xcode {
			return Ok(());
		}
		stack.insert(Fact::Language, "swift");
		if cocoapods {
			stack.insert(Fact::PackageManager, "cocoapods");
		}
		if let Some(text) = package {
			stack.insert(Fact::PackageManager, "swiftpm");
			insert_contained(stack, Fact::Framework, &text, &SWIFT_FRAMEWORKS);
			insert_contained(stack, Fact::Database, &text, &SWIFT_DATABASES);
		}
		Ok(())
	}
}

/// The packages the project already declares for `ecosystem`, as the manager names them; Python
/// names are normalized.
pub(crate) fn declared_packages(
	workspace: &Workspace,
	ecosystem: Ecosystem,
) -> Result<BTreeSet<String>, WorkspaceError> {
	let text = |path| read_text(workspace, path).map(Option::unwrap_or_default);
	let toml = |text: String| toml::from_str::<toml::Table>(&text).unwrap_or_default();
	Ok(match ecosystem {
		Ecosystem::Npm => {
			let package = serde_json::from_str::<Json>(&text("package.json")?).unwrap_or_default();
			json_keys(&package, &PACKAGE_SECTIONS).collect()
		}
		Ecosystem::Cargo => cargo_dependencies(&toml(text("Cargo.toml")?)),
		Ecosystem::Pypi => {
			let mut requirements: Vec<String> = text("requirements.txt")?.lines().map(str::to_owned).collect();
			requirements.extend(pyproject_requirements(&toml(text("pyproject.toml")?)));
			let pipfile = toml(text("Pipfile")?);
			for section in ["packages", "dev-packages"] {
				requirements.extend(toml_keys(pipfile.get(section)).cloned());
			}
			requirements.iter().filter_map(|line| python_name(line)).collect()
		}
		Ecosystem::Go => go_modules(&text("go.mod")?),
		Ecosystem::Pub => pubspec_dependencies(&text("pubspec.yaml")?),
		Ecosystem::Rubygems => gem_names(&text("Gemfile")?),
		Ecosystem::Packagist => {
			let manifest = serde_json::from_str::<Json>(&text("composer.json")?).unwrap_or_default();
			json_keys(&manifest, &["require", "require-dev"]).collect()
		}
	})
}

/// Like [`python_name`], for comparing with [`declared_packages`].
pub(crate) fn normalized_python_name(name: &str) -> String {
	python_name(name).unwrap_or_else(|| name.to_owned())
}

/// Formatters found by their config files, in projects of any language.
struct Formatters;

impl Detector for Formatters {
	fn detect(&self, workspace: &Workspace, stack: &mut Stack) -> Result<(), WorkspaceError> {
		for (tool, files) in FORMATTER_CONFIGS {
			if any_exists(workspace, files)? {
				stack.insert(Fact::Formatter, tool);
			}
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::workspace::{EntryKind, Fs, MemoryFs};

	fn workspace(files: &[(&str, &str)]) -> Workspace {
		let fs = MemoryFs::new();
		for (name, text) in files {
			fs.insert(&RelPath::new(name).unwrap(), text.as_bytes());
		}
		Workspace::new(Arc::new(fs))
	}

	fn detect_in(files: &[(&str, &str)]) -> ProjectModel {
		detect(&workspace(files), &ProjectConfig::default()).unwrap()
	}

	fn has(model: &ProjectModel, fact: Fact, values: &[&str]) -> bool {
		values.iter().all(|value| model.stack.has(fact, value))
	}

	#[test]
	fn testing_should_list_installed_test_libraries_only() {
		let js = detect_in(&[(
			"package.json",
			r#"{"devDependencies": {"vitest": "4", "@playwright/test": "1"}}"#,
		)]);
		let python = detect_in(&[(
			"pyproject.toml",
			"[project]\nname = \"x\"\ndependencies = [\"pytest>=8\"]\n",
		)]);
		let none = detect_in(&[("package.json", r#"{"dependencies": {"astro": "5"}}"#)]);

		assert!(has(&js, Fact::Testing, &["vitest", "playwright"]));
		assert!(has(&python, Fact::Testing, &["pytest"]));
		assert!(!none.stack.has(Fact::Testing, "vitest"));
	}

	#[test]
	fn formatter_should_come_from_dependencies_config_files_and_the_language() {
		let js = detect_in(&[
			(
				"package.json",
				r#"{"devDependencies": {"@biomejs/biome": "2", "eslint": "9"}}"#,
			),
			(".prettierrc.json", "{}"),
		]);
		let python = detect_in(&[(
			"pyproject.toml",
			"[project]\nname = \"x\"\n[tool.ruff]\nline-length = 100\n",
		)]);
		let rust = detect_in(&[("Cargo.toml", "[package]\nname = \"x\"\n")]);
		let transitive = detect_in(&[("package.json", r#"{"dependencies": {"astro": "5"}}"#)]);

		assert!(has(&js, Fact::Formatter, &["biome", "eslint", "prettier"]));
		assert!(has(&python, Fact::Formatter, &["ruff"]));
		assert!(has(&rust, Fact::Formatter, &["rustfmt"]));
		assert_eq!(transitive.stack.values(Fact::Formatter).count(), 0);
	}

	#[test]
	fn js_should_detect_frameworks_styling_typescript_and_bun() {
		let model = detect_in(&[
			(
				"package.json",
				r#"{"dependencies": {"next": "1", "react": "1", "@stylexjs/stylex": "0.18", "drizzle-orm": "1"}, "devDependencies": {"tailwindcss": "4", "typescript": "6"}}"#,
			),
			("bun.lock", ""),
		]);

		assert!(has(&model, Fact::Framework, &["next", "react"]));
		assert!(has(&model, Fact::Styling, &["tailwind", "stylex"]));
		assert!(has(&model, Fact::Database, &["drizzle"]));
		assert!(has(&model, Fact::Language, &["typescript"]));
		assert!(has(&model, Fact::Runtime, &["bun"]) && !model.stack.has(Fact::Runtime, "node"));
		assert!(has(&model, Fact::PackageManager, &["bun"]));
	}

	#[test]
	fn js_should_default_to_node_runtime_and_javascript() {
		let model = detect_in(&[
			("package.json", r#"{"dependencies": {"express": "5"}}"#),
			("package-lock.json", ""),
		]);

		assert!(has(&model, Fact::Runtime, &["node"]));
		assert!(has(&model, Fact::Language, &["javascript"]));
		assert!(has(&model, Fact::PackageManager, &["npm"]));
	}

	#[test]
	fn js_should_prefer_declared_package_manager() {
		let model = detect_in(&[
			("package.json", r#"{"packageManager": "pnpm@10.0.0"}"#),
			("package-lock.json", ""),
		]);

		assert!(model.stack.has(Fact::PackageManager, "pnpm"));
	}

	#[test]
	fn deno_should_read_jsonc_imports_without_package_json() {
		let config = r#"{
			// Fresh 2 app
			"imports": {
				"fresh": "jsr:@fresh/core@^2.0.0",
				"hono": "jsr:@hono/hono@^4", /* router */
				"preact": "npm:preact@10.26.0",
			},
		}"#;
		let model = detect_in(&[("deno.jsonc", config)]);

		assert!(has(&model, Fact::Framework, &["fresh", "hono", "preact"]));
		assert!(has(&model, Fact::Runtime, &["deno"]));
		assert!(has(&model, Fact::PackageManager, &["deno"]));
		assert!(has(&model, Fact::Language, &["typescript"]));
	}

	#[test]
	fn specifier_package_should_handle_scopes_and_versions() {
		assert_eq!(specifier_package("jsr:@std/path@^1/join").as_deref(), Some("@std/path"));
		assert_eq!(specifier_package("npm:react@19").as_deref(), Some("react"));
		assert_eq!(specifier_package("https://deno.land/x/oak/mod.ts"), None);
	}

	#[test]
	fn rust_should_detect_frameworks_runtime_and_databases() {
		let model = detect_in(&[(
			"Cargo.toml",
			"[dependencies]\nbevy = \"0.17\"\ntokio = { version = \"1\", features = [\"full\"] }\norm = { package = \"sea-orm\", version = \"1\" }\nsurrealdb = \"2\"\n\n[workspace.dependencies]\ndiesel = \"2\"\n",
		)]);

		assert!(has(&model, Fact::Framework, &["bevy"]));
		assert!(has(&model, Fact::Runtime, &["tokio"]));
		assert!(has(&model, Fact::Database, &["seaorm", "surrealdb", "diesel"]));
	}

	#[test]
	fn rust_gpui_kit_should_imply_gpui() {
		let model = detect_in(&[("Cargo.toml", "[dependencies]\ngpui-kit = \"0.6\"\n")]);

		assert!(has(&model, Fact::Framework, &["gpui-kit", "gpui"]));
	}

	#[test]
	fn python_should_read_pep621_and_normalize_names() {
		let pyproject = "[project]\ndependencies = [\"FastAPI[standard]>=0.115\", \"SQLAlchemy>=2\"]\n\n[dependency-groups]\ndev = [\"pytest\"]\n";
		let model = detect_in(&[("pyproject.toml", pyproject), ("uv.lock", "")]);

		assert!(has(&model, Fact::Framework, &["fastapi"]));
		assert!(has(&model, Fact::Database, &["sqlalchemy"]));
		assert!(has(&model, Fact::PackageManager, &["uv"]));
	}

	#[test]
	fn python_should_read_poetry_and_requirements() {
		let poetry = detect_in(&[(
			"pyproject.toml",
			"[tool.poetry.dependencies]\npython = \"^3.13\"\nDjango = \"^5\"\n",
		)]);
		let pip = detect_in(&[("requirements.txt", "# web\nlitestar==2.*\n-r base.txt\nflask-cors\n")]);

		assert!(has(&poetry, Fact::Framework, &["django"]) && has(&poetry, Fact::PackageManager, &["poetry"]));
		assert!(has(&pip, Fact::Framework, &["litestar"]) && !pip.stack.has(Fact::Framework, "flask"));
	}

	#[test]
	fn go_should_read_require_lines_and_blocks() {
		let go_mod = "module x\n\nrequire github.com/labstack/echo/v4 v4.13.0\n\nrequire (\n\tgorm.io/gorm v1.31.0 // indirect\n\tgithub.com/gin-gonic/gin v1.11.0\n)\n";
		let model = detect_in(&[("go.mod", go_mod)]);

		assert!(has(&model, Fact::Framework, &["echo", "gin"]));
		assert!(has(&model, Fact::Database, &["gorm"]));
		assert!(!model.stack.has(Fact::Framework, "fiber"));
	}

	#[test]
	fn go_should_add_the_echo_major_its_module_path_ends_in() {
		let frameworks = |require: &str| {
			let model = detect_in(&[("go.mod", &format!("module x\n\nrequire {require}\n"))]);
			model
				.stack
				.values(Fact::Framework)
				.map(str::to_owned)
				.collect::<Vec<_>>()
		};

		assert_eq!(frameworks("github.com/labstack/echo/v4 v4.16.6"), ["echo", "echo-v4"]);
		assert_eq!(frameworks("github.com/labstack/echo/v5 v5.4.7"), ["echo", "echo-v5"]);
		assert_eq!(
			frameworks("github.com/labstack/echo v3.3.10+incompatible"),
			["echo", "echo-v3"]
		);
		assert_eq!(frameworks("github.com/labstack/echo v1.4.4"), ["echo", "echo-v1"]);
		assert_eq!(
			frameworks("github.com/labstack/echo-contrib v0.17.4"),
			Vec::<String>::new()
		);
	}

	#[test]
	fn js_should_add_the_solid_major_its_range_names() {
		let majors = |range: &str| {
			let model = detect_in(&[(
				"package.json",
				&format!(r#"{{"dependencies": {{"solid-js": "{range}"}}}}"#),
			)]);
			assert!(model.stack.has(Fact::Framework, "solid"), "{range}");
			model
				.stack
				.values(Fact::Framework)
				.filter(|value| *value != "solid")
				.map(str::to_owned)
				.collect::<Vec<_>>()
		};

		for range in ["^1.9.5", "~1.8", "1.x", "1.9.20", "=1.9.0"] {
			assert_eq!(majors(range), ["solid-v1"], "{range}");
		}
		for range in ["^2.0.0", "2.0.0-rc.23", "v2"] {
			assert_eq!(majors(range), ["solid-v2"], "{range}");
		}
		for range in [
			"catalog:",
			"workspace:*",
			"latest",
			"*",
			">=1.7",
			"^1.9 || ^2.0",
			"1.9 - 2.0",
		] {
			assert_eq!(majors(range), Vec::<String>::new(), "{range}");
		}
	}

	const SOLID_CATALOG: (&str, &str) = ("package.json", r#"{"dependencies": {"solid-js": "catalog:"}}"#);
	const SOLID_1_INSTALLED: (&str, &str) = (
		"node_modules/solid-js/package.json",
		r#"{"name": "solid-js", "version": "1.9.12"}"#,
	);
	const SOLID_2_INSTALLED: (&str, &str) = (
		"node_modules/solid-js/package.json",
		r#"{"name": "solid-js", "version": "2.0.4"}"#,
	);

	fn bun_lock(version: &str) -> String {
		format!(
			"{{\n  \"lockfileVersion\": 1,\n  \"workspaces\": {{ \"\": {{ \"dependencies\": {{ \"solid-js\": \"catalog:\", }}, }}, }},\n  \
			 \"packages\": {{\n    \"solid-js\": [\"solid-js@{version}\", \"\", {{}}, \"sha512-x\"],\n  }},\n}}\n"
		)
	}

	fn pnpm_lock(version: &str) -> String {
		format!(
			"lockfileVersion: '9.0'\n\nimporters:\n\n  .:\n    dependencies:\n      '@solidjs/web':\n        specifier: catalog:\n        \
			 version: 1.9.0\n      solid-js:\n        specifier: catalog:\n        version: {version}(seroval@1.3.2)\n\n\
			 packages:\n\n  solid-js@{version}:\n    resolution: {{integrity: sha512-x}}\n"
		)
	}

	/// The `solid-v<major>` values detected in a project with `files`.
	fn solid_majors(files: &[(&str, &str)]) -> Vec<String> {
		solid_majors_in(&workspace(files))
	}

	fn solid_majors_in(workspace: &Workspace) -> Vec<String> {
		detect(workspace, &ProjectConfig::default())
			.unwrap()
			.stack
			.values(Fact::Framework)
			.filter(|value| value.starts_with("solid-v"))
			.map(str::to_owned)
			.collect()
	}

	#[test]
	fn solid_should_take_the_installed_major_when_package_json_names_none() {
		for range in ["catalog:", "workspace:*", "latest", "^1 || ^2", ">=1.7"] {
			let package = format!(r#"{{"devDependencies": {{"solid-js": "{range}"}}}}"#);
			let package = ("package.json", package.as_str());

			assert_eq!(solid_majors(&[package, SOLID_2_INSTALLED]), ["solid-v2"], "{range}");
			assert_eq!(solid_majors(&[package, SOLID_1_INSTALLED]), ["solid-v1"], "{range}");
		}
	}

	#[test]
	fn solid_should_take_the_major_each_lockfile_locks() {
		let lockfiles = [
			("bun.lock", bun_lock("2.0.4")),
			("pnpm-lock.yaml", pnpm_lock("2.0.4")),
			(
				"pnpm-lock.yaml",
				"lockfileVersion: '6.0'\n\ndependencies:\n  solid-js:\n    specifier: catalog:\n    version: 2.0.4\n".to_owned(),
			),
			(
				"pnpm-lock.yaml",
				"lockfileVersion: 5.4\n\nspecifiers:\n  solid-js: latest\n\ndevDependencies:\n  solid-js: 2.0.4\n".to_owned(),
			),
			(
				"pnpm-lock.yaml",
				"lockfileVersion: 5.4\n\nimporters:\n\n  .:\n    specifiers:\n      solid-js: latest\n    dependencies:\n      \
				 solid-js: 2.0.4_seroval@1.3.2\n\n  packages/app:\n    specifiers:\n      solid-js: ^1.9.0\n    \
				 dependencies:\n      solid-js: 1.9.12\n"
					.to_owned(),
			),
			(
				"yarn.lock",
				"# yarn lockfile v1\n\n\nsolid-js@^1.9.0:\n  version \"1.9.12\"\n\n\"solid-js@catalog:\", solid-js@latest:\n  \
				 version \"2.0.4\"\n  dependencies:\n    seroval \"^1.3.0\"\n"
					.to_owned(),
			),
			(
				"yarn.lock",
				"__metadata:\n  version: 8\n\n\"solid-js@npm:^2.0.0\":\n  version: 2.0.4\n  resolution: \"solid-js@npm:2.0.4\"\n"
					.to_owned(),
			),
			(
				"package-lock.json",
				r#"{"lockfileVersion": 3, "packages": {"": {"name": "x", "version": "1.0.0"}, "node_modules/solid-js": {"version": "2.0.4"}, "node_modules/x/node_modules/solid-js": {"version": "1.9.12"}}}"#.to_owned(),
			),
			(
				"package-lock.json",
				r#"{"lockfileVersion": 1, "dependencies": {"solid-js": {"version": "2.0.4", "requires": {"seroval": "^1.3.0"}}}}"#.to_owned(),
			),
		];

		for (file, text) in &lockfiles {
			assert_eq!(
				solid_majors(&[SOLID_CATALOG, (file, text)]),
				["solid-v2"],
				"{file}: {text}"
			);
		}
	}

	#[test]
	fn deno_should_take_the_solid_major_from_its_import_or_else_from_deno_lock() {
		let deno = |specifier: &str| format!(r#"{{"imports": {{"solid-js": "{specifier}"}}}}"#);
		let v5 =
			r#"{"version": "5", "specifiers": {"npm:solid-js@latest": "2.0.4_seroval@1.3.2", "jsr:@std/path@1": "1.1.0"}}"#;
		let v3 = r#"{"version": "3", "packages": {"specifiers": {"npm:solid-js": "npm:solid-js@2.0.4"}}}"#;
		let pinned = deno("npm:solid-js@^1.9.0");
		let latest = deno("npm:solid-js@latest");
		let bare = deno("npm:solid-js");

		assert_eq!(solid_majors(&[("deno.json", &pinned), ("deno.lock", v5)]), ["solid-v1"]);
		assert_eq!(solid_majors(&[("deno.json", &latest), ("deno.lock", v5)]), ["solid-v2"]);
		assert_eq!(solid_majors(&[("deno.json", &bare), ("deno.lock", v3)]), ["solid-v2"]);
		assert_eq!(solid_majors(&[("deno.json", &latest)]), Vec::<String>::new());
	}

	#[test]
	fn solid_should_prefer_the_declared_range_then_node_modules_then_the_package_managers_lockfile() {
		let pinned = ("package.json", r#"{"dependencies": {"solid-js": "^1.9.0"}}"#);
		let pnpm = (
			"package.json",
			r#"{"packageManager": "pnpm@10.0.0", "dependencies": {"solid-js": "catalog:"}}"#,
		);
		let bun_1 = bun_lock("1.9.12");
		let pnpm_2 = pnpm_lock("2.0.4");
		let bun_lock_1 = ("bun.lock", bun_1.as_str());
		let pnpm_lock_2 = ("pnpm-lock.yaml", pnpm_2.as_str());

		assert_eq!(solid_majors(&[pinned, SOLID_2_INSTALLED, pnpm_lock_2]), ["solid-v1"]);
		assert_eq!(
			solid_majors(&[SOLID_CATALOG, SOLID_2_INSTALLED, bun_lock_1]),
			["solid-v2"]
		);
		assert_eq!(solid_majors(&[SOLID_CATALOG, bun_lock_1, pnpm_lock_2]), ["solid-v1"]);
		assert_eq!(solid_majors(&[pnpm, bun_lock_1, pnpm_lock_2]), ["solid-v2"]);
	}

	#[test]
	fn solid_should_skip_a_linked_or_oversized_install_for_the_lockfile() {
		let pnpm_2 = pnpm_lock("2.0.4");
		let linked = MemoryFs::new();
		linked.insert(&RelPath::new("package.json").unwrap(), SOLID_CATALOG.1);
		linked.insert(&RelPath::new("pnpm-lock.yaml").unwrap(), pnpm_2.as_str());
		linked.insert(
			&RelPath::new("node_modules/.pnpm/solid-js@1.9.12/node_modules/solid-js/package.json").unwrap(),
			SOLID_1_INSTALLED.1,
		);
		linked.insert_symlink_to(
			&RelPath::new("node_modules/solid-js").unwrap(),
			".pnpm/solid-js@1.9.12/node_modules/solid-js",
		);
		let oversized = format!(
			r#"{{"version": "1.9.12", "description": "{}"}}"#,
			" ".repeat(usize::try_from(MAX_INSTALLED_MANIFEST).unwrap())
		);

		assert_eq!(solid_majors_in(&Workspace::new(Arc::new(linked))), ["solid-v2"]);
		assert_eq!(
			solid_majors(&[
				SOLID_CATALOG,
				("node_modules/solid-js/package.json", &oversized),
				("pnpm-lock.yaml", &pnpm_2),
			]),
			["solid-v2"]
		);
	}

	/// A [`MemoryFs`] that refuses to read `denied`, as a disk does a file without read permission.
	#[derive(Debug)]
	struct Unreadable {
		fs: MemoryFs,
		denied: Vec<RelPath>,
	}

	impl Fs for Unreadable {
		fn entry(&self, path: &RelPath) -> std::io::Result<Option<EntryKind>> {
			self.fs.entry(path)
		}
		fn read(&self, path: &RelPath) -> std::io::Result<Vec<u8>> {
			if self.denied.contains(path) {
				return Err(std::io::ErrorKind::PermissionDenied.into());
			}
			self.fs.read(path)
		}
		fn write(&self, path: &RelPath, bytes: &[u8]) -> std::io::Result<()> {
			self.fs.write(path, bytes)
		}
		fn create_new(&self, path: &RelPath, bytes: &[u8]) -> std::io::Result<()> {
			self.fs.create_new(path, bytes)
		}
		fn create_dir(&self, path: &RelPath) -> std::io::Result<()> {
			self.fs.create_dir(path)
		}
		fn remove_file(&self, path: &RelPath) -> std::io::Result<()> {
			self.fs.remove_file(path)
		}
		fn remove_dir(&self, path: &RelPath) -> std::io::Result<()> {
			self.fs.remove_dir(path)
		}
		fn rename(&self, from: &RelPath, to: &RelPath) -> std::io::Result<()> {
			self.fs.rename(from, to)
		}
		fn list(&self, dir: Option<&RelPath>) -> std::io::Result<Vec<String>> {
			self.fs.list(dir)
		}
	}

	#[test]
	fn solid_should_skip_an_install_or_lockfile_it_cannot_read() {
		let bun_1 = bun_lock("1.9.12");
		let pnpm_2 = pnpm_lock("2.0.4");
		let unreadable = |denied: &[&str]| {
			let fs = MemoryFs::new();
			for (name, text) in [
				SOLID_CATALOG,
				SOLID_1_INSTALLED,
				("bun.lock", bun_1.as_str()),
				("pnpm-lock.yaml", pnpm_2.as_str()),
			] {
				fs.insert(&RelPath::new(name).unwrap(), text);
			}
			Unreadable {
				fs,
				denied: denied.iter().map(|path| RelPath::new(path).unwrap()).collect(),
			}
		};
		let majors = |denied: &[&str]| solid_majors_in(&Workspace::new(Arc::new(unreadable(denied))));

		assert_eq!(
			majors(&["node_modules/solid-js/package.json", "bun.lock"]),
			["solid-v2"]
		);
		assert_eq!(
			majors(&["node_modules/solid-js/package.json", "bun.lock", "pnpm-lock.yaml"]),
			Vec::<String>::new()
		);
		let package = detect(
			&Workspace::new(Arc::new(unreadable(&["package.json"]))),
			&ProjectConfig::default(),
		);
		assert!(package.is_err(), "it read past a package.json it cannot read");
	}

	#[test]
	fn solid_should_get_no_major_when_nothing_names_one() {
		let two_majors = "solid-js@^1.9.0:\n  version \"1.9.12\"\n\nsolid-js@^2.0.0:\n  version \"2.0.4\"\n";
		let linked = r#"{"packages": {"node_modules/solid-js": {"resolved": "packages/solid", "link": true}}}"#;

		assert_eq!(solid_majors(&[SOLID_CATALOG]), Vec::<String>::new());
		assert_eq!(
			solid_majors(&[SOLID_CATALOG, ("yarn.lock", two_majors)]),
			Vec::<String>::new()
		);
		assert_eq!(
			solid_majors(&[SOLID_CATALOG, ("package-lock.json", linked)]),
			Vec::<String>::new()
		);
		assert_eq!(
			solid_majors(&[
				SOLID_CATALOG,
				("node_modules/solid-js/package.json", r#"{"version": "link:../solid"}"#)
			]),
			Vec::<String>::new()
		);
		let undeclared = detect_in(&[
			("package.json", r#"{"dependencies": {"react": "19"}}"#),
			SOLID_2_INSTALLED,
		]);
		assert!(
			!undeclared
				.stack
				.values(Fact::Framework)
				.any(|value| value.starts_with("solid"))
		);
	}

	#[test]
	fn yaml_scalar_should_follow_indentation_and_unquote() {
		let text = "a:\n  b: 1\n  c:\n    d: 'x: y'\n    # note\n\n    e: \"2\"\n  f:\n    g: 3\nh: 4\n";

		assert_eq!(yaml_scalar(text, &["a", "c", "d"]), Some("x: y"));
		assert_eq!(yaml_scalar(text, &["a", "c", "e"]), Some("2"));
		assert_eq!(yaml_scalar(text, &["a", "c", "g"]), None);
		assert_eq!(yaml_scalar(text, &["a", "c"]), None);
		assert_eq!(yaml_scalar(text, &["h"]), Some("4"));
		assert_eq!(yaml_scalar(text, &["b"]), None);
	}

	const COMPOSE_CATALOG: &str = "[plugins]\ncomposeMultiplatform = { id = \"org.jetbrains.compose\", version.ref = \"cmp\" }\n\
		 compose-multiplatform = \"org.jetbrains.compose:1.12.2\"\n\
		 compose-compiler = { id = \"org.jetbrains.kotlin.plugin.compose\", version.ref = \"kotlin\" }\n\
		 compose_hot = \"org.jetbrains.compose.hot-reload:1.0.0\"\nkotlinMultiplatform = { id = \"org.jetbrains.kotlin.multiplatform\" }\n";

	/// Whether a module with `build` as its `build.gradle.kts`, or as `build.gradle` when `groovy`, builds Compose
	/// Multiplatform code, with [`COMPOSE_CATALOG`] as the version catalog.
	fn builds_compose(build: &str, groovy: bool) -> bool {
		let script = if groovy {
			"app/build.gradle"
		} else {
			"app/build.gradle.kts"
		};
		let workspace = workspace(&[(script, build), ("gradle/libs.versions.toml", COMPOSE_CATALOG)]);
		module_builds(&workspace, &RelPath::new("app").unwrap(), "compose-multiplatform").unwrap()
	}

	#[test]
	fn module_should_build_compose_with_its_plugin_or_compiler_by_id_or_catalog_alias() {
		for build in [
			"plugins {\n    id(\"org.jetbrains.compose\") version \"1.12.2\"\n}\n",
			"plugins { kotlin(\"multiplatform\"); kotlin(\"plugin.compose\") }\n",
			"plugins {\n    alias(libs.plugins.kotlinMultiplatform)\n    alias(libs.plugins.composeMultiplatform)\n}\n",
			"plugins {\n    alias(libs.plugins.compose.compiler)\n}\n",
			"plugins {\n    id(libs.plugins.compose.compiler.get().pluginId)\n}\n",
			"apply(plugin = \"org.jetbrains.kotlin.plugin.compose\")\n",
		] {
			assert!(builds_compose(build, false), "{build}");
		}
		for build in [
			"plugins {\n    id 'org.jetbrains.kotlin.plugin.compose'\n}\n",
			"plugins {\n    alias libs.plugins.compose.multiplatform\n}\n",
			"apply plugin: 'org.jetbrains.compose'\n",
		] {
			assert!(builds_compose(build, true), "{build}");
		}
	}

	#[test]
	fn module_should_not_build_compose_with_plugins_it_does_not_apply() {
		for build in [
			"plugins {\n    alias(libs.plugins.kotlinMultiplatform)\n}\n\
			 kotlin {\n    jvm()\n    sourceSets { commonMain.dependencies { implementation(\"org.jetbrains.compose.runtime:runtime:1.12.2\") } }\n}\n",
			"plugins {\n    alias(libs.plugins.composeMultiplatform) apply false\n    id(\"org.jetbrains.kotlin.plugin.compose\") version \"2.4.21\" apply false\n}\n",
			"plugins {\n    // alias(libs.plugins.composeMultiplatform)\n    /* id(\"org.jetbrains.compose\") */\n    alias(libs.plugins.kotlinMultiplatform)\n}\n",
			"plugins {\n    alias(libs.plugins.compose.hot)\n    alias(libs.plugins.composeDesktop)\n}\n",
			"plugins { kotlin(\"multiplatform\") }\ndependencies { implementation(kotlin(\"plugin.compose\")) }\n",
			"val note = \"plugins { id(\\\"org.jetbrains.compose\\\") }\"\n",
		] {
			assert!(!builds_compose(build, false), "{build}");
		}
		let workspace = workspace(&[("app/build.gradle.kts", "plugins { id(\"org.jetbrains.compose\") }\n")]);
		let app = RelPath::new("app").unwrap();

		assert!(!module_builds(&workspace, &RelPath::new("shared").unwrap(), "compose-multiplatform").unwrap());
		assert!(!module_builds(&workspace, &app, "compose").unwrap());
		assert!(module_builds(&workspace, &app, "compose-multiplatform").unwrap());
	}

	#[test]
	fn module_should_not_build_compose_with_apply_false_on_the_next_line() {
		for build in [
			"plugins {\n    alias(libs.plugins.composeMultiplatform)\n        .apply(false)\n}\n",
			"plugins {\n    id(\"org.jetbrains.kotlin.plugin.compose\")\n        .version(\"2.4.21\")\n        .apply(false)\n}\n",
			"plugins {\n    alias(libs.plugins.composeMultiplatform).\n        apply(false)\n}\n",
		] {
			assert!(!builds_compose(build, false), "{build}");
		}
		for build in [
			"plugins {\n    id('org.jetbrains.compose')\n        .apply(false)\n}\n",
			"plugins {\n    alias(libs.plugins.compose.multiplatform)\n      .apply false\n}\n",
		] {
			assert!(!builds_compose(build, true), "{build}");
		}
		let applied_after = "plugins {\n    alias(libs.plugins.kotlinMultiplatform)\n        .apply(false)\n    alias(libs.plugins.composeMultiplatform)\n}\n";
		assert!(builds_compose(applied_after, false));
	}

	#[test]
	fn dart_should_detect_flutter() {
		let model = detect_in(&[("pubspec.yaml", "dependencies:\n  flutter:\n    sdk: flutter\n")]);

		assert!(has(&model, Fact::Framework, &["flutter"]) && has(&model, Fact::Language, &["dart"]));
	}

	#[test]
	fn ruby_should_read_gem_lines() {
		let model = detect_in(&[(
			"Gemfile",
			"source \"https://rubygems.org\"\ngem \"rails\", \"~> 8.1\"\ngem 'sinatra'\n",
		)]);

		assert!(has(&model, Fact::Framework, &["rails", "sinatra"]));
	}

	#[test]
	fn php_should_read_composer_require() {
		let model = detect_in(&[(
			"composer.json",
			r#"{"require": {"laravel/framework": "^12"}, "require-dev": {"doctrine/orm": "^3"}}"#,
		)]);

		assert!(has(&model, Fact::Framework, &["laravel"]) && has(&model, Fact::Database, &["doctrine"]));
	}

	#[test]
	fn java_should_detect_spring_boot_with_maven() {
		let model = detect_in(&[(
			"pom.xml",
			"<parent><groupId>org.springframework.boot</groupId></parent><dependency><groupId>org.hibernate</groupId></dependency>",
		)]);

		assert!(has(&model, Fact::Language, &["java"]) && has(&model, Fact::PackageManager, &["maven"]));
		assert!(has(&model, Fact::Framework, &["spring-boot"]) && has(&model, Fact::Database, &["hibernate"]));
	}

	#[test]
	fn kotlin_should_detect_jetpack_compose() {
		let model = detect_in(&[(
			"app/build.gradle.kts",
			"plugins { id(\"com.android.application\") }\ndependencies { implementation(platform(\"androidx.compose:compose-bom:2026.10.00\")) }\n",
		)]);

		assert!(has(&model, Fact::Framework, &["android", "compose"]));
	}

	#[test]
	fn kotlin_should_detect_ktor_and_android_from_version_catalog() {
		let model = detect_in(&[
			("build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"),
			(
				"gradle/libs.versions.toml",
				"[libraries]\nktor = { module = \"io.ktor:ktor-server-core\" }\n[plugins]\nandroid-application = { id = \"com.android.application\" }\n",
			),
		]);

		assert!(has(&model, Fact::Language, &["kotlin"]) && has(&model, Fact::PackageManager, &["gradle"]));
		assert!(has(&model, Fact::Framework, &["ktor", "android"]));
	}

	#[test]
	fn swift_should_detect_vapor_with_swiftpm() {
		let model = detect_in(&[(
			"Package.swift",
			".package(url: \"https://github.com/vapor/vapor.git\", from: \"4.0.0\"),\n.package(url: \"https://github.com/vapor/fluent.git\", from: \"4.0.0\")",
		)]);

		assert!(has(&model, Fact::Language, &["swift"]) && has(&model, Fact::PackageManager, &["swiftpm"]));
		assert!(has(&model, Fact::Framework, &["vapor"]) && has(&model, Fact::Database, &["fluent"]));
	}

	#[test]
	fn swift_should_detect_xcode_projects() {
		let fs = MemoryFs::new();
		fs.insert(&RelPath::new("App.xcodeproj/project.pbxproj").unwrap(), b"".to_vec());
		let model = detect(&Workspace::new(Arc::new(fs)), &ProjectConfig::default()).unwrap();

		assert!(has(&model, Fact::Language, &["swift"]));
	}

	#[test]
	fn database_should_ignore_drivers_and_clients() {
		let js = detect_in(&[("package.json", r#"{"dependencies": {"pg": "8", "ioredis": "5"}}"#)]);
		let python = detect_in(&[("requirements.txt", "psycopg2-binary==2.9\n")]);
		let go = detect_in(&[("go.mod", "module x\nrequire github.com/jackc/pgx/v5 v5.7.0\n")]);

		for model in [js, python, go] {
			assert!(model.stack.values(Fact::Database).next().is_none());
		}
	}

	#[test]
	fn dart_should_detect_database_from_pubspec() {
		let model = detect_in(&[(
			"pubspec.yaml",
			"dependencies:\n  drift: ^2.0.0\n  sqflite: ^2.0.0\n  flutter:\n    sdk: flutter\n",
		)]);

		assert!(has(&model, Fact::Database, &["drift"]) && has(&model, Fact::Framework, &["flutter"]));
		assert!(!has(&model, Fact::Database, &["sqflite"]));
	}

	#[test]
	fn database_should_include_orms_built_into_frameworks() {
		let rails = detect_in(&[("Gemfile", "gem \"rails\"\n")]);
		let laravel = detect_in(&[("composer.json", r#"{"require": {"laravel/framework": "^12"}}"#)]);
		let django = detect_in(&[("requirements.txt", "django>=5\n")]);

		assert!(has(&rails, Fact::Database, &["activerecord"]));
		assert!(has(&laravel, Fact::Database, &["eloquent"]));
		assert!(has(&django, Fact::Database, &["django-orm"]));
	}

	#[test]
	fn database_should_ignore_sql_and_schema_files() {
		let model = detect_in(&[
			("package.json", "{}"),
			("schema.sql", "create table users (id int);"),
			("db/migrations/001_init.sql", "create table posts (id int);"),
			("prisma/schema.prisma", "datasource db { provider = \"postgresql\" }"),
		]);

		assert!(model.stack.values(Fact::Database).next().is_none());
	}

	#[test]
	fn elixir_and_dotnet_should_not_be_detected() {
		let model = detect_in(&[
			("mix.exs", "{:phoenix, \"~> 1.7\"}"),
			("App.csproj", "<Project Sdk=\"Microsoft.NET.Sdk.Web\"/>"),
		]);

		assert!(model.stack.is_empty());
	}

	#[test]
	fn env_should_read_names_but_not_values() {
		let model = detect_in(&[(".env.example", "# comment\nAPI_URL=https://x\nexport SECRET=\n")]);

		assert_eq!(model.env.into_iter().collect::<Vec<_>>(), ["API_URL", "SECRET"]);
	}

	#[test]
	fn import_style_should_come_from_the_root_tsconfig_or_deno_in_js_projects_only() {
		let node = detect_in(&[
			("package.json", r#"{"devDependencies": {"typescript": "6"}}"#),
			("tsconfig.json", r#"{"compilerOptions": {"module": "NodeNext"}}"#),
		]);
		let bundler = detect_in(&[("package.json", r#"{"dependencies": {"vite": "8"}}"#)]);
		let deno = detect_in(&[("deno.json", "{}")]);
		let rust = detect_in(&[("Cargo.toml", "[package]\nname = \"x\"\n")]);

		assert!(has(&node, Fact::ImportStyle, &["imports-js"]));
		assert!(has(&bundler, Fact::ImportStyle, &["imports-extensionless"]));
		assert!(has(&deno, Fact::ImportStyle, &["imports-ts"]));
		assert_eq!(rust.stack.values(Fact::ImportStyle).count(), 0);
	}

	#[test]
	fn import_style_should_follow_a_configured_deno_runtime_and_yield_to_a_configured_style() {
		let files = [
			("package.json", "{}"),
			("tsconfig.json", r#"{"compilerOptions": {"module": "nodenext"}}"#),
		];
		let mut deno = ProjectConfig::default();
		deno.stack.insert(Fact::Runtime, vec!["deno".to_owned()]);
		let mut set = ProjectConfig::default();
		set
			.stack
			.insert(Fact::ImportStyle, vec!["imports-extensionless".to_owned()]);
		let mut cleared = ProjectConfig::default();
		cleared.stack.insert(Fact::ImportStyle, Vec::new());

		let detect_with = |config: &ProjectConfig| detect(&workspace(&files), config).unwrap();

		assert!(has(&detect_with(&deno), Fact::ImportStyle, &["imports-js"]));
		assert!(has(&detect_with(&set), Fact::ImportStyle, &["imports-extensionless"]));
		assert_eq!(detect_with(&cleared).stack.values(Fact::ImportStyle).count(), 0);
		let deno_only = detect(&workspace(&[("package.json", "{}")]), &deno).unwrap();
		assert!(has(&deno_only, Fact::ImportStyle, &["imports-ts"]));
	}

	#[test]
	fn no_detected_value_should_look_like_an_import_style_or_a_framework_major() {
		let tables: [&[(&str, &str)]; 22] = [
			&JS_FRAMEWORKS,
			&JS_STYLING,
			&JS_TESTING,
			&PYTHON_TESTING,
			&JS_FORMATTERS,
			&PYTHON_FORMATTERS,
			&JS_DATABASES,
			&RUST_FRAMEWORKS,
			&RUST_RUNTIMES,
			&RUST_DATABASES,
			&PYTHON_FRAMEWORKS,
			&PYTHON_DATABASES,
			&GO_FRAMEWORKS,
			&GO_DATABASES,
			&DART_DATABASES,
			&RUBY_DATABASES,
			&RUBY_FRAMEWORKS,
			&PHP_FRAMEWORKS,
			&PHP_DATABASES,
			&JVM_FRAMEWORKS,
			&JVM_DATABASES,
			&SWIFT_FRAMEWORKS,
		];
		let fixed = [
			"typescript",
			"javascript",
			"deno",
			"bun",
			"node",
			"npm",
			"pnpm",
			"yarn",
			"rust",
			"cargo",
			"rustfmt",
			"python",
			"uv",
			"poetry",
			"pdm",
			"pipenv",
			"pip",
			"django-orm",
			"go",
			"gofmt",
			"dart",
			"pub",
			"flutter",
			"ruby",
			"bundler",
			"activerecord",
			"php",
			"composer",
			"eloquent",
			"gradle",
			"maven",
			"kotlin",
			"java",
			"swift",
			"cocoapods",
			"swiftpm",
			"gpui",
		];
		let values = tables
			.iter()
			.flat_map(|table| table.iter().map(|(_, value)| *value))
			.chain(FORMATTER_CONFIGS.iter().map(|(tool, _)| *tool))
			.chain(fixed);

		let frameworks: BTreeSet<&str> = [&JS_FRAMEWORKS[..], &GO_FRAMEWORKS]
			.iter()
			.flat_map(|table| table.iter().map(|(_, value)| *value))
			.collect();

		for value in values {
			assert!(
				!value.starts_with("imports-"),
				"`{value}` would collide with an import style"
			);
			let major = value
				.rsplit_once("-v")
				.is_some_and(|(_, major)| !major.is_empty() && major.bytes().all(|byte| byte.is_ascii_digit()));
			assert!(
				!major,
				"`{value}` would collide with a framework major such as `echo-v5`"
			);
		}
		for (_, framework) in JS_MAJORS.iter().chain(&GO_MAJORS) {
			assert!(
				frameworks.contains(framework),
				"`{framework}` has majors but is never detected"
			);
		}
	}

	#[test]
	fn config_should_override_detection() {
		let workspace = workspace(&[("package.json", r#"{"dependencies": {"react": "1"}}"#)]);
		let mut config = ProjectConfig::default();
		config.stack.insert(Fact::Framework, vec!["svelte".to_owned()]);

		let model = detect(&workspace, &config).unwrap();

		assert!(model.stack.has(Fact::Framework, "svelte") && !model.stack.has(Fact::Framework, "react"));
	}
}
