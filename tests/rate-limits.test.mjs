import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";

const root = fileURLToPath(new URL("../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");

async function loadRateLimits() {
  const { module } = await runnerImport("./src/lib/rate-limits.ts", {
    root,
    configFile: false,
    resolve: { alias: { "@": `${root}/src` } },
  });
  return module;
}

const NOW = 1_800_000_000_000;
const LATER = NOW + 60_000;
const EARLIER = NOW - 60_000;

test("account cards only receive records with matching UID and edition", async () => {
  const { rateLimitsForAccount } = await loadRateLimits();
  const entries = [
    { model: "shared-model", resetAt: LATER, uid: "same", edition: "domestic", confirmed: true },
    { model: "shared-model", resetAt: LATER, uid: "same", edition: "international", confirmed: true },
    { model: "other-model", resetAt: LATER, uid: "other", edition: "domestic", confirmed: true },
    // A cached boolean alone is not proof of ownership.
    { model: "legacy-model", resetAt: LATER, uid: "same", edition: "domestic", confirmed: false },
  ];

  assert.deepEqual(
    rateLimitsForAccount(entries, { uid: "same", edition: "domestic" }, NOW).map((entry) => entry.model),
    ["shared-model"],
  );
  assert.deepEqual(
    rateLimitsForAccount(entries, { uid: "same", edition: "international" }, NOW).map((entry) => entry.model),
    ["shared-model"],
  );
  assert.deepEqual(
    rateLimitsForAccount(entries, { uid: "other", edition: "domestic" }, NOW).map((entry) => entry.model),
    ["other-model"],
  );
  assert.deepEqual(rateLimitsForAccount(entries, { uid: "same" }, NOW), []);
});

test("legacy records never fall back to the currently active account", async () => {
  const { rateLimitsForAccount, unconfirmedRateLimits } = await loadRateLimits();
  const entries = [
    { model: "old-event", resetAt: LATER },
    { model: "forged-confirmation", resetAt: LATER, confirmed: true },
    { model: "missing-edition", resetAt: LATER, uid: "same", confirmed: true },
    { model: "invalid-edition", resetAt: LATER, uid: "same", edition: "cn", confirmed: true },
    { model: "expired-legacy", resetAt: EARLIER },
  ];

  assert.deepEqual(rateLimitsForAccount(entries, { uid: "same", edition: "domestic" }, NOW), []);
  assert.deepEqual(
    unconfirmedRateLimits(entries, NOW).map((entry) => entry.model),
    ["old-event", "forged-confirmation", "missing-edition", "invalid-edition"],
  );
});

test("matching records stay attached to their account after another account becomes active", async () => {
  const { rateLimitsForAccount } = await loadRateLimits();
  const entries = [
    { model: "account-a-model", resetAt: LATER, uid: "a", edition: "domestic", confirmed: true },
    { model: "account-b-model", resetAt: LATER, uid: "b", edition: "domestic", confirmed: true },
  ];

  const accountA = { uid: "a", edition: "domestic" };
  const accountB = { uid: "b", edition: "domestic" };
  assert.deepEqual(rateLimitsForAccount(entries, accountA, NOW).map((entry) => entry.model), ["account-a-model"]);
  assert.deepEqual(rateLimitsForAccount(entries, accountB, NOW).map((entry) => entry.model), ["account-b-model"]);
  assert.deepEqual(rateLimitsForAccount(entries, accountA, NOW).map((entry) => entry.model), ["account-a-model"]);
});

test("expired records are removed and accounts without a UID cannot claim any record", async () => {
  const { rateLimitsForAccount } = await loadRateLimits();
  const entries = [
    { model: "live", resetAt: LATER, uid: "u", edition: "domestic", confirmed: true },
    { model: "expired", resetAt: EARLIER, uid: "u", edition: "domestic", confirmed: true },
  ];
  assert.deepEqual(
    rateLimitsForAccount(entries, { uid: "u", edition: "domestic" }, NOW).map((entry) => entry.model),
    ["live"],
  );
  assert.deepEqual(rateLimitsForAccount(entries, { uid: null, edition: "domestic" }, NOW), []);
});
