import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: stats } = await runnerImport("./src/lib/stats-range.ts", { configFile: false });

test("statistics respect the server day and validate old and malformed responses", () => {
  const generatedAt = Date.parse("2026-01-01T17:30:00Z");
  assert.equal(stats.scanDateKey({ generatedAt, generatedDate: "2026-01-02", utcOffsetMinutes: 0 }), "2026-01-02");
  assert.equal(stats.scanDateKey({ generatedAt, generatedDate: "2026-02-30", utcOffsetMinutes: 480 }), "2026-01-02");
  assert.equal(stats.scanDateKey({ generatedAt }), stats.dateKey(new Date(generatedAt)));
  assert.equal(stats.statsDateKey(Date.parse("2026-01-01T02:30:00Z"), -300), "2025-12-31");
});

for (const [range, localTime, start, end] of [
  ["today", "2026-01-01T00:03:00", "2026-01-01", "2026-01-01"],
  ["7d", "2026-01-03T23:59:00", "2025-12-28", "2026-01-03"],
  ["30d", "2024-03-01T00:01:00", "2024-02-01", "2024-03-01"],
  ["7d", "2026-03-09T00:01:00", "2026-03-03", "2026-03-09"],
  ["month", "2024-02-29T18:30:00", "2024-02-01", "2024-02-29"],
]) {
  test(`${range} includes both local calendar boundaries at ${localTime}`, () => {
    const now = new Date(localTime);
    const before = now.getTime();
    const bounds = stats.rangeBounds(range, now);
    assert.deepEqual(bounds, { start, end });
    assert.equal(stats.inRange(start, bounds), true);
    assert.equal(stats.inRange(end, bounds), true);
    assert.equal(now.getTime(), before);
  });
}

test("month-to-date excludes future usage in the same month", () => {
  const bounds = stats.rangeBounds("month", new Date(2026, 2, 10));
  const dates = ["2026-02-28", "2026-03-01", "2026-03-10", "2026-03-11"];
  assert.deepEqual(dates.filter((date) => stats.inRange(date, bounds)), ["2026-03-01", "2026-03-10"]);
});
