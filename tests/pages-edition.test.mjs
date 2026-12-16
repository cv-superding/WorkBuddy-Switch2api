import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { pagesAccountUrl } } = await runnerImport("./src/lib/demo-mode.ts", {
  configFile: false,
  envFile: false,
});
const base = "https://example.org/WorkBuddy-Switch2api/";

test("a legacy edition applies to the initial account route only, even after a sidebar round trip", () => {
  const url = new URL(pagesAccountUrl(`${base}?tab=international#/`));
  assert.equal(url.href, `${base}#/?tab=international`);
  url.hash = "/?tab=domestic";
  url.hash = "/token-stats";
  url.hash = "/";
  assert.equal(url.href, `${base}#/`);
});

test("a legacy link without a hash opens the requested edition and keeps other parameters", () => {
  const migrated = pagesAccountUrl(`${base}?from=docs&tab=domestic`);
  assert.equal(migrated, `${base}?from=docs#/?tab=domestic`);
  assert.equal(pagesAccountUrl(migrated), migrated);
});

test("the hash edition wins a conflict without losing the route query or anchor", () => {
  const old = `${base}?tab=international&source=demo#/?tab=domestic&filter=a&filter=b#cards`;
  assert.equal(pagesAccountUrl(old), `${base}?source=demo#/?tab=domestic&filter=a&filter=b#cards`);
});

test("canonical URLs, unknown editions and unrelated pages stay unchanged", () => {
  for (const suffix of ["", "#/?tab=international", "?tab=unknown#/", "?tab=domestic#/settings?tab=appearance"]) {
    assert.equal(pagesAccountUrl(base + suffix), base + suffix);
  }
});
