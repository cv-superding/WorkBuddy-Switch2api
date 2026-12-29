import assert from "node:assert/strict";
import test from "node:test";
import { all, button, calls, change, config, deferred, input, loadProxyApi, loadProxyPage, settle, status, text } from "./helpers/proxy-fixture.mjs";

const catalog = { editions: [
  { edition: "domestic", label: "国内版", models: ["cn-1", "cn-2"] },
  { edition: "international", label: "国际版", models: ["intl-1", "intl-2"] },
], models: ["cn-1", "cn-2", "intl-1", "intl-2"] };
const running = { ...status, running: true, endpoints: status.endpoints.map(ep => ({ ...ep, enabled: true, running: true })) };
function configured() {
  const cfg = config();
  for (const ep of Object.values(cfg)) ep.enabled = true;
  cfg.domestic.api_keys = [{ key: "", note: "", models: [] }, { key: "mock-value", note: "Limited", models: ["cn-*"] }];
  cfg.domestic.extra_models = ["cn-2", "own-model"];
  cfg.domestic.aliases = { fast: "cn-2" };
  return cfg;
}
const page = (t, overrides = {}, edition) => loadProxyPage(t, {
  getProxyConfig: async () => configured(), getProxyStatus: async () => running, getProxyModels: async () => catalog,
  ...overrides,
}, edition);
const select = (f, name) => all(f.tree, n => n.type === "select" && n.props["aria-label"] === name)[0];
const activeTab = (f) => all(f.tree, n => n.type === "Tabs")[0].props.value;
function switchTab(f, value) {
  f.simulateTabs = true;
  all(f.tree, n => n.type === "Tabs")[0].props.onValueChange(value);
  f.render();
}
const write = (f) => button(f.tree, "一键导入").props.onClick();
const requests = (f) => calls(f, "importAgentModel").map(c => c.args[0]);
const refresh = async (f) => { await settle(); f.render(); };
const visibleActions = (f, label) => all(f.tree, n => n.type === "Button" && text(n).trim() === label);
const clientChoice = (f, label) => all(f.tree, n => n.type === "button" && text(n).startsWith(label))[0];

for (const [edition, model, listen] of [["domestic", "cn-2", "127.0.0.1:18080"], ["international", "intl-2", "127.0.0.1:18081"]]) {
  test(edition + " model dialog copies only its own IDs and opens the selected model without writing", async t => {
    const f = await page(t, {}, edition);
    button(f.tree, "获取模型ID").props.onClick(); await refresh(f);
    const dialog = all(f.tree, n => n.type === "Dialog" && n.props.open)[0];
    const group = catalog.editions.find(g => g.edition === edition);
    assert.match(text(dialog), new RegExp(group.label + "可用模型 ID"));
    assert.doesNotMatch(text(dialog), edition === "domestic" ? /intl-/ : /cn-/);
    button(dialog, "复制全部").props.onClick(); await refresh(f);
    assert.deepEqual(f.clipboardWrites, [group.models.join("\n")]);
    all(dialog, n => n.props["aria-label"] === "导入 " + model + " 到 Agent")[0].props.onClick(); f.render();
    assert.equal(activeTab(f), "client");
    assert.equal(all(f.tree, n => n.type === "Dialog" && n.props.open).length, 0);
    assert.equal(select(f, "模型 ID").props.value, model);
    assert.deepEqual(requests(f), []);
    await write(f); f.render();
    assert.deepEqual(requests(f), [{ agent: "opencode", model, edition, listen, keyIndex: null, revision: edition + "-r1" }]);
  });
}

test("Claude import keeps original key indices, blocks duplicate writes and copies only a scoped launch command", async t => {
  const pending = deferred();
  const f = await page(t, { importAgentModel: () => pending.promise });
  assert.deepEqual(all(select(f, "模型 ID"), n => n.type === "option").map(text), ["cn-1", "cn-2", "own-model", "fast"]);
  change(select(f, "模型 ID"), "fast"); change(select(f, "API Key"), "1");
  all(f.tree, n => n.type === "button" && text(n).includes("Claude Code"))[0].props.onClick(); f.render();
  assert.doesNotMatch(text(f.tree), /mock-value|domestic-key/);
  const started = write(f); await write(f); f.render();
  assert.equal(button(f.tree, "一键导入").props.disabled, true);
  assert.equal(select(f, "API Key").props.disabled, true);
  assert.deepEqual(requests(f), [{ agent: "claude", model: "fast", edition: "domestic", listen: "127.0.0.1:18080", keyIndex: 1, revision: "domestic-r1" }]);
  pending.resolve({ path: "fixture/claude.json", backup: "fixture/claude.bak" }); await started; f.render();
  assert.ok(text(f.tree).includes("fixture/claude.bak"));
  await button(f.tree, "复制启动命令").props.onClick();
  assert.deepEqual(f.clipboardWrites, ['claude --settings "$HOME/.wb-switch/agents/claude-domestic.json"']);
});

test("late clipboard responses cannot update a newer Claude import", async t => {
  const f = await page(t);
  switchTab(f, "client");
  all(f.tree, n => n.type === "button" && text(n).includes("Claude Code"))[0].props.onClick();
  f.render();
  await write(f);
  f.render();
  for (const model of ["cn-2", "cn-1"]) {
    const clipboard = deferred();
    navigator.clipboard.writeText = () => clipboard.promise;
    const copy = button(f.tree, "复制启动命令").props.onClick();
    change(select(f, "模型 ID"), model);
    f.render();
    await write(f);
    f.render();
    if (model === "cn-2") clipboard.resolve();
    else clipboard.reject(new Error("clipboard denied"));
    await copy;
    f.render();
    assert.ok(text(f.tree).includes("已导入 " + model));
    assert.doesNotMatch(text(f.tree), /复制失败|已复制/);
    assert.ok(button(f.tree, "复制启动命令"));
  }
});

test("dirty endpoint blocks import until save, retains an unchanged key and sends the new revision only on import", async t => {
  const f = await page(t);
  change(select(f, "API Key"), "1"); f.render(); await write(f); f.render();
  assert.match(text(f.tree), /已导入/);
  change(input(f.tree, "proxy-key-domestic"), "new-test-value"); f.render();
  assert.equal(visibleActions(f, "一键导入").length, 0);
  button(f.tree, "前往配置").props.onClick(); f.render(); assert.equal(activeTab(f), "settings");
  await button(f.tree, "保存").props.onClick(); await refresh(f);
  const [, snapshot] = calls(f, "saveProxyEditionConfig")[0].args;
  assert.equal(snapshot.api_key, "new-test-value");
  assert.equal("importRevision" in snapshot, false);
  assert.doesNotMatch(text(f.tree), /已导入/);
  assert.equal(select(f, "API Key").props.value, "1");
  await write(f);
  assert.equal(requests(f).at(-1).revision, "domestic-r2");
  assert.equal(requests(f).at(-1).keyIndex, 1);
});

test("saving preserves the client and resolves the selected Key after earlier Keys are removed", async t => {
  const cfg = configured();
  cfg.domestic.api_keys = [
    { key: "fixture-earlier-key", note: "earlier", models: [] },
    { key: "fixture-selected-key", note: "selected", models: [] },
  ];
  const f = await page(t, { getProxyConfig: async () => cfg });
  switchTab(f, "client");
  all(f.tree, node => node.type === "button" && text(node).includes("Claude Code"))[0].props.onClick();
  change(select(f, "API Key"), "1");
  f.render();
  switchTab(f, "settings");
  all(f.tree, node => node.props?.["aria-label"] === "删除这把 Key")[0].props.onClick();
  f.render();
  await button(f.tree, "保存").props.onClick();
  await refresh(f);
  switchTab(f, "client");
  assert.equal(select(f, "API Key").props.value, "0");
  await write(f);
  assert.equal(requests(f).at(-1).agent, "claude");
  assert.equal(requests(f).at(-1).keyIndex, 0);
  assert.equal(requests(f).at(-1).revision, "domestic-r2");
  assert.doesNotMatch(text(f.tree), /fixture-earlier-key|fixture-selected-key/);
});

test("removing the selected Key requires an explicit replacement before import", async t => {
  const cfg = configured();
  cfg.domestic.api_keys = [{ key: "fixture-selected-key", note: "selected", models: [] }];
  const f = await page(t, { getProxyConfig: async () => cfg });
  switchTab(f, "client");
  change(select(f, "API Key"), "0");
  f.render();
  switchTab(f, "settings");
  all(f.tree, node => node.props?.["aria-label"] === "删除这把 Key")[0].props.onClick();
  f.render();
  await button(f.tree, "保存").props.onClick();
  await refresh(f);
  switchTab(f, "client");
  assert.equal(select(f, "API Key").props.value, "");
  assert.equal(button(f.tree, "一键导入").props.disabled, true);
  await write(f);
  assert.equal(requests(f).length, 0);
  change(select(f, "API Key"), "main");
  f.render();
  await write(f);
  assert.equal(requests(f).at(-1).keyIndex, null);
});

for (const kind of ["main", "extra"]) {
  test("replacing the selected " + kind + " Key requires confirmation even when its index is unchanged", async t => {
    const f = await page(t);
    switchTab(f, "client");
    if (kind === "extra") change(select(f, "API Key"), "1");
    f.render();
    switchTab(f, "settings");
    const field = kind === "main" ? input(f.tree, "proxy-key-domestic")
      : all(f.tree, node => node.type === "Input" && node.props.value === "mock-value")[0];
    change(field, "fixture-replacement-key");
    f.render();
    await button(f.tree, "保存").props.onClick();
    await refresh(f);
    switchTab(f, "client");
    assert.equal(select(f, "API Key").props.value, "");
    assert.equal(button(f.tree, "一键导入").props.disabled, true);
    await write(f);
    assert.deepEqual(requests(f), []);
    change(select(f, "API Key"), kind === "main" ? "main" : "1");
    f.render();
    await write(f);
    assert.equal(requests(f)[0].keyIndex, kind === "main" ? null : 1);
    assert.equal(requests(f)[0].revision, "domestic-r2");
    assert.doesNotMatch(text(f.tree), /fixture-replacement-key/);
  });
}

for (const authenticated of [false, true]) {
  test("changing authentication " + (authenticated ? "to none" : "from none") + " requires an explicit import choice", async t => {
    const cfg = configured();
    cfg.domestic.api_key = authenticated ? "fixture-original-key" : "";
    cfg.domestic.api_keys = [];
    const f = await page(t, { getProxyConfig: async () => cfg });
    switchTab(f, "client");
    assert.equal(select(f, "API Key").props.value, authenticated ? "main" : "none");
    switchTab(f, "settings");
    change(input(f.tree, "proxy-key-domestic"), authenticated ? "" : "fixture-new-key");
    f.render();
    await button(f.tree, "保存").props.onClick();
    await refresh(f);
    switchTab(f, "client");
    assert.equal(select(f, "API Key").props.value, "");
    assert.equal(button(f.tree, "一键导入").props.disabled, true);
    await write(f);
    assert.deepEqual(requests(f), []);
    change(select(f, "API Key"), authenticated ? "none" : "main");
    f.render();
    await write(f);
    assert.equal(requests(f)[0].keyIndex, null);
    assert.equal(requests(f)[0].revision, "domestic-r2");
  });
}

test("saving local-only routing supersedes in-flight cloud results and filters legacy extras", async t => {
  const old = deferred();
  let reads = 0;
  const local = { edition: "domestic", models: ["ollama/mini", "workbuddy-local"],
    modelsMeta: { "ollama/mini": { local: true }, "workbuddy-local": { virtual: true } } };
  const f = await page(t, {
    getAccounts: async () => ({ accounts: [] }),
    getProxyModels: async () => ++reads === 1 ? old.promise : { editions: [local], models: local.models },
  });
  all(f.tree, n => n.type === "button" && text(n) === "纯本地")[0].props.onClick();
  f.render();
  await button(f.tree, "保存").props.onClick();
  f.render();
  assert.equal(calls(f, "saveProxyEditionConfig").length, 0);
  all(f.tree, n => n.type === "Switch" && n.props["aria-label"]?.includes("Ollama"))[0].props.onCheckedChange(true);
  f.render();
  await button(f.tree, "保存").props.onClick();
  await refresh(f);
  const [edition, snapshot] = calls(f, "saveProxyEditionConfig")[0].args;
  assert.equal(edition, "domestic");
  assert.equal(snapshot.model_routing.mode, "local");
  assert.equal(snapshot.model_routing.ollama, true);
  old.resolve(catalog);
  await refresh(f);
  assert.deepEqual(all(select(f, "模型 ID"), n => n.type === "option").map(text), local.models);
  await write(f);
  assert.equal(requests(f)[0].model, "ollama/mini");
  assert.equal(requests(f)[0].revision, "domestic-r2");
});

test("immediate import uses the listener address normalized by the backend", async t => {
  const listen = "[::1]:7863";
  const f = await page(t, {
    getProxyStatus: async () => ({ ...running, endpoints: [{ ...running.endpoints[0], listen }] }),
    saveProxyEditionConfig: async () => ({
      ok: true, listen, importRevision: "ipv6", endpoints: [{ edition: "domestic", ok: true }],
    }),
  });
  change(input(f.tree, "proxy-listen-domestic"), "[0:0:0:0:0:0:0:1]:07863");
  f.render();
  await button(f.tree, "保存").props.onClick();
  await refresh(f);
  assert.equal(input(f.tree, "proxy-listen-domestic").props.value, listen);
  await write(f);
  assert.equal(requests(f)[0].listen, listen);
  assert.equal(requests(f)[0].revision, "ipv6");
});

test("a previous edition's slow request cannot replace the active catalog or its revision", async t => {
  const slow = deferred();
  const f = await page(t, { getProxyModels: edition => edition === "domestic" ? slow.promise : Promise.resolve(catalog) });
  f.setEdition("international");
  assert.equal(select(f, "模型 ID"), undefined);
  await refresh(f);
  slow.resolve({ editions: [catalog.editions[0]] }); await refresh(f);
  assert.equal(select(f, "模型 ID").props.value, "intl-1");
  assert.doesNotMatch(text(f.tree), /own-model|Limited/);
  await write(f);
  assert.equal(requests(f)[0].revision, "international-r1");
});

test("the initial routed model survives reordering and cannot silently switch on removal", async t => {
  const cfg = configured();
  cfg.domestic.model_routing = { mode: "local", ollama: true, lmstudio: false, free_only: false, local_model: "" };
  const first = "ollama/org/" + "a".repeat(505) + ":q4";
  const other = "ollama/other";
  let models = [first, other];
  const f = await page(t, {
    getProxyConfig: async () => cfg,
    getProxyModels: async () => ({ editions: [{ edition: "domestic", models }], models }),
  });
  assert.equal(select(f, "模型 ID").props.value, first);
  models = [other, first];
  button(f.tree, "刷新模型").props.onClick();
  await refresh(f);
  assert.equal(select(f, "模型 ID").props.value, first);
  await write(f);
  f.render();
  assert.equal(requests(f)[0].model, first);

  models = [other];
  button(f.tree, "刷新模型").props.onClick();
  await refresh(f);
  assert.equal(select(f, "模型 ID").props.value, "");
  assert.equal(button(f.tree, "一键导入").props.disabled, true);
  await write(f);
  assert.equal(requests(f).length, 1);
  change(select(f, "模型 ID"), other);
  f.render();
  await write(f);
  assert.deepEqual(requests(f).map(request => request.model), [first, other]);
});

test("saving settings keeps the selected model until the user replaces a missing one", async t => {
  const cfg = configured();
  cfg.domestic.model_routing = { mode: "local", ollama: true, lmstudio: false, free_only: false, local_model: "" };
  let models = ["ollama/first", "ollama/chosen"];
  const f = await page(t, {
    getProxyConfig: async () => cfg,
    getProxyModels: async () => ({ editions: [{ edition: "domestic", models }], models }),
  });
  change(select(f, "模型 ID"), "ollama/chosen");
  f.render();
  await button(f.tree, "保存").props.onClick();
  await refresh(f);
  assert.equal(select(f, "模型 ID").props.value, "ollama/chosen");
  await write(f);
  f.render();
  assert.deepEqual(requests(f).map(request => request.model), ["ollama/chosen"]);

  models = ["ollama/first"];
  await button(f.tree, "保存").props.onClick();
  await refresh(f);
  assert.equal(select(f, "模型 ID").props.value, "");
  assert.equal(button(f.tree, "一键导入").props.disabled, true);
  await write(f);
  assert.equal(requests(f).length, 1);
  change(select(f, "模型 ID"), "ollama/first");
  f.render();
  await write(f);
  assert.deepEqual(requests(f).map(request => request.model), ["ollama/chosen", "ollama/first"]);
});

test("refreshing a routed catalog requires a new selection when the selected model disappears", async t => {
  const cfg = configured();
  cfg.domestic.model_routing = { mode: "local", ollama: true, lmstudio: false, free_only: false, local_model: "" };
  const local = models => ({ editions: [{ edition: "domestic", models }], models });
  const f = await page(t, {
    getProxyConfig: async () => cfg,
    getProxyModels: async () => local(["ollama/first", "ollama/removed"]),
  });
  change(select(f, "模型 ID"), "ollama/removed");
  f.render();
  assert.equal(select(f, "模型 ID").props.value, "ollama/removed");

  const pending = deferred();
  f.api.handlers.getProxyModels = () => pending.promise;
  button(f.tree, "刷新模型").props.onClick();
  f.render();
  assert.equal(button(f.tree, "一键导入").props.disabled, true);
  await write(f);
  pending.resolve(local(["ollama/first", "ollama/replacement"]));
  await refresh(f);
  assert.equal(select(f, "模型 ID").props.value, "");
  assert.equal(button(f.tree, "一键导入").props.disabled, true);
  await write(f);
  assert.deepEqual(requests(f), []);

  change(select(f, "模型 ID"), "ollama/replacement");
  f.render();
  await write(f);
  assert.deepEqual(requests(f).map(request => request.model), ["ollama/replacement"]);
});

async function openImportChoice(f, model) {
  switchTab(f, "settings");
  button(f.tree, "获取模型ID").props.onClick();
  await refresh(f);
  const dialog = all(f.tree, n => n.type === "Dialog" && n.props.open)[0];
  return all(dialog, n => n.props["aria-label"] === "导入 " + model + " 到 Agent")[0];
}

test("choosing the same catalog entry again replaces a later manual selection", async t => {
  const f = await page(t);
  (await openImportChoice(f, "cn-1")).props.onClick();
  f.render();
  change(select(f, "模型 ID"), "cn-2");
  f.render();
  assert.equal(select(f, "模型 ID").props.value, "cn-2");
  (await openImportChoice(f, "cn-1")).props.onClick();
  f.render();
  assert.equal(select(f, "模型 ID").props.value, "cn-1");
  await write(f);
  assert.deepEqual(requests(f).map(request => request.model), ["cn-1"]);
});

test("the catalog cannot reset an in-flight import by opening a different model", async t => {
  const pending = deferred();
  const f = await page(t, { importAgentModel: () => pending.promise });
  switchTab(f, "client");
  const started = write(f);
  const other = await openImportChoice(f, "cn-2");
  assert.equal(other.props.disabled, true);
  pending.resolve({ path: "fixture/agent.json", backup: null });
  await started;
  f.render();
  const unlocked = all(f.tree, n => n.props["aria-label"] === "导入 cn-2 到 Agent")[0];
  assert.equal(unlocked.props.disabled, false);
  unlocked.props.onClick();
  f.render();
  assert.equal(select(f, "模型 ID").props.value, "cn-2");
  assert.doesNotMatch(text(f.tree), /已导入/);
  assert.deepEqual(requests(f).map(request => request.model), ["cn-1"]);
});

test("returning to the client tab cannot silently replace a removed model", async t => {
  const f = await page(t);
  switchTab(f, "client");
  change(select(f, "模型 ID"), "cn-1");
  f.render();
  f.api.handlers.getProxyModels = async () => ({
    editions: [{ edition: "domestic", models: ["cn-2"] }], models: ["cn-2"],
  });
  button(f.tree, "刷新模型").props.onClick();
  await refresh(f);
  assert.equal(button(f.tree, "一键导入").props.disabled, true);
  switchTab(f, "usage");
  switchTab(f, "client");
  assert.equal(select(f, "模型 ID").props.value, "");
  assert.equal(button(f.tree, "一键导入").props.disabled, true);
  await write(f);
  assert.deepEqual(requests(f), []);
  change(select(f, "模型 ID"), "cn-2");
  f.render();
  await write(f);
  assert.deepEqual(requests(f).map(request => request.model), ["cn-2"]);
});

test("switching tabs during an import keeps the draft and prevents duplicate writes", async t => {
  const pending = deferred();
  const f = await page(t, { importAgentModel: () => pending.promise });
  switchTab(f, "client");
  change(select(f, "模型 ID"), "cn-2");
  change(select(f, "API Key"), "1");
  all(f.tree, n => n.type === "button" && text(n).includes("Claude Code"))[0].props.onClick();
  f.render();
  const started = write(f);
  switchTab(f, "settings");
  switchTab(f, "client");
  const retry = write(f);
  pending.resolve({ path: "fixture/claude.json", backup: null });
  await Promise.all([started, retry]);
  f.render();
  assert.equal(requests(f).length, 1);
  assert.equal(select(f, "模型 ID").props.value, "cn-2");
  assert.equal(select(f, "API Key").props.value, "1");
  assert.match(text(f.tree), /fixture\/claude.json/);
  assert.ok(button(f.tree, "复制启动命令"));
});

test("saving during an import keeps its write guard and discards the older revision's feedback", async t => {
  const pending = deferred();
  const f = await page(t, { importAgentModel: () => pending.promise });
  switchTab(f, "client");
  all(f.tree, node => node.type === "button" && text(node).includes("Claude Code"))[0].props.onClick();
  f.render();
  const started = write(f);
  switchTab(f, "settings");
  await button(f.tree, "保存").props.onClick();
  await refresh(f);
  switchTab(f, "client");
  assert.equal(button(f.tree, "一键导入").props.disabled, true);
  await write(f);
  assert.equal(requests(f).length, 1);
  pending.resolve({ path: "fixture/outdated.json", backup: null });
  await started;
  f.render();
  assert.doesNotMatch(text(f.tree), /已导入|fixture[/]outdated.json/);
  f.api.handlers.importAgentModel = async () => ({ path: "fixture/current.json", backup: null });
  await write(f);
  f.render();
  assert.deepEqual(requests(f).map(request => [request.agent, request.revision]), [["claude", "domestic-r1"], ["claude", "domestic-r2"]]);
  assert.match(text(f.tree), /fixture[/]current.json/);
});

test("catalog refresh failure drops stale models and retry recovers", async t => {
  const f = await page(t, {}, "international");
  f.api.handlers.getProxyModels = async () => { throw new Error("Failed to load"); };
  button(f.tree, "刷新模型").props.onClick(); await refresh(f);
  assert.match(text(f.tree), /获取模型失败/);
  assert.equal(button(f.tree, "一键导入").props.disabled, true);
  assert.doesNotMatch(text(f.tree), /intl-1/);
  f.api.handlers.getProxyModels = async () => catalog;
  button(f.tree, "刷新模型").props.onClick(); await refresh(f);
  assert.doesNotMatch(text(f.tree), /获取模型失败/);
  assert.equal(button(f.tree, "一键导入").props.disabled, false);
});

test("write errors are actionable, redact unexpected diagnostics and allow retry", async t => {
  const f = await page(t);
  for (const [reason, message] of [["restricted", /无权使用/], ["changed", /配置已变更/], ["configDirectory", /配置目录使用了相对路径/], ["mock-value", /写入失败/]]) {
    f.api.handlers.importAgentModel = async () => { throw new Error(reason); };
    await write(f); f.render();
    assert.match(text(f.tree), message);
    assert.doesNotMatch(text(f.tree), /已导入|mock-value/);
  }
  f.api.handlers.importAgentModel = async () => ({ path: "fixture/opencode.json", backup: null });
  await write(f); f.render();
  assert.match(text(f.tree), /已导入/);
  assert.doesNotMatch(text(f.tree), /写入失败/);
});

for (const [label, overrides] of [["Web", { isDesktop: () => false }], ["Demo", { isDemoMode: () => true }]]) {
  test(label + " keeps copy available but exposes no import actions", async t => {
    const f = await page(t, overrides);
    button(f.tree, "获取模型ID").props.onClick(); await refresh(f);
    assert.equal(visibleActions(f, "导入到 Agent").length, 0);
    assert.equal(visibleActions(f, "一键导入").length, 0);
    assert.match(text(f.tree), /请在桌面版导入/);
    assert.equal(button(f.tree, "复制全部").props.disabled, false);
    assert.deepEqual(requests(f), []);
  });
}

test("a failed status refresh or changed listener suppresses writes until the saved address is running", async t => {
  const f = await page(t);
  f.api.handlers.getProxyStatus = async () => { throw new Error("Status failed"); };
  button(f.tree, "刷新模型").props.onClick(); await refresh(f);
  assert.equal(visibleActions(f, "一键导入").length, 0);
  f.api.handlers.getProxyStatus = async () => ({ ...running, endpoints: [{ ...running.endpoints[0], listen: "127.0.0.1:18082" }] });
  button(f.tree, "刷新模型").props.onClick(); await refresh(f);
  assert.equal(visibleActions(f, "一键导入").length, 0);
  f.api.handlers.getProxyStatus = async () => running;
  button(f.tree, "刷新模型").props.onClick(); await refresh(f);
  assert.equal(button(f.tree, "一键导入").props.disabled, false);
});

test("an old desktop configuration without an import revision cannot start a write", async t => {
  const cfg = configured(); delete cfg.domestic.importRevision;
  const f = await page(t, { getProxyConfig: async () => cfg });
  const [action] = visibleActions(f, "一键导入");
  if (action) {
    assert.equal(action.props.disabled, true);
    await action.props.onClick();
  }
  assert.deepEqual(requests(f), []);
});

test("Web API never sends an import request to the HTTP transport", async t => {
  const web = await loadProxyApi(t, false);
  await assert.rejects(web.api.importAgentModel({}), /unavailable/);
  assert.deepEqual(web.calls, []);
});

for (const [agent, label] of [["codebuddy", "CodeBuddy IDE"], ["codebuddy-cli", "CodeBuddy CLI"], ["workbuddy", "WorkBuddy"]]) {
  for (const edition of ["domestic", "international"]) {
    test(label + " imports the saved " + edition + " endpoint and shows the correct model file", async t => {
      const f = await page(t, {}, edition);
      switchTab(f, "client");
      all(f.tree, n => n.type === "button" && text(n).includes(label))[0].props.onClick();
      f.render();
      assert.ok(text(f.tree).includes("/v1/chat/completions"));
      const path = agent !== "workbuddy" ? "~/.codebuddy/models.json"
        : edition === "international" ? "~/.workbuddy-ai/models.json" : "~/.workbuddy/models.json";
      assert.ok(text(f.tree).includes(path));
      if (agent === "codebuddy-cli") {
        assert.match(text(f.tree), /CODEBUDDY_CONFIG_DIR/);
      }
      await write(f);
      f.render();
      assert.deepEqual(requests(f), [{
        agent, edition, model: edition === "domestic" ? "cn-1" : "intl-1",
        listen: edition === "domestic" ? "127.0.0.1:18080" : "127.0.0.1:18081", keyIndex: null, revision: edition + "-r1",
      }]);
      assert.match(text(f.tree), /在客户端的模型列表中选择导入的模型/);
      assert.equal(visibleActions(f, "复制启动命令").length, 0);
    });
  }
}

test("custom model imports retain explicitly unsupported capabilities", async t => {
  const models = structuredClone(catalog);
  models.editions[0].modelsMeta = { "cn-1": { context_length: 128000, max_output_tokens: 8192, supports_tool_call: false, supports_images: false, supports_reasoning: true } };
  const f = await page(t, { getProxyModels: async () => models });
  clientChoice(f, "CodeBuddy IDE").props.onClick();
  f.render();
  await write(f);
  assert.deepEqual(requests(f)[0].capabilities, { contextLength: 128000, maxOutputTokens: 8192, supportsToolCall: false, supportsImages: false, supportsReasoning: true });
  assert.match(text(f.tree), /该模型仅适合对话/);
});

test("unknown token limits cannot block importing a custom client model", async t => {
  const models = structuredClone(catalog);
  models.editions[0].modelsMeta = { "cn-1": { context_length: 0, max_output_tokens: 0, supports_tool_call: false } };
  const f = await page(t, { getProxyModels: async () => models });
  clientChoice(f, "CodeBuddy CLI").props.onClick(); f.render();
  await write(f); f.render();
  assert.equal(requests(f)[0].capabilities.contextLength, undefined);
  assert.equal(requests(f)[0].capabilities.maxOutputTokens, undefined);
  assert.equal(requests(f)[0].capabilities.supportsToolCall, false);
  assert.match(text(f.tree), /已导入/);
});

test("custom model conflicts require a separate confirmation and reset when the destination changes", async t => {
  const f = await page(t, { importAgentModel: async request => {
    if (!request.replaceExisting) throw new Error("modelConflict");
    return { path: "fixture/models.json", backup: "fixture/models.backup.json" };
  } });
  switchTab(f, "client");
  clientChoice(f, "CodeBuddy IDE").props.onClick();
  f.render();
  await write(f);
  f.render();
  assert.equal(requests(f).length, 1);
  assert.equal(requests(f)[0].replaceExisting, undefined);
  const oldConfirmation = button(f.tree, "备份并替换同 ID 模型");
  await oldConfirmation.props.onClick();
  f.render();
  assert.equal(requests(f).at(-1).replaceExisting, true);
  assert.ok(text(f.tree).includes("fixture/models.backup.json"));
  assert.equal(visibleActions(f, "备份并替换同 ID 模型").length, 0);
  await write(f);
  f.render();
  assert.ok(button(f.tree, "备份并替换同 ID 模型"));
  all(f.tree, n => n.type === "button" && text(n).includes("WorkBuddy"))[0].props.onClick();
  f.render();
  assert.equal(visibleActions(f, "备份并替换同 ID 模型").length, 0);
  assert.doesNotMatch(text(f.tree), /该客户端已有同 ID 模型/);
  await write(f);
  f.render();
  assert.equal(requests(f).at(-1).agent, "workbuddy");
  assert.equal(requests(f).at(-1).replaceExisting, undefined);
  change(select(f, "API Key"), "1");
  f.render();
  assert.equal(visibleActions(f, "备份并替换同 ID 模型").length, 0);
});

test("returning to an earlier client or Key cannot restore its conflict confirmation", async t => {
  const f = await page(t, { importAgentModel: async () => { throw new Error("modelConflict"); } });
  switchTab(f, "client");
  clientChoice(f, "CodeBuddy CLI").props.onClick(); f.render();
  await write(f); f.render();
  assert.equal(visibleActions(f, "备份并替换同 ID 模型").length, 1);
  clientChoice(f, "CodeBuddy IDE").props.onClick(); f.render();
  clientChoice(f, "CodeBuddy CLI").props.onClick(); f.render();
  assert.equal(visibleActions(f, "备份并替换同 ID 模型").length, 0);
  await write(f); f.render();
  assert.equal(requests(f).at(-1).replaceExisting, undefined);
  assert.equal(visibleActions(f, "备份并替换同 ID 模型").length, 1);
  change(select(f, "API Key"), "1"); f.render();
  change(select(f, "API Key"), "main"); f.render();
  assert.equal(visibleActions(f, "备份并替换同 ID 模型").length, 0);
  await write(f); f.render();
  assert.equal(requests(f).at(-1).replaceExisting, undefined);
  assert.equal(requests(f).at(-1).keyIndex, null);
});

test("custom client errors never expose selected Keys or diagnostics in the page", async t => {
  const raw = "fixture-private-diagnostics domestic-key mock-value";
  const f = await page(t, { importAgentModel: async () => { throw new Error(raw); } });
  clientChoice(f, "CodeBuddy CLI").props.onClick(); f.render();
  change(select(f, "API Key"), "1"); f.render();
  await write(f); f.render();
  assert.match(text(f.tree), /写入失败/);
  assert.doesNotMatch(text(f.tree), /fixture-private-diagnostics|domestic-key|mock-value/);
  assert.equal(visibleActions(f, "备份并替换同 ID 模型").length, 0);
  assert.equal(requests(f)[0].agent, "codebuddy-cli");
  assert.equal(requests(f)[0].keyIndex, 1);
  assert.equal(requests(f)[0].apiKey, undefined);
});
