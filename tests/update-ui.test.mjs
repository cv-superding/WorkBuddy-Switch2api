import assert from "node:assert/strict";
import test from "node:test";
import { Children, isValidElement } from "react";
import { deferred, loadUpdateUi, settle } from "./helpers/update-fixture.mjs";

const release = (latest = "2.0.0") => ({ ok: true, hasUpdate: true, current: "1.0.0", latest, notes: "A release note" });

function elements(node, predicate) {
  if (!isValidElement(node)) return [];
  return [...(predicate(node) ? [node] : []), ...Children.toArray(node.props.children).flatMap(child => elements(child, predicate))];
}

function text(node) {
  if (Array.isArray(node)) return node.map(text).join("");
  if (typeof node === "string" || typeof node === "number") return String(node);
  return isValidElement(node) ? text(node.props.children) : "";
}

const button = (tree, label) => elements(tree, node => node.type.name === "Button" && text(node) === label)[0];
const calls = (fixture, name) => fixture.calls.filter(call => call.name === name);

test("privacy allows update checks and retries while hiding private network diagnostics", async t => {
  const f = await loadUpdateUi(t);
  const privateError = "proxy private-user:private-password at C:\\Users\\PrivateUser\\proxy.json";
  f.mockApi("checkUpdate", async () => { throw new Error(privateError); });
  f.setPrivacyMode(true);
  f.store.getState().show();
  await f.store.getState().check("", true);
  const dialog = f.createView(f.UpdateInstallDialog);
  let tree = dialog.render();
  assert.equal(tree.props.privacySafe, true);
  assert.equal(tree.props.open, true);
  assert.match(text(tree), /更新失败，点击重试/);
  assert.doesNotMatch(text(tree), /private-user|private-password|PrivateUser|proxy\.json/);

  f.setPrivacyMode(false);
  assert.ok(text(dialog.render()).includes(privateError));
  f.setPrivacyMode(true);
  f.mockApi("checkUpdate", async () => release());
  button(tree, "检查更新").props.onClick();
  await settle();
  tree = dialog.render();
  assert.equal(tree.props.open, true);
  assert.equal(f.store.getState().phase, "idle");
  assert.ok(button(tree, "后台下载更新"));
});

test("automatic checks wait for the foreground and only remind, with no native download", async t => {
  const f = await loadUpdateUi(t);
  f.mockApi("checkUpdate", async () => release());
  const host = f.createView(f.ApplicationUpdateHost);
  host.render();
  assert.equal(f.subscribers.size, 1);
  assert.equal(f.calls.length, 0);
  f.foreground();
  await settle();
  host.render();
  assert.equal(calls(f, "checkUpdate").length, 1);
  assert.equal(f.store.getState().open, true);
  assert.equal(calls(f, "package").length, 0);
  host.driver.unmount();
  assert.equal(f.subscribers.size, 0);
});

test("the default startup schedule checks once and disabling it prevents later checks", async t => {
  const f = await loadUpdateUi(t);
  f.storage.delete("wb-switch:update-schedule");
  let now = 1_800_000_000_000;
  t.mock.method(Date, "now", () => now);
  f.mockApi("checkUpdate", async () => ({ok:true,hasUpdate:false,current:"1.9.9"}));
  const host = f.createView(f.ApplicationUpdateHost);
  host.render();
  f.foreground();
  await settle();
  assert.equal(calls(f, "checkUpdate").length, 1);
  now += 7 * 24 * 60 * 60_000;
  f.background();
  f.foreground();
  await settle();
  assert.equal(calls(f, "checkUpdate").length, 1);
  f.storage.set("wb-switch:update-schedule", "off");
  window.dispatchEvent(new Event("wb-switch:update-schedule-change"));
  f.refresh();
  await settle();
  assert.equal(calls(f, "checkUpdate").length, 1);
});

test("a snoozed release reminds after 24 hours on foreground recovery and aborted ticks are ignored", async t => {
  const f = await loadUpdateUi(t);
  let now = 1_800_000_000_000;
  t.mock.method(Date, "now", () => now);
  f.store.setState({ info: release(), lastChecked: now });
  const host = f.createView(f.ApplicationUpdateHost);
  host.render();
  const oldSignal = f.foreground();
  host.render().props.onClose();
  assert.equal(f.store.getState().open, false);
  now += 24 * 60 * 60 * 1000 - 1;
  f.store.setState({ lastChecked: now });
  f.refresh();
  host.render();
  assert.equal(f.store.getState().open, false);
  f.background();
  now += 1;
  f.refresh(oldSignal);
  host.render();
  assert.equal(f.store.getState().open, false);
  f.foreground();
  assert.equal(f.store.getState().open, true, "recovery reminds even when release metadata is unchanged");
  assert.equal(calls(f, "package").length, 0);
});

test("background check completion waits for recovery and a stale close cannot snooze a newer release", async t => {
  const f = await loadUpdateUi(t);
  const now = Date.now();
  f.store.setState({ info: release(), lastChecked: now });
  const host = f.createView(f.ApplicationUpdateHost);
  host.render();
  f.foreground();
  const oldClose = host.render().props.onClose;
  oldClose();
  f.background();
  f.store.setState({ info: release("3.0.0") });
  host.render();
  assert.equal(f.store.getState().open, false);
  f.foreground();
  assert.equal(f.store.getState().open, true);
  oldClose();
  assert.equal(f.store.getState().open, true);
  assert.equal(f.storage.has("wb-switch:update-remind:3.0.0"), false);
  host.render().props.onClose();
  assert.ok(Number(f.storage.get("wb-switch:update-remind:3.0.0")) > now);
});

test("an automatic check failure retries after two minutes and never claims the first check is current", async t => {
  const f = await loadUpdateUi(t);
  let now = 1_800_000_000_000;
  t.mock.method(Date, "now", () => now);
  f.mockApi("checkUpdate", async () => { throw new Error("offline check"); });
  const host = f.createView(f.ApplicationUpdateHost);
  const settings = f.createView(f.UpdateSettings, { proxy: "" });
  host.render();
  f.foreground();
  await settle();
  host.render();
  assert.equal(f.store.getState().info, null);
  assert.match(text(settings.render()), /offline check/);
  assert.doesNotMatch(text(settings.render()), /当前已是最新版本/);
  now += 119_999;
  f.refresh();
  await settle();
  assert.equal(calls(f, "checkUpdate").length, 1);
  now += 1;
  f.refresh();
  await settle();
  assert.equal(calls(f, "checkUpdate").length, 2);
});

test("viewing a release checks a changed proxy draft before downloading with that successful proxy", async t => {
  const f = await loadUpdateUi(t);
  const check = deferred();
  f.mockApi("checkUpdate", () => check.promise);
  f.mockApi("package", async () => ({ version: "2.0.0", currentVersion: "1.0.0", download: async () => {}, install: async () => {}, close: async () => {} }));
  f.store.setState({ info: release(), proxy: "http://old.test" });
  const settings = f.createView(f.UpdateSettings, { proxy: "  http://draft.test  " });
  button(settings.render(), "查看新版本").props.onClick();
  await settle();
  assert.equal(f.store.getState().checking, true);
  assert.equal(f.store.getState().open, false);
  assert.deepEqual(calls(f, "checkUpdate")[0].args, ["http://draft.test", true]);
  check.resolve(release());
  await settle();
  assert.equal(f.store.getState().proxy, "http://draft.test");
  assert.equal(f.store.getState().open, true);
  assert.equal(calls(f, "package").length, 0);
  const dialog = f.createView(f.UpdateInstallDialog, { onClose: () => f.store.getState().hide() });
  const download = button(dialog.render(), "后台下载更新");
  download.props.onClick();
  download.props.onClick();
  await settle();
  assert.equal(calls(f, "package").length, 1);
  assert.deepEqual(calls(f, "package")[0].args, ["http://draft.test"]);
  assert.equal(f.store.getState().phase, "ready");
});

test("failed proxy checks stay visible and retry while prepared updates open without rechecking", async t => {
  const f = await loadUpdateUi(t);
  f.store.setState({ info: release(), proxy: "http://old.test" });
  f.mockApi("checkUpdate", async () => { throw new Error("draft proxy failed"); });
  const settings = f.createView(f.UpdateSettings, { proxy: "" });
  button(settings.render(), "查看新版本").props.onClick();
  await settle();
  assert.equal(f.store.getState().open, false);
  assert.match(text(settings.render()), /draft proxy failed/);
  assert.deepEqual(calls(f, "checkUpdate")[0].args, ["", true]);
  f.mockApi("checkUpdate", async () => release());
  button(settings.render(), f.t("settings.update.checkUpdate")).props.onClick();
  await settle();
  assert.equal(f.store.getState().proxy, "");
  assert.equal(f.store.getState().checkError, null);
  f.store.setState({ phase: "ready", proxy: "http://prepared.test", open: false });
  button(settings.render({ proxy: "http://new-draft.test" }), "查看更新进度").props.onClick();
  assert.equal(f.store.getState().open, true);
  assert.equal(f.store.getState().proxy, "http://prepared.test");
  assert.equal(calls(f, "checkUpdate").length, 2);
});

test("hiding the dialog preserves downloading and signature failure offers retry without installation", async t => {
  const f = await loadUpdateUi(t);
  const transfer = deferred();
  let report;
  let installs = 0;
  f.mockApi("package", async () => ({
    version: "2.0.0", currentVersion: "1.0.0",
    download: callback => { report = callback; return transfer.promise; },
    install: async () => { installs += 1; }, close: async () => {},
  }));
  f.store.setState({ info: release(), open: true });
  const dialog = f.createView(f.UpdateInstallDialog, { onClose: () => f.store.getState().hide() });
  dialog.render();
  assert.equal(calls(f, "package").length, 0);
  button(dialog.render(), "后台下载更新").props.onClick();
  await settle();
  report({ event: "Started", data: { contentLength: 4096 } });
  report({ event: "Progress", data: { chunkLength: 1024 } });
  button(dialog.render(), "收起并继续使用").props.onClick();
  assert.equal(f.store.getState().open, false);
  assert.equal(f.store.getState().phase, "downloading");
  const progress = f.createView(f.UpdateDownloadProgress);
  assert.equal(elements(progress.render(), node => node.props.role === "progressbar")[0].props["aria-valuenow"], 25);
  f.store.getState().show();
  report({ event: "Finished" });
  assert.equal(f.store.getState().phase, "verifying");
  assert.equal(button(dialog.render(), "立即安装"), undefined);
  assert.match(text(progress.render()), /正在校验签名/);
  transfer.reject(new Error("signature verification failed"));
  await settle();
  const failed = dialog.render();
  assert.equal(f.store.getState().phase, "error");
  assert.match(text(failed), /signature verification failed/);
  assert.ok(button(failed, "重新下载"));
  assert.equal(button(failed, "立即安装"), undefined);
  assert.equal(installs, 0);
  f.mockApi("package", async () => ({ version: "2.0.0", currentVersion: "1.0.0", download: async () => {}, install: async () => { installs += 1; }, close: async () => {} }));
  button(failed, "重新下载").props.onClick();
  await settle();
  assert.equal(f.store.getState().phase, "ready");
  assert.equal(installs, 0);
  const install = button(dialog.render(), "立即安装");
  install.props.onClick();
  install.props.onClick();
  await settle();
  assert.equal(installs, 1);
  assert.equal(f.store.getState().phase, "installed");
  assert.equal(calls(f, "relaunchApp").length, 0);
});

test("restart synchronously rejects repeat clicks, keeps failure visible, and allows retry", async t => {
  const f = await loadUpdateUi(t);
  const restarting = deferred();
  f.mockApi("relaunchApp", () => restarting.promise);
  f.store.setState({ info: release(), phase: "installed", open: true });
  let closes = 0;
  const dialog = f.createView(f.UpdateInstallDialog, { onClose: () => { closes += 1; } });
  const tree = dialog.render();
  const restart = button(tree, "立即重启");
  restart.props.onClick();
  restart.props.onClick();
  tree.props.onOpenChange(false);
  assert.equal(calls(f, "relaunchApp").length, 1);
  assert.equal(closes, 0);
  restarting.reject(new Error("restart unavailable"));
  await settle();
  assert.match(text(dialog.render()), /restart unavailable/);
  f.mockApi("relaunchApp", async () => {});
  button(dialog.render(), "立即重启").props.onClick();
  await settle();
  assert.equal(calls(f, "relaunchApp").length, 2);
});

test("release link errors can coexist with update errors and clear after a successful retry", async t => {
  const f = await loadUpdateUi(t);
  f.store.setState({ info: release(), phase: "error", error: "download offline", open: true });
  f.mockApi("openReleaseUrl", async () => { throw new Error("opener failed"); });
  const dialog = f.createView(f.UpdateInstallDialog, { onClose() {} });
  button(dialog.render(), "查看发布页").props.onClick();
  await settle();
  assert.match(text(dialog.render()), /download offline/);
  assert.match(text(dialog.render()), /opener failed/);
  f.mockApi("openReleaseUrl", async () => {});
  button(dialog.render(), "查看发布页").props.onClick();
  await settle();
  assert.doesNotMatch(text(dialog.render()), /opener failed/);
});

test("compact progress keeps the accessible numeric value and notes permit long strings to wrap", async t => {
  const f = await loadUpdateUi(t);
  f.store.setState({ phase: "downloading", received: 1024 * 1024 * 4, total: 1024 * 1024 * 8 });
  const compact = f.createView(f.UpdateDownloadProgress, { compact: true }).render();
  assert.ok(elements(compact, node => node.props.className === "sr-only").length);
  assert.equal(elements(compact, node => node.props.role === "progressbar")[0].props["aria-valuenow"], 50);
  const status = f.createView(f.UpdateStatus, { collapsed: true }).render();
  assert.equal(elements(status, node => node.type === f.UpdateDownloadProgress)[0].props.compact, true);
  assert.match(elements(status, node => node.type.name === "Button")[0].props["aria-label"], /50%/);
  const notes = "long-release-url/".repeat(100);
  const notesTree = f.createView(f.UpdateReleaseNotes, { notes }).render();
  assert.match(text(notesTree), new RegExp(notes));
  assert.ok(elements(notesTree, node => node.props.className?.includes("[overflow-wrap:anywhere]")).length);
  assert.equal(f.formatUpdateBytes(Number.NaN), "0 KB");
  assert.equal(f.formatUpdateBytes(-1), "0 KB");
});

test("language changes refresh action text without resetting update progress", async t => {
  const f = await loadUpdateUi(t);
  const settings = f.createView(f.UpdateSettings, { proxy: "" });
  const before = text(settings.render());
  f.setLang("en");
  const after = text(settings.render());
  assert.notEqual(after, before);
  assert.ok(button(settings.render(), f.t("settings.update.checkUpdate")));
  f.store.setState({ phase: "downloading", received: 1234, total: 4321 });
  const progress = f.createView(f.UpdateDownloadProgress);
  const value = elements(progress.render(), node => node.props.role === "progressbar")[0].props["aria-valuenow"];
  f.setLang("ja");
  assert.equal(elements(progress.render(), node => node.props.role === "progressbar")[0].props["aria-valuenow"], value);
  assert.equal(f.store.getState().received, 1234);
});
