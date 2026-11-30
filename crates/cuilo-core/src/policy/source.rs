//! `packs.sources`: which pack sources a policy allows, matched against the source a pack was loaded from and,
//! for a namespace, what the namespace points to.

use std::collections::BTreeMap;

use crate::workspace::ProjectConfig;

/// The kinds of source an entry can name whole, as their sources start.
const KINDS: [&str; 6] = ["official:", "path:", "gh:", "git:", "https://", "registry:"];

/// What the project's namespaces point to, so a pack from `@acme/…` is also checked by where `@acme` leads.
#[derive(Clone, Copy, Debug)]
pub struct Namespaces<'a> {
	/// Pack namespaces, the project config's `sources`, e.g. `"@acme" = "gh:acme/packs@*"`.
	pub packs: &'a BTreeMap<String, String>,
	/// Registry namespaces, the project config's `registry.namespaces`, e.g. `"@acme" = "https://acme.dev/r/{name}.json"`.
	pub registry: &'a BTreeMap<String, String>,
}

impl<'a> Namespaces<'a> {
	/// The namespaces of `config`.
	#[must_use]
	pub fn of(config: &'a ProjectConfig) -> Self {
		Self {
			packs: &config.sources,
			registry: &config.registry.namespaces,
		}
	}
}

/// One entry of `packs.sources`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SourcePattern {
	/// Every source of one kind, e.g. `gh:`.
	Kind(&'static str),
	/// Every pack loaded through a namespace, by the prefix of its sources, e.g. `@acme/` or `registry:@acme/`.
	Namespace(String),
	/// One source, where each `*` stands for any text.
	Pattern(String),
}

/// A pack's source as `packs.sources` sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Origin {
	/// The source cuilo records, with folders written plainly, e.g. `path:packs/ui`; `None` for a folder given by
	/// an absolute path, which cuilo does not record.
	pub source: Option<String>,
	/// For a namespace source, what the namespace points to, at the tag the source names.
	pub target: Option<String>,
}

/// Where the owner or host of a source entry ends, and what a `*` before that end would also let pass.
struct Authority {
	/// Byte offset just after the owner or host.
	end: usize,
	/// `owner`, `host` or `namespace`.
	part: &'static str,
	/// A look-alike source the entry would allow if `*` stood inside the owner or host.
	example: String,
}

impl SourcePattern {
	/// Reads one entry, refusing one whose `*` could stand for part of an owner or host.
	pub(crate) fn parse(entry: &str) -> Result<Self, String> {
		let shown = entry.escape_debug().to_string();
		if entry.is_empty() || entry.len() > 512 || entry.chars().any(|c| c.is_whitespace() || c.is_control()) {
			return Err(format!("`{shown}` is not a source"));
		}
		if let Some(kind) = KINDS.iter().find(|kind| **kind == entry) {
			return Ok(Self::Kind(kind));
		}
		if entry.starts_with("http://") || entry.starts_with("registry:http://") {
			return Err(format!("`{shown}` uses HTTP; packs only download over HTTPS"));
		}
		if let Some(namespace) = entry.strip_prefix("registry:@").or_else(|| entry.strip_prefix('@'))
			&& !namespace.contains(['/', '*', '@'])
		{
			return if is_name(namespace) {
				Ok(Self::Namespace(format!("{entry}/")))
			} else {
				Err(format!(
					"`{shown}` is not a namespace, which has a plain lowercase name such as `@acme`"
				))
			};
		}
		if !entry.starts_with('@') && !KINDS.iter().any(|kind| entry.starts_with(kind)) {
			return Err(format!(
				"`{shown}` is not a source: start it with `official:`, `path:`, `gh:`, `git:`, `https://`, `registry:` or `@`"
			));
		}
		let entry = normalized(entry);
		if let (Some(star), Some(authority)) = (entry.find('*'), authority(&entry))
			&& star < authority.end
		{
			let written = entry[..authority.end].replace('*', "");
			return Err(format!(
				"`{shown}` lets `*` stand for part of the {}, so `{}` would pass; write the {} out, as in `{}`",
				authority.part,
				authority.example,
				authority.part,
				format_args!("{written}/*"),
			));
		}
		Ok(Self::Pattern(entry))
	}

	/// Whether a pack from `origin` passes this entry.
	pub(crate) fn allows(&self, origin: &Origin) -> bool {
		let mut candidates = origin.source.iter().chain(&origin.target);
		match self {
			Self::Kind(kind) => candidates.any(|source| source.starts_with(kind)),
			Self::Namespace(prefix) => origin.source.as_ref().is_some_and(|source| source.starts_with(prefix)),
			Self::Pattern(pattern) => candidates.any(|source| matches(pattern, source)),
		}
	}
}

impl Origin {
	/// Where `source`, as cuilo records it, comes from; `namespaces` gives the targets of `@…` sources.
	pub(crate) fn of(source: Option<&str>, namespaces: &Namespaces<'_>) -> Self {
		let Some(source) = source else {
			return Self::default();
		};
		let source = normalized(source);
		let target = if let Some(rest) = source.strip_prefix("registry:@") {
			rest.split_once('/').and_then(|(namespace, item)| {
				let template = namespaces.registry.get(&format!("@{namespace}"))?;
				Some(format!("registry:{}", template.replace("{name}", item)))
			})
		} else if let Some(rest) = source.strip_prefix('@') {
			rest.split_once('/').and_then(|(namespace, pack)| {
				let target = namespaces.packs.get(&format!("@{namespace}"))?;
				let tagged = match (pack.split_once('@'), target.strip_suffix("@*")) {
					(Some((_, tag)), Some(repository)) => format!("{repository}@{tag}"),
					_ => target.clone(),
				};
				Some(normalized(&spelled(&tagged)))
			})
		} else {
			None
		};
		Self {
			source: Some(source),
			target,
		}
	}
}

/// A namespace target as a source string: folders get `path:`.
fn spelled(target: &str) -> String {
	if target.starts_with("./") || target.starts_with("../") || target.starts_with('/') {
		format!("path:{target}")
	} else {
		target.to_owned()
	}
}

/// `text` with a `path:` folder written plainly: no `./` or `.` segments, and each `..` taking out the folder before
/// it, so `path:./packs/../../x` reads `path:../x`.
pub(crate) fn normalized(text: &str) -> String {
	let Some(path) = text.strip_prefix("path:") else {
		return text.to_owned();
	};
	let absolute = path.starts_with('/');
	let mut parts: Vec<&str> = Vec::new();
	for part in path.split('/') {
		match part {
			"" | "." => {}
			".." if parts.last().is_some_and(|last| *last != "..") => {
				parts.pop();
			}
			".." if absolute => {}
			part => parts.push(part),
		}
	}
	format!("path:{}{}", if absolute { "/" } else { "" }, parts.join("/"))
}

/// Where the owner or host of `entry` ends; `None` for sources without one, such as `path:` and `official:`.
fn authority(entry: &str) -> Option<Authority> {
	let prefixes: [(&str, &'static str, &[char]); 7] = [
		("registry:https://", "host", &['/']),
		("registry:@", "namespace", &['/']),
		("https://", "host", &['/']),
		("gh:", "owner", &['/']),
		("git:ssh://", "host", &['/', ':']),
		("git:", "host", &[':', '/']),
		("@", "namespace", &['/']),
	];
	let (prefix, part, stops) = prefixes.into_iter().find(|(prefix, _, _)| entry.starts_with(prefix))?;
	let start = prefix.len();
	let end = entry[start..].find(stops).map_or(entry.len(), |offset| start + offset);
	let written = entry[start..end].replace('*', "");
	let after = if end < entry.len() { &entry[end..=end] } else { "/" };
	Some(Authority {
		end,
		part,
		example: format!("{prefix}{written}-evil{after}…"),
	})
}

/// Whether `source` matches `pattern`, where `*` stands for any text; the text a `*` stands for may hold no `..`
/// segment, between `/`, `\` or `:`, so `path:./packs/*` never reaches outside `packs`, on Windows either.
fn matches(pattern: &str, source: &str) -> bool {
	let literal = pattern.find('*').unwrap_or(pattern.len());
	if !wildcard(pattern.as_bytes(), source.as_bytes()) {
		return false;
	}
	literal == pattern.len()
		|| !source[literal.min(source.len())..]
			.split(['/', '\\', ':'])
			.any(|segment| segment == "..")
}

/// Linear-time `*` matching with one backtrack point.
fn wildcard(pattern: &[u8], text: &[u8]) -> bool {
	let (mut p, mut t) = (0, 0);
	let mut star: Option<(usize, usize)> = None;
	while t < text.len() {
		if p < pattern.len() && pattern[p] == b'*' {
			star = Some((p, t));
			p += 1;
		} else if p < pattern.len() && pattern[p] == text[t] {
			p += 1;
			t += 1;
		} else if let Some((star_p, star_t)) = star {
			p = star_p + 1;
			t = star_t + 1;
			star = Some((star_p, star_t + 1));
		} else {
			return false;
		}
	}
	pattern[p..].iter().all(|c| *c == b'*')
}

/// Whether `name` is a plain lowercase name: letters, digits and `-`, starting with a letter.
fn is_name(name: &str) -> bool {
	name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
		&& name
			.chars()
			.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests {
	use super::*;

	fn allows(entry: &str, source: Option<&str>) -> bool {
		let packs = BTreeMap::from([
			("@acme".to_owned(), "gh:acme/packs@*".to_owned()),
			("@vendor".to_owned(), "./vendor".to_owned()),
			("@fixed".to_owned(), "gh:acme/packs@v1.0.0".to_owned()),
		]);
		let registry = BTreeMap::from([("@acme".to_owned(), "https://acme.dev/r/{name}.json".to_owned())]);
		let namespaces = Namespaces {
			packs: &packs,
			registry: &registry,
		};
		SourcePattern::parse(entry)
			.unwrap()
			.allows(&Origin::of(source, &namespaces))
	}

	#[test]
	fn kinds_should_allow_every_source_of_their_kind() {
		assert!(allows("official:", Some("official:ui")));
		assert!(allows("gh:", Some("gh:anyone/packs@v1")));
		assert!(allows("path:", Some("path:./packs/local")));
		assert!(!allows("official:", Some("gh:acme/packs@v1")));
		assert!(!allows("https://", Some("registry:https://acme.dev/r/card.json")));
		assert!(!allows("official:", None));
	}

	#[test]
	fn patterns_should_match_with_stars_and_exactly_without() {
		assert!(allows("gh:acme/*", Some("gh:acme/packs@v1.0.0")));
		assert!(allows("gh:acme/*", Some("gh:acme/packs/ui@v1.0.0")));
		assert!(!allows("gh:acme/*", Some("gh:acme-evil/packs@v1.0.0")));
		assert!(allows("gh:acme/packs@v1.0.0", Some("gh:acme/packs@v1.0.0")));
		assert!(!allows("gh:acme/packs@v1.0.0", Some("gh:acme/packs@v1.0.1")));
		assert!(allows("official:ui", Some("official:ui")));
		assert!(!allows("official:ui", Some("official:backend")));
		assert!(allows(
			"https://packs.acme.dev/*",
			Some("https://packs.acme.dev/ui-1.0.0.tar.gz")
		));
		assert!(!allows(
			"https://packs.acme.dev/*",
			Some("https://packs.acme.dev.evil.com/ui.tar.gz")
		));
		assert!(!allows(
			"https://packs.acme.dev/*",
			Some("https://packs.acme.dev@evil.com/ui.tar.gz")
		));
		assert!(allows(
			"git:git@github.com:acme/*",
			Some("git:git@github.com:acme/packs.git@v1")
		));
	}

	#[test]
	fn a_star_should_never_reach_through_a_parent_folder() {
		assert!(allows("path:./packs/*", Some("path:./packs/local")));
		assert!(allows("path:packs/*", Some("path:./packs/local")));
		assert!(!allows("path:./packs/*", Some("path:./packs/../../outside")));
		assert!(!allows("path:./packs/*", Some("path:./packs/x/../../outside")));
		assert!(!allows("path:./packs/*", Some("path:./packs/x\\..\\..\\outside")));
		assert!(!allows(
			"git:git@github.com:acme/*",
			Some("git:git@github.com:acme/../evil/packs.git@v1")
		));
		assert!(allows("path:../shared/*", Some("path:../shared/ui")));
	}

	#[test]
	fn a_namespace_should_pass_by_name_or_by_where_it_points() {
		assert!(allows("@acme", Some("@acme/ui@v1.2.0")));
		assert!(!allows("@acme", Some("@acmes/ui")));
		assert!(allows("gh:acme/*", Some("@acme/ui@v1.2.0")));
		assert!(allows("gh:acme/packs@v1.2.0", Some("@acme/ui@v1.2.0")));
		assert!(allows("gh:acme/packs@v1.0.0", Some("@fixed/ui")));
		assert!(allows("path:vendor", Some("@vendor/base")));
		assert!(!allows("gh:other/*", Some("@acme/ui@v1.2.0")));
		assert!(!allows("gh:acme/*", Some("@unknown/ui")));
		assert!(allows("registry:@acme", Some("registry:@acme/card")));
		assert!(allows("registry:https://acme.dev/r/*", Some("registry:@acme/card")));
		assert!(!allows("@acme", Some("registry:@acme/card")));
	}

	#[test]
	fn entries_should_spell_out_owners_and_hosts() {
		let error = |entry: &str| SourcePattern::parse(entry).unwrap_err();

		assert_eq!(
			error("gh:acme*"),
			"`gh:acme*` lets `*` stand for part of the owner, so `gh:acme-evil/…` would pass; write the owner out, as in `gh:acme/*`"
		);
		assert_eq!(
			error("https://*.acme.dev/*"),
			"`https://*.acme.dev/*` lets `*` stand for part of the host, so `https://.acme.dev-evil/…` would pass; write the host out, as in `https://.acme.dev/*`"
		);
		assert_eq!(
			error("git:git@github.com*"),
			"`git:git@github.com*` lets `*` stand for part of the host, so `git:git@github.com-evil/…` would pass; write the host out, as in `git:git@github.com/*`"
		);
		assert_eq!(
			error("acme/packs"),
			"`acme/packs` is not a source: start it with `official:`, `path:`, `gh:`, `git:`, `https://`, `registry:` or `@`"
		);
		assert_eq!(
			error("http://acme.dev/x.tar.gz"),
			"`http://acme.dev/x.tar.gz` uses HTTP; packs only download over HTTPS"
		);
		assert_eq!(
			error("@Acme"),
			"`@Acme` is not a namespace, which has a plain lowercase name such as `@acme`"
		);
		assert!(SourcePattern::parse("@acme/*").is_ok());
	}

	#[test]
	fn normalized_should_write_folders_plainly() {
		assert_eq!(normalized("path:./packs/./ui/"), "path:packs/ui");
		assert_eq!(normalized("path:./packs/../../x"), "path:../x");
		assert_eq!(normalized("path:/opt/../packs"), "path:/packs");
		assert_eq!(normalized("gh:acme/packs@v1"), "gh:acme/packs@v1");
	}
}
