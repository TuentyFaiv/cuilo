//! `cuilo.policy.toml` as people write it, and the checks that turn it into rules.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::PolicyError;
use super::license::Allowed;
use super::source::SourcePattern;
use crate::model::{Ecosystem, Glob, VersionRange};

/// The only `schema_version` cuilo reads.
const SCHEMA_VERSION: u32 = 1;

/// The largest policy file cuilo reads, local or downloaded.
pub(crate) const MAX_POLICY_BYTES: usize = 1024 * 1024;

/// The team policy at the project root: which packs a project accepts, and the most they may change in it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyFile {
	/// Format version; must be `1`, so a policy written for a later format is refused rather than half read.
	pub schema_version: u32,
	/// An org-wide policy this one builds on, e.g. `{ url = "https://policies.acme.dev/cuilo.policy.toml", sha256 =
	/// "<64 hex digits>" }`. Its rules apply as well as this file's, which can only add to them. cuilo downloads it
	/// once, keeps it in its cache and refuses any other content; an org policy cannot extend another.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub extends: Option<Extends>,
	/// Where packs may come from, who must sign them and which licenses they may carry; the pack a plan comes from
	/// and every pack it requires are checked.
	#[serde(default, skip_serializing_if = "PackRules::is_empty")]
	pub packs: PackRules,
	/// The most any pack may do in the project, whatever its own `permissions` declare or you grant it.
	#[serde(default, skip_serializing_if = "Ceilings::is_empty")]
	pub permissions: Ceilings,
	/// Packages no piece may add, e.g. `[[banned]]` with `ecosystem = "npm"` and `name = "left-pad"`.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub banned: Vec<Banned>,
}

/// The org policy a project's policy builds on, pinned by its hash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Extends {
	/// HTTPS address of the org policy, e.g. `https://policies.acme.dev/cuilo.policy.toml`. The `auth` your user
	/// config sets for its host is sent with the download, so a private host works.
	#[schemars(regex(pattern = r"^https://"))]
	pub url: String,
	/// SHA-256 of the file at `url` as 64 hex digits, the output of `shasum -a 256`. cuilo refuses a download with any
	/// other hash, so change it when the org publishes a new version.
	#[schemars(regex(pattern = r"^[0-9a-fA-F]{64}$"))]
	pub sha256: String,
}

/// Rules on the packs themselves; each list left unset allows anything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PackRules {
	/// The sources packs may come from, e.g. `["official:", "@acme", "gh:acme/*"]`. An entry is a kind of source
	/// (`official:`, `path:`, `gh:`, `git:`, `https://` or `registry:`), a namespace of the project's `sources`
	/// (`@acme`), or a source where `*` stands for any text, with its owner or host written out (`gh:acme/*`,
	/// `https://packs.acme.dev/*`, `path:./packs/*`). A pack from a namespace also passes when what the namespace
	/// points to passes. cuilo downloads nothing from a source the list leaves out.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub sources: Option<Vec<String>>,
	/// Minisign public keys, e.g. `["RWQ…"]`; every pack except official ones must carry a valid signature by one of
	/// them. cuilo checks signatures by these keys even when your user config does not trust them, and still refuses
	/// revoked keys.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub signers: Option<Vec<String>>,
	/// SPDX license identifiers a pack's `license` in `pack.toml` may use, e.g. `["MIT", "Apache-2.0"]`, or
	/// `"Apache-2.0 WITH LLVM-exception"` for an exception. `MIT OR GPL-3.0-only` passes because one side does; `MIT
	/// AND GPL-3.0-only` needs both. With a list, a pack without a `license` is refused.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub licenses: Option<Vec<String>>,
	/// With `true`, every pack except official ones must be one the [community directory](https://cuilo.dev/directory/)
	/// lists as Reviewed, signed by the key its listing pins: a pack the directory lists as Signed, not reviewed, or
	/// does not list, is refused, whatever its source. cuilo reads the directory's index once an hour, and without it,
	/// offline for more than a week, refuses every pack but official ones. Default `false`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub reviewed_only: Option<bool>,
	/// With `true`, every pack except official ones must come from a release tarball of a GitHub repository with a
	/// GitHub attestation from that repository, which cuilo checks with `gh attestation verify` before it uses the
	/// tarball; a `gh:` source, or a namespace that points to one, loads the release tarball of its tag. A pack from a
	/// folder, a `git:` repository, a registry item or a tarball outside GitHub releases is refused. Default `false`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub attestations: Option<bool>,
}

impl PackRules {
	/// Whether no rule is set.
	#[must_use]
	pub fn is_empty(&self) -> bool {
		*self == Self::default()
	}
}

/// Ceilings on what packs may do; each one left unset leaves it to the packs' own permissions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ceilings {
	/// Globs of the only paths any pack may create, change or delete, e.g. `["src/**", "tests/**"]`. Inside them, each
	/// pack's own `permissions.write` and what you grant it still apply.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub write: Option<Vec<Glob>>,
	/// Whether pieces may patch files the project already has, such as an entry file or `.env.example`, wiring steps
	/// included. Default `true`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub patches: Option<bool>,
	/// Whether pieces may add packages to the project, such as npm packages or crates. Default `true`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub dependencies: Option<bool>,
	/// Whether `cuilo update` may run a pack's migrations. With `false`, an update that crosses one is blocked unless
	/// it skips them with `--no-migrate`. Default `true`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub migrations: Option<bool>,
}

impl Ceilings {
	/// Whether no ceiling is set.
	#[must_use]
	pub fn is_empty(&self) -> bool {
		*self == Self::default()
	}
}

/// A package no piece may add.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Banned {
	/// The package's registry.
	pub ecosystem: Ecosystem,
	/// Package name as its registry writes it, e.g. `left-pad`, `openssl` or `github.com/pkg/errors`. Names compare as
	/// the registry does: crates ignore case and `-` versus `_`, Python packages follow PEP 503, and npm, pub and
	/// Packagist names ignore case.
	pub name: String,
	/// Only these versions, e.g. `<4.17.21` or `>=1.0, <1.2`; unset bans every version. A piece is blocked when the
	/// versions its requirement allows include one of them, and also when cuilo cannot read its requirement: it reads
	/// the requirements of npm, Cargo, pub, Go, Python and Ruby gems, not Packagist's.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub version: Option<VersionRange>,
	/// Why, shown in the error, e.g. `"unmaintained; use date-fns"`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub reason: Option<String>,
}

/// A policy file's rules, checked and parsed.
#[derive(Clone, Debug)]
pub(crate) struct Checked {
	/// The file as written.
	pub file: PolicyFile,
	/// `packs.sources`, parsed.
	pub sources: Option<Vec<SourcePattern>>,
	/// `packs.signers`, trimmed.
	pub signers: Option<Vec<String>>,
	/// `packs.licenses`, parsed.
	pub licenses: Option<Vec<Allowed>>,
}

impl PolicyFile {
	/// Reads and checks the policy `file`, named so in errors: `cuilo.policy.toml` or the org policy's URL.
	pub fn parse(file: &str, text: &str) -> Result<Self, PolicyError> {
		Ok(Self::check(file, text)?.file)
	}

	/// Reads `text` and checks every rule.
	pub(crate) fn check(file: &str, text: &str) -> Result<Checked, PolicyError> {
		let invalid = |message: String| PolicyError::Invalid {
			file: file.to_owned(),
			message,
		};
		let policy: Self = toml::from_str(text).map_err(|error| {
			let line = error
				.span()
				.filter(|span| span.start > 0)
				.map(|span| text[..span.start.min(text.len())].matches('\n').count() + 1);
			invalid(match line {
				Some(line) => format!("line {line}: {}", error.message()),
				None => error.message().to_owned(),
			})
		})?;
		if policy.schema_version != SCHEMA_VERSION {
			return Err(invalid(format!(
				"`schema_version` is {}, but this cuilo reads only {SCHEMA_VERSION}",
				policy.schema_version
			)));
		}
		if let Some(extends) = &policy.extends {
			check_extends(extends).map_err(invalid)?;
		}
		let sources = policy
			.packs
			.sources
			.as_ref()
			.map(|entries| {
				entries
					.iter()
					.map(|entry| SourcePattern::parse(entry).map_err(|reason| invalid(format!("`packs.sources`: {reason}"))))
					.collect::<Result<Vec<_>, _>>()
			})
			.transpose()?;
		let signers = policy
			.packs
			.signers
			.as_ref()
			.map(|keys| {
				keys
					.iter()
					.map(|key| check_key(key).map_err(|reason| invalid(format!("`packs.signers`: {reason}"))))
					.collect::<Result<Vec<_>, _>>()
			})
			.transpose()?;
		let licenses = policy
			.packs
			.licenses
			.as_ref()
			.map(|names| {
				names
					.iter()
					.map(|name| Allowed::parse(name).map_err(|reason| invalid(format!("`packs.licenses`: {reason}"))))
					.collect::<Result<Vec<_>, _>>()
			})
			.transpose()?;
		for banned in &policy.banned {
			if banned.name.trim().is_empty() || banned.name.chars().any(char::is_whitespace) {
				return Err(invalid(format!(
					"`banned`: `{}` is not a package name",
					banned.name.escape_debug()
				)));
			}
		}
		Ok(Checked {
			file: policy,
			sources,
			signers,
			licenses,
		})
	}
}

/// Checks that `extends` names an HTTPS URL and a SHA-256 in hex.
fn check_extends(extends: &Extends) -> Result<(), String> {
	let rest = extends.url.strip_prefix("https://").unwrap_or_default();
	let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
	if host.is_empty() || extends.url.chars().any(|c| c.is_whitespace() || c.is_control()) {
		return Err(format!(
			"`extends.url` must be an `https://` URL, not `{}`",
			extends.url.escape_debug()
		));
	}
	if extends.sha256.len() != 64 || !extends.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
		return Err(format!(
			"`extends.sha256` must be the file's SHA-256 as 64 hex digits, not `{}`",
			extends.sha256.escape_debug()
		));
	}
	Ok(())
}

/// The minisign public key `key`, trimmed, if it looks like one: `RW` and 54 more base64 characters.
fn check_key(key: &str) -> Result<String, String> {
	let key = key.trim();
	let base64 = |c: char| c.is_ascii_alphanumeric() || c == '+' || c == '/';
	if key.len() == 56 && key.starts_with("RW") && key.chars().all(base64) {
		Ok(key.to_owned())
	} else {
		Err(format!(
			"`{}` is not a minisign public key, such as the second line of a `.pub` file",
			key.escape_debug()
		))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const KEY: &str = "RWRoNVPtXUMWT93TXAEzSgMQZZO8ItvIHAOjovCmL8xjnEh0Jbz/QIcL";

	fn error(text: &str) -> String {
		PolicyFile::parse("cuilo.policy.toml", text).unwrap_err().to_string()
	}

	#[test]
	fn a_full_policy_should_parse() {
		let text = format!(
			r#"
schema_version = 1
extends = {{ url = "https://policies.acme.dev/cuilo.policy.toml", sha256 = "{}" }}

[packs]
sources = ["official:", "@acme", "gh:acme/*"]
signers = ["{KEY}"]
licenses = ["MIT", "Apache-2.0 WITH LLVM-exception"]

[permissions]
write = ["src/**"]
patches = false
dependencies = false
migrations = false

[[banned]]
ecosystem = "npm"
name = "left-pad"

[[banned]]
ecosystem = "cargo"
name = "openssl"
version = "<0.10.70"
reason = "use rustls"
"#,
			"a".repeat(64)
		);

		let policy = PolicyFile::parse("cuilo.policy.toml", &text).unwrap();

		assert_eq!(policy.permissions.patches, Some(false));
		assert_eq!(policy.banned.len(), 2);
		assert_eq!(policy.packs.signers.as_deref(), Some(&[KEY.to_owned()][..]));
	}

	#[test]
	fn the_smallest_policy_should_have_only_a_version() {
		assert_eq!(
			PolicyFile::parse("cuilo.policy.toml", "schema_version = 1\n").unwrap(),
			PolicyFile {
				schema_version: 1,
				..PolicyFile::default()
			}
		);
	}

	#[test]
	fn errors_should_name_the_file_the_line_and_the_rule() {
		assert_eq!(
			error("schema_version = 1\n[packs]\nsource = []\n"),
			"`cuilo.policy.toml`: line 3: unknown field `source`, expected one of `sources`, `signers`, `licenses`, `reviewed_only`, `attestations`"
		);
		assert_eq!(
			error("schema_version = 2\n"),
			"`cuilo.policy.toml`: `schema_version` is 2, but this cuilo reads only 1"
		);
		assert_eq!(
			error("[permissions]\nwrite = [\"src/**\"]\n"),
			"`cuilo.policy.toml`: missing field `schema_version`"
		);
		assert_eq!(
			error("schema_version = 1\n[permissions]\nwrite = [\"../x\"]\n"),
			"`cuilo.policy.toml`: line 3: glob `../x` must be relative, at most 256 characters, use `/` separators and contain no empty, `.` or `..` segments"
		);
		assert_eq!(
			error("schema_version = 1\n[[banned]]\necosystem = \"maven\"\nname = \"x\"\n"),
			"`cuilo.policy.toml`: line 3: unknown variant `maven`, expected one of `npm`, `cargo`, `pypi`, `go`, `pub`, `rubygems`, `packagist`"
		);
		assert_eq!(
			error("schema_version = 1\n[[banned]]\necosystem = \"npm\"\nname = \"x\"\nversion = \"soon\"\n"),
			"`cuilo.policy.toml`: line 5: `soon` is not a version range such as `^1.2`, `~1.2.3` or `>=1.0, <3`"
		);
		assert_eq!(
			error("schema_version = 1\n[[banned]]\necosystem = \"npm\"\nname = \" \"\n"),
			"`cuilo.policy.toml`: `banned`: ` ` is not a package name"
		);
	}

	#[test]
	fn reviewed_only_should_read_as_a_rule() {
		let policy = PolicyFile::parse(
			"cuilo.policy.toml",
			"schema_version = 1\n[packs]\nreviewed_only = true\n",
		)
		.unwrap();

		assert_eq!(policy.packs.reviewed_only, Some(true));
	}

	#[test]
	fn attestations_should_read_as_a_rule() {
		let policy = PolicyFile::parse(
			"cuilo.policy.toml",
			"schema_version = 1\n[packs]\nattestations = true\n",
		)
		.unwrap();

		assert_eq!(policy.packs.attestations, Some(true));
		assert!(error("schema_version = 1\n[packs]\nattestations = \"yes\"\n").contains("invalid type"));
	}

	#[test]
	fn extends_should_be_https_and_pinned_by_a_sha256() {
		let extends = |url: &str, sha256: &str| {
			error(&format!(
				"schema_version = 1\nextends = {{ url = \"{url}\", sha256 = \"{sha256}\" }}\n"
			))
		};
		let pin = "0".repeat(64);

		assert_eq!(
			extends("http://acme.dev/p.toml", &pin),
			"`cuilo.policy.toml`: `extends.url` must be an `https://` URL, not `http://acme.dev/p.toml`"
		);
		assert_eq!(
			extends("https://acme.dev/p.toml", "abc"),
			"`cuilo.policy.toml`: `extends.sha256` must be the file's SHA-256 as 64 hex digits, not `abc`"
		);
		assert_eq!(
			error("schema_version = 1\nextends = { url = \"https://acme.dev/p.toml\" }\n"),
			"`cuilo.policy.toml`: line 2: missing field `sha256`"
		);
	}

	#[test]
	fn signers_and_licenses_should_be_checked_while_reading() {
		assert_eq!(
			error("schema_version = 1\n[packs]\nsigners = [\"RWQnope\"]\n"),
			"`cuilo.policy.toml`: `packs.signers`: `RWQnope` is not a minisign public key, such as the second line of a `.pub` file"
		);
		assert_eq!(
			error("schema_version = 1\n[packs]\nlicenses = [\"MIT OR Apache-2.0\"]\n"),
			"`cuilo.policy.toml`: `packs.licenses`: `MIT OR Apache-2.0` is not one license; list each license on its own"
		);
		assert_eq!(
			error("schema_version = 1\n[packs]\nlicenses = [\"Apache 2\"]\n"),
			"`cuilo.policy.toml`: `packs.licenses`: `Apache 2` is not an SPDX license identifier, such as `MIT` or `Apache-2.0`"
		);
		assert_eq!(
			error("schema_version = 1\n[packs]\nsources = [\"gh:acme*\"]\n"),
			"`cuilo.policy.toml`: `packs.sources`: `gh:acme*` lets `*` stand for part of the owner, so `gh:acme-evil/…` would pass; write the owner out, as in `gh:acme/*`"
		);
	}
}
