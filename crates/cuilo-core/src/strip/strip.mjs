/**
 * Strips the types of the TypeScript sources in the JSON array on stdin with the runtime's `node:module`
 * `stripTypeScriptTypes`, and writes `{ version, files }` to stdout; exits with 3 when the runtime lacks it.
 * cuilo runs it with Node, Deno or Bun from a neutral folder; it never runs the code it strips.
 */
const { stripTypeScriptTypes } = await import("node:module");
const { default: process } = await import("node:process");

/** The exit code that tells cuilo this runtime has no type stripping. */
const NO_STRIPPING = 3;
const version = globalThis.Deno?.version.deno ?? globalThis.Bun?.version ?? process.versions.node;

/** One source with its types blanked out, or why the runtime refused it. */
function strip(source) {
	try {
		return { code: stripTypeScriptTypes(source, { mode: "strip" }) };
	} catch (error) {
		return { error: String(error?.code ?? error?.name), message: String(error?.message ?? error) };
	}
}

process.removeAllListeners("warning");
if (typeof stripTypeScriptTypes === "function") {
	process.stdin.setEncoding("utf8");
	const sources = JSON.parse((await Array.fromAsync(process.stdin)).join(""));
	process.stdout.write(JSON.stringify({ version, files: sources.map(strip) }));
} else {
	process.stdout.write(JSON.stringify({ version }));
	process.exitCode = NO_STRIPPING;
}
