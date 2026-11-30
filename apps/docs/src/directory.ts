import { readFile } from "node:fs/promises";

import type { LoadedDirectory } from "./directory-index";

import snapshot from "./data/directory.json" with { type: "json" };
import { loadDirectory } from "./directory-index";

/** The community directory as this build shows it, read once when the site builds. */
export const DIRECTORY: LoadedDirectory = await loadDirectory({
	env: process.env,
	readFile: (path) => readFile(path, "utf8"),
	snapshot,
});

if (DIRECTORY.reason) {
	process.emitWarning(`the directory shows no community packs: ${DIRECTORY.reason}`, "CuiloDirectory");
}
