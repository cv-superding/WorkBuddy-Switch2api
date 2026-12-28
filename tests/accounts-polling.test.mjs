import assert from "node:assert/strict";
import test from "node:test";
import { deferred, loadFrontend, settle } from "./helpers/frontend-fixture.mjs";

async function setup(t, { desktop = false } = {}) {
  const f = await loadFrontend(t);
  const original = Object.getOwnPropertyDescriptor(globalThis, "document");
  const doc = Object.assign(new EventTarget(), { visibilityState: "visible", hasFocus: () => true });
  Object.defineProperty(globalThis, "document", { configurable: true, value: doc });
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "document", original);
    else delete globalThis.document;
  });
  const timers = new Map();
  let id = 0;
  window.setInterval = (fn, ms) => { timers.set(++id, { fn, ms }); return id; };
  window.clearInterval = key => timers.delete(key);
  f.mockApi("isWebui", () => !desktop);
  f.mockApi("getStatus", async () => ({ running: true }));
  f.mockApi("getAccounts", async () => ({ accounts: [{ id: "a" }, { id: "b" }] }));
  const page = f.createHookDriver(f.AccountsPage);
  const layout = f.createHookDriver(f.useWorkbuddyStatusRefresh);
  const mount = driver => { driver.render(); driver.commit(); };
  mount(page);
  await settle();
  mount(page);
  await settle();
  f.calls.length = 0; // Exclude the initial account snapshot.
  const counts = () => ["getStatus", "getTravelStatus"].map(cmd => f.calls.filter(c => c.name === cmd).length);
  return { ...f, page, layout, mount, timers, counts };
}

test("the account page shares one foreground timer and stops polling while unfocused or hidden", async t => {
  const { timers, counts, mount, page, layout } = await setup(t);
  mount(layout);
  await settle();
  assert.deepEqual(counts(), [1, 2]);
  assert.deepEqual([...timers.values()].map(t => t.ms), [60_000]);
  const tick = [...timers.values()][0].fn;
  tick();
  await settle();
  assert.deepEqual(counts(), [2, 4]);
  window.dispatchEvent(new Event("blur"));
  assert.equal(timers.size, 0);
  document.visibilityState = "hidden";
  document.dispatchEvent(new Event("visibilitychange"));
  window.dispatchEvent(new Event("focus"));
  tick(); // A callback queued before hiding must also be ignored.
  assert.deepEqual(counts(), [2, 4]);
  document.visibilityState = "visible";
  document.dispatchEvent(new Event("visibilitychange"));
  await settle();
  assert.deepEqual(counts(), [3, 6]);
  assert.equal(timers.size, 1);
  page.unmount();
  [...timers.values()][0].fn();
  assert.deepEqual(counts(), [4, 6]);
  layout.unmount();
  assert.equal(timers.size, 0);
});

test("a tray event takes precedence over an older asynchronous visibility snapshot", async t => {
  const { mockWindow, timers, counts, layout, mount } = await setup(t, { desktop: true });
  const snapshot = deferred();
  let notify;
  window.__TAURI_INTERNALS__ = {
    transformCallback: callback => callback,
    invoke: async (cmd, args) => {
      if (cmd === "plugin:event|listen" && args.event === "main-window-visible") notify = args.handler;
      return 1;
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  mockWindow.isVisible = t.mock.fn(() => snapshot.promise);
  mount(layout);
  await settle();
  assert.equal(mockWindow.isVisible.mock.callCount(), 1);
  notify({ payload: false });
  snapshot.resolve(true);
  await settle();
  assert.equal(timers.size, 0);
  assert.deepEqual(counts(), [0, 0]);
  notify({ payload: true });
  notify({ payload: true });
  await settle();
  assert.equal(timers.size, 1);
  assert.deepEqual(counts(), [1, 2]);
  notify({ payload: false });
  assert.equal(timers.size, 0);
  layout.unmount();
  notify({ payload: true });
  assert.deepEqual(counts(), [1, 2]);
});
