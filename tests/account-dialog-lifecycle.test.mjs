import assert from "node:assert/strict";
import test from "node:test";
import { Children, isValidElement } from "react";
import { deferred, loadAccountDialogs, settle } from "./helpers/account-dialog-fixture.mjs";

function elements(node, predicate) {
  if (!isValidElement(node)) return [];
  return [...(predicate(node) ? [node] : []), ...Children.toArray(node.props.children).flatMap((child) => elements(child, predicate))];
}
function text(node) {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (!isValidElement(node)) return "";
  return Children.toArray(node.props.children).map(text).join(" ");
}
const button = (tree, label) => elements(tree, (node) => (node.type === "button" || node.type.name === "Button") && text(node).includes(label))[0];
const content = (tree) => elements(tree, (node) => node.type.name === "DialogContent")[0];
const input = (tree) => elements(tree, (node) => node.type === "input" && node.props.type === "file")[0];
const preview = (index, nickname) => ({ index, nickname, uid: nickname, valid: true, exists: false, fields: [] });
const account = (id, edition = "domestic") => ({ id, edition, uid: id, nickname: id });
const session = (id) => ({ id, title: id, user_id: "source", cwd: "", isPlayground: true });

async function importSetup(t) {
  const fixture = await loadAccountDialogs(t);
  const parses = [];
  fixture.mockApi("previewImportAccounts", (body) => {
    const request = deferred(); parses.push({ body, ...request }); return request.promise;
  });
  fixture.mockApi("importAccounts", async () => ({ imported: 1, skipped: 0, overwritten: 0 }));
  const changes = [];
  const view = fixture.createView(fixture.ImportAccountsDialog, { open: true, onOpenChange: (open) => changes.push(open) });
  view.render();
  const choose = (name) => input(view.render()).props.onChange({ target: { files: [{ name }], value: name } });
  return { ...fixture, view, choose, parses, changes };
}

test("import keeps B preview/indexes paired with B text when A parsing finishes last", async (t) => {
  const f = await importSetup(t);
  f.choose("a.json"); f.readers[0].complete("A");
  f.choose("b.json"); f.readers[1].complete("B");
  f.parses[1].resolve({ accounts: [preview(7, "B-account")] }); await settle();
  f.parses[0].resolve({ accounts: [preview(2, "A-account")] }); await settle();
  assert.match(text(f.view.render()), /B-account/);
  assert.doesNotMatch(text(f.view.render()), /A-account/);
  await button(f.view.render(), "导入勾选账号").props.onClick();
  assert.deepEqual(f.calls.find((call) => call.name === "importAccounts").args, ["B", [7]]);
});

test("choosing another file immediately clears the old import preview before its read completes", async (t) => {
  const f = await importSetup(t);
  f.choose("a.json"); f.readers[0].complete("A");
  f.parses[0].resolve({ accounts: [preview(1, "A-account")] }); await settle();
  f.choose("b.json");
  assert.doesNotMatch(text(f.view.render()), /A-account/);
  assert.equal(button(f.view.render(), "导入勾选账号").props.disabled, true);
});

test("import close/reopen invalidates both pending FileReader and parser callbacks", async (t) => {
  const f = await importSetup(t);
  f.choose("a.json"); f.readers[0].complete("A");
  f.view.render().props.onOpenChange(false);
  f.view.render({ open: false }); f.view.render({ open: true });
  f.choose("b.json");
  f.parses[0].resolve({ accounts: [preview(1, "A-account")] }); await settle();
  assert.doesNotMatch(text(f.view.render()), /A-account/);
  f.view.render().props.onOpenChange(false);
  f.view.render({ open: false }); f.view.render({ open: true });
  f.readers[1].complete("B"); await settle();
  assert.equal(f.parses.length, 1, "closed file reads must not create a parser request");
});

test("an import operation synchronously locks file choice/options and rejects duplicate submit/close", async (t) => {
  const f = await importSetup(t);
  const pending = deferred(); f.mockApi("importAccounts", () => pending.promise);
  f.choose("a.json"); f.readers[0].complete("A");
  f.parses[0].resolve({ accounts: [preview(1, "A-account")] }); await settle();
  const oldTree = f.view.render();
  const submit = button(oldTree, "导入勾选账号").props.onClick;
  const first = submit(); const second = submit();
  assert.equal(f.calls.filter((call) => call.name === "importAccounts").length, 1);
  const busyTree = f.view.render();
  assert.equal(input(busyTree).props.disabled, true);
  assert.equal(button(busyTree, "取消全选").props.disabled, true);
  assert.equal(elements(busyTree, (node) => node.type === "input" && node.props.type === "checkbox")[0].props.disabled, true);
  busyTree.props.onOpenChange(false);
  assert.deepEqual(f.changes, []);
  input(oldTree).props.onChange({ target: { files: [{ name: "b.json" }], value: "b" } });
  assert.equal(f.readers.length, 1, "even a stale file handler must honor the operation lock");
  pending.resolve({ imported: 1, skipped: 0, overwritten: 0 }); await Promise.all([first, second]);
});

async function oauthSetup(t) {
  const fixture = await loadAccountDialogs(t);
  const starts = []; const polls = []; let reconciles = 0;
  fixture.mockApi("oauthStart", (edition) => {
    const request = deferred(); starts.push({ edition, ...request }); return request.promise;
  });
  fixture.mockApi("oauthStatus", (id) => {
    const request = deferred(); polls.push({ id, ...request }); return request.promise;
  });
  fixture.store.setState({ reconcileAccounts: async () => { reconciles++; } });
  const changes = [];
  const view = fixture.createView(fixture.OAuthLoginDialog, { open: true, edition: "domestic", onOpenChange: (open) => changes.push(open) });
  view.render();
  const start = () => button(view.render(), "开始扫码登录").props.onClick();
  return { ...fixture, view, start, starts, polls, changes, reconciles: () => reconciles };
}

test("completed OAuth stops waiting and reports a failed account list reload", async (t) => {
  const f = await oauthSetup(t);
  const reloaded = [];
  f.store.setState({ reconcileAccounts: async (ids) => { reloaded.push(ids); throw new Error("offline"); } });
  const opening = f.start();
  f.starts[0].resolve({ loginId: "login", verificationUri: "https://mock.invalid/login" }); await opening;
  f.view.render();
  f.polls[0].resolve({ done: true, result: account("renewed") }); await settle();
  const message = text(f.view.render());
  assert.doesNotMatch(message, /正在等待扫码/);
  assert.match(message, /renewed/);
  assert.match(message, /账号列表/);
  assert.deepEqual(reloaded, [["renewed"]]);
  assert.equal(f.timers.size, 0);
});

test("a closed domestic OAuth start cannot replace a reopened international session", async (t) => {
  const f = await oauthSetup(t);
  const old = f.start();
  f.view.render().props.onOpenChange(false);
  f.view.render({ open: false }); f.view.render({ open: true, edition: "international" });
  const latest = f.start();
  f.starts[1].resolve({ loginId: "intl", verificationUri: "https://mock.invalid/international" }); await latest;
  f.view.render();
  f.starts[0].resolve({ loginId: "cn", verificationUri: "https://mock.invalid/domestic" }); await old;
  assert.match(text(f.view.render()), /mock.invalid\/international/);
  assert.doesNotMatch(text(f.view.render()), /mock.invalid\/domestic/);
  assert.deepEqual(f.opened.map((args) => args[0]), ["https://mock.invalid/international"]);
  assert.deepEqual(f.polls.map((poll) => poll.id), ["intl"]);
});

test("changing OAuth edition while open cancels its session and resets the displayed login", async (t) => {
  const f = await oauthSetup(t);
  const start = f.start();
  f.starts[0].resolve({ loginId: "cn", verificationUri: "https://mock.invalid/domestic" }); await start;
  f.view.render();
  const tree = f.view.render({ edition: "international" });
  assert.doesNotMatch(text(tree), /mock.invalid\/domestic/);
  assert.ok(button(tree, "开始扫码登录"));
  f.polls[0].resolve({ done: false }); await settle();
  assert.equal(f.timers.size, 0, "an invalidated poll must not schedule another request");
});

test("a stale OAuth poll does not reconcile accounts, schedule retries or update a new dialog", async (t) => {
  const f = await oauthSetup(t);
  const start = f.start();
  f.starts[0].resolve({ loginId: "cn", verificationUri: "https://mock.invalid/domestic" }); await start;
  f.view.render();
  assert.equal(f.polls.length, 1);
  f.view.render().props.onOpenChange(false);
  f.view.render({ open: false }); f.view.render({ open: true, edition: "international" });
  f.polls[0].resolve({ done: true, result: account("old") }); await settle();
  assert.equal(f.reconciles(), 0);
  assert.doesNotMatch(text(f.view.render()), /登录成功/);
  assert.equal(f.timers.size, 0);
});

test("OAuth unmount disposes late starts without opening a browser or starting polling", async (t) => {
  const f = await oauthSetup(t);
  const pending = f.start();
  f.view.driver.unmount();
  f.starts[0].resolve({ loginId: "unmounted", verificationUri: "https://mock.invalid/unmounted" }); await pending;
  assert.deepEqual(f.opened, []);
  assert.equal(f.timers.size, 0);
  assert.equal(f.polls.length, 0);
});

async function switchSetup(t) {
  const fixture = await loadAccountDialogs(t);
  const sessions = [];
  fixture.mockApi("listSessions", (edition) => {
    const request = deferred(); sessions.push({ edition, ...request }); return request.promise;
  });
  fixture.mockApi("switchProgress", async () => ({ message: "" }));
  fixture.mockApi("switchAccount", async () => ({ ok: true }));
  const changes = [];
  const view = fixture.createView(fixture.SwitchAccountDialog, { open: true, account: account("a"), onOpenChange: (open) => changes.push(open) });
  view.render();
  return { ...fixture, view, sessions, changes };
}

test("an older switch session list cannot replace the newly selected edition's sessions", async (t) => {
  const f = await switchSetup(t);
  f.view.render({ account: account("b", "international") });
  f.sessions[1].resolve({ sessions: [session("intl-session")], current: "intl-source" }); await settle();
  f.sessions[0].resolve({ sessions: [session("cn-session")], current: "cn-source" }); await settle();
  const share = elements(f.view.render(), (node) => node.type.name === "Switch")[0];
  share.props.onCheckedChange(false);
  elements(f.view.render(), (node) => node.type.name === "Switch")[1].props.onCheckedChange(true);
  elements(f.view.render(), (node) => node.type === "button" && node.props["aria-label"] === "展开任务")[0].props.onClick();
  assert.deepEqual(elements(f.view.render(), (node) => node.type.name === "SessionPickRow").map((node) => node.props.session.id), ["intl-session"]);
});

test("switching an international account requests the international client edition", async (t) => {
  const f = await switchSetup(t);
  f.view.render({ account: account("ai-account", "international") });
  f.sessions[1].resolve({ sessions: [], current: "ai-account" });
  await settle();

  let submitted;
  f.mockApi("switchAccount", async (args) => {
    submitted = args;
    return { ok: true };
  });
  await button(f.view.render(), "确认切换").props.onClick();

  assert.equal(submitted?.accountId, "ai-account");
  assert.equal(submitted?.edition, "international");
});

test("busy switch rejects escape/outside close and duplicate submits even through stale handlers", async (t) => {
  const f = await switchSetup(t);
  f.sessions[0].resolve({ sessions: [], current: "source" }); await settle();
  const pending = deferred(); f.mockApi("switchAccount", () => pending.promise);
  const submit = button(f.view.render(), "确认切换").props.onClick;
  const first = submit(); const second = submit();
  assert.equal(f.calls.filter((call) => call.name === "switchAccount").length, 1);
  const tree = f.view.render();
  tree.props.onOpenChange(false);
  assert.deepEqual(f.changes, [], "Radix escape/outside close must not dismiss an active switch");
  for (const name of ["onEscapeKeyDown", "onInteractOutside"]) {
    let prevented = false;
    content(tree).props[name]?.({ preventDefault() { prevented = true; } });
    assert.equal(prevented, true, `${name} must be prevented while busy`);
  }
  f.view.render({ open: false });
  const reopened = f.view.render({ open: true, account: account("b", "international") });
  assert.equal(button(reopened, "切换中").props.disabled, true, "prop reopen must not clear an active operation lock");
  pending.resolve({ ok: true }); await Promise.all([first, second]);
});

test("switch progress polling is busy-only, serial and survives a failed poll without leaking after close", async (t) => {
  const f = await switchSetup(t);
  assert.equal(f.calls.filter((call) => call.name === "switchProgress").length, 0);
  assert.equal(f.timers.size, 0, "an idle dialog must not run a progress timer");
  f.sessions[0].resolve({ sessions: [], current: "source" }); await settle();
  const operation = deferred(); const progress = [];
  f.mockApi("switchAccount", () => operation.promise);
  f.mockApi("switchProgress", () => { const request = deferred(); progress.push(request); return request.promise; });
  const switching = button(f.view.render(), "确认切换").props.onClick();
  f.view.render();
  assert.equal(progress.length, 1);
  assert.equal(f.timers.size, 0, "do not schedule the next poll until this request finishes");
  progress[0].reject(new Error("mock progress failure")); await settle();
  assert.equal(f.timers.size, 1);
  const [id, tick] = [...f.timers.entries()][0]; f.timers.delete(id); tick();
  assert.equal(progress.length, 2);
  operation.resolve({ ok: true }); await switching;
  f.view.render({ open: false });
  progress[1].resolve({ progress: "old progress" }); await settle();
  assert.equal(f.timers.size, 0);
  assert.doesNotMatch(text(f.view.render()), /old progress/);
});

test("closed switch session responses cannot populate a later session", async (t) => {
  const f = await switchSetup(t);
  f.view.render({ open: false });
  f.view.render({ open: true, account: account("b") });
  f.sessions[0].resolve({ sessions: [session("old-session")], current: "old-source" }); await settle();
  assert.equal(button(f.view.render(), "确认切换").props.disabled, true, "current session lookup is still loading");
  f.sessions[1].resolve({ sessions: [], current: "new-source" }); await settle();
  assert.equal(button(f.view.render(), "确认切换").props.disabled, false);
});
