import assert from "node:assert/strict";
import test from "node:test";
import { all, button, calls, change, config, deferred, input, loadProxyPage, settle, text, usage } from "./helpers/proxy-fixture.mjs";

const rule = (patch = {}) => ({
  model: "model-a",
  limit_tokens: 100,
  window_hours: 24,
  warn_percent: 80,
  pause_percent: 95,
  ...patch,
});

const entry = (uid, patch = {}) => ({
  uid,
  model: "model-a",
  usedTokens: 20,
  limitTokens: 100,
  windowHours: 24,
  warnPercent: 80,
  pausePercent: 95,
  percent: 20,
  warning: false,
  paused: false,
  resumeAt: null,
  missingUsageRequests: 0,
  ...patch,
});

async function ready(fixture) {
  await settle();
  fixture.render();
  return fixture;
}

function openSettings(fixture) {
  fixture.simulateTabs = true;
  all(fixture.tree, node => node.type === "Tabs")[0].props.onValueChange("settings");
  fixture.render();
}

async function refreshUsage(fixture) {
  button(fixture.tree, "刷新预算").props.onClick();
  await settle();
  await settle();
  fixture.render();
}

test("model budget progress distinguishes warning, pause, unknown usage, and saved-rule drift", async t => {
  const rules = [rule()];
  const cfg = config();
  cfg.domestic.model_budgets = [rule({ warn_percent: 85 })];
  const usagePayload = {
    ...structuredClone(usage),
    modelBudgets: {
      edition: "domestic",
      generatedAt: 1_800_000_000_000,
      trackingSince: 1_799_000_000_000,
      error: null,
      rules,
      entries: [
        entry("d1", { usedTokens: 80, percent: 80, warning: true }),
        entry("d2", { usedTokens: 95, percent: 95, warning: true, paused: true, resumeAt: 1_800_000_060_000 }),
        entry("d3", { usedTokens: 20, percent: 20, paused: true, missingUsageRequests: 1 }),
      ],
    },
  };
  const f = await loadProxyPage(t, {
    getProxyConfig: async () => cfg,
    getProxyUsage: async () => structuredClone(usagePayload),
    getAccounts: async () => ({ accounts: [
      { id: "d1", uid: "d1", nickname: "账号甲", edition: "domestic" },
      { id: "d2", uid: "d2", nickname: "账号乙", edition: "domestic" },
      { id: "d3", uid: "d3", nickname: "账号丙", edition: "domestic" },
    ] }),
  });
  await ready(f);

  const content = text(f.tree);
  assert.match(content, /配置有未保存修改/);
  assert.match(content, /不代表官方真实剩余额度/);
  assert.match(content, /接近预算/);
  assert.match(content, /已暂停新请求/);
  assert.match(content, /保护性暂停/);
  const bars = all(f.tree, node => node.props?.role === "progressbar");
  assert.deepEqual(bars.map(node => node.props["aria-valuenow"]), [80, 95, 20]);

  const copyButtons = all(f.tree, node => node.type === "Button" && text(node).trim() === "复制交接提醒");
  copyButtons.at(-1).props.onClick();
  await settle();
  await settle();
  f.render();
  assert.match(f.clipboardWrites.at(-1), /项目日志和交接文档/);
  assert.match(text(f.tree), /交接提醒已复制/);
});

test("budget settings reject an empty rule and save an exact model budget", async t => {
  const cfg = config();
  const savedRule = rule({ model: "deepseek-v4.1-flash", limit_tokens: 1000 });
  const savedUsage = {
    ...structuredClone(usage),
    modelBudgets: {
      edition: "domestic",
      generatedAt: 1_800_000_000_000,
      trackingSince: 1_799_000_000_000,
      error: null,
      rules: [savedRule],
      entries: [],
    },
  };
  const f = await loadProxyPage(t, {
    getProxyConfig: async () => cfg,
    getProxyUsage: async () => structuredClone(savedUsage),
  });
  await ready(f);
  openSettings(f);
  assert.match(text(f.tree), /尚未配置预算/);

  button(f.tree, "添加模型预算").props.onClick();
  f.render();
  await button(f.tree, "保存").props.onClick();
  f.render();
  assert.equal(calls(f, "saveProxyEditionConfig").length, 0);
  assert.match(text(f.tree), /完整模型 ID|填写每条预算规则/);

  change(input(f.tree, "填写反代实际调用的模型 ID"), "  deepseek-v4.1-flash  ");
  f.render();
  input(f.tree, "请填写额度").props.onChange({ target: { value: "1000", valueAsNumber: 1000 } });
  f.render();
  await button(f.tree, "保存").props.onClick();
  await ready(f);

  const saved = calls(f, "saveProxyEditionConfig").at(-1)?.args;
  assert.equal(saved?.[0], "domestic");
  assert.deepEqual(saved?.[1].model_budgets, [rule({
    model: "deepseek-v4.1-flash",
    limit_tokens: 1000,
  })]);
  assert.doesNotMatch(text(f.tree), /配置有未保存修改/);
});

test("a corrupt budget ledger is visible and withholds percentages", async t => {
  const payload = {
    ...structuredClone(usage),
    modelBudgets: {
      edition: "domestic",
      generatedAt: 1_800_000_000_000,
      trackingSince: null,
      error: "账本 JSON 损坏",
      rules: [rule()],
      entries: [entry("d1", { percent: 95, paused: true })],
    },
  };
  const f = await loadProxyPage(t, { getProxyUsage: async () => structuredClone(payload) });
  await ready(f);
  assert.match(text(f.tree), /预算账本暂不可用/);
  assert.match(text(f.tree), /账本 JSON 损坏/);
  assert.equal(all(f.tree, node => node.props?.role === "progressbar").length, 0);
});

test("budget loading states never mark saved rules dirty and distinguish failure, unsupported, and mismatch", async t => {
  const cfg = config();
  cfg.domestic.model_budgets = [rule()];
  const first = deferred();
  let mode = "pending";
  const payload = {
    ...structuredClone(usage),
    modelBudgets: {
      edition: "international",
      generatedAt: 1_800_000_000_000,
      trackingSince: 1_799_000_000_000,
      error: null,
      rules: [rule()],
      entries: [],
    },
  };
  const f = await loadProxyPage(t, {
    getProxyConfig: async () => cfg,
    getProxyUsage: async () => {
      if (mode === "pending") return first.promise;
      if (mode === "error") throw new Error("usage offline");
      if (mode === "unsupported") return structuredClone(usage);
      return structuredClone(payload);
    },
  });
  f.render();
  assert.match(text(f.tree), /正在读取预算记录/);
  assert.doesNotMatch(text(f.tree), /配置有未保存修改/);

  mode = "error";
  first.reject(new Error("usage offline"));
  await ready(f);
  assert.match(text(f.tree), /预算进度加载失败/);
  assert.doesNotMatch(text(f.tree), /配置有未保存修改/);

  mode = "unsupported";
  await refreshUsage(f);
  assert.match(text(f.tree), /当前服务未返回模型预算进度/);
  assert.doesNotMatch(text(f.tree), /配置有未保存修改/);

  mode = "mismatch";
  await refreshUsage(f);
  assert.match(text(f.tree), /版本与当前入口不匹配/);
  assert.doesNotMatch(text(f.tree), /配置有未保存修改/);
});

test("near-limit reminder appears once per entry, can be dismissed, and returns after recovery", async t => {
  const warning = entry("d1", { usedTokens: 84, percent: 84, warning: true });
  let entries = [warning];
  const f = await loadProxyPage(t, {
    getProxyConfig: async () => config(),
    getProxyUsage: async () => ({
      ...structuredClone(usage),
      modelBudgets: {
        edition: "domestic",
        generatedAt: 1_800_000_100_000,
        trackingSince: 1_799_000_000_000,
        error: null,
        rules: [rule()],
        entries: structuredClone(entries),
      },
    }),
  });
  await ready(f);
  assert.match(text(f.tree), /有 1 个账号模型条目已接近预算上限/);

  const bannerCopy = all(f.tree, node => node.type === "Button" && text(node).trim() === "复制交接提醒")[0];
  bannerCopy.props.onClick();
  await settle();
  await settle();
  assert.match(f.clipboardWrites.at(-1), /不存在则创建，存在则更新/);
  assert.match(text(f.tree), /有 1 个账号模型条目已接近预算上限/);
  assert.equal(f.messages.at(-1).kind, "success");
  assert.match(f.messages.at(-1).args[0], /交接提醒已复制/);

  button(f.tree, "知道了").props.onClick();
  f.render();
  assert.doesNotMatch(text(f.tree), /有 1 个账号模型条目已接近预算上限/);
  await refreshUsage(f);
  assert.doesNotMatch(text(f.tree), /有 1 个账号模型条目已接近预算上限/);

  entries = [];
  await refreshUsage(f);
  entries = [warning];
  await refreshUsage(f);
  assert.match(text(f.tree), /有 1 个账号模型条目已接近预算上限/);

  button(f.tree, "知道了").props.onClick();
  f.render();
  entries = [entry("d1", { usedTokens: 97, percent: 97, warning: true, paused: true })];
  await refreshUsage(f);
  assert.match(text(f.tree), /有 1 个账号模型条目已达到预算暂停条件/);
});
