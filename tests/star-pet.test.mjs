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
    },
  });
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete globalThis.localStorage;
  });
  const { module } = await runnerImport("./src/lib/star-pet.ts", { configFile: false });
  return { ...module, values };
}

test("existing keepsakes retain their original pet and star count without a write", async (t) => {
  const f = await loadModule(t);
  for (const petId of ["comet-cat", "nebula-pup", "moon-rabbit", "orbit-fox", "starlight-dragon"]) {
    const claim = { claimedAt: "2026-12-20T00:00:00.000Z", starsAtClaim: 42, petId };
    f.values.set("wb-switch:star-pet:v1", JSON.stringify(claim));
    assert.deepEqual(f.readStarPetClaim(), claim);
  }
});

test("star pet rejects malformed local claims", async (t) => {
  const f = await loadModule(t);
  f.values.set(f.STAR_PET_STORAGE_KEY, JSON.stringify({ starsAtClaim: -1, petId: "unknown" }));
  assert.equal(f.readStarPetClaim(), null);
});
