/** How far the directory vouches for a pack: `signed` passed every automatic check, `reviewed` also a person's review. */
export type Tier = "signed" | "reviewed";

/** What a pack is for. */
export type PackKind = "ui" | "backend" | "mobile" | "desktop";

/** What a piece is for. */
export type PieceKind = "piece" | "preset" | "config";

/** An input's kind. */
export type InputKind = "string" | "bool" | "enum" | "number";

/** A package registry. */
export type Ecosystem = "npm" | "cargo" | "pypi" | "go" | "pub" | "rubygems" | "packagist";

/** A kind of project fact. */
export type Fact =
	| "framework"
	| "language"
	| "runtime"
	| "database"
	| "styling"
	| "package_manager"
	| "testing"
	| "formatter"
	| "import_style";

/** A description and nothing else, as translations carry it. */
export interface Described {
	description: string;
}

/** Descriptions in other languages, by lowercase locale such as `es-mx`. */
export type Translations = Record<string, Described>;

/** Where a listed pack's versions are: a GitHub repository whose version tags have releases, or tarballs. */
export interface ListingSource {
	/** A GitHub repository, `owner/name`. */
	github?: string | null;
	/** With `github`, the pack's folder in the repository, which sets its tags. */
	folder?: string | null;
	/** `https://` tarballs, one per version. */
	tarballs?: string[];
}

/** The key that signs a pack. */
export interface Signer {
	/** The minisign public key, `RW…`. */
	key: string;
	/** Its key id, 16 uppercase hex digits. */
	id: string;
}

/** What a pack may do in a project. */
export interface IndexedPermissions {
	/** Globs of the paths it may write. */
	write: string[];
	/** Whether its pieces may add packages. */
	dependencies: boolean;
}

/** One verified version. */
export interface IndexedVersion {
	/** From its `pack.toml`, e.g. `1.2.0`. */
	version: string;
	/** The `https://` tarball it loads from, with its signature beside it. */
	source: string;
	/** SHA-256 of its files, `sha256:<hex>`, as `cuilo.lock` pins it. */
	digest: string;
}

/** A default derived from another input. */
export interface Derived {
	/** The other input. */
	from: string;
	/** What is done to its value. */
	transform: "plural";
}

/** One input of a piece. */
export interface IndexedInput {
	name: string;
	type: InputKind;
	description?: string | null;
	translations?: Translations;
	/** The value it takes when none is given. */
	default?: string | boolean | number | null;
	derived?: Derived | null;
	/** An enum's choices. */
	choices?: string[];
	/** Whether `cuilo add` needs a value for it. */
	required: boolean;
	/** The variants it applies to; empty for every one. */
	variants: string[];
}

/** A package a piece may add. */
export interface IndexedDependency {
	ecosystem: Ecosystem;
	name: string;
	/** The versions it requires. */
	version: string;
	dev: boolean;
	/** The variants that add it; empty for every one. */
	variants: string[];
}

/** One piece of a pack's newest version. */
export interface IndexedPiece {
	name: string;
	kind: PieceKind;
	description?: string | null;
	translations?: Translations;
	/** Its inputs, `name` first, then by name. */
	inputs: IndexedInput[];
	/** Its variants' names, in the order it declares them. */
	variants: string[];
	/** Project facts beyond the stack that every variant needs. */
	needs: Fact[];
	dependencies: IndexedDependency[];
}

/** One listed pack. */
export interface IndexedPack {
	/** `<namespace>/<name>`, e.g. `acme/acme-ui`. */
	id: string;
	namespace: string;
	name: string;
	tier: Tier;
	description: string;
	translations?: Translations;
	homepage?: string | null;
	/** An SPDX license expression. */
	license: string;
	/** GitHub logins of its maintainers. */
	maintainers: string[];
	source: ListingSource;
	/** The key that signed every version. */
	signer: Signer;
	kinds: PackKind[];
	/** The frameworks, or else languages, the newest version's variants are for. */
	stacks: string[];
	permissions: IndexedPermissions;
	/** Every verified version, newest first. */
	versions: IndexedVersion[];
	/** The newest version's pieces, by name. */
	pieces: IndexedPiece[];
}

/** The community directory's published `index.json`. */
export interface DirectoryIndex {
	/** Format version; `1`. */
	schema_version: number;
	/** The directory repository it was built from, `owner/name`. */
	repository: string;
	/** The commit of the listings it was built from, if known. */
	commit?: string | null;
	/** Every listed pack with at least one verified version, by id. */
	packs: IndexedPack[];
}

/** A pack's listing in the directory, `listings/<namespace>/<name>.toml`, once parsed from TOML. */
export interface Listing {
	schema_version: number;
	namespace: string;
	name: string;
	description: string;
	homepage?: string | null;
	license: string;
	maintainers: string[];
	/** The minisign public key that signs every version. */
	signer: string;
	source: ListingSource;
}
