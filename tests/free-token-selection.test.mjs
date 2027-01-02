import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { freeTokenModelReady, toggleFreeTokenModels } } = await runnerImport("./src/lib/free-tokens.ts", { configFile: false });

test("discovery does not make disabled or unconfigured models selectable", () => {
  const model = { id: "openrouter/free", provider: "openrouter" };
  const settings = { providers: [{ id: "openrouter", enabled: false, hasApiKey: true }] };
  assert.equal(freeTokenModelReady(model, settings), false);
  settings.providers[0].enabled = true;
  assert.equal(freeTokenModelReady(model, settings), true);
  settings.providers[0].apiKey = "";
  assert.equal(freeTokenModelReady(model, settings), false);
  settings.providers[0].apiKey = "new-key";
  assert.equal(freeTokenModelReady(model, settings), true);
  assert.equal(freeTokenModelReady(model, null), false);
});

test("batch selection preserves models selected under a different filter", () => {
  const selected = ["kilo/a", "openrouter/b"];
  assert.deepEqual(toggleFreeTokenModels(selected, ["kilo/a", "kilo/c"]), ["kilo/a", "openrouter/b", "kilo/c"]);
  assert.deepEqual(toggleFreeTokenModels(["kilo/a", "openrouter/b", "kilo/c"], ["kilo/a", "kilo/c"]), ["openrouter/b"]);
  assert.deepEqual(toggleFreeTokenModels(selected, []), selected);
  assert.deepEqual(selected, ["kilo/a", "openrouter/b"]);
});
