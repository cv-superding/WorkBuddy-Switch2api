import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";
const { module: lib } = await runnerImport("./src/lib/update-schedule.ts", { configFile: false });
const now = 1_800_000_000_000;
const day = 24 * 60 * 60_000;

test("startup checks once per launch while daily and weekly checks respect saved timestamps", () => {
  assert.equal(lib.updateCheckDue("startup", now, false, now), true);
  assert.equal(lib.updateCheckDue("startup", now - 30 * day, true, now), false);
  assert.equal(lib.updateCheckDue("daily", now - day + 1, false, now), false);
  assert.equal(lib.updateCheckDue("daily", now - day, true, now), true);
  assert.equal(lib.updateCheckDue("weekly", now - 7 * day + 1, false, now), false);
  assert.equal(lib.updateCheckDue("weekly", now - 7 * day, true, now), true);
  assert.equal(lib.updateCheckDue("off", 0, false, now), false);
  assert.equal(lib.updateCheckDue("daily", now + 1, false, now), true);
});
