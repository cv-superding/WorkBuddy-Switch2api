import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";

async function demo(t) {
  t.mock.method(globalThis, "fetch", () => { throw new Error("Demo must not contact a real service"); });
  const { module } = await runnerImport(fileURLToPath(new URL("../src/lib/screenshot-demo.ts", import.meta.url)), { configFile: false, envFile: false });
  return module.screenshotDemoResponse;
}

test("demo guard state is internally consistent about active packages and install patches", async (t) => {
  const response = await demo(t);
  const status = response("update_guard_status");
  if (status.disabled) {
    assert.equal(status.cacheActive, false);
    assert.equal(status.cacheFrozen, true);
    assert.equal(status.installsNeedingPatch, 0);
    assert.ok(status.installs.every((item) => item.startupUpdate === false && item.userFlag === false));
  }
  assert.equal(status.installsNeedingPatch, status.installs.filter((item) => item.startupUpdate !== false || item.userFlag === true).length);
});

test("demo edition save merges only its target and preserves an omitted shared upstream proxy", async (t) => {
  const response = await demo(t);
  const before = response("get_proxy_config");
  const domestic = { ...before.domestic, listen: "127.0.0.1:19001", api_key: "demo-domestic-new" };
  const first = response("save_proxy_edition_config", { edition: "domestic", endpoint: domestic, upstream_proxy: "http://127.0.0.1:8080" });
  assert.equal(first.ok, true);
  assert.deepEqual(first.endpoints.map((endpoint) => endpoint.edition), ["domestic"]);
  const afterDomestic = response("get_proxy_config");
  assert.deepEqual(afterDomestic.domestic, domestic);
  assert.deepEqual(afterDomestic.international, before.international);
  assert.equal(afterDomestic.upstream_proxy, "http://127.0.0.1:8080");

  const international = { ...before.international, listen: "127.0.0.1:19002" };
  response("save_proxy_edition_config", { edition: "international", endpoint: international });
  const afterInternational = response("get_proxy_config");
  assert.deepEqual(afterInternational.domestic, domestic);
  assert.deepEqual(afterInternational.international, international);
  assert.equal(afterInternational.upstream_proxy, "http://127.0.0.1:8080");

  response("save_proxy_edition_config", { edition: "international", endpoint: international, upstream_proxy: null });
  assert.equal(response("get_proxy_config").upstream_proxy, null);
});

test("demo expiry reads never scan and only return a matching saved selection and per-pack threshold", async (t) => {
  const response = await demo(t);
  const edition = "domestic", deadline = "2099-12-31", accounts = ["demo-user-002"];
  const save = (low_credit_threshold) => response("save_proxy_edition_config", {
    edition, endpoint: { accounts, expiry_priority: { enabled: true, deadline, low_credit_threshold } },
  });
  const read = () => response("get_proxy_expiry_priority_snapshot", { edition, deadline });
  const scan = (lowCreditThreshold) => response("scan_proxy_expiry_priority", { edition, accounts, deadline, lowCreditThreshold });
  save(905.5);
  assert.equal(read(), null);
  assert.throws(() => scan(0), /不匹配/);
  const first = scan(905.5);
  assert.deepEqual(first.selected_uids, accounts);
  assert.equal(first.low_credit_threshold, 905.5);
  assert.deepEqual(first.accounts.map((a) => a.account_id), accounts);
  assert.deepEqual(first.accounts[0].buckets.map((b) => b.total), [2468.2]);
  assert.deepEqual(read(), first);
  assert.equal(response("get_proxy_expiry_priority_snapshot", { edition: "international", deadline }), null);
  const preview = response("get_proxy_expiry_priority_preview", { edition });
  assert.equal(preview.next_uid, accounts[0]);
  assert.deepEqual(preview.selected_uids, accounts);
  assert.equal(preview.low_credit_threshold, 905.5);
  save(0);
  assert.equal(read(), null);
  assert.equal(scan(0).accounts[0].buckets.length, 5);
});
