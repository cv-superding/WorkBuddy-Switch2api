import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";

const root = fileURLToPath(new URL("../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");
const { module: { createUpdateManager, downloadPercent } } = await runnerImport(`${root}/src/lib/update-manager.ts`, {
  root,
  configFile: false,
  envFile: false,
});

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}

const tick = () => new Promise(setImmediate);
const available = (latest = "2.0.0") => ({
  ok: true, hasUpdate: true, current: "1.0.0", latest, latestTag: `v${latest}`,
  notes: "Release notes", releaseName: `Release ${latest}`,
  releaseUrl: `https://example.test/releases/v${latest}`, publishedAt: "2026-12-26T00:00:00Z",
});

function nativePackage(version = "2.0.0") {
  const transfer = deferred();
  const installation = deferred();
  const calls = { download: 0, install: 0, close: 0 };
  let onEvent;
  let options;
  const update = {
    version, currentVersion: "1.0.0", body: "Signed release notes",
    async download(callback, downloadOptions) {
      calls.download++;
      onEvent = callback;
      options = downloadOptions;
      await transfer.promise;
    },
    async install() { calls.install++; await installation.promise; },
    async close() { calls.close++; },
  };
  return {
    update, calls, transfer, installation,
    event(event) { assert.ok(onEvent, "download has started"); onEvent(event); },
    get options() { return options; },
  };
}

function managerFor(fixture, dependencies = {}) {
  return createUpdateManager({ check: async () => available(), package: async () => fixture.update, ...dependencies });
}

test("synchronous subscribers share the reserved check and download operations", async () => {
  const fixture = nativePackage();
  const response = deferred();
  let checks = 0;
  let packages = 0;
  const store = managerFor(fixture, {
    check: async () => { checks++; return response.promise; },
    package: async () => { packages++; return fixture.update; },
  });
  let nestedCheck;
  let nestedDownload;
  store.subscribe(state => {
    if (state.checking && !nestedCheck) nestedCheck = state.check("", true);
    if (state.phase === "checking" && !nestedDownload) nestedDownload = state.download();
  });
  const checking = store.getState().check("", true);
  assert.equal(nestedCheck, checking);
  await tick();
  assert.equal(checks, 1);
  response.resolve(available());
  await checking;
  const downloading = store.getState().download();
  assert.equal(nestedDownload, downloading);
  assert.equal(store.getState().download(), downloading);
  await tick();
  assert.equal(packages, 1);
  assert.equal(fixture.calls.download, 1);
  fixture.transfer.resolve();
  await downloading;
});

test("hiding the UI keeps downloading and Finished waits for native signature verification", async () => {
  const fixture = nativePackage();
  const store = managerFor(fixture);
  store.getState().show();
  const downloading = store.getState().download();
  await tick();
  fixture.event({ event: "Started", data: { contentLength: 120 } });
  fixture.event({ event: "Progress", data: { chunkLength: 48 } });
  store.getState().hide();
  fixture.event({ event: "Progress", data: { chunkLength: 72 } });
  assert.equal(store.getState().open, false);
  assert.equal(store.getState().received, 120);
  assert.equal(fixture.options.timeout, 30 * 60 * 1000);
  assert.equal(fixture.calls.close, 0);
  fixture.event({ event: "Finished" });
  assert.equal(store.getState().phase, "verifying");
  assert.equal(store.getState().install(), downloading);
  assert.equal(fixture.calls.install, 0);
  fixture.transfer.resolve();
  await downloading;
  assert.equal(store.getState().phase, "ready");
  assert.equal(fixture.calls.install, 0);
  fixture.event({ event: "Started", data: { contentLength: 999 } });
  fixture.event({ event: "Finished" });
  assert.equal(store.getState().phase, "ready");
  assert.equal(store.getState().received, 120);
  assert.equal(store.getState().total, 120);

  let nestedInstall;
  store.subscribe(state => {
    if (state.phase === "installing" && !nestedInstall) nestedInstall = state.install();
  });
  const installing = store.getState().install();
  assert.equal(nestedInstall, installing);
  assert.equal(store.getState().install(), installing);
  await tick();
  assert.equal(fixture.calls.install, 1);
  fixture.installation.resolve();
  await installing;
  assert.equal(store.getState().phase, "installed");
  assert.equal(fixture.calls.close, 1);
});

for (const message of ["native request timed out", "signature verification failed"]) {
  test(`${message} releases the resource and a new download ignores the old channel`, async () => {
    const first = nativePackage();
    const second = nativePackage();
    let packages = 0;
    const store = managerFor(first, { package: async () => (++packages === 1 ? first : second).update });
    const failed = store.getState().download();
    await tick();
    first.event({ event: "Finished" });
    first.transfer.reject(new Error(message));
    await failed;
    assert.equal(store.getState().phase, "error");
    assert.equal(store.getState().error, message);
    assert.equal(first.calls.close, 1);
    assert.equal(first.calls.install, 0);
    first.event({ event: "Finished" });
    assert.equal(store.getState().phase, "error");

    const retry = store.getState().download();
    await tick();
    second.event({ event: "Started", data: { contentLength: 100 } });
    second.event({ event: "Progress", data: { chunkLength: 25 } });
    first.event({ event: "Started", data: { contentLength: 999 } });
    first.event({ event: "Progress", data: { chunkLength: 999 } });
    first.event({ event: "Finished" });
    assert.equal(store.getState().phase, "downloading");
    assert.equal(store.getState().received, 25);
    assert.equal(store.getState().total, 100);
    second.transfer.resolve();
    await retry;
    assert.equal(store.getState().phase, "ready");
    assert.equal(store.getState().error, null);
    assert.equal(packages, 2);
  });
}

test("an earlier version check cannot replace the package metadata or its explicit empty proxy", async () => {
  const fixture = nativePackage();
  const delayedCheck = deferred();
  let checks = 0;
  const proxies = [];
  const store = managerFor(fixture, {
    check: async () => (++checks === 1 ? available() : delayedCheck.promise),
    package: async proxy => { proxies.push(proxy); return fixture.update; },
  });
  await store.getState().check("");
  const checking = store.getState().check("http://new-proxy.test", true);
  await tick();
  const downloading = store.getState().download();
  await tick();
  delayedCheck.resolve(available("9.0.0"));
  await checking;
  assert.equal(store.getState().info.latest, "2.0.0");
  assert.equal(store.getState().proxy, "");
  assert.equal(store.getState().phase, "downloading");
  assert.equal(store.getState().checking, false);
  assert.deepEqual(proxies, [""]);
  await store.getState().check(undefined, true);
  assert.equal(checks, 2);
  fixture.transfer.resolve();
  await downloading;
  await store.getState().check(undefined, true);
  assert.equal(checks, 2);
});

test("a newer check supersedes an older response and forced checks supersede cached checks", async () => {
  const fixture = nativePackage();
  const responses = [deferred(), deferred()];
  let checks = 0;
  const store = managerFor(fixture, { check: () => responses[checks++].promise });
  const first = store.getState().check("");
  assert.equal(store.getState().check(""), first);
  const forced = store.getState().check("", true);
  assert.notEqual(forced, first);
  assert.equal(store.getState().check(""), forced);
  await tick();
  responses[1].resolve(available("3.0.0"));
  await forced;
  responses[0].resolve(available("2.0.0"));
  await first;
  assert.equal(store.getState().info.latest, "3.0.0");
  assert.equal(store.getState().checking, false);
});

test("temporary check failures preserve the available update and its successful proxy", async () => {
  const fixture = nativePackage();
  let checks = 0;
  let clock = 100;
  const store = managerFor(fixture, {
    now: () => ++clock,
    check: async () => {
      checks++;
      if (checks === 1) return available();
      if (checks === 2) return { ok: false, message: "Release service unavailable" };
      throw new Error("Network unavailable");
    },
  });
  await store.getState().check("");
  const info = store.getState().info;
  await store.getState().check("http://unavailable.test", true);
  assert.equal(store.getState().info, info);
  assert.equal(store.getState().proxy, "");
  assert.equal(store.getState().checkError, "Release service unavailable");
  await store.getState().check(undefined, true);
  assert.equal(store.getState().info, info);
  assert.equal(store.getState().phase, "idle");
  assert.equal(store.getState().checkError, "Network unavailable");
  assert.equal(store.getState().checking, false);
  assert.equal(store.getState().lastChecked, 103);
});

test("installation failure keeps the verified package for an explicit retry", async () => {
  const fixture = nativePackage();
  const store = managerFor(fixture);
  const downloading = store.getState().download();
  await tick();
  fixture.transfer.resolve();
  await downloading;
  const installing = store.getState().install();
  await tick();
  fixture.installation.reject(new Error("Installer unavailable"));
  await installing;
  assert.equal(store.getState().phase, "ready");
  assert.equal(store.getState().error, "Installer unavailable");
  assert.equal(fixture.calls.close, 0);
  fixture.update.install = async () => { fixture.calls.install++; };
  await store.getState().install();
  assert.equal(store.getState().phase, "installed");
  assert.equal(store.getState().error, null);
  assert.equal(fixture.calls.download, 1);
  assert.equal(fixture.calls.install, 2);
  assert.equal(fixture.calls.close, 1);
});

test("metadata from an earlier release is not assigned to a different native update", async () => {
  const fixture = nativePackage("3.0.0");
  fixture.update.body = undefined;
  const store = managerFor(fixture);
  await store.getState().check();
  const downloading = store.getState().download();
  await tick();
  const info = store.getState().info;
  assert.equal(info.latest, "3.0.0");
  assert.equal(info.notes, "");
  assert.equal(info.releaseName, undefined);
  assert.equal(info.releaseUrl, undefined);
  assert.equal(info.publishedAt, undefined);
  fixture.transfer.resolve();
  await downloading;
});

test("same-version metadata survives a native update without notes", async () => {
  const fixture = nativePackage("v2.0.0");
  fixture.update.body = undefined;
  const store = managerFor(fixture);
  await store.getState().check();
  const downloading = store.getState().download();
  await tick();
  assert.equal(store.getState().info.notes, available().notes);
  assert.equal(store.getState().info.releaseUrl, available().releaseUrl);
  assert.equal(store.getState().info.publishedAt, available().publishedAt);
  fixture.transfer.resolve();
  await downloading;
});

test("unknown lengths stay indeterminate and invalid native progress is ignored", async () => {
  const fixture = nativePackage();
  const store = managerFor(fixture);
  const downloading = store.getState().download();
  await tick();
  fixture.event({ event: "Started", data: { contentLength: Infinity } });
  for (const chunkLength of [NaN, Infinity, -100, 0]) {
    fixture.event({ event: "Progress", data: { chunkLength } });
  }
  fixture.event({ event: "Progress", data: { chunkLength: 50 } });
  assert.equal(store.getState().received, 50);
  assert.equal(store.getState().total, 0);
  assert.equal(downloadPercent(50, 0), undefined);
  assert.equal(downloadPercent(50, 100), 50);
  assert.equal(downloadPercent(200, 100), 100);
  assert.equal(downloadPercent(-50, 100), 0);
  fixture.transfer.resolve();
  await downloading;
});

test("an unavailable package reports a recoverable error without installing", async () => {
  const fixture = nativePackage();
  let packages = 0;
  const store = managerFor(fixture, { package: async () => (++packages === 1 ? null : fixture.update) });
  await store.getState().download();
  assert.equal(store.getState().phase, "error");
  assert.equal(fixture.calls.install, 0);
  await store.getState().install();
  assert.equal(fixture.calls.install, 0);
  const retry = store.getState().download();
  await tick();
  fixture.transfer.resolve();
  await retry;
  assert.equal(store.getState().phase, "ready");
});
