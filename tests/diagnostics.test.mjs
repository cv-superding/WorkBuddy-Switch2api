import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { evaluateChecks, diagnosticReport, runDiagnostics, checkIds } } =
  await runnerImport("./src/lib/diagnostics.ts", { configFile: false });
const { module: { diagnosticsEnglish } } =
  await runnerImport("./src/lib/locales-diagnostics.ts", { configFile: false });

const snapshot = {
  status: { version: "1.8.1", running: false },
  accounts: [{ needsRelogin: false }], loading: false, error: null,
};
const native = {
  os: "windows", osVersion: "26100", version: "1.8.2", store: "found",
  domesticDb: "found", internationalDb: "missing", githubCli: "found",
};

test("desktop probes distinguish empty, missing and inaccessible data without treating missing editions as failures", () => {
  const result = evaluateChecks("desktop", snapshot, native, "reachable");
  assert.equal(result.system.value, "Build 26100");
  assert.equal(result.app.value, "v1.8.2");
  assert.equal(result.accounts.status, "ok");
  assert.equal(result.client.status, "info");
  assert.equal(result.domesticDb.status, "ok");
  assert.equal(result.internationalDb.status, "info");
  assert.equal(result.githubCli.status, "ok");
  assert.equal(result.githubApi.status, "ok");
  const problem = evaluateChecks("desktop", snapshot, {
    ...native, store: "inaccessible", domesticDb: "empty", internationalDb: "inaccessible", githubCli: "missing",
  }, "unconfirmed");
  for (const key of ["store", "domesticDb", "internationalDb", "githubApi"]) {
    assert.equal(problem[key].status, "attention");
  }
  assert.equal(problem.githubCli.status, "info");
});

test("neither preview nor UI receives arbitrary native strings, paths, error details or account information", () => {
  const secret = "private-data@invalid.test";
  const result = evaluateChecks("desktop", {
    ...snapshot, status: { appPath: secret, authFile: secret, version: "1.8.1\n" + secret },
    accounts: [{ id: secret, phoneNote: secret, email: secret, note: secret }], error: secret,
  }, {
    version: "1.8.2-" + secret, os: "windows", osVersion: "26100 " + secret,
    store: secret, domesticDb: secret, githubCli: secret, raw: secret,
  }, "skipped");
  assert.equal(result.app.status, "unknown");
  assert.equal(result.system.status, "unknown");
  assert.equal(result.accounts.status, "attention");
  assert.equal(result.githubCli.status, "unknown");
  assert.ok(!JSON.stringify(result).includes(secret));
  assert.ok(!diagnosticReport({ ...result, raw: secret }).includes(secret));
  assert.equal(diagnosticReport(result).split("\n").length, 1 + checkIds.length);
});

test("cached account state never conflates revocation, API rejection and absent snapshots", () => {
  const evaluate = accounts => evaluateChecks("desktop", { ...snapshot, accounts }, native, "skipped").accounts;
  assert.equal(evaluate([]).status, "unknown");
  assert.equal(evaluate([{}]).status, "unknown");
  assert.equal(evaluate([{ needsRelogin: false, credentialsEncrypted: true }]).status, "ok");
  const revoked = evaluate([{ sessionRevoked: true }]);
  const rejected = evaluate([{ apiRefreshRejected: true }]);
  assert.equal(revoked.status, "attention");
  assert.equal(rejected.status, "attention");
  assert.notEqual(rejected.detail, revoked.detail);
});

test("demo skips all local probes and network, web and mobile never invoke native checks", async t => {
  const network = t.mock.method(globalThis, "fetch", async () => ({ ok: true }));
  const nativeCheck = t.mock.fn(async () => native);
  for (const host of ["web", "mobile", "demo"]) {
    const result = await runDiagnostics(host, host === "demo", new AbortController(), nativeCheck, () => snapshot);
    assert.equal(result.githubApi.status, "info");
    assert.equal(result.domesticDb.status, "unknown");
    if (host === "demo") assert.equal(result.app.status, "unknown");
  }
  assert.equal(network.mock.callCount(), 0);
  assert.equal(nativeCheck.mock.callCount(), 0);
});

test("only an explicit opt-in sends an anonymous HEAD, native failure still yields partial results", async t => {
  const network = t.mock.method(globalThis, "fetch", async () => ({ ok: true }));
  const failed = () => { throw new Error("private-failure"); };
  const run = enabled => runDiagnostics("desktop", enabled, new AbortController(), failed, () => snapshot);
  const local = await run(false);
  assert.equal(local.githubApi.status, "info");
  assert.equal(network.mock.callCount(), 0);
  const result = await run(true);
  assert.equal(result.githubApi.status, "ok");
  assert.equal(result.store.status, "unknown");
  assert.equal(result.app.value, "v1.8.1");
  assert.ok(!diagnosticReport(result).includes("private-failure"));
  assert.equal(network.mock.callCount(), 1);
  const [url, options] = network.mock.calls[0].arguments;
  assert.equal(url, "https://api.github.com/");
  assert.equal(options.method, "HEAD");
  assert.equal(options.credentials, "omit");
  assert.equal(options.referrerPolicy, "no-referrer");
  assert.equal(options.redirect, "error");
  assert.equal(options.body, undefined);
  assert.equal(options.headers, undefined);
});

test("abort unblocks slow probes without reporting a false pass", async t => {
  const hang = () => new Promise(() => {});
  t.mock.method(globalThis, "fetch", hang);
  const controller = new AbortController();
  const pending = runDiagnostics("desktop", true, controller, hang, () => snapshot);
  controller.abort();
  const result = await pending;
  assert.equal(result.githubApi.status, "attention");
  assert.equal(result.store.status, "unknown");
  assert.equal(result.accounts.status, "ok");
});

test("all diagnostic messages have an English translation", () => {
  for (const file of ["src/lib/diagnostics.ts", "src/pages/DiagnosticsPage.tsx"]) {
    const source = readFileSync(file, "utf8");
    for (const [, message] of source.matchAll(/"([^"\n]*[\u4e00-\u9fff][^"\n]*)"/g)) {
      assert.ok(diagnosticsEnglish[message], message);
    }
  }
});
