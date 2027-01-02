import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { createGithubBrowserLogin } } = await runnerImport("./src/lib/github-browser-login.ts", { configFile: false });
const settle = () => new Promise(resolve => setImmediate(resolve));
const state = (phase, id = "session") => ({ id, phase, userCode: phase === "authorizing" ? "ABCD-1234" : null, browserOpened: true });

test("browser authorization polls serially, shares repeated clicks and verifies only after completion", async () => {
  const tasks = []; const updates = []; const commands = []; let verified = 0; let poll;
  const controller = createGithubBrowserLogin({
    invoke: async (name, args) => {
      commands.push({ name, args });
      if (name === "start_companion_github_login") return state("starting");
      return new Promise(resolve => { poll = resolve; });
    },
    schedule: task => { tasks.push(task); return tasks.length; }, unschedule() {},
    onUpdate: next => updates.push(next), onComplete: () => verified++,
  });
  await Promise.all([controller.start(), controller.start()]);
  assert.equal(commands.length, 1);
  tasks.shift()(); await settle();
  assert.equal(commands.length, 2);
  assert.equal(tasks.length, 0, "a pending poll must not schedule overlapping reads");
  poll(state("authorizing")); await settle();
  assert.equal(updates.at(-1).userCode, "ABCD-1234");
  assert.equal(verified, 0);
  tasks.shift()(); await settle(); poll(state("complete")); await settle();
  assert.equal(verified, 1);
  assert.equal(tasks.length, 0);
});

test("closing during a slow authorization start cancels its native process and ignores the late result", async () => {
  let finish; const updates = []; const cancelled = []; let verified = 0;
  const controller = createGithubBrowserLogin({
    invoke: (name, args) => name === "start_companion_github_login" ? new Promise(resolve => { finish = resolve; }) : (cancelled.push(args.id), Promise.resolve()),
    onUpdate: state => updates.push(state), onComplete: () => verified++,
  });
  const pending = controller.start(); controller.cancel(); finish(state("complete", "old")); await pending;
  assert.equal(verified, 0); assert.equal(updates.length, 1); assert.deepEqual(cancelled, ["old"]);
});

test("a cancelled in-flight poll cannot unlock the pet and failures can be retried", async () => {
  let finish; let attempt = 0; let verified = 0; const tasks = []; const updates = [];
  const controller = createGithubBrowserLogin({
    invoke: async name => {
      if (name === "start_companion_github_login") { if (++attempt === 1) throw new Error("offline"); return state("authorizing"); }
      if (name === "get_companion_github_login") return new Promise(resolve => { finish = resolve; });
    }, schedule: task => { tasks.push(task); return tasks.length; }, unschedule() {},
    onUpdate: next => updates.push(next), onComplete: () => verified++,
  });
  await controller.start(); assert.equal(updates.at(-1).phase, "failed");
  await controller.start(); tasks.shift()(); await settle(); controller.cancel(); finish(state("complete")); await settle();
  assert.equal(verified, 0); assert.equal(tasks.length, 0);
});
