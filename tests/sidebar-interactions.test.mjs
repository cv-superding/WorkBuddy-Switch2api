import assert from "node:assert/strict";
import test from "node:test";
import { Children, isValidElement } from "react";
import { deferred, loadFrontend, settle } from "./helpers/frontend-fixture.mjs";

function elements(node, predicate) {
  if (!isValidElement(node)) return [];
  return [
    ...(predicate(node) ? [node] : []),
    ...Children.toArray(node.props.children).flatMap((child) => elements(child, predicate)),
  ];
}

test("the dog button collapses and expands the desktop sidebar", async (t) => {
  const fixture = await loadFrontend(t);
  fixture.store.setState({ accounts: [], status: { running: false, version: "test" } });
  const driver = fixture.createHookDriver(fixture.Layout);

  const expanded = driver.render();
  const aside = elements(expanded, (node) => node.type === "aside")[0];
  assert.match(aside.props.className, /min-\[900px\]:w-\[192px\]/);
  const collapse = elements(expanded, (node) => node.props["aria-label"] === "app.collapseSidebar")[0];
  assert.ok(collapse, "dog mark is an accessible sidebar toggle");
  collapse.props.onClick();

  const collapsed = driver.render();
  const collapsedAside = elements(collapsed, (node) => node.type === "aside")[0];
  assert.match(collapsedAside.props.className, /min-\[900px\]:w-16/);
  assert.ok(elements(collapsed, (node) => node.props["aria-label"] === "app.expandSidebar")[0]);
});

function renderAndCommit(driver) {
  const tree = driver.render();
  driver.commit();
  return tree;
}

test("a compact window opens labelled navigation and keeps its wide-window preference separate", async t => {
  const fixture = await loadFrontend(t);
  fixture.mockApi("getStatus", async () => ({ running: false }));
  let width = 820;
  window.matchMedia = query => ({ matches: width >= (query.includes("40rem") ? 640 : 900) });
  const writes = [];
  localStorage.setItem = (...args) => writes.push(args);
  const driver = fixture.createHookDriver(fixture.Layout);
  function render() {
    const tree = renderAndCommit(driver);
    const find = predicate => elements(tree, predicate)[0]?.props;
    return {
      toggle: find(node => node.props["aria-controls"] === "app-nav"),
      nav: find(node => node.props.id === "app-nav"),
      panel: find(node => node.type === "aside"),
      content: find(node => node.type === "main"),
      label: find(node => node.type === "span" && node.props.children === "nav.settings"),
      backdrop: find(node => node.type === "div" && node.props["aria-hidden"] && node.props.onClick),
    };
  }
  function resize(next) {
    width = next;
    window.dispatchEvent(new Event("resize"));
    render(); // Crossing a breakpoint dismisses an open menu in the next commit.
    return render();
  }
  const initial = render();
  assert.equal(initial.toggle["aria-expanded"], false);
  assert.match(initial.panel.className, /\bw-16\b/);
  assert.match(initial.label.className, /sr-only/);
  initial.toggle.onClick();
  const open = render();
  assert.equal(open.toggle["aria-expanded"], true);
  assert.match(open.panel.className, /absolute/);
  assert.match(open.panel.className, /w-\[214px\]/);
  assert.doesNotMatch(open.label.className ?? "", /sr-only|hidden/);
  assert.equal(open.content.inert, true);
  window.dispatchEvent(Object.assign(new Event("keydown"), { key: "Escape" }));
  assert.equal(render().content.inert, false);
  render().toggle.onClick();
  render().backdrop.onClick();
  assert.equal(render().toggle["aria-expanded"], false);
  render().toggle.onClick();
  render().nav.onClick({ target: { closest: () => ({}) } });
  assert.equal(render().toggle["aria-expanded"], false);
  assert.deepEqual(writes, []);

  const wide = resize(900);
  assert.equal(wide.toggle["aria-expanded"], true);
  wide.toggle.onClick();
  assert.equal(render().toggle["aria-expanded"], false);
  resize(899).toggle.onClick();
  assert.equal(render().content.inert, true);
  const mobile = resize(639);
  assert.equal(mobile.toggle["aria-expanded"], false);
  mobile.toggle.onClick();
  assert.equal(render().toggle["aria-expanded"], true);
  assert.equal(render().backdrop, undefined);
  assert.equal(resize(900).toggle["aria-expanded"], false);
  assert.deepEqual(writes, [["wb-switch.sidebar-collapsed", "1"]]);
});

test("Windows controls keep drag separate, ignore stale resize responses and restore a native caption on failure", async t => {
  const fixture = await loadFrontend(t);
  const first = deferred();
  const calls = [];
  Object.assign(fixture.mockWindow, {
    setDecorations: async enabled => calls.push(enabled),
    isMaximized: () => first.promise,
    minimize: async () => calls.push("minimize"),
    toggleMaximize: async () => calls.push("toggle"),
    close: async () => calls.push("close"),
  });
  const driver = fixture.createHookDriver(fixture.WindowsTitleBar);
  const render = () => renderAndCommit(driver);
  const buttons = () => elements(render(), node => node.type === "button");
  assert.equal(render(), null);
  await settle();
  const bar = render();
  assert.equal(elements(bar, node => node.props["data-tauri-drag-region"]).length, 1);
  assert.equal(buttons().length, 3);
  for (const button of buttons()) {
    assert.equal(button.props["data-tauri-drag-region"], undefined);
    button.props.onClick();
  }
  assert.deepEqual(calls, [false, "minimize", "toggle", "close"]);
  fixture.mockWindow.isMaximized = async () => true;
  window.dispatchEvent(new Event("resize"));
  await settle();
  first.resolve(false);
  await settle();
  assert.equal(buttons()[1].props["aria-label"], "还原窗口");
  fixture.mockWindow.minimize = async () => { throw new Error("denied"); };
  buttons()[0].props.onClick();
  await settle();
  assert.equal(calls.at(-1), true);
  assert.equal(render(), null);
});

test("the bottom account and version block opens account management", async (t) => {
  const fixture = await loadFrontend(t);
  fixture.store.setState({
    accounts: [{ id: "saved", uid: "u1", nickname: "Saved" }],
    status: { running: false, version: "test-version", current: { uid: "u1" } },
  });
  const driver = fixture.createHookDriver(() => fixture.UpdateCenter({ running: false }));
  const tree = driver.render();
  const section = elements(tree, (node) => node.type === "section")[0];
  assert.equal(section.props.title, "Saved · vtest-version");
  const accountButton = elements(section, (node) => node.props["aria-label"] === "app.openAccounts")[0];
  assert.ok(accountButton, "account block is keyboard-accessible and labelled");

  accountButton.props.onClick();
  assert.deepEqual(fixture.getNavigations(), [["/"]]);
});
