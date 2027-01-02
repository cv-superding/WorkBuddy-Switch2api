import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { createCreditStatsLoader, isCreditScanCurrent, officialUsageForScan } } =
  await runnerImport("./src/lib/credit-stats-loader.ts", { configFile: false, envFile: false });

test("retry after a failed refresh requests new data and keeps the previous result until success", async (t) => {
  t.mock.method(Date, "now", () => 1);
  const requests = [];
  const loader = createCreditStatsLoader(async (refresh) => {
    requests.push(refresh);
    if (requests.length === 2) throw new Error("offline");
    return { generatedAt: requests.length };
  });
  const original = await loader.load("open");
  assert.equal(await loader.load("open"), original);
  await assert.rejects(loader.load("refresh"), /offline/);
  assert.equal(loader.current, original);
  assert.deepEqual(await loader.load("retry"), { generatedAt: 3 });
  assert.deepEqual(requests, [false, true, true]);
});

test("opening the page reuses fresh data and rereads local data at the cache boundary", async (t) => {
  let now = new Date(2026, 0, 1, 12).getTime();
  t.mock.method(Date, "now", () => now);
  const requests = [];
  const ttl = 30 * 60 * 1000;
  const loader = createCreditStatsLoader(async (refresh) => {
    requests.push(refresh);
    return { generatedAt: now };
  }, ttl);
  const original = await loader.load("open");
  now += ttl - 1;
  assert.equal(await loader.load("open"), original);
  now += 1;
  const refreshed = await loader.load("open");
  assert.equal(refreshed.generatedAt, now);
  assert.equal(await loader.load("open"), refreshed);
  assert.deepEqual(requests, [false, false]);
});

test("cached official totals are only valid on the statistics server's scan date", () => {
  const stats = { generatedAt: Date.parse("2025-12-31T16:01Z"), generatedDate: "2026-01-01", utcOffsetMinutes: 480 };
  for (const status of ["complete", "partial"]) {
    const stale = { status, rangeEnd: "2025-12-31", summary: { usageToday: 88 } };
    assert.equal(officialUsageForScan({ ...stats, officialUsage: stale }), undefined);
    const fresh = { ...stale, rangeEnd: "2026-01-01", summary: { usageToday: 0 } };
    assert.equal(officialUsageForScan({ ...stats, officialUsage: fresh }), fresh);
  }
  assert.equal(officialUsageForScan(stats), undefined);
});

test("server midnight invalidates even a 40-second-old scan without requesting official usage", async (t) => {
  let now = Date.parse("2025-12-31T15:59:40Z");
  t.mock.method(Date, "now", () => now);
  const requests = [];
  const loader = createCreditStatsLoader(async refresh => {
    requests.push(refresh);
    return { generatedAt: now, utcOffsetMinutes: 480 };
  }, 30 * 60 * 1000);
  const original = await loader.load("open");
  now += 40_000;
  assert.equal(isCreditScanCurrent(original), false);
  assert.equal(loader.current, null);
  const [today, concurrent] = await Promise.all([loader.load("open"), loader.load("open")]);
  assert.equal(today, concurrent);
  assert.equal(today.generatedAt, now);
  assert.equal(loader.current, today);
  assert.deepEqual(requests, [false, false]);
});

test("when a manual refresh spans midnight, a single read updates the local day", async (t) => {
  let now = Date.parse("2026-02-01T04:59:59Z");
  t.mock.method(Date, "now", () => now);
  const requests = [];
  const loader = createCreditStatsLoader(async refresh => {
    requests.push(refresh);
    const generatedAt = now;
    if (refresh) now += 2_000;
    return { generatedAt, utcOffsetMinutes: -300, officialUsage: { status: "complete", rangeEnd: "2026-01-31" } };
  });
  const today = await loader.load("refresh");
  assert.equal(today.generatedAt, now);
  assert.equal(officialUsageForScan(today), undefined);
  assert.deepEqual(requests, [true, false]);
});

test("retry after an initial failure stays a read and concurrent reads share the result", async () => {
  const requests = [];
  const loader = createCreditStatsLoader(async (refresh) => {
    requests.push(refresh);
    if (requests.length === 1) throw new Error("offline");
    return { generatedAt: 2 };
  });
  await assert.rejects(loader.load("open"), /offline/);
  const [read, retry] = await Promise.all([loader.load("retry"), loader.load("open")]);
  assert.equal(read, retry);
  assert.deepEqual(requests, [false, false]);
});
