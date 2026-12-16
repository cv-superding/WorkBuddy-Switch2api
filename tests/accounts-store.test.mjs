import assert from "node:assert/strict";
import test from "node:test";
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
  assert.equal(store.getState().loading, true);
  status.resolve({ running: true });
  await Promise.all([first, second]);
  assert.equal(store.getState().status.running, true);
  assert.equal(store.getState().accounts[0].id, "second");
});
