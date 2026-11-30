import { describe, expect, test } from "bun:test";
import { readFile } from "node:fs/promises";

const WORKFLOW = new URL("../../../.github/workflows/sdk-release.yml", import.meta.url);
const BUN_INSTALL = /\bbun install\b/;

/** The `bun install` commands `workflow` runs, as written. */
const installs = (workflow: string) =>
	workflow
		.split("\n")
		.map((line) => line.trim())
		.filter((line) => BUN_INSTALL.test(line) && !line.startsWith("#"));

describe("the release workflow", () => {
	test("installs only the SDK's dependencies, without running any package's install scripts", async () => {
		const commands = installs(await readFile(WORKFLOW, "utf8"));

		expect(commands).toHaveLength(1);
		for (const command of commands) {
			expect(command).toContain("--frozen-lockfile");
			expect(command).toContain("--ignore-scripts");
			expect(command).toContain("--filter @cuilo/sdk");
		}
	});
});
