//! JavaScript from what type stripping leaves: the TypeScript with its types blanked out byte for byte. The
//! blanks go with the spaces, commas and lines they leave behind, and so do imports that only types used.

use std::ops::Range;

use crate::imports;

/// `source`, TypeScript, as JavaScript, from `stripped`: the same text with its types blanked out byte for byte.
/// `None` when `stripped` is not that.
pub(super) fn javascript(source: &str, stripped: &str) -> Option<String> {
	if source.len() != stripped.len() {
		return None;
	}
	let (src, out) = (source.as_bytes(), stripped.as_bytes());
	let mut removed: Vec<bool> = src
		.iter()
		.zip(out)
		.map(|(before, after)| before != after && is_blank(*after))
		.collect();
	elide_imports(source, stripped, &mut removed);
	whole_chars(stripped, &mut removed);
	let mut lines = lines(src, out, &removed);
	collapse(&mut lines);
	let mut text = Vec::with_capacity(out.len());
	for line in lines.iter().filter(|line| !line.dropped) {
		text.extend_from_slice(&line.text);
		if line.newline {
			text.push(b'\n');
		}
	}
	String::from_utf8(text).ok()
}

/// A byte that type stripping writes in place of a type: a space, or part of the wider blank that stands in for
/// a character of several bytes.
fn is_blank(byte: u8) -> bool {
	matches!(byte, b' ' | b'\t') || byte >= 0x80
}

fn is_space(byte: u8) -> bool {
	matches!(byte, b' ' | b'\t')
}

fn is_word(byte: u8) -> bool {
	byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || byte >= 0x80
}

/// Widens every removed run to whole characters of `text`.
fn whole_chars(text: &str, removed: &mut [bool]) {
	let mut i = 0;
	while i < removed.len() {
		if !removed[i] {
			i += 1;
			continue;
		}
		let mut start = i;
		let mut end = i;
		while end < removed.len() && removed[end] {
			end += 1;
		}
		while !text.is_char_boundary(start) {
			start -= 1;
		}
		while !text.is_char_boundary(end) {
			end += 1;
		}
		removed[start..end].fill(true);
		i = end;
	}
}

/// One line of the output.
struct Line {
	text: Vec<u8>,
	newline: bool,
	/// It held only types, so it goes.
	dropped: bool,
}

impl Line {
	fn blank(&self) -> bool {
		!self.dropped && self.text.iter().all(u8::is_ascii_whitespace)
	}
}

/// The lines of `out`, each without its removed bytes; a line that had code and now has none is dropped.
fn lines(src: &[u8], out: &[u8], removed: &[bool]) -> Vec<Line> {
	let mut lines = Vec::new();
	let mut start = 0;
	while start < out.len() {
		let end = out[start..]
			.iter()
			.position(|&byte| byte == b'\n')
			.map_or(out.len(), |offset| start + offset);
		let typed = src[start..end].iter().any(|byte| !byte.is_ascii_whitespace());
		let left = (start..end).any(|i| !removed[i] && !out[i].is_ascii_whitespace());
		let dropped = typed && !left;
		lines.push(Line {
			text: if dropped {
				Vec::new()
			} else {
				tidy_line(src, out, removed, start..end)
			},
			newline: end < out.len(),
			dropped,
		});
		start = end + 1;
	}
	lines
}

/// The bytes of `line` without its removed runs and the spaces and commas they leave behind.
fn tidy_line(src: &[u8], out: &[u8], removed: &[bool], line: Range<usize>) -> Vec<u8> {
	let end = if line.end > line.start && out[line.end - 1] == b'\r' {
		line.end - 1
	} else {
		line.end
	};
	let mut deleted = vec![false; out.len()];
	let mut i = line.start;
	while i < end {
		if removed[i] {
			let region = region(out, removed, i, end);
			deleted[deletion(out, &region, line.start, end)].fill(true);
			i = region.end;
		} else {
			i += 1;
		}
	}
	let mut text = Vec::with_capacity(line.len());
	for i in line.filter(|i| !deleted[*i]) {
		let inserted_semicolon = out[i] == b';' && src[i] != b';';
		if inserted_semicolon && text.iter().any(|byte: &u8| !byte.is_ascii_whitespace()) {
			while text.last().is_some_and(|byte| is_space(*byte)) {
				text.pop();
			}
		}
		text.push(out[i]);
	}
	text
}

/// The removed run starting at `start`, joined with the next ones that only spaces separate from it.
fn region(out: &[u8], removed: &[bool], start: usize, end: usize) -> Range<usize> {
	let mut stop = start;
	loop {
		while stop < end && removed[stop] {
			stop += 1;
		}
		let mut next = stop;
		while next < end && !removed[next] && is_space(out[next]) {
			next += 1;
		}
		if next < end && removed[next] {
			stop = next;
		} else {
			return start..stop;
		}
	}
}

/// What goes with `region` on a line that ends at `end`: the spaces before it at the end of a line, the spaces
/// after it where another space or bracket stays, and the comma before it when it was the last of a list.
fn deletion(out: &[u8], region: &Range<usize>, line: usize, end: usize) -> Range<usize> {
	let mut before = region.start;
	while before > line && is_space(out[before - 1]) {
		before -= 1;
	}
	let mut after = region.end;
	while after < end && is_space(out[after]) {
		after += 1;
	}
	let previous = (before > line).then(|| out[before - 1]);
	let next = (after < end).then(|| out[after]);
	match (previous, next) {
		(_, None) => before..after,
		(None, _) => region.start..after,
		(Some(b','), Some(b')' | b']' | b'}')) => before - 1..region.end,
		(_, Some(b')' | b']' | b'}' | b',' | b';')) => before..region.end,
		(Some(b'(' | b'[' | b'{'), _) => region.start..after,
		_ if before < region.start => region.start..after,
		_ => region.clone(),
	}
}

/// Drops the doc comment above each run of dropped lines, and the blank line a run leaves doubled.
fn collapse(lines: &mut [Line]) {
	let mut runs = Vec::new();
	let mut i = 0;
	while i < lines.len() {
		if lines[i].dropped {
			let start = i;
			while i < lines.len() && lines[i].dropped {
				i += 1;
			}
			runs.push(start..i);
		} else {
			i += 1;
		}
	}
	for run in runs {
		let first = doc_comment_above(lines, run.start).unwrap_or(run.start);
		for line in &mut lines[first..run.start] {
			line.dropped = true;
		}
		let above = (0..first).rev().find(|&i| !lines[i].dropped);
		let blank_above = above.is_none_or(|i| lines[i].blank());
		match (lines.get(run.end), above) {
			(Some(next), _) if next.blank() && blank_above => lines[run.end].dropped = true,
			(None, Some(above)) if lines[above].blank() => lines[above].dropped = true,
			_ => {}
		}
	}
}

/// The first line of the `/** … */` doc comment that ends on the line above `line`, unless it is a license.
fn doc_comment_above(lines: &[Line], line: usize) -> Option<usize> {
	let last = line.checked_sub(1)?;
	if lines[last].dropped || !lines[last].text.trim_ascii().ends_with(b"*/") {
		return None;
	}
	let mut first = last;
	loop {
		let text = lines[first].text.trim_ascii();
		if lines[first].dropped {
			return None;
		}
		if text.starts_with(b"/**") {
			break;
		}
		if !text.starts_with(b"*") {
			return None;
		}
		first = first.checked_sub(1)?;
	}
	let comment = lines[first..line]
		.iter()
		.flat_map(|line| line.text.to_ascii_lowercase())
		.collect::<Vec<u8>>();
	let license = [b"@license".as_slice(), b"@preserve", b"copyright"]
		.iter()
		.any(|marker| comment.windows(marker.len()).any(|window| window == *marker));
	(!license).then_some(first)
}

/// An `import` statement's bindings, from the text after `import` to the quote of its specifier.
#[derive(Debug, Default)]
struct Clause {
	/// The default binding, and the comma after it.
	default: Option<(Range<usize>, Option<usize>)>,
	/// The `* as name` part, and its binding.
	namespace: Option<(Range<usize>, Range<usize>)>,
	/// The `{ … }` list.
	braces: Option<Range<usize>>,
	/// Each named import with the comma after it, and its binding.
	named: Vec<(Range<usize>, Range<usize>)>,
}

/// Marks the imports whose bindings nothing else names as removed: TypeScript drops them as type-only, and an
/// import whose named list type stripping emptied goes whole.
fn elide_imports(source: &str, stripped: &str, removed: &mut [bool]) {
	let (src, out) = (source.as_bytes(), stripped.as_bytes());
	let words = imports::words(stripped);
	for named in imports::modules(stripped, false) {
		let quote = named.specifier.start - 1;
		let end = statement_end(out, named.specifier.end + 1);
		let statement = named.keyword.start..end;
		if &out[named.keyword.clone()] == b"export" {
			if let Some(braces) = braces_in(out, named.keyword.end, quote)
				&& is_emptied(src, out, &braces)
			{
				removed[statement].fill(true);
			}
			continue;
		}
		if &out[named.keyword.clone()] != b"import" {
			continue;
		}
		let Some(clause) = clause(out, named.keyword.end, quote) else {
			continue;
		};
		let used = |binding: &Range<usize>| is_named_elsewhere(&words, out, &out[binding.clone()], &statement);
		let default_used = clause.default.as_ref().is_none_or(|(binding, _)| used(binding));
		let namespace_used = clause.namespace.as_ref().is_none_or(|(_, binding)| used(binding));
		let mut named_left = false;
		for (span, binding) in &clause.named {
			if used(binding) {
				named_left = true;
			} else {
				removed[span.clone()].fill(true);
			}
		}
		let had_named = clause.braces.as_ref().is_some_and(|braces| has_code(src, braces));
		let had_bindings = clause.default.is_some() || clause.namespace.is_some() || had_named;
		let has_left = (clause.default.is_some() && default_used)
			|| (clause.namespace.is_some() && namespace_used)
			|| named_left
			|| (clause.braces.is_some() && !had_named);
		if had_bindings && !has_left {
			removed[statement].fill(true);
			continue;
		}
		let Some((binding, comma)) = &clause.default else {
			continue;
		};
		if !default_used {
			removed[binding.start..comma.map_or(binding.end, |comma| comma + 1)].fill(true);
		} else if let Some(comma) = comma {
			let gone = match (&clause.braces, &clause.namespace) {
				(Some(braces), _) if had_named && !named_left => Some(braces.end),
				(_, Some((span, _))) if !namespace_used => Some(span.end),
				_ => None,
			};
			if let Some(end) = gone {
				removed[*comma..end].fill(true);
			}
		}
	}
}

/// Whether the `{ … }` at `braces` held something in `src` and holds only blanks in `out`.
fn is_emptied(src: &[u8], out: &[u8], braces: &Range<usize>) -> bool {
	has_code(src, braces) && !has_code(out, braces)
}

/// Whether the inside of the `{ … }` at `braces` has more than whitespace.
fn has_code(text: &[u8], braces: &Range<usize>) -> bool {
	text[braces.start + 1..braces.end - 1]
		.iter()
		.any(|byte| !byte.is_ascii_whitespace())
}

/// Whether one of `words`, the words of the code in `text`, is `name` outside `skip`.
fn is_named_elsewhere(words: &[Range<usize>], text: &[u8], name: &[u8], skip: &Range<usize>) -> bool {
	!name.is_empty()
		&& words
			.iter()
			.any(|word| !skip.contains(&word.start) && text[word.clone()] == *name)
}

/// Where the statement whose specifier's closing quote is just before `from` ends: after its import attributes
/// and its `;`.
fn statement_end(out: &[u8], from: usize) -> usize {
	let mut after = from;
	let start = skip_spaces(out, from);
	for keyword in [b"with".as_slice(), b"assert"] {
		if word_at(out, start, keyword) {
			let open = skip_trivia(out, start + keyword.len());
			if out.get(open) == Some(&b'{')
				&& let Some(close) = out[open..].iter().position(|&byte| byte == b'}')
			{
				after = open + close + 1;
			}
		}
	}
	let end = skip_spaces(out, after);
	if out.get(end) == Some(&b';') { end + 1 } else { after }
}

/// The `{ … }` of an `export { … } from` whose text runs from `start` to `quote`.
fn braces_in(out: &[u8], start: usize, quote: usize) -> Option<Range<usize>> {
	let open = skip_trivia(out, start);
	if out.get(open) != Some(&b'{') {
		return None;
	}
	let close = open + out[open..quote].iter().position(|&byte| byte == b'}')?;
	Some(open..close + 1)
}

/// The bindings of an `import` whose text runs from `start` to `quote`; `None` for a form cuilo leaves alone.
fn clause(out: &[u8], start: usize, quote: usize) -> Option<Clause> {
	let mut clause = Clause::default();
	let mut i = skip_trivia(out, start);
	if i < quote && is_word(out[i]) && !word_at(out, i, b"from") {
		let binding = i..word_end(out, i);
		i = skip_trivia(out, binding.end);
		let comma = (out.get(i) == Some(&b',')).then_some(i);
		clause.default = Some((binding, comma));
		if comma.is_none() {
			return (word_at(out, i, b"from") && skip_trivia(out, i + 4) == quote).then_some(clause);
		}
		i = skip_trivia(out, i + 1);
	}
	match out.get(i)? {
		b'*' => {
			let star = i;
			i = skip_trivia(out, i + 1);
			if !word_at(out, i, b"as") {
				return None;
			}
			i = skip_trivia(out, i + 2);
			let binding = i..word_end(out, i);
			if binding.is_empty() {
				return None;
			}
			clause.namespace = Some((star..binding.end, binding.clone()));
			i = skip_trivia(out, binding.end);
		}
		b'{' => {
			let open = i;
			i = skip_trivia(out, i + 1);
			while out.get(i)? != &b'}' {
				let item = i;
				let name = if matches!(out[i], b'"' | b'\'') {
					let close = i + 1 + out[i + 1..quote].iter().position(|&byte| byte == out[i])?;
					i = skip_trivia(out, close + 1);
					None
				} else {
					let name = i..word_end(out, i);
					if name.is_empty() {
						return None;
					}
					i = skip_trivia(out, name.end);
					Some(name)
				};
				let binding = if word_at(out, i, b"as") {
					i = skip_trivia(out, i + 2);
					let alias = i..word_end(out, i);
					if alias.is_empty() {
						return None;
					}
					i = skip_trivia(out, alias.end);
					alias
				} else {
					name?
				};
				let mut span = item..binding.end;
				if out.get(i) == Some(&b',') {
					span.end = i + 1;
					i = skip_trivia(out, i + 1);
				}
				clause.named.push((span, binding));
			}
			clause.braces = Some(open..i + 1);
			i = skip_trivia(out, i + 1);
		}
		_ => return None,
	}
	(word_at(out, i, b"from") && skip_trivia(out, i + 4) == quote).then_some(clause)
}

fn word_end(out: &[u8], mut i: usize) -> usize {
	while out.get(i).is_some_and(|byte| is_word(*byte)) {
		i += 1;
	}
	i
}

/// Whether the word `word` starts at `i`, as a whole word.
fn word_at(out: &[u8], i: usize, word: &[u8]) -> bool {
	out.get(i..).is_some_and(|rest| rest.starts_with(word)) && word_end(out, i) == i + word.len()
}

fn skip_spaces(out: &[u8], mut i: usize) -> usize {
	while out.get(i).is_some_and(|byte| is_space(*byte)) {
		i += 1;
	}
	i
}

/// The position after whitespace and comments from `i`.
fn skip_trivia(out: &[u8], mut i: usize) -> usize {
	loop {
		match out.get(i..) {
			Some([byte, ..]) if byte.is_ascii_whitespace() => i += 1,
			Some([b'/', b'/', ..]) => {
				i = out[i..]
					.iter()
					.position(|&byte| byte == b'\n')
					.map_or(out.len(), |offset| i + offset);
			}
			Some([b'/', b'*', ..]) => {
				i = out[i + 2..]
					.windows(2)
					.position(|window| window == b"*/")
					.map_or(out.len(), |offset| i + 2 + offset + 2);
			}
			_ => return i,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `source` with each of `types`, found in order, blanked out the way type stripping does it: every byte but
	/// line breaks becomes a space.
	fn blanked(source: &str, types: &[&str]) -> String {
		let mut text = source.to_owned();
		let mut from = 0;
		for part in types {
			let at = from
				+ text[from..]
					.find(part)
					.unwrap_or_else(|| panic!("`{part}` is not in the source"));
			let blank: String = part.chars().map(|c| if c == '\n' { '\n' } else { ' ' }).collect();
			text.replace_range(at..at + part.len(), &blank);
			from = at + part.len();
		}
		text
	}

	fn convert(source: &str, types: &[&str]) -> String {
		javascript(source, &blanked(source, types)).unwrap()
	}

	#[test]
	fn javascript_should_remove_annotations_generics_assertions_and_the_spaces_they_leave() {
		let source = "function first<T>(items: T[], fallback?: T): T | undefined {\n\treturn items[0] ?? fallback\n}\nconst value = input as string\nconst sizes = { sm: 1 } satisfies Record<string, number>\nconst name = maybe!.name\nconst ref = useRef<HTMLDivElement>(null)\nconst pick = <K,>(key: K) => key\nexport class Box<T> implements Sized {\n\tprivate size?: T\n\tconstructor(public readonly width: number) {}\n}\n";

		let javascript = convert(
			source,
			&[
				"<T>",
				": T[]",
				"?: T",
				": T | undefined",
				"as string",
				"satisfies Record<string, number>",
				"!",
				"<HTMLDivElement>",
				"<K,>",
				": K",
				"<T> implements Sized",
				"private",
				"?: T",
				"public readonly",
				": number",
			],
		);

		assert_eq!(
			javascript,
			"function first(items, fallback) {\n\treturn items[0] ?? fallback\n}\nconst value = input\nconst sizes = { sm: 1 }\nconst name = maybe.name\nconst ref = useRef(null)\nconst pick = (key) => key\nexport class Box {\n\tsize\n\tconstructor(width) {}\n}\n"
		);
	}

	#[test]
	fn javascript_should_drop_lines_of_types_with_their_doc_comment_and_the_blank_line_left_doubled() {
		let source = "import { cn } from \"./cn\"\n\n/** What a card takes. */\ninterface Props {\n\ttone: string\n}\n\ntype Tone = Props[\"tone\"]\n\nexport const card = cn\n\ntype Last = 1\n";

		let javascript = convert(
			source,
			&[
				"interface Props {\n\ttone: string\n}",
				"type Tone = Props[\"tone\"]",
				"type Last = 1",
			],
		);

		assert_eq!(javascript, "import { cn } from \"./cn\"\n\nexport const card = cn\n");
	}

	#[test]
	fn javascript_should_keep_a_license_comment_above_a_dropped_type() {
		let source = "/** @license MIT */\ninterface A {}\nexport const b = 1\n";

		assert_eq!(
			convert(source, &["interface A {}"]),
			"/** @license MIT */\nexport const b = 1\n"
		);
	}

	#[test]
	fn javascript_should_remove_type_only_imports_and_bindings_only_types_used() {
		let source = "import \"./styles.css\"\nimport {} from \"side-effect\"\nimport type { A } from \"./a\"\nimport { type B, type C } from \"./b\"\nimport { clsx, type ClassValue } from \"clsx\"\nimport React, { type ReactNode } from \"react\"\nimport { cva, VariantProps } from \"cva\"\nimport * as Types from \"./types\"\nexport { type D } from \"./d\"\nexport { e, type F } from \"./e\"\n\nexport function cn(...inputs: ClassValue[]): VariantProps<Types.X> {\n\treturn clsx(inputs, cva, React)\n}\n";

		let javascript = convert(
			source,
			&[
				"import type { A } from \"./a\"",
				"type B, type C",
				"type ClassValue",
				"type ReactNode",
				"type D",
				"type F",
				": ClassValue[]",
				": VariantProps<Types.X>",
			],
		);

		assert_eq!(
			javascript,
			"import \"./styles.css\"\nimport {} from \"side-effect\"\nimport { clsx } from \"clsx\"\nimport React from \"react\"\nimport { cva } from \"cva\"\nexport { e } from \"./e\"\n\nexport function cn(...inputs) {\n\treturn clsx(inputs, cva, React)\n}\n"
		);
	}

	#[test]
	fn javascript_should_remove_an_import_that_only_strings_comments_and_types_name() {
		let source = "import { Props } from \"./props\"\nimport { tone } from \"./tone\"\n\n// Props of the card, /* Props */\nconst label = \"Props\" + 'Props'\nconst help = `Props: ${tone}`\nconst pattern = /Props\"/\nexport const card = (props: Props) => [label, help, pattern, props]\n";

		assert_eq!(
			convert(source, &[": Props"]),
			"import { tone } from \"./tone\"\n\n// Props of the card, /* Props */\nconst label = \"Props\" + 'Props'\nconst help = `Props: ${tone}`\nconst pattern = /Props\"/\nexport const card = (props) => [label, help, pattern, props]\n"
		);
	}

	#[test]
	fn javascript_should_drop_type_lines_of_a_multiline_import() {
		let source = "import {\n\ttype A,\n\tb,\n\ttype C,\n} from \"./x\"\n\nb()\n";

		assert_eq!(
			convert(source, &["type A,", "type C,"]),
			"import {\n\tb,\n} from \"./x\"\n\nb()\n"
		);
	}

	#[test]
	fn javascript_should_keep_a_semicolon_type_stripping_adds_and_wide_blanks() {
		let source = "const a = b as any\n(c)\nconst d: \"ñ\" = 1\n";
		let stripped = "const a = b ;     \n(c)\nconst d\u{FEFF}    = 1\n";

		assert_eq!(
			javascript(source, stripped).as_deref(),
			Some("const a = b;\n(c)\nconst d = 1\n")
		);
	}

	#[test]
	fn javascript_should_refuse_output_that_does_not_line_up() {
		assert_eq!(javascript("const a: number = 1", "const a = 1"), None);
	}

	#[test]
	fn javascript_should_leave_strings_and_comments_alone() {
		let source = "const n: number = 1\n// a: string, b as c\nconst text = \"x: number\" // y as z\n";

		assert_eq!(
			convert(source, &[": number"]),
			"const n = 1\n// a: string, b as c\nconst text = \"x: number\" // y as z\n"
		);
	}
}
