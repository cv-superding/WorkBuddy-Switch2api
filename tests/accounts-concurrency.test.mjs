import assert from "node:assert/strict";
import test from "node:test";
import { deferred, loadAccountDialogs, settle } from "./helpers/account-dialog-fixture.mjs";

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

function assertCreditCleared(store, id) {
  const state = store.getState();
  for (const key of ["creditMap", "creditLoadingMap", "creditUpdatedAtMap"]) {
    assert.equal(Object.hasOwn(state[key], id), false, `${key} still contains ${id}`);
  }
}

test("a deleted account no longer keeps refresh busy or advances freshness on completion", async (t) => {
  const f = await setup(t);
  f.mockApi("deleteAccount", async () => ({ ok: true }));
  f.store.setState({ ...snapshot("a"), lastCreditRefreshAt: 7 });
  const old = f.store.getState().refreshCredits(["a"]);
  await f.store.getState().deleteAccount("a");
  const busyAfterDelete = f.store.getState().refreshingCredits;
  f.credits[0].resolve(credit()); await old;
  assertCreditCleared(f.store, "a");
  assert.deepEqual([busyAfterDelete, f.store.getState().lastCreditRefreshAt], [false, 7]);
});

test("a stale batch skips a deleted id but accepts external ids and later re-adds", async (t) => {
  const f = await setup(t);
  f.mockApi("deleteAccount", async () => ({ ok: true }));
  f.store.setState(snapshot("a"));
  await f.store.getState().deleteAccount("a");
  const stale = f.store.getState().refreshCredits(["a", "outside", "outside"]);
  assert.deepEqual(f.credits.map((r) => r.id), ["outside"]);
  f.credits[0].resolve(credit()); await stale;
  assertCreditCleared(f.store, "a");

  const reload = f.store.getState().fetchAll();
  f.accounts[0].resolve(snapshot("a")); await reload;
  const fresh = f.store.getState().ensureCredits(["a"]);
  assert.equal(f.credits[1].id, "a");
  f.credits[1].resolve(credit(5)); await fresh;
  assert.equal(f.store.getState().creditMap.a.total_used, 5);
});

test("fetchAll detaches removed accounts without dropping credits outside a partial list", async (t) => {
  const f = await setup(t);
  f.store.setState({ accounts: [account("a"), account("b")], creditMap: { a: credit() }, creditUpdatedAtMap: { a: 7 } });
  const refresh = f.store.getState().refreshCredits(["a", "b", "outside"]);
  const reload = f.store.getState().fetchAll();
  f.accounts[0].resolve(snapshot("b")); await reload;
  assertCreditCleared(f.store, "a");
  assert.equal(f.store.getState().refreshingCredits, true);
  f.credits[1].resolve(credit(11)); f.credits[2].resolve(credit(12)); await settle();
  assert.equal(f.store.getState().refreshingCredits, false);
  f.credits[0].reject(new Error("late")); await refresh;
  assertCreditCleared(f.store, "a");
  assert.deepEqual(f.store.getState().creditMap, { b: credit(11), outside: credit(12) });
});

test("renewed authorization detaches an old silent query without disturbing its replacement", async (t) => {
  const f = await setup(t);
  f.store.setState({ accounts: [{ ...account("a"), refreshedAt: 1 }],
    creditMap: { a: { ok: false, error: "expired" } }, creditUpdatedAtMap: { a: 7 } });
  const old = f.store.getState().refreshCredits(["a"], { silent: true });
  assert.equal(f.store.getState().refreshingCredits, false);
  assert.equal(f.store.getState().creditLoadingMap.a, undefined);
  const reload = f.store.getState().reconcileAccounts();
  f.accounts[0].resolve({ accounts: [{ ...account("a"), refreshedAt: 2 }] }); await reload;
  assertCreditCleared(f.store, "a");
  const fresh = f.store.getState().ensureCredits(["a"]);
  assert.equal(f.credits.length, 2);
  f.credits[0].resolve(credit(90)); await old;
  assert.equal(f.store.getState().creditLoadingMap.a, true);
  assert.equal(f.store.getState().creditMap.a, undefined);
  const joined = f.store.getState().refreshCredits(["a"]);
  assert.equal(f.credits.length, 2);
  f.credits[1].resolve(credit(4)); await Promise.all([fresh, joined]);
  assert.equal(f.store.getState().creditMap.a.total_used, 4);
});

test("a full list invalidates only changed identities or credentials, not display edits", async (t) => {
  const f = await setup(t);
  const before = [account("a"), { ...account("b"), credentialsEncrypted: true },
    { ...account("c"), needsRelogin: true }, account("d")];
  f.store.setState({ accounts: before, creditMap: Object.fromEntries(before.map(({ id }) => [id, credit()])) });
  const reload = f.store.getState().fetchAll();
  f.accounts[0].resolve({ accounts: [{ ...account("a"), uid: "different" }, account("b"), account("c"),
    { ...account("d", "renamed"), note: "updated", group: "desktop" }] });
  await reload;
  assert.deepEqual(f.store.getState().creditMap, { d: credit() });
});

test("explicit same-id import invalidates pending credits even when metadata is unchanged", async (t) => {
  const f = await setup(t);
  f.store.setState({ ...snapshot("a"), creditMap: { a: credit() } });
  f.mockApi("importLocal", async () => ({ ok: true, account: account("a") }));
  const old = f.store.getState().refreshCredits(["a"]);
  const imported = f.store.getState().importLocal("domestic"); await settle();
  f.accounts[0].resolve(snapshot("a"));
  assert.equal((await imported).id, "a");
  assertCreditCleared(f.store, "a");
  const fresh = f.store.getState().ensureCredits(["a"]);
  assert.equal(f.credits.length, 2);
  f.credits[1].resolve(credit(7)); await fresh;
  f.credits[0].resolve(credit(95)); await old;
  assert.equal(f.store.getState().creditMap.a.total_used, 7);
});

test("a successful multi-edition import drops only imported credits even if reconciliation fails", async (t) => {
  const f = await setup(t);
  const imported = [account("a"), { ...account("b"), edition: "international" }];
  f.store.setState({ accounts: [...imported, account("c")], creditMap: { a: credit(), b: credit(), c: credit() } });
  f.mockApi("importLocalAllEditions", async () => imported);
  const pending = f.store.getState().importLocal(); await settle();
  f.accounts[0].reject(new Error("offline"));
  await assert.rejects(pending, /offline/);
  assert.deepEqual(f.store.getState().creditMap, { c: credit() });
  assert.equal(f.store.getState().loading, false);
});

test("retrying from the published credit error starts a new request and clears loading", async (t) => {
  const f = await setup(t);
  let retry;
  const unsubscribe = f.store.subscribe((state) => {
    if (state.creditMap.a?.ok === false) {
      unsubscribe();
      retry = state.refreshCredits(["a"]);
    }
  });
  const first = f.store.getState().refreshCredits(["a"]);
  f.credits[0].reject(new Error("offline")); await first;
  assert.equal(f.credits.length, 2);
  assert.equal(f.store.getState().creditLoadingMap.a, true);
  f.credits[1].resolve(credit()); await retry;
  assert.equal(f.store.getState().creditLoadingMap.a, false);
  assert.equal(f.store.getState().refreshingCredits, false);
  assert.deepEqual(f.store.getState().creditMap.a, credit());
});
