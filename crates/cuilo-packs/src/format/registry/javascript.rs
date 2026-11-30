//! Registry items' TypeScript as JavaScript for a JavaScript-only project: each `.ts`, `.tsx`, `.mts` and `.cts`
//! file is converted by the project's [`StripTypes`](cuilo_core::strip::StripTypes) and renamed `.js`, `.jsx`, `.mjs` or `.cjs`, and imports
//! that name the old files name the new ones. Declaration files stay as they are.

use std::collections::BTreeMap;
use std::path::Path;

use cuilo_core::strip::{Refusal, StripError, rename_imports};

use super::{Project, Step};
use crate::SourceError;

/// TypeScript extensions and the JavaScript ones their files take.
const EXTENSIONS: [(&str, &str); 4] = [(".tsx", ".jsx"), (".mts", ".mjs"), (".cts", ".cjs"), (".ts", ".js")];
/// Extensions of TypeScript declaration files, which hold only types.
const DECLARATIONS: [&str; 3] = [".d.ts", ".d.mts", ".d.cts"];
/// Extensions of the files whose imports are renamed.
const CODE: [&str; 4] = [".js", ".jsx", ".mjs", ".cjs"];

/// A file an item places in the project.
#[derive(Debug)]
pub(super) struct Placed {
	/// The index of its item.
	pub item: usize,
	/// Its path in the item.
	pub path: String,
	/// Where it goes in the project.
	pub target: String,
	/// Its text.
	pub content: String,
}

/// Converts the TypeScript files of `placed`, from the items named `items`, to JavaScript for `project`, which is
/// JavaScript only for `reason`; returns the step that lists each item's converted files.
pub(super) fn convert(
	placed: &mut [Placed],
	items: &[&str],
	project: &Project,
	reason: &str,
) -> Result<Vec<(usize, Step)>, SourceError> {
	let typescript: Vec<(usize, String)> = placed
		.iter()
		.enumerate()
		.filter_map(|(index, file)| Some((index, javascript_name(&file.target)?)))
		.collect();
	if typescript.is_empty() {
		return Ok(Vec::new());
	}
	let sources: Vec<&str> = typescript
		.iter()
		.map(|(index, _)| placed[*index].content.as_str())
		.collect();
	let converted = project.strip.strip(&sources).map_err(|error| {
		let file = match &error {
			StripError::Refused { file, .. } => typescript.get(*file),
			_ => typescript.first(),
		};
		let file = file.map_or(&placed[0], |(index, _)| &placed[*index]);
		refused(&error, items[file.item], file, reason)
	})?;
	let mut renamed = BTreeMap::new();
	for ((index, target), javascript) in typescript.into_iter().zip(converted.files) {
		let file = &mut placed[index];
		renamed.insert(std::mem::replace(&mut file.target, target), file.target.clone());
		file.content = javascript;
	}
	let mut seen = BTreeMap::new();
	for file in placed.iter() {
		if let Some(other) = seen.insert((file.item, file.target.as_str()), file.path.as_str())
			&& renamed.values().any(|target| *target == file.target)
		{
			return Err(SourceError::Registry(format!(
				"`{}`: its files `{other}` and `{}` would both be `{}` in JavaScript",
				items[file.item], file.path, file.target
			)));
		}
	}
	for file in placed.iter_mut() {
		if CODE.iter().any(|extension| file.target.ends_with(extension)) {
			file.content = rename_imports(&file.content, |specifier| {
				renamed_specifier(specifier, &file.target, &renamed, project)
			});
		}
	}
	let mut by_item: BTreeMap<usize, Vec<String>> = BTreeMap::new();
	for file in placed
		.iter()
		.filter(|file| renamed.values().any(|target| *target == file.target))
	{
		by_item.entry(file.item).or_default().push(format!("`{}`", file.target));
	}
	let runtime = converted.runtime;
	Ok(by_item
		.into_iter()
		.map(|(item, files)| {
			let (name, files) = (items[item], files.join(", "));
			let step = Step::new(
				"javascript",
				format!("Check the JavaScript that cuilo converted from the TypeScript of `{name}` with {runtime}'s type stripping: {files}."),
				format!("Revisa el JavaScript que cuilo convirtió del TypeScript de `{name}` con la eliminación de tipos de {runtime}: {files}."),
			);
			(item, step)
		})
		.collect())
}

/// The JavaScript name of the TypeScript file at `path`, e.g. `card.jsx` for `card.tsx`; `None` for other files
/// and declaration files.
fn javascript_name(path: &str) -> Option<String> {
	if DECLARATIONS.iter().any(|extension| path.ends_with(extension)) {
		return None;
	}
	EXTENSIONS.iter().find_map(|(typescript, javascript)| {
		path
			.strip_suffix(typescript)
			.filter(|stem| !stem.is_empty() && !stem.ends_with('/'))
			.map(|stem| format!("{stem}{javascript}"))
	})
}

/// What `specifier`, in the file at `from`, becomes: a project file named with a TypeScript extension takes the
/// JavaScript one, and a relative `.js` import of a converted `.tsx` file names its `.jsx`.
fn renamed_specifier(
	specifier: &str,
	from: &str,
	renamed: &BTreeMap<String, String>,
	project: &Project,
) -> Option<String> {
	if !project.is_local(specifier) {
		return None;
	}
	if let Some(javascript) = javascript_name(specifier) {
		return Some(javascript);
	}
	let stem = specifier
		.strip_suffix(".js")
		.filter(|_| specifier.starts_with("./") || specifier.starts_with("../"))?;
	let folder = from.rsplit_once('/').map_or("", |(folder, _)| folder);
	let tsx = format!("{}.tsx", resolve(folder, stem)?);
	renamed.contains_key(&tsx).then(|| format!("{stem}.jsx"))
}

/// The project path that the relative `specifier` names from `folder`; `None` when it leaves the project.
fn resolve(folder: &str, specifier: &str) -> Option<String> {
	let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
	for part in specifier.split('/') {
		match part {
			"" | "." => {}
			".." => {
				parts.pop()?;
			}
			part => parts.push(part),
		}
	}
	Some(parts.join("/"))
}

/// The refusal for `file` of `item` when its TypeScript could not be converted.
fn refused(error: &StripError, item: &str, file: &Placed, reason: &str) -> SourceError {
	let why = match error {
		StripError::NoRuntime(attempts) => {
			let tried: Vec<String> = attempts.iter().map(ToString::to_string).collect();
			format!(
				"cuilo converts TypeScript to JavaScript with the type stripping of Node 22.13 or later or Deno 2.8.2 or later, and found none to use: {}. Install one of them, or add TypeScript to the project",
				tried.join("; ")
			)
		}
		StripError::Refused {
			runtime,
			reason: Refusal::Syntax(message),
			..
		} if Path::new(&file.target)
			.extension()
			.is_some_and(|extension| extension.eq_ignore_ascii_case("tsx")) =>
		{
			format!(
				"{runtime}'s type stripping can't convert it: it has JSX, and the type stripping of Node and Deno reads TypeScript without JSX ({message}). cuilo doesn't convert TSX with JSX yet; add TypeScript to the project"
			)
		}
		StripError::Refused {
			runtime,
			reason: Refusal::Unsupported(message),
			..
		} => format!(
			"{runtime}'s type stripping can't convert it: it uses TypeScript that needs compiling, such as `enum`, `namespace` or parameter properties ({message}). Add TypeScript to the project"
		),
		StripError::Refused { runtime, reason, .. } => {
			format!("{runtime}'s type stripping can't read it: {reason}. Add TypeScript to the project")
		}
		other => format!("{other}. Add TypeScript to the project"),
	};
	SourceError::Registry(format!(
		"`{item}` needs TypeScript: its file `{}` is TypeScript, and this project is JavaScript only, as {reason}. {why} to use this item",
		file.path
	))
}
