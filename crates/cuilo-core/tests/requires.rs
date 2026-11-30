//! Packs that require other packs: pieces from required packs in one plan, the lockfile records, updates that move
//! or keep required packs, and the refusals.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use cuilo_core::engine::UpdateRequest;
use cuilo_core::plan::{OnConflict, ProblemKind, Validated};
use cuilo_core::workspace::Lockfile;
use cuilo_core::{Engine, EngineError, Pack, PieceRequest, UserConfig, Value, Values};

type TestResult = Result<(), Box<dyn Error>>;

/// A pack named `name` at `version` from `source`, writing into `write`, with `requires` in its `pack.toml` and
/// `pieces` as `(name, piece.toml lines after the name, template)`; a piece with a `name` input has the template
/// `my-<name>.ts`, the others `<name>.ts`.
fn pack(
	name: &str,
	version: &str,
	source: &str,
	write: &str,
	requires: &[(&str, &str)],
	pieces: &[(&str, &str, &str)],
) -> Result<Pack, Box<dyn Error>> {
	let requires = requires.iter().fold(String::new(), |mut text, (reference, range)| {
		let _ = writeln!(text, "\"{reference}\" = \"{range}\"");
		text
	});
	let table = if requires.is_empty() { "" } else { "[requires]\n" };
	let manifest = format!(
		"schema_version = 1\nname = \"{name}\"\nversion = \"{version}\"\n[permissions]\nwrite = [\"{write}\"]\ndependencies = true\n{table}{requires}"
	);
	let mut files = BTreeMap::from([("pack.toml".to_owned(), manifest.into_bytes())]);
	for (piece, extra, template) in pieces {
		files.insert(
			format!("pieces/{piece}/piece.toml"),
			format!("schema_version = 1\nname = \"{piece}\"\n{extra}").into_bytes(),
		);
		let file = if extra.contains("[inputs.name]") {
			format!("my-{piece}.ts")
		} else {
			format!("{piece}.ts")
		};
		files.insert(format!("pieces/{piece}/files/{file}"), template.as_bytes().to_vec());
	}
	Ok(Pack::from_files(files)?.with_source(source))
}

/// `acme-base` at `version`, from its tag in the `@acme` namespace, with a `button` piece in `src/base`.
fn base(version: &str) -> Result<Pack, Box<dyn Error>> {
	pack(
		"acme-base",
		version,
		&format!("@acme/base@v{version}"),
		"src/base/**",
		&[],
		&[(
			"button",
			"target = \"src/base\"\n",
			&format!("export const button = \"{version}\";\n"),
		)],
	)
}

/// `app` at `version`, requiring `@acme/base` within `range`, whose `card` requires the base pack's `button`.
fn app(version: &str, range: &str) -> Result<Pack, Box<dyn Error>> {
	pack(
		"app",
		version,
		"path:./packs/app",
		"src/app/**",
		&[("@acme/base", range)],
		&[
			(
				"card",
				"target = \"src/app\"\nrequires = [\"@acme/base/button\"]\n[inputs.name]\ntype = \"string\"\nexample = \"MyCard\"\n",
				&format!("export const myCard = \"{version}\";\n"),
			),
			("plain", "target = \"src/app\"\n", "export const plain = 1;\n"),
		],
	)
}

fn project() -> Result<(tempfile::TempDir, Engine), Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	fs::create_dir(dir.path().join("src"))?;
	let engine = Engine::builder().user_config(UserConfig::default()).open(dir.path())?;
	Ok((dir, engine))
}

fn named(name: &str) -> Values {
	Values::from([("name".to_owned(), Value::String(name.to_owned()))])
}

fn plan(
	engine: &Engine,
	pack: &Pack,
	required: &[Pack],
	piece: &str,
	inputs: &Values,
) -> Result<cuilo_core::plan::Plan<Validated>, EngineError> {
	engine.plan(&PieceRequest {
		pack,
		required,
		piece,
		inputs,
		variant: None,
		target: None,
		granted: None,
		force: false,
		wire: false,
	})
}

fn update(
	engine: &Engine,
	pack: &Pack,
	required: &[Pack],
	packs: &[Pack],
) -> Result<cuilo_core::plan::Plan<Validated>, EngineError> {
	engine.plan_update(
		&UpdateRequest {
			pack,
			required,
			granted: None,
			on_conflict: OnConflict::Refuse,
			force: false,
			migrate: true,
		},
		packs,
	)
}

fn lockfile(root: &Path) -> Result<Lockfile, Box<dyn Error>> {
	Ok(Lockfile::parse(&fs::read_to_string(root.join("cuilo.lock"))?)?)
}

fn paths(plan: &cuilo_core::plan::Plan<Validated>) -> Vec<String> {
	plan.changes().iter().map(|change| change.path.to_string()).collect()
}

/// A project with `app/card` added, and with it `acme-base/button`, from `app` 1.0.0 and `acme-base` 1.3.0.
fn with_card() -> Result<(tempfile::TempDir, Engine), Box<dyn Error>> {
	let (dir, engine) = project()?;
	engine.apply(plan(
		&engine,
		&app("1.0.0", "^1.2")?,
		&[base("1.3.0")?],
		"card",
		&named("Profile"),
	)?)?;
	Ok((dir, engine))
}

#[test]
fn a_piece_should_bring_the_piece_it_requires_from_a_required_pack_and_record_both_packs() -> TestResult {
	let (dir, engine) = project()?;
	let app = app("1.0.0", "^1.2")?;
	let base = base("1.3.0")?;

	let first = plan(&engine, &app, std::slice::from_ref(&base), "card", &named("Profile"))?;
	assert_eq!(first.summary(), "add app/card (with acme-base/button)");
	assert_eq!(paths(&first), ["src/base/button.ts", "src/app/profile.ts"]);
	assert_eq!(
		first.notes()[0].message,
		"pins `acme-base` 1.3.0 from `@acme/base@v1.3.0`, which `app 1.0.0` (^1.2) requires"
	);
	engine.apply(first)?;
	let lock = lockfile(dir.path())?;
	let second = plan(&engine, &app, &[base], "card", &named("Other"))?;

	let records: Vec<String> = lock
		.packs
		.iter()
		.map(|pack| {
			format!(
				"{} {} {}",
				pack.name,
				pack.version,
				pack.source.as_deref().unwrap_or_default()
			)
		})
		.collect();
	assert_eq!(
		records,
		["acme-base 1.3.0 @acme/base@v1.3.0", "app 1.0.0 path:./packs/app"]
	);
	let edge = &lock.packs[1].requires[0];
	assert_eq!(
		(edge.source.to_string(), edge.range.to_string(), edge.name.as_str()),
		("@acme/base".to_owned(), "^1.2".to_owned(), "acme-base")
	);
	let instances: Vec<String> = lock
		.instances
		.iter()
		.map(|instance| format!("{}/{} {}", instance.pack, instance.piece, instance.pack_version))
		.collect();
	assert_eq!(instances, ["acme-base/button 1.3.0", "app/card 1.0.0"]);
	assert_eq!(Lockfile::parse(&lock.to_toml())?, lock);
	assert_eq!(second.summary(), "add app/card");
	Ok(())
}

#[test]
fn each_pack_should_write_only_where_its_own_permissions_allow() -> TestResult {
	let (_dir, engine) = project()?;
	let outside = pack(
		"acme-base",
		"1.3.0",
		"@acme/base@v1.3.0",
		"src/base/**",
		&[],
		&[("button", "target = \"src/app\"\n", "export const button = 1;\n")],
	)?;

	let Err(EngineError::Rejected(rejected)) =
		plan(&engine, &app("1.0.0", "^1.2")?, &[outside], "card", &named("Profile"))
	else {
		return Err("the plan should be rejected".into());
	};

	assert_eq!(rejected.problems.len(), 1);
	assert_eq!(rejected.problems[0].path.as_str(), "src/app/button.ts");
	assert_eq!(rejected.problems[0].kind, ProblemKind::NotDeclared);
	assert_eq!(
		rejected.problems[0].message,
		"the required pack `acme-base` does not declare permission to write here"
	);
	Ok(())
}

#[test]
fn a_dependency_of_a_required_piece_should_need_only_its_own_pack_s_permission() -> TestResult {
	let (_dir, engine) = project()?;
	let mut app = app("1.0.0", "^1.2")?;
	let files = BTreeMap::from([
		(
			"pack.toml".to_owned(),
			b"schema_version = 1\nname = \"app\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/app/**\"]\n[requires]\n\"@acme/base\" = \"^1.2\"\n".to_vec(),
		),
		(
			"pieces/card/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"card\"\ntarget = \"src/app\"\nrequires = [\"@acme/base/button\"]\n".to_vec(),
		),
		("pieces/card/files/card.ts".to_owned(), b"export const card = 1;\n".to_vec()),
	]);
	app = Pack::from_files(files)?.with_source(app.source().unwrap_or_default());
	let base = pack(
		"acme-base",
		"1.3.0",
		"@acme/base@v1.3.0",
		"src/base/**",
		&[],
		&[(
			"button",
			"target = \"src/base\"\n[[dependencies]]\necosystem = \"npm\"\nname = \"clsx\"\nversion = \"^2.1\"\n",
			"export const button = 1;\n",
		)],
	)?;

	let plan = plan(&engine, &app, &[base], "card", &Values::new())?;

	assert_eq!(plan.dependencies()[0].name, "clsx");
	Ok(())
}

#[test]
fn a_plan_should_be_refused_without_the_required_packs_or_with_one_out_of_range() -> TestResult {
	let (_dir, engine) = project()?;
	let app = app("1.0.0", "^1.2")?;

	let missing = plan(&engine, &app, &[], "card", &named("Profile"))
		.map(|_| ())
		.unwrap_err();
	let out_of_range = plan(&engine, &app, &[base("2.0.0")?], "card", &named("Profile"))
		.map(|_| ())
		.unwrap_err();

	assert_eq!(
		missing.to_string(),
		"`app 1.0.0` requires `@acme/base` ^1.2, which was not resolved for this plan"
	);
	assert_eq!(
		out_of_range.to_string(),
		"`app 1.0.0` requires `@acme/base` ^1.2, but the plan has `acme-base 2.0.0`"
	);
	Ok(())
}

#[test]
fn packs_that_require_each_other_should_be_refused() -> TestResult {
	let (_dir, engine) = project()?;
	let cyclic = pack(
		"acme-base",
		"1.3.0",
		"@acme/base@v1.3.0",
		"src/base/**",
		&[("@acme/app", "^1")],
		&[("button", "target = \"src/base\"\n", "export const button = 1;\n")],
	)?;
	let app = app("1.0.0", "^1.2")?.with_source("@acme/app");

	let error = plan(&engine, &app, &[cyclic], "card", &named("Profile"))
		.map(|_| ())
		.unwrap_err();

	assert_eq!(
		error.to_string(),
		"packs require each other: `app` → `acme-base` → `app`"
	);
	Ok(())
}

#[test]
fn an_update_that_breaks_a_dependent_s_range_should_be_refused_and_explained() -> TestResult {
	let (_dir, engine) = with_card()?;
	let packs = [app("1.0.0", "^1.2")?, base("1.3.0")?];

	let error = update(&engine, &base("2.0.0")?, &[], &packs).map(|_| ()).unwrap_err();

	assert!(matches!(error, EngineError::BreaksDependent { .. }), "{error:?}");
	assert_eq!(
		error.to_string(),
		"cannot move `acme-base` to 2.0.0: `app 1.0.0` requires `@acme/base` ^1.2; keep `acme-base` within ^1.2, or first update `app 1.0.0` to a version that accepts 2.0.0"
	);
	Ok(())
}

#[test]
fn an_update_within_the_dependents_ranges_should_move_the_required_pack() -> TestResult {
	let (dir, engine) = with_card()?;
	let packs = [app("1.0.0", "^1.2")?, base("1.3.0")?];

	let plan = update(&engine, &base("1.4.0")?, &[], &packs)?;
	assert_eq!(plan.summary(), "update acme-base 1.3.0 → 1.4.0");
	engine.apply(plan)?;

	assert_eq!(
		fs::read_to_string(dir.path().join("src/base/button.ts"))?,
		"export const button = \"1.4.0\";\n"
	);
	assert_eq!(
		lockfile(dir.path())?
			.pack(&cuilo_core::model::Name::new("acme-base")?)
			.map(|pack| pack.version.to_string()),
		Some("1.4.0".to_owned())
	);
	Ok(())
}

#[test]
fn a_required_pack_the_project_has_no_pieces_from_should_move_by_its_record_alone() -> TestResult {
	let (dir, engine) = project()?;
	let app = app("1.0.0", "^1.2")?;
	engine.apply(plan(&engine, &app, &[base("1.3.0")?], "plain", &Values::new())?)?;

	let plan = update(&engine, &base("1.4.0")?, &[], &[app, base("1.3.0")?])?;
	assert!(plan.instances().is_empty() && plan.changes().is_empty());
	engine.apply(plan)?;

	let versions: Vec<String> = lockfile(dir.path())?
		.packs
		.iter()
		.map(|pack| format!("{} {}", pack.name, pack.version))
		.collect();
	assert_eq!(versions, ["acme-base 1.4.0", "app 1.0.0"]);
	Ok(())
}

#[test]
fn updating_a_pack_should_update_the_required_pack_it_moves_in_the_same_plan() -> TestResult {
	let (dir, engine) = with_card()?;
	let packs = [app("1.0.0", "^1.2")?, base("1.3.0")?];

	let plan = update(&engine, &app("2.0.0", "^2.0")?, &[base("2.0.0")?], &packs)?;
	assert_eq!(
		plan.summary(),
		"update app 1.0.0 → 2.0.0 (with acme-base 1.3.0 → 2.0.0)"
	);
	engine.apply(plan)?;
	let lock = lockfile(dir.path())?;

	assert_eq!(
		fs::read_to_string(dir.path().join("src/base/button.ts"))?,
		"export const button = \"2.0.0\";\n"
	);
	assert_eq!(
		fs::read_to_string(dir.path().join("src/app/profile.ts"))?,
		"export const profile = \"2.0.0\";\n"
	);
	let versions: Vec<String> = lock
		.packs
		.iter()
		.map(|pack| format!("{} {}", pack.name, pack.version))
		.collect();
	assert_eq!(versions, ["acme-base 2.0.0", "app 2.0.0"]);
	assert_eq!(lock.packs[1].requires[0].range.to_string(), "^2.0");
	Ok(())
}

#[test]
fn a_co_update_should_take_out_a_patch_inserted_into_a_required_piece_s_region_before_that_region() -> TestResult {
	let block = |declaration: &str| {
		format!(
			"[[patches]]\nkind = \"css_block\"\nfile = \"src/app.css\"\nblock = [\".card\"]\ndeclarations = [\"{declaration}\"]\n"
		)
	};
	let base = |version: &str, padding: &str| {
		pack(
			"acme-base",
			version,
			&format!("@acme/base@v{version}"),
			"src/**",
			&[],
			&[(
				"frame",
				&format!("target = \"src/base\"\n{}", block(&format!("padding: {padding}"))),
				"export const frame = 1;\n",
			)],
		)
	};
	let app = |version: &str, range: &str, color: &str| {
		pack(
			"app",
			version,
			"path:./packs/app",
			"src/**",
			&[("@acme/base", range)],
			&[(
				"card",
				&format!(
					"target = \"src/app\"\nrequires = [\"@acme/base/frame\"]\n{}",
					block(&format!("color: {color}"))
				),
				"export const card = 1;\n",
			)],
		)
	};
	let (dir, engine) = project()?;
	fs::write(dir.path().join("src/app.css"), "body {}\n")?;
	let packs = [app("1.0.0", "^1.0", "red")?, base("1.0.0", "0")?];
	engine.apply(plan(&engine, &packs[0], &packs[1..], "card", &Values::new())?)?;
	assert_eq!(
		fs::read_to_string(dir.path().join("src/app.css"))?,
		"body {}\n\n.card {\n  padding: 0;\n  color: red;\n}\n"
	);

	let plan = update(
		&engine,
		&app("2.0.0", "^2.0", "blue")?,
		&[base("2.0.0", "1px")?],
		&packs,
	)?;
	assert!(
		plan.notes().iter().all(|note| !note.message.contains("you edited")),
		"{:?}",
		plan.notes()
	);
	engine.apply(plan)?;

	assert_eq!(
		fs::read_to_string(dir.path().join("src/app.css"))?,
		"body {}\n\n.card {\n  padding: 1px;\n  color: blue;\n}\n"
	);
	Ok(())
}

#[test]
fn adding_a_pack_that_needs_another_version_of_a_used_pack_should_say_to_update_it_first() -> TestResult {
	let (_dir, engine) = with_card()?;
	let tools = pack(
		"tools",
		"1.0.0",
		"path:./packs/tools",
		"src/tools/**",
		&[("@acme/base", "^1.5")],
		&[("tool", "target = \"src/tools\"\n", "export const tool = 1;\n")],
	)?;

	let error = plan(&engine, &tools, &[base("1.6.0")?], "tool", &Values::new())
		.map(|_| ())
		.unwrap_err();

	assert_eq!(
		error.to_string(),
		"`tools 1.0.0` requires `@acme/base` ^1.5, which resolves to `acme-base` 1.6.0, but the project has pieces from `acme-base` 1.3.0; update them first with `cuilo update acme-base --from @acme/base@v1.6.0`"
	);
	Ok(())
}

#[test]
fn a_required_pack_nothing_needs_any_more_should_leave_the_lockfile() -> TestResult {
	let (dir, engine) = project()?;
	engine.apply(plan(
		&engine,
		&app("1.0.0", "^1.2")?,
		&[base("1.3.0")?],
		"plain",
		&Values::new(),
	)?)?;
	assert_eq!(lockfile(dir.path())?.packs.len(), 2);
	let without = pack(
		"app",
		"1.1.0",
		"path:./packs/app",
		"src/app/**",
		&[],
		&[("plain", "target = \"src/app\"\n", "export const plain = 1;\n")],
	)?;

	let plan = update(&engine, &without, &[], &[app("1.0.0", "^1.2")?])?;
	let notes: Vec<&str> = plan.notes().iter().map(|note| note.message.as_str()).collect();
	assert_eq!(
		notes,
		["no pack requires `acme-base` any more and the project has no pieces from it, so cuilo.lock drops it"]
	);
	engine.apply(plan)?;

	let names: Vec<String> = lockfile(dir.path())?
		.packs
		.iter()
		.map(|pack| pack.name.to_string())
		.collect();
	assert_eq!(names, ["app"]);
	Ok(())
}
