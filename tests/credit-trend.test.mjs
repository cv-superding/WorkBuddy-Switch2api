import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { creditTrend, creditSelection } } = await runnerImport("./src/lib/credit-trend.ts", { configFile: false });

function point(date, usage, credits) {
  return {
    date,
    usage,
    models: credits && Object.entries(credits).map(([model, credit]) => ({ model, credit, requestCount: 1 })),
  };
}

test("chart and breakdown use just the selected account and inclusive period", () => {
  const source = {
    daily: [point("2026-01-01", 20, { B: 20 })],
    accounts: [
      { accountId: "one", daily: [point("2026-01-01", 2), point("2026-01-02", 3, { A: 3 }), point("2026-01-03", 9)] },
      { accountId: "two" },
    ],
  };
  const bounds = { start: "2026-01-01", end: "2026-01-02" };
  const selected = creditSelection(source, "one", bounds);
  assert.deepEqual(selected.points.map((row) => row.total), [2, 3]);
  assert.equal(selected.total, 5);
  assert.equal(selected.unassigned, 2);
  assert.deepEqual(selected.models, [{ model: "A", credit: 3, requestCount: 1 }]);
  assert.deepEqual(creditSelection(source, "two", bounds).points, []);
  assert.equal(creditSelection(source, null, bounds).total, 20);
});

test("an account with usage but no model detail still has a visible total series", () => {
  const { series, points } = creditTrend([point("2026-01-03", 4.5)]);
  assert.deepEqual(series.map((s) => points[0][s.key]), [4.5]);
  assert.equal(points[0].total, 4.5);
});

test("missing model data on a single day does not hide that day's usage", () => {
  const daily = [point("2026-01-01", 4, { A: 3, B: 1 }), point("2026-01-02", 8, [])];
  const { series, points } = creditTrend(daily);
  assert.deepEqual(points.map((row) => series.reduce((sum, s) => sum + (row[s.key] ?? 0), 0)), [4, 8]);
});

test("partial model details keep the missing credits separate without inventing requests", () => {
  const daily = [point("2026-01-01", 4.5, { A: 1.5 }), point("2026-01-02", 2, { A: 2 })];
  const { series, points, models, total, unassigned } = creditTrend(daily);
  assert.deepEqual(series.map((s) => points[0][s.key]), [1.5, 3]);
  assert.equal(total, 6.5);
  assert.equal(unassigned, 3);
  assert.deepEqual(models, [{ model: "A", credit: 3.5, requestCount: 2 }]);
});

test("floating point rounding does not produce a phantom series", () => {
  const { series, unassigned } = creditTrend([point("2026-01-01", 0.1 + 0.2, { A: 0.3 })]);
  assert.equal(series.length, 1);
  assert.equal(unassigned, 0);
});

test("inconsistent model amounts cannot inflate a daily bar beyond its reported usage", () => {
  const { series, points } = creditTrend([point("2026-01-01", 2, { A: 3 })]);
  assert.deepEqual(series.map((s) => points[0][s.key]), [2]);
});

test("the top five models and remaining usage never overwrite dates or totals", () => {
  const daily = [point("2026-01-01", 28, { total: 7, date: 6, "model.1": 5, D: 4, E: 3, F: 2, G: 1 })];
  const { series, points } = creditTrend(daily);
  assert.equal(points[0].date, "2026-01-01");
  assert.equal(points[0].total, 28);
  assert.deepEqual(series.map((s) => points[0][s.key]), [7, 6, 5, 4, 3, 3]);
});
