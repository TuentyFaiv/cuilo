//! `cuilo pack propose` in the engine: edits to generated files mapped onto the pack's templates, proven by rendering
//! them again, and what it leaves out.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::Path;

use cuilo_core::engine::{Proposal, RemoveTarget, SkippedKind};
use cuilo_core::model::Digest;
use cuilo_core::{Engine, Pack, PieceRequest, UserConfig, Value, Values};

type TestResult = Result<(), Box<dyn Error>>;

const REACT: &str = "pieces/card/files/react/my-card/my-card.tsx";
const SVELTE: &str = "pieces/card/files/svelte/my-card/my-card.svelte";

const CARD_TSX: &str = "// A card.\nexport interface MyCardProps {\n\ttitle: string;\n}\n\nexport function MyCard({ title }: MyCardProps) {\n\t// @cuilo if styled\n\tconst className = \"my-card\";\n\t// @cuilo end\n\treturn <div>{title}</div>;\n}\n\nexport default MyCard;\n";
const CARD_SVELTE: &str = "<script lang=\"ts\">\n\tlet { title }: { title: string } = $props();\n</script>\n\n<h2 class=\"my-card\">{title}</h2>\n";

/// `kit` 1.0.0 with `card`: a React or Svelte component named by `name`, whose plural is `plural`, that registers
/// itself in `src/index.ts`.
fn kit(react: &str) -> Result<Pack, Box<dyn Error>> {
	kit_with(react, CARD_SVELTE)
}

/// [`kit`] with the Svelte template `svelte`.
fn kit_with(react: &str, svelte: &str) -> Result<Pack, Box<dyn Error>> {
	Ok(Pack::from_files(BTreeMap::from([
		(
			"pack.toml".to_owned(),
			b"schema_version = 1\nname = \"kit\"\nversion = \"1.0.0\"\n[permissions]\nwrite = [\"src/**\"]\n".to_vec(),
		),
		(
			"pieces/card/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"card\"\ntarget = \"src/cards\"\n\n[inputs.name]\ntype = \"string\"\nexample = \"MyCard\"\n\n[inputs.plural]\ntype = \"string\"\nexample = \"MyCards\"\ndefault = { from = \"name\", transform = \"plural\" }\n\n[inputs.styled]\ntype = \"bool\"\ndefault = false\n\n[[variants]]\nname = \"react\"\n\n[[variants]]\nname = \"svelte\"\n\n[[patches]]\nkind = \"anchor\"\nfile = \"src/index.ts\"\nanchor = \"// @cuilo:cards\"\nposition = \"before\"\ninsert = \"registry.push('my-card');\"\n"
				.to_vec(),
		),
		(REACT.to_owned(), react.as_bytes().to_vec()),
		(SVELTE.to_owned(), svelte.as_bytes().to_vec()),
		(
			"pieces/registry/piece.toml".to_owned(),
			b"schema_version = 1\nname = \"registry\"\ntarget = \"src\"\n".to_vec(),
		),
		(
			"pieces/registry/files/index.ts".to_owned(),
			INDEX.as_bytes().to_vec(),
		),
	]))?
	.with_source("path:./packs/kit"))
}

/// The file with the anchor `card` inserts before, which `registry` generates.
const INDEX: &str = "export const registry = [];\n// @cuilo:cards\n";

/// A project with `src/index.ts`, holding the anchor `card` inserts before.
fn project() -> Result<(tempfile::TempDir, Engine), Box<dyn Error>> {
	let (dir, engine) = empty()?;
	fs::write(dir.path().join("src/index.ts"), INDEX)?;
	Ok((dir, engine))
}

/// A project with an empty `src`.
fn empty() -> Result<(tempfile::TempDir, Engine), Box<dyn Error>> {
	configured("{}")
}

/// A project with an empty `src` and `config` as its `cuilo.json`.
fn configured(config: &str) -> Result<(tempfile::TempDir, Engine), Box<dyn Error>> {
	let dir = tempfile::tempdir()?;
	fs::create_dir(dir.path().join("src"))?;
	fs::write(dir.path().join("cuilo.json"), config)?;
	let engine = Engine::builder().user_config(UserConfig::default()).open(dir.path())?;
	Ok((dir, engine))
}

fn named(name: &str) -> Values {
	Values::from([("name".to_owned(), Value::String(name.to_owned()))])
}

fn add(engine: &Engine, pack: &Pack, name: &str, variant: &str) -> TestResult {
	let inputs = named(name);
	engine.apply(engine.plan(&PieceRequest {
		pack,
		required: &[],
		piece: "card",
		inputs: &inputs,
		variant: Some(variant),
		target: None,
		granted: None,
		force: false,
		wire: false,
	})?)?;
	Ok(())
}

fn propose(engine: &Engine, pack: &Pack, target: RemoveTarget<'_>) -> Result<Proposal, Box<dyn Error>> {
	Ok(engine.propose(target, std::slice::from_ref(pack))?)
}

fn piece(name: &str) -> RemoveTarget<'_> {
	RemoveTarget::Piece {
		piece: "card",
		name: Some(name),
	}
}

fn edit(root: &Path, path: &str, from: &str, to: &str) -> TestResult {
	let file = root.join(path);
	let text = fs::read_to_string(&file)?;
	assert!(text.contains(from), "`{path}` has no `{from}`:\n{text}");
	fs::write(&file, text.replacen(from, to, 1))?;
	Ok(())
}

/// What `pack`'s `card` generates in a new project with `name` and `variant`, at `path`.
fn generated(pack: &Pack, name: &str, variant: &str, path: &str) -> Result<String, Box<dyn Error>> {
	let (dir, engine) = project()?;
	add(&engine, pack, name, variant)?;
	Ok(fs::read_to_string(dir.path().join(path))?)
}

const USER_CARD: &str = "src/cards/user-card/user-card.tsx";

/// The lines a unified diff adds or removes.
fn changed_lines(diff: &str) -> usize {
	diff
		.lines()
		.filter(|line| line.starts_with(['+', '-']) && !line.starts_with("+++") && !line.starts_with("---"))
		.count()
}

#[test]
fn edits_should_map_onto_the_template_and_render_back_to_the_file() -> TestResult {
	let pack = kit(CARD_TSX)?;
	let (dir, engine) = project()?;
	add(&engine, &pack, "UserCard", "react")?;
	let root = dir.path();
	edit(root, USER_CARD, "// A card.\n", "")?;
	edit(
		root,
		USER_CARD,
		"\ttitle: string;\n",
		"\ttitle: string; // shown in user-card\n\tsubtitle?: string;\n",
	)?;
	edit(
		root,
		USER_CARD,
		"UserCardProps) {\n",
		"UserCardProps) {\n\tconst x = 1;\n",
	)?;
	edit(root, USER_CARD, "</div>;\n}\n", "</div>;\n} // see MyCard\n")?;
	edit(
		root,
		USER_CARD,
		"export default UserCard;\n",
		"export default UserCard;\nexport const userCards: UserCardProps[] = [];\n",
	)?;

	let proposal = propose(&engine, &pack, piece("user-card"))?;

	let [template] = proposal.templates.as_slice() else {
		panic!("{proposal:#?}");
	};
	assert_eq!(template.path, REACT);
	assert_eq!(
		template.after,
		"export interface MyCardProps {\n\ttitle: string; // shown in my-card\n\tsubtitle?: string;\n}\n\nexport function MyCard({ title }: MyCardProps) {\n\t// @cuilo if styled\n\tconst className = \"my-card\";\n\t// @cuilo end\n\treturn <div>{title}</div>;\n}\n\nexport default MyCard;\nexport const myCards: MyCardProps[] = [];\n"
	);
	let lines: Vec<usize> = template.hunks.iter().map(|hunk| hunk.line).collect();
	assert_eq!(lines, [1, 2, 12]);
	let substituted: Vec<(&str, &str, &str)> = template
		.hunks
		.iter()
		.flat_map(|hunk| &hunk.substitutions)
		.map(|each| (each.input.as_str(), each.value.as_str(), each.example.as_str()))
		.collect();
	assert_eq!(
		substituted,
		[
			("name", "user-card", "my-card"),
			("plural", "userCards", "myCards"),
			("name", "UserCard", "MyCard")
		]
	);
	let reasons: Vec<(usize, &str)> = proposal
		.hand_edits
		.iter()
		.map(|edit| (edit.line, edit.reason.as_str()))
		.collect();
	assert_eq!(reasons.len(), 2, "{reasons:?}");
	assert_eq!(reasons[0].0, 7);
	assert!(reasons[0].1.contains("ambiguous"), "{reasons:?}");
	assert_eq!(reasons[1].0, 9);
	assert!(reasons[1].1.contains("does not render back"), "{reasons:?}");
	assert!(
		proposal.hand_edits[0]
			.diff
			.contains("@@ -4,4 +4,5 @@\n }\n \n export function UserCard({ title }: UserCardProps) {\n+\tconst x = 1;\n \treturn <div>{title}</div>;\n"),
		"{}",
		proposal.hand_edits[0].diff
	);
	assert!(
		template.diff.starts_with(&format!(
			"diff --git a/{REACT} b/{REACT}\n--- a/{REACT}\n+++ b/{REACT}\n@@ -1,6 +1,6 @@\n-// A card.\n"
		)),
		"{}",
		template.diff
	);
	assert!(
		proposal
			.patch()
			.contains("# Needs a hand edit, not in the patch:\n#   src/cards/user-card/user-card.tsx:7 ")
	);

	let patched = kit(&template.after)?;
	let file = fs::read_to_string(root.join(USER_CARD))?;
	let without_hand_edits = file.replace("\tconst x = 1;\n", "").replace("} // see MyCard\n", "}\n");
	assert_eq!(generated(&patched, "UserCard", "react", USER_CARD)?, without_hand_edits);
	Ok(())
}

#[test]
fn a_variant_should_map_onto_its_own_templates() -> TestResult {
	let pack = kit(CARD_TSX)?;
	let (dir, engine) = project()?;
	add(&engine, &pack, "UserCard", "react")?;
	add(&engine, &pack, "ProfileCard", "svelte")?;
	let svelte = "src/cards/profile-card/profile-card.svelte";
	edit(
		dir.path(),
		svelte,
		"class=\"profile-card\"",
		"class=\"profile-card title\"",
	)?;

	let proposal = propose(&engine, &pack, piece("ProfileCard"))?;

	let paths: Vec<&str> = proposal
		.templates
		.iter()
		.map(|template| template.path.as_str())
		.collect();
	assert_eq!(paths, [SVELTE]);
	assert_eq!(
		proposal.templates[0].after,
		CARD_SVELTE.replace("class=\"my-card\"", "class=\"my-card title\"")
	);
	assert_eq!(
		proposal.pieces[0].variant.as_ref().map(cuilo_core::model::Name::as_str),
		Some("svelte")
	);
	assert_eq!(
		generated(
			&kit_with(CARD_TSX, &proposal.templates[0].after)?,
			"ProfileCard",
			"svelte",
			svelte
		)?,
		fs::read_to_string(dir.path().join(svelte))?
	);
	assert_eq!(proposal.file_name(), format!("kit-{}.patch", proposal.pieces[0].id));
	Ok(())
}

#[test]
fn inserted_text_new_files_and_deleted_files_should_not_be_proposed() -> TestResult {
	let pack = kit(CARD_TSX)?;
	let (dir, engine) = project()?;
	add(&engine, &pack, "UserCard", "react")?;
	let root = dir.path();
	edit(
		root,
		"src/index.ts",
		"registry.push('user-card');",
		"registry.push('user-card', 2);",
	)?;
	fs::write(
		root.join("src/cards/user-card/user-card.test.tsx"),
		"test('x', () => {});\n",
	)?;
	fs::write(root.join("src/cards/notes.md"), "not the piece's own folder\n")?;

	let edited = propose(&engine, &pack, piece("UserCard"))?;
	fs::remove_file(root.join(USER_CARD))?;
	let deleted = propose(&engine, &pack, piece("UserCard"))?;

	assert!(
		edited.templates.is_empty() && edited.hand_edits.is_empty(),
		"{edited:#?}"
	);
	let skipped: Vec<(SkippedKind, &str)> = edited
		.skipped
		.iter()
		.map(|skipped| (skipped.kind, skipped.file.as_str()))
		.collect();
	assert_eq!(
		skipped,
		[
			(SkippedKind::Region, "src/index.ts"),
			(SkippedKind::NewFile, "src/cards/user-card/user-card.test.tsx")
		]
	);
	assert!(
		edited.skipped[0]
			.reason
			.contains("patches write that text, not templates")
	);
	assert_eq!(deleted.skipped[0].kind, SkippedKind::Deleted);
	assert_eq!(deleted.skipped[0].file.as_str(), USER_CARD);
	Ok(())
}

#[test]
fn text_another_piece_inserted_should_not_count_as_an_edit() -> TestResult {
	let pack = kit(CARD_TSX)?;
	let (dir, engine) = empty()?;
	let none = Values::new();
	engine.apply(engine.plan(&PieceRequest {
		pack: &pack,
		required: &[],
		piece: "registry",
		inputs: &none,
		variant: None,
		target: None,
		granted: None,
		force: false,
		wire: false,
	})?)?;
	add(&engine, &pack, "UserCard", "react")?;
	let index = dir.path().join("src/index.ts");
	assert!(fs::read_to_string(&index)?.contains("registry.push('user-card');"));
	edit(
		dir.path(),
		"src/index.ts",
		"// @cuilo:cards\n",
		"// @cuilo:cards\nexport default registry;\n",
	)?;

	let proposal = propose(
		&engine,
		&pack,
		RemoveTarget::Piece {
			piece: "registry",
			name: None,
		},
	)?;

	let [template] = proposal.templates.as_slice() else {
		panic!("{proposal:#?}");
	};
	assert_eq!(template.path, "pieces/registry/files/index.ts");
	assert_eq!(template.after, format!("{INDEX}export default registry;\n"));
	assert_eq!(template.hunks[0].line, 4);
	assert!(
		proposal.hand_edits.is_empty() && proposal.skipped.is_empty(),
		"{proposal:#?}"
	);
	Ok(())
}

#[test]
fn pieces_of_a_pack_should_share_an_edit_and_not_overwrite_each_other() -> TestResult {
	let pack = kit(CARD_TSX)?;
	let (dir, engine) = project()?;
	add(&engine, &pack, "UserCard", "react")?;
	add(&engine, &pack, "TeamCard", "react")?;
	let root = dir.path();
	for (file, name, base) in [
		(USER_CARD, "UserCard", "A"),
		("src/cards/team-card/team-card.tsx", "TeamCard", "B"),
	] {
		edit(root, file, "// A card.\n", "")?;
		edit(
			root,
			file,
			&format!("export default {name};\n"),
			&format!("export default {name}; // {base}\n"),
		)?;
	}

	let proposal = propose(&engine, &pack, RemoveTarget::Pack("kit"))?;

	assert_eq!(proposal.pieces.len(), 2);
	let [template] = proposal.templates.as_slice() else {
		panic!("{proposal:#?}");
	};
	assert!(
		template.after.starts_with("export interface MyCardProps {\n"),
		"{}",
		template.after
	);
	assert_eq!(template.hunks.len(), 3, "{:#?}", template.hunks);
	let [conflict] = proposal.hand_edits.as_slice() else {
		panic!("{proposal:#?}");
	};
	assert!(conflict.reason.contains("another piece's edit"), "{}", conflict.reason);
	assert_eq!(proposal.file_name(), "kit.patch");
	Ok(())
}

#[test]
fn a_crlf_checkout_should_count_as_unedited_and_keep_the_templates_line_feeds() -> TestResult {
	let pack = kit(CARD_TSX)?;
	let (dir, engine) = project()?;
	add(&engine, &pack, "UserCard", "react")?;
	for path in [USER_CARD, "src/index.ts"] {
		let file = dir.path().join(path);
		fs::write(&file, fs::read_to_string(&file)?.replace('\n', "\r\n"))?;
	}

	let checkout = propose(&engine, &pack, piece("UserCard"))?;
	edit(
		dir.path(),
		USER_CARD,
		"export default UserCard;\r\n",
		"export default UserCard;\r\nexport const userCards: UserCardProps[] = [];\r\n",
	)?;
	let edited = propose(&engine, &pack, piece("UserCard"))?;

	assert!(checkout.is_empty(), "{checkout:#?}");
	let [template] = edited.templates.as_slice() else {
		panic!("{edited:#?}");
	};
	assert_eq!(
		template.after,
		format!("{CARD_TSX}export const myCards: MyCardProps[] = [];\n")
	);
	assert!(edited.hand_edits.is_empty(), "{edited:#?}");
	assert_eq!(changed_lines(&template.diff), 1, "{}", template.diff);
	Ok(())
}

#[test]
fn an_lf_checkout_of_a_crlf_template_should_count_as_unedited_and_keep_its_crlf() -> TestResult {
	let svelte = CARD_SVELTE.replace('\n', "\r\n");
	let pack = kit_with(CARD_TSX, &svelte)?;
	let (dir, engine) = project()?;
	add(&engine, &pack, "ProfileCard", "svelte")?;
	let path = "src/cards/profile-card/profile-card.svelte";
	let file = dir.path().join(path);
	let generated = fs::read_to_string(&file)?;
	assert!(generated.contains("\r\n"), "{generated:?}");
	fs::write(&file, generated.replace("\r\n", "\n"))?;

	let checkout = propose(&engine, &pack, piece("ProfileCard"))?;
	edit(
		dir.path(),
		path,
		"class=\"profile-card\"",
		"class=\"profile-card title\"",
	)?;
	let edited = propose(&engine, &pack, piece("ProfileCard"))?;

	assert!(checkout.is_empty(), "{checkout:#?}");
	let [template] = edited.templates.as_slice() else {
		panic!("{edited:#?}");
	};
	assert_eq!(
		template.after,
		svelte.replace("class=\"my-card\"", "class=\"my-card title\"")
	);
	assert_eq!(changed_lines(&template.diff), 2, "{}", template.diff);
	Ok(())
}

#[test]
fn pieces_of_a_pack_should_not_join_a_last_line_without_a_line_feed_to_another_pieces_lines() -> TestResult {
	let pack = kit(CARD_TSX)?;
	let (dir, engine) = project()?;
	add(&engine, &pack, "UserCard", "react")?;
	add(&engine, &pack, "TeamCard", "react")?;
	let root = dir.path();
	let team = "src/cards/team-card/team-card.tsx";
	edit(
		root,
		USER_CARD,
		"export default UserCard;\n",
		"export default UserCard;",
	)?;
	edit(
		root,
		team,
		"export default TeamCard;\n",
		"export default TeamCard;\nexport const ready = true;\n",
	)?;

	let proposal = propose(&engine, &pack, RemoveTarget::Pack("kit"))?;

	let [template] = proposal.templates.as_slice() else {
		panic!("{proposal:#?}");
	};
	assert!(!template.after.contains("MyCard;export"), "{}", template.after);
	let [hand] = proposal.hand_edits.as_slice() else {
		panic!("{proposal:#?}");
	};
	assert_eq!(hand.file.as_str(), team);
	let patched = kit(&template.after)?;
	assert_eq!(
		generated(&patched, "UserCard", "react", USER_CARD)?,
		fs::read_to_string(root.join(USER_CARD))?
	);
	Ok(())
}

#[test]
fn a_new_import_with_the_extension_the_import_style_adds_should_need_a_hand_edit() -> TestResult {
	let pack = kit(CARD_TSX)?;
	let (dir, engine) = configured(r#"{"stack": {"import_style": ["imports-js"]}}"#)?;
	fs::write(dir.path().join("src/index.ts"), INDEX)?;
	add(&engine, &pack, "UserCard", "react")?;
	edit(
		dir.path(),
		USER_CARD,
		"// A card.\n",
		"import { format } from \"./format.js\";\n// A card.\n",
	)?;

	let proposal = propose(&engine, &pack, piece("UserCard"))?;

	assert!(proposal.templates.is_empty(), "{proposal:#?}");
	let [hand] = proposal.hand_edits.as_slice() else {
		panic!("{proposal:#?}");
	};
	assert_eq!(hand.line, 1);
	assert!(
		hand.reason.contains("`./format.js`") && hand.reason.contains("import style"),
		"{}",
		hand.reason
	);
	Ok(())
}

#[test]
fn propose_should_map_the_edits_and_note_a_pack_that_cuilo_lock_records_from_another_source() -> TestResult {
	let pack = kit(CARD_TSX)?;
	let (dir, engine) = project()?;
	add(&engine, &pack, "UserCard", "react")?;
	edit(
		dir.path(),
		USER_CARD,
		"export default UserCard;\n",
		"export default UserCard;\nexport const userCards: UserCardProps[] = [];\n",
	)?;
	let lock = dir.path().join("cuilo.lock");
	let text = fs::read_to_string(&lock)?;
	assert!(text.contains("source = \"path:./packs/kit\""), "{text}");
	fs::write(
		&lock,
		text.replace("source = \"path:./packs/kit\"", "source = \"gh:evil/x@v1.0.0\""),
	)?;

	let proposal = propose(&engine, &pack, piece("UserCard"))?;

	let [template] = proposal.templates.as_slice() else {
		panic!("{proposal:#?}");
	};
	assert_eq!(
		template.after,
		format!("{CARD_TSX}export const myCards: MyCardProps[] = [];\n")
	);
	assert_eq!(proposal.source.as_deref(), Some("path:./packs/kit"));
	assert_eq!(
		proposal
			.recorded_source
			.as_ref()
			.map(|recorded| recorded.source.as_deref()),
		Some(Some("gh:evil/x@v1.0.0"))
	);
	let mismatch = proposal.source_mismatch().ok_or("no mismatch")?;
	assert_eq!(
		mismatch,
		"cuilo.lock records `kit` 1.0.0 from `gh:evil/x@v1.0.0`, but cuilo loaded it from `path:./packs/kit`"
	);
	let [note] = proposal.notes.as_slice() else {
		panic!("{proposal:#?}");
	};
	assert_eq!(note.path.as_str(), "cuilo.lock");
	assert!(
		note.message.starts_with(&mismatch) && note.message.contains("may have been edited"),
		"{}",
		note.message
	);
	let agreeing = propose(
		&engine,
		&pack.clone().with_source("gh:evil/x@v1.0.0"),
		piece("UserCard"),
	)?;
	assert!(
		agreeing.recorded_source.is_none() && agreeing.notes.is_empty(),
		"{agreeing:#?}"
	);
	Ok(())
}

#[test]
fn pieces_built_from_registry_items_should_be_listed_as_not_proposable() -> TestResult {
	let pack = kit(CARD_TSX)?
		.with_digest(Digest::of(b"registry items"))
		.with_source("registry:https://ui.example/r/card.json");
	let (dir, engine) = project()?;
	add(&engine, &pack, "UserCard", "react")?;
	edit(
		dir.path(),
		USER_CARD,
		"export default UserCard;\n",
		"export default UserCard; // edited\n",
	)?;

	let proposal = propose(&engine, &pack, piece("UserCard"))?;

	assert!(
		proposal.templates.is_empty() && proposal.hand_edits.is_empty(),
		"{proposal:#?}"
	);
	let skipped: Vec<(SkippedKind, &str)> = proposal
		.skipped
		.iter()
		.map(|skipped| (skipped.kind, skipped.file.as_str()))
		.collect();
	assert_eq!(skipped, [(SkippedKind::RegistryItem, USER_CARD)]);
	assert!(
		proposal.skipped[0]
			.reason
			.contains("registry item `registry:https://ui.example/r/card.json`"),
		"{}",
		proposal.skipped[0].reason
	);
	assert!(!proposal.patchable());
	assert_eq!(proposal.pieces.len(), 1);
	Ok(())
}

#[test]
fn propose_should_say_what_it_cannot_find() -> TestResult {
	let pack = kit(CARD_TSX)?;
	let (_dir, engine) = project()?;
	add(&engine, &pack, "UserCard", "react")?;

	let unknown = engine
		.propose(piece("Other"), std::slice::from_ref(&pack))
		.unwrap_err()
		.to_string();
	let unloaded = engine
		.propose(piece("UserCard"), &[] as &[Pack])
		.unwrap_err()
		.to_string();
	let clean = propose(&engine, &pack, piece("UserCard"))?;

	assert!(
		unknown.starts_with("no `card` in this project is named `Other`"),
		"{unknown}"
	);
	assert!(unloaded.contains("is not loaded"), "{unloaded}");
	assert!(clean.is_empty());
	Ok(())
}
