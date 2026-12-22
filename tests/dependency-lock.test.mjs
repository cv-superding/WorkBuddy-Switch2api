import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const lock = JSON.parse(readFileSync(new URL("../package-lock.json", import.meta.url), "utf8"));

test("Tailwind WASI bundled dependencies are fully recorded in the lockfile", () => {
  const path = "node_modules/@tailwindcss/oxide-wasm32-wasi";
  const bundle = lock.packages[path];
  assert.ok(bundle, "the locked WASI package must exist");
  for (const name of bundle.bundleDependencies) {
    const entry = lock.packages[`${path}/node_modules/${name}`];
    assert.ok(entry, `missing bundled dependency: ${name}`);
    assert.equal(entry.inBundle, true, `${name} must resolve from the bundle`);
    assert.equal(entry.optional, true, `${name} remains optional`);
  }
  const core = lock.packages[`${path}/node_modules/@emnapi/core`];
  const threads = lock.packages[`${path}/node_modules/@emnapi/wasi-threads`];
  assert.equal(threads.version, core.dependencies["@emnapi/wasi-threads"]);
});
