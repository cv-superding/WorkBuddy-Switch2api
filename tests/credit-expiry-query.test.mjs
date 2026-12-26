import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";

const root = fileURLToPath(new URL("../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");

async function load() {
  const { module } = await runnerImport("./src/lib/credit-expiry-query.ts", {
    root,
    configFile: false,
    resolve: { alias: { "@": `${root}/src` } },
  });
  return module;
}

const cutoffFor = (mod, value) => mod.cutoffEndOfDay(value);

function resource(overrides = {}) {
  return {
    packageCode: "TCACA_code_007_nzdH5h4Nl0",
    packageName: "运营原文名称",
    total: 100,
    remaining: 57.28,
    used: 42.72,
    status: 1,
    expireAt: new Date(2026, 11, 26, 12, 0).getTime(),
    expired: false,
    expiringSoon: true,
    ...overrides,
  };
}

function credit(resources, overrides = {}) {
  return { ok: true, resources, ...overrides };
}

test("cutoffEndOfDay 把截止日期解析为当天本地 23:59:59.999，并拒绝非法日期", async () => {
  const mod = await load();
  const ms = mod.cutoffEndOfDay("2026-12-26");
  assert.notEqual(ms, null);
  const date = new Date(ms);
  assert.equal(date.getFullYear(), 2026);
  assert.equal(date.getMonth(), 11);
  assert.equal(date.getDate(), 26);
  assert.equal(date.getHours(), 23);
  assert.equal(date.getMinutes(), 59);
  assert.equal(date.getSeconds(), 59);
  assert.equal(date.getMilliseconds(), 999);

  assert.equal(mod.cutoffEndOfDay("2026-02-30"), null);
  assert.equal(mod.cutoffEndOfDay("2026/12/26"), null);
  assert.equal(mod.cutoffEndOfDay(""), null);
});

test("currentMonthEndDateInputValue 返回当月最后一天（含闰年）", async () => {
  const mod = await load();
  assert.equal(mod.currentMonthEndDateInputValue(new Date(2026, 0, 15)), "2026-01-31");
  assert.equal(mod.currentMonthEndDateInputValue(new Date(2024, 1, 10)), "2024-02-29");
  assert.equal(mod.currentMonthEndDateInputValue(new Date(2026, 11, 1)), "2026-12-31");
});

test("queryExpiringCredits 按账号累计截止日前到期的积分，已过期余额也计入，长期有效与零余额不计入", async () => {
  const mod = await load();
  const cutoff = cutoffFor(mod, "2026-12-26");
  const rows = mod.queryExpiringCredits(
    [
      { id: "a", nickname: "账号 A" },
      { id: "b", nickname: "账号 B" },
      { id: "c", nickname: "账号 C" },
    ],
    {
      a: credit([
        resource({ remaining: 57.28, expireAt: new Date(2026, 11, 26, 23, 30).getTime() }),
        resource({ packageCode: null, packageName: "平台赠送包", remaining: 100, expireAt: new Date(2026, 11, 26, 10, 0).getTime() }),
        resource({ packageName: "远期包", remaining: 20, expireAt: new Date(2026, 11, 28, 10, 0).getTime() }),
        resource({ packageName: "长期有效", remaining: 5, expireAt: null }),
        resource({ packageName: "已用完", remaining: 0, expireAt: new Date(2026, 11, 20, 10, 0).getTime() }),
      ]),
      b: credit([
        resource({ packageName: "过期包", remaining: 12.5, expireAt: new Date(2026, 11, 20, 10, 0).getTime(), expired: true }),
        resource({ packageName: "当天到期包", remaining: 3, expireAt: new Date(2026, 11, 26, 0, 1).getTime() }),
      ]),
      c: credit([], { unlimited: true }),
    },
    cutoff,
  );

  assert.deepEqual(rows.map((row) => row.accountId), ["a", "b", "c"]);
  assert.equal(rows[0].total, 157.28);
  assert.equal(rows[0].packages.length, 2);
  assert.equal(rows[0].packages[0].name, "平台赠送包");
  assert.equal(rows[0].packages[1].name, "平台奖励积分");
  assert.equal(rows[1].total, 15.5);
  assert.equal(rows[1].packages[0].expired, true);
  assert.equal(rows[2].status, "unlimited");
  assert.equal(rows[2].total, 0);
});

test("queryExpiringCredits 账号名优先显示备注并脱敏手机号", async () => {
  const mod = await load();
  const cutoff = cutoffFor(mod, "2026-12-26");
  const rows = mod.queryExpiringCredits(
    [{ id: "a", nickname: "181****5326", note: "春龙", phoneNote: "18127085326" }],
    { a: credit([resource({ remaining: 10 })]) },
    cutoff,
  );
  assert.equal(rows[0].accountName, "春龙 181****5326");
});

test("queryExpiringCredits 排序积分包，并保留查询中/失败/未采集/密文账号状态", async () => {
  const mod = await load();
  const cutoff = cutoffFor(mod, "2026-12-26");
  const rows = mod.queryExpiringCredits(
    [
      { id: "a", nickname: "账号 A" },
      { id: "b", nickname: "账号 B" },
      { id: "c", nickname: "账号 C" },
      { id: "enc", nickname: "密文号", credentialsEncrypted: true },
    ],
    {
      a: credit([
        resource({ packageCode: null, packageName: "晚到期", remaining: 10, expireAt: new Date(2026, 11, 25, 10, 0).getTime() }),
        resource({ packageCode: null, packageName: "早到期", remaining: 20, expireAt: new Date(2026, 11, 20, 10, 0).getTime() }),
      ]),
      b: { ok: false, error: "token 失效" },
      enc: { ok: false, error: "401 Authorization Required" },
    },
    cutoff,
    { c: true },
  );

  const rowA = rows.find((row) => row.accountId === "a");
  assert.deepEqual(rowA.packages.map((item) => item.name), ["早到期", "晚到期"]);
  assert.equal(rows.find((row) => row.accountId === "b").status, "error");
  assert.equal(rows.find((row) => row.accountId === "b").message, "token 失效");
  assert.equal(rows.find((row) => row.accountId === "c").status, "loading");
  assert.equal(rows.find((row) => row.accountId === "enc").status, "error");
});

test("401/未授权错误在 needsRelogin 时给出重新扫码提示，不展示原始网关错误", async () => {
  const mod = await load();
  const cutoff = cutoffFor(mod, "2026-12-26");
  const rows = mod.queryExpiringCredits(
    [
      { id: "expired", nickname: "失效号" },
      { id: "relogin", nickname: "重登号", needsRelogin: true },
    ],
    {
      expired: { ok: false, error: "401 Authorization Required" },
      relogin: { ok: false, error: "401 Authorization Required" },
    },
    cutoff,
  );
  const expired = rows.find((row) => row.accountId === "expired");
  const relogin = rows.find((row) => row.accountId === "relogin");
  assert.equal(expired.status, "error");
  assert.doesNotMatch(expired.message, /Authorization|扫码|登录已失效|重新登录/);
  assert.match(expired.message, /重试/);
  assert.match(relogin.message, /登录已失效/);
  const [forbidden, network] = mod.queryExpiringCredits(
    [{ id: "x" }, { id: "y" }],
    { x: { ok: false, error: "<html><title>403 Forbidden</title></html>" },
      y: { ok: false, error: "error sending request for url (https://internal.test)" } },
    cutoff,
  ).sort((a, b) => a.accountId.localeCompare(b.accountId));
  assert.doesNotMatch(forbidden.message, /html|扫码|失效|重新登录/);
  assert.match(forbidden.message, /权限/);
  assert.doesNotMatch(network.message, /https:/);
});

test("区分密文、API 拒绝和明确吊销，并保留仍然可用的积分结果", async () => {
  const mod = await load();
  const entries = [
    { id: "encrypted", credentialsEncrypted: true },
    { id: "revoked", credentialsEncrypted: true, needsRelogin: true, sessionRevoked: true },
    { id: "api", apiRefreshRejected: true },
    { id: "valid", apiRefreshRejected: true },
  ];
  const rows = mod.queryExpiringCredits(entries, {
    encrypted: credit([resource()]),
    revoked: { ok: false, error: "401 unauthorized" },
    api: { ok: false, error: "401 unauthorized" },
    valid: credit([resource()]),
  }, cutoffFor(mod, "2026-12-26"));
  const byId = Object.fromEntries(rows.map(row => [row.accountId, row]));
  assert.match(byId.encrypted.message, /客户端密文/);
  assert.equal(byId.encrypted.total, 0);
  assert.match(byId.revoked.message, /吊销/);
  assert.match(byId.api.message, /API.*桌面快照/);
  assert.doesNotMatch(byId.api.message, /登录已失效|吊销/);
  assert.equal(byId.valid.total, 57.28);
});

test("formatCreditAmount 保留小数，formatExpiryDateTime 非法值回退占位", async () => {
  const mod = await load();
  assert.equal(mod.formatCreditAmount(0.1), "0.1");
  assert.equal(mod.formatCreditAmount(Number.NaN), "—");
  assert.equal(mod.formatExpiryDateTime(Number.NaN), "—");
});

test("查询失败/未采集账号排最后，成功账号按积分降序（失败账号即使有历史积分也不混入前面）", async () => {
  const mod = await load();
  const cutoff = cutoffFor(mod, "2026-12-26");
  const rows = mod.queryExpiringCredits(
    [
      { id: "bad", nickname: "失效号" },
      { id: "small", nickname: "小积分" },
      { id: "big", nickname: "大积分" },
    ],
    {
      bad: { ok: false, error: "token 失效", updatedAt: 1, resources: [resource({ packageName: "历史包", remaining: 999, expireAt: new Date(2026, 11, 25).getTime() })] },
      small: credit([resource({ packageName: "小包", remaining: 5, expireAt: new Date(2026, 11, 25).getTime() })]),
      big: credit([resource({ packageName: "大包", remaining: 50, expireAt: new Date(2026, 11, 25).getTime() })]),
    },
    cutoff,
  );
  assert.deepEqual(rows.map((row) => row.accountId), ["big", "small", "bad"]);
});
