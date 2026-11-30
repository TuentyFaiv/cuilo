import type { DirectoryIndex, IndexedPack, IndexedVersion, Tier } from "./types.js";

import { parseVersion } from "../semver.js";
import { words } from "../text.js";

/** Which packs a directory lookup returns. */
export interface TierOptions {
	/** The lowest tier to include: `reviewed`, the default, or `signed` to also include packs no one reviewed. */
	tier?: Tier;
}

/** Which packs `searchPacks` returns. */
export interface SearchOptions {
	/** Only packs at this tier or above; every tier by default, as `cuilo pack search` lists them. */
	tier?: Tier;
}

const RANK: Readonly<Record<Tier, number>> = { signed: 0, reviewed: 1 };
const LABELS: Readonly<Record<Tier, string>> = { signed: "Signed, not reviewed", reviewed: "Reviewed" };

/** Whether a pack at `tier` is at `lowest` or above. */
export function meetsTier(tier: Tier, lowest: Tier = "reviewed"): boolean {
	return RANK[tier] >= RANK[lowest];
}

/** How the directory names `tier`, e.g. `Signed, not reviewed`. */
export function tierLabel(tier: Tier): string {
	return LABELS[tier];
}

/** The packs of `packs` at `tier` or above, Reviewed by default. */
export function filterByTier(packs: readonly IndexedPack[], options: TierOptions = {}): IndexedPack[] {
	return packs.filter((pack) => meetsTier(pack.tier, options.tier));
}

/** The words `cuilo pack search` looks in: id, description, kinds, stacks and piece names, lowercased. */
function searchText(pack: IndexedPack): string {
	return [pack.id, pack.description, ...pack.kinds, ...pack.stacks, ...pack.pieces.map((piece) => piece.name)]
		.join(" ")
		.toLowerCase();
}

/**
 * The packs whose id, description, kinds, stacks or piece names hold every word of `query`, ignoring case, as
 * `cuilo pack search` finds them; every pack for an empty query. Every tier, unless `tier` names the lowest; show
 * each pack's with `tierLabel(pack.tier)`.
 */
export function searchPacks(index: DirectoryIndex, query: string, options: SearchOptions = {}): IndexedPack[] {
	const wanted = words(query).map((word) => word.toLowerCase());
	const packs = options.tier === undefined ? index.packs : filterByTier(index.packs, options);
	return packs.filter((pack) => {
		const text = searchText(pack);
		return wanted.every((word) => text.includes(word));
	});
}

/** The pack listed as `id`, e.g. `acme/acme-ui`, when it is at `tier` or above, Reviewed by default. */
export function getPack(index: DirectoryIndex, id: string, options: TierOptions = {}): IndexedPack | undefined {
	const pack = index.packs.find((listed) => listed.id === id);
	return pack && meetsTier(pack.tier, options.tier) ? pack : undefined;
}

/** The pack listed with the pack name `name`, which is unique in the directory, at `tier` or above. */
export function getPackByName(index: DirectoryIndex, name: string, options: TierOptions = {}): IndexedPack | undefined {
	const pack = index.packs.find((listed) => listed.name === name);
	return pack && meetsTier(pack.tier, options.tier) ? pack : undefined;
}

/** The version `cuilo pack add` loads by default: the newest that is not a pre-release, else the newest. */
export function latestVersion(pack: IndexedPack): IndexedVersion | undefined {
	const release = pack.versions.find((listed) => parseVersion(listed.version)?.pre.length === 0);
	return release ?? pack.versions[0];
}

/** The command that loads `pack` from the directory, with `--tier signed` for a pack no one reviewed. */
export function packAddCommand(pack: IndexedPack): string {
	return pack.tier === "reviewed" ? `cuilo pack add ${pack.id}` : `cuilo pack add ${pack.id} --tier signed`;
}
