//! Removing generated pieces: deleted and kept files, reverted and kept regions, the lockfile, dependents, the team
//! policy and undo.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use cuilo_core::engine::{RemoveRequest, RemoveTarget};
use cuilo_core::plan::{Action, KeptKind, Plan, ProblemKind, Validated};
use cuilo_core::workspace::Lockfile;
use cuilo_core::{Engine, EngineError, Pack, PieceRequest, UserConfig, Value, Values};

type TestResult = Result<(), Box<dyn Error>>;

const INDEX: &str = "export const registry = [];\n// @cuilo:cards\n";
const CSS: &str = ":root {\n  --text: black;\n}\n";

/// `site` 1.0.0: `theme` writes `src/theme/theme.ts` and a CSS variable, and `card` writes `src/cards/<name>.ts`,
/// imports the registry into `src/index.ts`, registers itself there and requires `theme`.
fn site() -> Result<Pack, Box<dyn Error>> {
	Ok(Pack::from_files(BTreeMap::from([
		(
			"pack.toml".to_owned(),
			b"schema_version = 1\nname = \"site\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/**\"]\ndependencies = true\n"
				.to_vec(),
		),
		(
			"pieces/theme/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"theme\"\ntarget = \"src/theme\"\n\n[[patches]]\nkind = \"css_vars\"\nfile = \"src/app.css\"\nselector = \":root\"\nvars = { brand = \"red\" }\n\n[[dependencies]]\necosystem = \"npm\"\nname = \"clsx\"\nversion = \"^2\"\n"
				.to_vec(),
		),
		(
			"pieces/theme/files/theme.ts".to_owned(),
			b"export const theme = 'red';\n".to_vec(),
		),
		(
			"pieces/card/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"card\"\ntarget = \"src/cards\"\nrequires = [\"theme\"]\n\n[inputs.name]\ntype = \"string\"\nexample = \"MyCard\"\n\n[[patches]]\nkind = \"import\"\nfile = \"src/index.ts\"\nimport = \"import { theme } from './theme/theme';\"\n\n[[patches]]\nkind = \"anchor\"\nfile = \"src/index.ts\"\nanchor = \"// @cuilo:cards\"\nposition = \"before\"\ninsert = \"registry.push('my-card');\"\n\n[[dependencies]]\necosystem = \"npm\"\nname = \"zod\"\nversion = \"^4\"\n"
				.to_vec(),
		),
		(
			"pieces/card/files/my-card.ts".to_owned(),
			b"export const myCard = 'MyCard';\n".to_vec(),
		),
	]))?
	.with_source("path:./packs/site"))
}

/// `kit` 1.0.0, with one piece per `(name, patches)` that has only those `[[patches]]`.
fn kit(pieces: &[(&str, &str)]) -> Result<Pack, Box<dyn Error>> {
	let mut files = BTreeMap::from([(
		"pack.toml".to_owned(),
		b"schema_version = 1\nname = \"kit\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/**\", \".env.example\"]\n"
			.to_vec(),
	)]);
	for (name, patches) in pieces {
		files.insert(
			format!("pieces/{name}/piece.toml"),
			format!("schema_version = 1\nname = \"{name}\"\ntarget = \"src\"\n{patches}").into_bytes(),
		);
	}
	Ok(Pack::from_files(files)?.with_source("path:./packs/kit"))
}

/// A `css_block` patch that adds `color: red` to `h2` in `src/app.css`.
const RED_H2: &str =
	"[[patches]]\nkind = \"css_block\"\nfile = \"src/app.css\"\nblock = [\"h2\"]\ndeclarations = [\"color: red\"]\n";
/// An `env` patch that adds `PORT=3000` to `.env.example`.
const PORT: &str = "[[patches]]\nkind = \"env\"\nfile = \".env.example\"\nvars = { PORT = \"3000\" }\n";
/// `h1` already sets the declaration [`RED_H2`] adds to `h2`.
const HEADINGS: &str = "h1 {\n  color: red;\n}\nh2 {\n  margin: 0;\n}";

/// A project with `src/index.ts`, `src/app.css` and a `package.json` that declares `zod` and `clsx`.
fn project() -> Result<(tempfile::TempDir, Engine), Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	fs::create_dir(dir.path().join("src"))?;
	fs::write(dir.path().join("src/index.ts"), INDEX)?;
	fs::write(dir.path().join("src/app.css"), CSS)?;
	fs::write(
		dir.path().join("package.json"),
		r#"{"dependencies": {"zod": "^4", "clsx": "^2"}}"#,
	)?;
	let engine = Engine::builder().user_config(UserConfig::default()).open(dir.path())?;
	Ok((dir, engine))
}

fn named(name: &str) -> Values {
	Values::from([("name".to_owned(), Value::String(name.to_owned()))])
}

fn add(engine: &Engine, pack: &Pack, required: &[Pack], piece: &str, inputs: &Values) -> TestResult {
	engine.apply(engine.plan(&PieceRequest {
		pack,
		required,
		piece,
		inputs,
		variant: None,
		target: None,
		granted: None,
		force: false,
		wire: false,
	})?)?;
	Ok(())
}

fn remove(
	engine: &Engine,
	target: RemoveTarget<'_>,
	with_dependents: bool,
	packs: &[Pack],
) -> Result<Plan<Validated>, EngineError> {
	engine.plan_remove(
		&RemoveRequest {
			target,
			with_dependents,
		},
		packs,
	)
}

fn piece<'a>(piece: &'a str, name: Option<&'a str>) -> RemoveTarget<'a> {
	RemoveTarget::Piece { piece, name }
}

fn lockfile(root: &Path) -> Result<Lockfile, Box<dyn Error>> {
	Ok(Lockfile::parse(&fs::read_to_string(root.join("cuilo.lock"))?)?)
}

fn read(root: &Path, path: &str) -> Result<String, Box<dyn Error>> {
	Ok(fs::read_to_string(root.join(path))?)
}

/// Each change as `action path`.
fn changes(plan: &Plan<Validated>) -> Vec<String> {
	plan
		.changes()
		.iter()
		.map(|change| format!("{} {}", format!("{:?}", change.action).to_lowercase(), change.path))
		.collect()
}

/// Every file of the project but `.cuilo/`, with its contents.
fn tree(root: &Path) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
	let mut files = BTreeMap::new();
	let mut pending: Vec<PathBuf> = vec![root.to_path_buf()];
	while let Some(dir) = pending.pop() {
		for entry in fs::read_dir(dir)? {
			let path = entry?.path();
			let relative = path.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
			if relative.starts_with(".cuilo") {
				continue;
			}
			if path.is_dir() {
				pending.push(path);
			} else {
				files.insert(relative, fs::read_to_string(&path)?);
			}
		}
	}
	Ok(files)
}

#[test]
fn removing_a_clean_piece_should_delete_its_files_revert_its_regions_and_leave_the_lockfile_empty() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "theme", &Values::new())?;
	assert!(read(dir.path(), "src/app.css")?.contains("--brand: red;"));

	let plan = remove(&engine, piece("site/theme", None), false, std::slice::from_ref(&site))?;
	insta::assert_yaml_snapshot!(plan.report());
	engine.apply(plan)?;

	assert!(
		!dir.path().join("src/theme").exists(),
		"the emptied folder should go too"
	);
	assert_eq!(read(dir.path(), "src/app.css")?, CSS);
	let lock = lockfile(dir.path())?;
	assert!(lock.instances.is_empty() && lock.packs.is_empty(), "{lock:?}");
	Ok(())
}

#[test]
fn an_edited_file_should_stay_and_be_listed_as_kept() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "card", &named("Profile"))?;
	fs::write(
		dir.path().join("src/cards/profile.ts"),
		"export const myCard = 'mine';\n",
	)?;

	let plan = remove(
		&engine,
		piece("card", Some("profile")),
		false,
		std::slice::from_ref(&site),
	)?;

	assert_eq!(changes(&plan), ["modify src/index.ts"]);
	assert_eq!(plan.kept().len(), 1, "{:?}", plan.kept());
	assert_eq!(
		(plan.kept()[0].path.as_str(), plan.kept()[0].kind),
		("src/cards/profile.ts", KeptKind::File)
	);
	assert!(plan.kept()[0].reason.contains("you edited it"));
	engine.apply(plan)?;
	assert_eq!(
		read(dir.path(), "src/cards/profile.ts")?,
		"export const myCard = 'mine';\n"
	);
	assert_eq!(read(dir.path(), "src/index.ts")?, INDEX);
	let pieces: Vec<String> = lockfile(dir.path())?
		.instances
		.iter()
		.map(|instance| instance.piece.to_string())
		.collect();
	assert_eq!(pieces, ["theme"]);
	Ok(())
}

#[test]
fn an_edited_region_should_keep_every_region_of_its_piece_in_that_file_and_its_files() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "card", &named("Profile"))?;
	let patched = read(dir.path(), "src/index.ts")?;
	assert!(
		patched.contains("import { theme } from './theme/theme';\n"),
		"{patched}"
	);
	let edited = patched.replace("registry.push('profile');", "registry.push('profile', 'mine');");
	fs::write(dir.path().join("src/index.ts"), &edited)?;
	let generated = read(dir.path(), "src/cards/profile.ts")?;

	let card = lockfile(dir.path())?
		.instances
		.iter()
		.find(|instance| instance.piece.as_str() == "card")
		.ok_or("no card")?
		.id
		.clone();

	let plan = remove(&engine, piece("site/card", None), false, std::slice::from_ref(&site))?;

	assert!(
		changes(&plan).iter().all(|change| change.starts_with("unchanged ")),
		"{:?}",
		changes(&plan)
	);
	let kept: Vec<(&str, KeptKind, &str)> = plan
		.kept()
		.iter()
		.map(|kept| (kept.path.as_str(), kept.kind, kept.reason.as_str()))
		.collect();
	assert_eq!(
		kept,
		[
			(
				"src/index.ts",
				KeptKind::Region,
				format!(
					"you edited a region `site/card Profile` ({card}) inserted here, or the lines around it, so all its regions here stay"
				)
				.as_str()
			),
			(
				"src/cards/profile.ts",
				KeptKind::File,
				"kept because `src/index.ts` keeps this piece's edited lines; cuilo stops tracking it"
			),
		]
	);
	engine.apply(plan)?;
	assert_eq!(read(dir.path(), "src/index.ts")?, edited);
	assert_eq!(read(dir.path(), "src/cards/profile.ts")?, generated);
	assert!(
		lockfile(dir.path())?
			.instances
			.iter()
			.all(|instance| instance.piece.as_str() != "card")
	);
	Ok(())
}

#[test]
fn removing_a_css_block_region_should_leave_the_same_declaration_in_another_block() -> TestResult {
	let (dir, engine) = project()?;
	fs::write(dir.path().join("src/app.css"), HEADINGS)?;
	let kit = kit(&[("heading", RED_H2)])?;
	add(&engine, &kit, &[], "heading", &Values::new())?;
	assert_eq!(
		read(dir.path(), "src/app.css")?,
		"h1 {\n  color: red;\n}\nh2 {\n  margin: 0;\n  color: red;\n}"
	);

	engine.apply(remove(
		&engine,
		piece("heading", None),
		false,
		std::slice::from_ref(&kit),
	)?)?;

	assert_eq!(read(dir.path(), "src/app.css")?, HEADINGS);
	Ok(())
}

#[test]
fn removing_an_env_region_should_leave_a_variable_whose_name_ends_the_same() -> TestResult {
	let (dir, engine) = project()?;
	fs::write(dir.path().join(".env.example"), "APP_PORT=3000\nDEBUG=1\n")?;
	let kit = kit(&[("server", PORT)])?;
	add(&engine, &kit, &[], "server", &Values::new())?;
	assert_eq!(read(dir.path(), ".env.example")?, "APP_PORT=3000\nDEBUG=1\nPORT=3000\n");

	engine.apply(remove(
		&engine,
		piece("server", None),
		false,
		std::slice::from_ref(&kit),
	)?)?;

	assert_eq!(read(dir.path(), ".env.example")?, "APP_PORT=3000\nDEBUG=1\n");
	Ok(())
}

#[test]
fn a_region_its_place_no_longer_identifies_should_stay_and_never_take_the_same_text_elsewhere() -> TestResult {
	let (dir, engine) = project()?;
	fs::write(dir.path().join("src/app.css"), HEADINGS)?;
	let kit = kit(&[("heading", RED_H2)])?;
	add(&engine, &kit, &[], "heading", &Values::new())?;
	fs::write(dir.path().join("src/app.css"), HEADINGS)?;

	let plan = remove(&engine, piece("heading", None), false, std::slice::from_ref(&kit))?;

	assert_eq!(plan.kept().len(), 1, "{:?}", plan.kept());
	assert_eq!(
		(plan.kept()[0].path.as_str(), plan.kept()[0].kind),
		("src/app.css", KeptKind::Region)
	);
	assert!(
		plan.kept()[0].reason.starts_with("you edited a region"),
		"{:?}",
		plan.kept()
	);
	engine.apply(plan)?;
	assert_eq!(read(dir.path(), "src/app.css")?, HEADINGS);
	Ok(())
}

#[test]
fn a_region_two_removed_pieces_share_should_stay_while_either_keeps_its_regions() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "card", &named("Profile"))?;
	add(&engine, &site, &[], "card", &named("Team"))?;
	let index = read(dir.path(), "src/index.ts")?;
	fs::write(
		dir.path().join("src/index.ts"),
		index.replace("registry.push('team');", "registry.push('team', theme);"),
	)?;

	let plan = remove(&engine, RemoveTarget::Pack("site"), false, std::slice::from_ref(&site))?;
	assert!(
		plan
			.kept()
			.iter()
			.any(|kept| kept.path.as_str() == "src/index.ts" && kept.reason.contains("relies on")),
		"{:?}",
		plan.kept()
	);
	engine.apply(plan)?;

	assert_eq!(
		read(dir.path(), "src/index.ts")?,
		"import { theme } from './theme/theme';\nexport const registry = [];\nregistry.push('team', theme);\n// @cuilo:cards\n"
	);
	for kept in ["src/cards/profile.ts", "src/cards/team.ts"] {
		assert!(dir.path().join(kept).exists(), "{kept}");
	}
	Ok(())
}

#[test]
fn text_a_piece_that_stays_relies_on_should_stay_and_go_with_that_piece() -> TestResult {
	let (dir, engine) = project()?;
	fs::write(dir.path().join(".env.example"), "DEBUG=1\n")?;
	let kit = kit(&[("api", PORT), ("worker", PORT)])?;
	let packs = std::slice::from_ref(&kit);
	add(&engine, &kit, &[], "api", &Values::new())?;
	add(&engine, &kit, &[], "worker", &Values::new())?;
	assert_eq!(read(dir.path(), ".env.example")?, "DEBUG=1\nPORT=3000\n");

	let first = remove(&engine, piece("api", None), false, packs)?;
	assert!(
		first
			.kept()
			.iter()
			.any(|kept| kept.reason == "a piece that stays relies on the same text here, so it stays"),
		"{:?}",
		first.kept()
	);
	engine.apply(first)?;
	assert_eq!(read(dir.path(), ".env.example")?, "DEBUG=1\nPORT=3000\n");
	engine.apply(remove(&engine, piece("worker", None), false, packs)?)?;

	assert_eq!(read(dir.path(), ".env.example")?, "DEBUG=1\n");
	Ok(())
}

#[test]
fn text_the_project_had_before_a_piece_relied_on_it_should_never_be_removed() -> TestResult {
	let (dir, engine) = project()?;
	let mine = "import { z } from 'zod';\nexport const registry = [];\nregistry.push(z);\n// @cuilo:cards\n";
	fs::write(dir.path().join("src/index.ts"), mine)?;
	let kit = kit(&[(
		"schema",
		"[[patches]]\nkind = \"import\"\nfile = \"src/index.ts\"\nimport = \"import { z } from 'zod';\"\n\n\
		[[patches]]\nkind = \"anchor\"\nfile = \"src/index.ts\"\nanchor = \"// @cuilo:cards\"\nposition = \"before\"\ninsert = \"registry.push(z);\"\n",
	)])?;
	add(&engine, &kit, &[], "schema", &Values::new())?;
	assert_eq!(read(dir.path(), "src/index.ts")?, mine);

	let plan = remove(&engine, piece("schema", None), false, std::slice::from_ref(&kit))?;

	assert!(plan.kept().is_empty(), "{:?}", plan.kept());
	engine.apply(plan)?;
	assert_eq!(read(dir.path(), "src/index.ts")?, mine);
	Ok(())
}

#[test]
fn a_region_another_piece_also_inserted_should_stay_until_both_are_removed() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "card", &named("Profile"))?;
	add(&engine, &site, &[], "card", &named("Team"))?;

	let first = remove(
		&engine,
		piece("card", Some("Profile")),
		false,
		std::slice::from_ref(&site),
	)?;
	assert!(
		first
			.kept()
			.iter()
			.any(|kept| kept.reason.starts_with("a piece that stays relies on the same text")),
		"{:?}",
		first.kept()
	);
	engine.apply(first)?;
	let index = read(dir.path(), "src/index.ts")?;
	assert!(
		index.contains("import { theme }") && !index.contains("'profile'") && index.contains("'team'"),
		"{index}"
	);
	engine.apply(remove(
		&engine,
		piece("card", Some("Team")),
		false,
		std::slice::from_ref(&site),
	)?)?;

	assert_eq!(read(dir.path(), "src/index.ts")?, INDEX);
	Ok(())
}

#[test]
fn a_required_piece_should_be_refused_unless_its_dependents_go_with_it() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "card", &named("Profile"))?;

	let refused = remove(&engine, piece("theme", None), false, std::slice::from_ref(&site)).unwrap_err();
	let EngineError::RequiredBy(dependents) = &refused else {
		return Err(format!("expected RequiredBy, got {refused}").into());
	};
	assert_eq!(dependents.len(), 1);
	assert!(
		dependents[0].instance.starts_with("`site/card Profile` (card-"),
		"{dependents:?}"
	);
	assert!(
		dependents[0].requires.starts_with("`site/theme` (theme-"),
		"{dependents:?}"
	);
	assert!(
		refused
			.to_string()
			.ends_with("remove those first, or remove them too with --with-dependents")
	);

	let plan = remove(&engine, piece("theme", None), true, std::slice::from_ref(&site))?;
	assert_eq!(plan.summary(), "remove site/theme (with site/card Profile)");
	assert_eq!(plan.removed().len(), 2);
	engine.apply(plan)?;
	assert_eq!(read(dir.path(), "src/index.ts")?, INDEX);
	assert_eq!(read(dir.path(), "src/app.css")?, CSS);
	assert_eq!(lockfile(dir.path())?.instances.len(), 0);
	Ok(())
}

#[test]
fn removing_a_piece_should_keep_what_it_required_and_name_the_packages_nothing_lists_any_more() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "card", &named("Profile"))?;

	let plan = remove(&engine, piece("card", None), false, std::slice::from_ref(&site))?;

	let theme = &lockfile(dir.path())?
		.instances
		.iter()
		.find(|instance| instance.piece.as_str() == "theme")
		.ok_or("no theme")?
		.id
		.clone();
	assert_eq!(
		plan.next_steps(),
		[
			format!(
				"Nothing requires `site/theme` ({theme}) any more; remove it with `cuilo remove {theme}` if you no longer use it."
			),
			"Remove `zod` from package.json if nothing else uses it; cuilo does not uninstall packages.".to_owned(),
		]
	);
	assert_eq!(plan.dependencies().len(), 0);
	Ok(())
}

#[test]
fn targets_should_match_an_id_a_name_in_any_case_form_or_a_pack_and_say_what_matches() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "card", &named("UserProfile"))?;
	add(&engine, &site, &[], "card", &named("Team"))?;
	let packs = std::slice::from_ref(&site);
	let id = lockfile(dir.path())?
		.instances
		.iter()
		.find(|instance| instance.inputs.get("name") == Some(&Value::String("Team".to_owned())))
		.ok_or("no Team")?
		.id
		.clone();

	assert_eq!(
		remove(&engine, piece(&id, None), false, packs)?.summary(),
		"remove site/card Team"
	);
	assert_eq!(
		remove(&engine, piece("card", Some("user-profile")), false, packs)?.summary(),
		"remove site/card UserProfile"
	);
	let several = remove(&engine, piece("card", None), false, packs)
		.unwrap_err()
		.to_string();
	assert!(several.starts_with("`card` matches 2 pieces: `site/card "), "{several}");
	assert!(several.contains(&format!("`site/card Team` ({id})")), "{several}");
	assert!(
		several.ends_with("name one, as in `cuilo remove card <name>`, or give its id"),
		"{several}"
	);
	let missing = remove(&engine, piece("card", Some("Nope")), false, packs)
		.unwrap_err()
		.to_string();
	assert!(
		missing.starts_with("no `card` in this project is named `Nope`; it has "),
		"{missing}"
	);
	assert_eq!(
		remove(&engine, piece("site", None), false, packs)
			.unwrap_err()
			.to_string(),
		"this project has no generated piece `site`; to remove every piece from pack `site`, pass --pack site"
	);
	assert_eq!(
		remove(&engine, RemoveTarget::Pack("site"), false, packs)?
			.removed()
			.len(),
		3
	);
	Ok(())
}

#[test]
fn undo_should_restore_every_file_region_and_the_lockfile() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "card", &named("Profile"))?;
	fs::write(dir.path().join("src/theme/theme.ts"), "export const theme = 'mine';\n")?;
	let before = tree(dir.path())?;

	let transaction = engine.apply(remove(
		&engine,
		RemoveTarget::Pack("site"),
		false,
		std::slice::from_ref(&site),
	)?)?;
	assert_eq!(transaction.summary, "remove site/card Profile (with site/theme)");
	assert_ne!(tree(dir.path())?, before);
	engine.undo(false)?;

	assert_eq!(tree(dir.path())?, before);
	Ok(())
}

/// `acme-base` 1.3.0 with a `button`, and `app` 1.0.0 requiring it, whose `card` requires the button and whose
/// `plain` requires nothing.
fn required_packs() -> Result<(Pack, Pack), Box<dyn Error>> {
	let base = Pack::from_files(BTreeMap::from([
		(
			"pack.toml".to_owned(),
			b"schema_version = 1\nname = \"acme-base\"\nversion = \"1.3.0\"\n[permissions]\nwrite = [\"src/base/**\"]\n"
				.to_vec(),
		),
		(
			"pieces/button/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"button\"\ntarget = \"src/base\"\n".to_vec(),
		),
		(
			"pieces/button/files/button.ts".to_owned(),
			b"export const button = 1;\n".to_vec(),
		),
	]))?
	.with_source("@acme/base@v1.3.0");
	let mut files = BTreeMap::from([(
		"pack.toml".to_owned(),
		b"schema_version = 1\nname = \"app\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/app/**\"]\n[requires]\n\"@acme/base\" = \"^1.2\"\n"
			.to_vec(),
	)]);
	for (name, requires) in [("card", "requires = [\"@acme/base/button\"]\n"), ("plain", "")] {
		files.insert(
			format!("pieces/{name}/piece.toml"),
			format!("schema_version = 1\nname = \"{name}\"\ntarget = \"src/app\"\n{requires}").into_bytes(),
		);
		files.insert(
			format!("pieces/{name}/files/{name}.ts"),
			format!("export const {name} = 1;\n").into_bytes(),
		);
	}
	Ok((Pack::from_files(files)?.with_source("path:./packs/app"), base))
}

fn pack_names(root: &Path) -> Result<Vec<String>, Box<dyn Error>> {
	let lock = lockfile(root)?;
	let mut names = String::new();
	for pack in &lock.packs {
		let _ = write!(names, "{} ", pack.name);
	}
	Ok(names.split_whitespace().map(str::to_owned).collect())
}

#[test]
fn the_lockfile_should_drop_the_packs_nothing_needs_and_keep_the_ones_with_pieces() -> TestResult {
	let (dir, engine) = project()?;
	let (app, base) = required_packs()?;
	let packs = [app.clone(), base.clone()];
	add(&engine, &app, std::slice::from_ref(&base), "card", &Values::new())?;
	assert_eq!(pack_names(dir.path())?, ["acme-base", "app"]);

	let refused = remove(&engine, piece("acme-base/button", None), false, &packs).unwrap_err();
	assert!(matches!(refused, EngineError::RequiredBy(_)), "{refused}");
	let plan = remove(&engine, piece("app/card", None), false, &packs)?;
	assert_eq!(
		plan.notes()[0].message,
		"no pack requires `app` any more and the project has no pieces from it, so cuilo.lock drops it"
	);
	engine.apply(plan)?;
	assert_eq!(pack_names(dir.path())?, ["acme-base"]);
	engine.apply(remove(&engine, piece("button", None), false, &packs)?)?;
	assert_eq!(pack_names(dir.path())?.len(), 0);

	add(&engine, &app, std::slice::from_ref(&base), "plain", &Values::new())?;
	assert_eq!(
		pack_names(dir.path())?,
		["acme-base", "app"],
		"app keeps the pack it requires"
	);
	engine.apply(remove(&engine, RemoveTarget::Pack("app"), false, &packs)?)?;
	assert!(
		pack_names(dir.path())?.is_empty(),
		"nothing requires acme-base once app is gone"
	);
	Ok(())
}

#[test]
fn a_piece_of_a_required_pack_should_go_with_its_dependents_only_when_asked() -> TestResult {
	let (dir, engine) = project()?;
	let (app, base) = required_packs()?;
	let packs = [app.clone(), base.clone()];
	add(&engine, &app, std::slice::from_ref(&base), "card", &Values::new())?;

	let plan = remove(&engine, RemoveTarget::Pack("acme-base"), true, &packs)?;
	assert_eq!(plan.summary(), "remove acme-base/button (with app/card)");
	engine.apply(plan)?;

	assert!(!dir.path().join("src/base").exists() && !dir.path().join("src/app").exists());
	assert_eq!(pack_names(dir.path())?.len(), 0);
	Ok(())
}

#[test]
fn a_piece_whose_pack_is_not_loaded_should_be_named_in_a_note() -> TestResult {
	let (_dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "card", &named("Profile"))?;

	let plan = remove(&engine, piece("card", None), false, &[])?;

	assert!(
		plan
			.notes()
			.iter()
			.any(|note| note.message.starts_with("cuilo could not check whether `site/theme`")),
		"{:?}",
		plan.notes()
	);
	assert!(plan.next_steps().is_empty(), "{:?}", plan.next_steps());
	Ok(())
}

#[test]
fn removal_should_keep_to_the_team_policy_and_never_touch_the_policy_file() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "theme", &Values::new())?;
	let policy = "schema_version = 1\n[permissions]\nwrite = [\"src/app.css\"]\n";
	fs::write(dir.path().join("cuilo.policy.toml"), policy)?;

	let blocked = remove(&engine, piece("theme", None), false, std::slice::from_ref(&site))?;
	assert_eq!(
		blocked.violations()[0].message,
		"pack `site` writes `src/theme/theme.ts`, which `permissions.write` in `cuilo.policy.toml` does not allow"
	);
	assert!(engine.apply(blocked).is_err());

	let lock = read(dir.path(), "cuilo.lock")?;
	let digest = cuilo_core::model::Digest::of(policy.as_bytes());
	let tampered = lock.replace("path = \"src/theme/theme.ts\"", "path = \"cuilo.policy.toml\"");
	let tampered = tampered.replacen(
		&lockfile(dir.path())?.instances[0].files[0].base.to_string(),
		&digest.to_string(),
		1,
	);
	fs::write(dir.path().join("cuilo.lock"), tampered)?;
	let rejected = remove(&engine, piece("theme", None), false, std::slice::from_ref(&site)).unwrap_err();
	let EngineError::Rejected(rejected) = rejected else {
		return Err(format!("expected a rejected plan, got {rejected}").into());
	};
	assert_eq!(
		(rejected.problems[0].path.as_str(), rejected.problems[0].kind),
		("cuilo.policy.toml", ProblemKind::Forbidden)
	);
	assert_eq!(read(dir.path(), "cuilo.policy.toml")?, policy);
	Ok(())
}

#[test]
fn a_piece_should_leave_a_file_another_piece_also_generated() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "theme", &Values::new())?;
	let mut lock = lockfile(dir.path())?;
	let mut copy = lock.instances[0].clone();
	copy.id = "theme-copy".to_owned();
	copy.patches.clear();
	lock.upsert(copy);
	fs::write(dir.path().join("cuilo.lock"), lock.to_toml())?;

	let plan = remove(&engine, piece("theme-copy", None), false, std::slice::from_ref(&site))?;

	assert!(plan.changes().iter().all(|change| change.action == Action::Unchanged));
	assert_eq!(
		plan.kept()[0].reason,
		"a piece that stays generated it too, so it stays"
	);
	assert_eq!(plan.removed(), ["theme-copy"]);
	Ok(())
}

#[test]
fn regions_missing_from_the_cache_should_be_rebuilt_where_their_patch_allows_and_kept_where_not() -> TestResult {
	let (dir, engine) = project()?;
	let site = site()?;
	add(&engine, &site, &[], "card", &named("Profile"))?;
	fs::remove_dir_all(dir.path().join(".cuilo/objects"))?;

	let plan = remove(&engine, RemoveTarget::Pack("site"), false, std::slice::from_ref(&site))?;

	assert_eq!(changes(&plan), ["delete src/cards/profile.ts", "modify src/index.ts"]);
	let kept: Vec<&str> = plan.kept().iter().map(|kept| kept.path.as_str()).collect();
	assert_eq!(kept, ["src/app.css", "src/theme/theme.ts"], "{:?}", plan.kept());
	assert!(plan.kept()[0].reason.contains("cannot rebuild it"), "{:?}", plan.kept());
	assert_eq!(
		plan.kept()[1].reason,
		"kept because `src/app.css` keeps lines this piece inserted; cuilo stops tracking it"
	);
	engine.apply(plan)?;
	assert_eq!(read(dir.path(), "src/index.ts")?, INDEX);
	assert!(read(dir.path(), "src/app.css")?.contains("--brand: red;"));
	assert!(dir.path().join("src/theme/theme.ts").exists());
	Ok(())
}

#[test]
fn a_variable_the_project_already_set_should_stay_without_being_listed_as_kept() -> TestResult {
	let (dir, engine) = project()?;
	let mine = ":root {\n  --brand: blue;\n}\n";
	fs::write(dir.path().join("src/app.css"), mine)?;
	let site = site()?;
	add(&engine, &site, &[], "theme", &Values::new())?;
	fs::remove_dir_all(dir.path().join(".cuilo/objects"))?;

	let plan = remove(&engine, piece("theme", None), false, std::slice::from_ref(&site))?;

	assert_eq!(changes(&plan), ["delete src/theme/theme.ts"]);
	assert!(plan.kept().is_empty(), "{:?}", plan.kept());
	engine.apply(plan)?;
	assert_eq!(read(dir.path(), "src/app.css")?, mine);
	Ok(())
}
