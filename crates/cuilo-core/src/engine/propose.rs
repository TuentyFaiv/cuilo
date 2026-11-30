//! `cuilo pack propose`: a project's edits to the files of generated pieces, mapped back onto the templates of the
//! pack version it pinned, each proven by rendering the edited template again, as a patch for the pack's maintainers.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::ops::Range;

use imara_diff::{Algorithm, Diff, InternedInput};
use semver::Version;
use serde::Serialize;

use super::regions::{find, known, without};
use super::remove::{describe, label, matching};
use super::{Engine, EngineError, PackProvider, RemoveTarget};
use crate::imports;
use crate::model::{Digest, ImportStyle, Name, RelPath};
use crate::pack::{Pack, Piece, RenderRequest, Rendered, TemplateContext, render, template_context, variant};
use crate::plan::Note;
use crate::template::{self, Mapped, Op, Rendering, apply_ops, overlap};
use crate::workspace::{FileRecord, Instance, Location, Lockfile, Workspace};

/// The folder of `.cuilo/` that proposals are written to.
const PROPOSALS: &str = "proposals";
/// How the source of a pack built from a registry item starts.
const REGISTRY_SOURCE: &str = "registry:";
/// Lines of context around each hunk of a diff.
const CONTEXT: usize = 3;
/// The most files listed as new in one folder of a piece.
const NEW_FILES: usize = 200;

/// A project's edits to the files of generated pieces, mapped onto the templates of the pack version `cuilo.lock`
/// pins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Proposal {
	/// The pack.
	pub pack: Name,
	/// The version `cuilo.lock` pins, whose templates the edits apply to.
	pub version: Version,
	/// Where cuilo loaded it from, whose repository a pull request goes to.
	pub source: Option<String>,
	/// The source `cuilo.lock` records for the version, when it is not `source`.
	#[serde(skip)]
	pub recorded_source: Option<RecordedSource>,
	/// The pieces whose edits it holds.
	pub pieces: Vec<ProposedPiece>,
	/// Each template the edits change.
	pub templates: Vec<TemplateChange>,
	/// Edits that do not map onto a template, for a maintainer to make by hand.
	pub hand_edits: Vec<HandEdit>,
	/// What it leaves out: edits to text patches inserted into other files, new files, deleted files and files cuilo
	/// cannot compare.
	pub skipped: Vec<Skipped>,
	/// What the user should know that does not stop it, such as a source in `cuilo.lock` that is not the one cuilo
	/// loaded the pack from.
	pub notes: Vec<Note>,
}

/// The source `cuilo.lock` records for a pack version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedSource {
	/// The source; `None` for a folder by its absolute path.
	pub source: Option<String>,
}

/// A piece whose edits a proposal holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProposedPiece {
	/// Its instance id in `cuilo.lock`.
	pub id: String,
	/// `pack/piece name`.
	pub piece: String,
	/// The variant it was generated with.
	pub variant: Option<Name>,
}

/// One template of a proposal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TemplateChange {
	/// Its path in the pack's folder, e.g. `pieces/card/files/svelte/card.svelte`.
	pub path: String,
	/// The template in the pinned version.
	#[serde(skip)]
	pub before: String,
	/// The template with the edits.
	#[serde(skip)]
	pub after: String,
	/// The edits it holds, each proven to render to the project's lines.
	pub hunks: Vec<ProposedHunk>,
	/// `before` → `after` as a unified diff, with paths in the pack's folder.
	pub diff: String,
}

/// One edit of a generated file, mapped onto a template.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProposedHunk {
	/// The instance whose file it is.
	pub instance: String,
	/// The file.
	pub file: RelPath,
	/// The 1-based line of the file where it starts.
	pub line: usize,
	/// The input values it turned back into the examples that render to them.
	pub substitutions: Vec<Substitution>,
}

/// An input value turned back into its example.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Substitution {
	/// The input.
	pub input: String,
	/// The value, as the file has it.
	pub value: String,
	/// The example the template has instead.
	pub example: String,
}

/// An edit of a generated file that does not map onto its template.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HandEdit {
	/// The instance whose file it is.
	pub instance: String,
	/// The file.
	pub file: RelPath,
	/// The template that generated the file, by its path in the pack's folder.
	pub template: String,
	/// The 1-based line of the file where it starts.
	pub line: usize,
	/// Why it does not map.
	pub reason: String,
	/// The edit as a unified diff of the file.
	pub diff: String,
}

/// A file or an edit a proposal leaves out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Skipped {
	/// The instance it belongs to.
	pub instance: String,
	/// The project file.
	pub file: RelPath,
	/// What it is.
	pub kind: SkippedKind,
	/// Why it is left out.
	pub reason: String,
}

/// What a proposal leaves out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SkippedKind {
	/// An edit to text one of the piece's patches inserted into another file.
	Region,
	/// A file added among the piece's own files.
	NewFile,
	/// A generated file that was deleted.
	Deleted,
	/// A file cuilo cannot compare with what it generated: binary, or its original is not available.
	Unreadable,
	/// An edited file of a piece whose pack cuilo builds from registry items in each project, which a patch of its
	/// templates would not reach.
	RegistryItem,
}

impl Proposal {
	/// Whether it found nothing to propose or report.
	#[must_use]
	pub fn is_empty(&self) -> bool {
		self.templates.is_empty() && self.hand_edits.is_empty() && self.skipped.is_empty()
	}

	/// Whether a patch can hold it: not for the pieces of a pack cuilo builds from registry items, whose templates
	/// are not the items upstream.
	#[must_use]
	pub fn patchable(&self) -> bool {
		!self
			.skipped
			.iter()
			.any(|skipped| skipped.kind == SkippedKind::RegistryItem)
	}

	/// The file name its patch gets in `.cuilo/proposals/`: `<pack>-<instance id>.patch`, or `<pack>.patch` for the
	/// pieces of a whole pack.
	#[must_use]
	pub fn file_name(&self) -> String {
		match self.pieces.as_slice() {
			[piece] => format!("{}-{}.patch", self.pack, piece.id),
			_ => format!("{}.patch", self.pack),
		}
	}

	/// That `cuilo.lock` records another source for the version than the one cuilo loaded it from, naming both;
	/// `None` when they agree.
	#[must_use]
	pub fn source_mismatch(&self) -> Option<String> {
		self.recorded_source.as_ref().map(|recorded| {
			format!(
				"cuilo.lock records `{}` {} from {}, but cuilo loaded it from {}",
				self.pack,
				self.version,
				origin(recorded.source.as_deref()),
				origin(self.source.as_deref())
			)
		})
	}

	/// The pieces, as `pack/piece name`, joined for a title.
	#[must_use]
	pub fn named(&self) -> String {
		let names: Vec<&str> = self.pieces.iter().map(|piece| piece.piece.as_str()).collect();
		names.join(", ")
	}

	/// The patch: a `#` preamble that says what it holds and lists the edits that need a hand edit, then the unified
	/// diff of each template, with paths in the pack's folder, which `git apply` reads there.
	#[must_use]
	pub fn patch(&self) -> String {
		let mut text = format!(
			"# cuilo pack propose: edits to {} mapped onto the templates of `{}` {}",
			self
				.pieces
				.iter()
				.map(|piece| format!("`{}` ({})", piece.piece, piece.id))
				.collect::<Vec<_>>()
				.join(", "),
			self.pack,
			self.version
		);
		if let Some(source) = &self.source {
			let _ = write!(text, ", from {source}");
		}
		text.push_str(
			".\n# Paths are in the pack's folder, where `pack.toml` is; apply it there with `git apply`. Each change renders\n# back to the project's lines with the piece's inputs and variant.\n",
		);
		if !self.hand_edits.is_empty() {
			text.push_str("#\n# Needs a hand edit, not in the patch:\n");
			for edit in &self.hand_edits {
				let _ = writeln!(
					text,
					"#   {}:{} ({}): {}",
					edit.file, edit.line, edit.template, edit.reason
				);
				for line in edit.diff.lines() {
					let _ = writeln!(text, "#     {line}");
				}
			}
		}
		if !self.skipped.is_empty() {
			text.push_str("#\n# Not proposed:\n");
			for skipped in &self.skipped {
				let _ = writeln!(text, "#   {}: {}", skipped.file, skipped.reason);
			}
		}
		for template in &self.templates {
			text.push_str(&template.diff);
		}
		text
	}
}

/// Why an edit proven alone needs a hand edit when another of the same file is in the template.
const NOT_WITH_THE_FILE: &str =
	"together with another edit of this file, the template no longer renders back to your lines";
/// Why an edit needs a hand edit when another piece's edit changes its template lines.
const CLASH: &str = "another piece's edit changes the same template lines differently";
/// Why an edit proven with its file's needs a hand edit when other pieces' edits are in the template.
const NOT_WITH_THE_PIECES: &str =
	"together with another piece's edit of this template, the template no longer renders back to your lines";

/// A template's edits so far, from every piece.
struct Work<'r> {
	before: &'r str,
	/// Each generated file whose edits it holds.
	files: Vec<FileWork<'r>>,
}

/// The edits of one generated file that map onto its template.
struct FileWork<'r> {
	/// The template rendered with the inputs and variant of the file's piece.
	rendering: Rendering<'r>,
	edits: Vec<FileEdit>,
}

/// One edit of a generated file, mapped onto its template and proven with the other edits of the file.
struct FileEdit {
	/// The rendered lines it replaces.
	lines: Range<usize>,
	/// The new lines.
	new: Vec<String>,
	ops: Vec<Op>,
	hunk: ProposedHunk,
	/// The edit as a hand edit, for when it does not render back with the other pieces' edits.
	hand: HandEdit,
}

impl Work<'_> {
	/// Whether `ops` touch template lines that another edit, of another file or among `own`, changes differently.
	fn clashes(&self, own: &[FileEdit], ops: &[Op]) -> bool {
		let edits: Vec<&FileEdit> = self.files.iter().flat_map(|file| &file.edits).chain(own).collect();
		!edits.iter().any(|edit| edit.ops == ops)
			&& edits
				.iter()
				.any(|edit| edit.ops.iter().any(|a| ops.iter().any(|b| overlap(a, b))))
	}

	/// The template with every edit that still renders back to its file's lines with the other edits in it, each
	/// file's render proven again, and the edits that do not, as hand edits; no template when no edit is left.
	fn finish(self, path: String) -> (Option<TemplateChange>, Vec<HandEdit>) {
		let every: Vec<(usize, usize)> = self
			.files
			.iter()
			.enumerate()
			.flat_map(|(file, work)| (0..work.edits.len()).map(move |edit| (file, edit)))
			.collect();
		let kept: BTreeSet<(usize, usize)> = if self.proven(&every) {
			every.into_iter().collect()
		} else {
			let mut kept = Vec::new();
			for at in every {
				kept.push(at);
				if !self.proven(&kept) {
					kept.pop();
				}
			}
			kept.into_iter().collect()
		};
		let mut ops: Vec<&Op> = Vec::new();
		for &(file, edit) in &kept {
			for op in &self.files[file].edits[edit].ops {
				if !ops.contains(&op) {
					ops.push(op);
				}
			}
		}
		let after = apply_ops(self.before, &ops);
		let mut hunks = Vec::new();
		let mut demoted = Vec::new();
		for (file, work) in self.files.into_iter().enumerate() {
			for (edit, each) in work.edits.into_iter().enumerate() {
				if kept.contains(&(file, edit)) {
					hunks.push(each.hunk);
				} else {
					demoted.push(each.hand);
				}
			}
		}
		if hunks.is_empty() {
			return (None, demoted);
		}
		hunks.sort_by(|a, b| (&a.instance, &a.file, a.line).cmp(&(&b.instance, &b.file, b.line)));
		let change = TemplateChange {
			diff: unified(&path, self.before, &after),
			path,
			before: self.before.to_owned(),
			after,
			hunks,
		};
		(Some(change), demoted)
	}

	/// Whether the template with the edits `kept`, by file and edit, renders back to every file they come from.
	fn proven(&self, kept: &[(usize, usize)]) -> bool {
		let files: BTreeSet<usize> = kept.iter().map(|(file, _)| *file).collect();
		files.into_iter().all(|file| self.proves(file, kept))
	}

	/// Whether the template with the edits `kept` renders, with the inputs of the file `file`, to what the other
	/// files' edits render to for it with the file's own new lines in their places.
	fn proves(&self, file: usize, kept: &[(usize, usize)]) -> bool {
		let work = &self.files[file];
		let own: Vec<&FileEdit> = kept
			.iter()
			.filter(|(at, _)| *at == file)
			.map(|&(at, edit)| &self.files[at].edits[edit])
			.collect();
		let mut ops: Vec<&Op> = own.iter().flat_map(|edit| &edit.ops).collect();
		let mut others: Vec<&Op> = Vec::new();
		for &(at, edit) in kept.iter().filter(|(at, _)| *at != file) {
			for op in &self.files[at].edits[edit].ops {
				if !ops.contains(&op) && !others.contains(&op) {
					others.push(op);
				}
			}
		}
		let Some(around) = work.rendering.rendered(&others) else {
			return false;
		};
		ops.extend(others);
		let Some(together) = work.rendering.rendered(&ops) else {
			return false;
		};
		let map = line_map(work.rendering.text(), &around);
		let count = around.split_inclusive('\n').count();
		let mut changes = Vec::with_capacity(own.len());
		for edit in own {
			let Some(lines) = placed(&map, &edit.lines, count) else {
				return false;
			};
			changes.push((lines, edit.new.as_slice()));
		}
		spliced(&around, &changes).is_some_and(|expected| expected == together)
	}
}

/// One file's edit that maps onto its template.
struct Accepted<'a> {
	/// The rendered lines it replaces.
	lines: Range<usize>,
	/// The new lines.
	new: &'a [&'a str],
	mapped: Mapped,
	/// The 1-based line of the file where it starts.
	line: usize,
}

/// A generated file's text without the text patches inserted into it, and for each of its lines the line of the
/// file it is, where the two have the same text.
type Stripped = (String, Vec<Option<usize>>);

/// A piece rendered with an instance's inputs and variant, and what its templates render with.
struct Prepared<'p> {
	piece: &'p Piece,
	rendered: Rendered,
	context: TemplateContext,
}

/// A generated file as [`Engine::texts`] reads it.
enum Texts<'p> {
	/// As cuilo generated it.
	Clean,
	/// Left out, and why.
	Skipped(SkippedKind, &'static str),
	/// Edited since.
	Edited {
		/// The template's path in the piece's folder.
		template_path: &'p str,
		template: &'p str,
		base: String,
		current: String,
	},
}

/// A generated file whose edits are being mapped.
struct Edited<'a> {
	instance: &'a Instance,
	path: &'a RelPath,
	/// The template's path in the pack's folder.
	template_path: String,
	base: &'a str,
	/// The file without the text patches inserted into it.
	current: &'a str,
	/// For each line of `current`, the 0-based line of the file it is, where the two have the same text.
	lines: Vec<Option<usize>>,
}

impl Edited<'_> {
	/// The 1-based line of the file that the 0-based line `at` of `current` is, or the line past its end.
	fn line(&self, at: usize) -> usize {
		let line = match self.lines.get(at) {
			Some(line) => line.unwrap_or(at),
			None => self.lines.last().copied().flatten().map_or(at, |last| last + 1),
		};
		line + 1
	}
}

impl Engine {
	/// Maps the edits to the files of the pieces `target` names, as `cuilo remove` names them, onto the templates of
	/// the pack version `cuilo.lock` pins, as `packs` has it; a note says when `cuilo.lock` records another source for
	/// it. Each mapped edit is proven: the edited template, rendered with the inputs and variant of each piece whose
	/// edits it holds, gives that piece's edited lines back. The edited files of a pack built from registry items are
	/// listed as not proposable. Nothing is written.
	pub fn propose<P: PackProvider + ?Sized>(
		&self,
		target: RemoveTarget<'_>,
		packs: &P,
	) -> Result<Proposal, EngineError> {
		let lock = self.lockfile()?;
		let instances = matching(&lock, target, ("pack propose", "propose the edits to"))?;
		let Some(first) = instances.first() else {
			return Err(EngineError::Unmatched("nothing matches".to_owned()));
		};
		if let Some(other) = instances
			.iter()
			.find(|other| other.pack != first.pack || other.pack_version != first.pack_version)
		{
			return Err(EngineError::Unmatched(format!(
				"{} and {} come from different pack versions; propose the edits of one at a time",
				label(first),
				label(other)
			)));
		}
		let (pack, recorded_source) = pinned(&lock, first, packs)?;
		let prepared = instances
			.iter()
			.map(|instance| prepare(pack, instance))
			.collect::<Result<Vec<_>, _>>()?;
		let mut proposal = Proposal {
			pack: first.pack.clone(),
			version: first.pack_version.clone(),
			source: pack.source().map(str::to_owned),
			recorded_source,
			pieces: Vec::new(),
			templates: Vec::new(),
			hand_edits: Vec::new(),
			skipped: Vec::new(),
			notes: Vec::new(),
		};
		if let Some(mismatch) = proposal.source_mismatch() {
			proposal.notes.push(Note {
				path: Lockfile::path(),
				message: format!(
					"{mismatch}; the patch is on the templates cuilo loaded, and since cuilo.lock may have been edited, no pull request is opened for it"
				),
			});
		}
		let registry_item = pack.source().filter(|source| source.starts_with(REGISTRY_SOURCE));
		let mut work: BTreeMap<String, Work<'_>> = BTreeMap::new();
		for (instance, prepared) in instances.iter().zip(&prepared) {
			proposal.pieces.push(ProposedPiece {
				id: instance.id.clone(),
				piece: describe(instance),
				variant: instance.variant.clone(),
			});
			match registry_item {
				Some(item) => self.skip_registry_item(&lock, instance, prepared, item, packs, &mut proposal)?,
				None => self.propose_instance(&lock, instance, prepared, packs, &mut work, &mut proposal)?,
			}
		}
		for (path, work) in work {
			let (change, demoted) = work.finish(path);
			proposal.templates.extend(change);
			proposal.hand_edits.extend(demoted);
		}
		Ok(proposal)
	}

	/// Writes `text` to `name` in `.cuilo/proposals/` and returns that path.
	pub fn save_proposal(&self, name: &str, text: &str) -> Result<RelPath, EngineError> {
		let file = RelPath::new(name)
			.ok()
			.filter(|file| file.parent().is_none())
			.ok_or_else(|| EngineError::Unmatched(format!("`{name}` is not a file name")))?;
		let path = Workspace::state_path(&format!("{PROPOSALS}/{file}"));
		self.workspace.init_state()?;
		self.workspace.write(&path, text.as_bytes())?;
		Ok(path)
	}

	/// Adds the edits of `instance`, rendered as `prepared`, to `work` and `proposal`.
	fn propose_instance<'r, P: PackProvider + ?Sized>(
		&self,
		lock: &Lockfile,
		instance: &Instance,
		prepared: &'r Prepared<'r>,
		packs: &P,
		work: &mut BTreeMap<String, Work<'r>>,
		proposal: &mut Proposal,
	) -> Result<(), EngineError> {
		let Prepared {
			piece,
			rendered,
			context,
		} = prepared;
		for record in &instance.files {
			let skipped = |kind, reason: &str| Skipped {
				instance: instance.id.clone(),
				file: record.path.clone(),
				kind,
				reason: reason.to_owned(),
			};
			let (template_path, template, base, current) = match self.texts(record, piece, rendered, packs)? {
				Texts::Clean => continue,
				Texts::Skipped(kind, reason) => {
					proposal.skipped.push(skipped(kind, reason));
					continue;
				}
				Texts::Edited {
					template_path,
					template,
					base,
					current,
				} => (template_path, template, base, current),
			};
			let Some((current, lines)) = self.without_inserted(lock, &record.path, &current, packs)? else {
				proposal.skipped.push(skipped(
					SkippedKind::Region,
					"it holds text a patch inserted that is no longer as cuilo inserted it, so cuilo cannot tell your edits from it",
				));
				continue;
			};
			let edited = Edited {
				instance,
				path: &record.path,
				template_path: format!("pieces/{}/{template_path}", piece.manifest().name),
				base: &base,
				current: &current,
				lines,
			};
			propose_file(&edited, template, context, work, proposal);
		}
		self.skip_regions(lock, instance, packs, proposal)?;
		self.skip_new_files(lock, instance, piece, rendered, context, proposal)
	}

	/// Lists the generated files of `instance` edited since, from a pack that cuilo built from the registry item
	/// `item` in this project: a patch of its templates would not apply to the item.
	fn skip_registry_item<P: PackProvider + ?Sized>(
		&self,
		lock: &Lockfile,
		instance: &Instance,
		prepared: &Prepared<'_>,
		item: &str,
		packs: &P,
		proposal: &mut Proposal,
	) -> Result<(), EngineError> {
		for record in &instance.files {
			let edited = match self.texts(record, prepared.piece, &prepared.rendered, packs)? {
				Texts::Clean => false,
				Texts::Skipped(..) => true,
				Texts::Edited { base, current, .. } => self
					.without_inserted(lock, &record.path, &current, packs)?
					.is_none_or(|(rest, _)| rest != base),
			};
			if edited {
				proposal.skipped.push(Skipped {
					instance: instance.id.clone(),
					file: record.path.clone(),
					kind: SkippedKind::RegistryItem,
					reason: format!(
						"cuilo builds `{}` from the registry item `{item}` in each project, so a patch of its templates would not apply to the item; send your edits to the item's maintainers",
						instance.pack
					),
				});
			}
		}
		Ok(())
	}

	/// The template, original and current text of `record`, a file `rendered` holds, or why it is left out.
	fn texts<'p, P: PackProvider + ?Sized>(
		&self,
		record: &FileRecord,
		piece: &'p Piece,
		rendered: &'p Rendered,
		packs: &P,
	) -> Result<Texts<'p>, EngineError> {
		let Some(current) = self.workspace.read(&record.path)? else {
			return Ok(Texts::Skipped(
				SkippedKind::Deleted,
				"you deleted it; cuilo does not propose deleting a template",
			));
		};
		if unedited(&current, record.base) {
			return Ok(Texts::Clean);
		}
		let Some((template_path, template)) = rendered
			.files
			.iter()
			.find(|file| file.path == record.path)
			.and_then(|file| Some((file.template.as_str(), piece.template(&file.template)?)))
		else {
			return Ok(Texts::Skipped(
				SkippedKind::Unreadable,
				"the pinned version renders no file here with the recorded inputs, so cuilo cannot tell which template made it",
			));
		};
		let base = match self.base(&record.path, packs) {
			Ok(Some(base)) => base,
			Ok(None) | Err(EngineError::BaseMismatch(_)) => {
				return Ok(Texts::Skipped(
					SkippedKind::Unreadable,
					"`.cuilo/objects` has no copy of what cuilo generated here, and rendering the pinned version again gives other content, so there is nothing to compare your edits with",
				));
			}
			Err(error) => return Err(error),
		};
		let binary = [template, base.as_slice(), current.as_slice()]
			.iter()
			.any(|bytes| template::is_binary(bytes));
		match (
			std::str::from_utf8(template),
			String::from_utf8(base),
			String::from_utf8(current),
		) {
			(Ok(_), Ok(base), Ok(current)) if !binary && lf(&current) == lf(&base) => Ok(Texts::Clean),
			(Ok(template), Ok(base), Ok(current)) if !binary => Ok(Texts::Edited {
				template_path,
				template,
				current: with_endings_of(&base, current),
				base,
			}),
			_ => Ok(Texts::Skipped(
				SkippedKind::Unreadable,
				"it is not a text file, so a patch cannot show its edits",
			)),
		}
	}

	/// `current`, the text of the generated file `path`, without the text patches inserted into it, which they write
	/// rather than its template, and for each line left the line of `current` it is; `None` when cuilo cannot find
	/// one of them as it inserted it, or does not have its text.
	fn without_inserted<P: PackProvider + ?Sized>(
		&self,
		lock: &Lockfile,
		path: &RelPath,
		current: &str,
		packs: &P,
	) -> Result<Option<Stripped>, EngineError> {
		let mut regions: Vec<(String, Location)> = Vec::new();
		for instance in &lock.instances {
			for record in instance.patches.iter().filter(|record| record.file == *path) {
				let Some(at) = record.inserted else {
					continue;
				};
				let text = match self.cached_text(&record.region)? {
					Some(text) => text,
					None => match self.rebuilt_region(instance, path, current, &record.region, packs) {
						Some(text) => text,
						None if record.region == Digest::of(b"") => continue,
						None => return Ok(None),
					},
				};
				if !text.is_empty() {
					regions.push((text, at));
				}
			}
		}
		if regions.is_empty() {
			return Ok(Some((
				current.to_owned(),
				(0..current.split_inclusive('\n').count()).map(Some).collect(),
			)));
		}
		let known = known(regions.iter().map(|(text, _)| text.as_str()));
		let located: Vec<(&str, Location)> = regions.iter().map(|(text, at)| (text.as_str(), *at)).collect();
		let Some((rest, _)) = without(current, &located, &known) else {
			return Ok(None);
		};
		let lines = line_map(&rest, current);
		Ok(Some((rest, lines)))
	}

	/// Lists the files where `instance` inserted text that was edited since: patches write that text, not
	/// templates.
	fn skip_regions<P: PackProvider + ?Sized>(
		&self,
		lock: &Lockfile,
		instance: &Instance,
		packs: &P,
		proposal: &mut Proposal,
	) -> Result<(), EngineError> {
		let files: BTreeSet<&RelPath> = instance
			.patches
			.iter()
			.filter(|record| record.inserted.is_some())
			.map(|record| &record.file)
			.collect();
		for file in files {
			let reason = match self.workspace.read(file)? {
				None => {
					Some("you deleted this file, which holds text the piece inserted; patches write that text, not templates")
				}
				Some(bytes) => {
					let text = String::from_utf8_lossy(&bytes).into_owned();
					let mut texts = Vec::new();
					for other in &lock.instances {
						for record in other
							.patches
							.iter()
							.filter(|record| record.file == *file && record.inserted.is_some())
						{
							if let Some(region) = self.cached_text(&record.region)? {
								texts.push(region);
							}
						}
					}
					let known = known(texts.iter().map(String::as_str));
					let checkout = lf(&text);
					let mut edited = false;
					for record in instance.patches.iter().filter(|record| record.file == *file) {
						let Some(at) = record.inserted else {
							continue;
						};
						let region = match self.cached_text(&record.region)? {
							Some(region) => Some(region),
							None => self.rebuilt_region(instance, file, &text, &record.region, packs),
						};
						edited |= region.is_some_and(|region| {
							!region.is_empty()
								&& find(&text, &region, &at, &known).is_none()
								&& find(&checkout, &region, &at, &known).is_none()
						});
					}
					edited.then_some(
						"you edited or removed text the piece inserted here; patches write that text, not templates, so cuilo proposes only edits to the files a piece generated",
					)
				}
			};
			if let Some(reason) = reason {
				proposal.skipped.push(Skipped {
					instance: instance.id.clone(),
					file: file.clone(),
					kind: SkippedKind::Region,
					reason: reason.to_owned(),
				});
			}
		}
		Ok(())
	}

	/// Lists the files added to the folders that `instance` alone has, those named after its inputs, which no piece
	/// generated.
	fn skip_new_files(
		&self,
		lock: &Lockfile,
		instance: &Instance,
		piece: &Piece,
		rendered: &Rendered,
		context: &TemplateContext,
		proposal: &mut Proposal,
	) -> Result<(), EngineError> {
		let dir = Piece::files_dir(variant(
			piece,
			&instance.stack,
			instance.variant.as_ref().map(Name::as_str),
		)?);
		let prefix = format!("{dir}/");
		let mut folders: BTreeSet<RelPath> = BTreeSet::new();
		for file in &rendered.files {
			if !instance.files.iter().any(|record| record.path == file.path) {
				continue;
			}
			let Some(relative) = file.template.strip_prefix(&prefix) else {
				continue;
			};
			let parts: Vec<&str> = relative.split('/').collect();
			let mut rendered_parts = Vec::new();
			for part in parts.iter().take(parts.len().saturating_sub(1)) {
				let named = context.replacer.apply(part);
				rendered_parts.push(named.clone());
				if named != *part {
					let Ok(folder) = RelPath::new(&rendered_parts.join("/")) else {
						break;
					};
					folders.insert(
						rendered
							.target
							.as_ref()
							.map_or_else(|| folder.clone(), |target| target.join(&folder)),
					);
					break;
				}
			}
		}
		let generated: BTreeSet<&RelPath> = lock
			.instances
			.iter()
			.flat_map(|other| other.files.iter().map(|record| &record.path))
			.collect();
		for folder in folders {
			for file in self.files_under(&folder)? {
				if !generated.contains(&file) {
					proposal.skipped.push(Skipped {
						instance: instance.id.clone(),
						file,
						kind: SkippedKind::NewFile,
						reason: "you added it among the piece's files; add it to the piece's templates by hand if the pack should generate it".to_owned(),
					});
				}
			}
		}
		Ok(())
	}

	/// The files in `folder` and the folders inside it, but hidden ones, up to [`NEW_FILES`].
	fn files_under(&self, folder: &RelPath) -> Result<Vec<RelPath>, EngineError> {
		let mut files = Vec::new();
		let mut pending = vec![folder.clone()];
		while let Some(folder) = pending.pop() {
			for name in self.workspace.list(Some(&folder))? {
				let Ok(name) = RelPath::new(&name) else {
					continue;
				};
				if name.as_str().starts_with('.') {
					continue;
				}
				let path = folder.join(&name);
				if self.workspace.is_dir(&path)? {
					pending.push(path);
				} else if files.len() < NEW_FILES && self.workspace.exists(&path)? {
					files.push(path);
				}
			}
		}
		files.sort();
		Ok(files)
	}
}

/// The pack `instance` was generated from, at the version and with the files `lock` pins, and the source `lock`
/// records for it when that is not the one cuilo loaded it from.
fn pinned<'p, P: PackProvider + ?Sized>(
	lock: &Lockfile,
	instance: &Instance,
	packs: &'p P,
) -> Result<(&'p Pack, Option<RecordedSource>), EngineError> {
	let Some(pack) = packs.pack(&instance.pack, &instance.pack_version) else {
		let newest = packs.newest(&instance.pack).map_or_else(
			|| "; check that its source in cuilo.lock still serves it and can be reached".to_owned(),
			|pack| {
				format!(
					"; cuilo has {} loaded, so update its pieces with `cuilo update {}` first",
					pack.manifest().version,
					instance.pack
				)
			},
		);
		return Err(EngineError::Unmatched(format!(
			"`{}` {}, the version cuilo.lock pins, is not loaded, so cuilo cannot read its templates{newest}",
			instance.pack, instance.pack_version
		)));
	};
	let Some(record) = lock
		.pack(&instance.pack)
		.filter(|record| record.version == instance.pack_version)
	else {
		return Ok((pack, None));
	};
	if record.digest != pack.digest() {
		return Err(EngineError::PackChanged {
			name: instance.pack.clone(),
			version: instance.pack_version.clone(),
		});
	}
	let recorded = (record.source.as_deref() != pack.source()).then(|| RecordedSource {
		source: record.source.clone(),
	});
	Ok((pack, recorded))
}

/// Where a pack came from, for messages.
fn origin(source: Option<&str>) -> String {
	source.map_or_else(
		|| "a folder by its absolute path".to_owned(),
		|source| format!("`{source}`"),
	)
}

/// The piece of `pack` that `instance` is, rendered with its inputs and variant.
fn prepare<'p>(pack: &'p Pack, instance: &Instance) -> Result<Prepared<'p>, EngineError> {
	let piece = pack
		.piece(instance.piece.as_str())
		.ok_or_else(|| EngineError::UnknownPiece {
			pack: instance.pack.to_string(),
			piece: instance.piece.to_string(),
		})?;
	let request = RenderRequest {
		piece,
		values: &instance.inputs,
		stack: &instance.stack,
		variant: instance.variant.as_ref().map(Name::as_str),
		target: instance.target.as_ref(),
		locale: None,
	};
	Ok(Prepared {
		piece,
		rendered: render(&request)?,
		context: template_context(&request)?,
	})
}

/// Maps the edits of one generated file onto `template`, which renders with `context`, into `work`; the rest goes
/// into `proposal`'s hand edits.
fn propose_file<'r>(
	edited: &Edited<'_>,
	template: &'r str,
	context: &'r TemplateContext,
	work: &mut BTreeMap<String, Work<'r>>,
	proposal: &mut Proposal,
) {
	let base_lines: Vec<&str> = edited.base.split_inclusive('\n').collect();
	let current_lines: Vec<&str> = edited.current.split_inclusive('\n').collect();
	let hunks = line_hunks(edited.base, edited.current);
	let hand = |index: usize, reason: &str| HandEdit {
		instance: edited.instance.id.clone(),
		file: edited.path.clone(),
		template: edited.template_path.clone(),
		line: edited.line(hunks[index].1.start),
		reason: reason.to_owned(),
		diff: hunk_diff(edited.path.as_str(), &base_lines, &current_lines, &hunks, index),
	};
	let rendering = match Rendering::new(template, &context.conditions, &context.replacer) {
		Ok(rendering) => rendering,
		Err(error) => {
			let reason = format!("cuilo cannot map lines onto this template: {error}");
			proposal
				.hand_edits
				.extend((0..hunks.len()).map(|index| hand(index, &reason)));
			return;
		}
	};
	let rendered_lines = rendering.text().split_inclusive('\n').count();
	let to_render = line_map(edited.base, rendering.text());
	let imports = StyledImports::of(edited);
	let mut accepted: Vec<(usize, Accepted<'_>)> = Vec::new();
	for (index, (before, after)) in hunks.iter().enumerate() {
		let Some(lines) = rendered_range(&to_render, before, rendered_lines) else {
			proposal.hand_edits.push(hand(
				index,
				"cuilo changed these lines after rendering the template, with the project's import style or formatter, so they do not match it",
			));
			continue;
		};
		if let Some(specifier) = imports.added(before, after) {
			proposal.hand_edits.push(hand(
				index,
				&format!(
					"it imports `{specifier}` with the extension this project's import style adds; the template should import it without, so that each project's style writes its own"
				),
			));
			continue;
		}
		let new = &current_lines[after.clone()];
		let mapped = match rendering.map(lines.clone(), new) {
			Ok(mapped) => mapped,
			Err(reason) => {
				proposal.hand_edits.push(hand(index, &reason));
				continue;
			}
		};
		let candidate = Accepted {
			lines,
			new,
			mapped,
			line: edited.line(after.start),
		};
		if !proves(&rendering, &[&candidate]) {
			proposal.hand_edits.push(hand(
				index,
				"the template edit does not render back to your lines: they hold an example or an `@cuilo` directive of the template, or text that the inputs' values do not explain",
			));
			continue;
		}
		accepted.push((index, candidate));
	}
	let together = proven_together(&rendering, &accepted);
	let entry = work.entry(edited.template_path.clone()).or_insert_with(|| Work {
		before: template,
		files: Vec::new(),
	});
	let mut edits: Vec<FileEdit> = Vec::new();
	for ((index, candidate), together) in accepted.into_iter().zip(together) {
		if !together {
			proposal.hand_edits.push(hand(index, NOT_WITH_THE_FILE));
			continue;
		}
		let lines = candidate.lines.clone();
		let new: Vec<String> = candidate.new.iter().map(|line| (*line).to_owned()).collect();
		let (ops, hunk) = candidate.into_hunk(edited);
		if entry.clashes(&edits, &ops) {
			proposal.hand_edits.push(hand(index, CLASH));
			continue;
		}
		edits.push(FileEdit {
			lines,
			new,
			ops,
			hunk,
			hand: hand(index, NOT_WITH_THE_PIECES),
		});
	}
	if !edits.is_empty() {
		entry.files.push(FileWork { rendering, edits });
	}
	if entry.files.is_empty() {
		work.remove(&edited.template_path);
	}
}

/// Which of `accepted`, each proven alone, stay proven together: all of them, or else each that keeps the ones
/// before it proven.
fn proven_together(rendering: &Rendering<'_>, accepted: &[(usize, Accepted<'_>)]) -> Vec<bool> {
	let all: Vec<&Accepted<'_>> = accepted.iter().map(|(_, accepted)| accepted).collect();
	if proves(rendering, &all) {
		return vec![true; accepted.len()];
	}
	let mut kept: Vec<&Accepted<'_>> = Vec::new();
	accepted
		.iter()
		.map(|(_, candidate)| {
			kept.push(candidate);
			let proven = proves(rendering, &kept);
			if !proven {
				kept.pop();
			}
			proven
		})
		.collect()
}

impl Accepted<'_> {
	/// Its template edit, and the hunk it maps in `edited`.
	fn into_hunk(self, edited: &Edited<'_>) -> (Vec<Op>, ProposedHunk) {
		let hunk = ProposedHunk {
			instance: edited.instance.id.clone(),
			file: edited.path.clone(),
			line: self.line,
			substitutions: self
				.mapped
				.substituted
				.into_iter()
				.map(|substituted| Substitution {
					input: substituted.input,
					value: substituted.value,
					example: substituted.example,
				})
				.collect(),
		};
		(self.mapped.ops, hunk)
	}
}

/// Whether the template with the edits of `accepted` renders to its render with their lines.
fn proves(rendering: &Rendering<'_>, accepted: &[&Accepted<'_>]) -> bool {
	let ops: Vec<&Op> = accepted.iter().flat_map(|accepted| &accepted.mapped.ops).collect();
	let changes: Vec<(Range<usize>, &[&str])> = accepted
		.iter()
		.map(|accepted| (accepted.lines.clone(), accepted.new))
		.collect();
	rendering.proves(&ops, &rendering.changed(&changes))
}

/// The line hunks of `before` → `after`: the lines of `before` each replaces, and those of `after` it puts there.
fn line_hunks(before: &str, after: &str) -> Vec<(Range<usize>, Range<usize>)> {
	let input = InternedInput::new(before, after);
	let mut diff = Diff::compute(Algorithm::Histogram, &input);
	diff.postprocess_lines(&input);
	diff
		.hunks()
		.map(|hunk| {
			(
				hunk.before.start as usize..hunk.before.end as usize,
				hunk.after.start as usize..hunk.after.end as usize,
			)
		})
		.collect()
}

/// For each line of `base`, the line of `render` it is, when the two have the same text there.
fn line_map(base: &str, render: &str) -> Vec<Option<usize>> {
	let count = base.split_inclusive('\n').count();
	if base == render {
		return (0..count).map(Some).collect();
	}
	let mut map = vec![None; count];
	let (mut at_base, mut at_render) = (0, 0);
	for (before, after) in line_hunks(base, render) {
		while at_base < before.start {
			map[at_base] = Some(at_render);
			at_base += 1;
			at_render += 1;
		}
		at_base = before.end;
		at_render = after.end;
	}
	while at_base < count {
		map[at_base] = Some(at_render);
		at_base += 1;
		at_render += 1;
	}
	map
}

/// The lines of the render that the base lines `before` are, or, when it is empty, where the render has the place
/// between the same lines; `None` where the base and the render differ.
fn rendered_range(map: &[Option<usize>], before: &Range<usize>, rendered: usize) -> Option<Range<usize>> {
	if !before.is_empty() {
		let start = map.get(before.start).copied().flatten()?;
		return before
			.clone()
			.all(|at| map.get(at).copied().flatten() == Some(start + at - before.start))
			.then(|| start..start + before.len());
	}
	let after_previous = match before.start.checked_sub(1) {
		None => 0,
		Some(previous) => map.get(previous).copied().flatten()? + 1,
	};
	let next = match map.get(before.start) {
		None => rendered,
		Some(next) => (*next)?,
	};
	(after_previous == next).then_some(next..next)
}

/// The lines of the render that the lines `before` of another text are, as `map` gives them, or, when it is
/// empty, the place right after the line before it or else right before the line after it; `None` when the render
/// has neither.
fn placed(map: &[Option<usize>], before: &Range<usize>, rendered: usize) -> Option<Range<usize>> {
	if !before.is_empty() {
		return rendered_range(map, before, rendered);
	}
	let after_previous = match before.start.checked_sub(1) {
		None => Some(0),
		Some(previous) => map.get(previous).copied().flatten().map(|line| line + 1),
	};
	let next = match map.get(before.start) {
		None => Some(rendered),
		Some(next) => *next,
	};
	after_previous.or(next).map(|at| at..at)
}

/// `text` with each of `changes`, its lines replaced by new ones, applied; `None` when they overlap, or a new
/// last line without a line feed would run on into the line after it.
fn spliced(text: &str, changes: &[(Range<usize>, &[String])]) -> Option<String> {
	let lines: Vec<&str> = text.split_inclusive('\n').collect();
	let mut sorted: Vec<&(Range<usize>, &[String])> = changes.iter().collect();
	sorted.sort_by_key(|(range, _)| (range.start, range.end));
	let mut spliced: Vec<&str> = Vec::with_capacity(lines.len());
	let mut at = 0;
	for (range, new) in sorted {
		spliced.extend(lines.get(at..range.start)?);
		spliced.extend(new.iter().map(String::as_str));
		at = range.end;
	}
	spliced.extend(lines.get(at..)?);
	let runs_on = spliced
		.split_last()
		.is_some_and(|(_, before)| before.iter().any(|line| !line.ends_with('\n')));
	(!runs_on).then(|| spliced.concat())
}

/// `text` with its `\r\n` line endings as `\n`.
fn lf(text: &str) -> Cow<'_, str> {
	if text.contains("\r\n") {
		Cow::Owned(text.replace("\r\n", "\n"))
	} else {
		Cow::Borrowed(text)
	}
}

/// Whether `bytes`, a generated file now, are what cuilo generated there, whose hash is `base`, or that with
/// `\r\n` line endings, as a `core.autocrlf` checkout writes it.
fn unedited(bytes: &[u8], base: Digest) -> bool {
	Digest::of(bytes) == base
		|| std::str::from_utf8(bytes).is_ok_and(|text| text.contains("\r\n") && Digest::of(lf(text).as_bytes()) == base)
}

/// `text` with the line endings of `like`, when every line of `like` ends alike, with `\r\n` or with `\n`.
fn with_endings_of(like: &str, text: String) -> String {
	let feeds = like.matches('\n').count();
	let crlf = like.matches("\r\n").count();
	if feeds > 0 && crlf == feeds {
		lf(&text).replace('\n', "\r\n")
	} else if feeds > 0 && crlf == 0 {
		lf(&text).into_owned()
	} else {
		text
	}
}

/// The relative imports of an edited code file whose extension its project's import style writes, in what cuilo
/// generated and in the file now; none when the style writes no extension.
struct StyledImports<'a> {
	base: Vec<(usize, &'a str)>,
	current: Vec<(usize, &'a str)>,
}

impl<'a> StyledImports<'a> {
	fn of(edited: &Edited<'a>) -> Self {
		let style = edited.instance.stack.import_style();
		if !imports::is_code_file(edited.path) || style == ImportStyle::Extensionless {
			return Self {
				base: Vec::new(),
				current: Vec::new(),
			};
		}
		Self {
			base: styled_imports(edited.base, style),
			current: styled_imports(edited.current, style),
		}
	}

	/// The first import that the hunk replacing the lines `before` with the lines `after` adds.
	fn added(&self, before: &Range<usize>, after: &Range<usize>) -> Option<&'a str> {
		self
			.current
			.iter()
			.find(|(line, specifier)| {
				after.contains(line)
					&& !self
						.base
						.iter()
						.any(|(old, known)| before.contains(old) && known == specifier)
			})
			.map(|(_, specifier)| *specifier)
	}
}

/// The relative imports in `code` whose extension `style` writes, such as `./format.js` where imports name the
/// compiled file, each with its 0-based line.
fn styled_imports(code: &str, style: ImportStyle) -> Vec<(usize, &str)> {
	let starts: Vec<usize> = std::iter::once(0)
		.chain(code.match_indices('\n').map(|(at, _)| at + 1))
		.collect();
	imports::modules(code, true)
		.into_iter()
		.filter_map(|named| {
			let specifier = code.get(named.specifier.clone())?;
			let (_, extension) = specifier.rsplit('/').next()?.rsplit_once('.')?;
			let relative = specifier.starts_with("./") || specifier.starts_with("../");
			(relative && writes(style, extension)).then(|| {
				let line = starts
					.partition_point(|start| *start <= named.specifier.start)
					.saturating_sub(1);
				(line, specifier)
			})
		})
		.collect()
}

/// Whether `style` writes relative imports of files with the extension `extension`.
fn writes(style: ImportStyle, extension: &str) -> bool {
	match style {
		ImportStyle::Extensionless => false,
		ImportStyle::RuntimeExtension => matches!(extension, "js" | "mjs" | "cjs"),
		ImportStyle::SourceExtension => {
			matches!(extension, "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs")
		}
	}
}

/// The hunk `index` of `hunks`, the edits of `base` into `current`, as a unified diff of `path` with up to
/// [`CONTEXT`] unchanged lines around it.
fn hunk_diff(
	path: &str,
	base: &[&str],
	current: &[&str],
	hunks: &[(Range<usize>, Range<usize>)],
	index: usize,
) -> String {
	let (before, after) = &hunks[index];
	let previous_end = index.checked_sub(1).map_or(0, |previous| hunks[previous].0.end);
	let next_start = hunks.get(index + 1).map_or(base.len(), |next| next.0.start);
	let lead = CONTEXT.min(before.start - previous_end);
	let trail = CONTEXT.min(next_start - before.end);
	let mut text = format!(
		"--- a/{path}\n+++ b/{path}\n@@ -{} +{} @@\n",
		range(before.start - lead, lead + before.len() + trail),
		range(after.start - lead, lead + after.len() + trail)
	);
	push_lines(&mut text, ' ', &base[before.start - lead..before.start]);
	push_lines(&mut text, '-', &base[before.clone()]);
	push_lines(&mut text, '+', &current[after.clone()]);
	push_lines(&mut text, ' ', &base[before.end..before.end + trail]);
	text
}

/// A unified diff of `before` → `after` for `path` in a `diff --git` header; empty when they are the same.
fn unified(path: &str, before: &str, after: &str) -> String {
	let old: Vec<&str> = before.split_inclusive('\n').collect();
	let new: Vec<&str> = after.split_inclusive('\n').collect();
	let hunks = line_hunks(before, after);
	if hunks.is_empty() {
		return String::new();
	}
	let mut groups: Vec<Vec<&(Range<usize>, Range<usize>)>> = Vec::new();
	for hunk in &hunks {
		match groups.last_mut() {
			Some(group)
				if group
					.last()
					.is_some_and(|last| hunk.0.start - last.0.end <= 2 * CONTEXT) =>
			{
				group.push(hunk);
			}
			_ => groups.push(vec![hunk]),
		}
	}
	let mut text = format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n");
	for group in groups {
		let (Some(first), Some(last)) = (group.first(), group.last()) else {
			continue;
		};
		let lead = CONTEXT.min(first.0.start);
		let trail = CONTEXT.min(old.len() - last.0.end);
		let old_start = first.0.start - lead;
		let new_start = first.1.start - lead;
		let _ = writeln!(
			text,
			"@@ -{} +{} @@",
			range(old_start, last.0.end + trail - old_start),
			range(new_start, last.1.end + trail - new_start)
		);
		let mut at = old_start;
		for (before, after) in &group {
			push_lines(&mut text, ' ', &old[at..before.start]);
			push_lines(&mut text, '-', &old[before.clone()]);
			push_lines(&mut text, '+', &new[after.clone()]);
			at = before.end;
		}
		push_lines(&mut text, ' ', &old[at..last.0.end + trail]);
	}
	text
}

/// A hunk header's range of `count` lines from the 0-based line `start`.
fn range(start: usize, count: usize) -> String {
	if count == 0 {
		format!("{start},0")
	} else {
		format!("{},{count}", start + 1)
	}
}

/// Appends `lines` to `text`, each after `mark`, noting a last line without a line feed as `git diff` does.
fn push_lines(text: &mut String, mark: char, lines: &[&str]) {
	for line in lines {
		text.push(mark);
		text.push_str(line);
		if !line.ends_with('\n') {
			text.push_str("\n\\ No newline at end of file\n");
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::model::{Value, Values};
	use crate::template::{Example, Replacer};

	#[test]
	fn unified_should_group_close_hunks_and_mark_a_missing_last_line_feed() {
		let before = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\nn";
		let after = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\nN";

		let diff = unified("pieces/x/files/x.txt", before, after);

		assert_eq!(
			diff,
			"diff --git a/pieces/x/files/x.txt b/pieces/x/files/x.txt\n--- a/pieces/x/files/x.txt\n+++ b/pieces/x/files/x.txt\n\
			 @@ -1,5 +1,5 @@\n a\n-b\n+B\n c\n d\n e\n@@ -11,4 +11,4 @@\n k\n l\n m\n-n\n\\ No newline at end of file\n+N\n\\ No newline at end of file\n"
		);
		assert_eq!(unified("x", "same\n", "same\n"), "");
	}

	#[test]
	fn rendered_range_should_map_only_lines_the_base_and_the_render_share() {
		let map = line_map("a\nb2\nc\nd\n", "a\nb\nc\nd\n");

		assert_eq!(map, [Some(0), None, Some(2), Some(3)]);
		assert_eq!(rendered_range(&map, &(2..4), 4), Some(2..4));
		assert_eq!(rendered_range(&map, &(1..2), 4), None);
		assert_eq!(rendered_range(&map, &(4..4), 4), Some(4..4));
		assert_eq!(rendered_range(&map, &(2..2), 4), None);
		assert_eq!(rendered_range(&map, &(3..3), 4), Some(3..3));
	}

	#[test]
	fn hunk_diff_should_keep_its_context_out_of_the_next_hunk() {
		let base = ["a\n", "b\n", "c\n", "d\n"];
		let current = ["a\n", "B\n", "c\n", "D\n"];
		let hunks = line_hunks(&base.concat(), &current.concat());

		assert_eq!(
			hunk_diff("src/x.ts", &base, &current, &hunks, 0),
			"--- a/src/x.ts\n+++ b/src/x.ts\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"
		);
	}

	/// `name` set to `value`, whose example is `MyThing`.
	fn named(value: &str) -> (Values, Replacer) {
		let values = Values::from([("name".to_owned(), Value::String(value.to_owned()))]);
		let replacer = Replacer::new(&[Example {
			input: "name",
			text: "MyThing".into(),
			value: &values["name"],
		}])
		.unwrap();
		(values, replacer)
	}

	/// An edit of `instance`'s file replacing its rendered lines `lines` with `new`, mapped onto the template as
	/// `ops`, without the per-file checks.
	fn edit(instance: &str, lines: Range<usize>, new: &[&str], ops: &[(Range<usize>, &str)]) -> FileEdit {
		let file = RelPath::new("src/x.ts").unwrap();
		FileEdit {
			hunk: ProposedHunk {
				instance: instance.to_owned(),
				file: file.clone(),
				line: lines.start + 1,
				substitutions: Vec::new(),
			},
			hand: HandEdit {
				instance: instance.to_owned(),
				file,
				template: "pieces/x/files/x.ts".to_owned(),
				line: lines.start + 1,
				reason: NOT_WITH_THE_PIECES.to_owned(),
				diff: String::new(),
			},
			lines,
			new: new.iter().map(|line| (*line).to_owned()).collect(),
			ops: ops
				.iter()
				.map(|(lines, text)| Op {
					lines: lines.clone(),
					text: (*text).to_owned(),
				})
				.collect(),
		}
	}

	#[test]
	fn finish_should_prove_each_files_edits_with_the_other_pieces_edits_rendered_for_it() {
		let template = "export const MyThing = 1;\nlet b;\n";
		let (user, user_replacer) = named("UserCard");
		let (team, team_replacer) = named("TeamCard");
		let work = Work {
			before: template,
			files: vec![
				FileWork {
					rendering: Rendering::new(template, &user, &user_replacer).unwrap(),
					edits: vec![edit("user", 1..2, &["let c;\n"], &[(1..2, "let c;\n")])],
				},
				FileWork {
					rendering: Rendering::new(template, &team, &team_replacer).unwrap(),
					edits: vec![edit("team", 2..2, &["use(TeamCard);\n"], &[(2..2, "use(MyThing);\n")])],
				},
			],
		};

		let (change, demoted) = work.finish("pieces/x/files/x.ts".to_owned());

		assert!(demoted.is_empty(), "{demoted:?}");
		assert_eq!(
			change.map(|change| change.after).as_deref(),
			Some("export const MyThing = 1;\nlet c;\nuse(MyThing);\n")
		);
	}

	#[test]
	fn finish_should_demote_an_edit_that_runs_on_from_another_pieces_last_line() {
		let template = "a\nb\nc\n";
		let (values, replacer) = named("UserCard");
		let rendering = || Rendering::new(template, &values, &replacer).unwrap();
		let work = Work {
			before: template,
			files: vec![
				FileWork {
					rendering: rendering(),
					edits: vec![edit("first", 2..3, &["c"], &[(2..3, "c")])],
				},
				FileWork {
					rendering: rendering(),
					edits: vec![edit("second", 3..3, &["d\n"], &[(3..3, "d\n")])],
				},
			],
		};

		let (change, demoted) = work.finish("pieces/x/files/x.ts".to_owned());

		assert_eq!(change.map(|change| change.after).as_deref(), Some("a\nb\nc"));
		let [hand] = demoted.as_slice() else {
			panic!("{demoted:?}");
		};
		assert_eq!(hand.instance, "second");
		assert_eq!(hand.reason, NOT_WITH_THE_PIECES);
	}

	#[test]
	fn spliced_should_refuse_a_line_without_a_line_feed_before_another() {
		let new = ["c".to_owned()];
		let after = ["d\n".to_owned()];

		assert_eq!(spliced("a\nb\n", &[(1..2, &new[..])]).as_deref(), Some("a\nc"));
		assert_eq!(spliced("a\nb\n", &[(1..2, &new[..]), (2..2, &after[..])]), None);
	}

	#[test]
	fn line_endings_should_follow_the_base_when_every_line_of_it_ends_alike() {
		assert!(unedited(b"a\r\nb\r\n", Digest::of(b"a\nb\n")));
		assert!(!unedited(b"a\r\nc\r\n", Digest::of(b"a\nb\n")));
		assert_eq!(with_endings_of("a\nb\n", "a\r\nc\r\n".to_owned()), "a\nc\n");
		assert_eq!(with_endings_of("a\r\nb\r\n", "a\nc\n".to_owned()), "a\r\nc\r\n");
		assert_eq!(with_endings_of("a\r\nb\n", "a\nc\r\n".to_owned()), "a\nc\r\n");
	}

	#[test]
	fn styled_imports_should_find_the_relative_ones_with_an_extension_the_style_writes() {
		let code = "import a from \"react\";\nimport { b } from \"./b.js\";\nimport c from \"../c\";\nimport \"./d.css\";\nexport * from \"./e.ts\";\n";

		assert_eq!(styled_imports(code, ImportStyle::RuntimeExtension), [(1, "./b.js")]);
		assert_eq!(
			styled_imports(code, ImportStyle::SourceExtension),
			[(1, "./b.js"), (4, "./e.ts")]
		);
	}
}
