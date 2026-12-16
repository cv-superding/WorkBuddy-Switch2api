import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { createTransferScanLoader } } = await runnerImport("./src/lib/transfer-scan-loader.ts", { configFile: false });

function deferred() {
  let resolve;
  const promise = new Promise((yes) => { resolve = yes; });
  return { promise, resolve };
}

test("migration scan cache is edition-specific, expires, and allows an explicit rescan", async (t) => {
  let now = 1000;
  t.mock.method(Date, "now", () => now);
  const requests = [];
  const loader = createTransferScanLoader(async (edition) => {
    requests.push(edition);
    return { edition, scannedAt: requests.length };
  }, 60_000);
  const domestic = await loader.load("domestic");
  const international = await loader.load("international");
  now += 59_999;
  assert.equal(await loader.load("domestic"), domestic);
  assert.equal(loader.current("international"), international);
  now += 1;
  assert.equal((await loader.load("domestic")).scannedAt, 3);
  assert.equal((await loader.load("domestic", true)).scannedAt, 4);
  assert.deepEqual(requests, ["domestic", "international", "domestic", "domestic"]);
});

test("concurrent openings and rescans share the same pending directory traversal", async () => {
  const pending = deferred();
  let requests = 0;
  const loader = createTransferScanLoader(() => { requests += 1; return pending.promise; });
  const first = loader.load("domestic");
  const second = loader.load("domestic", true);
  assert.equal(requests, 1);
  pending.resolve({ edition: "domestic", scannedAt: 1 });
  assert.equal(await first, await second);
});

test("a failed scan can retry without discarding a previously successful result", async () => {
  let requests = 0;
  const loader = createTransferScanLoader(async (edition) => {
    requests += 1;
    if (requests === 2) throw new Error("disk busy");
    return { edition, scannedAt: requests };
  });
  const original = await loader.load("domestic");
  await assert.rejects(loader.load("domestic", true), /disk busy/);
  assert.equal(loader.current("domestic"), original);
  assert.equal((await loader.load("domestic", true)).scannedAt, 3);
});

test("import invalidation prevents a pre-import scan from repopulating the current cache", async () => {
  const stale = deferred();
  let requests = 0;
  const loader = createTransferScanLoader(async (edition) => {
    requests += 1;
    if (requests === 1) return stale.promise;
    return { edition, scannedAt: 2 };
  });
  const old = loader.load("domestic");
  loader.invalidate("domestic");
  assert.equal(loader.current("domestic"), null);
  await loader.load("domestic");
  stale.resolve({ edition: "domestic", scannedAt: 1 });
  await old;
  assert.equal(loader.current("domestic").scannedAt, 2);
});
