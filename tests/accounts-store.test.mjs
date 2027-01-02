import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";
import { deferred, loadFrontend, settle } from "./helpers/frontend-fixture.mjs";

async function setup(t) {
  const fixture = await loadFrontend(t);
  const requests = [];
  fixture.mockApi("getStatus", async () => ({ running: false }));
  fixture.mockApi("getAccounts", () => {
    const request = deferred();
    requests.push(request);
    return request.promise;
  });
  return { ...fixture, requests };
}

const snapshot = (id) => ({ accounts: [{ id }] });

test("an older failure cannot stop the latest load or leave an error after its success", async (t) => {
  const { store, requests } = await setup(t);
  const older = store.getState().fetchAll();
  const latest = store.getState().fetchAll();
  requests[0].reject(new Error("old offline error"));
  await older;
  assert.equal(store.getState().loading, true, "the latest request is still pending");
  assert.equal(store.getState().error, null);
  requests[1].resolve(snapshot("latest"));
  await latest;
  assert.equal(store.getState().accounts[0].id, "latest");
  assert.equal(store.getState().error, null);
  assert.equal(store.getState().loading, false);
});

test("an older failure arriving after the latest success cannot poison the new page", async (t) => {
  const { store, requests } = await setup(t);
  const older = store.getState().fetchAll();
  const latest = store.getState().fetchAll();
  requests[1].resolve(snapshot("latest"));
  await latest;
  requests[0].reject(new Error("late old error"));
  await older;
  assert.equal(store.getState().error, null);
  assert.equal(store.getState().accounts[0].id, "latest");
});

test("an older successful snapshot cannot overwrite a newer successful account lookup", async (t) => {
  const { store, requests } = await setup(t);
  const older = store.getState().fetchAll();
  const latest = store.getState().fetchAll();
  requests[1].resolve(snapshot("newer-account"));
  await latest;
  requests[0].resolve(snapshot("older-account"));
  await older;
  assert.equal(store.getState().accounts[0].id, "newer-account");
});

test("the latest failure keeps the last good accounts and cannot be hidden by an older success", async (t) => {
  const { store, requests } = await setup(t);
  store.setState(snapshot("last-good"));
  const older = store.getState().fetchAll();
  const latest = store.getState().fetchAll();
  requests[1].reject(new Error("latest offline"));
  await latest;
  requests[0].resolve(snapshot("obsolete"));
  await older;
  assert.equal(store.getState().accounts[0].id, "last-good");
  assert.equal(store.getState().error, "latest offline");
  assert.equal(store.getState().loading, false);
});

test("a normal retry clears an existing error on success", async (t) => {
  const { store, requests } = await setup(t);
  const failure = store.getState().fetchAll();
  requests[0].reject(new Error("offline"));
  await failure;
  assert.equal(store.getState().error, "offline");
  const retry = store.getState().fetchAll();
  requests[1].resolve(snapshot("recovered"));
  await retry;
  assert.equal(store.getState().error, null);
  assert.equal(store.getState().accounts[0].id, "recovered");
});

test("overlapping account loads still share the in-flight status request", async (t) => {
  const { store, requests, mockApi, calls } = await setup(t);
  const status = deferred();
  mockApi("getStatus", () => status.promise);
  const first = store.getState().fetchAll();
  const second = store.getState().fetchAll();
  requests[0].resolve(snapshot("first"));
  requests[1].resolve(snapshot("second"));
  await settle();
  assert.equal(calls.filter(({ name }) => name === "getStatus").length, 1);
  assert.equal(store.getState().loading, false, "the local list renders without waiting for process discovery");
  status.resolve({ running: true });
  await Promise.all([first, second]);
  await settle();
  assert.equal(store.getState().status.running, true);
  assert.equal(store.getState().accounts[0].id, "second");
});

test("a slow account list cannot roll back a newer current-account status poll", async (t) => {
  const { store, requests, mockApi } = await setup(t);
  mockApi("getStatus", async () => ({ current: { uid: "old" } }));
  const load = store.getState().fetchAll();
  await settle();
  mockApi("getStatus", async () => ({ current: { uid: "new" } }));
  await store.getState().refreshStatus();
  assert.equal(store.getState().status.current.uid, "new");
  requests[0].resolve(snapshot("a")); await load;
  assert.equal(store.getState().status.current.uid, "new");
  assert.equal(store.getState().accounts[0].id, "a");
  assert.equal(store.getState().loading, false);
});

test("a failed reconcile releases loading, rejects and keeps the last good snapshot and credits", async (t) => {
  const { store, requests } = await setup(t);
  const cached = { a: { ok: true, totalRemaining: 20 } };
  store.setState({ ...snapshot("a"), creditMap: cached });
  const old = store.getState().fetchAll();
  const latest = store.getState().reconcileAccounts();
  const error = new Error("offline");
  requests[1].reject(error);
  await assert.rejects(latest, (e) => e === error);
  assert.equal(store.getState().loading, false);
  requests[0].resolve({ accounts: [] }); await old;
  assert.equal(store.getState().error, "offline");
  assert.equal(store.getState().accounts[0].id, "a");
  assert.deepEqual(store.getState().creditMap, cached);
});

// Exercise the real API read cache and error formatter. Only the host transport is fake.
async function loadWithApi(t, invoke) {
  const source = fileURLToPath(new URL("../src", import.meta.url)).replaceAll("\\", "/");
  t.mock.method(globalThis, "fetch", () => assert.fail("Unexpected network request"));
  const localStorage = { getItem: () => null };
  const window = { location: new URL("about:blank"), localStorage, __TAURI_INTERNALS__: { invoke } };
  for (const [key, value] of Object.entries({ window, localStorage })) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => previous ? Object.defineProperty(globalThis, key, previous) : delete globalThis[key]);
  }
  const { module } = await runnerImport(`${source}/stores/accounts.ts`, {
    configFile: false, envFile: false, resolve: { alias: { "@": source } },
  });
  return module.useAccountsStore;
}

test("reconcile reads past an account list cached during authorization", async (t) => {
  let refreshedAt = 1;
  const store = await loadWithApi(t, async (command) => {
    if (command === "get_status") return { running: false };
    if (command === "get_accounts") return { accounts: [{ id: "a", refreshedAt }] };
    assert.fail(`unexpected command: ${command}`);
  });
  await store.getState().fetchAll();
  assert.equal(store.getState().accounts[0].refreshedAt, 1);
  store.setState({ creditMap: { a: { ok: false, error: "expired" } } });
  refreshedAt = 2;
  await store.getState().reconcileAccounts();
  assert.equal(store.getState().accounts[0].refreshedAt, 2);
  assert.equal(store.getState().creditMap.a, undefined);
});

test("a 401 checks the latest stored rejection without returning the cached account list", async (t) => {
  let reads = 0;
  const store = await loadWithApi(t, async (command) => {
    if (command === "get_status") return { running: false };
    if (command === "get_accounts") return { accounts: [{ id: "a", apiRefreshRejected: ++reads > 1 }] };
    if (command === "get_credit_expiry") return { ok: false, error: "HTTP 401" };
    assert.fail(`unexpected command: ${command}`);
  });
  await store.getState().fetchAll();
  await store.getState().ensureCredits(["a"]);
  assert.equal(store.getState().accounts[0].apiRefreshRejected, true);
  assert.equal(reads, 2);
});

test("an unserializable rejection cannot strand list or credit loading flags", async (t) => {
  const failure = {};
  failure.detail = failure;
  const store = await loadWithApi(t, async (command) => {
    if (command === "get_status") return { running: false };
    throw failure;
  });
  await store.getState().fetchAll();
  assert.equal(store.getState().loading, false);
  assert.ok(store.getState().error);
  await assert.rejects(store.getState().reconcileAccounts(), (e) => e === failure);
  await store.getState().refreshCredits(["a"]);
  assert.equal(store.getState().creditMap.a.ok, false);
  assert.ok(store.getState().creditMap.a.error);
  assert.ok(store.getState().creditUpdatedAtMap.a > 0);
  assert.equal(store.getState().creditLoadingMap.a, false);
  assert.equal(store.getState().refreshingCredits, false);
});
