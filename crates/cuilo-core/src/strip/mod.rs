//! TypeScript to JavaScript with the type stripping built into the user's own JavaScript runtimes: `node:module`'s
//! `stripTypeScriptTypes`, in Node 22.13 or later, Deno 2.8.2 or later, and Bun once it has it.
//!
//! The runtime runs a fixed script from a throwaway folder outside the project, with a minimal environment, and
//! reads the sources on stdin; it never runs them. It blanks out the types byte for byte, and refuses TypeScript
//! that needs compiling, such as `enum` and `namespace`, and JSX. cuilo then removes the blanks, the lines and
//! commas they leave, and the imports only types used.

mod tidy;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fmt};

use serde::Deserialize;

use crate::imports;
use crate::process::{self, Scratch};

const TIMEOUT: Duration = Duration::from_secs(60);
/// What the runtime runs.
const SCRIPT: &str = include_str!("strip.mjs");
/// The exit code of [`SCRIPT`] in a runtime without type stripping.
const NO_STRIPPING: i32 = 3;
/// The longest message kept from a runtime, in characters.
const MAX_MESSAGE: usize = 240;

/// A JavaScript runtime with built-in type stripping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Runtime {
	/// Node.js, 22.13 or later.
	Node,
	/// Deno, 2.8.2 or later.
	Deno,
	/// Bun, whose releases so far lack it.
	Bun,
}

impl Runtime {
	/// Every runtime, in the order they are tried after the project's own.
	pub const ALL: [Self; 3] = [Self::Node, Self::Deno, Self::Bun];

	/// The runtime a `runtime` fact names, e.g. `deno`.
	#[must_use]
	pub fn from_fact(value: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|runtime| runtime.program() == value)
	}

	/// The program, e.g. `node`.
	#[must_use]
	pub fn program(self) -> &'static str {
		match self {
			Self::Node => "node",
			Self::Deno => "deno",
			Self::Bun => "bun",
		}
	}

	/// Its name, e.g. `Node`.
	#[must_use]
	pub fn label(self) -> &'static str {
		match self {
			Self::Node => "Node",
			Self::Deno => "Deno",
			Self::Bun => "Bun",
		}
	}

	/// The runtimes to try: `preferred` first, then the others in [`Self::ALL`] order.
	#[must_use]
	pub fn order(preferred: Option<Self>) -> Vec<Self> {
		preferred
			.into_iter()
			.chain(Self::ALL.into_iter().filter(|runtime| Some(*runtime) != preferred))
			.collect()
	}

	/// The arguments that run `script` with no project config, lockfile, permissions or package installs.
	fn args(self, script: &Path) -> Vec<OsString> {
		let flags: &[&str] = match self {
			Self::Node => &[],
			Self::Deno => &["run", "--quiet", "--no-config", "--no-lock", "--no-prompt"],
			Self::Bun => &["--no-install"],
		};
		flags
			.iter()
			.map(OsString::from)
			.chain([script.as_os_str().to_owned()])
			.collect()
	}
}

impl fmt::Display for Runtime {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(self.label())
	}
}

/// TypeScript sources converted to JavaScript, in the order given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Converted {
	/// The runtime whose type stripping converted them.
	pub runtime: Runtime,
	/// The JavaScript of each source.
	pub files: Vec<String>,
}

/// Why a runtime could not strip types.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unavailable {
	/// It is not installed, outside the project.
	Missing,
	/// This version has no type stripping.
	NoStripping {
		/// Its version, e.g. `20.11.0`.
		version: String,
	},
	/// It did not run to the end, or answered something unexpected.
	Failed(String),
}

/// A runtime that was tried, and why it could not strip types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
	/// The runtime.
	pub runtime: Runtime,
	/// Why not.
	pub reason: Unavailable,
}

impl fmt::Display for Attempt {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match &self.reason {
			Unavailable::Missing => write!(f, "`{}` is not installed", self.runtime.program()),
			Unavailable::NoStripping { version } => write!(f, "{} {version} has no type stripping", self.runtime),
			Unavailable::Failed(message) => write!(f, "{} failed: {message}", self.runtime),
		}
	}
}

/// Why a runtime refused a source.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
	/// It uses TypeScript that needs compiling, such as `enum`, `namespace` or parameter properties.
	Unsupported(String),
	/// The runtime could not read it, as with JSX.
	Syntax(String),
}

impl fmt::Display for Refusal {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Unsupported(message) | Self::Syntax(message) => f.write_str(message),
		}
	}
}

/// Why TypeScript was not converted.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StripError {
	/// No runtime could strip types.
	#[error("found no JavaScript runtime with type stripping: {}", list(.0))]
	NoRuntime(Vec<Attempt>),
	/// The runtime refused a source.
	#[error("{runtime}'s type stripping refused source {file}: {reason}")]
	Refused {
		/// The runtime.
		runtime: Runtime,
		/// The index of the source.
		file: usize,
		/// Why.
		reason: Refusal,
	},
}

fn list(attempts: &[Attempt]) -> String {
	attempts.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
}

/// Turns TypeScript into JavaScript; a trait so tests and embedders can supply their own.
pub trait StripTypes: Send + Sync + fmt::Debug {
	/// `sources`, TypeScript, as JavaScript, all converted by one runtime.
	fn strip(&self, sources: &[&str]) -> Result<Converted, StripError>;
}

/// The type stripping of the user's own runtimes, tried in order; the first that has it converts every source.
#[derive(Clone, Debug)]
pub struct Runtimes {
	order: Vec<Runtime>,
	/// Programs inside this folder are skipped.
	outside: Option<PathBuf>,
	/// Where programs are looked up instead of `PATH`.
	path: Option<OsString>,
	/// Where its throwaway folders go instead of the folder the user's tools run in.
	dir: Option<PathBuf>,
}

/// What [`SCRIPT`] answers.
#[derive(Deserialize)]
struct Reply {
	version: String,
	#[serde(default)]
	files: Option<Vec<Stripped>>,
}

/// One source, stripped or refused.
#[derive(Deserialize)]
struct Stripped {
	#[serde(default)]
	code: Option<String>,
	#[serde(default)]
	error: Option<String>,
	#[serde(default)]
	message: Option<String>,
}

impl Runtimes {
	/// The runtimes in [`Runtime::order`] for `preferred`.
	#[must_use]
	pub fn new(preferred: Option<Runtime>) -> Self {
		Self {
			order: Runtime::order(preferred),
			outside: None,
			path: None,
			dir: None,
		}
	}

	/// Skips programs inside `root`, such as those in a project's `node_modules/.bin`, which are the project's code.
	#[must_use]
	pub fn outside(mut self, root: impl Into<PathBuf>) -> Self {
		self.outside = Some(root.into());
		self
	}

	/// Looks programs up in the folders of `path` instead of `PATH`.
	#[must_use]
	pub fn search_path(mut self, path: impl Into<OsString>) -> Self {
		self.path = Some(path.into());
		self
	}

	/// Puts its throwaway folders in `dir` instead of the folder the user's tools run in.
	#[must_use]
	pub fn dir(mut self, dir: impl Into<PathBuf>) -> Self {
		self.dir = Some(dir.into());
		self
	}

	/// The first file for `runtime` in an absolute folder of the search path, outside the project.
	fn locate(&self, runtime: Runtime) -> Option<PathBuf> {
		let path = self.path.clone().or_else(|| env::var_os("PATH"))?;
		let extensions = process::extensions(cfg!(windows), env::var_os("PATHEXT").as_deref());
		let outside = self.outside.as_deref().map(canonical);
		let allowed = |path: &Path| outside.as_ref().is_none_or(|root| !canonical(path).starts_with(root));
		env::split_paths(&path)
			.filter(|dir| dir.is_absolute() && allowed(dir))
			.find_map(|dir| {
				extensions
					.iter()
					.map(|extension| dir.join(format!("{}{extension}", runtime.program())))
					.find(|file| file.is_file())
					.filter(|file| allowed(file))
			})
	}

	/// What `runtime` makes of `input`, the sources as a JSON array.
	fn run(&self, runtime: Runtime, input: &[u8]) -> Result<Vec<Stripped>, Unavailable> {
		let program = self.locate(runtime).ok_or(Unavailable::Missing)?;
		let failed = |message: String| Unavailable::Failed(message);
		let parent = match &self.dir {
			Some(dir) => dir.clone(),
			None => process::tool_dir().map_err(|error| failed(error.to_string()))?,
		};
		let unprepared = |error: std::io::Error| failed(format!("could not prepare a folder to run it in: {error}"));
		let scratch = Scratch::new(&parent, "strip").map_err(unprepared)?;
		let script = scratch.write("strip.mjs", SCRIPT).map_err(unprepared)?;
		let output = process::run_tool(
			&program,
			&runtime.args(&script),
			input.to_vec(),
			TIMEOUT,
			scratch.path(),
		)
		.map_err(|error| {
			if error.not_found() {
				Unavailable::Missing
			} else {
				failed(error.to_string())
			}
		})?;
		let reply = serde_json::from_slice::<Reply>(&output.stdout);
		match (output.status.code(), reply) {
			(Some(0), Ok(Reply { files: Some(files), .. })) => Ok(files),
			(Some(NO_STRIPPING), Ok(reply)) => Err(Unavailable::NoStripping {
				version: short(&reply.version),
			}),
			(Some(0), _) => Err(failed("it answered something unexpected".to_owned())),
			_ => {
				let stderr = String::from_utf8_lossy(&output.stderr);
				Err(failed(match first_line(&stderr) {
					Some(line) => format!("exited with {}: {line}", output.status),
					None => format!("exited with {}", output.status),
				}))
			}
		}
	}
}

impl StripTypes for Runtimes {
	fn strip(&self, sources: &[&str]) -> Result<Converted, StripError> {
		let input = serde_json::to_vec(sources).unwrap_or_default();
		let mut attempts = Vec::new();
		for &runtime in &self.order {
			let reason = match self.run(runtime, &input) {
				Ok(files) if files.len() == sources.len() => match convert(runtime, sources, files) {
					Ok(Some(files)) => return Ok(Converted { runtime, files }),
					Ok(None) => Unavailable::Failed("its output does not line up with the source".to_owned()),
					Err(error) => return Err(error),
				},
				Ok(_) => Unavailable::Failed("it answered for a different number of files".to_owned()),
				Err(reason) => reason,
			};
			attempts.push(Attempt { runtime, reason });
		}
		Err(StripError::NoRuntime(attempts))
	}
}

/// The JavaScript of each source from what `runtime` stripped; `None` when an answer does not line up with its
/// source.
fn convert(runtime: Runtime, sources: &[&str], files: Vec<Stripped>) -> Result<Option<Vec<String>>, StripError> {
	let mut converted = Vec::with_capacity(files.len());
	for (file, (source, stripped)) in sources.iter().zip(files).enumerate() {
		let Some(code) = stripped.code else {
			let message = short(&stripped.message.unwrap_or_default());
			let reason = if stripped.error.as_deref() == Some("ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX") {
				Refusal::Unsupported(message)
			} else {
				Refusal::Syntax(message)
			};
			return Err(StripError::Refused { runtime, file, reason });
		};
		match tidy::javascript(source, &code) {
			Some(javascript) => converted.push(javascript),
			None => return Ok(None),
		}
	}
	Ok(Some(converted))
}

/// `code` with each module specifier of its imports, exports, `import()` and `require()` calls that `rename`
/// gives a new one for replaced; comments, strings and template literals stay as they are.
pub fn rename_imports(code: &str, rename: impl Fn(&str) -> Option<String>) -> String {
	let mut text = String::with_capacity(code.len());
	let mut copied = 0;
	for named in imports::modules(code, true) {
		if let Some(renamed) = rename(&code[named.specifier.clone()]) {
			text.push_str(&code[copied..named.specifier.start]);
			text.push_str(&renamed);
			copied = named.specifier.end;
		}
	}
	text.push_str(&code[copied..]);
	text
}

fn canonical(path: &Path) -> PathBuf {
	path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The first line of `text` that says something, trimmed.
fn first_line(text: &str) -> Option<&str> {
	text.lines().map(str::trim).find(|line| !line.is_empty())
}

/// The first line of a runtime's `message`, without a diagnostic's `x` marker, at most [`MAX_MESSAGE`] characters.
fn short(message: &str) -> String {
	let line = first_line(message).unwrap_or_default();
	let line = line.strip_prefix("x ").unwrap_or(line);
	line.chars().take(MAX_MESSAGE).collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	type TestResult = Result<(), Box<dyn std::error::Error>>;

	/// A TypeScript module with every kind of type syntax that strips, and no JSX.
	const BADGE: &str = r#"import * as React from "react"
import { cva, type VariantProps } from "class-variance-authority"
import type { ClassValue } from "clsx"
import { cn } from "@/lib/utils"

/** What a badge takes. */
export interface BadgeProps extends React.HTMLAttributes<HTMLSpanElement>, VariantProps<typeof badgeVariants> {
	asChild?: boolean
}

type Size = "sm" | "lg"

const sizes = { sm: "h-6", lg: "h-8" } satisfies Record<Size, string>

export const badgeVariants = cva("inline-flex", { variants: { size: sizes } })

export function badgeClass<T extends ClassValue>(size: Size, ...extra: T[]): string {
	const base = badgeVariants({ size }) as string
	return cn(base, ...extra)
}

export function useBadge(initial: Size = "sm") {
	const [size, setSize] = React.useState<Size>(initial)
	return { size, setSize } as const
}
"#;

	const BADGE_JS: &str = r#"import * as React from "react"
import { cva } from "class-variance-authority"
import { cn } from "@/lib/utils"

const sizes = { sm: "h-6", lg: "h-8" }

export const badgeVariants = cva("inline-flex", { variants: { size: sizes } })

export function badgeClass(size, ...extra) {
	const base = badgeVariants({ size })
	return cn(base, ...extra)
}

export function useBadge(initial = "sm") {
	const [size, setSize] = React.useState(initial)
	return { size, setSize }
}
"#;

	/// The user's own runtimes, or `None` with a note when `runtime` is not installed.
	fn installed(runtime: Runtime) -> Option<Runtimes> {
		let runtimes = Runtimes::new(Some(runtime));
		if runtimes.locate(runtime).is_none() {
			eprintln!("skipped: `{}` is not installed", runtime.program());
			return None;
		}
		Some(runtimes)
	}

	#[test]
	fn order_should_put_the_projects_runtime_first() {
		assert_eq!(Runtime::order(None), [Runtime::Node, Runtime::Deno, Runtime::Bun]);
		assert_eq!(
			Runtime::order(Some(Runtime::Bun)),
			[Runtime::Bun, Runtime::Node, Runtime::Deno]
		);
		assert_eq!(
			Runtime::order(Some(Runtime::Deno)),
			[Runtime::Deno, Runtime::Node, Runtime::Bun]
		);
		assert_eq!(Runtime::from_fact("deno"), Some(Runtime::Deno));
		assert_eq!(Runtime::from_fact("workerd"), None);
	}

	#[test]
	fn rename_imports_should_rename_specifiers_and_leave_strings_alone() {
		let code = "import { a } from \"./a.ts\"\nexport * from './b.tsx'\nconst c = await import(\"./c.ts\")\nconst text = \"./d.ts\"\n// import \"./e.ts\"\n";

		let renamed = rename_imports(code, |specifier| {
			specifier
				.strip_suffix(".ts")
				.map(|stem| format!("{stem}.js"))
				.or_else(|| specifier.strip_suffix(".tsx").map(|stem| format!("{stem}.jsx")))
		});

		assert_eq!(
			renamed,
			"import { a } from \"./a.js\"\nexport * from './b.jsx'\nconst c = await import(\"./c.js\")\nconst text = \"./d.ts\"\n// import \"./e.ts\"\n"
		);
	}

	#[test]
	fn strip_should_say_what_each_runtime_lacked_when_none_is_installed() -> TestResult {
		let empty = tempfile::tempdir()?;

		let error = Runtimes::new(None)
			.search_path(empty.path())
			.strip(&["const a: number = 1"])
			.unwrap_err();

		assert_eq!(
			error.to_string(),
			"found no JavaScript runtime with type stripping: `node` is not installed; `deno` is not installed; `bun` is not installed"
		);
		Ok(())
	}

	#[cfg(unix)]
	mod fakes {
		use std::fs;
		use std::io::Write as _;

		use super::*;

		/// A program named `name` in `dir` that reads its input and then runs `body`. A child process writes it, so
		/// this multi-threaded test process never holds it open for writing: on Linux, a process another test forks
		/// meanwhile would keep it busy (`ETXTBSY`).
		fn fake(dir: &Path, name: &str, body: &str) -> TestResult {
			let file = dir.join(name);
			let mut child = std::process::Command::new("/bin/sh")
				.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
				.arg(&file)
				.stdin(std::process::Stdio::piped())
				.spawn()?;
			child
				.stdin
				.take()
				.ok_or("no stdin")?
				.write_all(format!("#!/bin/sh\ncat > /dev/null\n{body}\n").as_bytes())?;
			if child.wait()?.success() {
				Ok(())
			} else {
				Err(format!("could not write {}", file.display()).into())
			}
		}

		const STRIPPED: &str = r#"printf '%s' '{"version":"9.9.9","files":[{"code":"const a         = 1"}]}'"#;

		#[test]
		fn strip_should_take_the_projects_runtime_then_the_next_that_has_type_stripping() -> TestResult {
			let bin = tempfile::tempdir()?;
			let scratch = tempfile::tempdir()?;
			fake(bin.path(), "bun", r#"printf '%s' '{"version":"1.4.4"}'; exit 3"#)?;
			fake(bin.path(), "node", STRIPPED)?;
			fake(bin.path(), "deno", STRIPPED)?;
			let runtimes = |preferred| {
				Runtimes::new(Some(preferred))
					.search_path(bin.path())
					.dir(scratch.path())
			};

			let from_bun = runtimes(Runtime::Bun).strip(&["const a: number = 1"])?;
			let from_deno = runtimes(Runtime::Deno).strip(&["const a: number = 1"])?;

			assert_eq!(
				from_bun,
				Converted {
					runtime: Runtime::Node,
					files: vec!["const a = 1".to_owned()],
				}
			);
			assert_eq!(from_deno.runtime, Runtime::Deno);
			assert_eq!(
				fs::read_dir(scratch.path())?.count(),
				0,
				"a throwaway folder outlived its run"
			);
			Ok(())
		}

		#[test]
		fn strip_should_pass_on_a_runtime_that_fails_and_name_why() -> TestResult {
			let bin = tempfile::tempdir()?;
			let scratch = tempfile::tempdir()?;
			fake(bin.path(), "node", "echo 'node: bad option' >&2; exit 9")?;
			fake(bin.path(), "deno", "printf 'not json'")?;
			fake(bin.path(), "bun", r#"printf '%s' '{"version":"1.4.4"}'; exit 3"#)?;

			let error = Runtimes::new(None)
				.search_path(bin.path())
				.dir(scratch.path())
				.strip(&["const a: number = 1"])
				.unwrap_err();

			assert_eq!(
				error.to_string(),
				"found no JavaScript runtime with type stripping: Node failed: exited with exit status: 9: node: bad option; Deno failed: it answered something unexpected; Bun 1.4.4 has no type stripping"
			);
			Ok(())
		}

		#[test]
		fn strip_should_report_a_refusal_with_its_kind() -> TestResult {
			let bin = tempfile::tempdir()?;
			let scratch = tempfile::tempdir()?;
			fake(
				bin.path(),
				"node",
				r#"printf '%s' '{"version":"26.13.0","files":[{"code":"export {}"},{"error":"ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX","message":"TypeScript enum is not supported in strip-only mode"}]}'"#,
			)?;

			let error = Runtimes::new(None)
				.search_path(bin.path())
				.dir(scratch.path())
				.strip(&["export {}", "enum E { A }"])
				.unwrap_err();

			assert_eq!(
				error,
				StripError::Refused {
					runtime: Runtime::Node,
					file: 1,
					reason: Refusal::Unsupported("TypeScript enum is not supported in strip-only mode".to_owned()),
				}
			);
			Ok(())
		}

		#[test]
		fn strip_should_skip_programs_inside_the_project() -> TestResult {
			let project = tempfile::tempdir()?;
			let bin = project.path().join("node_modules/.bin");
			fs::create_dir_all(&bin)?;
			fake(&bin, "node", STRIPPED)?;
			let linked = tempfile::tempdir()?;
			std::os::unix::fs::symlink(bin.join("node"), linked.path().join("node"))?;
			let user = tempfile::tempdir()?;
			fake(user.path(), "deno", STRIPPED)?;
			fake(user.path(), "node", STRIPPED)?;
			let path = env::join_paths([bin.as_path(), linked.path(), user.path()])?;
			let scratch = tempfile::tempdir()?;

			let converted = Runtimes::new(Some(Runtime::Node))
				.outside(project.path())
				.search_path(path)
				.dir(scratch.path())
				.strip(&["const a: number = 1"])?;

			assert_eq!(converted.runtime, Runtime::Node);
			assert_eq!(
				Runtimes::new(None)
					.outside(project.path())
					.search_path(env::join_paths([bin.as_path(), linked.path()])?)
					.locate(Runtime::Node),
				None,
				"it took the project's `node`"
			);
			Ok(())
		}
	}

	#[test]
	fn node_should_convert_every_kind_of_type_syntax_it_strips() -> TestResult {
		let Some(runtimes) = installed(Runtime::Node) else {
			return Ok(());
		};
		let scratch = tempfile::tempdir()?;

		let converted = runtimes.dir(scratch.path()).strip(&[BADGE])?;

		assert_eq!(converted.runtime, Runtime::Node);
		assert_eq!(converted.files, [BADGE_JS]);
		Ok(())
	}

	#[test]
	fn node_should_convert_the_example_of_the_registry_items_page() -> TestResult {
		let Some(runtimes) = installed(Runtime::Node) else {
			return Ok(());
		};
		let scratch = tempfile::tempdir()?;
		let source = "import { clsx, type ClassValue } from \"clsx\";\n\n/** What `cn` takes. */\ntype Inputs = ClassValue[];\n\n// Joins class names.\nexport function cn(...inputs: Inputs): string {\n\treturn clsx(inputs);\n}\n";

		let converted = runtimes.dir(scratch.path()).strip(&[source])?;

		assert_eq!(
			converted.files,
			[
				"import { clsx } from \"clsx\";\n\n// Joins class names.\nexport function cn(...inputs) {\n\treturn clsx(inputs);\n}\n"
			]
		);
		Ok(())
	}

	#[test]
	fn node_should_refuse_enums_namespaces_and_jsx() -> TestResult {
		let Some(runtimes) = installed(Runtime::Node) else {
			return Ok(());
		};
		let scratch = tempfile::tempdir()?;
		let runtimes = runtimes.dir(scratch.path());

		for (source, unsupported) in [
			("export enum Tone { Light, Dark }\n", true),
			("export namespace Card { export const size = 1 }\n", true),
			("export class Point { constructor(private x: number) {} }\n", true),
			(
				"export function Card() {\n\treturn <div className=\"card\" />\n}\n",
				false,
			),
		] {
			let error = runtimes.strip(&["export {}\n", source]).unwrap_err();

			match error {
				StripError::Refused {
					runtime: Runtime::Node,
					file: 1,
					reason,
				} => assert_eq!(
					matches!(reason, Refusal::Unsupported(_)),
					unsupported,
					"{source}: {reason}"
				),
				other => panic!("{source}: {other}"),
			}
		}
		Ok(())
	}

	#[test]
	fn bun_should_be_passed_over_while_it_lacks_type_stripping() -> TestResult {
		let (Some(runtimes), Some(_)) = (installed(Runtime::Bun), installed(Runtime::Node)) else {
			return Ok(());
		};
		let scratch = tempfile::tempdir()?;

		let converted = runtimes.dir(scratch.path()).strip(&["export const a: number = 1\n"])?;

		assert_eq!(converted.files, ["export const a = 1\n"]);
		assert!(
			matches!(converted.runtime, Runtime::Node | Runtime::Bun),
			"{}",
			converted.runtime
		);
		Ok(())
	}
}
