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

function text(node) {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (isValidElement(node)) return Children.toArray(node.props.children).map(text).join("");
  return "";
}

const current = (uid, fields = {}) => ({ uid, nickname: null, email: null, ...fields });
const account = (id, uid, fields = {}) => ({ id, uid, nickname: null, email: null, ...fields });
const status = (domestic = null, international = null) => ({
  running: false,
  version: "test-version",
  current: domestic,
  currentInternational: international,
});

async function setup(t, accounts, appStatus) {
  const fixture = await loadFrontend(t);
  fixture.store.setState({ accounts, status: appStatus, loading: false });
  const page = fixture.createHookDriver(fixture.AccountsPage);
  const sidebar = fixture.createHookDriver(() => fixture.UpdateCenter({ running: appStatus?.running }));
  return {
    page(edition = "domestic") {
      fixture.setLocation({ pathname: "/", search: `?tab=${edition}` });
      const tree = page.render();
      const summary = elements(tree, (node) => node.type === "dl")[0];
      assert.ok(summary, "render the real product summary");
      const workbuddy = Children.toArray(summary.props.children)[0];
      const label = elements(workbuddy, (node) => typeof node.props.title === "string")[0];
      assert.ok(label, "render the WorkBuddy current-account label");
      const productLabel = elements(summary, (node) => node.type === "dt")[0];
      assert.ok(productLabel, "render the selected WorkBuddy edition");
      const productName = Children.toArray(productLabel.props.children)
        .flatMap((child) => isValidElement(child) ? Children.toArray(child.props.children) : [child])
        .find((child) => typeof child === "string");
      return {
        name: text(label.props.children),
        productName,
        cards: elements(tree, (node) => node.props.account && typeof node.props.workbuddyActive === "boolean")
          .map(({ props }) => ({ id: props.account.id, active: props.workbuddyActive })),
      };
    },
    sidebar() {
      const section = elements(sidebar.render(), (node) => node.type === "section")[0];
      assert.ok(section, "render the real sidebar account label");
      return section.props.title;
    },
  };
}

async function assertBothLabels(t, accounts, appStatus, expected, edition = "domestic") {
  const view = await setup(t, accounts, appStatus);
  assert.equal(view.page(edition).name, expected, "account-page current name");
  assert.equal(view.sidebar(), `${expected} · vtest-version`, "sidebar current name");
}

test("both current-account labels prefer the saved nickname over the client's nickname", async (t) => {
  await assertBothLabels(t,
    [account("saved", "u1", { nickname: "Saved nickname", email: "saved@example.test" })],
    status(current("u1", { nickname: "Client nickname", email: "client@example.test" })),
    "Saved nickname");
});

test("both labels prefer the saved plaintext email when the saved nickname is unavailable", async (t) => {
  await assertBothLabels(t,
    [account("saved", "u1", { email: "saved@example.test" })],
    status(current("u1", { nickname: "Client nickname", email: "client@example.test" })),
    "saved@example.test");
});

test("both labels recover saved display fields when encrypted client fields were reduced to null", async (t) => {
  await assertBothLabels(t,
    [account("saved", "u1", { nickname: "Saved plaintext" })],
    status(current("u1")),
    "Saved plaintext");
});

test("the product summary distinguishes the selected domestic and international client", async (t) => {
  const view = await setup(t, [], status(current("cn-uid"), current("ai-uid")));
  assert.equal(view.page("domestic").productName, "WorkBuddy · 国内版");
  assert.equal(view.page("international").productName, "WorkBuddy AI · 国际版");
});

test("the page isolates same-UID display names and current badges by edition", async (t) => {
  // Put the international record first to expose UID-only lookups on the domestic tab.
  const view = await setup(t, [
    account("international", "shared", { edition: "international", nickname: "International name" }),
    account("domestic", "shared", { nickname: "Domestic name" }),
  ], status(current("shared"), current("shared")));
  assert.equal(view.page().name, "Domestic name");
  assert.equal(view.sidebar(), "Domestic name · vtest-version");
  assert.deepEqual(view.page().cards, [{ id: "domestic", active: true }]);
  assert.equal(view.page("international").name, "International name");
  assert.deepEqual(view.page("international").cards, [{ id: "international", active: true }]);
  assert.equal(view.sidebar(), "International name · vtest-version", "follow the selected edition");
  view.page("domestic");
  assert.equal(view.sidebar(), "Domestic name · vtest-version");
});

test("an international-only current account uses its saved display fields in the page and sidebar", async (t) => {
  await assertBothLabels(t, [
    account("domestic", "shared", { nickname: "Wrong domestic name" }),
    account("international", "shared", { edition: "international", email: "international@example.test" }),
  ], status(null, current("shared")), "international@example.test", "international");
});

test("records from the other edition cannot supply the current name or badge", async (t) => {
  const view = await setup(t, [
    account("international", "shared", { edition: "international", nickname: "Other edition" }),
  ], status(current("shared", { nickname: "Domestic client" })));
  assert.equal(view.page().name, "Domestic client");
  assert.deepEqual(view.page("international").cards, [{ id: "international", active: false }]);
  assert.equal(view.sidebar(), "Domestic client · vtest-version");
});

test("different nonempty UIDs cannot be marked current through a shared email or a matching local ID", async (t) => {
  const view = await setup(t, [
    account("right", "u1", { email: "shared@example.test" }),
    account("wrong", "u2", { email: "shared@example.test" }),
    account("u1", "u3"),
  ], status(current("u1", { email: "shared@example.test" })));
  assert.deepEqual(view.page().cards, [
    { id: "right", active: true },
    { id: "wrong", active: false },
    { id: "u1", active: false },
  ]);
});

test("a missing current UID does not guess an account from email", async (t) => {
  const view = await setup(t, [account("saved", "u1", { nickname: "Wrong saved name", email: "shared@example.test" })],
    status(current(null, { email: "shared@example.test" })));
  assert.equal(view.page().name, "shared@example.test");
  assert.deepEqual(view.page().cards, [{ id: "saved", active: false }]);
  assert.equal(view.sidebar(), "shared@example.test · vtest-version");
});

test("a different UID cannot supply saved display fields through email or local ID", async (t) => {
  await assertBothLabels(t, [
    account("u1", "u2", { nickname: "Wrong saved name", email: "shared@example.test" }),
  ], status(current("u1", { nickname: "Client name", email: "shared@example.test" })), "Client name");
});

test("legacy UID-less records may match their UID-valued local ID within the same edition", async (t) => {
  const view = await setup(t, [account("legacy-uid", null, { nickname: "Legacy saved name" })],
    status(current("legacy-uid")));
  assert.equal(view.page().name, "Legacy saved name");
  assert.deepEqual(view.page().cards, [{ id: "legacy-uid", active: true }]);
  assert.equal(view.sidebar(), "Legacy saved name · vtest-version");
});

test("a real UID match wins over a legacy local-ID match regardless of record order", async (t) => {
  await assertBothLabels(t, [
    account("u1", null, { nickname: "Legacy fallback" }),
    account("saved", "u1", { nickname: "Real UID match" }),
  ], status(current("u1")), "Real UID match");
});

test("object or blank saved display fields are never used as plaintext labels", async (t) => {
  await assertBothLabels(t, [account("saved", "u1", {
    nickname: { $wbEncrypted: 1, envelope: "synthetic" },
    email: "   ",
  })], status(current("u1", { nickname: "Client fallback" })), "Client fallback");
});

test("labels retain client nickname, email, UID and empty-state fallbacks without a saved match", async (t) => {
  for (const [fields, expected] of [
    [{ nickname: "Client nickname", email: "client@example.test" }, "Client nickname"],
    [{ email: "client@example.test" }, "client@example.test"],
    [{}, "u1"],
  ]) {
    await t.test(expected, async (t) => {
      await assertBothLabels(t, [], status(current("u1", fields)), expected);
    });
  }
  await t.test("no current account", async (t) => {
    const view = await setup(t, [account("saved", "u1", { nickname: "Not logged in" })], status());
    assert.equal(view.page().name, "未登录");
    assert.equal(view.sidebar(), "WorkBuddy · vtest-version");
    assert.deepEqual(view.page().cards, [{ id: "saved", active: false }]);
  });
  await t.test("empty current summary", async (t) => {
    const view = await setup(t, [], status(current(null)));
    assert.equal(view.page().name, "未知账号");
    assert.equal(view.sidebar(), "WorkBuddy · vtest-version");
  });
});
