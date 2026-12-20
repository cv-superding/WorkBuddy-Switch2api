import assert from "node:assert/strict";
import test from "node:test";
import { backup, button, cachePlan, cacheVerify, checkinConfig, deferred, githubConfig, guardStatus, input, loadMaintenance, rotateConfig, settle, switchFor, text, walk } from "./helpers/maintenance-page-fixture.mjs";

const ready = async (driver) => { driver.render(); await settle(); return driver.render(); };
const click = async (tree, label) => { button(tree, label).props.onClick(); await settle(); };
const selectBackup = (tree) => walk(tree, (node) => node.type === "input" && node.props.type === "checkbox" && !node.props.checked).at(-1).props.onChange({ target: { checked: true } });
const errorText = (entries) => entries.map(([title, options]) => `${title} ${options?.description ?? ""}`).join("\n");
const cleanupDialog = (tree) => walk(tree, (node) => node.type?.name === "Dialog" && text(node).includes("动手之前先确认："))[0];
const cleanupConfirm = (tree) => walk(cleanupDialog(tree), (node) => node.type?.name === "Button").at(-1);

test("unavailable Windows recycling is disabled and explains that backups are preserved", async (t) => {
  const requests = [];
  const f = await loadMaintenance(t, { desktop: true, api: { cacheMoveCleanup: async (...args) => { requests.push(args); return { ok: true, removed: [backup.path], logs: [] }; } } });
  const driver = f.mount(f.CacheMovePage);
  selectBackup(await ready(driver));
  const tree = driver.render();
  const recycle = button(tree, "回收站");
  assert.equal(recycle.props.disabled, true);
  assert.match(text(tree), /回收.*暂不可用|暂不支持.*回收/);
  assert.match(text(tree), /备份.*保留|保留.*备份/);
  assert.doesNotMatch(recycle.props.title ?? "", /文件再多也快|删错了还能还原/);
  recycle.props.onClick?.();
  assert.equal(cleanupDialog(driver.render()).props.open, false);
  assert.deepEqual(requests, []);
  assert.equal(walk(driver.render(), (node) => node.type === "input" && node.props.type === "checkbox" && node.props.checked).length, 1);
});

test("hidden cleanup confirmation cannot submit without an explicit permanent-delete choice", async (t) => {
  const requests = [];
  const f = await loadMaintenance(t, { desktop: true, api: { cacheMoveCleanup: async (...args) => { requests.push(args); return { ok: true, removed: [], logs: [] }; } } });
  const driver = f.mount(f.CacheMovePage);
  selectBackup(await ready(driver));
  const tree = driver.render();
  assert.equal(cleanupDialog(tree).props.open, false);
  await cleanupConfirm(tree).props.onClick();
  assert.deepEqual(requests, []);
});

test("permanent cleanup requires its own confirmation and cancelled handlers cannot delete", async (t) => {
  const requests = [];
  const f = await loadMaintenance(t, { desktop: true, api: { cacheMoveCleanup: async (...args) => { requests.push(args); return { ok: true, removed: [], logs: [] }; } } });
  const driver = f.mount(f.CacheMovePage);
  selectBackup(await ready(driver));
  button(driver.render(), "彻底删除").props.onClick();
  const opened = driver.render();
  assert.equal(cleanupDialog(opened).props.open, true);
  assert.match(text(cleanupDialog(opened)), /无法还原/);
  const staleConfirm = cleanupConfirm(opened).props.onClick;
  assert.deepEqual(requests, []);
  button(cleanupDialog(opened), "取消").props.onClick();
  await staleConfirm();
  assert.deepEqual(requests, []);
  button(driver.render(), "彻底删除").props.onClick();
  await staleConfirm();
  assert.deepEqual(requests, [], "a cancelled session cannot confirm a later dialog");
  await cleanupConfirm(driver.render()).props.onClick();
  assert.deepEqual(requests, [[[backup.path], true]]);
});

test("cache cleanup locks every destructive action immediately, including handlers captured before render", async (t) => {
  const cleaning = deferred(); let cleanCalls = 0, runCalls = 0, rollbackCalls = 0;
  const f = await loadMaintenance(t, { desktop: true, api: {
    cacheMoveCleanup: () => { cleanCalls++; return cleaning.promise; },
    cacheMoveRun: async () => { runCalls++; return { ok: true, logs: [], moved: [], backups: [], placed: [] }; },
    cacheMoveRollback: async () => { rollbackCalls++; return { ok: true, logs: [], restored: [] }; },
  } });
  const driver = f.mount(f.CacheMovePage);
  selectBackup(await ready(driver));
  button(driver.render(), "彻底删除").props.onClick();
  const tree = driver.render();
  const clean = cleanupConfirm(tree).props.onClick;
  const revert = button(tree, "回滚到迁移前").props.onClick;
  const execute = walk(tree, (node) => node.type?.name === "Button" && text(node) === "开始迁移").at(-1).props.onClick;
  clean(); clean(); revert(); execute();
  const pending = driver.render();
  assert.equal(button(pending, "回滚到迁移前").props.disabled, true);
  assert.equal(button(pending, "开始迁移").props.disabled, true);
  assert.equal(input(pending, (props) => props.id === "cache-dest").props.disabled, true);
  assert.ok(walk(pending, (node) => node.type?.name === "Input").every((node) => node.props.disabled));
  assert.ok(walk(pending, (node) => node.type?.name === "Switch").every((node) => node.props.disabled));
  assert.equal(Boolean(button(pending, "全不选").props.disabled), true);
  assert.equal(cleanCalls, 1);
  assert.equal(runCalls, 0);
  assert.equal(rollbackCalls, 0);
  assert.match(text(pending), /清理中|正在移入回收站/);
  cleaning.resolve({ ok: true, removed: [backup.path], logs: [] }); await settle();
});

test("cache rollback reports a partial failure rather than an unconditional success", async (t) => {
  const f = await loadMaintenance(t, { desktop: true, api: { cacheMoveRollback: async () => ({ ok: false, restored: [".workbuddy"], partial: true, error: "backup missing", logs: [{ name: ".workbuddy-ai", ok: false, message: "backup missing" }] }) } });
  const driver = f.mount(f.CacheMovePage);
  await click(await ready(driver), "回滚到迁移前");
  assert.equal(f.toasts.success.length, 0);
  assert.match(errorText(f.toasts.error), /部分|失败|未全部/);
  assert.match(errorText(f.toasts.error), /backup missing/);
  const step = walk(driver.render(), (node) => node.type?.name === "StepRow")[0];
  assert.ok(step, "rollback failure must remain in the page's step log");
  assert.match(text(step.type(step.props)), /backup missing/);
});

test("failed cleanup preserves the selected backup and never retries another deletion mode", async (t) => {
  const requests = [];
  const f = await loadMaintenance(t, { desktop: true, api: { cacheMoveCleanup: async (...args) => { requests.push(args); return { ok: false, removed: [], logs: [{ name: backup.path, ok: false, message: "backup busy; backup kept" }] }; } } });
  const driver = f.mount(f.CacheMovePage);
  selectBackup(await ready(driver));
  button(driver.render(), "彻底删除").props.onClick();
  cleanupConfirm(driver.render()).props.onClick(); await settle();
  assert.equal(f.toasts.success.length, 0);
  assert.match(errorText(f.toasts.error), /backup busy/);
  assert.deepEqual(requests, [[[backup.path], true]]);
  assert.equal(walk(driver.render(), (node) => node.type === "input" && node.props.type === "checkbox" && node.props.checked).length, 1);
});

test("first cache scan cannot overwrite a destination typed while it was pending", async (t) => {
  const scan = deferred();
  const f = await loadMaintenance(t, { desktop: true, api: { cacheMovePlan: () => scan.promise } });
  const driver = f.mount(f.CacheMovePage);
  input(driver.render(), (props) => props.id === "cache-dest").props.onChange({ target: { value: "Z:/my-draft" } });
  scan.resolve(cachePlan()); await settle();
  assert.equal(input(driver.render(), (props) => props.id === "cache-dest").props.value, "Z:/my-draft");
});

test("cache refresh preserves edited per-directory destinations and ignores older scan responses", async (t) => {
  const scans = [deferred(), deferred()]; let calls = 0;
  const f = await loadMaintenance(t, { desktop: true, api: { cacheMovePlan: () => ++calls === 1 ? Promise.resolve(cachePlan()) : scans[calls - 2].promise } });
  const driver = f.mount(f.CacheMovePage);
  let tree = await ready(driver);
  const refresh = button(tree, "刷新").props.onClick;
  refresh();
  input(driver.render(), (props) => props.id == null && props.value === "").props.onChange({ target: { value: "Z:/per-dir-draft" } });
  refresh();
  scans[1].resolve(cachePlan({ totalText: "newest scan", destDefault: "Q:/new" })); await settle();
  scans[0].resolve(cachePlan({ totalText: "stale scan", destDefault: "R:/old" })); await settle();
  tree = driver.render();
  assert.ok(input(tree, (props) => props.value === "Z:/per-dir-draft"));
  assert.match(text(tree), /newest scan/);
  assert.doesNotMatch(text(tree), /stale scan/);
});

test("cache explicit scans and post-operation checks bypass held API data", async (t) => {
  const plans = [], verifies = [];
  const f = await loadMaintenance(t, { desktop: true, api: {
    cacheMovePlan: async (...args) => { plans.push(args); return cachePlan(); },
    cacheMoveVerify: async (...args) => { verifies.push(args); return cacheVerify(); },
  } });
  const driver = f.mount(f.CacheMovePage);
  await click(await ready(driver), "刷新");
  await click(driver.render(), "回滚到迁移前");
  assert.equal(plans[1][1]?.fresh, true);
  assert.equal(verifies[1][0]?.fresh, true);
  assert.equal(plans[2][1]?.fresh, true);
  assert.equal(verifies[2][0]?.fresh, true);
});

test("cache progress listener registered after unmount is immediately released", async (t) => {
  const registration = deferred(); let released = 0;
  const f = await loadMaintenance(t, { desktop: true });
  f.events.listen = () => registration.promise;
  const driver = f.mount(f.CacheMovePage);
  driver.render(); driver.unmount();
  registration.resolve(() => { released++; }); await settle();
  assert.equal(released, 1);
});

test("opening check-in settings with an empty account store requests accounts once", async (t) => {
  const f = await loadMaintenance(t);
  assert.deepEqual(f.accountStore.accounts, []);
  await ready(f.mount(f.AutoCheckinSettings));
  assert.equal(f.accountStore.fetchAllCalls, 1);
});

for (const [name, component, getKey, saveKey, field, initial, valueA, valueB] of [
  ["check-in", "AutoCheckinSettings", "getAutoCheckinConfig", "saveAutoCheckinConfig", "ac-keep", checkinConfig(), "9", "10"],
  ["rotation", "AutoRotateSettings", "getAutoRotateConfig", "saveAutoRotateConfig", "ar-interval", rotateConfig(), "9", "10"],
  ["GitHub", "GithubSettings", "getGithubConfig", "saveGithubConfig", "update-proxy", githubConfig(), "https://proxy-a.example/", "https://proxy-b.example/"],
]) {
  test(`${name} save response cannot overwrite edits made after submit`, async (t) => {
    const saving = deferred(); let submitted;
    const f = await loadMaintenance(t, { api: { [getKey]: async () => initial, [saveKey]: (cfg) => { submitted = cfg; return saving.promise; } } });
    const driver = f.mount(f[component]);
    input(await ready(driver), (props) => props.id === field).props.onChange({ target: { value: valueA } });
    button(driver.render(), "保存").props.onClick();
    input(driver.render(), (props) => props.id === field).props.onChange({ target: { value: valueB } });
    saving.resolve(submitted); await settle();
    assert.equal(String(input(driver.render(), (props) => props.id === field).props.value), valueB);
  });

  test(`${name} initial read either hides the unready draft or preserves an early edit`, async (t) => {
    const loading = deferred();
    const f = await loadMaintenance(t, { api: { [getKey]: () => loading.promise } });
    const driver = f.mount(f[component]);
    const earlyInput = input(driver.render(), (props) => props.id === field);
    if (earlyInput) earlyInput.props.onChange({ target: { value: valueB } });
    loading.resolve(initial); await settle();
    const expected = earlyInput ? valueB : String(initial[field === "ac-keep" ? "keepalive_days" : "check_interval_minutes"]);
    assert.equal(String(input(driver.render(), (props) => props.id === field).props.value), expected);
  });
}

for (const [name, component, configKey, config, logKey] of [
  ["check-in", "AutoCheckinSettings", "getAutoCheckinConfig", checkinConfig(), "getCheckinLogs"],
  ["rotation", "AutoRotateSettings", "getAutoRotateConfig", rotateConfig(), "getRotateLogs"],
]) {
  test(`${name} keeps valid configuration usable when an auxiliary read fails and offers retry`, async (t) => {
    let logCalls = 0;
    const f = await loadMaintenance(t, { api: { [configKey]: async () => config, [logKey]: async () => { if (++logCalls === 1) throw new Error("log unavailable"); return { logs: [] }; } } });
    const driver = f.mount(f[component]);
    let tree = await ready(driver);
    assert.ok(button(tree, "保存"));
    assert.equal(Boolean(button(tree, "保存").props.disabled), false);
    assert.match(text(tree), /log unavailable/);
    assert.ok(button(tree, "重试"));
    await click(tree, "重试");
    assert.equal(logCalls, 2);
    assert.doesNotMatch(text(driver.render()), /log unavailable/);
  });
}

test("rotation status failure does not discard loaded config and can be retried", async (t) => {
  let calls = 0;
  const f = await loadMaintenance(t, { api: { getRotateStatus: async () => { if (++calls === 1) throw new Error("status unavailable"); return { cliConfigured: true }; } } });
  const driver = f.mount(f.AutoRotateSettings);
  const tree = await ready(driver);
  assert.ok(button(tree, "保存"));
  assert.equal(Boolean(button(tree, "保存").props.disabled), false);
  assert.match(text(tree), /status unavailable/);
  await click(tree, "重试");
  assert.equal(calls, 2);
});

for (const [name, component, actionKey, actionLabel, configKey, config, field, result] of [
  ["check-in", "AutoCheckinSettings", "checkinAll", "立即签到", "getAutoCheckinConfig", checkinConfig(), "ac-keep", { accounts: [] }],
  ["rotation", "AutoRotateSettings", "runRotate", "立即检查并切换", "getAutoRotateConfig", rotateConfig(), "ar-interval", { status: "skipped" }],
]) {
  test(`${name} action refreshes logs/status without reloading config over a draft`, async (t) => {
    let configReads = 0;
    const f = await loadMaintenance(t, { api: { [configKey]: async () => { configReads++; return config; }, [actionKey]: async () => result } });
    const driver = f.mount(f[component]);
    input(await ready(driver), (props) => props.id === field).props.onChange({ target: { value: "13" } });
    await click(driver.render(), actionLabel);
    assert.equal(configReads, 1);
    assert.equal(String(input(driver.render(), (props) => props.id === field).props.value), "13");
  });
}

test("desktop startup first-load failure offers an in-page read-only retry", async (t) => {
  let reads = 0, writes = 0;
  const f = await loadMaintenance(t, { desktop: true, api: {
    getLaunchAtLoginEnabled: async () => { if (++reads === 1) throw new Error("startup read failed"); return true; },
    setLaunchAtLoginEnabled: async () => { writes++; },
  } });
  const driver = f.mount(f.StartupSettings);
  let tree = await ready(driver);
  assert.match(text(tree), /startup read failed/);
  assert.ok(button(tree, "重试"));
  await click(tree, "重试"); tree = driver.render();
  assert.equal(switchFor(tree, "startup-silent").props.checked, true);
  assert.equal(switchFor(tree, "startup-silent").props.disabled, false);
  assert.equal(writes, 0);
});

test("update guard first-load failure offers read-only retry while mutation stays disabled", async (t) => {
  let reads = 0, mutations = 0;
  const f = await loadMaintenance(t, { api: {
    updateGuardStatus: async () => { if (++reads === 1) throw new Error("guard unavailable"); return guardStatus(); },
    updateGuardSet: async () => { mutations++; },
  } });
  const driver = f.mount(f.UpdateGuardPage);
  const tree = await ready(driver);
  assert.equal(switchFor(tree, undefined).props.disabled, true);
  assert.ok(button(tree, "重试"));
  await click(tree, "重试");
  assert.equal(switchFor(driver.render(), undefined).props.disabled, false);
  assert.equal(mutations, 0);
});

test("WebUI does not offer unsupported local update cache folder opening", async (t) => {
  const f = await loadMaintenance(t);
  const driver = f.mount(f.UpdateGuardPage);
  const tree = await ready(driver);
  const opens = walk(tree, (node) => node.type?.name === "Button" && node.props.title === "在资源管理器里打开");
  assert.ok(opens.every((node) => node.props.disabled));
  assert.match(text(tree), /桌面端|桌面版/);
});

test("update guard never advertises full protection while an active update package remains", async (t) => {
  const f = await loadMaintenance(t, { api: { updateGuardStatus: async () => guardStatus({ disabled: true, cacheActive: true, cacheFrozen: true }) } });
  const driver = f.mount(f.UpdateGuardPage);
  const tree = await ready(driver);
  assert.doesNotMatch(text(tree), /三道防护均已生效/);
  assert.equal(switchFor(tree, undefined).props.checked, false);
});
