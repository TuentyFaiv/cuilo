//! The command line: every command, argument and flag.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use cuilo_core::plan::OnConflict;
use cuilo_core::{RelPath, brand};

/// Generate projects and code from versioned, updatable packs, for humans and AI agents.
#[derive(Debug, Parser)]
#[command(name = brand::BINARY_NAME, version, about, long_about = None)]
pub(crate) struct Cli {
	/// Project root; defaults to the current folder.
	#[arg(long, global = true)]
	pub(crate) root: Option<PathBuf>,
	/// Print JSON instead of text.
	#[arg(long, global = true)]
	pub(crate) json: bool,
	/// Never ask questions; fail instead when something is missing.
	#[arg(long, global = true)]
	pub(crate) no_input: bool,
	#[command(subcommand)]
	pub(crate) command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
	/// Generate a piece, e.g. `cuilo add ui/atom Button`.
	Add(AddArgs),
	/// Take over existing code as a piece, so later updates merge into it; existing files are kept.
	Adopt(PieceArgs),
	/// Update everything generated from a pack, merging your edits.
	Update(UpdateArgs),
	/// Remove a generated piece, e.g. `cuilo remove ui/atom Button`: delete its files you have not edited and
	/// take out what it inserted into other files.
	Remove(RemoveArgs),
	/// Show every generated file and whether it is clean, modified or missing.
	Status,
	/// Explain where a line of a generated file comes from, e.g. `cuilo why src/a.ts:12`.
	Why {
		/// `path:line`.
		location: String,
	},
	/// List the transactions that can be undone.
	Log,
	/// Undo the last transaction.
	Undo {
		/// Undo even if its files changed since; those edits are lost.
		#[arg(long)]
		force: bool,
	},
	/// Show the project's detected stack, one fact per line, or as JSON with `--json`.
	Detect,
	/// Let cuilo run this project's own formatters and linters, such as Biome, on generated files.
	Trust {
		/// Stop running them.
		#[arg(long)]
		revoke: bool,
	},
	/// Work with packs.
	#[command(subcommand)]
	Pack(PackCommand),
	/// Print a shell completion script, e.g. `cuilo completions zsh > ~/.zfunc/_cuilo`.
	Completions {
		/// The shell.
		shell: clap_complete::Shell,
	},
	/// Print the man page (roff), for packagers; with `--json`, the commands and flags the docs reference is built from.
	#[command(hide = true)]
	Man,
	/// Upgrade cuilo to the newest release, with the package manager that installed it, if any.
	Upgrade {
		/// Only report whether a newer release exists.
		#[arg(long)]
		check: bool,
		/// Install this version instead of the newest, e.g. `2.0.0`; it may be older. Not for Homebrew.
		#[arg(long, value_name = "VERSION")]
		version: Option<semver::Version>,
		/// Check for a release and record it for later runs; cuilo starts this itself, once a day.
		#[arg(long, hide = true, conflicts_with_all = ["check", "version"])]
		background: bool,
	},
	/// Serve cuilo to AI agents over MCP (stdio).
	Mcp {
		/// Serve only the tools that change nothing: no applying, undoing or verifying, no downloads and no
		/// other programs, such as the project's formatters.
		#[arg(long)]
		read_only: bool,
	},
	/// Serve the engine over stdio JSON-RPC, for the GUI and other tools.
	#[command(hide = true)]
	Rpc,
	/// Check listings and build the index of the community pack directory, in a checkout of its repository; the
	/// directory's CI runs these.
	#[command(subcommand, hide = true)]
	Directory(DirectoryCommand),
}

impl Command {
	/// Whether the command plans changes, the only time a project's tools run.
	pub(crate) fn plans(&self) -> bool {
		matches!(self, Self::Add(_) | Self::Adopt(_) | Self::Update(_))
	}

	/// Whether the command asks with `--require-attestation` that every pack but official ones be attested.
	pub(crate) fn requires_attestation(&self) -> bool {
		match self {
			Self::Add(args) => args.piece.attestation.require_attestation,
			Self::Adopt(args) => args.attestation.require_attestation,
			Self::Update(args) => args.attestation.require_attestation,
			Self::Pack(PackCommand::Add { attestation, .. }) => attestation.require_attestation,
			_ => false,
		}
	}

	/// Whether the command runs the project's checks with `--verify`.
	pub(crate) fn verifies(&self) -> bool {
		match self {
			Self::Add(args) => args.piece.apply.verify,
			Self::Adopt(args) => args.apply.verify,
			Self::Update(args) => args.apply.verify,
			Self::Pack(PackCommand::Capture(args)) => args.apply.verify,
			_ => false,
		}
	}

	/// Whether the command may check for updates and print notices; not when other programs read
	/// its output, nor for `upgrade` itself.
	pub(crate) fn checks_for_updates(&self) -> bool {
		!matches!(
			self,
			Self::Mcp { .. } | Self::Rpc | Self::Completions { .. } | Self::Man | Self::Upgrade { .. } | Self::Directory(_)
		)
	}
}

#[derive(Debug, Subcommand)]
pub(crate) enum PackCommand {
	/// List the packs and their pieces.
	List,
	/// Show a pack's pieces and their inputs.
	Show {
		/// Pack name.
		pack: String,
	},
	/// Load and verify a pack from a source, e.g. `acme/acme-ui` from the community directory, `gh:acme/packs@v1.2.0`,
	/// `./packs/mine` or `registry:https://…/card.json`.
	Add {
		/// The source.
		source: String,
		#[command(flatten)]
		tier: TierArgs,
		#[command(flatten)]
		attestation: AttestationArgs,
	},
	/// Search the community directory's packs by name, description, kind, stack or piece, e.g. `cuilo pack search
	/// svelte card`; without words, list them all.
	Search {
		/// Words that every pack shown matches.
		query: Vec<String>,
		/// Show only packs listed at this tier or above.
		#[arg(long, value_enum, value_name = "TIER")]
		tier: Option<Tier>,
	},
	/// Turn project files into a new piece of a local pack.
	Capture(CaptureArgs),
	/// Turn your edits to a piece's generated files into a patch of the pack's templates, for its maintainers; with
	/// `--pr`, open it as a pull request on the pack's GitHub repository with `gh`, after showing it.
	Propose(ProposeArgs),
	/// Create a pack folder with a sample piece, a README and the GitHub Actions workflow of `cuilo pack ci`.
	New(NewArgs),
	/// Create an ML-DSA-87 key pair to sign packs; the secret key is encrypted with a password, read from
	/// `CUILO_KEY_PASSWORD` without a terminal.
	Keygen(KeygenArgs),
	/// Sign a pack folder in place as `pack.sig`, for loading from a git tag: it signs the pack as a `gh:` or `git:`
	/// source of the tag loads it, which leaves out the entries at its root whose names start with `.` and `dist`.
	Sign(SignArgs),
	/// Check a pack and write a reproducible tarball, its SHA-256 and, with `--sign`, its signature.
	Build(BuildArgs),
	/// Publish a built pack as a GitHub Release of its repository with `gh`, after showing what it will do.
	Publish(PublishArgs),
	/// Add the GitHub Actions workflow that builds, signs, attests and publishes the pack when you push its version
	/// tag, after showing it; it pins this version of cuilo.
	Ci(CiArgs),
}

impl PackCommand {
	/// Whether the command works on a pack folder rather than in a project.
	pub(crate) fn authors(&self) -> bool {
		matches!(
			self,
			Self::New(_) | Self::Keygen(_) | Self::Sign(_) | Self::Build(_) | Self::Publish(_) | Self::Ci(_)
		)
	}
}

#[derive(Debug, Args)]
pub(crate) struct NewArgs {
	/// Pack name: lowercase letters, digits and `-`, e.g. `acme-ui`.
	pub(crate) name: String,
	/// Folder to create; default: the pack name, in the current folder.
	#[arg(long)]
	pub(crate) dir: Option<PathBuf>,
	/// One-line summary for `pack.toml` and the README.
	#[arg(long)]
	pub(crate) description: Option<String>,
	/// SPDX license expression, e.g. `MIT` or `Apache-2.0`; needed with --no-input.
	#[arg(long)]
	pub(crate) license: Option<String>,
	/// What the pack is for; needed with --no-input.
	#[arg(long = "kind", value_enum, value_name = "KIND")]
	pub(crate) kinds: Vec<Kind>,
}

/// What a pack is for, as `kinds` in `pack.toml` lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub(crate) enum Kind {
	/// Components, screens and their styles.
	Ui,
	/// Routes, middleware, errors and database access.
	Backend,
	/// Phone and tablet apps.
	Mobile,
	/// Desktop apps.
	Desktop,
}

#[derive(Debug, Args)]
pub(crate) struct KeygenArgs {
	/// Name of the key files, `<NAME>.key` and `<NAME>.pub`.
	#[arg(long, default_value = "pack")]
	pub(crate) name: String,
	/// Folder for the key files, outside every project and repository; default: `keys` in cuilo's config folder.
	#[arg(long)]
	pub(crate) dir: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub(crate) struct SignArgs {
	/// The pack folder.
	#[arg(default_value = ".")]
	pub(crate) path: PathBuf,
	/// The secret key: a file, or the name of a key `cuilo pack keygen` made.
	#[arg(long, value_name = "KEY", default_value = "pack")]
	pub(crate) key: String,
}

#[derive(Debug, Args)]
pub(crate) struct BuildArgs {
	/// The pack folder.
	#[arg(default_value = ".")]
	pub(crate) path: PathBuf,
	/// Sign with this secret key: a file, or the name of a key `cuilo pack keygen` made.
	#[arg(long, value_name = "KEY")]
	pub(crate) sign: Option<String>,
	/// Folder for the tarball and the files beside it; default: `dist` in the pack folder.
	#[arg(long, value_name = "DIR")]
	pub(crate) out: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub(crate) struct PublishArgs {
	/// The pack folder, in a git repository with a GitHub `origin`.
	#[arg(default_value = ".")]
	pub(crate) path: PathBuf,
	/// Folder `cuilo pack build` wrote to; default: `dist` in the pack folder.
	#[arg(long, value_name = "DIR")]
	pub(crate) out: Option<PathBuf>,
	/// Publish without asking.
	#[arg(short, long)]
	pub(crate) yes: bool,
	/// Also open a pull request that lists the pack in the community directory, from your fork of it, once the
	/// release is published.
	#[arg(long)]
	pub(crate) list: bool,
	/// The key the build is signed with: its key id, a `.pub` file or the name of a key `cuilo pack keygen` made;
	/// default: the key in cuilo's keys folder with the signature's key id.
	#[arg(long, value_name = "KEY")]
	pub(crate) key: Option<String>,
	/// Publish the release of this tag, which exists already at the commit checked out and is the tag of the version
	/// in `pack.toml`, as the workflow of `cuilo pack ci` does; without it, the tag must be new.
	#[arg(long, value_name = "TAG")]
	pub(crate) tag: Option<String>,
}

#[derive(Debug, Args)]
pub(crate) struct CiArgs {
	/// The pack folder; the workflow goes into its git repository's `.github/workflows`.
	#[arg(default_value = ".")]
	pub(crate) path: PathBuf,
	/// Replace the workflow file when it exists.
	#[arg(long)]
	pub(crate) force: bool,
	/// Write it without asking.
	#[arg(short, long)]
	pub(crate) yes: bool,
}

/// The lowest tier a pack from the community directory may have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Tier {
	/// Only packs the directory's maintainer reviewed.
	Reviewed,
	/// Also packs that passed the directory's automatic checks but no one reviewed.
	Signed,
}

impl From<Tier> for cuilo_core::directory::Tier {
	fn from(tier: Tier) -> Self {
		match tier {
			Tier::Reviewed => Self::Reviewed,
			Tier::Signed => Self::Signed,
		}
	}
}

#[derive(Clone, Copy, Debug, Default, Args)]
pub(crate) struct AttestationArgs {
	/// Refuse every pack but official ones unless it comes from a release tarball of a GitHub repository with a GitHub
	/// attestation from that repository, which cuilo checks with `gh attestation verify`; a `gh:` source loads the
	/// release tarball of its tag. A team policy's `packs.attestations` and `signing.attestations` in the user config
	/// require the same.
	#[arg(long)]
	pub(crate) require_attestation: bool,
}

#[derive(Clone, Copy, Debug, Default, Args)]
pub(crate) struct TierArgs {
	/// For a pack from the community directory, the lowest tier to load: `reviewed`, or `signed` to also load packs no
	/// one reviewed. Default: `reviewed`; in a terminal, cuilo asks before loading a Signed pack.
	#[arg(long, value_enum, value_name = "TIER")]
	pub(crate) tier: Option<Tier>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum DirectoryCommand {
	/// Check listings: fetch every version each one points to, verify its signature by the listed key, load it as a
	/// pack, and apply the rules on who may add or change a listing; exits with 3 when one cannot merge.
	Check(DirectoryCheckArgs),
	/// Build `index.json` from every listing and `reviewed.toml`, fetching and verifying each version.
	Index(DirectoryIndexArgs),
}

#[derive(Debug, Args)]
pub(crate) struct DirectoryCheckArgs {
	/// Listing files to check, in the checkout; default: every listing that differs from `--base`, or every listing.
	pub(crate) files: Vec<PathBuf>,
	/// A checkout of the base branch, to check changes against: who may change a listing, and files outside
	/// `listings/`.
	#[arg(long, value_name = "DIR")]
	pub(crate) base: Option<PathBuf>,
	/// The GitHub login that opened the pull request.
	#[arg(long, value_name = "LOGIN")]
	pub(crate) author: Option<String>,
	/// The GitHub repository the pull request's branch is in: it merges on its own only from the directory's
	/// repository or one its author owns.
	#[arg(long, value_name = "OWNER/NAME")]
	pub(crate) head_repo: Option<String>,
}

#[derive(Debug, Args)]
pub(crate) struct DirectoryIndexArgs {
	/// Write the index here instead of to stdout.
	#[arg(long, value_name = "FILE")]
	pub(crate) out: Option<PathBuf>,
	/// The commit of the listings, recorded in the index.
	#[arg(long, value_name = "SHA")]
	pub(crate) commit: Option<String>,
}

#[derive(Debug, Args)]
pub(crate) struct AddArgs {
	#[command(flatten)]
	pub(crate) piece: PieceArgs,
	/// Apply the piece's wiring steps, such as mounting its routes in the app's entry file, as patches in
	/// the plan; the default comes from `wire` in the user config.
	#[arg(long, conflicts_with = "no_wire")]
	pub(crate) wire: bool,
	/// List the wiring steps as next steps instead of applying them, even when the user config sets `wire`.
	#[arg(long)]
	pub(crate) no_wire: bool,
}

impl AddArgs {
	/// Whether to apply wiring steps, given the user config's `wire`.
	pub(crate) fn wire(&self, configured: bool) -> bool {
		(configured || self.wire) && !self.no_wire
	}
}

#[derive(Debug, Args)]
pub(crate) struct PieceArgs {
	/// `pack/piece`, or a piece name found in one loaded pack.
	pub(crate) piece: String,
	/// Value of the piece's `name` input.
	pub(crate) name: Option<String>,
	/// Another input, `key=value`; repeat as needed.
	#[arg(short, long = "input", value_name = "KEY=VALUE")]
	pub(crate) inputs: Vec<String>,
	/// Load the pack from this source first, e.g. `acme/acme-ui` from the community directory.
	#[arg(long, value_name = "SOURCE")]
	pub(crate) from: Option<String>,
	#[command(flatten)]
	pub(crate) tier: TierArgs,
	#[command(flatten)]
	pub(crate) attestation: AttestationArgs,
	/// Use this variant instead of the detected one.
	#[arg(long)]
	pub(crate) variant: Option<String>,
	/// Write into this folder instead of the piece's.
	#[arg(long)]
	pub(crate) target: Option<RelPath>,
	#[command(flatten)]
	pub(crate) apply: ApplyArgs,
}

#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools, reason = "independent command-line flags")]
pub(crate) struct RemoveArgs {
	/// `pack/piece` or a piece name, as for `add`, or an instance id from `cuilo status --json`.
	#[arg(required_unless_present = "pack", conflicts_with = "pack")]
	pub(crate) target: Option<String>,
	/// Value of the piece's `name` input, to pick one of its instances; any case form matches.
	#[arg(requires = "target")]
	pub(crate) name: Option<String>,
	/// Remove every piece generated from this pack.
	#[arg(long, value_name = "PACK")]
	pub(crate) pack: Option<String>,
	/// Also remove the pieces that require these, and the pieces that require those; without it, cuilo refuses to
	/// remove a piece another one requires.
	#[arg(long)]
	pub(crate) with_dependents: bool,
	/// Only show the plan.
	#[arg(long)]
	pub(crate) dry_run: bool,
	/// Apply without asking.
	#[arg(short, long)]
	pub(crate) yes: bool,
	/// Choose hunk by hunk what to keep, like `git add -p`.
	#[arg(long)]
	pub(crate) review: bool,
	/// Show diffs of changed files.
	#[arg(long)]
	pub(crate) diff: bool,
}

#[derive(Debug, Args)]
pub(crate) struct ProposeArgs {
	/// `pack/piece` or a piece name, as for `add`, or an instance id from `cuilo status --json`.
	#[arg(required_unless_present = "pack", conflicts_with = "pack")]
	pub(crate) target: Option<String>,
	/// Value of the piece's `name` input, to pick one of its instances; any case form matches.
	#[arg(requires = "target")]
	pub(crate) name: Option<String>,
	/// Propose the edits to every piece generated from this pack.
	#[arg(long, value_name = "PACK")]
	pub(crate) pack: Option<String>,
	/// Write the patch here instead of to `.cuilo/proposals/`.
	#[arg(long, value_name = "FILE")]
	pub(crate) out: Option<PathBuf>,
	/// Also open a pull request with the edits on the pack's GitHub repository, from your fork, with `gh`; only for
	/// official packs and packs from GitHub, and only for templates its default branch still has as you pinned them.
	#[arg(long)]
	pub(crate) pr: bool,
	/// Open the pull request without asking.
	#[arg(short, long, requires = "pr")]
	pub(crate) yes: bool,
}

impl RemoveArgs {
	/// The flags of the plan's review and apply, which a removal shares with the other plans.
	pub(crate) fn apply(&self) -> ApplyArgs {
		ApplyArgs {
			dry_run: self.dry_run,
			yes: self.yes,
			review: self.review,
			diff: self.diff,
			force: false,
			verify: false,
			install: false,
			no_install: true,
		}
	}
}

#[derive(Debug, Args)]
pub(crate) struct UpdateArgs {
	/// Pack name.
	pub(crate) pack: String,
	/// Load the new version from this source, e.g. `acme/acme-ui` from the community directory.
	#[arg(long, value_name = "SOURCE")]
	pub(crate) from: Option<String>,
	#[command(flatten)]
	pub(crate) tier: TierArgs,
	#[command(flatten)]
	pub(crate) attestation: AttestationArgs,
	/// What to do where your edits and the new version change the same lines.
	#[arg(long, value_enum, default_value_t = Conflicts::Refuse)]
	pub(crate) on_conflict: Conflicts,
	/// Do not run the pack's migrations.
	#[arg(long)]
	pub(crate) no_migrate: bool,
	#[command(flatten)]
	pub(crate) apply: ApplyArgs,
}

#[derive(Debug, Args)]
pub(crate) struct CaptureArgs {
	/// Project files to capture.
	#[arg(required = true)]
	pub(crate) files: Vec<RelPath>,
	/// Name of the new piece.
	#[arg(long)]
	pub(crate) piece: String,
	/// How the name is spelled in the files, e.g. `UserCard`; it becomes the `name` input.
	#[arg(long = "name", value_name = "SPELLING")]
	pub(crate) example: Option<String>,
	/// Folder of the pack to write into.
	#[arg(long, default_value = "packs/local")]
	pub(crate) pack_dir: RelPath,
	/// Pack name when that folder has no pack yet.
	#[arg(long, default_value = "local")]
	pub(crate) pack: String,
	#[command(flatten)]
	pub(crate) apply: ApplyArgs,
}

#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools, reason = "independent command-line flags")]
pub(crate) struct ApplyArgs {
	/// Only show the plan.
	#[arg(long)]
	pub(crate) dry_run: bool,
	/// Apply without asking; with --verify, also run the checks without asking.
	#[arg(short, long)]
	pub(crate) yes: bool,
	/// Choose hunk by hunk what to keep, like `git add -p`.
	#[arg(long)]
	pub(crate) review: bool,
	/// Show diffs of changed files.
	#[arg(long)]
	pub(crate) diff: bool,
	/// Replace existing files that differ.
	#[arg(long)]
	pub(crate) force: bool,
	/// Before applying, run the project's checks on a throwaway copy with the plan applied; apply
	/// only when none fails because of the plan. Code from the pack can run there, so the checks
	/// start only after you see the plan and agree, or with --yes.
	#[arg(long)]
	pub(crate) verify: bool,
	/// After applying, add the packages the plan lists with the project's package manager; only in a
	/// trusted project, since package managers can run the project's own code.
	#[arg(long, conflicts_with = "no_install")]
	pub(crate) install: bool,
	/// Never offer to add the packages the plan lists.
	#[arg(long)]
	pub(crate) no_install: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum Conflicts {
	/// Reject the plan.
	Refuse,
	/// Write Git-style conflict markers.
	Markers,
	/// Keep your lines.
	Ours,
	/// Take the new version's lines.
	Theirs,
}

impl From<Conflicts> for OnConflict {
	fn from(conflicts: Conflicts) -> Self {
		match conflicts {
			Conflicts::Refuse => Self::Refuse,
			Conflicts::Markers => Self::Markers,
			Conflicts::Ours => Self::Ours,
			Conflicts::Theirs => Self::Theirs,
		}
	}
}
