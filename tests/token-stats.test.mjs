import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";

const src = fileURLToPath(new URL("../src", import.meta.url)).replaceAll("\\", "/");
const { module: { tokenRangeStats } } = await runnerImport("./src/pages/TokenStatsPage.tsx", {
  configFile: false,
  envFile: false,
  // Only exercise the page's pure calculations, without loading the desktop API.
  resolve: { alias: { "@/lib/api": `${src}/lib/types.ts`, "@": src } },
});

const bounds = { start: "2026-03-07", end: "2026-03-09" };
function day(key, input, cacheRead = 0) {
  return {
    key, input, cacheRead, uncachedInput: input - cacheRead, output: 2, cacheWrite: 1,
    records: 1, total: input + 3, cacheHitRate: input ? cacheRead / input : null,
  };
}

const source = {
  daily: [day("2026-03-10", 99), day("2026-03-09", 30, 5), day("2026-03-07", 10, 5), day("2026-02-28", 99)],
  models: [day("all", 12), day("other", 99)],
  dailyByModel: { all: [day("2026-03-07", 12), day("2026-03-10", 50)], other: [day("2026-02-28", 99)] },
};

test("chart and totals include both local boundaries without counting cache reads twice", () => {
  const { chartData, totals } = tokenRangeStats(source, bounds, null);
  assert.deepEqual(chartData.map((point) => point.key), ["2026-03-07", "2026-03-08", "2026-03-09"]);
  assert.deepEqual(chartData.map((point) => point.records), [1, undefined, 1]);
  assert.equal(totals.total, 46);
  assert.equal(totals.records, 2);
  assert.equal(totals.cacheHitRate, 0.25);
});

test("a model named all is distinct from all models and cannot include future usage", () => {
  const { chartData, totals } = tokenRangeStats(source, bounds, "all");
  assert.deepEqual(chartData.map((point) => point.total), [15, undefined, undefined]);
  assert.equal(totals.total, 15);
  assert.equal(totals.records, 1);
});

test("no model usage in range produces neither a zero chart nor an all-model total", () => {
  const { chartData, totals } = tokenRangeStats(source, bounds, "other");
  assert.deepEqual(chartData, []);
  assert.equal(totals, null);
});

test("model choices match the displayed dates and keep an empty selection clearable", () => {
  assert.deepEqual(tokenRangeStats(source, bounds, null).modelOptions, ["all"]);
  const { modelOptions, totals } = tokenRangeStats(source, bounds, "other");
  assert.deepEqual(modelOptions, ["all", "other"]);
  assert.equal(totals, null);
});

test("a day with only placeholders stays empty but real calls with zero tokens are counted", () => {
  const zero = { ...day(bounds.start, 0), total: 0, output: 0, cacheWrite: 0, records: 0 };
  const placeholder = tokenRangeStats({ ...source, daily: [zero] }, bounds, null);
  assert.equal(placeholder.totals, null);
  assert.deepEqual(placeholder.chartData, []);
  const calls = tokenRangeStats({ ...source, daily: [{ ...zero, records: 3 }] }, bounds, null);
  assert.equal(calls.totals.records, 3);
  assert.equal(calls.totals.total, 0);
  assert.equal(calls.totals.cacheHitRate, null);
});

test("a source without daily model detail still supports a single-day aggregate", () => {
  const today = { start: "2026-03-09", end: "2026-03-09" };
  const { chartData, totals } = tokenRangeStats({ ...source, dailyByModel: undefined }, today, null);
  assert.equal(chartData.length, 1);
  assert.equal(totals.total, 33);
});
