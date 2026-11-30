//! English plurals for identifiers, such as `blog-posts` for `blog-post`.

/// Singular and plural pairs the rules below get wrong.
const IRREGULAR: [(&str, &str); 43] = [
	("person", "people"),
	("child", "children"),
	("man", "men"),
	("woman", "women"),
	("mouse", "mice"),
	("goose", "geese"),
	("foot", "feet"),
	("tooth", "teeth"),
	("ox", "oxen"),
	("datum", "data"),
	("medium", "media"),
	("criterion", "criteria"),
	("phenomenon", "phenomena"),
	("matrix", "matrices"),
	("vertex", "vertices"),
	("appendix", "appendices"),
	("cactus", "cacti"),
	("fungus", "fungi"),
	("nucleus", "nuclei"),
	("radius", "radii"),
	("stimulus", "stimuli"),
	("syllabus", "syllabi"),
	("alumnus", "alumni"),
	("quiz", "quizzes"),
	("lens", "lenses"),
	("epoch", "epochs"),
	("stomach", "stomachs"),
	("monarch", "monarchs"),
	("leaf", "leaves"),
	("loaf", "loaves"),
	("thief", "thieves"),
	("shelf", "shelves"),
	("self", "selves"),
	("half", "halves"),
	("calf", "calves"),
	("wolf", "wolves"),
	("knife", "knives"),
	("wife", "wives"),
	("life", "lives"),
	("hero", "heroes"),
	("potato", "potatoes"),
	("tomato", "tomatoes"),
	("echo", "echoes"),
];

/// Words whose plural is the same word.
const UNCHANGED: [&str; 16] = [
	"aircraft",
	"deer",
	"equipment",
	"feedback",
	"firmware",
	"fish",
	"hardware",
	"information",
	"metadata",
	"moose",
	"news",
	"offspring",
	"series",
	"sheep",
	"software",
	"species",
];

/// Singular endings in `s` that take `es`, such as `class`, `bus`, `gas` and `analysis`; other words ending in `s`
/// are taken as plurals already.
const SINGULAR_S: [&str; 4] = ["ss", "us", "as", "is"];

/// `text` with the English plural of its last word, which keeps its case: `blog-post` → `blog-posts`, `BlogPost` →
/// `BlogPosts`, `ORDER_ITEM` → `ORDER_ITEMS`, `category` → `categories`. Only the last word changes, so a compound
/// such as `mother-in-law` becomes `mother-in-laws`.
#[must_use]
pub fn plural(text: &str) -> String {
	let chars: Vec<(usize, char)> = text.char_indices().collect();
	let Some(last) = chars.iter().rposition(|(_, c)| c.is_alphanumeric()) else {
		return text.to_owned();
	};
	let mut first = last;
	while first > 0 {
		let previous = chars[first - 1].1;
		if !previous.is_alphanumeric() || starts_word(&chars, first) {
			break;
		}
		first -= 1;
	}
	let start = chars[first].0;
	let end = chars.get(last + 1).map_or(text.len(), |(index, _)| *index);
	let word = &text[start..end];
	format!(
		"{}{}{}",
		&text[..start],
		in_case_of(word, &plural_word(&word.to_lowercase())),
		&text[end..]
	)
}

/// Whether the character at `index` of `chars` starts a word inside an identifier, as [`super::words`] splits it.
fn starts_word(chars: &[(usize, char)], index: usize) -> bool {
	let c = chars[index].1;
	let previous = chars[index - 1].1;
	let next = chars.get(index + 1).map(|(_, next)| *next);
	c.is_uppercase()
		&& (previous.is_lowercase()
			|| previous.is_numeric()
			|| (previous.is_uppercase() && next.is_some_and(char::is_lowercase)))
}

/// `plural`, lowercase, written in the case of `word`: all capitals, a capital first, or lowercase.
fn in_case_of(word: &str, plural: &str) -> String {
	let mut letters = word.chars().filter(|c| c.is_alphabetic());
	let first_upper = letters.next().is_some_and(char::is_uppercase);
	if first_upper && word.chars().count() > 1 && letters.all(char::is_uppercase) {
		return plural.to_uppercase();
	}
	if first_upper {
		let mut chars = plural.chars();
		return chars
			.next()
			.map(|first| first.to_uppercase().chain(chars).collect())
			.unwrap_or_default();
	}
	plural.to_owned()
}

/// The plural of a lowercase word.
fn plural_word(word: &str) -> String {
	if let Some((_, plural)) = IRREGULAR.iter().find(|(singular, _)| *singular == word) {
		return (*plural).to_owned();
	}
	let already_plural = IRREGULAR.iter().any(|(_, plural)| *plural == word)
		|| UNCHANGED.contains(&word)
		|| (word.ends_with('s') && !SINGULAR_S.iter().any(|ending| word.ends_with(ending)));
	if already_plural {
		return word.to_owned();
	}
	if let Some(stem) = word.strip_suffix("is") {
		return format!("{stem}es");
	}
	if ["s", "x", "z", "ch", "sh"].iter().any(|ending| word.ends_with(ending)) {
		return format!("{word}es");
	}
	if let Some(stem) = word.strip_suffix('y')
		&& stem.ends_with(|c: char| c.is_alphabetic() && !"aeiou".contains(c))
	{
		return format!("{stem}ies");
	}
	format!("{word}s")
}

#[cfg(test)]
mod tests {
	use super::*;

	fn check(cases: &[(&str, &str)]) {
		for (singular, expected) in cases {
			assert_eq!(plural(singular), *expected, "{singular}");
		}
	}

	#[test]
	fn plural_should_follow_the_regular_english_rules() {
		check(&[
			("post", "posts"),
			("category", "categories"),
			("query", "queries"),
			("day", "days"),
			("key", "keys"),
			("box", "boxes"),
			("bus", "buses"),
			("status", "statuses"),
			("address", "addresses"),
			("gas", "gases"),
			("church", "churches"),
			("dish", "dishes"),
			("buzz", "buzzes"),
			("analysis", "analyses"),
			("photo", "photos"),
			("index", "indexes"),
		]);
	}

	#[test]
	fn plural_should_change_only_the_last_word_and_keep_its_case() {
		check(&[
			("blog-post", "blog-posts"),
			("user-category", "user-categories"),
			("blog_post", "blog_posts"),
			("BlogPost", "BlogPosts"),
			("blogPost", "blogPosts"),
			("ORDER_ITEM", "ORDER_ITEMS"),
			("Blog Post", "Blog Posts"),
			("HTTPServer", "HTTPServers"),
			("team-person", "team-people"),
			("Person", "People"),
			("PERSON", "PEOPLE"),
			("api-v2", "api-v2s"),
			("mother-in-law", "mother-in-laws"),
		]);
	}

	#[test]
	fn plural_should_know_irregular_words() {
		check(&[
			("child", "children"),
			("mouse", "mice"),
			("datum", "data"),
			("criterion", "criteria"),
			("matrix", "matrices"),
			("quiz", "quizzes"),
			("leaf", "leaves"),
			("knife", "knives"),
			("hero", "heroes"),
			("epoch", "epochs"),
			("cactus", "cacti"),
		]);
	}

	#[test]
	fn plural_should_keep_words_that_are_already_plural_or_never_change() {
		check(&[
			("blog-posts", "blog-posts"),
			("categories", "categories"),
			("boxes", "boxes"),
			("people", "people"),
			("data", "data"),
			("news", "news"),
			("series", "series"),
			("sheep", "sheep"),
			("user-metadata", "user-metadata"),
		]);
	}

	#[test]
	fn plural_should_leave_text_without_words_alone() {
		check(&[("", ""), ("--", "--"), ("blog-post-", "blog-posts-")]);
	}
}
