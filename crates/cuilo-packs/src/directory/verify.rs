//! Fetching the versions a listing points to and verifying each against the listing: signed by its key and no other,
//! with its name and license.

use cuilo_core::Pack;
use cuilo_core::directory::{Listing, MAX_VERSIONS};
use cuilo_core::workspace::SigningConfig;
use semver::Version;

use crate::{Resolver, SourceError, Trust};

/// A version that verified, with the tarball it loaded from.
#[derive(Clone, Debug)]
pub struct Verified {
	/// The pack, signed by the listing's key.
	pub pack: Pack,
	/// The `https://` tarball.
	pub source: String,
}

/// A version that did not verify.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
	/// The tarball.
	pub source: String,
	/// Why.
	pub reason: String,
	/// Whether it may load later: the host failed or could not be reached, rather than answering that it is not
	/// there.
	pub transient: bool,
	/// Whether the host answered that it is not there, as for a tag without the release `cuilo pack publish` creates.
	pub missing: bool,
}

/// The start of the tags `cuilo pack publish` creates for `listing`'s pack in its GitHub repository: `v` at the top,
/// `<member>/v` for a pack in `packs/<member>`, and `<name>/v` in any other folder.
#[must_use]
pub fn tag_prefix(listing: &Listing) -> String {
	match listing.source.folder.as_deref() {
		None => "v".to_owned(),
		Some(folder) => match folder.strip_prefix("packs/").filter(|member| !member.contains('/')) {
			Some(member) => format!("{member}/v"),
			None => format!("{}/v", listing.name),
		},
	}
}

/// The tarball `cuilo pack publish` uploads to the release `tag` of `repository` for version `version` of `name`.
#[must_use]
pub fn release_url(repository: &str, tag: &str, name: &str, version: &Version) -> String {
	format!("https://github.com/{repository}/releases/download/{tag}/{name}-{version}.tar.gz")
}

/// Fetches every version `listing` points to, with `resolver`'s downloads and credentials: each tarball it lists, or
/// the release tarball of each version tag of its repository, newest first and at most [`MAX_VERSIONS`]. A version
/// verifies when the listing's key, and only it, signed it, and it has the listing's name and license and, from a
/// tag, the tag's version. Fails only when the repository's tags cannot be listed.
pub fn verify_listing(resolver: &Resolver, listing: &Listing) -> Result<(Vec<Verified>, Vec<Skipped>), SourceError> {
	let trust = Trust::new(&SigningConfig::default())?
		.listed(listing.name.as_str(), &listing.signer)?
		.requiring();
	let loader = resolver.clone().cache(None).trust(trust);
	let candidates: Vec<(String, Option<Version>)> = match &listing.source.github {
		Some(repository) => {
			let (owner, repo) = repository.split_once('/').unwrap_or((repository, ""));
			let prefix = tag_prefix(listing);
			let mut tagged: Vec<(Version, String)> = resolver
				.github_tags(owner, repo)?
				.into_iter()
				.filter_map(|tag| {
					let version = Version::parse(tag.strip_prefix(&prefix)?).ok()?;
					Some((version, tag))
				})
				.collect();
			tagged.sort_by(|a, b| b.0.cmp(&a.0));
			tagged.dedup_by(|a, b| a.0 == b.0);
			tagged.truncate(MAX_VERSIONS);
			tagged
				.into_iter()
				.map(|(version, tag)| {
					(
						release_url(repository, &tag, listing.name.as_str(), &version),
						Some(version),
					)
				})
				.collect()
		}
		None => listing.source.tarballs.iter().map(|url| (url.clone(), None)).collect(),
	};
	let mut verified: Vec<Verified> = Vec::new();
	let mut skipped = Vec::new();
	for (source, tagged) in candidates {
		let skip = |reason: String, transient: bool, missing: bool| Skipped {
			source: source.clone(),
			reason,
			transient,
			missing,
		};
		let pack = match loader.resolve(&source, None) {
			Ok(pack) => pack,
			Err(SourceError::Fetch(error)) => {
				let status = status(&error.reason);
				skipped.push(skip(
					error.to_string(),
					status.is_none_or(|status| status >= 500 || status == 429),
					status == Some(404),
				));
				continue;
			}
			Err(error) => {
				skipped.push(skip(error.to_string(), false, false));
				continue;
			}
		};
		let manifest = pack.manifest();
		let problem = if manifest.name != listing.name {
			Some(format!("it is pack `{}`, not `{}`", manifest.name, listing.name))
		} else if pack.signer() != Some(listing.signer.as_str()) {
			Some("it is not signed by the listing's `signer`".to_owned())
		} else if manifest.license.as_deref().map(str::trim) != Some(listing.license.as_str()) {
			Some(format!(
				"its `pack.toml` has the license `{}`, but the listing says `{}`",
				manifest.license.as_deref().unwrap_or("none").escape_debug(),
				listing.license
			))
		} else if let Some(tagged) = tagged.as_ref().filter(|tagged| **tagged != manifest.version) {
			Some(format!(
				"its tag names version {tagged}, but its `pack.toml` says {}",
				manifest.version
			))
		} else {
			verified
				.iter()
				.find(|other| other.pack.manifest().version == manifest.version)
				.map(|other| format!("it holds version {}, as `{}` does", manifest.version, other.source))
		};
		match problem {
			Some(reason) => skipped.push(skip(reason, false, false)),
			None => verified.push(Verified { pack, source }),
		}
	}
	Ok((verified, skipped))
}

/// The HTTP status a download error reports, e.g. `404` in `the server answered HTTP 404; if the source is private…`.
fn status(reason: &str) -> Option<u16> {
	let rest = reason.strip_prefix("the server answered HTTP ")?;
	rest.get(..3)?.parse().ok()
}
