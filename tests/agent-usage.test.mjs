import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";

const { module: usage } = await runnerImport(fileURLToPath(new URL("../src/lib/agent-usage.ts", import.meta.url)), { configFile: false });
const row = (overrides = {}) => ({ source: "workbuddy", available: true, todayTokens: null, todayUsage: null, usageStatus: "missing", usageErrors: 0, lastUsageAt: null, active: 0, ...overrides });
const totals = { total: 115, input: 90, output: 20, cacheRead: 60, cacheWrite: 5, records: 2 };

test("compact usage uses the application language and preserves unknown and zero", () => {
  assert.equal(usage.formatTokens(1_310_921, 'en'), '1.3M');
  assert.equal(usage.formatTokens(1_310_921, 'zh-CN'), '131.1万');
  assert.equal(usage.formatTokens(null, 'en'), '—');
  assert.equal(usage.formatTokens(0, 'en'), '0');
});

test("usage distinguishes no data from an observed zero and sums cached input once", () => {
  assert.equal(usage.todayUsage([row()]), null);
  assert.equal(usage.todayTokens([row()]), null);
  const zero = Object.fromEntries(Object.keys(totals).map(key => [key, 0]));
  const sources = [row(), row({ todayTokens: 0, todayUsage: zero, usageStatus: "idle" }), row({ todayTokens: 115, todayUsage: totals, usageStatus: "ready" })];
  assert.deepEqual(usage.todayUsage(sources), totals);
  assert.equal(usage.todayTokens(sources), 115);
  assert.equal(usage.todayUsage([sources[1]]).total, 0);
});

test("usage explains absent directories, empty logs, undated records and partial reads", () => {
  assert.equal(usage.usageLabel(row({ available: false })), "未发现日志目录");
  assert.equal(usage.usageLabel(row()), "尚无可读用量记录");
  assert.equal(usage.usageLabel(row({ usageStatus: "idle" })), "今日暂无调用");
  assert.equal(usage.usageLabel(row({ usageStatus: "undated" })), "记录缺少时间信息");
  assert.equal(usage.usageLabel(row({ usageStatus: "error", usageErrors: 1 })), "用量记录解析失败");
  assert.equal(usage.usageLabel(row({ usageStatus: "ready", todayUsage: totals, usageErrors: 1 })), "部分记录未能读取");
});
