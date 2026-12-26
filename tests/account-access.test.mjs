import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { accountAccessNotice, refreshNotice } } = await runnerImport("./src/lib/account-access.ts", {
  root: fileURLToPath(new URL("../", import.meta.url)),
  configFile: false,
});

test("手动刷新只有宿主确认更新后才显示成功，旧版宿主和跳过刷新均不误报", () => {
  assert.equal(refreshNotice({ refreshUpdated: true }).level, "success");
  for (const result of [{}, { refreshUpdated: false }]) {
    assert.equal(refreshNotice(result).level, "info");
  }
});

test("重登通知保留可用诊断，不把接口拒绝或过期当作吊销", () => {
  const failed = { needsRelogin: true, needsReloginReason: "上游明确返回 invalid_grant（code=12153）。" };
  assert.match(refreshNotice(failed).message, /invalid_grant.*12153/);
  assert.match(accountAccessNotice(failed).message, /扫码/);
  assert.doesNotMatch(accountAccessNotice(failed).message, /吊销/);
  assert.doesNotMatch(accountAccessNotice({ ...failed, needsReloginReason: "<html>expired</html>" }).message, /html/);
  assert.match(accountAccessNotice({ needsRelogin: true, needsReloginReason: "缺少 refresh token，无法保活，需重新登录" }).message, /缺少 refresh token/);
});

test("明确吊销优先于密文和过期，API 拒绝单独提示", () => {
  assert.equal(accountAccessNotice({}), null);
  for (const [fields, kind] of [
    [{ sessionRevoked: true, credentialsEncrypted: true, needsRelogin: true }, "revoked"],
    [{ sessionRevoked: true }, "revoked"],
    [{ needsRelogin: true }, "relogin"],
    [{ credentialsEncrypted: true }, "encrypted"],
    [{ apiRefreshRejected: true }, "api"],
  ]) {
    const notice = accountAccessNotice(fields);
    assert.equal(notice.kind, kind);
    const refresh = refreshNotice({ ...fields, refreshUpdated: true });
    assert.equal(refresh.level, "error");
    assert.equal(refresh.title, notice.label);
  }
});

test("账号授权文案在缺少本地翻译时回退至英文并保留诊断码", async (t) => {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: () => "ja" } });
  t.after(() => descriptor ? Object.defineProperty(globalThis, "localStorage", descriptor) : delete globalThis.localStorage);
  const { module } = await runnerImport("./src/lib/account-access.ts", {
    root: fileURLToPath(new URL("../", import.meta.url)), configFile: false,
  });
  const rejected = module.refreshNotice({ apiRefreshRejected: true });
  assert.match(rejected.message, /API refresh/);
  assert.match(module.accountAccessNotice({ sessionRevoked: true, needsReloginReason: "吊销（code=12153）" }).message, /revoked.*12153/);
  assert.match(module.refreshNotice({}).title, /not confirmed/);
});
