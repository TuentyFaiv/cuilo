//! Whether a project's version requirement for a package and a piece's can both hold, in the registries whose
//! version syntax cuilo reads: npm's ranges and Cargo's requirements, both semantic versions.

use semver::{Comparator, Op, Version, VersionReq};

use super::Ecosystem;

/// Whether some version satisfies both `declared`, the requirement the project declares, and `wanted`, the one a
/// piece declares; `None` when cuilo does not compare `ecosystem`'s versions, or cannot read either requirement,
/// such as a dist-tag, a `workspace:` protocol or a git URL.
pub(crate) fn compatible(ecosystem: Ecosystem, declared: &str, wanted: &str) -> Option<bool> {
	let read = match ecosystem {
		Ecosystem::Npm => npm_ranges,
		Ecosystem::Cargo => cargo_requirement,
		_ => return None,
	};
	let (declared, wanted) = (read(declared)?, read(wanted)?);
	Some(
		declared
			.iter()
			.any(|declared| wanted.iter().any(|wanted| overlap(declared, wanted))),
	)
}

/// Whether some version that `requirement`, as `ecosystem` writes it, allows is in `range`; `None` when cuilo cannot
/// read the requirement. Requirements of npm, Cargo, pub, Go, Python and Ruby gems are read.
pub(crate) fn may_allow(ecosystem: Ecosystem, requirement: &str, range: &VersionReq) -> Option<bool> {
	let read = match ecosystem {
		Ecosystem::Npm | Ecosystem::Pub => npm_ranges,
		Ecosystem::Cargo => cargo_requirement,
		Ecosystem::Go => go_requirement,
		Ecosystem::Pypi => python_specifiers,
		Ecosystem::Rubygems => gem_requirement,
		_ => return None,
	};
	Some(read(requirement)?.iter().any(|allowed| overlap(allowed, range)))
}

/// A Go module version, such as `v1.6.0`: minimal version selection may pick any later version of that major.
fn go_requirement(text: &str) -> Option<Vec<VersionReq>> {
	let version = Version {
		build: semver::BuildMetadata::EMPTY,
		..Version::parse(text.trim().strip_prefix('v')?).ok()?
	};
	let next = if version.major == 0 { 1 } else { version.major + 1 };
	VersionReq::parse(&format!(">={version}, <{next}.0.0"))
		.ok()
		.map(|requirement| vec![requirement])
}

/// PEP 440 specifiers, such as `>=8`, `~=2.2` or `==1.4.*`, comma-separated; `!=` is left out, so the versions read
/// include every one allowed. Versions other than dotted numbers, and environment markers, are not read.
fn python_specifiers(text: &str) -> Option<Vec<VersionReq>> {
	pessimistic_or_plain(text, "~=", &["===", "==", ">=", "<=", "!=", ">", "<"])
}

/// A Ruby gem requirement, such as `~> 1.2` or `>= 1.0, < 2`; `!=` is left out like for PEP 440.
fn gem_requirement(text: &str) -> Option<Vec<VersionReq>> {
	pessimistic_or_plain(text, "~>", &["=", ">=", "<=", "!=", ">", "<"])
}

/// Comma-separated comparators where `pessimistic` keeps every component but the last, as `~=` and `~>` do, and a
/// bare version is exact.
fn pessimistic_or_plain(text: &str, pessimistic: &str, operators: &[&str]) -> Option<Vec<VersionReq>> {
	if text.contains(';') {
		return None;
	}
	let mut comparators = Vec::new();
	for part in text.split(',').map(str::trim).filter(|part| !part.is_empty()) {
		if let Some(version) = part.strip_prefix(pessimistic) {
			let version = version.trim();
			let parts: Vec<&str> = version.split('.').collect();
			if parts.len() < 2 || parts.iter().any(|part| part.parse::<u64>().is_err()) {
				return None;
			}
			let mut upper: Vec<u64> = parts[..parts.len() - 1]
				.iter()
				.filter_map(|part| part.parse().ok())
				.collect();
			if let Some(last) = upper.last_mut() {
				*last += 1;
			}
			let upper: Vec<String> = upper.iter().map(ToString::to_string).collect();
			comparators.push(format!(">={version}"));
			comparators.push(format!("<{}", upper.join(".")));
			continue;
		}
		let operator = operators
			.iter()
			.find(|operator| part.starts_with(**operator))
			.copied()
			.unwrap_or("");
		let version = part[operator.len()..].trim();
		let digits = version.strip_suffix(".*").unwrap_or(version);
		if digits.is_empty() || digits.split('.').any(|part| part.parse::<u64>().is_err()) || digits.split('.').count() > 3
		{
			return None;
		}
		match operator {
			"!=" => {}
			"" | "=" | "==" | "===" if version.ends_with(".*") => comparators.push(format!("={digits}")),
			"" | "=" | "==" | "===" => comparators.push(format!("={}", full(digits))),
			operator => comparators.push(format!("{operator}{digits}")),
		}
	}
	if comparators.is_empty() {
		return Some(vec![VersionReq::STAR]);
	}
	VersionReq::parse(&comparators.join(", "))
		.ok()
		.map(|requirement| vec![requirement])
}

/// `1.2` as `1.2.0`, since an exact PEP 440 or Ruby gem version pads with zeros where Cargo's `=1.2` means `1.2.*`.
fn full(version: &str) -> String {
	let mut parts: Vec<&str> = version.split('.').collect();
	while parts.len() < 3 {
		parts.push("0");
	}
	parts.join(".")
}

/// A Cargo requirement, such as `1.10` or `>=0.4, <0.6`.
fn cargo_requirement(text: &str) -> Option<Vec<VersionReq>> {
	VersionReq::parse(text.trim()).ok().map(|requirement| vec![requirement])
}

/// An npm range as the alternatives its `||` separates, each in the syntax of the `semver` crate.
fn npm_ranges(text: &str) -> Option<Vec<VersionReq>> {
	if text.contains(':') || text.contains('/') {
		return None;
	}
	if text.trim() == "any" {
		return Some(vec![VersionReq::STAR]);
	}
	text.split("||").map(npm_range).collect()
}

/// One npm range without `||`: comparators separated by spaces, a hyphen range or a bare version, which npm takes
/// as exact where Cargo takes it as a caret requirement.
fn npm_range(text: &str) -> Option<VersionReq> {
	let text = text.trim();
	if text.is_empty() {
		return Some(VersionReq::STAR);
	}
	if let Some((low, high)) = text.split_once(" - ") {
		return VersionReq::parse(&format!(">={}, <={}", bare(low.trim()), bare(high.trim()))).ok();
	}
	let mut comparators: Vec<String> = Vec::new();
	let mut operator = String::new();
	for token in text.split_whitespace() {
		if token.chars().all(|c| "<>=~^".contains(c)) {
			operator.push_str(token);
			continue;
		}
		let token = format!("{}{token}", std::mem::take(&mut operator));
		let version_at = token.find(|c: char| !"<>=~^".contains(c)).unwrap_or(token.len());
		let (op, version) = token.split_at(version_at);
		let version = bare(version);
		let release = version.split(['-', '+']).next().unwrap_or(version);
		let wildcard = release.contains(['x', 'X', '*']);
		let op = if op.is_empty() && !wildcard { "=" } else { op };
		comparators.push(format!("{op}{version}"));
	}
	VersionReq::parse(&comparators.join(", ")).ok()
}

/// A version without the `v` npm allows before it.
fn bare(version: &str) -> &str {
	version.strip_prefix(['v', 'V']).unwrap_or(version)
}

/// Whether some version matches both requirements. Each is a set of bounds, so if versions match both, the
/// smallest of them is the highest lower bound either states, or `0.0.0`. A prerelease bound is also tried as its
/// release, since a requirement without that prerelease refuses the prerelease but may take the release.
fn overlap(a: &VersionReq, b: &VersionReq) -> bool {
	a.comparators
		.iter()
		.chain(&b.comparators)
		.filter_map(lower_bound)
		.flat_map(|bound| {
			let release = Version {
				pre: semver::Prerelease::EMPTY,
				..bound.clone()
			};
			[bound, release]
		})
		.chain([Version::new(0, 0, 0)])
		.any(|version| a.matches(&version) && b.matches(&version))
}

/// The smallest version `comparator` allows; `None` for `<` and `<=`, which set no lower bound.
fn lower_bound(comparator: &Comparator) -> Option<Version> {
	let Comparator {
		major,
		minor,
		patch,
		pre,
		..
	} = comparator;
	let stated = Version::new(*major, minor.unwrap_or(0), patch.unwrap_or(0));
	match comparator.op {
		Op::Less | Op::LessEq => None,
		Op::Greater if !pre.is_empty() => Some(stated),
		Op::Greater => Some(match (minor, patch) {
			(None, _) => Version::new(major + 1, 0, 0),
			(Some(minor), None) => Version::new(*major, minor + 1, 0),
			(Some(minor), Some(patch)) => Version::new(*major, *minor, patch + 1),
		}),
		_ => Some(Version {
			pre: pre.clone(),
			..stated
		}),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn npm(declared: &str, wanted: &str) -> Option<bool> {
		compatible(Ecosystem::Npm, declared, wanted)
	}

	fn cargo(declared: &str, wanted: &str) -> Option<bool> {
		compatible(Ecosystem::Cargo, declared, wanted)
	}

	#[test]
	fn npm_ranges_should_conflict_only_when_no_version_satisfies_both() {
		for (declared, wanted, expected) in [
			("^5.1.0", "^4.0", false),
			("^3.2.0", "^4.0", false),
			("^0.34.6", "^5.1", false),
			("4.0.10", "^4.0", true),
			("^4.1.11", "^4.0", true),
			("~4.1.2", "^4.0", true),
			(">=3", "^4.0", true),
			(">= 3 < 4", "^4.0", false),
			("1.2.3 - 4.0.1", "^4.0", true),
			("1.2.3 - 3.9.9", "^4.0", false),
			("^3.0.0 || ^4.2.0", "^4.0", true),
			("^3.0.0 || ^5.0.0", "^4.0", false),
			("4.x", "^4.0", true),
			("*", "^4.0", true),
			("", "^4.0", true),
			("v4.2.0", "^4.0", true),
			("^1.0.0-rc.1", "^1.0.0-rc.2", true),
			("^1.0.0", "^1.0.0-rc.2", true),
			("^0.45.4", "^0.45", true),
			("^0.44.0", "^0.45", false),
		] {
			assert_eq!(npm(declared, wanted), Some(expected), "{declared} with {wanted}");
		}
	}

	#[test]
	fn a_prerelease_lower_bound_should_also_reach_its_release() {
		for (declared, wanted, expected) in [
			("^5.0.0-next.1", ">=4", true),
			("~5.0.0-next.1", "^5.0", true),
			("^5.0.0-next.1", "^5.0.0-next.3", true),
			(">=5.0.0-rc.1 <5.0.0", ">=4", false),
			("5.0.0-next.1", ">=4", false),
			("^5.0.0-next.1", "<5.0.0", false),
		] {
			assert_eq!(npm(declared, wanted), Some(expected), "{declared} with {wanted}");
		}
		assert_eq!(cargo("^5.0.0-next.1", ">=4"), Some(true));
		assert_eq!(cargo("=5.0.0-next.1", ">=4"), Some(false));
	}

	#[test]
	fn npm_ranges_cuilo_cannot_read_should_not_be_compared() {
		for declared in [
			"latest",
			"next",
			"workspace:*",
			"catalog:",
			"npm:other@^4",
			"github:a/b",
			"file:../x",
		] {
			assert_eq!(npm(declared, "^4.0"), None, "{declared}");
		}
	}

	#[test]
	fn cargo_requirements_should_read_bare_versions_as_caret_requirements() {
		for (declared, wanted, expected) in [
			("1", "1.10", true),
			("1.0.100", "1.10", true),
			("0.8", "0.9", false),
			("=0.9.1", "0.9", true),
			(">=0.4, <0.6", "0.5", true),
			("~1.2", "1.10", false),
			("2", "1", false),
		] {
			assert_eq!(cargo(declared, wanted), Some(expected), "{declared} with {wanted}");
		}
		assert_eq!(cargo("not a version", "1"), None);
	}

	#[test]
	fn may_allow_should_tell_whether_a_requirement_reaches_into_a_range() {
		let below = |ecosystem, requirement| may_allow(ecosystem, requirement, &VersionReq::parse("<4.17.21").unwrap());
		let exactly = |ecosystem, requirement| may_allow(ecosystem, requirement, &VersionReq::parse("=1.6.3").unwrap());

		assert_eq!(below(Ecosystem::Npm, "^4.17.0"), Some(true));
		assert_eq!(below(Ecosystem::Npm, "^4.17.21"), Some(false));
		assert_eq!(below(Ecosystem::Npm, "4.17.21"), Some(false));
		assert_eq!(below(Ecosystem::Npm, "latest"), None);
		assert_eq!(below(Ecosystem::Cargo, "4.17"), Some(true));
		assert_eq!(below(Ecosystem::Pub, "any"), Some(true));
		assert_eq!(below(Ecosystem::Pub, ">=5.0.0 <6.0.0"), Some(false));
		assert_eq!(exactly(Ecosystem::Go, "v1.6.0"), Some(true));
		assert_eq!(exactly(Ecosystem::Go, "v1.6.4"), Some(false));
		assert_eq!(exactly(Ecosystem::Go, "v1.6.0+incompatible"), Some(true));
		assert_eq!(exactly(Ecosystem::Pypi, ">=1.6"), Some(true));
		assert_eq!(exactly(Ecosystem::Pypi, "~=1.5.0"), Some(false));
		assert_eq!(exactly(Ecosystem::Pypi, "~=1.5"), Some(true));
		assert_eq!(exactly(Ecosystem::Pypi, "==1.6.*"), Some(true));
		assert_eq!(exactly(Ecosystem::Pypi, "==1.6"), Some(false));
		assert_eq!(exactly(Ecosystem::Pypi, ">=1.0, !=1.6.3"), Some(true));
		assert_eq!(exactly(Ecosystem::Pypi, ">=2.0rc1"), None);
		assert_eq!(exactly(Ecosystem::Pypi, ">=1; python_version < '3.9'"), None);
		assert_eq!(exactly(Ecosystem::Rubygems, "~> 1.6"), Some(true));
		assert_eq!(exactly(Ecosystem::Rubygems, "~> 1.5.0"), Some(false));
		assert_eq!(exactly(Ecosystem::Rubygems, "1.6.3"), Some(true));
		assert_eq!(exactly(Ecosystem::Packagist, "^1.6"), None);
	}

	#[test]
	fn other_registries_should_not_be_compared() {
		assert_eq!(compatible(Ecosystem::Pypi, ">=8", ">=9"), None);
		assert_eq!(compatible(Ecosystem::Go, "v1.6.0", "v1.6.0"), None);
	}
}
