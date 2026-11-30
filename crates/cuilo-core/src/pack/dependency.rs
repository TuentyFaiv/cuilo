//! The syntax of package names and versions in each registry. A piece's package becomes one package-manager
//! argument, such as `zod@^4.1` or `httpx>=0.28`, so its name and version must read as its registry reads them and
//! never join into the name of another package, which a team policy would not have checked.

use semver::{Version, VersionReq};

use crate::model::Ecosystem;

/// The PEP 440 comparison operators, longest first.
const PYTHON_OPERATORS: [&str; 8] = ["===", "==", "~=", "!=", "<=", ">=", "<", ">"];
/// The operators of a pub constraint, longest first.
const PUB_OPERATORS: [&str; 5] = ["^", "<=", ">=", "<", ">"];
/// The operators of a Ruby gem requirement, longest first.
const GEM_OPERATORS: [&str; 7] = ["~>", "!=", "<=", ">=", "=", "<", ">"];

/// What `name` should look like when it is not a package name of `ecosystem`.
pub(super) fn name_rule(ecosystem: Ecosystem, name: &str) -> Option<&'static str> {
	let (valid, rule) = match ecosystem {
		Ecosystem::Npm => (npm_name(name), "npm names are `name` or `@scope/name`"),
		Ecosystem::Cargo => (
			crate_name(name),
			"crate names are letters, digits, `-` and `_`, starting with a letter",
		),
		Ecosystem::Pypi => (
			python_name(name),
			"Python names are letters, digits, `.`, `-` and `_`, starting and ending with a letter or digit",
		),
		Ecosystem::Go => (
			go_path(name),
			"Go module and package paths start with a domain, as in `github.com/google/uuid`",
		),
		Ecosystem::Pub => (
			pub_name(name),
			"pub names are lowercase letters, digits and `_`, not starting with a digit",
		),
		Ecosystem::Rubygems => (gem_name(name), "gem names are letters, digits, `.`, `-` and `_`"),
		Ecosystem::Packagist => (
			composer_name(name),
			"Packagist names are `vendor/package`, in lowercase",
		),
	};
	(!valid).then_some(rule)
}

/// What `version` should look like when it is not a version requirement of `ecosystem`. npm and Packagist
/// requirements are not read further: the `@` and `:` that follow the name can appear in neither part.
pub(super) fn version_rule(ecosystem: Ecosystem, version: &str) -> Option<&'static str> {
	let (valid, rule) = match ecosystem {
		Ecosystem::Npm | Ecosystem::Packagist => (true, ""),
		Ecosystem::Cargo => (
			VersionReq::parse(version).is_ok(),
			"write a Cargo requirement, such as `1.10` or `>=0.4, <0.6`",
		),
		Ecosystem::Pypi => (
			python_requirement(version),
			"write PEP 440 specifiers that each start with `==`, `!=`, `<`, `<=`, `>`, `>=`, `~=` or `===`, such as `>=0.28`, or one exact version, such as `0.28.1`",
		),
		Ecosystem::Go => (
			version
				.strip_prefix('v')
				.is_some_and(|rest| Version::parse(rest).is_ok()),
			"write a module version, such as `v1.6.0`",
		),
		Ecosystem::Pub => (
			version == "any" || comparators(version, &PUB_OPERATORS, |version| Version::parse(version).is_ok()),
			"write a pub constraint, such as `^1.2.0` or `>=1.2.0 <2.0.0`, or `any`",
		),
		Ecosystem::Rubygems => (
			version
				.split(',')
				.all(|clause| comparator(clause.trim(), &GEM_OPERATORS, true, gem_version)),
			"write a gem requirement, such as `~> 1.2` or `>= 1.0, < 2`",
		),
	};
	(!valid).then_some(rule)
}

/// Whether `version`, a valid requirement of the Python Package Index, is one exact version without an operator.
pub(crate) fn is_bare_python_version(version: &str) -> bool {
	!version.starts_with(|c: char| "=!<>~".contains(c))
}

/// `name` or `@scope/name`, without the leading `.` or `_` npm refuses.
fn npm_name(name: &str) -> bool {
	let part = |text: &str| {
		!text.is_empty()
			&& !text.starts_with(['.', '_'])
			&& text.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
	};
	match name.strip_prefix('@') {
		Some(scoped) => scoped
			.split_once('/')
			.is_some_and(|(scope, name)| part(scope) && part(name)),
		None => part(name),
	}
}

fn crate_name(name: &str) -> bool {
	name.starts_with(|c: char| c.is_ascii_alphabetic())
		&& name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
}

/// A PEP 508 name.
fn python_name(name: &str) -> bool {
	name.starts_with(|c: char| c.is_ascii_alphanumeric())
		&& name.ends_with(|c: char| c.is_ascii_alphanumeric())
		&& name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// A module or package path whose first element is a domain.
fn go_path(name: &str) -> bool {
	name.split('/').next().is_some_and(|domain| domain.contains('.'))
		&& name.split('/').all(|element| {
			!element.is_empty()
				&& !element.starts_with('.')
				&& !element.ends_with('.')
				&& element.chars().all(|c| c.is_ascii_alphanumeric() || "._~-".contains(c))
		})
}

fn pub_name(name: &str) -> bool {
	name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
		&& name
			.chars()
			.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn gem_name(name: &str) -> bool {
	name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn composer_name(name: &str) -> bool {
	let part = |text: &str| {
		let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
		text.starts_with(plain) && text.ends_with(plain) && text.chars().all(|c| plain(c) || "._-".contains(c))
	};
	name
		.split_once('/')
		.is_some_and(|(vendor, package)| part(vendor) && part(package))
}

/// Comma-separated PEP 440 specifiers, each with its operator, or one exact version.
fn python_requirement(version: &str) -> bool {
	if is_bare_python_version(version) {
		return python_version(version);
	}
	version.split(',').all(|clause| {
		comparator(clause.trim(), &PYTHON_OPERATORS, false, |version| {
			python_version(version.strip_suffix(".*").unwrap_or(version))
		})
	})
}

/// A PEP 440 version such as `1.4`, `2.0rc1` or `1!2.0.post1+local`, in the characters it allows.
fn python_version(version: &str) -> bool {
	version.starts_with(|c: char| c.is_ascii_digit())
		&& version
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || ".!+_-".contains(c))
}

/// A gem version such as `7.1` or `7.1.0.rc1`.
fn gem_version(version: &str) -> bool {
	version.starts_with(|c: char| c.is_ascii_digit())
		&& !version.ends_with(['.', '-'])
		&& version.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
}

/// Whether `text` is one of `operators`, or none when `bare` allows it, then a version `version` accepts, with
/// spaces allowed between.
fn comparator(text: &str, operators: &[&str], bare: bool, version: impl Fn(&str) -> bool) -> bool {
	let operator = operators.iter().find(|operator| text.starts_with(**operator));
	if operator.is_none() && !bare {
		return false;
	}
	let rest = text[operator.map_or(0, |operator| operator.len())..].trim_start();
	!rest.is_empty() && !rest.contains(char::is_whitespace) && version(rest)
}

/// Whether `text` is comparators separated by spaces, each one of `operators` or none, then a version.
fn comparators(text: &str, operators: &[&str], version: impl Fn(&str) -> bool) -> bool {
	let mut tokens = text.split_whitespace();
	let mut any = false;
	while let Some(token) = tokens.next() {
		let token = if operators.contains(&token) {
			match tokens.next() {
				Some(version) => format!("{token}{version}"),
				None => return false,
			}
		} else {
			token.to_owned()
		};
		if !comparator(&token, operators, true, &version) {
			return false;
		}
		any = true;
	}
	any
}
