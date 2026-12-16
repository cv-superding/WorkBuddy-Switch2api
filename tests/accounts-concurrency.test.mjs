import assert from "node:assert/strict";
import test from "node:test";
import { deferred, loadAccountDialogs } from "./helpers/account-dialog-fixture.mjs";

const account = (id, nickname = id) => ({ id, uid: id, nickname, edition: "domestic" });
const snapshot = (id, nickname = id) => ({ accounts: [account(id, nickname)] });
const credit = (used = 20) => ({ ok: true, total_quota: 100, total_used: used });

async function setup(t) {
  const fixture = await loadAccountDialogs(t);
  const accounts = []; const credits = [];
  fixture.mockApi("getStatus", async () => ({ running: false }));
  fixture.mockApi("getAccounts", () => {
    const request = deferred(); accounts.push(request); return request.promise;
  });
  fixture.mockApi("getCreditExpiry", (id) => {
    const request = deferred(); credits.push({ id, ...request }); return request.promise;
  });
  return { ...fixture, accounts, credits };
}

test("an old reconcile snapshot cannot roll back a later fetchAll result", async (t) => {
  const f = await setup(t);
  const old = f.store.getState().reconcileAccounts();
  const latest = f.store.getState().fetchAll();
  f.accounts[1].resolve(snapshot("latest")); await latest;
  f.accounts[0].resolve(snapshot("stale")); await old;
  assert.equal(f.store.getState().accounts[0].id, "latest");
});

test("a newer reconcile snapshot invalidates a pending full load and clears its loading state", async (t) => {
  const f = await setup(t);
  const old = f.store.getState().fetchAll();
  const latest = f.store.getState().reconcileAccounts();
  f.accounts[1].resolve(snapshot("latest")); await latest;
  assert.equal(f.store.getState().loading, false);
  f.accounts[0].resolve(snapshot("stale")); await old;
  assert.equal(f.store.getState().accounts[0].id, "latest");
  assert.equal(f.store.getState().error, null);
});

test("a credit result preserves newer metadata/status committed by reconcile", async (t) => {
  const f = await setup(t);
  f.store.setState({ accounts: [account("a", "old nickname")] });
  const refresh = f.store.getState().refreshCredits(["a"]);
  const reload = f.store.getState().reconcileAccounts();
  f.accounts[0].resolve(snapshot("a", "new nickname")); await reload;
  f.credits[0].resolve(credit(30)); await refresh;
  assert.equal(f.store.getState().accounts[0].nickname, "new nickname");
  assert.equal(f.store.getState().creditMap.a.total_used, 30);
});

test("overlapping forced credit refreshes share one per-account request", async (t) => {
  const f = await setup(t);
  const first = f.store.getState().refreshCredits(["a"]);
  const second = f.store.getState().refreshCredits(["a"]);
  assert.equal(f.credits.length, 1, "refresh bypasses freshness, not the per-account in-flight lock");
  assert.equal(f.store.getState().creditLoadingMap.a, true);
  f.credits[0].resolve(credit()); await Promise.all([first, second]);
  assert.equal(f.store.getState().creditLoadingMap.a, false);
  assert.equal(f.store.getState().creditMap.a.total_used, 20);
});

test("ensureCredits joins a pending forced query rather than returning before it completes", async (t) => {
  const f = await setup(t);
  const first = f.store.getState().refreshCredits(["a"]);
  let settled = false;
  const ensured = f.store.getState().ensureCredits(["a"]).then(() => { settled = true; });
  await Promise.resolve(); await Promise.resolve();
  assert.equal(settled, false);
  assert.equal(f.credits.length, 1);
  f.credits[0].resolve(credit(40)); await Promise.all([first, ensured]);
  assert.equal(f.store.getState().creditMap.a.total_used, 40);
});

test("finishing one forced batch cannot clear global busy while another account is pending", async (t) => {
  const f = await setup(t);
  const first = f.store.getState().refreshCredits(["a"]);
  const second = f.store.getState().refreshCredits(["b"]);
  f.credits[0].resolve(credit()); await first;
  assert.equal(f.store.getState().refreshingCredits, true);
  assert.equal(f.store.getState().creditLoadingMap.b, true);
  f.credits[1].resolve(credit(50)); await second;
  assert.equal(f.store.getState().refreshingCredits, false);
});
