//! Write permissions, paths no pack may touch, and paths every plan flags as risky.

use crate::brand;
use crate::model::{Glob, Permissions, RelPath};
use crate::workspace::{Workspace, WorkspaceError};

const FORBIDDEN: [&str; 3] = [".git/**", concat!(".", crate::brand_name!(), "/**"), brand::LOCK_FILE];

/// Files no pack may write in any folder: the team policy, and the project config whose namespaces policies trust.
const FORBIDDEN_FILES: [&str; 3] = [brand::POLICY_FILE, brand::CONFIG_FILE_JSON, brand::CONFIG_FILE_TOML];

/// The entries at the project root that [`FORBIDDEN`] and [`FORBIDDEN_FILES`] protect.
const PROTECTED: [&str; 6] = [
	".git",
	brand::STATE_DIR,
	brand::LOCK_FILE,
	brand::POLICY_FILE,
	brand::CONFIG_FILE_JSON,
	brand::CONFIG_FILE_TOML,
];

const RISKY: [(&str, &str); 22] = [
	("**/package.json", "package scripts run on install"),
	("**/.npmrc", "changes how packages install"),
	("**/*.config.js", "build config runs as code"),
	("**/*.config.ts", "build config runs as code"),
	("**/*.config.mjs", "build config runs as code"),
	("**/*.config.cjs", "build config runs as code"),
	("**/build.rs", "Cargo build scripts run as code"),
	("**/Cargo.toml", "changes Rust dependencies and build"),
	("**/pyproject.toml", "changes Python dependencies and build"),
	("**/Makefile", "build recipes run as code"),
	("**/Dockerfile", "container build runs as code"),
	(".github/**", "CI workflows run with repository secrets"),
	(".gitlab-ci.yml", "CI pipelines run with repository secrets"),
	(".husky/**", "git hooks run on commit"),
	(".vscode/**", "editor tasks and settings can run code"),
	(".idea/**", "editor settings can run code"),
	(".claude/**", "AI agent configuration"),
	(".cursor/**", "AI agent configuration"),
	(".codex/**", "AI agent configuration"),
	("**/AGENTS.md", "AI agent instructions"),
	("**/CLAUDE.md", "AI agent instructions"),
	("**/.env*", "may hold secrets"),
];

/// Whether no pack may ever write `path`, however its letters are cased.
pub(crate) fn is_forbidden(path: &RelPath) -> bool {
	folds(path).any(|fold| {
		fold.is_none_or(|path| {
			FORBIDDEN_FILES.contains(&path.file_name()) || FORBIDDEN.iter().any(|pattern| matches(pattern, &path))
		})
	})
}

/// Whether `path` is forbidden by name, or is another name the disk gives an entry [`is_forbidden`] protects: its
/// first segment for a root entry, such as `GIT~1` for `.git` on Windows, or, for a file reached without links, the
/// file itself for a protected file at the root or in its folder, such as a hard link.
pub(crate) fn is_forbidden_in(workspace: &Workspace, path: &RelPath) -> Result<bool, WorkspaceError> {
	if is_forbidden(path) {
		return Ok(true);
	}
	let top = path.ancestors().next().unwrap_or_else(|| path.clone());
	for protected in PROTECTED {
		if workspace.same_entry(&top, &RelPath::constant(protected))? {
			return Ok(true);
		}
	}
	let Some(folder) = path.parent() else {
		return Ok(false);
	};
	if !workspace.exists(path)? {
		return Ok(false);
	}
	let at_root = PROTECTED.into_iter().map(RelPath::constant);
	let in_folder = FORBIDDEN_FILES
		.into_iter()
		.map(|name| folder.join(&RelPath::constant(name)));
	for protected in at_root.chain(in_folder) {
		if workspace.same_entry(path, &protected)? {
			return Ok(true);
		}
	}
	Ok(false)
}

/// Why no pack may write `path`, which [`is_forbidden_in`] refuses.
pub(crate) fn forbidden_reason(path: &RelPath) -> &'static str {
	let name = folds(path)
		.flatten()
		.find_map(|path| FORBIDDEN_FILES.into_iter().find(|name| *name == path.file_name()));
	match name {
		Some(brand::POLICY_FILE) => concat!(
			"only people change the team policy; cuilo never lets a pack or patch write `",
			crate::brand_name!(),
			".policy.toml`, whatever it declares"
		),
		Some(brand::CONFIG_FILE_JSON | brand::CONFIG_FILE_TOML) => concat!(
			"only people change the project config, whose namespaces team policies trust; cuilo never lets a pack or patch write `",
			crate::brand_name!(),
			".json` or `",
			crate::brand_name!(),
			".toml`, whatever it declares"
		),
		_ => "cuilo never lets a pack write here",
	}
}

/// Why writing `path` deserves the user's attention, if it does, however its letters are cased.
pub(crate) fn risk(path: &RelPath) -> Option<&'static str> {
	folds(path).flatten().find_map(|path| {
		RISKY
			.iter()
			.find(|(pattern, _)| matches(pattern, &path))
			.map(|(_, reason)| *reason)
	})
}

/// `path` as disks that ignore case may see it: in lower case; upper-cased first, which folds `ſ` to `s` and `ı` to
/// `i` as APFS or NTFS do; and, for a path with other characters, that fold with only the ASCII ones in each name, so a
/// dotted `İ` or a combining mark cannot hide a protected name either. `None` for a lower-case fold that is no valid
/// path; an ASCII fold that is none is left out.
fn folds(path: &RelPath) -> impl Iterator<Item = Option<RelPath>> {
	let text = path.as_str();
	let full = text.to_uppercase().to_lowercase();
	let ascii = (!full.is_ascii())
		.then(|| RelPath::new(&ascii_only(&full)).ok())
		.flatten()
		.map(Some);
	[RelPath::new(&text.to_lowercase()).ok(), RelPath::new(&full).ok()]
		.into_iter()
		.chain(ascii)
}

/// `path` with only the ASCII characters of each name, keeping a name that has none as it is.
fn ascii_only(path: &str) -> String {
	path
		.split('/')
		.map(|name| {
			let ascii: String = name.chars().filter(char::is_ascii).collect();
			if ascii.is_empty() { name.to_owned() } else { ascii }
		})
		.collect::<Vec<_>>()
		.join("/")
}

/// Whether the lower-cased `path` matches `pattern`, compared in lower case too.
fn matches(pattern: &str, path: &RelPath) -> bool {
	Glob::new(&pattern.to_lowercase()).is_ok_and(|glob| glob.matches(path))
}

impl Permissions {
	/// Whether these permissions allow writing `path`.
	#[must_use]
	pub fn allows_write(&self, path: &RelPath) -> bool {
		self.write.iter().any(|glob| glob.matches(path))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn rel(path: &str) -> RelPath {
		RelPath::new(path).unwrap()
	}

	#[test]
	fn git_internals_should_be_forbidden() {
		assert!(is_forbidden(&rel(".git/hooks/pre-commit")));
	}

	#[test]
	fn state_dir_and_lockfile_should_be_forbidden() {
		assert!(is_forbidden(&rel(".cuilo/objects/x")) && is_forbidden(&rel("cuilo.lock")));
	}

	#[test]
	fn the_team_policy_should_be_forbidden_anywhere_and_in_any_case() {
		for path in ["cuilo.policy.toml", "Cuilo.Policy.TOML", "apps/web/cuilo.policy.toml"] {
			assert!(is_forbidden(&rel(path)), "{path}");
			assert!(forbidden_reason(&rel(path)).contains("team policy"), "{path}");
		}
		assert!(!is_forbidden(&rel("cuilo.policy.toml.example")));
		assert_eq!(
			forbidden_reason(&rel("cuilo.lock")),
			"cuilo never lets a pack write here"
		);
	}

	#[test]
	fn the_project_config_should_be_forbidden_anywhere_and_in_any_case() {
		for path in [
			"cuilo.json",
			"cuilo.toml",
			"CUILO.JSON",
			"Cuilo.Toml",
			"apps/web/cuilo.json",
			"packs/mine/pieces/app/files/cuilo.toml",
		] {
			assert!(is_forbidden(&rel(path)), "{path}");
			assert_eq!(
				forbidden_reason(&rel(path)),
				"only people change the project config, whose namespaces team policies trust; cuilo never lets a pack or patch write `cuilo.json` or `cuilo.toml`, whatever it declares",
				"{path}"
			);
		}
		for path in ["cuilo.json.example", "src/cuilo.jsonc", "my-cuilo.json", "cuilo.yaml"] {
			assert!(!is_forbidden(&rel(path)), "{path}");
		}
	}

	#[test]
	fn forbidden_paths_should_stay_forbidden_in_any_case() {
		for path in [".GIT/hooks/pre-commit", ".Git/config", ".CUILO/objects/x", "Cuilo.LOCK"] {
			assert!(is_forbidden(&rel(path)), "{path}");
		}
	}

	#[test]
	fn a_kelvin_sign_should_not_hide_the_lockfile() {
		assert!(is_forbidden(&rel("cuilo.loc\u{212a}")));
	}

	#[test]
	fn unicode_case_aliases_should_not_hide_a_protected_name() {
		const CONFIG: &str = "only people change the project config, whose namespaces team policies trust; cuilo never lets a pack or patch write `cuilo.json` or `cuilo.toml`, whatever it declares";
		for path in [
			"cuilo.j\u{17f}on",
			"CU\u{130}LO.json",
			"cu\u{131}lo.toml",
			"apps/web/cuilo.j\u{17f}on",
			"apps/web/CU\u{130}LO.JSON",
			"cuilo.jso\u{301}n",
		] {
			assert!(is_forbidden(&rel(path)), "{path}");
			assert_eq!(forbidden_reason(&rel(path)), CONFIG, "{path}");
		}
		for path in ["cuilo.pol\u{131}cy.toml", "apps/web/cu\u{130}lo.policy.toml"] {
			assert!(is_forbidden(&rel(path)), "{path}");
			assert!(forbidden_reason(&rel(path)).contains("team policy"), "{path}");
		}
		for path in ["cu\u{131}lo.lock", ".g\u{131}t/config", ".cu\u{130}lo/objects/x"] {
			assert!(is_forbidden(&rel(path)), "{path}");
		}
		for path in [
			"src/caf\u{e9}.ts",
			"src/\u{65e5}\u{672c}/index.ts",
			"src/\u{65e5}\u{672c}.json",
			"docs/cu\u{131}lo-guide.md",
		] {
			assert!(!is_forbidden(&rel(path)), "{path}");
		}
	}

	#[test]
	fn unicode_case_aliases_should_stay_risky() {
		assert!(risk(&rel("apps/web/package.j\u{17f}on")).is_some());
		assert!(risk(&rel(".g\u{131}thub/workflows/ci.yml")).is_some());
	}

	#[test]
	fn protected_entries_should_be_valid_paths() {
		for protected in PROTECTED {
			assert_eq!(RelPath::new(protected).unwrap(), RelPath::constant(protected));
		}
	}

	#[cfg(unix)]
	#[test]
	fn another_name_for_a_protected_entry_should_be_forbidden() {
		let root = tempfile::tempdir().unwrap();
		std::fs::write(root.path().join("cuilo.lock"), "version = 1\n").unwrap();
		std::fs::hard_link(root.path().join("cuilo.lock"), root.path().join("alias.lock")).unwrap();
		std::fs::write(root.path().join("other.lock"), "version = 1\n").unwrap();
		std::fs::write(root.path().join("cuilo.json"), "{}\n").unwrap();
		std::fs::hard_link(root.path().join("cuilo.json"), root.path().join("alias.json")).unwrap();
		let workspace = Workspace::open(root.path()).unwrap();

		assert!(is_forbidden_in(&workspace, &rel("alias.lock")).unwrap());
		assert!(is_forbidden_in(&workspace, &rel("alias.json")).unwrap());
		assert!(!is_forbidden_in(&workspace, &rel("other.lock")).unwrap());
		assert!(!is_forbidden_in(&workspace, &rel("src/a.ts")).unwrap());
	}

	#[cfg(unix)]
	#[test]
	fn another_name_for_a_protected_file_in_any_folder_should_be_forbidden() {
		let root = tempfile::tempdir().unwrap();
		let web = root.path().join("apps/web");
		std::fs::create_dir_all(&web).unwrap();
		std::fs::create_dir_all(root.path().join("src")).unwrap();
		std::fs::write(root.path().join("cuilo.json"), "{}\n").unwrap();
		std::fs::write(web.join("cuilo.json"), "{}\n").unwrap();
		std::fs::write(web.join("cuilo.policy.toml"), "schema_version = 1\n").unwrap();
		std::fs::hard_link(web.join("cuilo.json"), web.join("alias.json")).unwrap();
		std::fs::hard_link(web.join("cuilo.policy.toml"), web.join("rules.toml")).unwrap();
		std::fs::hard_link(root.path().join("cuilo.json"), root.path().join("src/config.json")).unwrap();
		std::fs::write(web.join("other.json"), "{}\n").unwrap();
		let workspace = Workspace::open(root.path()).unwrap();

		assert!(is_forbidden_in(&workspace, &rel("apps/web/alias.json")).unwrap());
		assert!(is_forbidden_in(&workspace, &rel("apps/web/rules.toml")).unwrap());
		assert!(is_forbidden_in(&workspace, &rel("src/config.json")).unwrap());
		assert!(!is_forbidden_in(&workspace, &rel("apps/web/other.json")).unwrap());
		assert!(!is_forbidden_in(&workspace, &rel("apps/web/new.json")).unwrap());
		assert!(!is_forbidden_in(&workspace, &rel("apps/mobile/a.json")).unwrap());
	}

	/// On a disk that ignores case, as APFS and NTFS do by default, `cuilo.jſon` opens `cuilo.json`.
	#[test]
	fn a_case_alias_of_an_existing_config_should_be_forbidden_on_any_disk() {
		let root = tempfile::tempdir().unwrap();
		let web = root.path().join("apps/web");
		std::fs::create_dir_all(&web).unwrap();
		std::fs::write(web.join("cuilo.json"), "{}\n").unwrap();
		let workspace = Workspace::open(root.path()).unwrap();

		assert!(is_forbidden_in(&workspace, &rel("apps/web/cuilo.j\u{17f}on")).unwrap());
		assert!(is_forbidden_in(&workspace, &rel("apps/web/Cuilo.JSON")).unwrap());
	}

	#[test]
	fn nested_package_json_should_be_risky() {
		assert!(risk(&rel("apps/web/package.json")).is_some());
	}

	#[test]
	fn risky_paths_should_stay_risky_in_any_case() {
		for path in [
			".GITHUB/workflows/ci.yml",
			".Husky/pre-commit",
			"src/MAKEFILE",
			"Apps/Web/Package.JSON",
		] {
			assert!(risk(&rel(path)).is_some(), "{path}");
		}
	}

	#[test]
	fn plain_source_file_should_not_be_risky() {
		assert_eq!(risk(&rel("src/components/Card.tsx")), None);
	}

	#[test]
	fn allows_write_should_follow_globs() {
		let permissions = Permissions {
			write: vec![Glob::new("src/**").unwrap()],
			..Permissions::default()
		};

		assert!(permissions.allows_write(&rel("src/a.ts")) && !permissions.allows_write(&rel("lib/a.ts")));
	}
}
