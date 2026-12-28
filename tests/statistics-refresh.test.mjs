import assert from "node:assert/strict";
import test from "node:test";
import { deferred, loadProxyApi } from "./helpers/proxy-fixture.mjs";

for (const desktop of [false, true]) {
  const host = desktop ? "Desktop" : "WebUI";
  test(host + ": a late response cannot overwrite a manual refresh", async t => {
    const { api, respond, calls } = await loadProxyApi(t, desktop);
    for (const read of [fresh => api.getTokenStatistics(30, fresh),
      fresh => api.getCreditStatistics(false, fresh), fresh => api.getAccounts(fresh)]) {
      const slow = deferred();
      const before = calls.length;
      respond(() => slow.promise);
      const first = read(false);
      respond(() => ({ version: 2 }));
      assert.equal((await read(true)).version, 2);
      slow.resolve({ version: 1 });
      await first;
      assert.equal((await read(false)).version, 2);
      assert.equal(calls.length, before + 2);
      assert.deepEqual(calls[before], calls[before + 1]);
    }
  });

  test(host + ": credit sync updates the local snapshot without another upstream sync", async t => {
    const { api, respond, calls } = await loadProxyApi(t, desktop);
    respond(() => ({ version: calls.length }));
    assert.equal((await api.getCreditStatistics()).version, 1);
    assert.equal((await api.getCreditStatistics(true)).version, 2);
    assert.equal((await api.getCreditStatistics()).version, 2);
    assert.equal((await api.getCreditStatistics(false, true)).version, 3);
    assert.deepEqual(calls[0], calls[2]);
    assert.notDeepEqual(calls[0], calls[1]);
  });
}
