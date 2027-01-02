import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { freeTokenModelCategory, freeTokenCategories } } = await runnerImport("./src/lib/free-token-categories.ts", { configFile: false });
const model = (provider, upstreamId, name = upstreamId) => ({ id: `${provider}/${upstreamId}`, provider, upstreamId, name });

test("model families follow the upstream identity across gateway channels", () => {
  for (const provider of ["kilo", "openrouter", "nvidia", "groq", "cerebras"]) {
    assert.equal(freeTokenModelCategory(model(provider, "deepseek-ai/deepseek-r1")), "deepseek");
    assert.equal(freeTokenModelCategory(model(provider, "qwen/qwen3-coder")), "qwen");
    assert.equal(freeTokenModelCategory(model(provider, "meta/llama-3.3-70b-instruct")), "llama");
  }
  assert.equal(freeTokenModelCategory(model("nvidia", "meta/llama-3.3", "NVIDIA hosted Llama")), "llama");
  assert.equal(freeTokenModelCategory(model("kilo", "qwen/qwen3", "Nemotron distillation")), "qwen");
});

test("routing, family aliases, and opaque model IDs retain usable categories", () => {
  for (const [id, category] of [
    ["kilo-auto/free", "auto"], ["openrouter/free", "auto"],
    ["z-ai/glm-4.7", "glm"], ["moonshotai/kimi-k2", "kimi"],
    ["mistralai/devstral-small", "mistral"], ["liquid/lfm-3", "liquid"],
    ["nvidia/nemotron-3", "nvidia"], ["new-lab/new-model", "other"],
  ]) assert.equal(freeTokenModelCategory(model("kilo", id)), category);
  assert.equal(freeTokenModelCategory(model("kilo", "opaque-123", "DeepSeek: reasoning")), "deepseek");
  assert.equal(freeTokenModelCategory({ ...model("nvidia", "meta/llama-3.3"), upstreamId: "" }), "llama");
});

test("category counts include unconfigured channels and account for every model", () => {
  const models = [model("kilo", "qwen/qwen3"), model("openrouter", "qwen/qwen3"), model("nvidia", "meta/llama-3.3"), model("kilo", "stealth/model")];
  const before = structuredClone(models);
  const categories = freeTokenCategories(models);
  assert.equal(categories.find(item => item.id === "qwen").count, 2);
  assert.equal(categories.find(item => item.id === "llama").count, 1);
  assert.equal(categories.find(item => item.id === "other").count, 1);
  assert.equal(categories.reduce((sum, item) => sum + item.count, 0), models.length);
  assert.deepEqual(freeTokenCategories([...models].reverse()), categories);
  assert.deepEqual(models, before);
  assert.deepEqual(freeTokenCategories([]), []);
});
