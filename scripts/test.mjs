import { spawnSync } from "node:child_process";
import { readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";

// Pass concrete paths so Windows shells and supported Node versions agree.
const tests = readdirSync(new URL("../tests/", import.meta.url))
  .filter((name) => name.endsWith(".test.mjs"))
  .sort()
  .map((name) => fileURLToPath(new URL(`../tests/${name}`, import.meta.url)));

if (tests.length === 0) throw new Error("No frontend test files found");

const result = spawnSync(process.execPath, ["--test", ...process.argv.slice(2), ...tests], {
  stdio: "inherit",
});
if (result.error) console.error(result.error.message);
process.exit(result.status ?? 1);
