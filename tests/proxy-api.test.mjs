import assert from "node:assert/strict";
import test from "node:test";
import { deferred, endpoint, loadProxyApi } from "./helpers/proxy-fixture.mjs";

test("WebUI: rejected settings save never passes an error envelope into component config", async (t) => {
  const f = await loadProxyApi(t, false);
  f.respond(async () => ({ ok: false, error: "persist failed" }));
  await assert.rejects(f.api.saveAutoRotateConfig({ enabled: true }), /persist failed/);
  await assert.rejects(f.api.saveGithubConfig({ enabled: true }), /persist failed/);
});

for (const tauri of [false, true]) {
  const channel = tauri ? "Tauri" : "WebUI";
  const route = (http, command) => tauri ? command : http;

  test(`${channel}: guard reads always rescan, single-edition writes spare shared packages and only desktop manages folders`, async (t) => {
    const f = await loadProxyApi(t, tauri);
    f.respond(async () => null);
    await f.api.updateGuardStatus();
    await f.api.updateGuardStatus();
    await f.api.updateGuardSet(true, true);
    await f.api.updateGuardSet(true, false, "international");
    await f.api.updateGuardSet(false, false);
    const status = route("/update-guard/status", "update_guard_status");
    const set = route("/update-guard/set", "update_guard_set");
    assert.deepEqual(f.calls.splice(0), [
      { target: status, args: tauri ? {} : undefined }, { target: status, args: tauri ? {} : undefined },
      { target: set, args: { disabled: true, clearCache: true } },
      { target: set, args: { disabled: true, clearCache: false, edition: "international" } },
      { target: set, args: { disabled: false, clearCache: false } },
    ]);
    const dir = "C:/Apps/WorkBuddy";
    if (tauri) {
      assert.equal(await f.api.updateGuardPickDir(), null);
      await f.api.updateGuardRemoveDir(dir);
      assert.deepEqual(f.calls, [
        { target: "update_guard_pick_dir", args: {} },
        { target: "update_guard_remove_dir", args: { dir } },
      ]);
    } else {
      await assert.rejects(f.api.updateGuardPickDir(), /桌面端/);
      await assert.rejects(f.api.updateGuardRemoveDir(dir), /桌面端/);
      assert.deepEqual(f.calls, []);
    }
  });

  if (tauri) test(`${channel}: explicit maintenance refresh bypasses snapshots without forwarding client options`, async (t) => {
    const f = await loadProxyApi(t, tauri);
    let reads = 0;
    f.respond(async () => ({ version: ++reads }));
    assert.equal((await f.api.cacheMovePlan()).version, 1);
    assert.equal((await f.api.cacheMovePlan(undefined, { fresh: true })).version, 2);
    assert.equal((await f.api.cacheMoveVerify()).version, 3);
    assert.equal((await f.api.cacheMoveVerify({ fresh: true })).version, 4);
    assert.deepEqual(f.calls.map((c) => c.target), [route("/cache/move/plan", "cache_move_plan"), route("/cache/move/plan", "cache_move_plan"), route("/cache/move/verify", "cache_move_verify"), route("/cache/move/verify", "cache_move_verify")]);
    assert.ok(f.calls.every((c) => !c.args?.fresh));
  });

  test(`${channel}: edition save sends only the targeted endpoint, preserving the full-config compatibility API`, async (t) => {
    const f = await loadProxyApi(t, tauri);
    f.respond(async () => ({ ok: true, endpoints: [{ edition: "domestic", ok: true }] }));
    const ep = endpoint();
    await f.api.saveProxyEditionConfig("domestic", ep);
    assert.deepEqual(f.calls[0], { target: route("/proxy/config/edition", "save_proxy_edition_config"), args: { edition: "domestic", endpoint: ep } });
    assert.equal(typeof f.api.saveProxyConfig, "function");
  });

  test(`${channel}: a read started before a write cannot refill the read cache or be reused after the write`, async (t) => {
    const f = await loadProxyApi(t, tauri);
    const pending = deferred();
    let reads = 0;
    f.respond(({ target, args }) => {
      if (target === route("/proxy/config", "get_proxy_config") && !args?.config) return ++reads === 1 ? pending.promise : { key: "new" };
      return { ok: true };
    });
    const oldRead = f.api.getProxyConfig();
    await f.api.saveProxyConfig({ domestic: endpoint() });
    pending.resolve({ key: "old" });
    await oldRead;
    assert.deepEqual(await f.api.getProxyConfig(), { key: "new" });
    assert.equal(reads, 2);
  });

  test(`${channel}: reads completed while a write was pending are invalidated again after the write`, async (t) => {
    const f = await loadProxyApi(t, tauri);
    const write = deferred();
    let reads = 0;
    f.respond(({ target, args }) => target === route("/proxy/config", "get_proxy_config") && !args?.config ? { key: ++reads === 1 ? "before-commit" : "committed" } : write.promise);
    const saving = f.api.saveProxyConfig({ domestic: endpoint() });
    assert.deepEqual(await f.api.getProxyConfig(), { key: "before-commit" });
    write.resolve({ ok: true });
    await saving;
    assert.deepEqual(await f.api.getProxyConfig(), { key: "committed" });
  });

  test(`${channel}: settings saves expose the authoritative flat config for their transport`, async (t) => {
    const f = await loadProxyApi(t, tauri);
    for (const [method, command, path] of [["saveAutoRotateConfig", "save_auto_rotate_config", "/rotate/config"], ["saveGithubConfig", "save_github_config", "/update/config"]]) {
      const request = { enabled: true, synthetic: "draft" }, authoritative = { enabled: true, synthetic: "stored" };
      f.respond(async () => tauri ? authoritative : { ok: true, config: authoritative });
      assert.deepEqual(await f.api[method](request), authoritative);
      assert.deepEqual(f.calls.at(-1), { target: route(path, command), args: { config: request } });
      f.respond(async () => authoritative);
      assert.deepEqual(await f.api[method](request), authoritative, "legacy flat responses remain compatible");
    }
  });

  test(`${channel}: running status is not retained as a stale unobserved SWR snapshot`, async (t) => {
    const f = await loadProxyApi(t, tauri);
    let reads = 0;
    f.respond(async () => ({ running: ++reads > 1 }));
    assert.equal((await f.api.getProxyStatus()).running, false);
    assert.equal((await f.api.getProxyStatus()).running, true);
    assert.equal(reads, 2);
  });
}
