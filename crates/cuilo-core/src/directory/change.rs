//! What a pull request to the directory needs before it merges: the rules on who may add, change or remove a
//! listing, which need no download. Checking the packs themselves comes on top.

use std::fmt;

use serde::Serialize;

use super::REPOSITORY;
use super::listing::{LISTINGS_DIR, Listing, ListingId};

/// What a change needs before it merges, from least to most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
	/// It passed every automatic check, so the directory's CI merges it.
	Merge,
	/// It is valid, but the maintainer reviews it before it merges.
	Review,
	/// It cannot merge as it is.
	Reject,
}

impl fmt::Display for Verdict {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Merge => "merge",
			Self::Review => "review",
			Self::Reject => "reject",
		})
	}
}

/// One reason a change needs a review or cannot merge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
	/// The file, relative to the directory repository; for a finding on the pull request's branch, the repository it
	/// is in.
	pub path: String,
	/// What it needs.
	pub verdict: Verdict,
	/// Why.
	pub message: String,
}

impl Finding {
	/// A finding on `path`.
	#[must_use]
	pub fn new(path: &str, verdict: Verdict, message: impl Into<String>) -> Self {
		Self {
			path: path.to_owned(),
			verdict,
			message: message.into(),
		}
	}
}

/// One listing file as the base branch and the pull request have it; `None` where it does not exist.
#[derive(Clone, Copy, Debug)]
pub struct ListingChange<'a> {
	/// The file.
	pub path: &'a str,
	/// The listing on the base branch.
	pub base: Option<&'a Listing>,
	/// The listing in the pull request.
	pub head: Option<&'a Listing>,
}

/// The rules on the people behind a change to one listing: `author` opened the pull request, and `member(owner,
/// login)` says whether `login` is a public member of the GitHub organization `owner`.
///
/// A new listing merges on its own when its author is one of its maintainers and the GitHub owner of its source, or a
/// public member of that organization, and the namespace is that owner. A changed listing merges on its own when one
/// of the maintainers the base branch names changed it and kept its key. A removed listing merges on its own when one
/// of its maintainers removed it.
pub fn review_change(
	change: &ListingChange<'_>,
	author: Option<&str>,
	member: &dyn Fn(&str, &str) -> bool,
) -> Vec<Finding> {
	let path = change.path;
	let review = |message: String| Finding::new(path, Verdict::Review, message);
	let Some(author) = author else {
		return vec![review(
			"no pull request author was given (`--author`), so its maintainers cannot be checked".to_owned(),
		)];
	};
	let mut findings = Vec::new();
	match (change.base, change.head) {
		(None, None) => {}
		(Some(base), None) => {
			if !base.maintained_by(author) {
				findings.push(review(format!(
					"`{author}` removes it but is not one of its maintainers ({})",
					base.maintainers.join(", ")
				)));
			}
		}
		(None, Some(head)) => {
			if !head.maintained_by(author) {
				findings.push(review(format!(
					"`{author}` opened the pull request but is not one of its `maintainers` ({})",
					head.maintainers.join(", ")
				)));
			}
			findings.extend(ownership(path, head, author, member));
		}
		(Some(base), Some(head)) => {
			if !base.maintained_by(author) {
				findings.push(review(format!(
					"`{author}` changes it but is not one of its maintainers ({}), who can change it without a review",
					base.maintainers.join(", ")
				)));
			}
			if base.signer != head.signer {
				findings.push(review(
					"it changes `signer`: users' cuilo pins the key, so a new key needs the maintainer's review, and a reviewed pack is Signed, not Reviewed, until `reviewed.toml` names the new key".to_owned(),
				));
			}
			if base.source_owner() != head.source_owner() {
				findings.extend(ownership(path, head, author, member));
			}
		}
	}
	findings
}

/// What a pull request whose branch is in the GitHub repository `head`, `owner/name`, needs when `author` opened it:
/// whoever can push to that branch can change the pull request after the check, so it merges on its own only from
/// the directory's own repository or from one its author owns, such as their fork.
#[must_use]
pub fn review_head(head: &str, author: Option<&str>) -> Option<Finding> {
	let review = |message: String| Some(Finding::new(head, Verdict::Review, message));
	let Some(author) = author else {
		return review(
			"no pull request author was given (`--author`), so who controls its branch cannot be checked".to_owned(),
		);
	};
	let owner = match head.split('/').collect::<Vec<_>>().as_slice() {
		[owner, name] if !owner.is_empty() && !name.is_empty() => *owner,
		_ => {
			return review(format!(
				"its branch is in `{}`, which is no GitHub repository, so who controls it cannot be checked",
				head.escape_debug()
			));
		}
	};
	if head.eq_ignore_ascii_case(REPOSITORY) || owner.eq_ignore_ascii_case(author) {
		return None;
	}
	review(format!(
		"its branch is in `{head}`, which `{author}` does not own, so others could push to it after the check; the maintainer reviews it"
	))
}

/// The rules on who owns the namespace of `listing`.
fn ownership(path: &str, listing: &Listing, author: &str, member: &dyn Fn(&str, &str) -> bool) -> Vec<Finding> {
	let review = |message: String| vec![Finding::new(path, Verdict::Review, message)];
	let Some(owner) = listing.source_owner() else {
		return review(
			"its source is not on GitHub, so the maintainer checks that the namespace belongs to its publisher".to_owned(),
		);
	};
	if owner != listing.namespace {
		return review(format!(
			"its namespace `{}` is not `{owner}`, the GitHub owner of its source",
			listing.namespace
		));
	}
	if !owner.eq_ignore_ascii_case(author) && !member(&owner, author) {
		return review(format!(
			"`{author}` is neither `{owner}`, the owner of its source, nor a public member of that organization"
		));
	}
	Vec::new()
}

/// Why `listing` cannot use its pack name: one of `others`, the directory's other listings, uses it too, or it is one
/// of `taken`, the names of official packs.
#[must_use]
pub fn name_clashes(listing: &Listing, others: &[&Listing], taken: &[&str]) -> Vec<Finding> {
	let path = listing.id().path();
	let mut findings = Vec::new();
	if taken.contains(&listing.name.as_str()) {
		findings.push(Finding::new(
			&path,
			Verdict::Reject,
			format!("`{}` is the name of an official pack; rename the pack", listing.name),
		));
	}
	for other in others
		.iter()
		.filter(|other| other.name == listing.name && other.id() != listing.id())
	{
		findings.push(Finding::new(
			&path,
			Verdict::Reject,
			format!(
				"`{}` already lists a pack named `{}`, and pack names are unique in the directory",
				other.id().path(),
				listing.name
			),
		));
	}
	findings
}

/// What a change to `path`, which is not a listing, needs: a review for any file but one in the wrong place in
/// `listings/`, which cannot merge.
#[must_use]
pub fn other_file(path: &str) -> Finding {
	if path.starts_with(&format!("{LISTINGS_DIR}/")) && ListingId::from_path(path).is_none() {
		return Finding::new(
			path,
			Verdict::Reject,
			format!("`{LISTINGS_DIR}/` holds only listings, at `{LISTINGS_DIR}/<namespace>/<pack>.toml`"),
		);
	}
	Finding::new(
		path,
		Verdict::Review,
		format!("it is outside `{LISTINGS_DIR}/`, so the maintainer reviews the change"),
	)
}

#[cfg(test)]
mod tests {
	use super::super::listing::tests::{OTHER_KEY, listing_text};
	use super::*;

	const PATH: &str = "listings/acme/acme-ui.toml";

	fn listing() -> Listing {
		Listing::parse(PATH, &listing_text("")).unwrap()
	}

	fn verdicts(change: &ListingChange<'_>, author: Option<&str>) -> Vec<(Verdict, String)> {
		let member = |owner: &str, login: &str| owner == "acme" && login == "acme-member";
		review_change(change, author, &member)
			.into_iter()
			.map(|finding| (finding.verdict, finding.message))
			.collect()
	}

	#[test]
	fn a_new_listing_should_merge_only_from_a_maintainer_who_owns_the_namespace() {
		let mut listing = listing();
		listing.maintainers = vec!["acme".to_owned(), "acme-member".to_owned(), "acme-dev".to_owned()];
		let new = ListingChange {
			path: PATH,
			base: None,
			head: Some(&listing),
		};

		assert_eq!(verdicts(&new, Some("acme")), []);
		assert_eq!(verdicts(&new, Some("acme-member")), []);
		let private_member = verdicts(&new, Some("acme-dev"));
		assert_eq!(private_member.len(), 1, "{private_member:?}");
		assert!(private_member[0].1.contains("nor a public member"));
		let stranger = verdicts(&new, Some("mallory"));
		assert_eq!(stranger.len(), 2, "{stranger:?}");
		assert!(stranger[0].1.contains("is not one of its `maintainers`"));
		assert!(stranger[1].1.contains("nor a public member"));
		assert_eq!(verdicts(&new, None)[0].0, Verdict::Review);
	}

	#[test]
	fn a_new_listing_should_need_a_review_when_its_namespace_is_not_its_owner() {
		let mut squatted = listing();
		squatted.namespace = "microsoft".to_owned();

		let found = verdicts(
			&ListingChange {
				path: PATH,
				base: None,
				head: Some(&squatted),
			},
			Some("acme-dev"),
		);

		assert_eq!(
			found,
			[(
				Verdict::Review,
				"its namespace `microsoft` is not `acme`, the GitHub owner of its source".to_owned()
			)]
		);
	}

	#[test]
	fn an_update_should_merge_only_from_a_base_maintainer_with_the_same_key() {
		let base = listing();
		let mut head = base.clone();
		head.description = "Cards and forms.".to_owned();
		head.maintainers.push("mallory".to_owned());
		let mut rekeyed = base.clone();
		rekeyed.signer = OTHER_KEY.to_owned();
		let change = |head| ListingChange {
			path: PATH,
			base: Some(&base),
			head: Some(head),
		};

		assert_eq!(verdicts(&change(&head), Some("acme-dev")), []);
		assert_eq!(verdicts(&change(&head), Some("Acme-Dev")), []);
		let added_themselves = verdicts(&change(&head), Some("mallory"));
		assert_eq!(added_themselves.len(), 1);
		assert!(
			added_themselves[0]
				.1
				.starts_with("`mallory` changes it but is not one of its maintainers")
		);
		let new_key = verdicts(&change(&rekeyed), Some("acme-dev"));
		assert_eq!(new_key.len(), 1);
		assert!(new_key[0].1.starts_with("it changes `signer`"));
	}

	#[test]
	fn a_removal_should_merge_only_from_a_maintainer() {
		let base = listing();
		let removed = ListingChange {
			path: PATH,
			base: Some(&base),
			head: None,
		};

		assert_eq!(verdicts(&removed, Some("ACME-DEV")), []);
		assert_eq!(verdicts(&removed, Some("mallory"))[0].0, Verdict::Review);
	}

	#[test]
	fn names_should_be_unique_and_not_official() {
		let first = listing();
		let mut second = listing();
		second.namespace = "beta".to_owned();
		let mut official = listing();
		official.namespace = "gamma".to_owned();
		official.name = crate::model::Name::new("ui").unwrap();

		let clash = name_clashes(&second, &[&first, &second, &official], &["ui", "backend"]);
		let taken = name_clashes(&official, &[&first, &second], &["ui", "backend"]);

		assert_eq!(clash.len(), 1);
		assert_eq!(clash[0].path, "listings/beta/acme-ui.toml");
		assert!(
			clash[0]
				.message
				.starts_with("`listings/acme/acme-ui.toml` already lists a pack named `acme-ui`")
		);
		assert_eq!(taken.len(), 1);
		assert!(taken[0].message.contains("the name of an official pack"));
		assert_eq!(name_clashes(&first, &[&first], &[]), []);
	}

	#[test]
	fn a_branch_only_its_author_or_the_directory_controls_should_merge_on_its_own() {
		assert_eq!(review_head("acme-dev/cuilo-directory", Some("acme-dev")), None);
		assert_eq!(review_head("Acme-Dev/my-fork", Some("acme-dev")), None);
		assert_eq!(review_head("TuentyFaiv/cuilo-directory", Some("acme-dev")), None);

		let foreign = review_head("mallory/cuilo-directory", Some("acme-dev")).unwrap();
		assert_eq!(foreign.verdict, Verdict::Review);
		assert_eq!(foreign.path, "mallory/cuilo-directory");
		assert!(
			foreign
				.message
				.starts_with("its branch is in `mallory/cuilo-directory`, which `acme-dev` does not own"),
			"{}",
			foreign.message
		);
		for head in ["", "acme-dev", "acme-dev/", "/cuilo-directory", "acme-dev/a/b"] {
			assert_eq!(
				review_head(head, Some("acme-dev")).map(|finding| finding.verdict),
				Some(Verdict::Review),
				"{head:?}"
			);
		}
		assert_eq!(
			review_head("acme-dev/cuilo-directory", None).map(|finding| finding.verdict),
			Some(Verdict::Review)
		);
	}

	#[test]
	fn other_files_should_need_a_review_and_misplaced_listings_should_be_refused() {
		assert_eq!(other_file("README.md").verdict, Verdict::Review);
		assert_eq!(other_file(".github/workflows/check.yml").verdict, Verdict::Review);
		assert_eq!(other_file("listings/acme.toml").verdict, Verdict::Reject);
		assert_eq!(other_file("listings/acme/ui.json").verdict, Verdict::Reject);
	}
}
