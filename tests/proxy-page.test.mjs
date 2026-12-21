import assert from "node:assert/strict";
import test from "node:test";
import { all, button, calls, change, config, deferred, endpoint, input, loadProxyPage, settle, text, usage } from "./helpers/proxy-fixture.mjs";

const save = (f) => button(f.tree, "保存").props.onClick();
const saved = (f) => [...calls(f, "saveProxyConfig"), ...calls(f, "saveProxyEditionConfig")];
const switches = (f) => all(f.tree, (n) => n.type === "Switch");
const aliasId = "proxy-alias-domestic", extraId = "如 deepseek-v4.1-flash", keyId = "proxy-key-domestic";

test("deselecting the last explicitly selected account never saves [] as all accounts", async (t) => {
  const cfg = config(); cfg.domestic.accounts = ["d1"];
  const f = await loadProxyPage(t, { getProxyConfig: async () => cfg });
  switches(f).at(-1).props.onCheckedChange(false); f.render();
  await save(f); f.render();
  assert.equal(saved(f).length, 0);
  assert.match(text(f.tree), /至少选择|请选择.*账号/);
  all(f.tree, (n) => n.type === "Switch" && n.props.id === "proxy-all")[0].props.onCheckedChange(true); f.render();
  await save(f);
  assert.deepEqual(calls(f, "saveProxyEditionConfig")[0]?.args, ["domestic", endpoint()]);
});

test("edition save is singleflight, snapshots the draft, and disables all editing and clearing while pending", async (t) => {
  const pending = deferred();
  const cfg = config(); cfg.domestic.accounts = ["d1"];
  const f = await loadProxyPage(t, { getProxyConfig: async () => cfg, saveProxyConfig: () => pending.promise, saveProxyEditionConfig: () => pending.promise });
  const saving = save(f), duplicate = save(f); f.render();
  assert.equal(saved(f).length, 1);
  assert.equal(calls(f, "saveProxyConfig").length, 0, "never submit the other edition's stale snapshot");
  assert.deepEqual(calls(f, "saveProxyEditionConfig")[0].args, ["domestic", endpoint({ accounts: ["d1"] })]);
  assert.ok(all(f.tree, (n) => n.type === "fieldset" && n.props.disabled).length > 0);
  for (const node of all(f.tree, (n) => n.type === "Input" || n.type === "Switch")) assert.equal(node.props.disabled, true);
  for (const label of ["填 7897", "添加", "只选「反代API」分组", "清空"]) assert.equal(button(f.tree, label).props.disabled, true, label);
  change(input(f.tree, keyId), "unsaved-change");
  button(f.tree, "填 7897").props.onClick(); button(f.tree, "清空").props.onClick();
  pending.resolve({ ok: true, endpoints: [{ edition: "domestic", ok: true }] });
  await Promise.all([saving, duplicate]); f.render();
  assert.equal(input(f.tree, keyId).props.value, "domestic-key");
  assert.equal(calls(f, "resetProxyUsage").length, 0);
});

test("usage refresh does not reread or overwrite an unsaved config draft", async (t) => {
  const f = await loadProxyPage(t);
  change(input(f.tree, keyId), "unsaved-local"); f.render();
  await button(f.tree, "刷新").props.onClick(); await settle(); f.render();
  assert.equal(calls(f, "getProxyConfig").length, 1);
  assert.equal(input(f.tree, keyId).props.value, "unsaved-local");
});

test("a late initial usage response cannot overwrite a newer manual refresh", async (t) => {
  const initial = deferred(); let reads = 0;
  const f = await loadProxyPage(t, { getProxyUsage: () => ++reads === 1 ? initial.promise : Promise.resolve({ ...usage, total: { requests: 22 } }) });
  await button(f.tree, "刷新").props.onClick(); await settle(); f.render();
  assert.match(text(f.tree), /22/);
  initial.resolve({ ...usage, total: { requests: 11 } }); await settle(); f.render();
  assert.match(text(f.tree), /22/); assert.doesNotMatch(text(f.tree), /11/);
});

test("auxiliary usage failure leaves configuration usable, reports a retry and recovers", async (t) => {
  let fail = true;
  const f = await loadProxyPage(t, { getProxyUsage: async () => { if (fail) throw new Error("usage down"); return usage; } });
  assert.equal(input(f.tree, keyId).props.value, "domestic-key"); assert.match(text(f.tree), /usage down/);
  fail = false;
  await button(f.tree, "重试").props.onClick(); await settle(); f.render();
  assert.doesNotMatch(text(f.tree), /usage down/);
});

test("invalid listen is rejected before either save transport is called, while blank normalizes to default", async (t) => {
  const f = await loadProxyPage(t);
  change(input(f.tree, "proxy-listen-domestic"), "localhost:not-a-port"); f.render();
  await save(f); f.render();
  assert.equal(saved(f).length, 0); assert.match(text(f.tree), /监听|地址/);
  change(input(f.tree, "proxy-listen-domestic"), "   "); f.render(); await save(f);
  assert.equal(calls(f, "saveProxyEditionConfig")[0]?.args[1].listen, "127.0.0.1:7863");
});

test("alias, extra model and allowed-model inputs preserve partial and delimiter text until valid submission", async (t) => {
  const f = await loadProxyPage(t); let typed = "";
  for (const char of "gpt-4o=glm-5.1, client=upstream") {
    typed += char; change(input(f.tree, aliasId), typed); f.render(); assert.equal(input(f.tree, aliasId).props.value, typed);
  }
  change(input(f.tree, extraId), "first, "); f.render(); assert.equal(input(f.tree, extraId).props.value, "first, ");
  change(input(f.tree, extraId), "first, second"); f.render(); button(f.tree, "添加").props.onClick(); f.render();
  const models = "允许模型，如 deepseek*, *flash（留空不限）";
  change(input(f.tree, models), "one*, "); f.render(); assert.equal(input(f.tree, models).props.value, "one*, ");
  change(input(f.tree, models), "one*, two"); f.render(); await save(f);
  const ep = calls(f, "saveProxyEditionConfig")[0]?.args[1];
  assert.deepEqual(ep.aliases, { "gpt-4o": "glm-5.1", client: "upstream" });
  assert.deepEqual(ep.extra_models, ["first", "second"]); assert.deepEqual(ep.api_keys[0].models, ["one*", "two"]);
});

test("incomplete aliases are reported instead of silently discarded on save", async (t) => {
  const f = await loadProxyPage(t);
  change(input(f.tree, aliasId), "g"); f.render(); await save(f); f.render();
  assert.equal(saved(f).length, 0); assert.match(text(f.tree), /别名/);
});

test("clear usage requires edition-specific irreversible confirmation, cancellation sends no request and confirmation is singleflight", async (t) => {
  const pending = deferred(); const f = await loadProxyPage(t, { resetProxyUsage: () => pending.promise });
  button(f.tree, "清空").props.onClick(); f.render();
  assert.equal(calls(f, "resetProxyUsage").length, 0); assert.match(text(f.tree), /国内版.*不可恢复|不可恢复.*国内版/);
  button(f.tree, "取消").props.onClick(); f.render(); assert.equal(calls(f, "resetProxyUsage").length, 0);
  button(f.tree, "清空").props.onClick(); f.render();
  const confirm = button(f.tree, "确认清空"), a = confirm.props.onClick(), b = confirm.props.onClick(); f.render();
  assert.equal(calls(f, "resetProxyUsage").length, 1); assert.deepEqual(calls(f, "resetProxyUsage")[0].args, ["domestic"]);
  await save(f); assert.equal(saved(f).length, 0);
  pending.resolve({ ok: true }); await Promise.all([a, b]);
});

test("saved-but-not-applied outcome is visible and never produces an unqualified success toast", async (t) => {
  const result = { ok: true, endpoints: [{ edition: "domestic", ok: false, error: "bind failed" }] };
  const f = await loadProxyPage(t, { saveProxyConfig: async () => result, saveProxyEditionConfig: async () => result });
  await save(f); f.render(); assert.match(text(f.tree), /bind failed/);
  assert.equal(f.messages.some((m) => m.kind === "success"), false);
});

for (const { edition, listen, apiKey } of [
  { edition: "domestic", listen: "127.0.0.1:7863", apiKey: "own-domestic-key" },
  { edition: "international", listen: "127.0.0.1:7864", apiKey: "own-international-key" },
]) {
  test(`${edition}: copying connection details maps only this edition and never writes client config`, async (t) => {
    const cfg = config();
    cfg[edition] = endpoint({ enabled: true, listen, api_key: apiKey });
    const f = await loadProxyPage(t, { getProxyConfig: async () => cfg }, edition);
    button(f.tree, "复制连接参数").props.onClick();
    await settle();

    assert.deepEqual(JSON.parse(f.clipboardWrites[0]), {
      base_url: `http://${listen}/v1`,
      api_key: apiKey,
    });
    assert.equal(calls(f, "saveProxyConfig").length, 0);
    assert.equal(calls(f, "saveProxyEditionConfig").length, 0);
    assert.match(text(f.tree), /不会修改客户端文件/);
    assert.match(text(f.tree), /不会猜测或自动导入/);
  });
}
