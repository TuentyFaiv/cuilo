//! An item's `cssVars`, `css` and `tailwind` as `css_vars` and `css_block` patches on the project's stylesheet, and
//! the Tailwind setup that decides their form.

use std::collections::BTreeMap;
use std::fmt::{self, Write};
use std::path::Path;

use cuilo_core::RelPath;
use cuilo_core::workspace::{RegistryConfig, parse_jsonc};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};

use super::{Step, quote};

/// The block Tailwind v4 theme variables go into.
const THEME: &str = "@theme inline";
/// How deep the stylesheet search looks below the project root.
const MAX_DEPTH: usize = 4;
/// How many folder entries the stylesheet search reads at most.
const MAX_ENTRIES: usize = 4000;
/// Folders the stylesheet search skips, besides hidden ones.
const SKIPPED: [&str; 8] = [
	"node_modules",
	"dist",
	"build",
	"out",
	"target",
	"coverage",
	"vendor",
	"public",
];
/// Tailwind v3 config files, in order of preference.
const TAILWIND_CONFIGS: [&str; 4] = [
	"tailwind.config.ts",
	"tailwind.config.js",
	"tailwind.config.mjs",
	"tailwind.config.cjs",
];
/// `theme.extend` keys of a Tailwind v3 config and the v4 theme variable namespace each maps to.
const NAMESPACES: [(&str, &str); 16] = [
	("colors", "color"),
	("fontFamily", "font"),
	("fontSize", "text"),
	("fontWeight", "font-weight"),
	("letterSpacing", "tracking"),
	("lineHeight", "leading"),
	("screens", "breakpoint"),
	("containers", "container"),
	("spacing", "spacing"),
	("borderRadius", "radius"),
	("boxShadow", "shadow"),
	("dropShadow", "drop-shadow"),
	("blur", "blur"),
	("aspectRatio", "aspect"),
	("transitionTimingFunction", "ease"),
	("animation", "animate"),
];

/// A JSON value that keeps object keys in the order written, as CSS needs.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Json {
	Null,
	Bool(bool),
	Number(String),
	Text(String),
	List(Vec<Json>),
	Object(Vec<(String, Json)>),
}

impl Json {
	/// The entries of an object, in order; none for other values.
	pub(super) fn entries(&self) -> &[(String, Json)] {
		match self {
			Self::Object(entries) => entries,
			_ => &[],
		}
	}

	pub(super) fn get(&self, key: &str) -> Option<&Json> {
		self
			.entries()
			.iter()
			.find(|(name, _)| name == key)
			.map(|(_, value)| value)
	}

	/// A string or number as text.
	pub(super) fn scalar(&self) -> Option<&str> {
		match self {
			Self::Text(text) | Self::Number(text) => Some(text),
			_ => None,
		}
	}

	fn is_empty_object(&self) -> bool {
		matches!(self, Self::Object(entries) if entries.is_empty())
	}
}

/// Compact JSON.
impl fmt::Display for Json {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let text = |text: &str| serde_json::to_string(text).unwrap_or_default();
		match self {
			Self::Null => f.write_str("null"),
			Self::Bool(value) => write!(f, "{value}"),
			Self::Number(number) => f.write_str(number),
			Self::Text(value) => f.write_str(&text(value)),
			Self::List(items) => {
				f.write_str("[")?;
				for (index, item) in items.iter().enumerate() {
					if index > 0 {
						f.write_str(",")?;
					}
					write!(f, "{item}")?;
				}
				f.write_str("]")
			}
			Self::Object(entries) => {
				f.write_str("{")?;
				for (index, (key, value)) in entries.iter().enumerate() {
					if index > 0 {
						f.write_str(",")?;
					}
					write!(f, "{}:{value}", text(key))?;
				}
				f.write_str("}")
			}
		}
	}
}

impl<'de> Deserialize<'de> for Json {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		deserializer.deserialize_any(JsonVisitor)
	}
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
	type Value = Json;

	fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("a JSON value")
	}

	fn visit_unit<E>(self) -> Result<Json, E> {
		Ok(Json::Null)
	}

	fn visit_bool<E>(self, value: bool) -> Result<Json, E> {
		Ok(Json::Bool(value))
	}

	fn visit_i64<E>(self, value: i64) -> Result<Json, E> {
		Ok(Json::Number(value.to_string()))
	}

	fn visit_u64<E>(self, value: u64) -> Result<Json, E> {
		Ok(Json::Number(value.to_string()))
	}

	fn visit_f64<E>(self, value: f64) -> Result<Json, E> {
		Ok(Json::Number(value.to_string()))
	}

	fn visit_str<E>(self, value: &str) -> Result<Json, E> {
		Ok(Json::Text(value.to_owned()))
	}

	fn visit_string<E>(self, value: String) -> Result<Json, E> {
		Ok(Json::Text(value))
	}

	fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
		let mut items = Vec::new();
		while let Some(item) = seq.next_element()? {
			items.push(item);
		}
		Ok(Json::List(items))
	}

	fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
		let mut entries = Vec::new();
		while let Some(entry) = map.next_entry()? {
			entries.push(entry);
		}
		Ok(Json::Object(entries))
	}
}

/// The Tailwind major a project uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Tailwind {
	/// Tailwind v3, configured in JavaScript; the config file, when found.
	V3(Option<String>),
	/// Tailwind v4, configured in CSS.
	V4,
}

/// The project's stylesheet for registry CSS: `registry.css`, else the `tailwind.css` of a `components.json`, else
/// the CSS file nearest the root that loads Tailwind; `None` when the file does not exist.
pub(super) fn stylesheet(root: &Path, config: &RegistryConfig) -> Option<String> {
	if let Some(css) = &config.css {
		return root.join(css.as_str()).is_file().then(|| css.to_string());
	}
	let listed = components_json(root)
		.and_then(|components| relative(components["tailwind"]["css"].as_str()?))
		.filter(|css| root.join(css).is_file());
	listed.or_else(|| find_tailwind_css(root))
}

/// The Tailwind major the project uses: from its stylesheet's entry, else the `tailwindcss` version it declares,
/// else a `tailwind.config.*` file.
pub(super) fn tailwind(root: &Path, stylesheet: Option<&str>) -> Option<Tailwind> {
	let v3 = || {
		let listed = components_json(root)
			.and_then(|components| relative(components["tailwind"]["config"].as_str()?))
			.filter(|config| root.join(config).is_file());
		Tailwind::V3(listed.or_else(|| {
			TAILWIND_CONFIGS
				.iter()
				.find(|file| root.join(file).is_file())
				.map(|file| (*file).to_owned())
		}))
	};
	let css = stylesheet.and_then(|file| std::fs::read_to_string(root.join(file)).ok());
	match css.as_deref().map(entry) {
		Some(Some(4)) => return Some(Tailwind::V4),
		Some(Some(_)) => return Some(v3()),
		_ => {}
	}
	let declared = std::fs::read_to_string(root.join("package.json"))
		.ok()
		.and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
		.and_then(|package| {
			["dependencies", "devDependencies", "peerDependencies"]
				.iter()
				.find_map(|section| package[section]["tailwindcss"].as_str().map(str::to_owned))
		});
	if let Some(version) = declared {
		let major = version
			.trim_start_matches(|c: char| !c.is_ascii_digit())
			.split(|c: char| !c.is_ascii_digit())
			.next()
			.unwrap_or_default()
			.to_owned();
		return Some(if major == "3" { v3() } else { Tailwind::V4 });
	}
	TAILWIND_CONFIGS.iter().any(|file| root.join(file).is_file()).then(v3)
}

/// The Tailwind major a stylesheet loads: 4 for `@import "tailwindcss"`, 3 for `@tailwind` directives.
fn entry(css: &str) -> Option<u8> {
	if css.contains("@import \"tailwindcss") || css.contains("@import 'tailwindcss") {
		Some(4)
	} else if css.contains("@tailwind ") {
		Some(3)
	} else {
		None
	}
}

/// `components.json`, the shadcn project config, when the project has one.
fn components_json(root: &Path) -> Option<serde_json::Value> {
	parse_jsonc(&std::fs::read_to_string(root.join("components.json")).ok()?)
}

/// `path` as a project path without a leading `./`, when it stays inside the project.
fn relative(path: &str) -> Option<String> {
	RelPath::new(path.trim_start_matches("./"))
		.ok()
		.map(|path| path.to_string())
}

/// The CSS file that loads Tailwind nearest the project root, alphabetically among those as deep; hidden, build and
/// dependency folders are skipped.
fn find_tailwind_css(root: &Path) -> Option<String> {
	let mut level = vec![String::new()];
	let mut read = 0;
	for _ in 0..=MAX_DEPTH {
		let mut next = Vec::new();
		for folder in &level {
			let Ok(entries) = std::fs::read_dir(root.join(folder)) else {
				continue;
			};
			let mut names: Vec<(String, bool)> = entries
				.flatten()
				.filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.file_type().ok()?.is_dir())))
				.collect();
			read += names.len();
			if read > MAX_ENTRIES {
				return None;
			}
			names.sort();
			for (name, is_dir) in names {
				let path = format!("{folder}{name}");
				if is_dir {
					if !name.starts_with('.') && !SKIPPED.contains(&name.as_str()) {
						next.push(format!("{path}/"));
					}
				} else if Path::new(&name)
					.extension()
					.is_some_and(|extension| extension.eq_ignore_ascii_case("css"))
					&& std::fs::read_to_string(root.join(&path))
						.ok()
						.as_deref()
						.and_then(entry)
						.is_some()
				{
					return Some(path);
				}
			}
		}
		level = next;
	}
	None
}

/// What an item adds to the stylesheet, as piece manifest tables, and the steps for what cuilo leaves to the user.
#[derive(Debug, Default)]
pub(super) struct Style {
	/// `[[patches]]` tables.
	pub patches: String,
	/// Steps for what was not applied.
	pub steps: Vec<Step>,
}

/// The `css_block` patches of one stylesheet, merged by block.
#[derive(Debug, Default)]
struct Blocks {
	/// Each block's headers and lines, in the order first seen; the top level has no headers.
	blocks: Vec<(Vec<String>, Vec<String>)>,
	/// Entries that could not be applied, by where they are.
	unapplied: Vec<(String, Json)>,
}

impl Blocks {
	fn add(&mut self, path: &[String], line: String) {
		match self.blocks.iter_mut().find(|(headers, _)| headers == path) {
			Some((_, lines)) if lines.contains(&line) => {}
			Some((_, lines)) => lines.push(line),
			None => self.blocks.push((path.to_vec(), vec![line])),
		}
	}

	/// Adds a block and its nested blocks; a string value is a declaration and an empty object an `@` statement.
	fn walk(&mut self, path: &[String], value: &Json) {
		if !path.iter().all(|header| safe(header) && !header.contains(';')) {
			self.unapplied.push((path.join(" "), value.clone()));
			return;
		}
		let mut nested = Vec::new();
		for (key, child) in value.entries() {
			match child {
				_ if !safe(key) => self.unapplied.push((key.clone(), child.clone())),
				Json::Text(_) | Json::Number(_) => {
					let value = child.scalar().unwrap_or_default().trim();
					let line = format!("{key}: {value}");
					if is_property(key) && !value.is_empty() && safe(&line) {
						self.add(path, line);
					} else {
						self.unapplied.push((key.clone(), child.clone()));
					}
				}
				Json::Object(entries) if entries.is_empty() && key.starts_with('@') => self.add(path, key.clone()),
				Json::Object(_) => nested.push((key, child)),
				_ => self.unapplied.push((key.clone(), child.clone())),
			}
		}
		for (key, child) in nested {
			let mut inner = path.to_vec();
			inner.push(key.clone());
			self.walk(&inner, child);
		}
	}

	/// The item's `css`, as the registry format describes it: `@import` and `@plugin` with an empty body are
	/// top-level statements, `@keyframes` go into `@theme inline` on Tailwind v4, and other keys are blocks.
	fn css(&mut self, css: &Json, v4: bool) {
		for (key, value) in css.entries() {
			if key.starts_with('@') && value.is_empty_object() {
				if safe(key) {
					self.add(&[], statement(key));
				} else {
					self.unapplied.push((key.clone(), value.clone()));
				}
			} else if matches!(value, Json::Object(entries) if !entries.is_empty()) {
				let path = if v4 && key.starts_with("@keyframes") {
					vec![THEME.to_owned(), key.clone()]
				} else {
					vec![key.clone()]
				};
				self.walk(&path, value);
			} else {
				self.unapplied.push((key.clone(), value.clone()));
			}
		}
	}

	/// `[[patches]]` tables for the blocks.
	fn patches(&self, file: &str) -> String {
		let mut patches = String::new();
		for (headers, lines) in &self.blocks {
			let _ = write!(patches, "\n[[patches]]\nkind = \"css_block\"\nfile = {}\n", quote(file));
			if !headers.is_empty() {
				let _ = writeln!(patches, "block = [{}]", list(headers));
			}
			let _ = writeln!(patches, "declarations = [{}]", list(lines));
		}
		patches
	}
}

/// `@plugin name` with the name quoted, as Tailwind expects; other statements as written.
fn statement(key: &str) -> String {
	match key.strip_prefix("@plugin ") {
		Some(name) if !name.trim().starts_with(['"', '\'']) => format!("@plugin \"{}\"", name.trim()),
		_ => key.trim().to_owned(),
	}
}

/// The patches and steps for an item's `cssVars`, `css` and `tailwind` in the project at `root`, whose stylesheet is
/// `sheet` and which uses `tailwind`.
pub(super) fn convert(
	item: &str,
	parts: &Parts<'_>,
	sheet: Option<&str>,
	tailwind: Option<&Tailwind>,
) -> (Style, bool) {
	let mut style = Style::default();
	let v4 = tailwind == Some(&Tailwind::V4);
	let v3 = matches!(tailwind, Some(Tailwind::V3(_)));
	let mut blocks = Blocks::default();
	let (mut vars, theme_unapplied) = css_vars(parts.css_vars, v3);
	if let Some(css) = parts.css {
		blocks.css(css, v4);
	}
	let mut config_unapplied = Vec::new();
	if let Some(config) = parts.tailwind {
		if tailwind == Some(&Tailwind::V4) {
			tailwind_v4(config, &mut vars[2].1, &mut blocks, &mut config_unapplied);
		} else {
			style.steps.push(config_step(item, config, tailwind));
		}
	}
	for (selector, set) in &mut vars {
		set.retain(|name, value| {
			let fits = is_name(name) && is_var_value(value);
			if !fits {
				blocks
					.unapplied
					.push((format!("{selector} --{name}"), Json::Text(value.clone())));
			}
			fits
		});
	}
	let has_css = vars.iter().any(|(_, set)| !set.is_empty()) || !blocks.blocks.is_empty();
	match sheet {
		Some(sheet) => {
			for (selector, values) in &vars {
				if !values.is_empty() {
					style.patches.push_str(&css_vars_patch(sheet, selector, values));
				}
			}
			style.patches.push_str(&blocks.patches(sheet));
		}
		None if has_css => {
			let css = css_text(&vars, &blocks.blocks);
			style.steps.push(Step::new(
				"stylesheet",
				format!(
					"cuilo found no stylesheet for the CSS of `{item}`: set `registry.css` in cuilo.json to the project's stylesheet and update the pack, or add it yourself: ``{css}``"
				),
				format!(
					"cuilo no encontró una hoja de estilos para el CSS de `{item}`: define `registry.css` en cuilo.json con la hoja de estilos del proyecto y actualiza el pack, o agrégalo tú: ``{css}``"
				),
			));
		}
		None => {}
	}
	if !theme_unapplied.is_empty() {
		let css = css_text(&[(THEME, theme_unapplied)], &[]);
		style.steps.push(Step::new(
			"theme-variables",
			format!(
				"Add the theme variables of `{item}` to your Tailwind config yourself; they are Tailwind v4 `@theme` variables: ``{css}``"
			),
			format!(
				"Agrega tú las variables de tema de `{item}` a tu configuración de Tailwind; son variables `@theme` de Tailwind v4: ``{css}``"
			),
		));
	}
	if !blocks.unapplied.is_empty() {
		let json = Json::Object(blocks.unapplied.clone());
		style.steps.push(Step::new(
			"css",
			format!("cuilo could not apply this CSS of `{item}`; add it yourself if you need it: ``{json}``"),
			format!("cuilo no pudo aplicar este CSS de `{item}`; agrégalo tú si lo necesitas: ``{json}``"),
		));
	}
	if !config_unapplied.is_empty() {
		let json = Json::Object(config_unapplied);
		style.steps.push(Step::new(
			"tailwind-settings",
			format!("Add these Tailwind settings of `{item}` yourself; they have no `@theme` form cuilo applies: ``{json}``"),
			format!(
				"Agrega tú estos ajustes de Tailwind de `{item}`; no tienen una forma `@theme` que cuilo aplique: ``{json}``"
			),
		));
	}
	(style, sheet.is_some() && has_css)
}

/// An item's `cssVars` by block, and on Tailwind v3 its `theme` variables apart, as v3 has no `@theme`.
fn css_vars(css_vars: Option<&serde_json::Value>, v3: bool) -> (Vars, BTreeMap<String, String>) {
	let mut vars: Vars = [
		(":root", BTreeMap::new()),
		(".dark", BTreeMap::new()),
		(THEME, BTreeMap::new()),
	];
	let mut theme_unapplied = BTreeMap::new();
	let Some(css_vars) = css_vars else {
		return (vars, theme_unapplied);
	};
	for (group, (_, set)) in ["light", "dark", "theme"].into_iter().zip(&mut vars) {
		let Some(values) = css_vars.get(group).and_then(serde_json::Value::as_object) else {
			continue;
		};
		for (name, value) in values {
			let Some(value) = value.as_str() else {
				continue;
			};
			let name = name.trim_start_matches("--").to_owned();
			if group == "theme" && v3 {
				theme_unapplied.insert(name, value.to_owned());
			} else {
				set.insert(name, value.to_owned());
			}
		}
	}
	(vars, theme_unapplied)
}

/// The step for Tailwind config cuilo leaves to the user: on Tailwind v3, or when the project has no Tailwind.
fn config_step(item: &str, config: &Json, tailwind: Option<&Tailwind>) -> Step {
	let Some(Tailwind::V3(file)) = tailwind else {
		return Step::new(
			"tailwind-config",
			format!("`{item}` comes with Tailwind config, but the project doesn't use Tailwind: ``{config}``"),
			format!("`{item}` trae configuración de Tailwind, pero el proyecto no usa Tailwind: ``{config}``"),
		);
	};
	Step::new(
		"tailwind-config",
		format!(
			"Merge the Tailwind config of `{item}` into {} yourself; cuilo doesn't edit JavaScript config: ``{config}``",
			file
				.as_ref()
				.map_or_else(|| "your Tailwind config".to_owned(), |file| format!("`{file}`"))
		),
		format!(
			"Combina tú la configuración de Tailwind de `{item}` en {}; cuilo no edita configuración en JavaScript: ``{config}``",
			file
				.as_ref()
				.map_or_else(|| "tu configuración de Tailwind".to_owned(), |file| format!("`{file}`"))
		),
	)
}

/// CSS variables by block, in the order they are written.
type Vars = [(&'static str, BTreeMap<String, String>); 3];

/// The style fields of one item.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Parts<'a> {
	/// `cssVars`.
	pub css_vars: Option<&'a serde_json::Value>,
	/// `css`.
	pub css: Option<&'a Json>,
	/// `tailwind.config`.
	pub tailwind: Option<&'a Json>,
}

/// Maps a Tailwind v3 config to v4's CSS: `theme.extend` keys to `@theme inline` variables and `@keyframes`, and
/// `plugins` to `@plugin`; `content` is left out, as v4 finds sources itself. The rest goes to `unapplied`.
fn tailwind_v4(
	config: &Json,
	theme: &mut BTreeMap<String, String>,
	blocks: &mut Blocks,
	unapplied: &mut Vec<(String, Json)>,
) {
	for (key, value) in config.entries() {
		match key.as_str() {
			"content" => {}
			"plugins" => {
				let Json::List(plugins) = value else {
					unapplied.push((key.clone(), value.clone()));
					continue;
				};
				let mut left = Vec::new();
				for plugin in plugins {
					match plugin.scalar().and_then(plugin_name) {
						Some(name) => blocks.add(&[], format!("@plugin \"{name}\"")),
						None => left.push(plugin.clone()),
					}
				}
				if !left.is_empty() {
					unapplied.push((key.clone(), Json::List(left)));
				}
			}
			"theme" => {
				for (section, values) in value.entries() {
					if section == "extend" {
						extend(values, theme, blocks, unapplied);
					} else {
						unapplied.push((format!("theme.{section}"), values.clone()));
					}
				}
			}
			_ => unapplied.push((key.clone(), value.clone())),
		}
	}
}

/// Maps `theme.extend`.
fn extend(
	extend: &Json,
	theme: &mut BTreeMap<String, String>,
	blocks: &mut Blocks,
	unapplied: &mut Vec<(String, Json)>,
) {
	for (key, values) in extend.entries() {
		if key == "keyframes" {
			for (name, steps) in values.entries() {
				let path = [THEME.to_owned(), format!("@keyframes {name}")];
				if is_name(name) {
					blocks.walk(&path, steps);
				} else {
					unapplied.push((format!("theme.extend.keyframes.{name}"), steps.clone()));
				}
			}
			continue;
		}
		let Some((_, namespace)) = NAMESPACES.iter().find(|(config, _)| config == key) else {
			unapplied.push((format!("theme.extend.{key}"), values.clone()));
			continue;
		};
		for (name, value) in values.entries() {
			let mapped = theme_vars(namespace, name, value);
			match mapped.filter(|vars| vars.iter().all(|(name, value)| is_name(name) && is_var_value(value))) {
				Some(vars) => {
					for (name, value) in vars {
						theme.entry(name).or_insert(value);
					}
				}
				None => unapplied.push((format!("theme.extend.{key}.{name}"), value.clone())),
			}
		}
	}
}

/// The v4 theme variables, without `--`, for one entry of a `theme.extend` namespace; `None` when it has no
/// well-defined form.
fn theme_vars(namespace: &str, name: &str, value: &Json) -> Option<Vec<(String, String)>> {
	let base = format!("{namespace}-{name}");
	match (namespace, value) {
		(_, Json::Text(_) | Json::Number(_)) if name != "DEFAULT" => {
			Some(vec![(base, value.scalar().unwrap_or_default().to_owned())])
		}
		("color", Json::Object(shades)) => {
			let mut vars = Vec::new();
			for (shade, color) in shades {
				let name = if shade == "DEFAULT" {
					name.to_owned()
				} else {
					format!("{name}-{shade}")
				};
				vars.extend(theme_vars(namespace, &name, color)?);
			}
			Some(vars)
		}
		("font", Json::List(fonts)) => {
			let fonts: Option<Vec<&str>> = fonts.iter().map(Json::scalar).collect();
			Some(vec![(base, fonts?.join(", "))])
		}
		("text", Json::List(parts)) => {
			let (size, rest) = parts.split_first()?;
			let mut vars = vec![(base.clone(), size.scalar()?.to_owned())];
			match rest {
				[] => {}
				[Json::Text(line_height)] => vars.push((format!("{base}--line-height"), line_height.clone())),
				[options @ Json::Object(_)] => {
					for (option, suffix) in [
						("lineHeight", "line-height"),
						("letterSpacing", "letter-spacing"),
						("fontWeight", "font-weight"),
					] {
						if let Some(value) = options.get(option) {
							vars.push((format!("{base}--{suffix}"), value.scalar()?.to_owned()));
						}
					}
					if options.entries().len() > vars.len() - 1 {
						return None;
					}
				}
				_ => return None,
			}
			Some(vars)
		}
		_ => None,
	}
}

/// The package a Tailwind v3 plugin entry loads, for `require("x")` or a bare name.
fn plugin_name(entry: &str) -> Option<&str> {
	let entry = entry.trim();
	let name = entry
		.strip_prefix("require(")
		.and_then(|rest| rest.strip_suffix(')'))
		.map_or(entry, str::trim);
	let name = name.trim_matches(|c| c == '"' || c == '\'');
	let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "@/._-".contains(c));
	valid.then_some(name)
}

/// One `css_vars` patch.
fn css_vars_patch(file: &str, selector: &str, vars: &BTreeMap<String, String>) -> String {
	let entries: Vec<String> = vars
		.iter()
		.map(|(name, value)| format!("{} = {}", quote(name), quote(value)))
		.collect();
	format!(
		"\n[[patches]]\nkind = \"css_vars\"\nfile = {}\nselector = {}\nvars = {{ {} }}\n",
		quote(file),
		quote(selector),
		entries.join(", ")
	)
}

/// Variables and blocks as compact CSS, for a step the user follows by hand.
fn css_text(vars: &[(&str, BTreeMap<String, String>)], blocks: &[(Vec<String>, Vec<String>)]) -> String {
	let mut parts = Vec::new();
	for (selector, values) in vars.iter().filter(|(_, values)| !values.is_empty()) {
		let declarations: Vec<String> = values
			.iter()
			.map(|(name, value)| format!("--{name}: {value};"))
			.collect();
		parts.push(format!("{selector} {{ {} }}", declarations.join(" ")));
	}
	for (headers, lines) in blocks {
		let body: Vec<String> = lines.iter().map(|line| format!("{line};")).collect();
		let mut text = body.join(" ");
		for header in headers.iter().rev() {
			text = format!("{header} {{ {text} }}");
		}
		parts.push(text);
	}
	parts.join(" ")
}

/// Quoted TOML strings, comma separated.
fn list(items: &[String]) -> String {
	items.iter().map(|item| quote(item)).collect::<Vec<_>>().join(", ")
}

/// Whether `text` stays one CSS header, declaration or statement: no braces, line breaks or comments, and no `;`
/// outside quotes and parentheses.
fn safe(text: &str) -> bool {
	if text.trim().is_empty() || text.contains(['{', '}', '\n', '\r']) || text.contains("/*") || text.contains("*/") {
		return false;
	}
	let mut quote = None;
	let mut depth = 0_usize;
	for c in text.chars() {
		match (quote, c) {
			(Some(open), c) if c == open => quote = None,
			(None, '"' | '\'') => quote = Some(c),
			(None, '(') => depth += 1,
			(None, ')') => depth = depth.saturating_sub(1),
			(None, ';') if depth == 0 => return false,
			_ => {}
		}
	}
	quote.is_none() && depth == 0
}

/// Whether `name` is a CSS property as `css_block` patches take it, e.g. `font-size` or `--radius`.
fn is_property(name: &str) -> bool {
	name
		.trim_start_matches('-')
		.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
		&& name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Whether `value` fits in a `css_vars` patch, which takes no braces, `;`, line breaks or comments.
fn is_var_value(value: &str) -> bool {
	!value.trim().is_empty()
		&& !value.contains(['{', '}', ';', '\n', '\r'])
		&& !value.contains("/*")
		&& !value.contains("*/")
}

/// Whether `name` is usable in a custom property or keyframes name.
fn is_name(name: &str) -> bool {
	!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
	use super::*;

	fn json(text: &str) -> Json {
		serde_json::from_str(text).unwrap()
	}

	#[test]
	fn json_should_keep_the_order_of_keys() {
		let value = json(r#"{"b": 1, "a": [true, null, "x"], "c": {}}"#);

		assert_eq!(value.to_string(), r#"{"b":1,"a":[true,null,"x"],"c":{}}"#);
	}

	#[test]
	fn css_should_become_blocks_in_order() {
		let mut blocks = Blocks::default();

		blocks.css(
			&json(
				r#"{
					"@import \"tw-animate-css\"": {},
					"@plugin foo": {},
					"@layer base": { "h1": { "font-size": "var(--text-2xl)", "@apply font-bold": {} }, "h2": { "font-size": "var(--text-xl)" } },
					"@keyframes wiggle": { "0%, 100%": { "transform": "rotate(-3deg)" } },
					"@utility tab-4": { "tab-size": 4, "&::after": { "content": "''" } },
					"body": { "color": ["red"] }
				}"#,
			),
			true,
		);

		assert_eq!(
			blocks.blocks,
			[
				(
					vec![],
					vec!["@import \"tw-animate-css\"".to_owned(), "@plugin \"foo\"".to_owned()]
				),
				(
					vec!["@layer base".to_owned(), "h1".to_owned()],
					vec!["font-size: var(--text-2xl)".to_owned(), "@apply font-bold".to_owned()]
				),
				(
					vec!["@layer base".to_owned(), "h2".to_owned()],
					vec!["font-size: var(--text-xl)".to_owned()]
				),
				(
					vec![THEME.to_owned(), "@keyframes wiggle".to_owned(), "0%, 100%".to_owned()],
					vec!["transform: rotate(-3deg)".to_owned()]
				),
				(vec!["@utility tab-4".to_owned()], vec!["tab-size: 4".to_owned()]),
				(
					vec!["@utility tab-4".to_owned(), "&::after".to_owned()],
					vec!["content: ''".to_owned()]
				),
			]
		);
		assert_eq!(blocks.unapplied, [("color".to_owned(), json(r#"["red"]"#))]);
	}

	#[test]
	fn css_should_set_aside_entries_the_patches_would_refuse() {
		let mut blocks = Blocks::default();

		blocks.css(
			&json(
				r#"{"h1": {"color": "red; } body { color: blue", "&:hover": "x", "margin": " "}, "h2 { x": {"color": "red"}, "[data-x=\";\"]": {"color": "red"}}"#,
			),
			false,
		);

		assert!(blocks.blocks.is_empty(), "{:?}", blocks.blocks);
		assert_eq!(blocks.unapplied.len(), 5);
	}

	#[test]
	fn convert_should_set_aside_variables_the_patches_would_refuse() {
		let css_vars = serde_json::json!({"light": {"ok": "1", "bad name": "1", "semi": "a;b"}});
		let parts = Parts {
			css_vars: Some(&css_vars),
			..Parts::default()
		};

		let (style, styled) = convert("x", &parts, Some("app.css"), Some(&Tailwind::V4));

		assert!(styled);
		assert!(style.patches.contains("vars = { \"ok\" = \"1\" }"), "{}", style.patches);
		assert_eq!(style.steps.len(), 1);
		assert!(style.steps[0].en.contains(":root --bad name"), "{}", style.steps[0].en);
	}

	#[test]
	fn tailwind_v4_should_map_theme_extend_keyframes_and_plugins() {
		let mut theme = BTreeMap::new();
		let mut blocks = Blocks::default();
		let mut unapplied = Vec::new();

		tailwind_v4(
			&json(
				r#"{
					"content": ["./src/**/*.tsx"],
					"darkMode": ["class"],
					"plugins": ["require(\"@tailwindcss/typography\")", "require('x')({ y: 1 })"],
					"theme": {
						"colors": { "brand": "red" },
						"extend": {
							"colors": { "sidebar": { "DEFAULT": "var(--sidebar)", "border": "var(--sidebar-border)" } },
							"fontFamily": { "display": ["Inter", "sans-serif"] },
							"fontSize": { "huge": ["4rem", { "lineHeight": "1" }] },
							"animation": { "wiggle": "wiggle 1s ease-in-out infinite" },
							"keyframes": { "wiggle": { "0%, 100%": { "transform": "rotate(-3deg)" } } },
							"borderRadius": { "DEFAULT": "1rem" },
							"gridTemplateColumns": { "13": "repeat(13, 1fr)" }
						}
					}
				}"#,
			),
			&mut theme,
			&mut blocks,
			&mut unapplied,
		);

		assert_eq!(
			theme,
			BTreeMap::from(
				[
					("animate-wiggle", "wiggle 1s ease-in-out infinite"),
					("color-sidebar", "var(--sidebar)"),
					("color-sidebar-border", "var(--sidebar-border)"),
					("font-display", "Inter, sans-serif"),
					("text-huge", "4rem"),
					("text-huge--line-height", "1"),
				]
				.map(|(name, value)| (name.to_owned(), value.to_owned()))
			)
		);
		assert_eq!(
			blocks.blocks,
			[
				(vec![], vec!["@plugin \"@tailwindcss/typography\"".to_owned()]),
				(
					vec![THEME.to_owned(), "@keyframes wiggle".to_owned(), "0%, 100%".to_owned()],
					vec!["transform: rotate(-3deg)".to_owned()]
				),
			]
		);
		let left: Vec<&str> = unapplied.iter().map(|(key, _)| key.as_str()).collect();
		assert_eq!(
			left,
			[
				"darkMode",
				"plugins",
				"theme.colors",
				"theme.extend.borderRadius.DEFAULT",
				"theme.extend.gridTemplateColumns"
			]
		);
	}

	#[test]
	fn stylesheet_should_prefer_the_config_then_components_json_then_the_tailwind_entry() {
		let dir = tempfile::tempdir().unwrap();
		std::fs::create_dir_all(dir.path().join("src/app")).unwrap();
		std::fs::create_dir_all(dir.path().join("node_modules/x")).unwrap();
		std::fs::write(dir.path().join("node_modules/x/a.css"), "@import \"tailwindcss\";").unwrap();
		std::fs::write(dir.path().join("src/reset.css"), "* {}").unwrap();
		std::fs::write(dir.path().join("src/app/globals.css"), "@import 'tailwindcss';").unwrap();

		let found = stylesheet(dir.path(), &RegistryConfig::default());
		assert_eq!(found.as_deref(), Some("src/app/globals.css"));
		assert_eq!(tailwind(dir.path(), found.as_deref()), Some(Tailwind::V4));

		std::fs::write(
			dir.path().join("components.json"),
			r#"{"tailwind": {"css": "./src/reset.css", "config": "tailwind.config.js"}}"#,
		)
		.unwrap();
		assert_eq!(
			stylesheet(dir.path(), &RegistryConfig::default()).as_deref(),
			Some("src/reset.css")
		);

		let configured = RegistryConfig {
			css: Some(RelPath::new("src/missing.css").unwrap()),
			..RegistryConfig::default()
		};
		assert_eq!(stylesheet(dir.path(), &configured), None);
	}

	#[test]
	fn tailwind_should_fall_back_to_the_declared_version_and_config_file() {
		let dir = tempfile::tempdir().unwrap();
		assert_eq!(tailwind(dir.path(), None), None);

		std::fs::write(dir.path().join("tailwind.config.ts"), "export default {}").unwrap();
		assert_eq!(
			tailwind(dir.path(), None),
			Some(Tailwind::V3(Some("tailwind.config.ts".to_owned())))
		);

		std::fs::write(
			dir.path().join("package.json"),
			r#"{"devDependencies": {"tailwindcss": "^4.1.0"}}"#,
		)
		.unwrap();
		assert_eq!(tailwind(dir.path(), None), Some(Tailwind::V4));

		std::fs::write(dir.path().join("app.css"), "@tailwind base;").unwrap();
		assert_eq!(
			tailwind(dir.path(), Some("app.css")),
			Some(Tailwind::V3(Some("tailwind.config.ts".to_owned())))
		);
	}
}
