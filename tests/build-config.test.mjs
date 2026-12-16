import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { delimiter, dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { resolveConfig } from "vite";

const root = fileURLToPath(new URL("../", import.meta.url));
const require = createRequire(import.meta.url);
const { scripts } = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));

function assertSuccess(result) {
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stdout + result.stderr);
}

test("Vite resolves normal, demo and Pages modes without leaking their base or environment", async (t) => {
  const envDir = mkdtempSync(join(tmpdir(), "wb-switch-vite-modes-"));
  const cwd = process.cwd();
  const keys = ["NODE_ENV", "VITE_USER_NODE_ENV", "VITE_DEMO_MODE", "VITE_SCREENSHOT_DEMO", "VITE_PAGES_DEMO", "VITE_PAGES_BASE"];
  const previous = new Map(keys.map((key) => [key, process.env[key]]));
  t.after(() => {
    process.chdir(cwd);
    for (const [key, value] of previous) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    rmSync(envDir, { recursive: true, force: true });
  });
  // Use only the public mode files, never a developer's .env.local or credentials.
  for (const name of [".env.demo", ".env.demo-pages"]) copyFileSync(join(root, name), join(envDir, name));
  for (const key of keys) delete process.env[key];
  // The real Vite config loads mode files relative to process.cwd().
  process.chdir(envDir);

  for (const [command, mode, base, demo, pages] of [
    ["serve", "development", "/", undefined, undefined],
    ["build", "production", "/", undefined, undefined],
    ["serve", "demo", "/", "1", undefined],
    ["build", "demo-pages", "/WorkBuddy-Switch2api/", "1", "1"],
    ["build", "production", "/", undefined, undefined],
  ]) {
    // Match a fresh Vite invocation's NODE_ENV, but leave demo flags untouched to catch leaks.
    delete process.env.NODE_ENV;
    delete process.env.VITE_USER_NODE_ENV;
    const config = await resolveConfig({
      root,
      configFile: join(root, "vite.config.ts"),
      envDir,
      mode,
      logLevel: "silent",
    }, command, mode, command === "build" ? "production" : "development");
    assert.equal(config.base, base, `${mode} asset base`);
    assert.equal(config.env.BASE_URL, base, `${mode} client asset base`);
    assert.equal(config.env.MODE, mode);
    assert.equal(config.env.PROD, command === "build");
    assert.equal(config.env.VITE_DEMO_MODE, demo, `${mode} demo flag`);
    assert.equal(config.env.VITE_PAGES_DEMO, pages, `${mode} Pages flag`);
    assert.equal(process.env.VITE_DEMO_MODE, undefined);
    assert.equal(process.env.VITE_PAGES_DEMO, undefined);
  }
});

test("the standalone Vite config passes its own TypeScript check", () => {
  const result = spawnSync(process.execPath, [
    require.resolve("typescript/bin/tsc"),
    "-p", "tsconfig.node.json", "--noEmit", "--composite", "false", "--incremental", "false", "--pretty", "false",
  ], { cwd: root, encoding: "utf8", timeout: 60_000 });
  assertSuccess(result);
});

test("the desktop screenshot script passes both flags through the platform shell without starting Tauri", () => {
  const script = scripts["tauri:dev:screenshot"];
  assert.ok(script.endsWith(" tauri dev"));
  // Replace only the desktop launch with a safe environment probe.
  const probe = script.replace(/tauri dev$/, 'node -e "console.log([process.env.WB_SWITCH_SCREENSHOT_DEMO,process.env.VITE_DEMO_MODE].join())"');
  assert.doesNotMatch(probe, /\btauri\b/i);
  const env = {
    ...process.env,
    WB_SWITCH_SCREENSHOT_DEMO: "not-set-by-script",
    VITE_DEMO_MODE: "not-set-by-script",
  };
  const pathKey = Object.keys(env).find((key) => key.toLowerCase() === "path") ?? "PATH";
  env[pathKey] = [join(root, "node_modules", ".bin"), dirname(process.execPath), env[pathKey]].join(delimiter);
  const result = spawnSync(probe, { cwd: root, env, shell: true, encoding: "utf8", timeout: 15_000 });
  assertSuccess(result);
  assert.equal(result.stdout.trim(), "1,1");
  // POSIX inline assignments would pass on Unix while still breaking Windows npm scripts.
  assert.match(script, /^cross-env /);
});
