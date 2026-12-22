import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";

const root = fileURLToPath(new URL("../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");
const { module: { resolveUpdateProxy, updateCheckProxyArg } } = await runnerImport(`${root}/src/lib/update.ts`, {
  root,
  configFile: false,
  envFile: false,
});

test("manual update check preserves an explicitly cleared proxy", () => {
  assert.equal(updateCheckProxyArg(undefined), null);
  assert.equal(updateCheckProxyArg(""), "");
  assert.equal(updateCheckProxyArg("  http://proxy.test:7897  "), "http://proxy.test:7897");
});

test("manual update check and installation resolve the same proxy", () => {
  assert.equal(resolveUpdateProxy("", "http://saved-proxy.test:7897"), undefined);
  assert.equal(resolveUpdateProxy("http://manual-proxy.test:8080", "http://saved-proxy.test:7897"), "http://manual-proxy.test:8080");
  assert.equal(resolveUpdateProxy(undefined, " http://saved-proxy.test:7897 "), "http://saved-proxy.test:7897");
  assert.equal(resolveUpdateProxy(undefined, undefined), undefined);
});
