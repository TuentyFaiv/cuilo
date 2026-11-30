//! Where a pack comes from, written as one string such as `gh:acme/packs@v1.2.0`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

const OFFICIAL: &str = "official:";
const GITHUB: &str = "gh:";
const GIT: &str = "git:";
const SSH: &str = "ssh://";
const REGISTRY: &str = "registry:";
const PATH: &str = "path:";

/// A pack source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackSpec {
	/// A pack built into cuilo, e.g. `ui` or `official:ui`.
	Official(String),
	/// A folder on this machine, e.g. `./packs/mine` or `path:/opt/packs/mine`.
	Path(PathBuf),
	/// A GitHub repository at a tag or commit, e.g. `gh:acme/packs@v1.2.0`, optionally a folder inside it.
	GitHub {
		/// Owner or organization.
		owner: String,
		/// Repository.
		repo: String,
		/// Folder inside the repository, if the pack is not at its root.
		dir: Option<String>,
		/// Tag or commit.
		reference: String,
	},
	/// A `.tar.gz` archive served over HTTPS.
	Tarball(String),
	/// Any git repository over SSH at a tag or commit, fetched with the user's git, e.g.
	/// `git:git@github.com:acme/packs.git@v1.2.0`; `//folder` after the URL picks a folder inside it.
	Git {
		/// `ssh://` or `user@host:path` URL.
		url: String,
		/// Folder inside the repository, if the pack is not at its root.
		dir: Option<String>,
		/// Tag or commit.
		reference: String,
	},
	/// An item in the `registry-item.json` format: its HTTPS URL, or `@namespace/name` from the
	/// project's `registry.namespaces`, e.g. `registry:@acme/card`.
	Registry(String),
	/// A pack in a namespace configured in the project, e.g. `@acme/ui`, or `@acme/ui@v1.2.0` at one tag of a
	/// namespace that lists a repository's tags.
	Alias {
		/// Namespace with its `@`.
		namespace: String,
		/// Pack name inside the namespace.
		pack: String,
		/// Tag or commit, for a namespace that lists tags.
		reference: Option<String>,
	},
}

/// What a namespace in the project's `sources` points to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Namespace {
	/// One version of each pack in it: a folder, a tarball, or a repository at one tag or commit.
	Fixed(PackSpec),
	/// A `gh:` or `git:` repository written with `@*`, e.g. `gh:acme/packs@*`, whose version tags each hold a
	/// version; the spec's own reference is a placeholder.
	Tagged(PackSpec),
}

/// The reference a namespace written with `@*` stands for in its placeholder spec.
const ANY_TAG: &str = "*";

impl Namespace {
	/// The namespace that the project config's `target` describes.
	pub(crate) fn parse(target: &str) -> Result<Self, SpecError> {
		let Some(repository) = target.strip_suffix(&format!("@{ANY_TAG}")) else {
			return target.parse().map(Self::Fixed);
		};
		let error = |reason| SpecError {
			text: target.to_owned(),
			reason,
		};
		match format!("{repository}@0").parse::<PackSpec>() {
			Ok(spec @ (PackSpec::GitHub { .. } | PackSpec::Git { .. })) => Ok(Self::Tagged(spec)),
			_ => Err(error(
				"`@*` lists the tags of a `gh:` or `git:` repository, e.g. `gh:acme/packs@*`",
			)),
		}
	}

	/// The repository of a tagged namespace at `reference`.
	pub(crate) fn at(&self, reference: &str) -> PackSpec {
		let mut spec = match self {
			Self::Fixed(spec) | Self::Tagged(spec) => spec.clone(),
		};
		if let PackSpec::GitHub { reference: at, .. } | PackSpec::Git { reference: at, .. } = &mut spec {
			reference.clone_into(at);
		}
		spec
	}
}

impl fmt::Display for Namespace {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Fixed(spec) => write!(f, "{spec}"),
			Self::Tagged(_) => {
				let text = self.at(ANY_TAG).to_string();
				f.write_str(&text)
			}
		}
	}
}

/// Why a source string was rejected.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("invalid pack source `{text}`: {reason}")]
pub struct SpecError {
	text: String,
	reason: &'static str,
}

impl FromStr for PackSpec {
	type Err = SpecError;

	fn from_str(text: &str) -> Result<Self, Self::Err> {
		let error = |reason| SpecError {
			text: text.to_owned(),
			reason,
		};
		if text.is_empty() || text.len() > 512 || text.chars().any(char::is_control) {
			return Err(error("must be 1 to 512 printable characters"));
		}
		if let Some(name) = text.strip_prefix(OFFICIAL) {
			return official(name).ok_or_else(|| error("official packs have plain lowercase names"));
		}
		if let Some(path) = text.strip_prefix(PATH) {
			return Ok(Self::Path(PathBuf::from(path)));
		}
		if ["./", "../", "/", ".\\", "..\\"]
			.iter()
			.any(|start| text.starts_with(start))
			|| Path::new(text).is_absolute()
		{
			return Ok(Self::Path(PathBuf::from(text)));
		}
		if let Some(rest) = text.strip_prefix(GITHUB) {
			return github(rest).ok_or_else(|| error("expected `gh:owner/repo[/folder]@tag`"));
		}
		if let Some(item) = text.strip_prefix(REGISTRY) {
			return registry(item).ok_or_else(|| error("expected `registry:https://….json` or `registry:@namespace/name`"));
		}
		if let Some(rest) = text.strip_prefix(GIT) {
			if rest.starts_with("https://") || rest.starts_with("http://") {
				return Err(error("`git:` sources use SSH; for HTTPS use `gh:` or a tarball URL"));
			}
			return git(rest).ok_or_else(|| error("expected `git:<ssh:// or user@host:path URL>[//folder]@tag`"));
		}
		if text.starts_with("https://") {
			let path = text.split(['?', '#']).next().unwrap_or(text).to_ascii_lowercase();
			return if [".tar.gz", ".tgz"].iter().any(|suffix| path.ends_with(suffix)) {
				Ok(Self::Tarball(text.to_owned()))
			} else {
				Err(error("tarball URLs must end in `.tar.gz` or `.tgz`"))
			};
		}
		if text.starts_with("http://") {
			return Err(error("packs are only downloaded over HTTPS"));
		}
		if let Some(rest) = text.strip_prefix('@') {
			let (namespace, pack) = rest
				.split_once('/')
				.ok_or_else(|| error("expected `@namespace/pack`"))?;
			let (pack, reference) = match pack.split_once('@') {
				Some((pack, reference)) if is_reference(reference) => (pack, Some(reference.to_owned())),
				Some(_) => return Err(error("expected `@namespace/pack@tag`")),
				None => (pack, None),
			};
			return if is_name(namespace) && is_name(pack) {
				Ok(Self::Alias {
					namespace: format!("@{namespace}"),
					pack: pack.to_owned(),
					reference,
				})
			} else {
				Err(error("namespaces and packs have plain lowercase names"))
			};
		}
		official(text).ok_or_else(|| error("not an official pack name, path, `gh:`, `https://` or `@namespace/` source"))
	}
}

impl fmt::Display for PackSpec {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Official(name) => write!(f, "{OFFICIAL}{name}"),
			Self::Path(path) => write!(f, "{PATH}{}", path.display()),
			Self::GitHub {
				owner,
				repo,
				dir,
				reference,
			} => {
				write!(f, "{GITHUB}{owner}/{repo}")?;
				if let Some(dir) = dir {
					write!(f, "/{dir}")?;
				}
				write!(f, "@{reference}")
			}
			Self::Tarball(url) => f.write_str(url),
			Self::Registry(item) => write!(f, "{REGISTRY}{item}"),
			Self::Git { url, dir, reference } => {
				write!(f, "{GIT}{url}")?;
				if let Some(dir) = dir {
					write!(f, "//{dir}")?;
				}
				write!(f, "@{reference}")
			}
			Self::Alias {
				namespace,
				pack,
				reference,
			} => {
				write!(f, "{namespace}/{pack}")?;
				if let Some(reference) = reference {
					write!(f, "@{reference}")?;
				}
				Ok(())
			}
		}
	}
}

impl PackSpec {
	/// The HTTPS archive to download, for remote sources.
	#[must_use]
	pub fn archive_url(&self) -> Option<String> {
		match self {
			Self::GitHub {
				owner, repo, reference, ..
			} => Some(format!("https://codeload.github.com/{owner}/{repo}/tar.gz/{reference}")),
			Self::Tarball(url) => Some(url.clone()),
			Self::Official(_) | Self::Path(_) | Self::Git { .. } | Self::Registry(_) | Self::Alias { .. } => None,
		}
	}
}

/// The API archive of a GitHub source, which accepts a token; the plain archive does not.
#[must_use]
pub(crate) fn github_api_url(spec: &PackSpec) -> Option<String> {
	match spec {
		PackSpec::GitHub {
			owner, repo, reference, ..
		} => Some(format!(
			"https://api.github.com/repos/{owner}/{repo}/tarball/{reference}"
		)),
		_ => None,
	}
}

fn official(name: &str) -> Option<PackSpec> {
	is_name(name).then(|| PackSpec::Official(name.to_owned()))
}

fn github(rest: &str) -> Option<PackSpec> {
	let (path, reference) = rest.rsplit_once('@')?;
	let mut parts = path.splitn(3, '/');
	let owner = parts.next()?;
	let repo = parts.next()?;
	let dir = parts.next().map(|dir| dir.trim_end_matches('/').to_owned());
	let valid_part = |part: &str| {
		!part.is_empty()
			&& part.len() <= 100
			&& !part.starts_with('.')
			&& part
				.chars()
				.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
	};
	let valid_dir = dir.as_deref().is_none_or(|dir| dir.split('/').all(valid_part));
	(valid_part(owner) && valid_part(repo) && valid_dir && is_reference(reference)).then(|| PackSpec::GitHub {
		owner: owner.to_owned(),
		repo: repo.to_owned(),
		dir,
		reference: reference.to_owned(),
	})
}

fn git(rest: &str) -> Option<PackSpec> {
	let (location, reference) = rest.rsplit_once('@')?;
	let scheme = if location.starts_with(SSH) { SSH.len() } else { 0 };
	if scheme == 0 && location.contains("://") {
		return None;
	}
	let (url, dir) = match location[scheme..].find("//") {
		Some(at) => (&location[..scheme + at], Some(&location[scheme + at + 2..])),
		None => (location, None),
	};
	let scp_like = scheme == 0 && url.split_once(':').is_some_and(|(host, _)| !host.contains('/'));
	let valid_url = (scheme > 0 || scp_like)
		&& !url.starts_with('-')
		&& !url.contains("::")
		&& url.len() > scheme
		&& url
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | ':' | '/' | '@' | '%' | '+'));
	let valid_dir = dir.is_none_or(|dir| {
		!dir.is_empty()
			&& dir.split('/').all(|part| {
				!part.is_empty()
					&& !part.starts_with('.')
					&& part
						.chars()
						.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
			})
	});
	(valid_url && valid_dir && is_reference(reference)).then(|| PackSpec::Git {
		url: url.to_owned(),
		dir: dir.map(str::to_owned),
		reference: reference.to_owned(),
	})
}

fn registry(item: &str) -> Option<PackSpec> {
	let valid = if let Some(url) = item.strip_prefix("https://") {
		let path = url.split(['?', '#']).next().unwrap_or(url);
		path.to_ascii_lowercase().ends_with(".json") && !item.chars().any(char::is_whitespace)
	} else {
		item
			.strip_prefix('@')
			.and_then(|rest| rest.split_once('/'))
			.is_some_and(|(namespace, name)| is_name(namespace) && is_name(name))
	};
	valid.then(|| PackSpec::Registry(item.to_owned()))
}

/// Whether `reference` is a tag or commit a source can name: no leading `-` or `.`, no `..`, and only ASCII letters,
/// digits, `-`, `_`, `.` and `/`.
pub(crate) fn is_reference(reference: &str) -> bool {
	!reference.is_empty()
		&& reference.len() <= 128
		&& !reference.starts_with(['-', '.'])
		&& !reference.contains("..")
		&& reference
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
}

fn is_name(text: &str) -> bool {
	(1..=64).contains(&text.len())
		&& text.starts_with(|c: char| c.is_ascii_lowercase())
		&& text
			.chars()
			.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
pub(crate) mod tests {
	use super::*;

	fn spec(text: &str) -> PackSpec {
		text.parse().unwrap()
	}

	#[test]
	fn parse_should_read_every_kind_of_source() {
		assert_eq!(spec("ui"), PackSpec::Official("ui".to_owned()));
		assert_eq!(spec("./packs/mine"), PackSpec::Path(PathBuf::from("./packs/mine")));
		assert_eq!(
			spec("..\\packs\\mine"),
			PackSpec::Path(PathBuf::from("..\\packs\\mine"))
		);
		let absolute = std::env::temp_dir().join("packs").join("mine");
		assert_eq!(
			spec(&absolute.to_string_lossy()),
			PackSpec::Path(absolute.clone()),
			"{}",
			absolute.display()
		);
		assert_eq!(
			spec("gh:acme/packs/ui@v1.2.0"),
			PackSpec::GitHub {
				owner: "acme".to_owned(),
				repo: "packs".to_owned(),
				dir: Some("ui".to_owned()),
				reference: "v1.2.0".to_owned(),
			}
		);
		assert_eq!(
			spec("@acme/ui"),
			PackSpec::Alias {
				namespace: "@acme".to_owned(),
				pack: "ui".to_owned(),
				reference: None,
			}
		);
		assert_eq!(
			spec("@acme/ui@v1.2.0"),
			PackSpec::Alias {
				namespace: "@acme".to_owned(),
				pack: "ui".to_owned(),
				reference: Some("v1.2.0".to_owned()),
			}
		);
		assert!(matches!(
			spec("https://example.com/ui-1.0.0.tar.gz"),
			PackSpec::Tarball(_)
		));
	}

	#[test]
	fn display_should_round_trip() {
		for text in [
			"official:ui",
			"path:./packs/mine",
			"gh:acme/packs/ui@v1.2.0",
			"@acme/ui",
			"@acme/ui@ui/v1.2.0",
			"git:git@github.com:acme/packs.git@v1.2.0",
			"git:git@gitlab.com:acme/packs.git//packs/ui@v2",
			"registry:@acme/card",
			"registry:https://acme.dev/r/card.json",
		] {
			assert_eq!(spec(text).to_string(), text);
		}
	}

	#[test]
	fn parse_should_reject_unpinned_and_insecure_sources() {
		for text in [
			"gh:acme/packs",
			"http://example.com/x.tar.gz",
			"https://example.com/pack",
			"gh:acme/packs@--upload-pack",
			"git:-oProxyCommand=x:y@v1",
			"git:ext::sh -c touch@v1",
			"git:file:///tmp/repo@v1",
			"git:/tmp/repo@v1",
			"git:http://example.com/repo.git@v1",
			"git:https://gitlab.com/acme/packs.git@v1",
			"registry:http://acme.dev/r/card.json",
			"registry:https://acme.dev/r/card",
			"registry:../card",
			"registry:card",
			"git:git@github.com:acme/packs.git",
			"@acme/ui@--upload-pack",
			"gh:acme/packs@*",
		] {
			assert!(text.parse::<PackSpec>().is_err(), "{text}");
		}
	}

	#[test]
	fn namespace_should_list_tags_only_of_repositories_written_with_a_star() {
		let tagged = Namespace::parse("gh:acme/packs@*").unwrap();
		let git = Namespace::parse("git:git@gitlab.com:acme/packs.git//packs@*").unwrap();

		assert!(matches!(
			Namespace::parse("gh:acme/packs@v1.2.0"),
			Ok(Namespace::Fixed(_))
		));
		assert_eq!(tagged.at("v1.3.0").to_string(), "gh:acme/packs@v1.3.0");
		assert_eq!(tagged.to_string(), "gh:acme/packs@*");
		assert_eq!(
			git.at("v2.0.0").to_string(),
			"git:git@gitlab.com:acme/packs.git//packs@v2.0.0"
		);
		for text in ["./vendor@*", "https://example.com/x.tar.gz@*", "gh:acme@*"] {
			assert!(Namespace::parse(text).is_err(), "{text}");
		}
	}

	#[test]
	fn github_should_download_the_tag_archive() {
		assert_eq!(
			spec("gh:acme/packs@v1.2.0").archive_url().unwrap(),
			"https://codeload.github.com/acme/packs/tar.gz/v1.2.0"
		);
	}

	/// The cases `@cuilo/sdk`'s tests share with cuilo's, from `npm/sdk/tests/fixtures/rust-cases.json`.
	pub(crate) fn shared_cases() -> serde_json::Value {
		serde_json::from_str(include_str!("../../../npm/sdk/tests/fixtures/rust-cases.json")).unwrap()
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

	/// The source a shared case describes as `spec`, written as the SDK's `PackSpec`.
	fn described(spec: &serde_json::Value) -> PackSpec {
		let field = |name: &str| spec[name].as_str().map(str::to_owned);
		let text = |name: &str| field(name).unwrap_or_else(|| panic!("{spec} has no `{name}`"));
		match spec["kind"].as_str().unwrap() {
			"official" => PackSpec::Official(text("name")),
			"path" => PackSpec::Path(PathBuf::from(text("path"))),
			"github" => PackSpec::GitHub {
				owner: text("owner"),
				repo: text("repo"),
				dir: field("dir"),
				reference: text("reference"),
			},
			"tarball" => PackSpec::Tarball(text("url")),
			"git" => PackSpec::Git {
				url: text("url"),
				dir: field("dir"),
				reference: text("reference"),
			},
			"registry" => PackSpec::Registry(text("item")),
			"alias" => PackSpec::Alias {
				namespace: text("namespace"),
				pack: text("pack"),
				reference: field("reference"),
			},
			other => panic!("a shared case has the unknown kind `{other}`"),
		}
	}

	#[test]
	fn the_source_cases_shared_with_the_sdk_should_hold() {
		let cases = shared_cases();

		for case in cases["parse"]["cases"].as_array().unwrap() {
			let source = case["source"].as_str().unwrap();
			assert_eq!(spec(source), described(&case["spec"]), "{source}");
		}
		for source in strings(&cases["roundTrip"]["sources"]) {
			assert_eq!(spec(source).to_string(), source);
		}
		for source in strings(&cases["invalid"]["sources"]) {
			assert!(source.parse::<PackSpec>().is_err(), "{source}");
		}
		for case in cases["archive"]["cases"].as_array().unwrap() {
			let source = case["source"].as_str().unwrap();
			assert_eq!(spec(source).archive_url().as_deref(), case["url"].as_str(), "{source}");
		}
		let namespaces = &cases["namespaces"];
		for target in strings(&namespaces["fixed"]) {
			assert!(matches!(Namespace::parse(target), Ok(Namespace::Fixed(_))), "{target}");
		}
		for case in namespaces["tagged"].as_array().unwrap() {
			let target = case["target"].as_str().unwrap();
			let tagged = Namespace::parse(target).unwrap();
			assert!(matches!(tagged, Namespace::Tagged(_)), "{target}");
			assert_eq!(
				Some(tagged.at(case["at"].as_str().unwrap()).to_string().as_str()),
				case["source"].as_str(),
				"{target}"
			);
			assert_eq!(Some(tagged.to_string().as_str()), case["written"].as_str(), "{target}");
		}
		for target in strings(&namespaces["invalid"]) {
			assert!(Namespace::parse(target).is_err(), "{target}");
		}
	}

	#[test]
	fn git_should_split_the_url_folder_and_reference() {
		assert_eq!(
			spec("git:ssh://git@example.com:2222/acme/packs.git//ui@abc123"),
			PackSpec::Git {
				url: "ssh://git@example.com:2222/acme/packs.git".to_owned(),
				dir: Some("ui".to_owned()),
				reference: "abc123".to_owned(),
			}
		);
	}
}
