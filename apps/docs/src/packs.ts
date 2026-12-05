import type { LucideName } from "./components/lucide-icons";

import { communityPack } from "./community";
import packs from "./data/packs.json" with { type: "json" };
import { DIRECTORY } from "./directory";
import { stackName, variantName } from "./i18n/ui";
import { addCommand, packAddCommand } from "./pieces";
import { compareStacks, compareVariants } from "./stack-priority";

/** How far a pack is trusted: shipped inside cuilo, reviewed for the directory, or only signed by its author. */
export const TRUSTS = ["builtIn", "reviewed", "signed"] as const;
export type Trust = (typeof TRUSTS)[number];

/** A description in another language, by locale. */
type Translations = Partial<Record<string, { description: string }>>;

/** One input of a piece. */
export interface Input {
	name: string;
	type: string;
	description?: string | null;
	translations: Translations;
	default?: string | number | boolean | null;
	derived?: { from: string; transform: string } | null;
	required: boolean;
	variants: string[];
}

/** One of a pack's pieces, as `src/data/packs.json` or the directory's index describes it. */
export interface Piece {
	name: string;
	kind: string;
	description?: string | null;
	translations: Translations;
	inputs: Input[];
	variants: string[];
	needs: string[];
	dependencies: {
		ecosystem: string;
		name: string;
		version: string;
		dev?: boolean | null;
		variants?: string[] | null;
	}[];
	examples: { variant: string; files: string[] }[];
}

/** What the community directory lists about a pack beyond the pack itself. */
export interface Listing {
	homepage?: string;
	maintainers: string[];
	/** The id of the key that signs every version. */
	signer: string;
	versions: { version: string; source: string; digest: string }[];
	/** The directory commit the site read it at. */
	commit?: string;
}

/** A pack the directory shows: an official one from `src/data/packs.json`, which `cargo xtask docs` generates, or a
 * community one from the directory's index. */
export interface Pack {
	/** The pack name for an official pack, `namespace/name` for a community one; its page is `/directory/<id>/`. */
	id: string;
	name: string;
	version: string;
	description?: string | null;
	translations: Translations;
	kinds: string[];
	source: string;
	license?: string | null;
	permissions: { write?: string[] | null; dependencies: boolean };
	pieces: Piece[];
	tier: Trust;
	listing?: Listing;
}

/** The icon each trust's badge shows. */
export const TRUST_ICONS: Record<Trust, LucideName> = {
	builtIn: "package",
	reviewed: "badge-check",
	signed: "key-round",
};

/** What a pack is for, as the `kinds` of its `pack.toml` say. */
export const KINDS = ["ui", "backend", "mobile", "desktop"] as const;
export type Kind = (typeof KINDS)[number];

/** The official packs, in the order the generator lists them. */
const OFFICIAL: readonly Pack[] = packs.map((pack) => ({ ...pack, id: pack.name, tier: "builtIn" }));

/** The community packs of the directory's index, by id. */
export const COMMUNITY: readonly Pack[] = DIRECTORY.index.packs.map((entry) => communityPack(entry, DIRECTORY.commit));

/** Every pack: the official ones first, then the community's. */
export const PACKS: readonly Pack[] = [...OFFICIAL, ...COMMUNITY];

/** The pack with `id`; fails the build when there is none. */
export function packNamed(id: string): Pack {
	const pack = PACKS.find((candidate) => candidate.id === id);
	if (!pack) {
		throw new Error(`no pack ${id} in src/data/packs.json or the directory index; run cargo xtask docs`);
	}
	return pack;
}

/** A URL- and attribute-safe key for a stack's display name, e.g. `jetpack-compose`. */
export function stackKey(name: string): string {
	return name.toLowerCase().replaceAll(" ", "-");
}

/** Display names of `variants`' stacks in priority order; two variants can share one, such as both SwiftUI variants. */
export function variantStacks(variants: readonly string[]): string[] {
	return [...new Set([...variants].sort(compareVariants).map((variant) => stackName(variant)))];
}

/** The display names of the stacks a piece supports, in priority order. */
export function pieceStacks(piece: Piece): string[] {
	return variantStacks(piece.variants);
}

/** The display names of the stacks any of a pack's pieces supports, in priority order. */
export function packStacks(pack: Pack): string[] {
	return [...new Set(pack.pieces.flatMap(pieceStacks))].sort(compareStacks);
}

/** The kinds a pack declares, in the order the Kind filter lists them. */
export function packKinds(pack: Pack): Kind[] {
	return KINDS.filter((kind) => pack.kinds.includes(kind));
}

/** A pack, piece or input in `src/data/packs.json`, with its description and that description's translations. */
interface Described {
	description?: string | null;
	translations: Partial<Record<string, { description: string }>>;
}

/** The description of `item` in `locale` (`undefined` for English), or its English one when the pack has no translation. */
export function describe(item: Described, locale: string | undefined): string {
	return (locale && item.translations[locale]?.description) || item.description || "";
}

/** The variant of `piece` that comes first in priority, e.g. `svelte` for a ui piece; empty when it has none. */
function leadVariant(piece: Piece): string {
	return [...piece.variants].sort(compareVariants)[0] ?? "";
}

/** Compares two pieces by their lead variants, so pieces for the stacks with first support come first. */
export const comparePieces = (a: Piece, b: Piece): number => compareVariants(leadVariant(a), leadVariant(b));

/** Whether cuilo ships the pack inside its binary. */
export function isBuiltIn(pack: Pack): boolean {
	return pack.source.startsWith("official:");
}

/** A pack's trust: built in for official packs, else the tier the directory lists it at. */
export function packTrust(pack: Pack): Trust {
	return isBuiltIn(pack) ? "builtIn" : pack.tier;
}

/**
 * The piece a pack leads with: its first piece that supports every stack the pack does and needs nothing beyond the
 * stack, such as a database library; else its first piece that supports every stack; else its first piece.
 */
export function leadPiece(pack: Pack): Piece | undefined {
	const stacks = packStacks(pack).length;
	const everyStack = pack.pieces.filter((piece) => pieceStacks(piece).length === stacks);
	return everyStack.find((piece) => piece.needs.length === 0) ?? everyStack[0] ?? pack.pieces[0];
}

/**
 * The command that gets a pack into a project: adding its lead piece for a built-in pack, else `cuilo pack add` with
 * its directory id, and `--tier signed` for a pack no one reviewed.
 */
export function installCommand(pack: Pack): string {
	const piece = leadPiece(pack);
	if (isBuiltIn(pack) && piece) {
		return addCommand(pack.name, piece);
	}
	return packAddCommand(pack.id, pack.tier);
}

/** The files `cuilo add --dry-run` plans for a piece with one variant, as the generator records them. */
interface Example {
	variant: string;
	files: string[];
}

/**
 * The folder an example writes into, e.g. `src/ui/atoms/status-badge/`, with its variant's name: of `examples`, the
 * one whose variant comes first in priority.
 */
export function exampleOutput(examples: readonly Example[]): { folder: string; stack: string } | undefined {
	const [example] = examples
		.filter((candidate) => candidate.files.length > 0)
		.sort((a, b) => compareVariants(a.variant, b.variant));
	if (!example) {
		return;
	}
	const folders = example.files.map((file) => file.split("/").slice(0, -1));
	const [first = []] = folders;
	let depth = 0;
	while (depth < first.length && folders.every((parts) => parts[depth] === first[depth])) {
		depth += 1;
	}
	const common = first.slice(0, depth).join("/");
	return { folder: common ? `${common}/` : "./", stack: variantName(example.variant) };
}
