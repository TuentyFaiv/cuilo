//! How one pack names another it requires, and the version ranges it accepts.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use semver::{Version, VersionReq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::Name;

const OFFICIAL: &str = "official:";

/// A pack another pack requires: `@namespace/pack`, a pack in a namespace the project's `sources` maps to a
/// source, or `official:<name>`, a pack built into cuilo.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PackRef {
	/// A pack in a namespace of the project's `sources`, e.g. `@acme/base`.
	Namespaced {
		/// The namespace without its `@`.
		namespace: Name,
		/// The pack inside it.
		pack: Name,
	},
	/// A pack built into cuilo, e.g. `official:ui`.
	Official(Name),
}

/// Why a pack or piece reference was rejected.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("`{0}` must be `@namespace/pack` or `official:<name>`, with lowercase names")]
pub struct ReferenceError(String);

impl PackRef {
	/// The pack a lockfile or pack `source` names, ignoring a tag after it: `@acme/base@v1.3.0` is `@acme/base`;
	/// `None` for sources that are not namespaces or official packs.
	#[must_use]
	pub fn of_source(source: &str) -> Option<Self> {
		match source.strip_prefix('@') {
			Some(rest) => {
				let alias = rest.split_once('@').map_or(rest, |(alias, _)| alias);
				format!("@{alias}").parse().ok()
			}
			None => source
				.parse()
				.ok()
				.filter(|reference| matches!(reference, Self::Official(_))),
		}
	}
}

impl FromStr for PackRef {
	type Err = ReferenceError;

	fn from_str(text: &str) -> Result<Self, Self::Err> {
		let error = || ReferenceError(text.to_owned());
		if let Some(name) = text.strip_prefix(OFFICIAL) {
			return Name::new(name).map(Self::Official).map_err(|_| error());
		}
		let (namespace, pack) = text
			.strip_prefix('@')
			.and_then(|rest| rest.split_once('/'))
			.ok_or_else(error)?;
		Ok(Self::Namespaced {
			namespace: Name::new(namespace).map_err(|_| error())?,
			pack: Name::new(pack).map_err(|_| error())?,
		})
	}
}

impl fmt::Display for PackRef {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Namespaced { namespace, pack } => write!(f, "@{namespace}/{pack}"),
			Self::Official(name) => write!(f, "{OFFICIAL}{name}"),
		}
	}
}

impl fmt::Debug for PackRef {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(&self.to_string(), f)
	}
}

impl Serialize for PackRef {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serializer.collect_str(self)
	}
}

impl<'de> Deserialize<'de> for PackRef {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		Cow::<str>::deserialize(deserializer)?
			.parse()
			.map_err(serde::de::Error::custom)
	}
}

const NAME: &str = "[a-z](?:[a-z0-9]|-(?=[a-z0-9])){0,63}";

impl JsonSchema for PackRef {
	fn schema_name() -> Cow<'static, str> {
		"PackRef".into()
	}

	fn json_schema(_: &mut SchemaGenerator) -> Schema {
		json_schema!({
			"description": "`@namespace/pack`, a pack in a namespace of the project's `sources`, or `official:<name>`, a pack built into cuilo.",
			"type": "string",
			"pattern": format!("^(?:@{NAME}/{NAME}|official:{NAME})$")
		})
	}
}

/// A piece another piece requires: a piece of the same pack, e.g. `error`, or a piece of a pack the pack requires,
/// e.g. `@acme/base/button`.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PieceRef {
	pack: Option<PackRef>,
	piece: Name,
}

impl PieceRef {
	/// A piece of the same pack.
	#[must_use]
	pub fn local(piece: Name) -> Self {
		Self { pack: None, piece }
	}

	/// The pack it comes from, as the pack's `[requires]` names it; `None` for the same pack.
	#[must_use]
	pub fn pack(&self) -> Option<&PackRef> {
		self.pack.as_ref()
	}

	/// The piece's name.
	#[must_use]
	pub fn piece(&self) -> &Name {
		&self.piece
	}
}

impl FromStr for PieceRef {
	type Err = ReferenceError;

	fn from_str(text: &str) -> Result<Self, Self::Err> {
		let error = || ReferenceError(text.to_owned());
		match text.rsplit_once('/') {
			None if !text.contains(':') => Ok(Self::local(Name::new(text).map_err(|_| error())?)),
			None => Err(error()),
			Some((pack, piece)) => Ok(Self {
				pack: Some(pack.parse().map_err(|_| error())?),
				piece: Name::new(piece).map_err(|_| error())?,
			}),
		}
	}
}

impl fmt::Display for PieceRef {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match &self.pack {
			Some(pack) => write!(f, "{pack}/{}", self.piece),
			None => write!(f, "{}", self.piece),
		}
	}
}

impl fmt::Debug for PieceRef {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(&self.to_string(), f)
	}
}

impl Serialize for PieceRef {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serializer.collect_str(self)
	}
}

impl<'de> Deserialize<'de> for PieceRef {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		Cow::<str>::deserialize(deserializer)?
			.parse()
			.map_err(|_: ReferenceError| {
				serde::de::Error::custom("a required piece must be a piece name, e.g. `error`, or `@namespace/pack/piece`")
			})
	}
}

impl JsonSchema for PieceRef {
	fn schema_name() -> Cow<'static, str> {
		"PieceRef".into()
	}

	fn json_schema(_: &mut SchemaGenerator) -> Schema {
		json_schema!({
			"description": "A piece of the same pack, e.g. `error`, or a piece of a pack in `[requires]` of `pack.toml`, e.g. `@acme/base/button` or `official:ui/atom`.",
			"type": "string",
			"pattern": format!("^(?:(?:@{NAME}/{NAME}|official:{NAME})/)?{NAME}$")
		})
	}
}

/// A range of pack versions in Cargo's syntax, e.g. `^1.2`, `~1.2.3` or `>=1.0, <3`; a bare `1.2` means `^1.2`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct VersionRange(VersionReq);

/// Why a version range was rejected.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("`{0}` is not a version range such as `^1.2`, `~1.2.3` or `>=1.0, <3`")]
pub struct RangeError(String);

impl Default for VersionRange {
	/// Every version, `*`.
	fn default() -> Self {
		Self(VersionReq::STAR)
	}
}

impl VersionRange {
	/// Whether `version` is in the range; pre-releases only match a range that names a pre-release of the same
	/// version.
	#[must_use]
	pub fn matches(&self, version: &Version) -> bool {
		self.0.matches(version)
	}

	/// The requirement, for comparing ranges.
	pub(crate) fn requirement(&self) -> &VersionReq {
		&self.0
	}
}

impl FromStr for VersionRange {
	type Err = RangeError;

	fn from_str(text: &str) -> Result<Self, Self::Err> {
		VersionReq::parse(text.trim())
			.map(Self)
			.map_err(|_| RangeError(text.to_owned()))
	}
}

impl fmt::Display for VersionRange {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(&self.0, f)
	}
}

impl fmt::Debug for VersionRange {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(&self.to_string(), f)
	}
}

impl Serialize for VersionRange {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		serializer.collect_str(self)
	}
}

impl<'de> Deserialize<'de> for VersionRange {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		Cow::<str>::deserialize(deserializer)?
			.parse()
			.map_err(serde::de::Error::custom)
	}
}

impl JsonSchema for VersionRange {
	fn schema_name() -> Cow<'static, str> {
		"VersionRange".into()
	}

	fn json_schema(_: &mut SchemaGenerator) -> Schema {
		json_schema!({
			"description": "Versions in Cargo's syntax, e.g. `^1.2`, `~1.2.3` or `>=1.0, <3`; a bare `1.2` means `^1.2`.",
			"type": "string"
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn pack_ref_should_read_namespaces_and_official_packs_only() {
		for text in ["@acme/base", "official:ui"] {
			assert_eq!(text.parse::<PackRef>().unwrap().to_string(), text);
		}
		for text in [
			"base",
			"@acme",
			"@Acme/base",
			"official:",
			"gh:acme/packs@v1",
			"@acme/base/x",
			"./base",
		] {
			assert!(text.parse::<PackRef>().is_err(), "{text}");
		}
	}

	#[test]
	fn of_source_should_ignore_the_tag_and_other_sources() {
		let base: PackRef = "@acme/base".parse().unwrap();

		assert_eq!(PackRef::of_source("@acme/base@v1.3.0"), Some(base.clone()));
		assert_eq!(PackRef::of_source("@acme/base"), Some(base));
		assert_eq!(
			PackRef::of_source("official:ui").map(|r| r.to_string()).as_deref(),
			Some("official:ui")
		);
		assert_eq!(PackRef::of_source("path:./base"), None);
		assert_eq!(PackRef::of_source("gh:acme/base@v1.0.0"), None);
	}

	#[test]
	fn piece_ref_should_read_local_and_cross_pack_pieces() {
		let local: PieceRef = "error".parse().unwrap();
		let other: PieceRef = "@acme/base/button".parse().unwrap();
		let official: PieceRef = "official:ui/atom".parse().unwrap();

		assert_eq!((local.pack(), local.piece().as_str()), (None, "error"));
		assert_eq!(other.pack().map(ToString::to_string).as_deref(), Some("@acme/base"));
		assert_eq!(other.to_string(), "@acme/base/button");
		assert_eq!(official.piece().as_str(), "atom");
		for text in ["ui/atom", "@acme/button", "official:ui", "@acme/base/", "Button"] {
			assert!(text.parse::<PieceRef>().is_err(), "{text}");
		}
	}

	#[test]
	fn version_range_should_use_cargo_syntax() {
		let range: VersionRange = "^1.2".parse().unwrap();
		let bare: VersionRange = "1.2".parse().unwrap();

		assert!(range.matches(&Version::new(1, 9, 0)));
		assert!(!range.matches(&Version::new(2, 0, 0)));
		assert!(bare.matches(&Version::new(1, 2, 5)));
		assert!(!range.matches(&"1.3.0-beta.1".parse().unwrap()));
		assert!("not a range".parse::<VersionRange>().is_err());
	}
}
