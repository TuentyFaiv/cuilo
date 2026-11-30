//! The reverse of a render: edits to a rendered template mapped back onto the template, each proven by rendering the
//! edited template again.

use std::collections::BTreeMap;
use std::ops::Range;

use imara_diff::{Algorithm, Diff, InternedInput, TokenSource};

use super::blocks::{self, BlockError};
use super::replace::Replacer;
use crate::model::Values;

/// Replaces template lines with new text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Op {
	/// The 0-based template lines replaced; empty to insert before `lines.start`.
	pub lines: Range<usize>,
	/// The new template text, whole lines with their line endings.
	pub text: String,
}

/// An input value in the user's text, turned back into its example.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Substituted {
	/// The input.
	pub input: String,
	/// The value as the text has it.
	pub value: String,
	/// The example the template now has there.
	pub example: String,
}

/// An edit mapped onto the template.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mapped {
	/// The template lines it replaces.
	pub ops: Vec<Op>,
	/// The input values it turned back into examples.
	pub substituted: Vec<Substituted>,
}

/// A template as one render of it shows it: which template line each rendered line comes from, and which parts of
/// it the inputs' values replaced.
pub(crate) struct Rendering<'a> {
	template: &'a str,
	lines: Vec<RenderedLine>,
	text: String,
	values: &'a Values,
	replacer: &'a Replacer,
	reverse: Vec<Reverse>,
}

/// One line of a render.
struct RenderedLine {
	/// The template line it comes from.
	index: usize,
	/// What follows the code on a template line that ends in an inline `@cuilo if`, without the line ending.
	suffix: Option<String>,
	/// Its parts, in order.
	parts: Vec<Part>,
}

/// A stretch of a rendered line and the template text it comes from.
#[derive(Clone, Debug)]
struct Part {
	source: String,
	rendered: String,
	/// Whether an input's value replaced the example `source`.
	replaced: bool,
}

/// A value the render writes, and the examples that render to it.
#[derive(Clone, Debug)]
struct Reverse {
	value: String,
	/// Each example, with its input.
	examples: Vec<(String, String)>,
	/// Whether the value only replaces a one-word or number example, so it counts only as a whole word.
	literal: bool,
}

/// Where a value stands in a text, by char index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Found {
	start: usize,
	end: usize,
	value: usize,
	whole: bool,
	counts: bool,
}

/// Why a template cannot be mapped at all.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RenderingError {
	/// Its directives are invalid.
	#[error(transparent)]
	Blocks(#[from] BlockError),
	/// An example spans lines, so lines cannot be told apart.
	#[error("an input's example spans lines")]
	Spans,
}

impl<'a> Rendering<'a> {
	/// `template` rendered with `values` and `replacer`, line by line.
	pub(crate) fn new(template: &'a str, values: &'a Values, replacer: &'a Replacer) -> Result<Self, RenderingError> {
		let template_lines: Vec<&str> = template.split_inclusive('\n').collect();
		let mut lines = Vec::new();
		for kept in blocks::kept(template, values)? {
			let suffix = kept.inline.then(|| {
				let raw = template_lines.get(kept.index).copied().unwrap_or_default();
				let code = without_ending(&kept.text);
				without_ending(raw).get(code.len()..).unwrap_or_default().to_owned()
			});
			let parts = replacer
				.segments(&kept.text)
				.into_iter()
				.map(|segment| Part {
					source: segment.source.to_owned(),
					rendered: segment.rendered.to_owned(),
					replaced: segment.rule.is_some(),
				})
				.collect();
			lines.push(RenderedLine {
				index: kept.index,
				suffix,
				parts,
			});
		}
		let text: String = lines
			.iter()
			.flat_map(|line| &line.parts)
			.map(|part| part.rendered.as_str())
			.collect();
		if text != super::render(template, values, replacer)? {
			return Err(RenderingError::Spans);
		}
		Ok(Self {
			template,
			lines,
			text,
			values,
			replacer,
			reverse: reverse_table(replacer),
		})
	}

	/// The render.
	pub(crate) fn text(&self) -> &str {
		&self.text
	}

	/// The render with each of `changes`, rendered lines replaced by new ones, applied; they must not overlap.
	pub(crate) fn changed(&self, changes: &[(Range<usize>, &[&str])]) -> String {
		let lines: Vec<&str> = self.text.split_inclusive('\n').collect();
		let mut sorted: Vec<&(Range<usize>, &[&str])> = changes.iter().collect();
		sorted.sort_by_key(|(range, _)| (range.start, range.end));
		let mut text = String::with_capacity(self.text.len());
		let mut at = 0;
		for (range, new) in sorted {
			text.extend(lines.get(at..range.start).unwrap_or_default().iter().copied());
			text.extend(new.iter().copied());
			at = range.end.max(at);
		}
		text.extend(lines.get(at..).unwrap_or_default().iter().copied());
		text
	}

	/// Whether the template with `ops` applied renders to `expected`.
	pub(crate) fn proves(&self, ops: &[&Op], expected: &str) -> bool {
		self.rendered(ops).is_some_and(|rendered| rendered == expected)
	}

	/// The render of the template with `ops` applied; `None` when its directives no longer read.
	pub(crate) fn rendered(&self, ops: &[&Op]) -> Option<String> {
		super::render(&apply(self.template, ops), self.values, self.replacer).ok()
	}

	/// The template edit that replaces the rendered lines `old` with `new`, or why there is none: where the template
	/// cannot be told from the render, or an input's value in `new` could come from more than one example.
	pub(crate) fn map(&self, old: Range<usize>, new: &[&str]) -> Result<Mapped, String> {
		let lines = self
			.lines
			.get(old.clone())
			.ok_or_else(|| "these lines are not in the render".to_owned())?;
		if new.is_empty() {
			let mut ops: Vec<Op> = Vec::new();
			for line in lines {
				match ops.last_mut() {
					Some(op) if op.lines.end == line.index => op.lines.end += 1,
					_ => ops.push(Op {
						lines: line.index..line.index + 1,
						text: String::new(),
					}),
				}
			}
			return Ok(Mapped {
				ops,
				substituted: Vec::new(),
			});
		}
		if lines.is_empty() {
			let next = self.next_after(old.start);
			if next != self.free_before(old.start) {
				return Err(
					"the new lines fall where the template has `@cuilo` lines or lines this piece does not render, so where they go is ambiguous"
						.to_owned(),
				);
			}
			let (text, substituted) = self.unrender(&[], &new.concat())?;
			return Ok(Mapped {
				ops: vec![Op {
					lines: next..next,
					text,
				}],
				substituted,
			});
		}
		let mut mapped = Mapped::default();
		if lines.len() == new.len() {
			for (line, text) in lines.iter().zip(new) {
				let parts: Vec<&Part> = line.parts.iter().collect();
				let (code, substituted) = self.unrender(&parts, text)?;
				let text = match &line.suffix {
					Some(suffix) => {
						let body = without_ending(&code);
						format!("{body}{suffix}{}", &code[body.len()..])
					}
					None => code,
				};
				mapped.ops.push(Op {
					lines: line.index..line.index + 1,
					text,
				});
				mapped.substituted.extend(substituted);
			}
			return Ok(mapped);
		}
		if lines.iter().any(|line| line.suffix.is_some()) {
			return Err(
				"it changes a line that an inline `@cuilo if` keeps, and the number of lines, so where the condition goes is ambiguous"
					.to_owned(),
			);
		}
		let first = lines.first().map_or(0, |line| line.index);
		let next = first + lines.len();
		if lines.windows(2).any(|pair| pair[1].index != pair[0].index + 1)
			|| self.free_before(old.start) != first
			|| self.next_after(old.end) != next
		{
			return Err(
				"it changes the number of lines next to or across an `@cuilo` block of the template, so where the new lines go is ambiguous"
					.to_owned(),
			);
		}
		let parts: Vec<&Part> = lines.iter().flat_map(|line| &line.parts).collect();
		let (text, substituted) = self.unrender(&parts, &new.concat())?;
		mapped.ops.push(Op {
			lines: first..first + lines.len(),
			text,
		});
		mapped.substituted = substituted;
		Ok(mapped)
	}

	/// The template line right after the one rendered line `at - 1` comes from; 0 for the first rendered line.
	fn free_before(&self, at: usize) -> usize {
		at.checked_sub(1)
			.and_then(|before| self.lines.get(before))
			.map_or(0, |line| line.index + 1)
	}

	/// The template line that rendered line `at` comes from, or the template's line count past the last one.
	fn next_after(&self, at: usize) -> usize {
		self
			.lines
			.get(at)
			.map_or_else(|| self.template.split_inclusive('\n').count(), |line| line.index)
	}

	/// Template text that renders to `new` where the render had `old`: the template text of each part of `old` that
	/// `new` keeps as it was, and the rest of `new` with the inputs' values turned back into their examples.
	fn unrender(&self, old: &[&Part], new: &str) -> Result<(String, Vec<Substituted>), String> {
		let old_chars: Vec<char> = old.iter().flat_map(|part| part.rendered.chars()).collect();
		let new_chars: Vec<char> = new.chars().collect();
		let mut starts = Vec::with_capacity(old.len());
		let mut part_of = Vec::with_capacity(old_chars.len());
		for (index, part) in old.iter().enumerate() {
			starts.push(part_of.len());
			part_of.extend(std::iter::repeat_n(index, part.rendered.chars().count()));
		}
		let (mut old_pairs, mut new_pairs) = pairs(&old_chars, &new_chars);
		let found = self.found(&new_chars);
		loop {
			let mut changed = false;
			for (index, part) in old.iter().enumerate() {
				if !part.replaced {
					continue;
				}
				let span = starts[index]..starts[index] + part.rendered.chars().count();
				if span.is_empty() {
					if !empty_kept(&old_pairs, span.start, new_chars.len()) {
						return Err(
							"an input of this piece has an empty value, and the edit is next to where its example goes, so cuilo cannot tell where it goes"
								.to_owned(),
						);
					}
					continue;
				}
				let first = old_pairs[span.start];
				let intact = span
					.clone()
					.all(|at| old_pairs[at].is_some() && old_pairs[at] == first.map(|first| first + at - span.start));
				if !intact && span.clone().any(|at| old_pairs[at].is_some()) {
					unpair_old(&mut old_pairs, &mut new_pairs, span);
					changed = true;
				}
			}
			for found in &found {
				let span = found.start..found.end;
				let kept = span.clone().filter(|at| new_pairs[*at].is_some()).count();
				if kept > 0 && kept < span.len() {
					for at in span {
						if let Some(old_at) = new_pairs[at].take() {
							old_pairs[old_at] = None;
						}
					}
					changed = true;
				}
			}
			if !changed {
				break;
			}
		}
		let mut text = String::with_capacity(new.len());
		let mut substituted = Vec::new();
		let (mut at_old, mut at_new) = (0, 0);
		while at_old < old_chars.len() || at_new < new_chars.len() {
			if at_new < new_chars.len() && old_pairs.get(at_old).copied().flatten() == Some(at_new) {
				let index = part_of[at_old];
				for empty in
					(0..old.len()).filter(|other| *other != index && old[*other].rendered.is_empty() && starts[*other] == at_old)
				{
					text.push_str(&old[empty].source);
				}
				if !old[index].replaced {
					text.push(old_chars[at_old]);
				} else if at_old == starts[index] {
					text.push_str(&old[index].source);
				}
				at_old += 1;
				at_new += 1;
				continue;
			}
			let start = at_new;
			while at_new < new_chars.len() && new_pairs[at_new].is_none() {
				at_new += 1;
			}
			while at_old < old_chars.len() && old_pairs[at_old].is_none() {
				at_old += 1;
			}
			self.reverse(&new_chars, start..at_new, &found, &mut text, &mut substituted)?;
		}
		for (index, part) in old.iter().enumerate() {
			if part.rendered.is_empty() && starts[index] == old_chars.len() {
				text.push_str(&part.source);
			}
		}
		Ok((text, substituted))
	}

	/// Every place in `text` that holds a value the render writes.
	fn found(&self, text: &[char]) -> Vec<Found> {
		let mut found = Vec::new();
		for (index, reverse) in self.reverse.iter().enumerate() {
			let value: Vec<char> = reverse.value.chars().collect();
			for start in 0..text.len() {
				if !text[start..].starts_with(&value) {
					continue;
				}
				let end = start + value.len();
				let (before, after) = (boundary(text, start), boundary(text, end));
				let whole = before && after;
				found.push(Found {
					start,
					end,
					value: index,
					whole,
					counts: if reverse.literal { whole } else { before || after },
				});
			}
		}
		found.sort_by_key(|found| (found.start, std::cmp::Reverse(found.end)));
		found
	}

	/// Appends `text[span]`, with each input value in it turned back into its example, to `out`; refused where a
	/// value could come from more than one example, or stands inside a longer word.
	fn reverse(
		&self,
		text: &[char],
		span: Range<usize>,
		found: &[Found],
		out: &mut String,
		substituted: &mut Vec<Substituted>,
	) -> Result<(), String> {
		let inside: Vec<&Found> = found
			.iter()
			.filter(|found| span.start <= found.start && found.end <= span.end)
			.collect();
		let counted: Vec<&Found> = inside.iter().copied().filter(|found| found.counts).collect();
		let mut chosen: Vec<&Found> = Vec::new();
		for candidate in &counted {
			let overlapping: Vec<&&Found> = counted
				.iter()
				.filter(|other| other.start < candidate.end && candidate.start < other.end && **other != *candidate)
				.collect();
			let wins = overlapping
				.iter()
				.all(|other| candidate.whole && !other.whole && contains(candidate, other));
			let loses = overlapping
				.iter()
				.any(|other| other.whole && !candidate.whole && contains(other, candidate));
			if loses {
				continue;
			}
			if !wins {
				let words: Vec<String> = std::iter::once(*candidate)
					.chain(overlapping.iter().map(|other| **other))
					.map(|found| format!("`{}`", self.reverse[found.value].value))
					.collect();
				return Err(format!(
					"the new text has the input values {} overlapping in `{}`, so cuilo cannot tell which example it comes from",
					words.join(" and "),
					text_of(text, word_around(text, candidate.start, candidate.end))
				));
			}
			chosen.push(candidate);
		}
		for found in &inside {
			if !chosen.iter().any(|chosen| contains(chosen, found)) {
				let reverse = &self.reverse[found.value];
				return Err(format!(
					"`{}` holds `{}`, the value of `{}`, inside a longer word, so cuilo cannot tell whether it comes from the input",
					text_of(text, word_around(text, found.start, found.end)),
					reverse.value,
					reverse.examples.first().map_or("", |(_, input)| input.as_str())
				));
			}
		}
		let mut at = span.start;
		for found in chosen {
			let reverse = &self.reverse[found.value];
			let [(example, input)] = reverse.examples.as_slice() else {
				let examples: Vec<String> = reverse
					.examples
					.iter()
					.map(|(example, _)| format!("`{example}`"))
					.collect();
				return Err(format!(
					"`{}` is what {} render to, so cuilo cannot tell which one the template should have",
					reverse.value,
					examples.join(", ")
				));
			};
			out.extend(&text[at..found.start]);
			out.push_str(example);
			substituted.push(Substituted {
				input: input.clone(),
				value: reverse.value.clone(),
				example: example.clone(),
			});
			at = found.end;
		}
		out.extend(&text[at..span.end]);
		Ok(())
	}
}

/// `template` with `ops` applied; they must not overlap.
pub(crate) fn apply(template: &str, ops: &[&Op]) -> String {
	let lines: Vec<&str> = template.split_inclusive('\n').collect();
	let mut sorted: Vec<&Op> = ops.to_vec();
	sorted.sort_by_key(|op| (op.lines.start, op.lines.end));
	let mut text = String::with_capacity(template.len());
	let mut at = 0;
	for op in sorted {
		text.extend(lines.get(at..op.lines.start).unwrap_or_default().iter().copied());
		text.push_str(&op.text);
		at = op.lines.end.max(at);
	}
	text.extend(lines.get(at..).unwrap_or_default().iter().copied());
	text
}

/// Whether two edits of one template touch the same lines: they overlap, insert at the same place, one inserts
/// inside what the other replaces, or one ends in a line without a line feed that the other's text would run on
/// from.
pub(crate) fn overlap(a: &Op, b: &Op) -> bool {
	let inside = |op: &Op, at: usize| op.lines.start < at && at < op.lines.end;
	let runs_on =
		|op: &Op, next: &Op| !op.text.is_empty() && !op.text.ends_with('\n') && next.lines.start == op.lines.end;
	if runs_on(a, b) || runs_on(b, a) {
		return true;
	}
	match (a.lines.is_empty(), b.lines.is_empty()) {
		(true, true) => a.lines.start == b.lines.start,
		(true, false) => inside(b, a.lines.start),
		(false, true) => inside(a, b.lines.start),
		(false, false) => a.lines.start < b.lines.end && b.lines.start < a.lines.end,
	}
}

/// The values the rules of `replacer` write, each with the examples that render to it.
fn reverse_table(replacer: &Replacer) -> Vec<Reverse> {
	let mut table: BTreeMap<&str, Reverse> = BTreeMap::new();
	for rule in replacer.rules() {
		if rule.replacement.is_empty() {
			continue;
		}
		let entry = table.entry(&rule.replacement).or_insert_with(|| Reverse {
			value: rule.replacement.clone(),
			examples: Vec::new(),
			literal: false,
		});
		entry.literal |= rule.literal;
		if !entry.examples.iter().any(|(example, _)| *example == rule.pattern) {
			entry.examples.push((rule.pattern.clone(), rule.input.clone()));
		}
	}
	table.into_values().collect()
}

/// Which char of `new` each char of `old` is kept as, and the other way around, by a char diff.
fn pairs(old: &[char], new: &[char]) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
	let input = InternedInput::new(Chars(old), Chars(new));
	let diff = Diff::compute(Algorithm::Myers, &input);
	let mut old_pairs = vec![None; old.len()];
	let mut new_pairs = vec![None; new.len()];
	let (mut at_old, mut at_new) = (0, 0);
	let mut pair_until = |old_end: usize, at_old: &mut usize, at_new: &mut usize| {
		while *at_old < old_end {
			old_pairs[*at_old] = Some(*at_new);
			new_pairs[*at_new] = Some(*at_old);
			*at_old += 1;
			*at_new += 1;
		}
	};
	for hunk in diff.hunks() {
		pair_until(hunk.before.start as usize, &mut at_old, &mut at_new);
		at_old = hunk.before.end as usize;
		at_new = hunk.after.end as usize;
	}
	pair_until(old.len(), &mut at_old, &mut at_new);
	(old_pairs, new_pairs)
}

/// Unpairs the chars of `old` in `span` and the chars of `new` they were kept as.
fn unpair_old(old_pairs: &mut [Option<usize>], new_pairs: &mut [Option<usize>], span: Range<usize>) {
	for at in span {
		if let Some(new_at) = old_pairs[at].take() {
			new_pairs[new_at] = None;
		}
	}
}

/// Whether an empty part at `at` of the old text stays between the same kept chars in the new one.
fn empty_kept(old_pairs: &[Option<usize>], at: usize, new_len: usize) -> bool {
	let before = match at.checked_sub(1) {
		None => Some(None),
		Some(previous) => old_pairs[previous].map(Some),
	};
	let after = match old_pairs.get(at) {
		None => Some(None),
		Some(next) => next.map(Some),
	};
	match (before, after) {
		(Some(Some(before)), Some(Some(after))) => after == before + 1,
		(Some(None), Some(Some(after))) => after == 0,
		(Some(Some(before)), Some(None)) => before + 1 == new_len,
		(Some(None), Some(None)) => new_len == 0,
		_ => false,
	}
}

/// Whether `outer` covers `inner`.
fn contains(outer: &Found, inner: &Found) -> bool {
	outer.start <= inner.start && inner.end <= outer.end
}

/// Whether a word starts or ends at char `at` of `text`, the way inputs split into words: at either end, next to a
/// char that is not a letter or digit, or where an upper-case letter starts a word.
fn boundary(text: &[char], at: usize) -> bool {
	let (Some(&before), Some(&after)) = (at.checked_sub(1).and_then(|index| text.get(index)), text.get(at)) else {
		return true;
	};
	if !before.is_alphanumeric() || !after.is_alphanumeric() {
		return true;
	}
	after.is_uppercase()
		&& (before.is_lowercase()
			|| before.is_numeric()
			|| (before.is_uppercase() && text.get(at + 1).is_some_and(|next| next.is_lowercase())))
}

/// The letters and digits around `start..end` of `text`, for messages.
fn word_around(text: &[char], start: usize, end: usize) -> Range<usize> {
	let mut from = start;
	while from > 0 && text[from - 1].is_alphanumeric() {
		from -= 1;
	}
	let mut to = end;
	while to < text.len() && text[to].is_alphanumeric() {
		to += 1;
	}
	from..to
}

fn text_of(text: &[char], span: Range<usize>) -> String {
	text[span].iter().collect()
}

/// `line` without its line ending.
fn without_ending(line: &str) -> &str {
	line
		.strip_suffix('\n')
		.map_or(line, |line| line.strip_suffix('\r').unwrap_or(line))
}

/// Chars as diff tokens.
struct Chars<'a>(&'a [char]);

impl<'a> TokenSource for Chars<'a> {
	type Token = char;
	type Tokenizer = std::iter::Copied<std::slice::Iter<'a, char>>;

	fn tokenize(&self) -> Self::Tokenizer {
		self.0.iter().copied()
	}

	fn estimate_tokens(&self) -> u32 {
		u32::try_from(self.0.len()).unwrap_or(u32::MAX)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::model::Value;
	use crate::template::Example;

	/// A template's render with `name` set to `value`, whose example is `MyThing`, and with the `count` example `3`
	/// set to `8`.
	struct Fixture {
		values: Values,
		replacer: Replacer,
	}

	impl Fixture {
		fn new(name: &str, extra: &[(&str, &str, &str)]) -> Self {
			let mut values = Values::from([
				("name".to_owned(), Value::String(name.to_owned())),
				("count".to_owned(), Value::Number(8)),
				("styled".to_owned(), Value::Bool(false)),
			]);
			for (input, _, value) in extra {
				values.insert((*input).to_owned(), Value::String((*value).to_owned()));
			}
			let mut examples = vec![
				Example {
					input: "name",
					text: "MyThing".into(),
					value: &values["name"],
				},
				Example {
					input: "count",
					text: "3".into(),
					value: &values["count"],
				},
			];
			for (input, example, _) in extra {
				examples.push(Example {
					input,
					text: (*example).into(),
					value: &values[*input],
				});
			}
			let replacer = Replacer::new(&examples).unwrap();
			Self { values, replacer }
		}

		fn rendering<'a>(&'a self, template: &'a str) -> Rendering<'a> {
			Rendering::new(template, &self.values, &self.replacer).unwrap()
		}
	}

	/// The template with the render's lines `old` replaced by `new`, proven.
	fn mapped(fixture: &Fixture, template: &str, old: Range<usize>, new: &[&str]) -> Result<(String, Mapped), String> {
		let rendering = fixture.rendering(template);
		let mapped = rendering.map(old.clone(), new)?;
		let ops: Vec<&Op> = mapped.ops.iter().collect();
		let expected = rendering.changed(&[(old, new)]);
		assert!(rendering.proves(&ops, &expected), "the proof fails for {mapped:?}");
		Ok((apply(template, &ops), mapped))
	}

	const CARD: &str = "export function MyThing() {\n\treturn 'my-thing';\n}\n";

	#[test]
	fn a_literal_edit_should_map_onto_the_same_template_line() {
		let fixture = Fixture::new("UserCard", &[]);

		let (template, mapped) = mapped(&fixture, CARD, 1..2, &["\treturn null;\n"]).unwrap();

		assert_eq!(template, "export function MyThing() {\n\treturn null;\n}\n");
		assert_eq!(mapped.substituted, []);
	}

	#[test]
	fn a_value_the_line_already_had_should_keep_its_example() {
		let fixture = Fixture::new("Card", &[]);

		let (template, _) = mapped(&fixture, CARD, 1..2, &["\treturn 'card' + 1;\n"]).unwrap();

		assert_eq!(template, "export function MyThing() {\n\treturn 'my-thing' + 1;\n}\n");
	}

	#[test]
	fn new_values_should_become_their_examples_in_every_case_form() {
		let fixture = Fixture::new("UserCard", &[]);

		let (template, mapped) = mapped(
			&fixture,
			CARD,
			3..3,
			&["export const userCard = new UserCardList('user_card', USER_CARD);\n"],
		)
		.unwrap();

		assert_eq!(
			template,
			"export function MyThing() {\n\treturn 'my-thing';\n}\nexport const myThing = new MyThingList('my_thing', MY_THING);\n"
		);
		let examples: Vec<&str> = mapped.substituted.iter().map(|each| each.example.as_str()).collect();
		assert_eq!(examples, ["myThing", "MyThing", "my_thing", "MY_THING"]);
	}

	#[test]
	fn a_plural_input_should_win_over_the_name_inside_it() {
		let fixture = Fixture::new("BlogPost", &[("plural", "MyThings", "BlogPosts")]);

		let (template, _) = mapped(&fixture, CARD, 3..3, &["const blogPosts = [];\n"]).unwrap();

		assert!(template.ends_with("const myThings = [];\n"), "{template}");
	}

	#[test]
	fn a_number_should_count_only_as_a_whole_word() {
		let fixture = Fixture::new("UserCard", &[]);

		let (template, _) = mapped(&fixture, CARD, 3..3, &["const size = 8;\n"]).unwrap();
		let inside = fixture.rendering(CARD).map(3..3, &["const size = 18;\n"]).unwrap_err();

		assert!(template.ends_with("const size = 3;\n"), "{template}");
		assert!(
			inside.contains("`18` holds `8`, the value of `count`, inside a longer word"),
			"{inside}"
		);
	}

	#[test]
	fn a_value_several_examples_render_to_should_need_a_hand_edit() {
		let fixture = Fixture::new("Card", &[]);

		let error = fixture.rendering(CARD).map(3..3, &["const card = 1;\n"]).unwrap_err();

		assert!(
			error.starts_with("`card` is what ") && error.contains("`myThing`"),
			"{error}"
		);
	}

	#[test]
	fn a_deleted_line_should_delete_its_template_line() {
		let fixture = Fixture::new("UserCard", &[]);

		let (template, _) = mapped(&fixture, CARD, 1..2, &[]).unwrap();

		assert_eq!(template, "export function MyThing() {\n}\n");
	}

	#[test]
	fn an_edited_value_should_be_written_as_the_user_wrote_it() {
		let fixture = Fixture::new("UserCard", &[]);

		let (template, _) = mapped(&fixture, CARD, 0..1, &["export function UserCart() {\n"]).unwrap();

		assert!(template.starts_with("export function UserCart() {\n"), "{template}");
	}

	const STYLED: &str = "a\n// @cuilo if styled\nb\n// @cuilo end\nc(); // @cuilo if !styled\nd\n";

	#[test]
	fn an_edit_of_an_inline_condition_line_should_keep_the_condition() {
		let fixture = Fixture::new("UserCard", &[]);

		let (template, _) = mapped(&fixture, STYLED, 1..2, &["c(1);\n"]).unwrap();

		assert_eq!(
			template,
			"a\n// @cuilo if styled\nb\n// @cuilo end\nc(1); // @cuilo if !styled\nd\n"
		);
	}

	#[test]
	fn new_lines_next_to_a_block_should_need_a_hand_edit() {
		let fixture = Fixture::new("UserCard", &[]);

		let error = fixture.rendering(STYLED).map(1..1, &["x\n"]).unwrap_err();
		let (template, _) = mapped(&fixture, STYLED, 3..3, &["x\n"]).unwrap();

		assert!(error.contains("ambiguous"), "{error}");
		assert_eq!(template, format!("{STYLED}x\n"));
	}

	#[test]
	fn more_lines_next_to_a_block_should_need_a_hand_edit() {
		let fixture = Fixture::new("UserCard", &[]);

		let error = fixture.rendering(STYLED).map(0..1, &["a\n", "x\n"]).unwrap_err();
		let (template, _) = mapped(&fixture, STYLED, 2..3, &["d\n", "e\n"]).unwrap();

		assert!(error.contains("ambiguous"), "{error}");
		assert!(template.ends_with("c(); // @cuilo if !styled\nd\ne\n"), "{template}");
	}

	#[test]
	fn the_proof_should_reject_text_that_renders_to_something_else() {
		let fixture = Fixture::new("UserCard", &[]);
		let rendering = fixture.rendering(CARD);
		let new = ["// see MyThing\n"];

		let mapped = rendering.map(3..3, &new).unwrap();
		let ops: Vec<&Op> = mapped.ops.iter().collect();

		assert!(!rendering.proves(&ops, &rendering.changed(&[(3..3, &new)])));
	}

	#[test]
	fn overlap_should_catch_edits_of_the_same_lines() {
		let op = |lines: Range<usize>| Op {
			lines,
			text: String::new(),
		};

		assert!(overlap(&op(2..4), &op(3..5)));
		assert!(overlap(&op(3..3), &op(3..3)));
		assert!(overlap(&op(2..5), &op(3..3)));
		assert!(!overlap(&op(2..3), &op(3..3)));
		assert!(!overlap(&op(2..3), &op(3..4)));
	}

	#[test]
	fn overlap_should_catch_a_last_line_without_a_line_feed_and_what_follows_it() {
		let op = |lines: Range<usize>, text: &str| Op {
			lines,
			text: text.to_owned(),
		};

		assert!(overlap(&op(2..3, "c"), &op(3..3, "d\n")));
		assert!(overlap(&op(3..3, "d\n"), &op(2..3, "c")));
		assert!(overlap(&op(3..3, "x"), &op(3..4, "y\n")));
		assert!(!overlap(&op(2..3, "c\n"), &op(3..3, "d\n")));
		assert!(!overlap(&op(2..3, ""), &op(3..3, "d\n")));
	}
}
