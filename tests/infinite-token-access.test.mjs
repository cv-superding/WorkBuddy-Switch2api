import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { createInfiniteTokenAccess } } = await runnerImport("./src/lib/infinite-token-access.ts", { configFile: false });

function fixture(invoke) {
  const statuses = [], checking = [];
  const controller = createInfiniteTokenAccess({ invoke, onChange: status => statuses.push(status), onChecking: value => checking.push(value) });
  return { controller, statuses, checking };
}

test("removing a Star relocks a previously unlocked session", async () => {
  let status = "starred";
  const f = fixture(async command => { assert.equal(command, "check_infinite_tokens_star"); return status; });
  await f.controller.check();
  status = "unstarred";
  await f.controller.check();
  assert.deepEqual(f.statuses, ["starred", "unstarred"]);
  assert.deepEqual(f.checking, [true, false, true, false]);
});

test("failed verification does not keep a prior unlock", async () => {
  let fail = false;
  const f = fixture(async () => { if (fail) throw new Error("offline"); return "starred"; });
  await f.controller.check(); fail = true; await f.controller.check();
  assert.deepEqual(f.statuses, ["starred", "unavailable"]);
});

test("unknown and malformed verification results fail closed", async () => {
  for (const value of [true, { starred: true }, "STARRED", null, undefined]) {
    const f = fixture(async () => value);
    await f.controller.check();
    assert.deepEqual(f.statuses, ["unavailable"]);
  }
});

test("focus and timer checks share one in-flight verification", async () => {
  let resolve, calls = 0;
  const f = fixture(() => { calls++; return new Promise(done => { resolve = done; }); });
  const first = f.controller.check();
  const second = f.controller.check();
  assert.equal(first, second); assert.equal(calls, 1);
  resolve("starred"); await first;
  assert.deepEqual(f.statuses, ["starred"]);
});

test("unmounted pages ignore late successful verifications", async () => {
  let resolve;
  const f = fixture(() => new Promise(done => { resolve = done; }));
  const pending = f.controller.check();
  f.controller.dispose(); resolve("starred"); await pending; await f.controller.check();
  assert.deepEqual(f.statuses, []);
  assert.deepEqual(f.checking, [true]);
});
