//! Adds declarations and statements to a CSS block such as `@layer base { h1 { … } }`, creating the block and the
//! blocks around it when missing, and keeping what the file already sets.

use std::fmt::Write;

use crate::patch::css::{matching_brace, missing_semicolon};
use crate::patch::{Patch, PatchError, Patched, Patcher, line_ending};

/// The built-in CSS block patcher.
#[derive(Clone, Copy, Debug, Default)]
pub struct CssBlockPatcher;

impl Patcher for CssBlockPatcher {
	fn apply(&self, text: &str, patch: &Patch) -> Result<Patched, PatchError> {
		let Patch::CssBlock {
			block, declarations, ..
		} = patch
		else {
			return Err(PatchError::Invalid(
				"CSS block patcher received another patch kind".to_owned(),
			));
		};
		check(block, declarations)?;
		let sheet = Sheet::new(text);
		if block.is_empty() {
			return Ok(sheet.add_statements(declarations));
		}
		let (found, missing) = sheet.find(block);
		match (found, missing) {
			(Some(target), []) => Ok(sheet.add_declarations(&target, declarations)),
			(parent, missing) => Ok(sheet.create(parent.as_ref(), missing, declarations)),
		}
	}
}

/// A block found in the file: its `{` and matching `}` byte positions and its header's indentation.
#[derive(Clone, Debug)]
struct Found {
	open: usize,
	close: usize,
	indent: String,
}

/// One direct child of a block or of the stylesheet's top level.
#[derive(Debug)]
enum Node {
	/// `header { … }`.
	Block {
		header: String,
		start: usize,
		open: usize,
		close: usize,
	},
	/// An `@` rule without a block, such as `@apply x;` or `@import "x";`, from `start` to just past its `;`.
	Statement { text: String, start: usize, end: usize },
	/// `property: value;`, from `start` to `end`, where its `;` is.
	Declaration { property: String, start: usize, end: usize },
}

/// The stylesheet being patched.
struct Sheet<'a> {
	text: &'a str,
	ending: &'static str,
	unit: String,
}

impl<'a> Sheet<'a> {
	fn new(text: &'a str) -> Self {
		Self {
			text,
			ending: line_ending(text),
			unit: indent_unit(text),
		}
	}

	/// The deepest block of `path` the file has, and the headers below it that it lacks.
	fn find<'p>(&self, path: &'p [String]) -> (Option<Found>, &'p [String]) {
		let mut found: Option<Found> = None;
		for (depth, header) in path.iter().enumerate() {
			let (from, to) = found
				.as_ref()
				.map_or((0, self.text.len()), |block| (block.open + 1, block.close));
			let wanted = normalized(header);
			let child = children(self.text, from, to).into_iter().find_map(|node| match node {
				Node::Block {
					header,
					start,
					open,
					close,
				} if normalized(&header) == wanted => Some(Found {
					open,
					close,
					indent: line_indent(self.text, start),
				}),
				_ => None,
			});
			match child {
				Some(child) => found = Some(child),
				None => return (found, &path[depth..]),
			}
		}
		(found, &[])
	}

	/// Adds the declarations and statements `target` lacks before its closing brace.
	fn add_declarations(&self, target: &Found, declarations: &[String]) -> Patched {
		let nodes = children(self.text, target.open + 1, target.close);
		let missing: Vec<&String> = declarations.iter().filter(|line| !has(&nodes, line)).collect();
		if missing.is_empty() {
			return Patched::AlreadyApplied {
				inserted: self.holding(&nodes, declarations),
			};
		}
		let indent = self.body_indent(target);
		let lines = missing.iter().fold(String::new(), |mut lines, line| {
			let _ = write!(lines, "{indent}{line};{}", self.ending);
			lines
		});
		self.insert_before_close(target, &lines, false)
	}

	/// Creates the blocks of `missing`, the innermost holding `declarations`, inside `parent` or at the end of the file.
	fn create(&self, parent: Option<&Found>, missing: &[String], declarations: &[String]) -> Patched {
		let base = parent.map_or_else(String::new, |parent| self.body_indent(parent));
		let mut chain = String::new();
		for (depth, header) in missing.iter().enumerate() {
			let _ = write!(chain, "{base}{}{header} {{{}", self.unit.repeat(depth), self.ending);
		}
		let inner = format!("{base}{}", self.unit.repeat(missing.len()));
		for line in declarations {
			let _ = write!(chain, "{inner}{line};{}", self.ending);
		}
		for depth in (0..missing.len()).rev() {
			let _ = write!(chain, "{base}{}}}{}", self.unit.repeat(depth), self.ending);
		}
		if let Some(parent) = parent {
			let crowded = !self.text[parent.open + 1..parent.close].trim().is_empty();
			return self.insert_before_close(parent, &chain, crowded);
		}
		let lead = if self.text.is_empty() || self.text.ends_with('\n') {
			""
		} else {
			self.ending
		};
		let inserted = format!("{lead}{}{chain}", self.ending);
		Patched::Changed {
			text: format!("{}{inserted}", self.text),
			inserted,
		}
	}

	/// Adds the top-level statements the file lacks: `@import`s after the leading imports, others after the leading
	/// statements, or at the start of the file.
	fn add_statements(&self, statements: &[String]) -> Patched {
		let nodes = children(self.text, 0, self.text.len());
		let missing: Vec<&String> = statements.iter().filter(|line| !has(&nodes, line)).collect();
		if missing.is_empty() {
			return Patched::AlreadyApplied {
				inserted: self.holding(&nodes, statements),
			};
		}
		let imports = missing.iter().any(|line| at_rule(line) == "import");
		let after = nodes
			.iter()
			.take_while(|node| matches!(node, Node::Statement { .. }))
			.filter_map(|node| match node {
				Node::Statement { text, end, .. } if !imports || matches!(at_rule(text), "import" | "charset") => Some(*end),
				_ => None,
			})
			.last();
		let mut inserted = missing.iter().fold(String::new(), |mut lines, line| {
			let _ = write!(lines, "{line};{}", self.ending);
			lines
		});
		let at = if let Some(end) = after {
			self.text[end..]
				.find('\n')
				.map_or(self.text.len(), |newline| end + newline + 1)
		} else {
			if !self.text.trim().is_empty() {
				inserted.push_str(self.ending);
			}
			0
		};
		if at == self.text.len() && !self.text.is_empty() && !self.text.ends_with('\n') {
			inserted.insert_str(0, self.ending);
		}
		Patched::Changed {
			text: format!("{}{inserted}{}", &self.text[..at], &self.text[at..]),
			inserted,
		}
	}

	/// Inserts `lines` just before `block`'s closing brace, after a blank line when `separate`; when the block's last
	/// declaration lacks its `;`, right after it with that `;`, so taking the region out restores the file.
	fn insert_before_close(&self, block: &Found, lines: &str, separate: bool) -> Patched {
		let blank = if separate { self.ending } else { "" };
		if let Some(at) = missing_semicolon(self.text, block.open, block.close) {
			let lines = lines.strip_suffix(self.ending).unwrap_or(lines);
			let inserted = format!(";{}{blank}{lines}", self.ending);
			return Patched::Changed {
				text: format!("{}{inserted}{}", &self.text[..at], &self.text[at..]),
				inserted,
			};
		}
		let line_start = self.text[..block.close].rfind('\n').map_or(0, |at| at + 1);
		let closing_alone = self.text[line_start..block.close].trim().is_empty() && line_start > block.open;
		let (at, inserted) = if closing_alone {
			(line_start, format!("{blank}{lines}"))
		} else {
			(block.close, format!("{}{blank}{lines}", self.ending))
		};
		Patched::Changed {
			text: format!("{}{inserted}{}", &self.text[..at], &self.text[at..]),
			inserted,
		}
	}

	/// The whole lines holding the `nodes` that set one of `lines`: what the file already has of them.
	fn holding(&self, nodes: &[Node], lines: &[String]) -> String {
		let spans: Vec<(usize, usize)> = nodes
			.iter()
			.filter(|node| lines.iter().any(|line| holds(node, line)))
			.filter_map(|node| match node {
				Node::Declaration { start, end, .. } | Node::Statement { start, end, .. } => Some((*start, *end)),
				Node::Block { .. } => None,
			})
			.collect();
		let mut held = String::new();
		let mut start = 0;
		for line in self.text.split_inclusive('\n') {
			let end = start + line.len();
			if spans.iter().any(|(from, to)| *from < end && start < *to) {
				held.push_str(line);
			}
			start = end;
		}
		held
	}

	/// The indentation of `block`'s children: that of its first indented line, else one level below its header.
	fn body_indent(&self, block: &Found) -> String {
		let body = &self.text[block.open + 1..block.close];
		body
			.split_once('\n')
			.and_then(|(_, rest)| rest.lines().find(|line| !line.trim().is_empty()))
			.filter(|line| !line.trim_start().starts_with('}'))
			.map_or_else(|| format!("{}{}", block.indent, self.unit), leading)
	}
}

/// Whether `nodes` already hold `line`: a declaration of the same property, or the same statement.
fn has(nodes: &[Node], line: &str) -> bool {
	nodes.iter().any(|node| holds(node, line))
}

/// Whether `node` is `line`, or a declaration of the same property.
fn holds(node: &Node, line: &str) -> bool {
	if line.starts_with('@') {
		matches!(node, Node::Statement { text, .. } if normalized(text) == normalized(line))
	} else {
		matches!(node, Node::Declaration { property: set, .. } if *set == property(line))
	}
}

/// The direct children of `text[from..to]`, skipping comments.
fn children(text: &str, from: usize, to: usize) -> Vec<Node> {
	let bytes = text.as_bytes();
	let mut nodes = Vec::new();
	let mut index = from;
	while index < to {
		if bytes[index].is_ascii_whitespace() {
			index += 1;
			continue;
		}
		if text[index..to].starts_with("/*") {
			index = text[index + 2..to].find("*/").map_or(to, |end| index + 2 + end + 2);
			continue;
		}
		let start = index;
		let mut depth = 0_usize;
		let mut end = to;
		let mut opens = None;
		while index < to {
			match bytes[index] {
				b'/' if bytes.get(index + 1) == Some(&b'*') => {
					index = text[index + 2..to].find("*/").map_or(to, |end| index + 2 + end + 1);
				}
				quote @ (b'"' | b'\'') => {
					index = text[index + 1..to]
						.find(quote as char)
						.map_or(to, |end| index + 1 + end);
				}
				b'(' => depth += 1,
				b')' => depth = depth.saturating_sub(1),
				b';' if depth == 0 => {
					end = index;
					break;
				}
				b'{' => {
					opens = Some(index);
					break;
				}
				b'}' => {
					end = index;
					break;
				}
				_ => {}
			}
			index += 1;
		}
		if let Some(open) = opens {
			let Some(close) = matching_brace(text, open).filter(|close| *close < to) else {
				break;
			};
			nodes.push(Node::Block {
				header: text[start..open].trim().to_owned(),
				start,
				open,
				close,
			});
			index = close + 1;
			continue;
		}
		let segment = text[start..end].trim();
		if segment.starts_with('@') {
			nodes.push(Node::Statement {
				text: segment.to_owned(),
				start,
				end: (end + 1).min(to),
			});
		} else if segment.contains(':') {
			nodes.push(Node::Declaration {
				property: property(segment),
				start,
				end,
			});
		}
		index = end + 1;
	}
	nodes
}

/// The property a declaration sets, lower-cased unless it is a custom property.
fn property(declaration: &str) -> String {
	let name = declaration.split(':').next().unwrap_or_default().trim();
	if name.starts_with("--") {
		name.to_owned()
	} else {
		name.to_ascii_lowercase()
	}
}

/// The name of an `@` rule, e.g. `import` for `@import "x"`.
fn at_rule(line: &str) -> &str {
	line
		.trim_start_matches('@')
		.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '(')
		.next()
		.unwrap_or_default()
}

/// `text` with runs of whitespace as one space, none after commas, double quotes and no trailing `;`.
fn normalized(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for word in text.trim().trim_end_matches(';').split_whitespace() {
		if !out.is_empty() && !out.ends_with(',') && !word.starts_with(',') {
			out.push(' ');
		}
		out.push_str(word);
	}
	out.replace('\'', "\"")
}

/// The leading spaces and tabs of the line holding byte `at`.
fn line_indent(text: &str, at: usize) -> String {
	let start = text[..at].rfind('\n').map_or(0, |newline| newline + 1);
	leading(&text[start..])
}

fn leading(line: &str) -> String {
	line.chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

/// One level of indentation as the file writes it: a tab or the first indented line's spaces, else two spaces.
fn indent_unit(text: &str) -> String {
	text
		.lines()
		.find(|line| line.starts_with([' ', '\t']) && !line.trim().is_empty())
		.map(leading)
		.filter(|indent| indent.starts_with('\t') || indent.len() <= 8)
		.map_or_else(
			|| "  ".to_owned(),
			|indent| {
				if indent.starts_with('\t') {
					"\t".to_owned()
				} else {
					indent
				}
			},
		)
}

/// Refuses headers and lines that could escape the block they are written into.
fn check(block: &[String], declarations: &[String]) -> Result<(), PatchError> {
	if declarations.is_empty() {
		return Err(PatchError::Invalid("a CSS block patch needs declarations".to_owned()));
	}
	for header in block {
		let header = header.trim();
		if header.is_empty() || header.contains([';', '{', '}', '\n', '\r']) || has_comment(header) {
			return Err(PatchError::Invalid(format!("invalid CSS block `{header}`")));
		}
	}
	for line in declarations {
		if !is_single(line) {
			return Err(PatchError::Invalid(format!("invalid CSS declaration `{line}`")));
		}
		let statement = line.starts_with('@');
		if block.is_empty() && !statement {
			return Err(PatchError::Invalid(format!(
				"`{line}` is a declaration, which needs a block; only `@` statements go at the top level"
			)));
		}
		if !statement {
			let (name, value) = line.split_once(':').unwrap_or((line, ""));
			let name = name.trim();
			let valid_name = !name.is_empty()
				&& name
					.trim_start_matches('-')
					.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
				&& name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
			if !valid_name || value.trim().is_empty() {
				return Err(PatchError::Invalid(format!("invalid CSS declaration `{line}`")));
			}
		}
	}
	Ok(())
}

/// Whether `line` is one declaration or statement: no braces, line breaks or comments, and no `;` outside quotes
/// and parentheses.
fn is_single(line: &str) -> bool {
	let line = line.trim();
	if line.is_empty() || line.contains(['{', '}', '\n', '\r']) || has_comment(line) {
		return false;
	}
	let mut quote = None;
	let mut depth = 0_usize;
	for c in line.chars() {
		match (quote, c) {
			(Some(open), c) if c == open => quote = None,
			(None, '"' | '\'') => quote = Some(c),
			(None, '(') => depth += 1,
			(None, ')') => depth = depth.saturating_sub(1),
			(None, ';') if depth == 0 => return false,
			_ => {}
		}
	}
	quote.is_none() && depth == 0
}

fn has_comment(text: &str) -> bool {
	text.contains("/*") || text.contains("*/")
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::model::RelPath;

	fn patch(block: &[&str], declarations: &[&str]) -> Patch {
		Patch::CssBlock {
			file: RelPath::constant("src/app.css"),
			block: block.iter().map(|&header| header.to_owned()).collect(),
			declarations: declarations.iter().map(|&line| line.to_owned()).collect(),
		}
	}

	fn apply(text: &str, patch: &Patch) -> Patched {
		CssBlockPatcher.apply(text, patch).unwrap()
	}

	fn changed(text: &str, patch: &Patch) -> String {
		match apply(text, patch) {
			Patched::Changed { text, .. } => text,
			Patched::AlreadyApplied { .. } => panic!("expected a change"),
		}
	}

	#[test]
	fn apply_should_add_missing_declarations_and_keep_existing_ones() {
		let css = "@layer base {\n  h1 {\n    font-size: 3rem;\n  }\n}\n";

		let result = apply(
			css,
			&patch(
				&["@layer base", "h1"],
				&["font-size: var(--text-2xl)", "@apply font-bold"],
			),
		);

		assert_eq!(
			result,
			Patched::Changed {
				text: "@layer base {\n  h1 {\n    font-size: 3rem;\n    @apply font-bold;\n  }\n}\n".to_owned(),
				inserted: "    @apply font-bold;\n".to_owned(),
			}
		);
	}

	#[test]
	fn apply_should_create_missing_blocks_inside_the_deepest_one_found() {
		let css = "@import \"tailwindcss\";\n\n@layer base {\n\tbody {\n\t\tcolor: red;\n\t}\n}\n";

		assert_eq!(
			changed(css, &patch(&["@layer base", "h2"], &["font-size: var(--text-xl)"])),
			"@import \"tailwindcss\";\n\n@layer base {\n\tbody {\n\t\tcolor: red;\n\t}\n\n\th2 {\n\t\tfont-size: var(--text-xl);\n\t}\n}\n"
		);
	}

	#[test]
	fn apply_should_append_a_missing_chain_at_the_end() {
		let result = apply(
			":root {\n  --a: 1;\n}",
			&patch(&["@utility content-auto"], &["content-visibility: auto"]),
		);

		assert_eq!(
			result,
			Patched::Changed {
				text: ":root {\n  --a: 1;\n}\n\n@utility content-auto {\n  content-visibility: auto;\n}\n".to_owned(),
				inserted: "\n\n@utility content-auto {\n  content-visibility: auto;\n}\n".to_owned(),
			}
		);
	}

	#[test]
	fn apply_should_nest_keyframes_steps() {
		let css = "@theme inline {\n  --color-x: red;\n}\n";

		assert_eq!(
			changed(
				css,
				&patch(
					&["@theme inline", "@keyframes wiggle", "0%, 100%"],
					&["transform: rotate(-3deg)"]
				)
			),
			"@theme inline {\n  --color-x: red;\n\n  @keyframes wiggle {\n    0%, 100% {\n      transform: rotate(-3deg);\n    }\n  }\n}\n"
		);
	}

	#[test]
	fn apply_should_match_headers_however_they_are_spaced_and_skip_comments() {
		let css = "/* { not a block } */\n@keyframes  spin {\n  0%,100% { opacity: 1 }\n}\n";

		assert_eq!(
			apply(css, &patch(&["@keyframes spin", "0%, 100%"], &["opacity: 0"])),
			Patched::AlreadyApplied {
				inserted: "  0%,100% { opacity: 1 }\n".to_owned()
			}
		);
	}

	#[test]
	fn apply_should_report_the_lines_already_there() {
		let css = "@import \"a\";\n@plugin \"x\";\nh1 {\n  color: red;\n  margin: 0;\n}\n";

		assert_eq!(
			apply(css, &patch(&["h1"], &["margin: 1px", "color: blue"])),
			Patched::AlreadyApplied {
				inserted: "  color: red;\n  margin: 0;\n".to_owned()
			}
		);
		assert_eq!(
			apply(css, &patch(&[], &["@plugin 'x'"])),
			Patched::AlreadyApplied {
				inserted: "@plugin \"x\";\n".to_owned()
			}
		);
	}

	#[test]
	fn apply_should_add_statements_after_the_leading_ones() {
		let css =
			"@import \"tailwindcss\";\n@import 'tw-animate-css';\n@custom-variant dark (&:is(.dark *));\n\n:root {}\n";

		let plugin = changed(css, &patch(&[], &["@plugin \"@tailwindcss/typography\""]));
		let import = changed(css, &patch(&[], &["@import \"x\"", "@import \"tw-animate-css\""]));

		assert_eq!(
			plugin,
			"@import \"tailwindcss\";\n@import 'tw-animate-css';\n@custom-variant dark (&:is(.dark *));\n@plugin \"@tailwindcss/typography\";\n\n:root {}\n"
		);
		assert_eq!(
			import,
			"@import \"tailwindcss\";\n@import 'tw-animate-css';\n@import \"x\";\n@custom-variant dark (&:is(.dark *));\n\n:root {}\n"
		);
	}

	#[test]
	fn apply_should_put_statements_first_when_the_file_has_none() {
		assert_eq!(
			changed("body {}\n", &patch(&[], &["@plugin \"x\""])),
			"@plugin \"x\";\n\nbody {}\n"
		);
		assert_eq!(changed("", &patch(&[], &["@plugin \"x\""])), "@plugin \"x\";\n");
	}

	#[test]
	fn apply_should_keep_crlf_and_single_line_blocks() {
		assert_eq!(
			changed("h1 { color: red; }\r\n", &patch(&["h1"], &["font-weight: 700"])),
			"h1 { color: red; \r\n  font-weight: 700;\r\n}\r\n"
		);
	}

	#[test]
	fn apply_should_add_the_semicolon_a_last_declaration_lacks_within_the_region() {
		for (css, patched) in [
			("h2 { margin: 0 }", "h2 { margin: 0;\n  color: red; }"),
			("h2 {\n  margin: 0\n}\n", "h2 {\n  margin: 0;\n  color: red;\n}\n"),
		] {
			let Patched::Changed { text, inserted } = apply(css, &patch(&["h2"], &["color: red"])) else {
				panic!("expected a change");
			};

			assert_eq!(text, patched);
			assert_eq!(text.replacen(&inserted, "", 1), css, "{inserted:?}");
		}
	}

	#[test]
	fn apply_should_refuse_lines_that_escape_the_block() {
		for (block, line) in [
			(&["h1"][..], "color: red; } body { color: blue"),
			(&["h1"][..], "color: red /* x"),
			(&["h1 { x"][..], "color: red"),
			(&[][..], "color: red"),
			(&["h1"][..], "no value:"),
		] {
			assert!(
				CssBlockPatcher.apply("", &patch(block, &[line])).is_err(),
				"{block:?} {line}"
			);
		}
		assert!(
			CssBlockPatcher
				.apply("", &patch(&["a"], &["background: url(\"data:x;y\")"]))
				.is_ok()
		);
	}
}
