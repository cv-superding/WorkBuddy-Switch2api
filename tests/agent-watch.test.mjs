import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";

const settle = () => new Promise(resolve => setImmediate(resolve));
function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
const state = (tokens = 100) => ({
  prefs: { enabled: true, bubbles: true, notifications: false },
  snapshot: { checkedAt: tokens, sources: [{ source: "workbuddy", available: true, active: 0, todayTokens: tokens }], recent: [], scanErrors: 0 },
  error: null,
});

async function fixture(t, options = {}) {
  const listeners = new Map();
  const calls = [];
  const mocks = {
    invoke: async (command, args) => { calls.push({ command, args }); return state(); },
    listen: async (name, callback) => {
      listeners.set(name, callback);
      return () => listeners.delete(name);
    },
    ...options,
  };
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window");
  const registrations = new Map();
  let nextId = 0;
  Object.defineProperty(globalThis, "window", { configurable: true, value: {
    __TAURI_INTERNALS__: {
      transformCallback: callback => callback,
      invoke: async (command, args) => {
        if (command === "plugin:event|listen") {
          const id = ++nextId;
          registrations.set(id, await mocks.listen(args.event, args.handler));
          return id;
        }
        if (command === "plugin:event|unlisten") {
          registrations.get(args.eventId)?.();
          registrations.delete(args.eventId);
          return;
        }
        return mocks.invoke(command, args);
      },
    },
    __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
  } });
  t.after(() => {
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow);
    else delete globalThis.window;
  });
  const { module } = await runnerImport("./src/stores/agent-watch.ts", {
    configFile: false, envFile: false,
    resolve: { alias: { "@": fileURLToPath(new URL("../src", import.meta.url)) } },
    define: { "import.meta.env.VITE_DEMO_MODE": options.demo ? '"1"' : '"0"' },
  });
  return { ...module, calls, listeners, mocks, emit: (name, payload) => listeners.get(name)?.({ payload }) };
}

test("unknown token data stays unknown while a recorded zero stays zero", async t => {
  const m = await fixture(t);
  assert.equal(m.todayTokens([]), null);
  assert.equal(m.todayTokens([{ todayTokens: null }]), null);
  assert.equal(m.formatTokens(null), "—");
  assert.equal(m.todayTokens([{ todayTokens: 0 }, { todayTokens: null }]), 0);
  assert.equal(m.todayTokens([{ todayTokens: 250 }, { todayTokens: 150 }]), 400);
});

test("a delayed initial snapshot cannot replace a newer native event", async t => {
  const pending = deferred();
  const m = await fixture(t, { invoke: () => pending.promise });
  const stop = m.watchAgents();
  await settle();
  m.emit("agent-watch-updated", state(222));
  pending.resolve(state(111));
  await settle();
  assert.equal(m.useAgentWatch.getState().snapshot.checkedAt, 222);
  const event = { id: "done", source: "workbuddy", kind: "complete", at: 222, tokens: 50, scope: "turn" };
  m.emit("agent-task-finished", event);
  assert.deepEqual(m.useAgentWatch.getState().latest, event);
  stop();
  assert.equal(m.listeners.size, 0);
});

test("failed persistence preserves settings and allows a successful retry", async t => {
  const m = await fixture(t);
  m.mocks.invoke = async () => { throw new Error("disk full"); };
  assert.equal(await m.saveWatchPreferences({ notifications: true }), false);
  assert.equal(m.useAgentWatch.getState().prefs.notifications, false);
  assert.equal(m.useAgentWatch.getState().saving, false);
  assert.ok(m.useAgentWatch.getState().error);
  m.mocks.invoke = async (_command, args) => ({ ...state(), prefs: args.prefs });
  await m.saveWatchPreferences({ notifications: true });
  assert.equal(m.useAgentWatch.getState().prefs.notifications, true);
  assert.equal(m.useAgentWatch.getState().error, null);
});

test("concurrent preference saves cannot overtake the pending write", async t => {
  const pending = deferred();
  const m = await fixture(t, { invoke: () => pending.promise });
  const first = m.saveWatchPreferences({ bubbles: false });
  assert.equal(await m.saveWatchPreferences({ enabled: false }), false);
  pending.resolve({ ...state(), prefs: { enabled: true, bubbles: false, notifications: false } });
  await first;
  assert.equal(m.useAgentWatch.getState().prefs.bubbles, false);
});

test("unmount during listener registration cleans up late subscriptions without reading state", async t => {
  const pending = deferred();
  let stopped = 0;
  const m = await fixture(t, { listen: () => pending.promise });
  const stop = m.watchAgents();
  stop();
  pending.resolve(() => stopped++);
  await settle();
  assert.equal(stopped, 2);
  assert.deepEqual(m.calls, []);
});

test("one failed registration also cleans the other subscription after it resolves", async t => {
  const pending = deferred();
  let stopped = 0;
  const m = await fixture(t, { listen: name => name === "agent-watch-updated" ? pending.promise : Promise.reject(new Error("unavailable")) });
  const stop = m.watchAgents();
  await settle();
  pending.resolve(() => stopped++);
  await settle();
  assert.equal(stopped, 1);
  assert.equal(m.useAgentWatch.getState().loading, false);
  assert.ok(m.useAgentWatch.getState().error);
  stop();
  assert.equal(stopped, 1);
});

test("demo rendering performs no native subscriptions or reads", async t => {
  const m = await fixture(t, { demo: true, listen: () => { throw new Error("must not subscribe"); } });
  m.watchAgents()();
  await settle();
  assert.deepEqual(m.calls, []);
});
