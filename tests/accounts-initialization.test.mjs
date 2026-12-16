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

test("initial account lookup must finish before auto-import; saved accounts are never imported over", async (t) => {
  const { render, list, imports } = await setup(t);
  render();
  assert.equal(imports().length, 0, "the first effect must not import using the initial empty render snapshot");
  list.resolve({ accounts: [{ id: "saved-account" }] });
  await settle();
  render();
  await settle();
  assert.equal(imports().length, 0);
});

test("auto-import runs once only after a successful empty lookup, including StrictMode effect replay", async (t) => {
  const { render, list, driver, imports, mockApi, store } = await setup(t);
  const imported = deferred();
  mockApi("importLocalAllEditions", () => imported.promise);
  render();
  driver.replayEffects();
  assert.equal(imports().length, 0);
  list.resolve({ accounts: [] });
  await settle();
  render();
  assert.equal(imports().length, 1);
  mockApi("getAccounts", async () => ({ accounts: [{ id: "imported-account" }] }));
  imported.resolve([{ id: "imported-account" }]);
  await settle();
  render();
  driver.replayEffects();
  await settle();
  render();
  assert.equal(imports().length, 1);
  assert.equal(store.getState().accounts[0].id, "imported-account");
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
