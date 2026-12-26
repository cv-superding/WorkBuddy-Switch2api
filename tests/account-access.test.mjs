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
