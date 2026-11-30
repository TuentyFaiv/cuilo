/** The example in an input's description, e.g. `blog-post` in "Singular name, e.g. `blog-post`." */
const EXAMPLE = /e\.g\. `([^`]+)`/;
/** One word that no shell splits, expands or runs: letters, digits, `.`, `_` and `-`, after a letter or digit. */
const SHELL_WORD = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;

/** The parts of a piece in `src/data/packs.json` that its command needs. */
interface PieceInputs {
	name: string;
	inputs: { name: string; description?: string | null }[];
}

/** Whether `text` can go into a copyable command as it is. */
export const isShellWord = (text: string): boolean => SHELL_WORD.test(text);

/**
 * `id`, as many shell words joined by `/` as `parts` says, for a copyable command; fails the build for anything
 * else, so pack data can never put more than a name into a command someone pastes into a shell.
 */
function commandId(id: string, parts: number): string {
	const words = id.split("/");
	if (words.length !== parts || !words.every(isShellWord)) {
		throw new Error(`\`${id}\` cannot go into a copyable command: it must be ${parts} plain words joined by \`/\``);
	}
	return id;
}

/** `cuilo add <pack>/<piece>`, followed by the example its `name` input gives, when that is one shell word. */
export const addCommand = (pack: string, piece: PieceInputs): string => {
	const example = piece.inputs.find((input) => input.name === "name")?.description?.match(EXAMPLE)?.[1];
	const command = `cuilo add ${commandId(`${pack}/${piece.name}`, 2)}`;
	return example && isShellWord(example) ? `${command} ${example}` : command;
};

/** The flags that load the community pack `id` for `cuilo add`, with `--tier signed` for a pack no one reviewed. */
export const fromFlags = (id: string, tier: string): string =>
	tier === "signed" ? `--from ${commandId(id, 2)} --tier signed` : `--from ${commandId(id, 2)}`;

/** `cuilo pack add <id>` for the community pack `id`, with `--tier signed` for a pack no one reviewed. */
export const packAddCommand = (id: string, tier: string): string =>
	tier === "signed" ? `cuilo pack add ${commandId(id, 2)} --tier signed` : `cuilo pack add ${commandId(id, 2)}`;
