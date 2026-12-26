import assert from "node:assert/strict";
import test from "node:test";
import { deferred, loadProxyApi } from "./helpers/proxy-fixture.mjs";

for (const tauri of [false, true]) {
  const host = tauri ? "Desktop" : "WebUI";
  test(`${host}: account grouping supports moving and clearing an account`, async (t) => {
    const { api, respond, calls } = await loadProxyApi(t, tauri);
    respond(({ args }) => ({ ok: true, id: args.accountId, group: args.group }));
    for (const group of ["desktop", "proxy", ""]) {
      const result = await api.setAccountGroup("selected", group);
      assert.equal(result.group, group);
      assert.deepEqual(calls.at(-1), {
        target: tauri ? "set_account_group" : "/set-account-group",
        args: { accountId: "selected", group },
      });
    }
  });

  test(`${host}: display updates return the same account envelope`, async (t) => {
    const { api, respond } = await loadProxyApi(t, tauri);
    const account = { id: "saved", note: "updated" };
    respond(() => tauri ? account : { ok: true, account });
    assert.deepEqual(await api.updateAccountDisplay("saved", { note: "updated" }), { ok: true, account });
  });
}

for (const [method, route, field, first, second] of [
  ["getCheckinStatus", "/checkin/status", "todayCheckedIn", true, false],
  ["getTravelStatus", "/travel/status", "label", "traveling", "untraveled"],
]) {
  test(`WebUI ${method}: share a pending batch only and match by account ID`, async (t) => {
    const { api, respond, calls } = await loadProxyApi(t, false);
    const read = deferred();
    respond(() => read.promise);
    const pending = Promise.all([api[method]("a"), api[method]("b")]);
    read.resolve({ accounts: [
      { accountId: "b", ok: true, [field]: second }, { accountId: "a", ok: true, [field]: first },
    ] });
    assert.deepEqual((await pending).map((r) => r[field]), [first, second]);
    assert.deepEqual(calls.map((c) => c.target), [route]);
    await api[method]("a");
    assert.equal(calls.length, 2, "no caching completed status reads");
  });

  test(`WebUI ${method}: a write separates pending batches, including failures`, async (t) => {
    const { api, respond, calls } = await loadProxyApi(t, false);
    const slow = deferred();
    respond(() => slow.promise);
    const stale = api[method]("a");
    respond(async () => ({ ok: true }));
    await api.checkin("a");
    const next = deferred();
    respond(() => next.promise);
    const current = api[method]("a");
    slow.resolve({ accounts: [] });
    await stale;
    const joined = api[method]("b");
    next.reject(new Error("offline"));
    const results = await Promise.allSettled([current, joined]);
    assert.ok(results.every(({ status }) => status === "rejected"));
    respond(async () => ({ accounts: [{ accountId: "a", ok: true, [field]: first }] }));
    assert.equal((await api[method]("a"))[field], first);
    assert.equal(calls.filter((c) => c.target === route).length, 3);
  });
}
