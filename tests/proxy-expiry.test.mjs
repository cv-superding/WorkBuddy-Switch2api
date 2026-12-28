import assert from "node:assert/strict";
import test from "node:test";
import { all, button, calls, change, config, deferred, input, loadProxyPage, settle, text } from "./helpers/proxy-fixture.mjs";

const deadline = "2099-12-31";
const settings = { enabled: true, deadline, low_credit_threshold: 0 };
const savedConfig = (accounts = ["d1"], priority = settings) => {
  const cfg = config();
  for (const edition of ["domestic", "international"]) {
    Object.assign(cfg[edition], { accounts, expiry_priority: priority });
  }
  return cfg;
};
const fixture = (t, overrides = {}) => loadProxyPage(t, { getProxyConfig: async () => savedConfig(), ...overrides });
const snapshot = (total, patch = {}) => ({
  ok: true, key: "domestic:" + deadline, deadline, scanned_at: Date.now(),
  selected_uids: ["d1"], low_credit_threshold: 0,
  accounts: [{ account_id: "d1", total_expiring: total, buckets: [{ day: Date.now(), total, packages: [] }] }], ...patch,
});
const preview = (model, patch = {}) => ({
  ok: true, edition: "domestic", selected_uids: ["d1"], ...settings, next_uid: "d1",
  active: [{ uid: "d1", model }], frozen: {}, ...patch,
});
const flush = async (f) => { await settle(); f.render(); };
const click = (f, label) => button(f.tree, label).props.onClick();
const open = async (f) => { click(f, "临期优先"); f.render(); await flush(f); };
const close = (f) => { click(f, "关闭"); f.render(); };
const setValue = (f, field, value) => { change(input(f.tree, "proxy-expiry-" + field + "-domestic"), value); f.render(); };
const scan = (f) => click(f, "扫描临期");
const assertBlocked = (f) => {
  assert.equal(button(f.tree, "扫描临期").props.disabled, true);
  assert.match(text(f.tree), /请先.*保存/);
  scan(f);
  assert.equal(calls(f, "scanProxyExpiryPriority").length, 0);
};

test("expiry settings preserve a custom threshold and require saving changes before a scan, including zero", async (t) => {
  const f = await fixture(t, { getProxyConfig: async () => savedConfig(["d1"], { ...settings, low_credit_threshold: 12.75 }) });
  await click(f, "保存"); f.render();
  assert.equal(calls(f, "saveProxyEditionConfig")[0].args[1].expiry_priority.low_credit_threshold, 12.75);
  await open(f);
  setValue(f, "deadline", "2099-12-30"); assertBlocked(f);
  setValue(f, "deadline", deadline);
  setValue(f, "threshold", "0"); assertBlocked(f);
  close(f); await click(f, "保存"); f.render();
  const saved = calls(f, "saveProxyEditionConfig")[1].args[1];
  assert.deepEqual(saved.expiry_priority, settings);
  assert.equal("importRevision" in saved, false);
  await open(f);
  assert.equal(input(f.tree, "proxy-expiry-threshold-domestic").props.value, 0);
  assert.match(text(f.tree), /单包余额必须大于阈值/);
  scan(f); await flush(f);
  assert.deepEqual(calls(f, "scanProxyExpiryPriority")[0].args, ["domestic", deadline, ["d1"], 0]);
});

test("expiry validation blocks blank, negative, and nonfinite thresholds and impossible dates", async (t) => {
  const f = await fixture(t);
  for (const value of ["", "-1", "1e999"]) {
    await open(f); setValue(f, "threshold", value); assertBlocked(f);
    assert.match(text(f.tree), /必须是非负数/);
    close(f); await click(f, "保存"); f.render();
  }
  await open(f); setValue(f, "threshold", "0"); setValue(f, "deadline", "2099-02-30"); assertBlocked(f);
  close(f); await click(f, "保存"); f.render();
  assert.equal(calls(f, "saveProxyEditionConfig").length, 0);
});

test("all accounts and an empty explicit list are distinct. Scans send [] and default 50 only after saving all", async (t) => {
  const f = await fixture(t, { getProxyConfig: async () => savedConfig(["d1"], { enabled: true, deadline }) });
  all(f.tree, (n) => n.props?.["aria-label"] === "参与反代")[0].props.onCheckedChange(false); f.render();
  await open(f); assertBlocked(f); close(f);
  all(f.tree, (n) => n.props?.id === "proxy-all")[0].props.onCheckedChange(true); f.render();
  await open(f); assertBlocked(f); close(f);
  assert.equal(calls(f, "getProxyExpiryPrioritySnapshot").length, 0);
  await click(f, "保存"); f.render(); await open(f); scan(f); await flush(f);
  assert.deepEqual(calls(f, "scanProxyExpiryPriority")[0].args, ["domestic", deadline, [], 50]);
});

test("a duplicate scan is ignored and a late snapshot cannot replace a fresh scan. Failure keeps the last valid result", async (t) => {
  const read = deferred(), pending = deferred();
  const f = await fixture(t, { getProxyExpiryPrioritySnapshot: () => read.promise, scanProxyExpiryPriority: () => pending.promise });
  await open(f); scan(f); scan(f); f.render();
  assert.equal(calls(f, "scanProxyExpiryPriority").length, 1);
  assert.equal(button(f.tree, "扫描临期").props.disabled, true);
  pending.resolve(snapshot(123)); await flush(f);
  read.resolve(snapshot(456)); await flush(f);
  assert.match(text(f.tree), /临期共 123/);
  assert.doesNotMatch(text(f.tree), /临期共 456/);
  f.api.handlers.scanProxyExpiryPriority = async () => { throw new Error("mock account query failed"); };
  scan(f); await flush(f);
  assert.match(text(f.tree), /扫描失败.*mock account query failed/);
  assert.match(text(f.tree), /临期共 123/);
  assert.equal(button(f.tree, "扫描临期").props.disabled, false);
});

test("late reads and scans are ignored across dialog close, selection changes, and edition switches", async (t) => {
  const first = deferred(), second = deferred(), third = deferred();
  const f = await fixture(t, { getProxyExpiryPrioritySnapshot: () => first.promise, scanProxyExpiryPriority: () => second.promise });
  await open(f); close(f);
  f.api.handlers.getProxyExpiryPrioritySnapshot = async () => snapshot(234);
  await open(f); first.reject(new Error("old read")); await flush(f);
  assert.match(text(f.tree), /临期共 234/);
  assert.doesNotMatch(text(f.tree), /old read/);
  scan(f); close(f); await open(f);
  second.resolve(snapshot(345)); await flush(f);
  assert.doesNotMatch(text(f.tree), /临期共 345/);
  f.api.handlers.scanProxyExpiryPriority = () => third.promise;
  scan(f); setValue(f, "threshold", "1");
  third.reject(new Error("old threshold")); await flush(f);
  assert.doesNotMatch(text(f.tree), /old threshold|临期共 234/);
  const oldEdition = deferred();
  setValue(f, "threshold", "0"); await flush(f);
  f.api.handlers.scanProxyExpiryPriority = () => oldEdition.promise;
  scan(f); f.setEdition("international"); await flush(f);
  f.api.handlers.getProxyExpiryPrioritySnapshot = async () => snapshot(567, { key: "international:" + deadline });
  await open(f); oldEdition.reject(new Error("old edition")); await flush(f);
  assert.match(text(f.tree), /临期共 567/);
  assert.doesNotMatch(text(f.tree), /old edition|临期共 234/);
});

test("stale, legacy, and mismatched snapshots cannot be shown, including changes from another window", async (t) => {
  const f = await fixture(t);
  for (const patch of [{ scanned_at: Date.now() - 300_000 }, { key: "international:" + deadline },
    { low_credit_threshold: 50 }, { selected_uids: [] }, { selected_uids: undefined }, { deadline: "2098-12-31" }]) {
    f.api.handlers.getProxyExpiryPrioritySnapshot = async () => snapshot(789, patch);
    await open(f);
    assert.doesNotMatch(text(f.tree), /临期共 789/);
    close(f);
  }
});

test("an open ranking expires after five minutes and a superseded timer cannot clear a newer result", async (t) => {
  const f = await fixture(t, { getProxyExpiryPrioritySnapshot: async () => snapshot(111), scanProxyExpiryPriority: async () => snapshot(222) });
  const timers = [];
  window.setTimeout = (call, delay) => timers.push({ call, delay });
  await open(f);
  assert.match(text(f.tree), /临期共 111/);
  assert.ok(timers[0].delay > 290_000 && timers[0].delay <= 300_000);
  scan(f); await flush(f);
  timers[0].call(); f.render();
  assert.match(text(f.tree), /临期共 222/);
  timers[1].call(); f.render();
  assert.match(text(f.tree), /暂无有效快照/);
  assert.doesNotMatch(text(f.tree), /临期共 222/);
});

test("preview data is isolated by edition, saved settings, and request order", async (t) => {
  const pending = deferred();
  const f = await fixture(t, {
    getAccounts: async () => ({ accounts: ["domestic", "international"].map((edition) => ({
      id: edition, uid: "d1", nickname: edition + " account", group: "proxy", edition,
    })) }),
    getProxyExpiryPriorityPreview: () => pending.promise,
  });
  const refresh = async () => {
    all(f.tree, (n) => n.props?.["aria-label"] === "刷新选中状态标识")[0].props.onClick(); await flush(f);
  };
  f.api.handlers.getProxyExpiryPriorityPreview = async () => preview("new-model");
  await refresh(); pending.resolve(preview("old-model")); await flush(f);
  assert.match(text(f.tree), /new-model/); assert.doesNotMatch(text(f.tree), /old-model/);
  for (const patch of [{ edition: "international" }, { selected_uids: [] }, { low_credit_threshold: 50 }]) {
    f.api.handlers.getProxyExpiryPriorityPreview = async () => preview("foreign-model", patch);
    await refresh(); assert.doesNotMatch(text(f.tree), /foreign-model|下一个优选/);
  }
  const late = deferred();
  f.api.handlers.getProxyExpiryPriorityPreview = () => late.promise;
  await refresh();
  f.api.handlers.getProxyExpiryPriorityPreview = async () => preview("intl-model", { edition: "international" });
  f.setEdition("international"); await flush(f); await flush(f);
  late.resolve(preview("domestic-model")); await flush(f);
  assert.match(text(f.tree), /intl-model/); assert.doesNotMatch(text(f.tree), /domestic-model/);
});
