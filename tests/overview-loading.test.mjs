import assert from "node:assert/strict";
import test from "node:test";
import { deferred, loadFrontend, settle } from "./helpers/frontend-fixture.mjs";

function text(node) {
  if (node == null || typeof node === "boolean") return "";
  if (Array.isArray(node)) return node.map(text).join("  ");
  return typeof node === "object" ? text(node.props?.children) : String(node);
}

test("returning to overview renders cached numbers on the first frame and preserves them while reads are pending", async t => {
  const f = await loadFrontend(t);
  const pending = deferred();
  const generatedAt = Date.now();
  f.store.setState({ accounts: [{ id: "a" }, { id: "b", edition: "international" }], initialized: true });
  f.mockApi("getStatus", () => pending.promise);
  f.mockApi("getAccounts", () => pending.promise);
  f.mockApi("getTokenStatistics", () => pending.promise);
  f.mockApi("getCreditStatistics", () => pending.promise);
  f.mockApi("getCachedTokenStatistics", () => ({ generatedAt, sources: [] }));
  f.mockApi("getCachedCreditStatistics", () => ({ generatedAt, daily: [], accounts: [
    { isCurrent: true, lastSnapshotAt: generatedAt - 1, currentRemaining: 23880.35 },
  ] }));
  const driver = f.createHookDriver(() => f.OverviewPage({}));
  const first = text(driver.render());
  assert.match(first, /23,880.35/);
  assert.doesNotMatch(first, /加载中/);
  driver.commit();
  await settle();
  const waiting = text(driver.render());
  assert.match(waiting, /23,880.35/);
  assert.doesNotMatch(waiting, /加载中/);
  assert.equal(f.store.getState().loading, false);
});
