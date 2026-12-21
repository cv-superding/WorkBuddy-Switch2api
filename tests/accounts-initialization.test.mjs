import assert from "node:assert/strict";
import test from "node:test";
import { deferred, loadFrontend, settle } from "./helpers/frontend-fixture.mjs";

async function setup(t) {
  const fixture = await loadFrontend(t);
  const list = deferred();
  fixture.mockApi("getStatus", async () => ({ running: false }));
  fixture.mockApi("getAccounts", () => list.promise);
  const driver = fixture.createHookDriver(fixture.AccountsPage);
  const render = () => { driver.render(); driver.commit(); };
  const imports = () => fixture.calls.filter(({ name }) => name === "importLocalAllEditions");
  return { ...fixture, list, driver, render, imports };
}

test("empty account lookup never reads desktop auth or persists imports, including StrictMode effect replay", async (t) => {
  const { render, list, driver, imports, calls } = await setup(t);
  render();
  driver.replayEffects();
  assert.equal(imports().length, 0);
  list.resolve({ accounts: [] });
  await settle();
  render();
  driver.replayEffects();
  await settle();
  render();
  assert.equal(imports().length, 0, "desktop credentials require an explicit user action");
  assert.equal(calls.some(({ name }) => name === "importLocal"), false);
});

test("explicit local import continues to pass the selected edition", async (t) => {
  const { list, calls, mockApi, store } = await setup(t);
  list.resolve({ accounts: [] });
  await settle();
  mockApi("importLocal", async (edition) => ({ account: { id: "explicit-import", edition } }));
  assert.equal(calls.filter(({ name }) => name === "importLocal").length, 0);
  const imported = await store.getState().importLocal("international");
  assert.equal(imported.edition, "international");
  assert.equal(calls.filter(({ name }) => name === "importLocal").length, 1);
  assert.equal(calls.find(({ name }) => name === "importLocal").args[0], "international");
});

test("a failed initial account lookup must not be treated as an empty account library", async (t) => {
  const { render, list, imports, store } = await setup(t);
  render();
  list.reject(new Error("offline"));
  await settle();
  render();
  await settle();
  assert.equal(store.getState().error, "offline");
  assert.equal(imports().length, 0);
});

test("leaving the account route while initialization is pending prevents a late auto-import", async (t) => {
  const { render, list, driver, imports } = await setup(t);
  render();
  driver.unmount();
  list.resolve({ accounts: [] });
  await settle();
  assert.equal(imports().length, 0);
});

test("a remounted page waits for a fresh lookup even when the previous visit left an empty store", async (t) => {
  const { render, list, imports, driver, mockApi, createHookDriver, AccountsPage } = await setup(t);
  render();
  list.reject(new Error("first visit offline"));
  await settle();
  render();
  driver.unmount();

  const freshList = deferred();
  mockApi("getAccounts", () => freshList.promise);
  const remounted = createHookDriver(AccountsPage);
  remounted.render();
  remounted.commit();
  assert.equal(imports().length, 0);
  freshList.resolve({ accounts: [{ id: "external-account" }] });
  await settle();
  remounted.render();
  remounted.commit();
  assert.equal(imports().length, 0);
});
