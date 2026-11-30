//! `listings/<namespace>/<name>.toml`, which a pack's author writes to list it, and `reviewed.toml`, the maintainer's
//! list of the packs they reviewed.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::text;
use crate::model::Name;

/// The only `schema_version` of listings and `reviewed.toml` this cuilo reads.
pub const LISTING_SCHEMA_VERSION: u32 = 1;

/// The folder of the directory repository that holds the listings.
pub const LISTINGS_DIR: &str = "listings";

/// The maintainer's list of reviewed packs, at the top of the directory repository.
pub const REVIEWED_FILE: &str = "reviewed.toml";

/// The largest listing or `reviewed.toml` cuilo reads.
pub const MAX_LISTING_BYTES: usize = 64 * 1024;

/// The longest description a listing may have.
pub(crate) const MAX_DESCRIPTION: usize = 300;

/// The longest URL a listing may have.
const MAX_URL: usize = 512;

/// The longest homepage URL a listing may have.
const MAX_HOMEPAGE: usize = 200;

/// The most maintainers a listing may name.
const MAX_MAINTAINERS: usize = 10;

/// The most tarballs a listing may name, one per version.
pub(crate) const MAX_TARBALLS: usize = 100;

/// A pack listed in the community directory, as its author writes it in `listings/<namespace>/<name>.toml`. What the
/// pack holds, such as its pieces and versions, is read from the pack itself, never from here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Listing {
	/// Format version; must be `1`.
	pub schema_version: u32,
	/// The GitHub user or organization that publishes the pack, in lowercase, e.g. `acme`; also the listing's folder.
	/// It must be the owner of the source's GitHub repository, or the maintainer reviews the listing.
	pub namespace: String,
	/// The pack's `name` in its `pack.toml`, e.g. `acme-ui`; also the listing's file name. No two listings may list
	/// packs with the same name, and none may use an official pack's name.
	pub name: Name,
	/// One line about the pack, at most 300 characters of plain text.
	pub description: String,
	/// The pack's web page, an `https://` URL.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub homepage: Option<String>,
	/// SPDX license expression, the same as `license` in the pack's `pack.toml`, e.g. `MIT`.
	pub license: String,
	/// GitHub logins of the people who may change this listing without a review, e.g. `["acme-dev"]`; 1 to 10.
	pub maintainers: Vec<String>,
	/// The minisign public key that signs every version, e.g. `RWQ…`; the directory refuses a version without a
	/// valid signature by it, and users' cuilo pins it. Changing it needs the maintainer's review.
	pub signer: String,
	/// Where the versions are.
	pub source: ListingSource,
}

/// Where a listed pack's versions are: a GitHub repository whose version tags each have a release, or a list of
/// tarballs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListingSource {
	/// A GitHub repository, `owner/name`, whose version tags each have the release `cuilo pack publish` creates: the
	/// tarball `<name>-<version>.tar.gz` and its `.minisig`. Set this or `tarballs`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub github: Option<String>,
	/// With `github`, the pack's folder in the repository, which sets its tags as `cuilo pack publish` names them:
	/// `v1.2.0` at the top, `ui/v1.2.0` for `packs/ui`, and `<name>/v1.2.0` for any other folder.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub folder: Option<String>,
	/// `https://` URLs of `.tar.gz` or `.tgz` files, one per version, each with its signature at the same URL plus
	/// `.minisig`. Set this or `github`.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub tarballs: Vec<String>,
}

/// A listing's identity, `<namespace>/<name>`, e.g. `acme/acme-ui`: its path in the directory and how users add it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ListingId {
	/// The namespace.
	pub namespace: String,
	/// The pack name.
	pub name: Name,
}

/// Why a listing, a listing id or `reviewed.toml` is invalid.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{file}`: {message}")]
pub struct ListingError {
	/// The file, relative to the directory repository.
	pub file: String,
	/// What is wrong.
	pub message: String,
}

impl ListingId {
	/// The listing's file, relative to the directory repository, e.g. `listings/acme/acme-ui.toml`.
	#[must_use]
	pub fn path(&self) -> String {
		format!("{LISTINGS_DIR}/{}/{}.toml", self.namespace, self.name)
	}

	/// The id of the listing at `path`, `/`-separated and relative to the directory repository; `None` for any other
	/// file.
	#[must_use]
	pub fn from_path(path: &str) -> Option<Self> {
		let rest = path.strip_prefix(LISTINGS_DIR)?.strip_prefix('/')?;
		let (namespace, file) = rest.split_once('/')?;
		format!("{namespace}/{}", file.strip_suffix(".toml")?).parse().ok()
	}
}

impl fmt::Display for ListingId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}/{}", self.namespace, self.name)
	}
}

impl FromStr for ListingId {
	type Err = String;

	fn from_str(text: &str) -> Result<Self, Self::Err> {
		let invalid = || {
			format!(
				"`{}` is not a directory listing: write `<namespace>/<pack>`, e.g. `acme/acme-ui`",
				text.escape_debug()
			)
		};
		let (namespace, name) = text.split_once('/').ok_or_else(invalid)?;
		if !is_namespace(namespace) {
			return Err(invalid());
		}
		let name = Name::new(name).map_err(|_| invalid())?;
		Ok(Self {
			namespace: namespace.to_owned(),
			name,
		})
	}
}

/// Whether `text` is a namespace: a GitHub login in lowercase.
#[must_use]
pub fn is_namespace(text: &str) -> bool {
	text::is_login(text) && !text.chars().any(|c| c.is_ascii_uppercase())
}

impl Listing {
	/// Reads and checks the listing at `path`, relative to the directory repository, from `text`.
	pub fn parse(path: &str, text: &str) -> Result<Self, ListingError> {
		let invalid = |message: String| ListingError {
			file: path.to_owned(),
			message,
		};
		if text.len() > MAX_LISTING_BYTES {
			return Err(invalid(format!("larger than {MAX_LISTING_BYTES} bytes")));
		}
		let listing: Self = toml::from_str(text).map_err(|error| invalid(toml_message(text, &error)))?;
		if listing.schema_version != LISTING_SCHEMA_VERSION {
			return Err(invalid(format!(
				"`schema_version` is {}, but this cuilo reads only {LISTING_SCHEMA_VERSION}",
				listing.schema_version
			)));
		}
		listing.check().map_err(invalid)?;
		let id = listing.id();
		if id.path() != path {
			return Err(invalid(format!(
				"it lists `{id}`, so it belongs at `{}`; move it there, or fix `namespace` and `name`",
				id.path()
			)));
		}
		Ok(listing)
	}

	/// The listing's id, `<namespace>/<name>`.
	#[must_use]
	pub fn id(&self) -> ListingId {
		ListingId {
			namespace: self.namespace.clone(),
			name: self.name.clone(),
		}
	}

	/// Whether `login` is one of its maintainers; GitHub logins ignore case.
	#[must_use]
	pub fn maintained_by(&self, login: &str) -> bool {
		self
			.maintainers
			.iter()
			.any(|maintainer| maintainer.eq_ignore_ascii_case(login))
	}

	/// The GitHub owner of the source, in lowercase: the repository's owner, or the owner of the repository every
	/// tarball is a GitHub release file of; `None` when a tarball is elsewhere.
	#[must_use]
	pub fn source_owner(&self) -> Option<String> {
		if let Some(repository) = &self.source.github {
			return repository.split('/').next().map(str::to_ascii_lowercase);
		}
		let mut owners = self.source.tarballs.iter().map(|url| {
			let rest = url.strip_prefix("https://github.com/")?;
			let mut parts = rest.split('/');
			let owner = parts.next()?;
			parts.next()?;
			(parts.next()? == "releases" && parts.next()? == "download").then(|| owner.to_ascii_lowercase())
		});
		let first = owners.next()??;
		owners
			.all(|owner| owner.as_deref() == Some(first.as_str()))
			.then_some(first)
	}

	/// Checks every field but the path.
	fn check(&self) -> Result<(), String> {
		if !is_namespace(&self.namespace) {
			return Err(format!(
				"`namespace` `{}` is not a GitHub user or organization in lowercase, such as `acme`",
				self.namespace.escape_debug()
			));
		}
		text::plain("`description`", self.description.trim(), MAX_DESCRIPTION)?;
		if self.description.trim() != self.description {
			return Err("`description` starts or ends with spaces".to_owned());
		}
		if let Some(homepage) = &self.homepage {
			text::https_url("`homepage`", homepage, MAX_HOMEPAGE)?;
		}
		check_license(&self.license)?;
		if self.maintainers.is_empty() || self.maintainers.len() > MAX_MAINTAINERS {
			return Err(format!("`maintainers` must name 1 to {MAX_MAINTAINERS} GitHub logins"));
		}
		for (index, maintainer) in self.maintainers.iter().enumerate() {
			if !text::is_login(maintainer) {
				return Err(format!(
					"`maintainers` has `{}`, which is not a GitHub login",
					maintainer.escape_debug()
				));
			}
			if self.maintainers[..index]
				.iter()
				.any(|other| other.eq_ignore_ascii_case(maintainer))
			{
				return Err(format!("`maintainers` names `{maintainer}` twice"));
			}
		}
		if !text::is_public_key(&self.signer) {
			return Err(
				"`signer` is not a minisign public key, the line that starts with `RW` in the `.pub` file `cuilo pack keygen` writes"
					.to_owned(),
			);
		}
		self.source.check()
	}
}

impl ListingSource {
	fn check(&self) -> Result<(), String> {
		match (&self.github, self.tarballs.is_empty()) {
			(Some(_), false) => Err("`source` sets both `github` and `tarballs`; set one".to_owned()),
			(None, true) => Err("`source` needs `github = \"owner/repo\"` or `tarballs = [\"https://…\"]`".to_owned()),
			(Some(repository), true) => {
				if !is_repository(repository) {
					return Err(format!(
						"`source.github` `{}` is not a GitHub repository, `owner/name`",
						repository.escape_debug()
					));
				}
				match &self.folder {
					Some(folder) if !is_folder(folder) => Err(format!(
						"`source.folder` `{}` is not a folder in the repository, such as `packs/ui`",
						folder.escape_debug()
					)),
					_ => Ok(()),
				}
			}
			(None, false) => {
				if self.folder.is_some() {
					return Err("`source.folder` goes with `source.github` only".to_owned());
				}
				if self.tarballs.len() > MAX_TARBALLS {
					return Err(format!("`source.tarballs` lists more than {MAX_TARBALLS} URLs"));
				}
				for (index, url) in self.tarballs.iter().enumerate() {
					text::https_url("`source.tarballs`", url, MAX_URL)?;
					let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
					if ![".tar.gz", ".tgz"].iter().any(|suffix| path.ends_with(suffix)) {
						return Err(format!(
							"`source.tarballs` has `{url}`, which does not end in `.tar.gz` or `.tgz`"
						));
					}
					if self.tarballs[..index].contains(url) {
						return Err(format!("`source.tarballs` lists `{url}` twice"));
					}
				}
				Ok(())
			}
		}
	}
}

/// The packs the directory's maintainer reviewed: `reviewed.toml` at the top of the directory repository, which only
/// the maintainer may change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewedFile {
	/// Format version; must be `1`.
	pub schema_version: u32,
	/// Each reviewed pack.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub packs: Vec<ReviewedPack>,
}

/// One reviewed pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewedPack {
	/// The listing, `<namespace>/<name>`.
	pub id: String,
	/// The key the listing had when it was reviewed; a listing with another key is Signed, not Reviewed, until it is
	/// reviewed again.
	pub signer: String,
}

impl ReviewedFile {
	/// Reads and checks `reviewed.toml` from `text`.
	pub fn parse(text: &str) -> Result<Self, ListingError> {
		let invalid = |message: String| ListingError {
			file: REVIEWED_FILE.to_owned(),
			message,
		};
		if text.len() > MAX_LISTING_BYTES * 16 {
			return Err(invalid("too large".to_owned()));
		}
		let file: Self = toml::from_str(text).map_err(|error| invalid(toml_message(text, &error)))?;
		if file.schema_version != LISTING_SCHEMA_VERSION {
			return Err(invalid(format!(
				"`schema_version` is {}, but this cuilo reads only {LISTING_SCHEMA_VERSION}",
				file.schema_version
			)));
		}
		for (index, pack) in file.packs.iter().enumerate() {
			pack.id.parse::<ListingId>().map_err(invalid)?;
			if !text::is_public_key(&pack.signer) {
				return Err(invalid(format!(
					"`{}` has a `signer` that is not a minisign public key",
					pack.id
				)));
			}
			if file.packs[..index].iter().any(|other| other.id == pack.id) {
				return Err(invalid(format!("`{}` is listed twice", pack.id)));
			}
		}
		Ok(file)
	}

	/// Whether the listing `listing` was reviewed with the key it has now.
	#[must_use]
	pub fn reviewed(&self, listing: &Listing) -> bool {
		let id = listing.id().to_string();
		self
			.packs
			.iter()
			.any(|pack| pack.id == id && pack.signer == listing.signer)
	}
}

/// Checks that `license` is an SPDX license expression.
pub(crate) fn check_license(license: &str) -> Result<(), String> {
	if license.trim() != license || license.is_empty() || license.len() > 100 {
		return Err("`license` must be an SPDX expression of at most 100 characters, such as `MIT`".to_owned());
	}
	spdx::Expression::parse(license).map(|_| ()).map_err(|error| {
		format!(
			"`license` `{}` is not an SPDX expression: {}",
			license.escape_debug(),
			error.reason
		)
	})
}

/// Whether `text` is `owner/name` of a GitHub repository: a GitHub login, then 1 to 100 ASCII letters, digits, `-`,
/// `_` and `.`, not starting with `.`.
pub(crate) fn is_repository(text: &str) -> bool {
	let Some((owner, name)) = text.split_once('/') else {
		return false;
	};
	text::is_login(owner)
		&& (1..=100).contains(&name.len())
		&& !name.starts_with('.')
		&& name
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Whether `text` is a relative folder of plain names, such as `packs/ui`: at most 200 characters, and `/`-separated
/// names of ASCII letters, digits, `-`, `_` and `.`, none empty or starting with `.`, so no `.` or `..` and no
/// leading, trailing or doubled `/`.
pub(crate) fn is_folder(text: &str) -> bool {
	text.len() <= 200
		&& text.split('/').all(|part| {
			!part.is_empty()
				&& !part.starts_with('.')
				&& part
					.chars()
					.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
		})
}

/// A TOML error with the line it is on.
fn toml_message(text: &str, error: &toml::de::Error) -> String {
	let line = error
		.span()
		.filter(|span| span.start > 0)
		.map(|span| text[..span.start.min(text.len())].matches('\n').count() + 1);
	match line {
		Some(line) => format!("line {line}: {}", error.message()),
		None => error.message().to_owned(),
	}
}

#[cfg(test)]
pub(crate) mod tests {
	use super::*;

	pub(crate) const KEY: &str = "RWRoNVPtXUMWT93TXAEzSgMQZZO8ItvIHAOjovCmL8xjnEh0Jbz/QIcL";
	pub(crate) const OTHER_KEY: &str = "RWRoNVPtXUMWT9wCGHLqD4K3gkD+SjXlwrRy/T5OvDi5hxeTdxJ/6HVN";

	/// A valid listing of `acme/acme-ui` from `acme/packs`, with `extra` lines added at the top.
	pub(crate) fn listing_text(extra: &str) -> String {
		format!(
			"{extra}schema_version = 1\nnamespace = \"acme\"\nname = \"acme-ui\"\ndescription = \"Cards for Svelte.\"\nlicense = \"MIT\"\nmaintainers = [\"acme-dev\"]\nsigner = \"{KEY}\"\n\n[source]\ngithub = \"acme/packs\"\n"
		)
	}

	fn error(path: &str, text: &str) -> String {
		Listing::parse(path, text).unwrap_err().to_string()
	}

	#[test]
	fn a_listing_should_parse_at_its_path() {
		let listing = Listing::parse("listings/acme/acme-ui.toml", &listing_text("")).unwrap();

		assert_eq!(listing.id().to_string(), "acme/acme-ui");
		assert_eq!(listing.source_owner().as_deref(), Some("acme"));
		assert!(listing.maintained_by("Acme-Dev"));
	}

	#[test]
	fn a_listing_should_be_refused_elsewhere_or_with_bad_fields() {
		assert_eq!(
			error("listings/acme/other.toml", &listing_text("")),
			"`listings/acme/other.toml`: it lists `acme/acme-ui`, so it belongs at `listings/acme/acme-ui.toml`; move it there, or fix `namespace` and `name`"
		);
		let path = "listings/acme/acme-ui.toml";
		assert!(error(path, &listing_text("pieces = 3\n")).contains("unknown field `pieces`"));
		let bad = listing_text("").replace("Cards for Svelte.", "<script>alert(1)</script>");
		assert!(error(path, &bad).contains("could open an HTML tag"));
		let bad = listing_text("").replace("[\"acme-dev\"]", "[]");
		assert!(error(path, &bad).contains("`maintainers` must name 1 to 10"));
		let bad = listing_text("").replace("license = \"MIT\"", "license = \"the MIT one\"");
		assert!(error(path, &bad).contains("is not an SPDX expression"));
		let bad = listing_text("").replace(KEY, "RW0");
		assert!(error(path, &bad).contains("`signer` is not a minisign public key"));
		let bad = listing_text("homepage = \"javascript:alert(1)\"\n");
		assert!(error(path, &bad).contains("is not an `https://` URL"));
		let both = format!("{}tarballs = [\"https://acme.dev/ui.tar.gz\"]\n", listing_text(""));
		assert!(error(path, &both).contains("sets both `github` and `tarballs`"));
	}

	#[test]
	fn source_owner_should_read_github_release_tarballs_only() {
		let mut listing = Listing::parse("listings/acme/acme-ui.toml", &listing_text("")).unwrap();
		listing.source = ListingSource {
			tarballs: vec![
				"https://github.com/Acme/ui/releases/download/v1.0.0/acme-ui-1.0.0.tar.gz".to_owned(),
				"https://github.com/acme/ui/releases/download/v1.1.0/acme-ui-1.1.0.tar.gz".to_owned(),
			],
			..ListingSource::default()
		};
		assert_eq!(listing.source_owner().as_deref(), Some("acme"));
		listing
			.source
			.tarballs
			.push("https://packs.acme.dev/acme-ui-1.2.0.tar.gz".to_owned());
		assert_eq!(listing.source_owner(), None);
	}

	#[test]
	fn listing_ids_should_round_trip_through_paths() {
		let id: ListingId = "acme/acme-ui".parse().unwrap();

		assert_eq!(id.path(), "listings/acme/acme-ui.toml");
		assert_eq!(ListingId::from_path("listings/acme/acme-ui.toml"), Some(id));
		assert_eq!(ListingId::from_path("listings/acme/acme-ui.json"), None);
		assert_eq!(ListingId::from_path("README.md"), None);
		assert!("Acme/ui".parse::<ListingId>().is_err());
		assert!("acme".parse::<ListingId>().is_err());
		assert!("acme/ui/x".parse::<ListingId>().is_err());
	}

	/// The cases `@cuilo/sdk`'s tests share with cuilo's, from `npm/sdk/tests/fixtures/rust-cases.json`.
	pub(crate) fn shared_cases() -> serde_json::Value {
		serde_json::from_str(include_str!("../../../../npm/sdk/tests/fixtures/rust-cases.json")).unwrap()
	}

	/// The strings of the array `value`.
	pub(crate) fn strings(value: &serde_json::Value) -> Vec<&str> {
		value
			.as_array()
			.unwrap()
			.iter()
			.map(|text| text.as_str().unwrap())
			.collect()
	}

	#[test]
	fn the_listing_id_cases_shared_with_the_sdk_should_hold() {
		let cases = shared_cases();

		for id in strings(&cases["listingIds"]["valid"]) {
			let parsed: ListingId = id.parse().unwrap();
			assert_eq!(parsed.to_string(), id);
			assert_eq!(ListingId::from_path(&parsed.path()), Some(parsed));
		}
		for id in strings(&cases["listingIds"]["invalid"]) {
			assert!(id.parse::<ListingId>().is_err(), "{id}");
		}
	}

	#[test]
	fn reviewed_should_hold_a_listing_to_the_key_it_was_reviewed_with() {
		let listing = Listing::parse("listings/acme/acme-ui.toml", &listing_text("")).unwrap();
		let reviewed = ReviewedFile::parse(&format!(
			"schema_version = 1\n\n[[packs]]\nid = \"acme/acme-ui\"\nsigner = \"{KEY}\"\n"
		))
		.unwrap();
		let rekeyed = Listing {
			signer: OTHER_KEY.to_owned(),
			..listing.clone()
		};

		assert!(reviewed.reviewed(&listing));
		assert!(!reviewed.reviewed(&rekeyed));
		assert!(ReviewedFile::parse("schema_version = 1\n[[packs]]\nid = \"acme\"\nsigner = \"x\"\n").is_err());
	}
}
