import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";
const { module: lib } = await runnerImport("./src/lib/companion-care.ts", { configFile: false });
const now = 1_800_000_000_000;

test("feeding, play and pats have independent cooldowns that survive reloading", () => {
  let state = lib.initialCare(now);
  state = lib.careFor(state, "feed", now);
  assert.equal(lib.careFor(state, "feed", now + 1), state);
  state = lib.careFor(state, "play", now);
  state = lib.careFor(state, "pat", now);
  assert.deepEqual([state.xp, state.bond], [32, 8]);
  const restored = lib.parseCare(JSON.stringify(state), now + 1000);
  assert.equal(lib.careWait(restored, "feed", now + 1000), 4 * 60 * 60_000 - 1000);
  assert.equal(lib.careFor(restored, "pat", now + 29_999), restored);
  assert.equal(lib.careFor(restored, "pat", now + 30_000).xp, 34);
  assert.equal(lib.careFor(restored, "feed", now + 4 * 60 * 60_000).xp, 44);
});

test("growth and needs remain bounded after long absences and damaged local saves", () => {
  const state = lib.parseCare(JSON.stringify({ bornAt: now, xp: 10 ** 9, bond: 999, lastFed: now + 1000, lastPlayed: -1, private: "ignored" }), now);
  const stats = lib.careStats(state, now + 365 * 24 * 60 * 60_000);
  assert.deepEqual([stats.level, stats.progress, stats.fullness, stats.happiness], [20, 100, 0, 0]);
  assert.equal(state.bond, 100);
  assert.equal(state.lastFed, 0);
  assert.equal(Object.hasOwn(state, "private"), false);
  assert.deepEqual(lib.parseCare("{", now), lib.initialCare(now));
  assert.equal(lib.careStats({ ...state, xp: 60 }, now).level, 2);
});
