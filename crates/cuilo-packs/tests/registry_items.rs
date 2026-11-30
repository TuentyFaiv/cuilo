//! Registry items whose CSS, Tailwind config and environment variables cuilo applies, and whose TypeScript it
//! converts for JavaScript-only projects, through the engine with downloads served in memory.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use cuilo_core::engine::UpdateRequest;
use cuilo_core::plan::OnConflict;
use cuilo_core::strip::{Converted, Runtime, Runtimes, StripError, StripTypes};
use cuilo_core::{Engine, Pack, PieceRequest, UserConfig, Values};
use cuilo_packs::transport::{Fetch, FetchError, Header};
use cuilo_packs::{Cache, Resolver, SourceError};

type TestResult = Result<(), Box<dyn Error>>;

const CARD: &str = include_str!("fixtures/registry/card.json");
const SOURCE: &str = "registry:https://registry.example/r/card.json";
const USE_MOBILE: &str = include_str!("fixtures/registry/use-mobile.json");
const UTILS: &str = include_str!("fixtures/registry/utils.json");

const USE_MOBILE_JSX: &str = r#"import * as React from "react"

import { cn } from "@/lib/utils"

const MOBILE_BREAKPOINT = 768

export function useIsMobile({ breakpoint = MOBILE_BREAKPOINT } = {}) {
  const [isMobile, setIsMobile] = React.useState(undefined)

  React.useEffect(() => {
    const mql = window.matchMedia(`(max-width: ${breakpoint - 1}px)`)
    const onChange = () => {
      setIsMobile(window.innerWidth < breakpoint)
    }
    mql.addEventListener("change", onChange)
    setIsMobile(window.innerWidth < breakpoint)
    return () => mql.removeEventListener("change", onChange)
  }, [breakpoint])

  return !!isMobile
}

export function mobileClass(...inputs) {
  return cn("max-md:px-4", ...inputs)
}
"#;

const UTILS_JS: &str = r#"import { clsx } from "clsx"
import { twMerge } from "tailwind-merge"

export function cn(...inputs) {
  return twMerge(clsx(inputs))
}
"#;

const STYLESHEET: &str = "@import \"tailwindcss\";

:root {
  --background: white;
}

@theme inline {
  --color-background: var(--background);
}
";

const STYLED: &str = "@import \"tailwindcss\";
@plugin \"@tailwindcss/typography\";
@plugin \"tailwindcss-animate\";

:root {
  --background: white;
  --card: oklch(1 0 0);
}

@theme inline {
  --color-background: var(--background);
  --animate-wiggle: wiggle 1s ease-in-out infinite;
  --color-brand: var(--brand);
  --color-brand-foreground: var(--brand-foreground);

  @keyframes wiggle {
    0%, 100% {
      transform: rotate(-3deg);
    }

    50% {
      transform: rotate(3deg);
    }
  }
}

.dark {
  --card: oklch(0.2 0 0);
}

@layer base {
  h1 {
    font-size: var(--text-2xl);
  }

  h2 {
    font-size: var(--text-xl);
  }
}
";

/// Serves files by the last part of their URL; they can change between requests.
#[derive(Debug, Default)]
struct Served(Mutex<BTreeMap<String, String>>);

impl Served {
	fn set(&self, name: &str, text: &str) {
		self
			.0
			.lock()
			.unwrap_or_else(PoisonError::into_inner)
			.insert(name.to_owned(), text.to_owned());
	}
}

impl Fetch for Served {
	fn get(&self, url: &str, _headers: &[Header]) -> Result<Vec<u8>, FetchError> {
		let name = url.rsplit('/').next().unwrap_or_default();
		self
			.0
			.lock()
			.unwrap_or_else(PoisonError::into_inner)
			.get(name)
			.map(|text| text.as_bytes().to_vec())
			.ok_or_else(|| FetchError {
				url: url.to_owned(),
				reason: "the server answered HTTP 404".to_owned(),
			})
	}
}

/// A Next.js-style project on Tailwind v4 with an env example file.
fn project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	std::fs::create_dir_all(dir.path().join("src/app"))?;
	std::fs::write(dir.path().join("src/app/globals.css"), STYLESHEET)?;
	std::fs::write(
		dir.path().join("package.json"),
		r#"{"dependencies": {"next": "16"}, "devDependencies": {"tailwindcss": "^4.1", "typescript": "^6"}}"#,
	)?;
	std::fs::write(dir.path().join("tsconfig.json"), "{}")?;
	std::fs::write(dir.path().join(".env.example"), "EXISTING=1\n")?;
	std::fs::write(dir.path().join(".env"), "EXISTING=secret\n")?;
	Ok(dir)
}

/// Whether `node` is on `PATH`; the tests that convert with it say so and pass when it is not.
fn has_node() -> bool {
	let found = std::env::var_os("PATH").is_some_and(|path| {
		std::env::split_paths(&path).any(|dir| dir.join("node").is_file() || dir.join("node.exe").is_file())
	});
	if !found {
		eprintln!("skipped: `node` is not installed");
	}
	found
}

/// A React project in JavaScript only: no `tsconfig.json` and no `typescript` package.
fn javascript_project() -> Result<tempfile::TempDir, Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	std::fs::create_dir_all(dir.path().join("src"))?;
	std::fs::write(
		dir.path().join("package.json"),
		r#"{"type": "module", "dependencies": {"react": "19", "vite": "8"}}"#,
	)?;
	std::fs::write(
		dir.path().join("jsconfig.json"),
		r#"{"compilerOptions": {"baseUrl": ".", "paths": {"@/*": ["./src/*"]}}}"#,
	)?;
	Ok(dir)
}

fn add(engine: &Engine, pack: &Pack) -> Result<cuilo_core::plan::Plan<cuilo_core::plan::Validated>, Box<dyn Error>> {
	add_piece(engine, pack, "card")
}

fn add_piece(
	engine: &Engine,
	pack: &Pack,
	piece: &str,
) -> Result<cuilo_core::plan::Plan<cuilo_core::plan::Validated>, Box<dyn Error>> {
	Ok(engine.plan(&PieceRequest {
		pack,
		required: &[],
		piece,
		inputs: &Values::new(),
		variant: None,
		target: None,
		granted: None,
		force: false,
		wire: false,
	})?)
}

fn read(dir: &Path, path: &str) -> Result<String, Box<dyn Error>> {
	Ok(std::fs::read_to_string(dir.join(path))?)
}

#[test]
fn an_items_css_tailwind_config_and_env_vars_should_apply_update_and_undo() -> TestResult {
	let served = Arc::new(Served::default());
	served.set("card.json", CARD);
	let dir = project()?;
	let resolver = Resolver::new(dir.path()).fetch(served.clone()).cache(None);
	let engine = Engine::builder().user_config(UserConfig::default()).open(dir.path())?;
	let first = resolver.resolve(SOURCE, None)?;

	let plan = add(&engine, &first)?;
	let notes: Vec<String> = plan
		.notes()
		.iter()
		.map(|note| format!("{}: {}", note.path, note.message))
		.collect();
	assert!(
		notes.contains(&".env.example: already sets `EXISTING`, so cuilo kept the values there".to_owned()),
		"{notes:?}"
	);
	assert!(plan.next_steps().is_empty(), "{:?}", plan.next_steps());
	engine.apply(plan)?;

	assert_eq!(read(dir.path(), "src/app/globals.css")?, STYLED);
	assert_eq!(
		read(dir.path(), ".env.example")?,
		"EXISTING=1\nCARD_API_URL=http://localhost:3000\n"
	);
	assert_eq!(read(dir.path(), ".env")?, "EXISTING=secret\n");

	served.set(
		"card.json",
		&CARD
			.replace("var(--text-xl)", "var(--text-lg)")
			.replace("\"50%\"", "\"60%\""),
	);
	let second = resolver.resolve(SOURCE, None)?;
	let update = engine.plan_update(
		&UpdateRequest {
			pack: &second,
			required: &[],
			granted: None,
			on_conflict: OnConflict::Refuse,
			force: false,
			migrate: true,
		},
		std::slice::from_ref(&first),
	)?;
	assert!(
		update.notes().iter().all(|note| !note.message.contains("you edited")),
		"{:?}",
		update.notes()
	);
	engine.apply(update)?;

	assert_eq!(
		read(dir.path(), "src/app/globals.css")?,
		STYLED
			.replace("var(--text-xl)", "var(--text-lg)")
			.replace("    50% {", "    60% {")
	);
	assert_eq!(
		read(dir.path(), ".env.example")?,
		"EXISTING=1\nCARD_API_URL=http://localhost:3000\n"
	);

	engine.undo(false)?;
	assert_eq!(read(dir.path(), "src/app/globals.css")?, STYLED);
	engine.undo(false)?;
	assert_eq!(read(dir.path(), "src/app/globals.css")?, STYLESHEET);
	assert_eq!(read(dir.path(), ".env.example")?, "EXISTING=1\n");
	Ok(())
}

#[test]
fn an_item_should_list_what_the_project_cannot_take_as_next_steps() -> TestResult {
	let served = Arc::new(Served::default());
	served.set("card.json", CARD);
	let dir = tempfile::tempdir()?;
	std::fs::write(dir.path().join("tsconfig.json"), "{}")?;
	let resolver = Resolver::new(dir.path()).fetch(served).cache(None);
	let engine = Engine::builder().user_config(UserConfig::default()).open(dir.path())?;

	let plan = add(&engine, &resolver.resolve(SOURCE, None)?)?;

	let steps = plan.next_steps().join("\n");
	assert!(
		steps.contains("cuilo found no stylesheet for the CSS of `card`"),
		"{steps}"
	);
	assert!(
		steps.contains("`card` comes with Tailwind config, but the project doesn't use Tailwind"),
		"{steps}"
	);
	assert!(
		steps.contains("Set the environment variables of `card`, e.g. in `.env.local`: `CARD_API_URL=http://localhost:3000`, `EXISTING=from-the-item`."),
		"{steps}"
	);
	assert!(
		plan
			.changes()
			.iter()
			.all(|change| !change.path.as_str().contains(".env"))
	);
	Ok(())
}

/// Converts TypeScript as `runtime`, marking each file with its name.
#[derive(Debug)]
struct Marked(Runtime);

impl StripTypes for Marked {
	fn strip(&self, sources: &[&str]) -> Result<Converted, StripError> {
		Ok(Converted {
			runtime: self.0,
			files: sources
				.iter()
				.map(|source| format!("// {}\n{source}", self.0))
				.collect(),
		})
	}
}

/// The texts of the steps of `pack`'s `piece`.
fn steps(pack: &Pack, piece: &str) -> Vec<String> {
	pack
		.piece(piece)
		.map(|piece| piece.manifest().steps.iter().map(|step| step.text.clone()).collect())
		.unwrap_or_default()
}

#[test]
fn an_item_should_have_one_version_and_digest_however_each_project_builds_it() -> TestResult {
	let served = Arc::new(Served::default());
	served.set("card.json", CARD);
	let styled = javascript_project()?;
	std::fs::write(styled.path().join("src/index.css"), STYLESHEET)?;
	std::fs::write(styled.path().join(".env.example"), "")?;
	let plain = javascript_project()?;
	let build = |dir: &Path, runtime| {
		Resolver::new(dir)
			.fetch(served.clone())
			.cache(None)
			.strip(Arc::new(Marked(runtime)))
			.resolve(SOURCE, None)
	};

	let node = build(styled.path(), Runtime::Node)?;
	let deno = build(plain.path(), Runtime::Deno)?;

	assert_ne!(steps(&node, "card"), steps(&deno, "card"), "the builds should differ");
	assert_eq!(node.digest(), deno.digest());
	assert_eq!(node.manifest().version, deno.manifest().version);
	assert_eq!(
		node.manifest().version.to_string(),
		format!("0.0.0-h{}", &node.digest().hex()[..12])
	);
	Ok(())
}

#[test]
fn a_changed_item_should_be_refused_for_its_pin_unless_the_cache_holds_the_pinned_item() -> TestResult {
	let served = Arc::new(Served::default());
	served.set("card.json", CARD);
	let dir = project()?;
	let cache = tempfile::tempdir()?;
	let cached = Resolver::new(dir.path())
		.fetch(served.clone())
		.cache(Some(Cache::new(cache.path())));
	let uncached = Resolver::new(dir.path()).fetch(served.clone()).cache(None);
	let pinned = cached.resolve(SOURCE, None)?;
	served.set("card.json", &CARD.replace("var(--text-xl)", "var(--text-lg)"));

	let refused = uncached.resolve(SOURCE, Some(pinned.digest())).map(|_| ()).unwrap_err();
	let rebuilt = cached.resolve(SOURCE, Some(pinned.digest()))?;
	let fresh = uncached.resolve(SOURCE, None)?;

	assert!(
		matches!(refused, SourceError::Changed { expected, actual, .. } if expected == pinned.digest() && actual == fresh.digest()),
		"{refused:?}"
	);
	assert_eq!(rebuilt.digest(), pinned.digest());
	assert_eq!(rebuilt.manifest().version, pinned.manifest().version);
	assert_ne!(fresh.manifest().version, pinned.manifest().version);
	Ok(())
}

#[test]
fn a_tsx_item_with_jsx_should_be_refused_in_a_javascript_project() -> TestResult {
	let served = Arc::new(Served::default());
	served.set("card.json", CARD);
	let dir = tempfile::tempdir()?;
	let scratch = tempfile::tempdir()?;
	std::fs::write(dir.path().join("package.json"), r#"{"dependencies": {"react": "19"}}"#)?;
	std::fs::write(dir.path().join("jsconfig.json"), "{}")?;
	let resolver = Resolver::new(dir.path())
		.fetch(served)
		.cache(None)
		.strip(Arc::new(Runtimes::new(None).outside(dir.path()).dir(scratch.path())));

	let error = resolver.resolve(SOURCE, None).map(|_| ()).unwrap_err();

	assert!(matches!(error, SourceError::Registry(_)), "{error:?}");
	let message = error.to_string();
	assert!(
		message.contains(
			"`card` needs TypeScript: its file `registry/default/ui/card.tsx` is TypeScript, and this project is JavaScript only, as it has no `tsconfig.json` and no `typescript` package. "
		),
		"{message}"
	);
	if has_node() {
		assert!(
			message.contains(
				"Node's type stripping can't convert it: it has JSX, and the type stripping of Node and Deno reads TypeScript without JSX ("
			),
			"{message}"
		);
	}
	Ok(())
}

#[test]
fn a_tsx_item_should_apply_as_javascript_to_a_javascript_project() -> TestResult {
	if !has_node() {
		return Ok(());
	}
	let served = Arc::new(Served::default());
	served.set("use-mobile.json", USE_MOBILE);
	served.set("utils.json", UTILS);
	let dir = javascript_project()?;
	let scratch = tempfile::tempdir()?;
	let resolver = Resolver::new(dir.path())
		.fetch(served)
		.cache(None)
		.strip(Arc::new(Runtimes::new(None).outside(dir.path()).dir(scratch.path())));
	let engine = Engine::builder().user_config(UserConfig::default()).open(dir.path())?;
	let pack = resolver.resolve("registry:https://registry.example/r/use-mobile.json", None)?;

	let plan = add_piece(&engine, &pack, "use-mobile")?;

	let created: Vec<&str> = plan.changes().iter().map(|change| change.path.as_str()).collect();
	assert_eq!(created, ["src/lib/utils.js", "src/hooks/use-mobile.jsx"]);
	let steps = plan.next_steps().join("\n");
	assert!(
		steps.contains("Check the JavaScript that cuilo converted from the TypeScript of `use-mobile` with Node's type stripping: `src/hooks/use-mobile.jsx`."),
		"{steps}"
	);
	assert!(
		steps.contains("Check the JavaScript that cuilo converted from the TypeScript of `utils` with Node's type stripping: `src/lib/utils.js`."),
		"{steps}"
	);
	engine.apply(plan)?;

	assert_eq!(read(dir.path(), "src/hooks/use-mobile.jsx")?, USE_MOBILE_JSX);
	assert_eq!(read(dir.path(), "src/lib/utils.js")?, UTILS_JS);
	assert!(!dir.path().join("src/hooks/use-mobile.tsx").exists());
	assert_eq!(
		std::fs::read_dir(scratch.path())?.count(),
		0,
		"a throwaway folder outlived its run"
	);
	Ok(())
}
