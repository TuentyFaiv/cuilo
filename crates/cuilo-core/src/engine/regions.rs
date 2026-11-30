//! Finding the region a patch inserted by the lines around it, so the same text elsewhere in the file is never
//! taken for it.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use super::{Engine, EngineError};
use crate::model::Digest;
use crate::workspace::{Location, PatchRecord};

/// How many lines on each side of a region its [`Location`] covers.
const LINES: usize = 2;

/// The location of `text[start..end]`: the lines on either side of it, past the `known` regions right next to it.
pub(super) fn location(text: &str, start: usize, end: usize, known: &[&str]) -> Location {
	let from = skip_back(text, start, known);
	let to = skip_forward(text, end, known);
	Location {
		before: Digest::of(&text.as_bytes()[lines_before(text, from)..from]),
		after: Digest::of(&text.as_bytes()[to..lines_after(text, to)]),
	}
}

/// Where `region`, inserted at `at`, starts in `text`: the only occurrence with the recorded lines on both sides,
/// else the only one with them on one side; `None` when no occurrence, or more than one, fits best.
pub(super) fn find(text: &str, region: &str, at: &Location, known: &[&str]) -> Option<usize> {
	if region.is_empty() {
		return None;
	}
	let mut best = 0;
	let mut fitting = Vec::new();
	let mut from = 0;
	while let Some(offset) = text[from..].find(region) {
		let start = from + offset;
		let here = location(text, start, start + region.len(), known);
		let fits = usize::from(here.before == at.before) + usize::from(here.after == at.after);
		if fits > best {
			best = fits;
			fitting.clear();
		}
		if fits == best {
			fitting.push(start);
		}
		from = start + text[start..].chars().next().map_or(1, char::len_utf8);
	}
	match fitting.as_slice() {
		[start] if best > 0 => Some(*start),
		_ => None,
	}
}

/// `text` without each of `regions`, found by where they were inserted and taken out in any order a region nested
/// in another needs, with the round each one went in: a region nested in another goes a round earlier. `None` when
/// one of them is not found.
pub(super) fn without(text: &str, regions: &[(&str, Location)], known: &[&str]) -> Option<(String, Vec<usize>)> {
	let mut text = text.to_owned();
	let mut rounds = vec![0; regions.len()];
	let mut round = 0;
	while rounds.contains(&0) {
		round += 1;
		let mut found: Vec<(usize, usize)> = (0..regions.len())
			.filter(|index| rounds[*index] == 0)
			.filter_map(|index| find(&text, regions[index].0, &regions[index].1, known).map(|start| (start, index)))
			.collect();
		found.sort_unstable();
		let mut taken: Vec<(usize, usize)> = Vec::new();
		for (start, index) in found {
			let end = start + regions[index].0.len();
			match taken.last() {
				Some(last) if *last == (start, end) => {}
				Some((_, last_end)) if start < *last_end => continue,
				_ => taken.push((start, end)),
			}
			rounds[index] = round;
		}
		if taken.is_empty() {
			return None;
		}
		for (start, end) in taken.into_iter().rev() {
			text.replace_range(start..end, "");
		}
	}
	Some((text, rounds))
}

/// Where `next`, which `text` became when a patch inserted `inserted`, holds it: where the two part, when `next` is
/// `text` with `inserted` added there, else its first occurrence.
pub(super) fn inserted_at(text: &str, next: &str, inserted: &str) -> Option<usize> {
	let mut at = text.bytes().zip(next.bytes()).take_while(|(a, b)| a == b).count();
	while !text.is_char_boundary(at) {
		at -= 1;
	}
	let fits = next.len() == text.len() + inserted.len()
		&& next.get(at..at + inserted.len()) == Some(inserted)
		&& next[at + inserted.len()..] == text[at..];
	if fits { Some(at) } else { next.find(inserted) }
}

/// `texts` without empty and repeated ones, longest first: the regions [`location`] skips.
pub(super) fn known<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
	let mut known: Vec<&str> = texts
		.into_iter()
		.filter(|text| !text.is_empty())
		.collect::<BTreeSet<_>>()
		.into_iter()
		.collect();
	known.sort_by_key(|text| Reverse(text.len()));
	known
}

/// Whether `record` relies on the region `digest`, whose text is `text`: it records the same text, or it found
/// text in the file, `found`, that the region holds.
pub(super) fn relies_on(record: &PatchRecord, digest: &Digest, text: &str, found: Option<&str>) -> bool {
	record.region == *digest
		|| (record.inserted.is_none() && found.is_some_and(|found| !found.is_empty() && text.contains(found)))
}

impl Engine {
	/// The text `.cuilo/objects` keeps for `digest`, if it has it.
	pub(super) fn cached_text(&self, digest: &Digest) -> Result<Option<String>, EngineError> {
		Ok(
			self
				.store()
				.get(digest)?
				.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
		)
	}
}

/// Where `at` ends up once the `known` regions right before it are passed.
fn skip_back(text: &str, mut at: usize, known: &[&str]) -> usize {
	while let Some(region) = known.iter().find(|region| text[..at].ends_with(**region)) {
		at -= region.len();
	}
	at
}

/// Where `at` ends up once the `known` regions right after it are passed.
fn skip_forward(text: &str, mut at: usize, known: &[&str]) -> usize {
	while let Some(region) = known.iter().find(|region| text[at..].starts_with(**region)) {
		at += region.len();
	}
	at
}

/// The start of the [`LINES`] lines before `at`, the one it is on counting when it is not at a line's start.
fn lines_before(text: &str, at: usize) -> usize {
	let mut start = at;
	for _ in 0..LINES {
		if start == 0 {
			break;
		}
		let head = &text[..start];
		let head = head.strip_suffix('\n').unwrap_or(head);
		start = head.rfind('\n').map_or(0, |newline| newline + 1);
	}
	start
}

/// The end of the [`LINES`] lines from `at`, the rest of the one it is on counting, line breaks included.
fn lines_after(text: &str, at: usize) -> usize {
	let mut end = at;
	for _ in 0..LINES {
		if end == text.len() {
			break;
		}
		end = text[end..].find('\n').map_or(text.len(), |newline| end + newline + 1);
	}
	end
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Where `region` is in `text` when a patch inserted it at `start`.
	fn recorded(text: &str, start: usize, region: &str, known: &[&str]) -> Location {
		location(text, start, start + region.len(), known)
	}

	#[test]
	fn find_should_tell_the_inserted_occurrence_from_the_same_text_elsewhere() {
		let text = "APP_PORT=3000\nDEBUG=1\nPORT=3000\n";
		let at = recorded(text, 22, "PORT=3000\n", &[]);

		assert_eq!(text.find("PORT=3000\n"), Some(4));
		assert_eq!(find(text, "PORT=3000\n", &at, &[]), Some(22));
	}

	#[test]
	fn find_should_still_find_a_region_when_one_side_changed() {
		let region = "  color: red;\n";
		let css = "h1 {\n  color: red;\n}\nh2 {\n  margin: 0;\n  color: red;\n}\n";
		let at = recorded(css, css.rfind(region).unwrap(), region, &[]);
		let edited = css.replace("}\n", "}\n/* mine */\n");

		assert_eq!(find(&edited, region, &at, &[]), edited.rfind(region));
	}

	#[test]
	fn find_should_refuse_an_occurrence_whose_lines_differ_on_both_sides() {
		let region = "  color: red;\n";
		let css = "h1 {\n  color: red;\n}\nh2 {\n  margin: 0;\n  color: red;\n}\n";
		let at = recorded(css, css.rfind(region).unwrap(), region, &[]);

		assert_eq!(
			find("h1 {\n  color: red;\n}\nh2 {\n  margin: 0;\n}\n", region, &at, &[]),
			None
		);
	}

	#[test]
	fn find_should_refuse_two_occurrences_that_fit_as_well() {
		let at = recorded("a\nx\nb\n", 2, "x\n", &[]);

		assert_eq!(find("a\nx\nb\na\nx\nb\n", "x\n", &at, &[]), None);
	}

	#[test]
	fn location_should_skip_regions_other_patches_inserted_next_to_it() {
		let at = recorded("A=1\nB=2\n", 4, "B=2\n", &[]);
		let later = "A=1\nB=2\nC=3\n";

		assert_eq!(recorded(later, 4, "B=2\n", &["C=3\n"]), at);
		assert_eq!(
			recorded(later, 8, "C=3\n", &["B=2\n"]),
			recorded("A=1\nC=3\n", 4, "C=3\n", &[])
		);
	}

	#[test]
	fn without_should_take_out_a_region_nested_in_another_first() {
		let outer = "\n.card {\n  padding: 0;\n}\n";
		let outer_at = recorded(&format!("body {{}}\n{outer}"), 8, outer, &[]);
		let inner = "  color: red;\n";
		let text = "body {}\n\n.card {\n  padding: 0;\n  color: red;\n}\n";
		let inner_at = recorded(text, text.find(inner).unwrap(), inner, &[outer]);

		let (rest, rounds) = without(text, &[(outer, outer_at), (inner, inner_at)], &[outer, inner]).unwrap();

		assert_eq!(rest, "body {}\n");
		assert_eq!(rounds, [2, 1]);
	}

	#[test]
	fn inserted_at_should_find_where_the_text_grew() {
		assert_eq!(inserted_at("a\nb\n", "a\nx\nb\n", "x\n"), Some(2));
		assert_eq!(inserted_at("a\n", "a\na\n", "a\n"), Some(2));
		assert_eq!(inserted_at("é", "êé", "ê"), Some(0));
		assert_eq!(inserted_at("a", "rewritten x", "x"), Some(10));
		assert_eq!(inserted_at("a", "b", "x"), None);
	}
}
