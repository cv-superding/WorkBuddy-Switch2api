import assert from "node:assert/strict";
import test from "node:test";
import { Children, isValidElement } from "react";
import { loadFrontend } from "./helpers/frontend-fixture.mjs";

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
