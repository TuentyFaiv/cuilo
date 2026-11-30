import { latestVersion } from "@cuilo/sdk";

import type { IndexedPack } from "@cuilo/sdk";
import type { Pack } from "./packs";

/** `entry` from the directory's index as the directory and pack pages show packs, read at `commit`. */
export function communityPack(entry: IndexedPack, commit?: string): Pack {
	const latest = latestVersion(entry);
	return {
		id: entry.id,
		name: entry.name,
		version: latest?.version ?? "",
		description: entry.description,
		translations: entry.translations ?? {},
		kinds: entry.kinds,
		source: entry.source.github ? `gh:${entry.source.github}` : (latest?.source ?? ""),
		license: entry.license,
		permissions: entry.permissions,
		pieces: entry.pieces.map((piece) => ({
			name: piece.name,
			kind: piece.kind,
			description: piece.description ?? null,
			translations: piece.translations ?? {},
			inputs: piece.inputs.map((input) => ({
				name: input.name,
				type: input.type,
				description: input.description ?? null,
				translations: input.translations ?? {},
				default: input.default ?? null,
				derived: input.derived ?? null,
				required: input.required,
				variants: input.variants,
			})),
			variants: piece.variants,
			needs: piece.needs,
			dependencies: piece.dependencies.map((dependency) => ({
				...dependency,
				variants: dependency.variants.length > 0 ? dependency.variants : null,
			})),
			examples: [],
		})),
		tier: entry.tier,
		listing: {
			homepage: entry.homepage ?? undefined,
			maintainers: entry.maintainers,
			signer: entry.signer,
			versions: entry.versions,
			commit,
		},
	};
}
