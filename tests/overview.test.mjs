import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { activityTrend, creditSnapshot } } = await runnerImport("./src/lib/overview.ts", { configFile: false, envFile: false });
const now = new Date(2026, 0, 2, 12);

test("reports, overview and credits agree on the server day across midnight", async () => {
  const { module: { reportSnapshot, codingReport } } = await runnerImport("./src/lib/coding-report.ts", { configFile: false });
  const generatedAt = Date.parse("2026-01-01T17:00:00Z");
  const date = "2026-01-02";
  const time = { generatedAt, generatedDate: date, utcOffsetMinutes: 480 };
  const snapshot = reportSnapshot({ ...time, sources: [{ source: "workbuddy", summary: { records: 1 },
    daily: [{ key: date, input: 4, output: 3, cacheWrite: 2, cacheRead: 1, records: 1 }] }] });
  assert.equal(snapshot.generatedDate, date);
  assert.equal(codingReport(snapshot, "all", { start: date, end: date }).total, 9);
  assert.deepEqual(activityTrend(snapshot, "all", 7).points.at(-1), { date, value: 9 });
  const credits = { ...time, daily: [{ date, usage: 7 }], accounts: [] };
  assert.equal(creditSnapshot(credits, new Date(generatedAt)).usage, 7);
});

test("overview trends share local dates and token totals with the coding report", () => {
  const generatedAt = now.getTime();
  const row = { input: 5, output: 7, cacheWrite: 3, cacheRead: 4, records: 1 };
  const snapshot = { generatedAt, sources: [
    { source: "workbuddy", partial: false, daily: { "2025-12-31": row } },
    { source: "codebuddy-ide", partial: true, daily: { "2026-01-02": row } },
  ] };
  const trend = activityTrend(snapshot, "all", 7);
  assert.equal(trend.points.length, 7);
  assert.deepEqual(trend.points.filter(point => point.value), [
    { date: "2025-12-31", value: 15 }, { date: "2026-01-02", value: 15 },
  ]);
  assert.equal(trend.total, 30);
  assert.equal(trend.partial, true);
  assert.equal(activityTrend(snapshot, "workbuddy", 30).total, 15);
});

test("credit overview excludes removed accounts and preserves an observed zero", () => {
  const date = "2026-01-02";
  const stats = {
    daily: [{ date, usage: 8 }],
    accounts: [
      { isCurrent: true, lastSnapshotAt: +now - 1, currentRemaining: 0 },
      { isCurrent: true, lastSnapshotAt: +now + 1, currentRemaining: 10 },
      { isCurrent: false, lastSnapshotAt: +now - 2, currentRemaining: 99 },
    ],
    officialUsage: { status: "complete", rangeStart: date, rangeEnd: date, daily: [{ date, usage: 0 }] },
  };
  assert.deepEqual(creditSnapshot(stats, now), {
    remaining: 0, known: 1, accounts: 2, usage: 0, official: true, oldest: +now - 1,
  });
  const expired = { ...stats, officialUsage: { ...stats.officialUsage, rangeStart: "2026-01-01", rangeEnd: "2026-01-01" } };
  assert.equal(creditSnapshot(expired, now).usage, 8);
});
