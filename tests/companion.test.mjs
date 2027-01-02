import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: lib } = await runnerImport("./src/lib/companion.ts", { configFile: false });
const { COMPANION_KEY, initialCompanion, withSuccessfulSwitch, activitySummary, reminders } = lib;
const AUTO_CHECK_KEY = "wb-switch:comet:check-on-start";
const settle = () => new Promise(resolve => setImmediate(resolve));
const switched = { ok: true, account: "private-account", sessionCopy: { copied: [{ id: "private-session" }] }, sessionShare: { shared: 2 } };

test("local weeks cross the new year and annual totals restart on January 1", () => {
  const now = new Date(2026, 0, 1, 0, 1);
  let state = initialCompanion();
  for (const day of [28, 29, 31]) {
    state = withSuccessfulSwitch(state, switched, new Date(2025, 11, day, 23, 59));
  }
  state = withSuccessfulSwitch(state, switched, now);
  const week = activitySummary(state, now, "week");
  assert.deepEqual([week.days, week.switches, week.copied, week.shared], [3, 3, 3, 6]);
  assert.equal(activitySummary(state, now, "lastWeek").switches, 1);
  assert.equal(activitySummary(state, now, "year").switches, 1);
  assert.equal(JSON.stringify(state).includes("private-"), false);
});

test("invalid, future and old records cannot contribute to reports", () => {
  const now = new Date(2026, 2, 2, 9);
  assert.deepEqual(lib.parseCompanion("{", now), initialCompanion());
  const clean = lib.parseCompanion(JSON.stringify({
    enabled: false, scarf: -1, accessory: "invalid", days: {
      "2025-11-01": { switches: 1, shared: -1, copied: 1.5, note: "private" },
      "2026-03-03": { switches: 4 }, "2024-12-31": { switches: 3 },
      "2026-02-29": { switches: 1 }, "2026-03-02": { switches: -2 },
    },
  }), now);
  assert.deepEqual(clean, { ...initialCompanion(), enabled: false,
    days: { "2025-11-01": { switches: 1, shared: 0, copied: 0 } } });
  assert.equal(withSuccessfulSwitch(clean, switched, now), clean);
});

test("only a fresh star unlocks recording, including after a restart or a failed recheck", async t => {
  const { saved, values } = mockBrowser(t);
  const store = await loadStore();
  let result = "unstarred";
  const commands = [];
  window.__TAURI_INTERNALS__ = { invoke: async name => {
    commands.push(name);
    if (result instanceof Error) throw result;
    return result;
  } };
  await store.recordSwitch(switched);
  assert.deepEqual(commands, []);
  for (const status of ["unstarred", "missingCli", "loginRequired", "unavailable"]) {
    result = status;
    await store.checkCompanionStar();
    assert.equal(store.useCompanion.getState().star, status);
    await store.recordSwitch(switched);
  }
  assert.deepEqual(saved(), initialCompanion());
  result = "starred";
  await Promise.all([store.checkCompanionStar(), store.checkCompanionStar()]);
  assert.deepEqual(commands, Array(5).fill("check_companion_star"));
  await store.recordSwitch(switched);
  const recorded = saved();
  assert.equal(activitySummary(recorded, new Date(), "week").switches, 1);
  assert.equal(values.get(AUTO_CHECK_KEY), "1");
  assert.equal((await loadStore()).useCompanion.getState().star, "locked");
  result = new Error("offline");
  await store.checkCompanionStar();
  assert.equal(store.useCompanion.getState().star, "unavailable");
  await store.recordSwitch(switched);
  result = "starred";
  await store.checkCompanionStar();
  let resume;
  navigator.locks = { request: (_, write) => new Promise(resolve => { resume = () => resolve(write()); }) };
  const queued = store.recordSwitch(switched);
  result = "unstarred";
  await store.checkCompanionStar();
  resume();
  await queued;
  assert.equal(values.has(AUTO_CHECK_KEY), false);
  assert.deepEqual(saved(), recorded);
});

test("the page can verify Star while growth is paused without resuming recording", async t => {
  const { saved } = mockBrowser(t, { ...initialCompanion(), enabled: false });
  const store = await loadStore();
  let reply;
  let checks = 0;
  window.__TAURI_INTERNALS__ = { invoke: () => {
    checks++;
    return new Promise(resolve => { reply = resolve; });
  } };
  const skipped = store.checkCompanionStar();
  const pageCheck = store.checkCompanionStar(false, true);
  assert.equal(checks, 1);
  assert.equal(store.useCompanion.getState().checking, true);
  assert.equal(store.useCompanion.getState().star, "locked");
  assert.equal(store.checkCompanionStar(false, true), pageCheck);
  reply("starred");
  await Promise.all([skipped, pageCheck]);
  assert.equal(store.useCompanion.getState().star, "starred");
  assert.equal(store.useCompanion.getState().checking, false);
  await store.recordSwitch(switched);
  assert.deepEqual(saved(), { ...initialCompanion(), enabled: false });
});

test("a failed page recheck locks a paused companion and a retry can recover", async t => {
  mockBrowser(t, { ...initialCompanion(), enabled: false });
  const store = await loadStore();
  let result = "starred";
  window.__TAURI_INTERNALS__ = { invoke: async () => {
    if (result instanceof Error) throw result;
    return result;
  } };
  for (const reply of ["starred", "unstarred", "loginRequired", new Error("offline"), "starred"]) {
    result = reply;
    await store.checkCompanionStar(false, true);
    assert.equal(store.useCompanion.getState().star, reply instanceof Error ? "unavailable" : reply);
    assert.equal(store.useCompanion.getState().companion.enabled, false);
    assert.equal(store.useCompanion.getState().checking, false);
  }
});

test("reminders prioritize spendable credits due today, counting each account once", () => {
  const now = new Date(2026, 11, 31, 23, 30);
  const due = (minute, remaining = 1) => ({ expireAt: new Date(2026, 11, 31, 23, minute).getTime(), remaining });
  const credits = { a: { ok: true, resources: [
    due(59, 2.5), due(41), due(60), due(30), due(40, 0), { ...due(54), expired: true },
    { expireAt: null, remaining: 50 }, { expireAt: new Date(2027, 0, 7).getTime(), remaining: 100 },
  ] } };
  const today = reminders([{ id: "a" }], credits, {}, now);
  assert.deepEqual([today.today, today.amount, today.accountCount], [true, 3.5, 1]);
  assert.deepEqual(today.items.map(row => row.amount), [1, 2.5]);
  const later = reminders([{ id: "a" }], credits, {}, new Date(2026, 11, 31, 23, 59));
  assert.deepEqual([later.today, later.amount], [false, 1]);
});

test("unavailable, encrypted or mismatched balances are never reported as expiring", () => {
  const now = new Date(2026, 5, 5, 12);
  const cached = { ok: true, resources: [{ expireAt: now.getTime() + 60_000, remaining: 20 }] };
  const accounts = [
    { id: "pending", sessionRevoked: true }, { id: "encrypted", credentialsEncrypted: true },
    { id: "failed", needsRelogin: true }, { id: "missing", apiRefreshRejected: true },
    { id: "mixed" }, { id: "malformed" }, { id: "unlimited" },
  ];
  const data = reminders(accounts, {
    pending: cached, encrypted: cached, failed: { ...cached, ok: false }, mixed: { ...cached, accountId: "other" },
    malformed: { ok: true, resources: [null] }, unlimited: { ...cached, unlimited: true },
  }, { pending: true }, now);
  assert.deepEqual([data.amount, data.pending, data.unknown], [0, 1, 5]);
  assert.deepEqual(data.warnings.map(a => a.id), ["pending", "failed", "missing"]);
});

function mockBrowser(t, initial = initialCompanion()) {
  const values = new Map([[COMPANION_KEY, JSON.stringify(initial)]]);
  const storage = {
    getItem: key => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, value),
    removeItem: key => values.delete(key),
  };
  const browser = { localStorage: storage, navigator: {}, window: new EventTarget(), document: new EventTarget() };
  let internals;
  Object.defineProperty(browser.window, "__TAURI_INTERNALS__", { configurable: true,
    get: () => internals,
    set: value => {
      internals = { ...value, invoke: (command, args) => command === "companion_star_expires_at"
        ? Promise.resolve(value.expiresAt ?? null) : value.invoke(command, args) };
    },
  });
  browser.window.setInterval = () => 1;
  browser.window.clearInterval = () => {};
  for (const [name, value] of Object.entries(browser)) {
    const original = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { configurable: true, value });
    t.after(() => {
      if (original) Object.defineProperty(globalThis, name, original);
      else delete globalThis[name];
    });
  }
  return { values, storage, saved: () => JSON.parse(values.get(COMPANION_KEY)) };
}

async function loadStore(demo = false) {
  const result = await runnerImport("./src/stores/companion.ts", {
    configFile: false, envFile: false,
    define: { "import.meta.env.VITE_DEMO_MODE": demo ? '"1"' : '"0"' },
  });
  return result.module;
}

async function verifiedStore() {
  const store = await loadStore();
  window.__TAURI_INTERNALS__ = { invoke: async () => "starred" };
  await store.checkCompanionStar();
  return store;
}

test("recheck on startup and focus locks the cat after unstarring and stops polling", async t => {
  const { values, saved } = mockBrowser(t);
  const store = await loadStore();
  let now = Date.now();
  t.mock.method(Date, "now", () => now);
  let checks = 0;
  let tick;
  window.__TAURI_INTERNALS__ = { invoke: async () => ++checks === 1 ? "starred" : "unstarred" };
  window.setInterval = callback => { tick = callback; return 7; };
  window.clearInterval = id => assert.equal(id, 7);
  const first = store.watchCompanion();
  assert.equal(checks, 0);
  first();
  values.set(AUTO_CHECK_KEY, "1");
  const stop = store.watchCompanion();
  await settle();
  assert.equal(store.useCompanion.getState().star, "starred");
  window.dispatchEvent(new Event("focus"));
  assert.equal(checks, 1);
  now += 15 * 24 * 60 * 60_000;
  document.hidden = true;
  tick();
  assert.equal(checks, 1);
  document.hidden = false;
  window.dispatchEvent(new Event("focus"));
  await settle();
  assert.equal(store.useCompanion.getState().star, "unstarred");
  now += 600_000;
  tick();
  assert.equal(checks, 2);
  await store.recordSwitch(switched);
  assert.deepEqual(saved().days, {});
  stop();
});

test("re-enabling after a restart immediately rechecks a previous star and waits for confirmation", async t => {
  const { saved, values } = mockBrowser(t);
  const first = await verifiedStore();
  await first.changeCompanion({ enabled: false });
  assert.equal(first.useCompanion.getState().star, "locked");
  assert.equal(values.get(AUTO_CHECK_KEY), "1");
  const store = await loadStore();
  const pending = [];
  window.__TAURI_INTERNALS__ = { invoke: () => new Promise(resolve => pending.push(resolve)) };
  const stop = store.watchCompanion();
  const disabledCheck = store.checkCompanionStar();
  assert.equal(pending.length, 0);
  await disabledCheck;
  assert.equal(await store.changeCompanion({ enabled: true }), true);
  assert.equal(pending.length, 1);
  const { getState } = store.useCompanion;
  assert.equal(getState().checking, true);
  assert.equal(getState().star, "locked");
  await store.recordSwitch(switched);
  assert.deepEqual(saved().days, {});
  pending[0]("starred");
  await settle();
  assert.equal(getState().star, "starred");
  await store.changeCompanion({ enabled: false });
  await store.changeCompanion({ enabled: true });
  assert.equal(pending.length, 2);
  assert.equal(getState().star, "locked");
  pending[1]("unstarred");
  await settle();
  assert.equal(getState().star, "unstarred");
  assert.equal(values.has(AUTO_CHECK_KEY), false);
  await store.changeCompanion({ enabled: false });
  await store.changeCompanion({ enabled: true });
  assert.equal(pending.length, 2);
  stop();
});

test("a restored Star rechecks at its native expiry rather than fifteen days after reopening", async t => {
  const { values } = mockBrowser(t);
  let now = 1_800_000_000_000;
  t.mock.method(Date, "now", () => now);
  let checks = 0;
  window.__TAURI_INTERNALS__ = { expiresAt: now + 60_000, invoke: async command => {
    if (command === "check_companion_star") { checks++; return "starred"; }
  } };
  values.set(AUTO_CHECK_KEY, "1");
  const store = await loadStore();
  const stop = store.watchCompanion();
  await settle();
  assert.equal(checks, 1);
  now += 59_999;
  window.dispatchEvent(new Event("focus"));
  assert.equal(checks, 1);
  now += 1;
  window.dispatchEvent(new Event("focus"));
  await settle();
  assert.equal(checks, 2);
  stop();
});

test("closing immediately after pausing prevents a startup check even before the settings lock is granted", async t => {
  const { saved } = mockBrowser(t);
  const store = await verifiedStore();
  let release;
  navigator.locks = { request: (_, write) => new Promise(resolve => { release = () => resolve(write()); }) };
  const pending = store.changeCompanion({ enabled: false });
  assert.equal(saved().enabled, true);
  const restarted = await loadStore();
  let checks = 0;
  window.__TAURI_INTERNALS__ = { invoke: async () => { checks++; return "starred"; } };
  const stop = restarted.watchCompanion();
  assert.equal(restarted.useCompanion.getState().companion.enabled, false);
  assert.equal(checks, 0);
  release();
  await pending;
  delete navigator.locks;
  await restarted.changeCompanion({ enabled: true });
  assert.equal(checks, 1);
  assert.equal((await loadStore()).useCompanion.getState().companion.enabled, true);
  stop();
});

test("disabling invalidates pending checks before the write lock and stale results cannot win after re-enabling", async t => {
  const { values } = mockBrowser(t);
  const store = await loadStore();
  const pending = [];
  window.__TAURI_INTERNALS__ = { invoke: () => new Promise(resolve => pending.push(resolve)) };
  const { getState } = store.useCompanion;
  const checking = store.checkCompanionStar();
  let release;
  navigator.locks = { request: (_, write) => new Promise(resolve => { release = () => resolve(write()); }) };
  const disabling = store.changeCompanion({ enabled: false });
  pending[0]("starred");
  await checking;
  assert.equal(getState().star, "locked");
  assert.equal(getState().checking, false);
  assert.equal(values.has(AUTO_CHECK_KEY), false);
  release();
  await disabling;
  delete navigator.locks;
  await store.changeCompanion({ enabled: true });
  assert.equal(pending.length, 1);
  const oldCheck = store.checkCompanionStar();
  await store.changeCompanion({ enabled: false });
  await store.changeCompanion({ enabled: true });
  const newCheck = store.checkCompanionStar();
  pending[1]("starred");
  await oldCheck;
  assert.equal(getState().checking, true);
  assert.equal(getState().star, "locked");
  assert.equal(values.has(AUTO_CHECK_KEY), false);
  pending[2]("unstarred");
  await newCheck;
  assert.equal(getState().star, "unstarred");
});

test("unexpected replies fail closed and a previous verification can retry after a temporary error", async t => {
  const { values, saved } = mockBrowser(t);
  const store = await verifiedStore();
  let now = Date.now();
  t.mock.method(Date, "now", () => now);
  let checks = 0;
  window.__TAURI_INTERNALS__ = { invoke: async () => ++checks === 1 ? { status: "starred" } : "starred" };
  const stop = store.watchCompanion();
  await store.checkCompanionStar();
  assert.equal(store.useCompanion.getState().star, "unavailable");
  assert.equal(values.get(AUTO_CHECK_KEY), "1");
  await store.recordSwitch(switched);
  assert.deepEqual(saved().days, {});
  window.dispatchEvent(new Event("focus"));
  assert.equal(checks, 1);
  now += 60_000;
  window.dispatchEvent(new Event("focus"));
  await settle();
  assert.equal(store.useCompanion.getState().star, "starred");
  stop();
});

test("disabling and revoking a star in another window invalidate the local verification", async t => {
  const { values } = mockBrowser(t);
  const store = await verifiedStore();
  const stop = store.watchCompanion();
  const sync = key => window.dispatchEvent(Object.assign(new Event("storage"), { key }));
  const { getState } = store.useCompanion;
  values.set(COMPANION_KEY, JSON.stringify({ ...initialCompanion(), enabled: false }));
  sync(COMPANION_KEY);
  assert.equal(getState().star, "locked");
  let reply;
  window.__TAURI_INTERNALS__ = { invoke: () => new Promise(resolve => { reply = resolve; }) };
  values.set(COMPANION_KEY, JSON.stringify(initialCompanion()));
  sync(COMPANION_KEY);
  assert.equal(getState().checking, true);
  values.delete(AUTO_CHECK_KEY);
  sync(AUTO_CHECK_KEY);
  reply("starred");
  await settle();
  assert.equal(getState().checking, false);
  assert.equal(getState().star, "locked");
  assert.equal(values.has(AUTO_CHECK_KEY), false);
  stop();
});

test("unstarring stops automatic retries for the session even if marker removal fails", async t => {
  const { storage } = mockBrowser(t);
  const store = await verifiedStore();
  storage.removeItem = () => { throw new Error("access denied"); };
  let checks = 0;
  window.__TAURI_INTERNALS__ = { invoke: async () => ++checks === 1 ? "unstarred" : "starred" };
  await store.checkCompanionStar();
  await store.changeCompanion({ enabled: false });
  await store.changeCompanion({ enabled: true });
  assert.equal(checks, 1);
  assert.equal(store.useCompanion.getState().star, "locked");
  await store.checkCompanionStar();
  assert.equal(store.useCompanion.getState().star, "starred");
});

test("two tabs serialize recording, disable, and clear even without storage events", async t => {
  const now = new Date();
  const { saved } = mockBrowser(t, lib.demoCompanion(now));
  let queue = Promise.resolve();
  navigator.locks = { request(name, run) {
    assert.equal(name, COMPANION_KEY);
    return queue = queue.then(run);
  } };
  const a = await verifiedStore();
  const b = await verifiedStore();
  const before = activitySummary(saved(), now, "week").switches;
  const writes = [a.recordSwitch(switched), b.recordSwitch(switched), b.recordSwitch({ ok: false })];
  assert.equal(activitySummary(saved(), now, "week").switches, before);
  await Promise.all(writes);
  assert.equal(activitySummary(saved(), now, "week").switches, before + 2);
  await Promise.all([a.changeCompanion({ enabled: false }), b.clearActivity(), a.recordSwitch(switched)]);
  assert.deepEqual(saved(), { ...initialCompanion(), enabled: false });
  assert.equal(a.useCompanion.getState().celebration, 1);
});

test("legacy keepsakes, web and demo builds cannot unlock the cat", async t => {
  const now = new Date();
  const { values, saved } = mockBrowser(t, lib.demoCompanion(now));
  values.set("wb-switch:star-pet:v1", JSON.stringify({ claimedAt: now.toISOString(), starsAtClaim: 3, petId: "comet-cat" }));
  const original = saved();
  values.set(AUTO_CHECK_KEY, "1");
  const live = await loadStore();
  await live.checkCompanionStar();
  await live.changeCompanion({ enabled: false });
  await live.changeCompanion({ enabled: true });
  await live.recordSwitch(switched);
  assert.equal(live.useCompanion.getState().star, "locked");
  let checks = 0;
  window.__TAURI_INTERNALS__ = { invoke: async () => { checks++; return "starred"; } };
  const demo = await loadStore(true);
  await demo.checkCompanionStar();
  await demo.changeCompanion({ enabled: false });
  await demo.changeCompanion({ enabled: true });
  assert.equal(demo.useCompanion.getState().star, "locked");
  assert.equal(checks, 0);
  await demo.clearActivity();
  await demo.recordSwitch(switched);
  assert.deepEqual(demo.useCompanion.getState().companion.days, {});
  assert.deepEqual(saved(), original);
});

test("a failed write never restores another tab's cleared counts", async t => {
  const now = new Date();
  const { storage, saved } = mockBrowser(t, lib.demoCompanion(now));
  const a = await verifiedStore();
  const b = await verifiedStore();
  const write = storage.setItem;
  storage.setItem = () => { throw new Error("storage full"); };
  await a.recordSwitch(switched);
  assert.equal(a.useCompanion.getState().temporary, true);
  storage.setItem = write;
  await b.clearActivity();
  await a.changeCompanion({ scarf: 1 });
  assert.deepEqual(saved(), { ...initialCompanion(), scarf: 1 });
});

test("lock denial falls back once and a rejection after execution never replays the write", async t => {
  const { saved } = mockBrowser(t);
  const store = await verifiedStore();
  navigator.locks = { request: async () => { throw new Error("denied"); } };
  await store.recordSwitch(switched);
  navigator.locks.request = async (_, write) => { write(); throw new Error("released"); };
  await store.recordSwitch(switched);
  assert.equal(activitySummary(saved(), new Date(), "week").switches, 2);
});

test("a delayed event cannot undo a local clear when storage temporarily rejects writes", async t => {
  const { storage, saved } = mockBrowser(t, lib.demoCompanion(new Date()));
  const a = await loadStore();
  const stop = a.watchCompanion();
  const write = storage.setItem;
  storage.setItem = () => { throw new Error("storage full"); };
  assert.equal(await a.clearActivity(), false);
  window.dispatchEvent(Object.assign(new Event("storage"), { key: COMPANION_KEY }));
  assert.deepEqual(a.useCompanion.getState().companion.days, {});
  assert.equal(a.useCompanion.getState().temporary, true);
  storage.setItem = write;
  await a.changeCompanion({ enabled: false });
  assert.deepEqual(saved(), { ...initialCompanion(), enabled: false });
  storage.setItem(COMPANION_KEY, JSON.stringify({ ...saved(), scarf: 2 }));
  window.dispatchEvent(Object.assign(new Event("storage"), { key: COMPANION_KEY }));
  assert.equal(a.useCompanion.getState().companion.scarf, 2);
  stop();
});

const petKey = "wb-switch:desktop-pet:v1";
async function desktopFixture(t) {
  let stop;
  t.after(async () => { stop?.(); await settle(); });
  const { values } = mockBrowser(t);
  values.set(petKey, JSON.stringify({ enabled: true, size: 224, pinned: false }));
  values.set(AUTO_CHECK_KEY, "1");
  const commands = [];
  const listeners = new Map();
  let timer, status = "starred", checks = 0, now = Date.now();
  t.mock.method(Date, "now", () => now);
  window.setInterval = callback => { timer = callback; return 1; };
  window.__TAURI_INTERNALS__ = {
    transformCallback: fn => fn,
    invoke: async (cmd, args) => {
      if (cmd === "plugin:event|listen") { listeners.set(args.event, args.handler); return 1; }
      if (cmd === "check_companion_star") { checks++; return status; }
      if (cmd === "sync_desktop_pet") commands.push(args.options);
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  document.hidden = true;
  const store = await loadStore();
  return {
    store, values, commands, listeners, checks: () => checks,
    next: async result => { now += 15 * 24 * 60 * 60_000; status = result; timer(); await settle(); },
    start: async (result = "starred") => {
      status = result;
      stop = store.watchCompanion();
      await settle();
    },
  };
}

test("the tray pet needs a fresh Star and hides on errors and unstarring", async t => {
  const f = await desktopFixture(t);
  let reply;
  await f.start(new Promise(resolve => { reply = resolve; }));
  assert.deepEqual(f.commands, []);
  reply("starred");
  await settle();
  const options = { size: 224, pinned: false, panel: true, reset: false, position: null };
  assert.deepEqual(f.commands, [options]);
  await f.next("unavailable");
  assert.deepEqual(f.commands, [options, null]);
  await f.next("starred");
  await f.next("unstarred");
  await f.next("starred");
  assert.deepEqual(f.commands, [options, null, options, null]);
  assert.equal(f.checks(), 4);
  assert.equal(f.values.has(AUTO_CHECK_KEY), false);
});

test("closing the desktop pet persists opt-out and a recheck cannot reopen it", async t => {
  const f = await desktopFixture(t);
  await f.start();
  f.listeners.get("desktop-pet-closed")();
  await settle();
  assert.equal(JSON.parse(f.values.get(petKey)).enabled, false);
  await f.store.checkCompanionStar();
  await settle();
  assert.equal(f.commands.length, 2);
  assert.equal(f.commands[1], null);
});

test("the pet saves its close before IPC even if the main window is still reloading", async t => {
  // desktopFixture has imported the main store, but no listener is mounted yet.
  const f = await desktopFixture(t);
  const { module: pet } = await runnerImport("./src/stores/desktop-pet.ts", { configFile: false, envFile: false });
  const invoke = window.__TAURI_INTERNALS__.invoke;
  const closes = [];
  window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
    if (cmd === "desktop_pet_action") closes.push([args.action, JSON.parse(f.values.get(petKey)).enabled]);
    return invoke(cmd, args);
  };
  // The main window just changed the size. The child has not received a storage event.
  f.values.set(petKey, JSON.stringify({ enabled: true, size: 128, pinned: false }));
  await pet.closeDesktopPet();
  assert.deepEqual(closes, [["close", false]]);
  assert.equal(JSON.parse(f.values.get(petKey)).size, 128);
  document.hidden = false;
  await f.start();
  await f.next("starred");
  assert.equal(f.checks(), 2);
  assert.deepEqual(f.commands, [], "the fresh main window must not recreate the closed pet");
});

test("pause closes the desktop pet even while a positive recheck is pending", async t => {
  const f = await desktopFixture(t);
  await f.start();
  let reply;
  await f.next(new Promise(resolve => { reply = resolve; }));
  await f.store.changeCompanion({ enabled: false });
  reply("starred");
  await settle();
  assert.equal(f.commands.length, 2);
  assert.equal(f.commands[1], null);
});
