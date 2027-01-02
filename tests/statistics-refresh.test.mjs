import assert from "node:assert/strict";
import test from "node:test";
import { deferred, loadProxyApi } from "./helpers/proxy-fixture.mjs";

for (const desktop of [false, true]) {
  const host = desktop ? "Desktop" : "WebUI";
  test(host + ": first-render snapshots stay available during slow revalidation and notify views on success", async t => {
    const { api, respond } = await loadProxyApi(t, desktop);
    let now = 1;
    t.mock.method(Date, "now", () => now);
    const updates = [];
    const stop = api.subscribeStatistics(() => updates.push(api.getCachedTokenStatistics(30)));
    respond(() => ({ version: 1 }));
    await api.getTokenStatistics(30);
    assert.equal(api.getCachedTokenStatistics(30).version, 1);
    assert.equal(api.getCachedTokenStatistics(), undefined, "a partial scan must not seed an all-time page");
    now += 10 * 60_000;
    const delayed = deferred();
    respond(() => delayed.promise);
    const load = api.getTokenStatistics(30);
    assert.equal(api.getCachedTokenStatistics(30).version, 1);
    delayed.resolve({ version: 2 }); await load;
    assert.deepEqual(updates.map(value => value.version), [1, 2]);
    stop();
    respond(() => ({ version: 3 })); await api.getTokenStatistics(30, true);
    assert.equal(updates.length, 2);
    api.invalidateApiCache();
    assert.equal(api.getCachedTokenStatistics(30), undefined);
  });
  test(host + ": concurrent cold statistics reads share work and failed scans can retry", async t => {
    const { api, respond, calls } = await loadProxyApi(t, desktop);
    for (const read of [() => api.getTokenStatistics(30), () => api.getCreditStatistics()]) {
      const slow = deferred();
      const before = calls.length;
      respond(() => slow.promise);
      const first = read();
      const second = read();
      assert.equal(calls.length, before + 1);
      slow.reject(new Error("scan failed"));
      const failures = await Promise.allSettled([first, second]);
      assert.deepEqual(failures.map(result => result.status), ["rejected", "rejected"]);
      respond(() => ({ version: 2 }));
      assert.equal((await read()).version, 2);
      assert.equal(calls.length, before + 2);
    }
  });

  test(host + ": local credit reads remain immediate during a remote sync without replacing its snapshot", async t => {
    const { api, respond, calls } = await loadProxyApi(t, desktop);
    const sync = deferred();
    respond(() => sync.promise);
    const remote = api.getCreditStatistics(true);
    respond(() => ({ version: 1, source: "local" }));
    assert.equal((await api.getCreditStatistics(false, true)).source, "local");
    sync.resolve({ version: 2, source: "official" });
    assert.equal((await remote).version, 2);
    assert.equal((await api.getCreditStatistics()).source, "official");
    assert.equal(calls.length, 2);
  });

  test(host + ": stale statistics revalidate once while all consumers immediately see the snapshot", async t => {
    const { api, respond, calls } = await loadProxyApi(t, desktop);
    let now = 1;
    t.mock.method(Date, "now", () => now);
    respond(() => ({ version: 1 }));
    await api.getTokenStatistics();
    now += 61_000;
    const slow = deferred();
    respond(() => slow.promise);
    assert.equal((await api.getTokenStatistics()).version, 1);
    assert.equal((await api.getTokenStatistics()).version, 1);
    assert.equal(calls.length, 2);
    slow.resolve({ version: 2 });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal((await api.getTokenStatistics()).version, 2);
  });

  test(host + ": an older scan finishing cannot remove the in-flight manual refresh", async t => {
    const { api, respond, calls } = await loadProxyApi(t, desktop);
    const old = deferred();
    const latest = deferred();
    respond(() => old.promise);
    const first = api.getTokenStatistics();
    respond(() => latest.promise);
    const refresh = api.getTokenStatistics(undefined, true);
    old.resolve({ version: 1 });
    await first;
    const joined = api.getTokenStatistics();
    assert.equal(calls.length, 2);
    latest.resolve({ version: 2 });
    assert.equal((await refresh).version, 2);
    assert.equal((await joined).version, 2);
  });

  test(host + ": invalidating a running scan does not reuse its result", async t => {
    const { api, respond, calls } = await loadProxyApi(t, desktop);
    const old = deferred();
    respond(() => old.promise);
    const first = api.getTokenStatistics();
    api.invalidateApiCache();
    respond(() => ({ version: 2 }));
    assert.equal((await api.getTokenStatistics()).version, 2);
    old.resolve({ version: 1 });
    await first;
    assert.equal((await api.getTokenStatistics()).version, 2);
    assert.equal(calls.length, 2);
  });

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
