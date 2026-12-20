import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

async function loadModule(t) {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  const values = new Map();
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (key) => values.get(key) ?? null,
      setItem: (key, value) => values.set(key, String(value)),
    },
  });
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete globalThis.localStorage;
  });
  const { module } = await runnerImport("./src/lib/star-pet.ts", { configFile: false });
  return { ...module, values };
}

test("star pet keeps a deterministic commemorative snapshot", async (t) => {
  const f = await loadModule(t);
  const now = new Date("2026-12-20T00:00:00.000Z");
  const claim = f.createStarPetClaim(42, now);
  assert.equal(claim.starsAtClaim, 42);
  assert.equal(claim.claimedAt, now.toISOString());
  assert.equal(claim.petId, f.petForStarCount(42).id);
  assert.equal(f.saveStarPetClaim(claim), true);
  assert.deepEqual(f.readStarPetClaim(), claim);
});

test("star pet rejects malformed local claims", async (t) => {
  const f = await loadModule(t);
  f.values.set(f.STAR_PET_STORAGE_KEY, JSON.stringify({ starsAtClaim: -1, petId: "unknown" }));
  assert.equal(f.readStarPetClaim(), null);
});
