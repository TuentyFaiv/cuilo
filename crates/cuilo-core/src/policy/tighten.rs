//! A project policy may only tighten the org policy it extends: the entries of `cuilo.policy.toml` that clearly
//! loosen one of the org's rules, so the policies refuse to load instead of ignoring them.
//!
//! A list entry loosens clearly when nothing it allows can pass the org's list: a key or license the org's list does
//! not name, a glob that matches no path an org glob matches, or a source no pack from which can pass. An entry that
//! overlaps the org's list stays, and a pack or path must pass both lists.

use std::cell::Cell;

use super::file::Checked;
use super::license::Allowed;
use super::source::{Namespaces, Origin, SourcePattern};
use crate::brand;
use crate::model::Glob;

/// The most states the comparisons of one check explore together, so a huge policy cannot stall loading; past it,
/// entries count as meeting, so they never cause an error.
const BUDGET: usize = 1 << 24;

/// What is left of [`BUDGET`].
struct Budget(Cell<usize>);

impl Budget {
	fn new() -> Self {
		Self(Cell::new(BUDGET))
	}

	/// Takes `states` from what is left; `false` when not enough is left.
	fn spend(&self, states: usize) -> bool {
		let left = self.0.get();
		self.0.set(left.saturating_sub(states));
		states <= left
	}
}

/// What `project` sets more loosely than `org`, the policy at `url` it extends, one message per entry; `namespaces`
/// says where the project's namespaces point.
pub(super) fn loosened(project: &Checked, org: &Checked, url: &str, namespaces: &Namespaces<'_>) -> Vec<String> {
	let file = brand::POLICY_FILE;
	let budget = Budget::new();
	let mut found = Vec::new();
	let (ours, theirs) = (&project.file.permissions, &org.file.permissions);
	let ceilings = [
		("permissions.patches", ours.patches, theirs.patches),
		("permissions.dependencies", ours.dependencies, theirs.dependencies),
		("permissions.migrations", ours.migrations, theirs.migrations),
	];
	for (rule, ours, theirs) in ceilings {
		if ours == Some(true) && theirs == Some(false) {
			found.push(format!(
				"`{file}` sets `{rule} = true`, but the org policy `{url}` sets it to false"
			));
		}
	}
	let switches = [
		(
			"packs.reviewed_only",
			project.file.packs.reviewed_only,
			org.file.packs.reviewed_only,
		),
		(
			"packs.attestations",
			project.file.packs.attestations,
			org.file.packs.attestations,
		),
	];
	for (rule, ours, theirs) in switches {
		if ours == Some(false) && theirs == Some(true) {
			found.push(format!(
				"`{file}` sets `{rule} = false`, but the org policy `{url}` sets it to true"
			));
		}
	}
	if let (Some(entries), Some(written), Some(allowed)) = (&project.sources, &project.file.packs.sources, &org.sources) {
		for (entry, written) in entries.iter().zip(written) {
			if !allowed
				.iter()
				.any(|other| sources_meet(entry, other, namespaces, &budget))
			{
				let target =
					pointed(entry, namespaces).map_or_else(String::new, |target| format!(" (`{}`)", target.escape_debug()));
				found.push(format!(
					"`{file}` lists `{}`{target} in `packs.sources`, but no pack from there can pass `packs.sources` in the org policy `{url}`",
					written.escape_debug()
				));
			}
		}
	}
	if let (Some(keys), Some(allowed)) = (&project.signers, &org.signers) {
		for key in keys.iter().filter(|key| !allowed.contains(key)) {
			found.push(format!(
				"`{file}` lists the key `{key}` in `packs.signers`, which `packs.signers` in the org policy `{url}` does not list"
			));
		}
	}
	if let (Some(licenses), Some(allowed)) = (&project.licenses, &org.licenses) {
		for license in licenses
			.iter()
			.filter(|license| !allowed.iter().any(|other| Allowed::same(license, other)))
		{
			found.push(format!(
				"`{file}` lists `{}` in `packs.licenses`, which `packs.licenses` in the org policy `{url}` does not list",
				license.text.escape_debug()
			));
		}
	}
	if let (Some(globs), Some(allowed)) = (&ours.write, &theirs.write) {
		for glob in globs
			.iter()
			.filter(|glob| !allowed.iter().any(|other| globs_meet(glob, other, &budget)))
		{
			found.push(format!(
				"`{file}` lists `{}` in `permissions.write`, but no path it matches can pass `permissions.write` in the org policy `{url}`",
				glob.as_str().escape_debug()
			));
		}
	}
	found
}

/// Whether some pack could pass both `entry` and `other`: they match one same source, or one matches a namespace's
/// packs and the other where that namespace points.
fn sources_meet(entry: &SourcePattern, other: &SourcePattern, namespaces: &Namespaces<'_>, budget: &Budget) -> bool {
	let (ours, theirs) = (wildcard(entry), wildcard(other));
	let through = |by: &str, at: &SourcePattern, pattern: &str| {
		matches_targets(at)
			&& reached(by, namespaces, budget)
				.iter()
				.any(|target| texts_meet(pattern, target, budget))
	};
	texts_meet(&ours, &theirs, budget) || through(&ours, other, &theirs) || through(&theirs, entry, &ours)
}

/// The sources `entry` matches, as one pattern where `*` stands for any text.
fn wildcard(entry: &SourcePattern) -> String {
	match entry {
		SourcePattern::Kind(prefix) => format!("{prefix}*"),
		SourcePattern::Namespace(prefix) => format!("{prefix}*"),
		SourcePattern::Pattern(pattern) => pattern.clone(),
	}
}

/// Whether `entry` also passes a pack by where its namespace points, as kinds and patterns do.
fn matches_targets(entry: &SourcePattern) -> bool {
	!matches!(entry, SourcePattern::Namespace(_))
}

/// Patterns of where the namespaces whose packs `pattern` matches point; a namespace the project does not map could
/// point anywhere.
fn reached(pattern: &str, namespaces: &Namespaces<'_>, budget: &Budget) -> Vec<String> {
	let mut reached = Vec::new();
	for (prefix, anywhere) in [("@", "*"), ("registry:@", "registry:*")] {
		if !texts_meet(pattern, &format!("{prefix}*"), budget) {
			continue;
		}
		let named = pattern
			.strip_prefix(prefix)
			.and_then(|rest| rest.split_once('/'))
			.filter(|(name, _)| !name.contains('*'));
		let target = named.and_then(|(name, _)| Origin::of(Some(&format!("{prefix}{name}/*")), namespaces).target);
		reached.push(target.unwrap_or_else(|| anywhere.to_owned()));
	}
	reached
}

/// What the namespace `entry` names points to, when the project maps it.
fn pointed<'a>(entry: &SourcePattern, namespaces: &Namespaces<'a>) -> Option<&'a str> {
	let SourcePattern::Namespace(prefix) = entry else {
		return None;
	};
	let namespace = prefix.strip_suffix('/')?;
	match namespace.strip_prefix("registry:") {
		Some(namespace) => namespaces.registry.get(namespace),
		None => namespaces.packs.get(namespace),
	}
	.map(String::as_str)
}

/// Whether some text matches both source patterns, where `*` stands for any text.
fn texts_meet(a: &str, b: &str, budget: &Budget) -> bool {
	meets(a.as_bytes(), b.as_bytes(), |c| *c == b'*', |x, y| x == y, budget)
}

/// Whether some path matches both globs: `**` stands for any number of segments, and inside a segment `*` for any
/// text and `?` for one character.
fn globs_meet(a: &Glob, b: &Glob, budget: &Budget) -> bool {
	let a: Vec<&str> = a.as_str().split('/').collect();
	let b: Vec<&str> = b.as_str().split('/').collect();
	meets(
		&a,
		&b,
		|segment| *segment == "**",
		|x, y| {
			let x: Vec<char> = x.chars().collect();
			let y: Vec<char> = y.chars().collect();
			meets(&x, &y, |c| *c == '*', |p, q| *p == '?' || *q == '?' || p == q, budget)
		},
		budget,
	)
}

/// Whether one sequence matches both `a` and `b`, where a star item stands for any run of items and `meet` says
/// whether two other items can match one same item; every item can match something. Without enough `budget`, they
/// count as meeting.
fn meets<T>(a: &[T], b: &[T], star: impl Fn(&T) -> bool, meet: impl Fn(&T, &T) -> bool, budget: &Budget) -> bool {
	let width = b.len() + 1;
	let states = (a.len() + 1).saturating_mul(width);
	if !budget.spend(states) {
		return true;
	}
	let mut seen = vec![false; states];
	let mut pending = vec![(0, 0)];
	while let Some((i, j)) = pending.pop() {
		if std::mem::replace(&mut seen[i * width + j], true) {
			continue;
		}
		let (x, y) = (a.get(i), b.get(j));
		let (star_x, star_y) = (x.is_some_and(&star), y.is_some_and(&star));
		match (x, y) {
			(None, None) => return true,
			(Some(_), _) if star_x => {
				pending.push((i + 1, j));
				if y.is_some() && !star_y {
					pending.push((i, j + 1));
				}
			}
			(_, Some(_)) if star_y => {
				pending.push((i, j + 1));
				if x.is_some() {
					pending.push((i + 1, j));
				}
			}
			(Some(x), Some(y)) if meet(x, y) => pending.push((i + 1, j + 1)),
			_ => {}
		}
		if star_x && star_y {
			pending.push((i, j + 1));
		}
	}
	false
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap;

	use super::*;

	fn glob(pattern: &str) -> Glob {
		Glob::new(pattern).unwrap()
	}

	fn entry(text: &str) -> SourcePattern {
		SourcePattern::parse(text).unwrap()
	}

	#[test]
	fn globs_should_meet_when_one_path_matches_both() {
		for (a, b) in [
			("src/**", "src/ui/**"),
			("**/*.ts", "src/**"),
			("src/*.ts", "src/a?.ts"),
			("**", "docs/readme.md"),
			("src/**/index.ts", "**/ui/*"),
			("a*b", "*c*"),
		] {
			assert!(globs_meet(&glob(a), &glob(b), &Budget::new()), "{a} and {b}");
			assert!(globs_meet(&glob(b), &glob(a), &Budget::new()), "{b} and {a}");
		}
	}

	#[test]
	fn globs_should_not_meet_when_no_path_matches_both() {
		for (a, b) in [
			("docs/**", "src/**"),
			("src/*.ts", "src/*.svelte"),
			("src/*", "src/ui/*"),
			("src/?", "src/ab"),
			("Src/**", "src/**"),
		] {
			assert!(!globs_meet(&glob(a), &glob(b), &Budget::new()), "{a} and {b}");
			assert!(!globs_meet(&glob(b), &glob(a), &Budget::new()), "{b} and {a}");
		}
	}

	#[test]
	fn sources_should_meet_by_text_or_through_a_namespace() {
		let packs = BTreeMap::from([("@acme".to_owned(), "gh:acme/packs@*".to_owned())]);
		let registry = BTreeMap::from([("@acme".to_owned(), "https://acme.dev/r/{name}.json".to_owned())]);
		let namespaces = Namespaces {
			packs: &packs,
			registry: &registry,
		};
		let meet = |a: &str, b: &str| sources_meet(&entry(a), &entry(b), &namespaces, &Budget::new());

		assert!(meet("gh:", "gh:acme/*"));
		assert!(meet("gh:acme/ui@*", "gh:acme/*"));
		assert!(meet("@acme", "gh:acme/*"));
		assert!(meet("gh:", "@acme"));
		assert!(meet("registry:", "registry:@acme"));
		assert!(meet("registry:@acme", "registry:https://acme.dev/*"));
		assert!(meet("@unmapped", "official:"));
		assert!(!meet("git:", "gh:acme/*"));
		assert!(!meet("gh:other/*", "gh:acme/*"));
		assert!(!meet("official:ui", "official:backend"));
		assert!(!meet("@acme", "gh:other/*"));
		assert!(!meet("@acme", "@other"));
		assert!(!meet("@unmapped", "@other"));
		assert!(!meet("registry:@acme", "gh:"));
		assert!(!meet("registry:", "official:"));
	}

	#[test]
	fn turning_off_a_switch_the_org_turns_on_should_loosen_it() {
		use super::super::file::PolicyFile;

		let url = "https://policies.acme.dev/cuilo.policy.toml";
		let org = PolicyFile::check(
			url,
			"schema_version = 1\n[packs]\nattestations = true\nreviewed_only = true\n",
		)
		.unwrap();
		let checked = |text: &str| PolicyFile::check(brand::POLICY_FILE, text).unwrap();
		let namespaces = Namespaces {
			packs: &BTreeMap::new(),
			registry: &BTreeMap::new(),
		};

		let off = loosened(
			&checked("schema_version = 1\n[packs]\nattestations = false\nreviewed_only = false\n"),
			&org,
			url,
			&namespaces,
		);

		assert_eq!(
			off,
			[
				format!("`cuilo.policy.toml` sets `packs.reviewed_only = false`, but the org policy `{url}` sets it to true"),
				format!("`cuilo.policy.toml` sets `packs.attestations = false`, but the org policy `{url}` sets it to true"),
			]
		);
		assert_eq!(
			loosened(&checked("schema_version = 1\n"), &org, url, &namespaces),
			Vec::<String>::new()
		);
		assert_eq!(
			loosened(
				&org,
				&checked("schema_version = 1\n[packs]\nattestations = false\n"),
				url,
				&namespaces
			),
			Vec::<String>::new(),
			"turning a switch on tightens"
		);
	}

	#[test]
	fn comparisons_past_the_budget_should_count_as_meeting() {
		let budget = Budget(Cell::new(30));

		assert!(!texts_meet("gh:a", "gh:b", &budget));
		assert!(texts_meet("gh:a", "gh:b", &budget));
		assert!(globs_meet(&glob("docs/**"), &glob("src/**"), &budget));
	}
}
