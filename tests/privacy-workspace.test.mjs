import assert from "node:assert/strict";
import test from "node:test";
import { Children, isValidElement } from "react";
import { deferred, loadFrontend, settle } from "./helpers/frontend-fixture.mjs";

function find(node, matches) {
  if (!isValidElement(node)) return;
  if (matches(node)) return node;
  for (const child of Children.toArray(node.props.children)) {
    const result = find(child, matches);
    if (result) return result;
  }
}

const button = (tree, label) => find(tree, ({ props }) => props.onClick && Children.toArray(props.children).includes(label));
const message = (tree, role) => find(tree, ({ props }) => props.role === role)?.props.children;

test("privacy keeps every route outlet mounted with a stable error boundary", async t => {
  const fixture = await loadFrontend(t, { privacyPages: true });
  let privacy = false;
  const driver = fixture.createHookDriver(() => fixture.Layout({ privacy }));
  function boundary(pathname, enabled) {
    privacy = enabled;
    fixture.setLocation({ pathname });
    return find(driver.render(), node => node.type?.getDerivedStateFromError);
  }
  for (const path of ["/report", "/accounts", "/token-stats", "/credit-stats", "/settings"]) {
    const before = boundary(path, false);
    const after = boundary(path, true);
    assert.equal(after.key, before.key);
    assert.equal(after.props.privacy, true);
    assert.equal(after.props.children.type, before.props.children.type);
  }
});

test("privacy boundary makes unaudited content inert without replacing its children", async t => {
  const fixture = await loadFrontend(t, { privacyPages: true });
  const child = { privateState: "preserved" };
  let path = "/settings";
  const driver = fixture.createHookDriver(() => fixture.PrivacyWorkspaceBoundary({ path, children: child }));
  const before = driver.render();
  fixture.setPrivacyMode(true);
  const after = driver.render();
  const content = after.props.children[0];
  assert.equal(content.props.children, before.props.children[0].props.children);
  assert.equal(content.props.inert, true);
  assert.equal(content.props["aria-hidden"], true);
  assert.equal(after.props["data-privacy-blocked"], true);
  path = "/report";
  assert.equal(driver.render().props["data-privacy-blocked"], undefined);
  fixture.setPrivacyMode(false);
  path = "/settings";
  assert.equal(driver.render().props.children[0].props.inert, undefined);
});

test("privacy text retains original dimensions while hiding the original from accessibility", async t => {
  const fixture = await loadFrontend(t, { privacyPages: true });
  const driver = fixture.createHookDriver(() => fixture.PrivacyText({ children: "123,456.78", balance: true }));
  const before = driver.render();
  fixture.setPrivacyMode(true);
  const after = driver.render();
  assert.equal(after.props.children[0].props.children, before.props.children[0].props.children);
  assert.equal(after.props.children[0].props["aria-hidden"], true);
  assert.equal(after.props["data-private"], true);
  assert.equal(after.props.children[1].props.children, "••••");
});

test("privacy closes portals and clears their open state without reopening after unmasking", async t => {
  const fixture = await loadFrontend(t, { privacyPages: true });
  const changes = [];
  let options = { defaultOpen: true, onOpenChange: open => changes.push(open) };
  const driver = fixture.createHookDriver(() => fixture.usePrivacyOverlay(options));
  assert.equal(driver.render().open, true);
  driver.commit();
  fixture.setPrivacyMode(true);
  assert.equal(driver.render().open, false);
  driver.commit();
  driver.render().onOpenChange(true);
  assert.deepEqual(changes, []);
  fixture.setPrivacyMode(false);
  assert.equal(driver.render().open, false);
  options = { open: true, onOpenChange: open => changes.push(open) };
  assert.equal(driver.render().open, true);
  driver.commit();
  fixture.setPrivacyMode(true);
  assert.equal(driver.render().open, false);
  driver.commit();
  assert.deepEqual(changes, [false]);
  options = { open: true, privacySafe: true };
  assert.equal(driver.render().open, true);
});

test("diagnostics exposes safe inline copy feedback and discards late results after closing", async t => {
  const fixture = await loadFrontend(t, { privacyPages: true });
  fixture.setPrivacyMode(true);
  fixture.mockApi("getStatus", async () => ({ running: false }));
  fixture.mockApi("getAccounts", async () => { throw new Error("private-file"); });
  await fixture.store.getState().fetchAll();
  const page = fixture.createHookDriver(fixture.DiagnosticsPage);
  button(page.render(), "一键诊断").props.onClick();
  await settle();
  const preview = find(page.render(), node => node.props.checks);
  assert.equal(preview.props.checks.accounts.status, "attention");
  const dialog = fixture.createHookDriver(() => preview.type(preview.props));
  const copy = () => button(dialog.render(), "复制报告").props.onClick();
  fixture.mockApi("copyToClipboard", async () => { throw new Error("private-failure"); });
  copy();
  await settle();
  assert.equal(message(dialog.render(), "alert"), "无法写入剪贴板，请手动选取报告内容。");
  fixture.mockApi("copyToClipboard", async () => {});
  copy();
  await settle();
  assert.equal(message(dialog.render(), "status"), "已复制诊断报告");
  assert.doesNotMatch(fixture.calls.find(c => c.name === "copyToClipboard").args[0], /private-/);
  const pending = deferred();
  fixture.mockApi("copyToClipboard", () => pending.promise);
  copy();
  dialog.render().props.onOpenChange(false);
  pending.resolve();
  await settle();
  assert.equal(message(dialog.render(), "status"), undefined);
});

test("private report keeps period, source and portrait, clears alias and reports download results inline", async t => {
  const fixture = await loadFrontend(t, { privacyPages: true });
  fixture.mockApi("getTokenStatistics", async () => ({
    generatedAt: +new Date(2026, 0, 1, 12),
    sources: [{ source: "workbuddy", parseErrors: 0, summary: { records: 1 },
      daily: [{ key: "2025-12-28", input: 4, output: 1, records: 1, cacheRead: 0, cacheWrite: 0 }] }],
  }));
  const driver = fixture.createHookDriver(fixture.ReportPage);
  const words = [];
  const canvas = { getContext: () => ({
    fillText: word => words.push(word), fillRect() {}, save() {}, beginPath() {}, arc() {}, clip() {}, restore() {},
  }), toDataURL: () => "data:image/png;base64,AA==" };
  function render() {
    const tree = driver.render();
    const image = find(tree, node => node.type === "canvas");
    if (image) image.props.ref.current = canvas;
    driver.commit();
    return tree;
  }
  const initial = render();
  await settle();
  find(initial, node => node.props.label === "报告周期").props.onChange("lastWeek");
  find(initial, node => node.props.label === "Token 数据来源").props.onChange("workbuddy");
  find(initial, node => node.props.value === "wide" && node.props.onValueChange).props.onValueChange("portrait");
  const alias = tree => find(tree, node => node.props.placeholder === "留空为匿名");
  alias(initial).props.onChange({ target: { value: "Sky" } });
  render();
  assert.ok(words.includes("Sky"));
  words.length = 0;
  fixture.setPrivacyMode(true);
  render();
  const hidden = render();
  assert.equal(alias(hidden), undefined);
  assert.equal(find(hidden, node => node.props.label === "报告周期").props.value, "lastWeek");
  assert.equal(find(hidden, node => node.props.label === "Token 数据来源").props.value, "workbuddy");
  assert.deepEqual([canvas.width, canvas.height], [1080, 1350]);
  assert.ok(words.length && !words.includes("Sky"));
  const anchor = { click() { throw new Error("private-path"); } };
  const original = Object.getOwnPropertyDescriptor(globalThis, "document");
  Object.defineProperty(globalThis, "document", { configurable: true, value: { createElement: () => anchor } });
  t.after(() => original ? Object.defineProperty(globalThis, "document", original) : delete globalThis.document);
  await button(hidden, "保存 PNG").props.onClick();
  assert.equal(message(render(), "alert"), "保存失败，请选择 PNG 文件并重试");
  anchor.click = () => {};
  await button(render(), "保存 PNG").props.onClick();
  assert.equal(message(render(), "status"), "已请求下载 PNG 图片");
  assert.equal(anchor.download, "AI-2025-12-22-2025-12-28.png");
  fixture.setPrivacyMode(false);
  assert.equal(alias(render()).props.value, "");
});
