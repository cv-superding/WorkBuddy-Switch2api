import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { createCreditStatsLoader } } = await runnerImport("./src/lib/credit-stats-loader.ts", { configFile: false });

test("retry after a failed refresh requests new data and keeps the previous result until success", async () => {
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

test("opening the page reuses fresh data and refreshes at the cache boundary", async (t) => {
  let now = 1000;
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
  assert.deepEqual(requests, [false, true]);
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
