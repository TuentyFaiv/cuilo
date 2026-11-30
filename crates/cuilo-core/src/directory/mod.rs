//! The community pack directory's formats: the listing a pack's author writes, the maintainer's `reviewed.toml`, the
//! rules a pull request follows to merge on its own, and the `index.json` the directory publishes. Nothing here
//! downloads; `cuilo-packs` fetches and verifies the packs.

mod change;
mod index;
mod listing;
mod text;

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use change::{Finding, ListingChange, Verdict, name_clashes, other_file, review_change, review_head};
pub use index::{
	Derived, Described, INDEX_SCHEMA_VERSION, Index, IndexedDependency, IndexedInput, IndexedPack, IndexedPermissions,
	IndexedPiece, IndexedVersion, InputKind, MAX_INDEX_BYTES, MAX_VERSIONS, Signer,
};
pub use listing::{
	LISTING_SCHEMA_VERSION, LISTINGS_DIR, Listing, ListingError, ListingId, ListingSource, MAX_LISTING_BYTES,
	REVIEWED_FILE, ReviewedFile, ReviewedPack, is_namespace,
};

/// The GitHub repository of the community directory, as `owner/name`.
pub const REPOSITORY: &str = "TuentyFaiv/cuilo-directory";

/// The branch of the directory repository that holds only `index.json`, which its CI writes.
pub const INDEX_BRANCH: &str = "index";

/// Where cuilo reads the directory's published index.
pub const INDEX_URL: &str = "https://raw.githubusercontent.com/TuentyFaiv/cuilo-directory/index/index.json";

/// How far the directory vouches for a pack, lowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
	/// Every version is signed by the key its listing pins, and the listing passed every automatic check, but no one
	/// reviewed it.
	Signed,
	/// The directory's maintainer also reviewed the listing and its publisher, with the key it has now.
	Reviewed,
}

impl Tier {
	/// How the directory names it, e.g. `Signed, not reviewed`.
	#[must_use]
	pub fn label(self) -> &'static str {
		match self {
			Self::Signed => "Signed, not reviewed",
			Self::Reviewed => "Reviewed",
		}
	}

	/// The word in `--tier` and the index, e.g. `signed`.
	#[must_use]
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Signed => "signed",
			Self::Reviewed => "reviewed",
		}
	}
}

impl fmt::Display for Tier {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(self.label())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_index_url_should_read_the_index_branch_of_the_repository() {
		assert_eq!(
			INDEX_URL,
			format!("https://raw.githubusercontent.com/{REPOSITORY}/{INDEX_BRANCH}/index.json")
		);
		assert!(Tier::Reviewed > Tier::Signed);
	}
}
