import assert from "node:assert/strict";
import test from "node:test";
import { backup, button, cachePlan, cacheVerify, checkinConfig, deferred, githubConfig, guardInstall, guardResult, guardStatus, input, loadMaintenance, rotateConfig, settle, switchFor, text, walk } from "./helpers/maintenance-page-fixture.mjs";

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

const protectedGuard = (patch = {}) => guardStatus({ disabled: true, envValue: "http://127.0.0.1:1", cacheFrozen: true, installs: [guardInstall(false)], ...patch });
const restoredGuard = (patch = {}) => guardStatus({ installs: [guardInstall(true)], installsNeedingPatch: 1, ...patch });
const guardSwitch = (tree) => switchFor(tree, undefined).props;
const confirmGuard = (driver) => {
  guardSwitch(driver.render()).onCheckedChange(true);
  const dialog = walk(driver.render(), (node) => node.type?.name === "Dialog" && node.props.open)[0];
  return button(dialog, "启用防护");
};

test("update guard confirms before enabling, restores without quarantine and explains the Windows update order", async (t) => {
  const calls = [];
  const f = await loadMaintenance(t, { api: {
    updateGuardStatus: async () => restoredGuard(),
    updateGuardSet: async (...args) => { calls.push(args); return guardResult(args[0] ? protectedGuard() : restoredGuard()); },
  } });
  const driver = f.mount(f.UpdateGuardPage);
  const initial = await ready(driver);
  assert.equal(button(initial, "恢复自动更新"), undefined);
  const confirm = confirmGuard(driver);
  assert.deepEqual(calls, []);
  confirm.props.onClick();
  await settle();
  const tree = driver.render();
  assert.equal(guardSwitch(tree).checked, true);
  assert.equal(button(tree, "恢复自动更新"), undefined);
  guardSwitch(tree).onCheckedChange(false);
  await settle();
  assert.deepEqual(calls, [[true, true], [false, false]]);
  assert.equal(guardSwitch(driver.render()).checked, false);
  assert.equal(f.toasts.success.length, 2);
  assert.equal(f.toasts.warning.length, 0);
  assert.match(text(tree), /Windows/);
  assert.match(text(tree), /国内版.*国际版.*共[用享].*缓存/);
  assert.match(text(tree), /关[闭掉].*防护.*完全退出.*重启.*更新.*重新开[启打]/);
  assert.doesNotMatch(text(tree) + errorText(f.toasts.success), /重启两个应用|同时启动两个/);
});

test("update guard offers direct recovery for each residual layer even with the switch off", async (t) => {
  const calls = [];
  const f = await loadMaintenance(t, { api: { updateGuardSet: async (...args) => { calls.push(args); return guardResult(restoredGuard()); } } });
  for (const residual of [
    { envValue: " http://127.0.0.1:1 " }, { cacheFrozen: true },
    { installs: [guardInstall(true), { ...guardInstall(false), dir: "D:/WorkBuddyAI" }] },
  ]) {
    f.api.updateGuardStatus = async () => restoredGuard(residual);
    const driver = f.mount(f.UpdateGuardPage);
    const tree = await ready(driver);
    assert.equal(guardSwitch(tree).checked, false);
    assert.match(text(tree), /部分防护|防护不完整/);
    assert.equal(button(tree, "恢复自动更新").props.disabled, false);
    await click(tree, "恢复自动更新");
    assert.deepEqual(calls.splice(0), [[false, false]]);
    assert.equal(button(driver.render(), "恢复自动更新"), undefined);
  }
});

test("update guard never advertises full protection for incomplete snapshots, even with disabled=true", async (t) => {
  const f = await loadMaintenance(t);
  for (const missing of [
    { cacheActive: true }, { cacheFrozen: false }, { envValue: null }, { installs: [] }, { disabled: false },
    { installsNeedingPatch: 1 }, { installs: [guardInstall(true)] }, { installs: [guardInstall(null)] },
    { installs: [{ ...guardInstall(false), userFlag: true }] },
    { cachePartiallyFrozen: true }, { cacheError: "cannot check freeze" }, { preferencesError: "bad settings" },
    { manualDirs: ["D:/Offline"] }, { protectedEditions: ["domestic"] },
  ]) {
    f.api.updateGuardStatus = async () => restoredGuard();
    f.api.updateGuardSet = async () => guardResult(protectedGuard(missing));
    const driver = f.mount(f.UpdateGuardPage);
    await ready(driver);
    confirmGuard(driver).props.onClick();
    await settle();
    const tree = driver.render();
    assert.equal(guardSwitch(tree).checked, false, JSON.stringify(missing));
    assert.doesNotMatch(text(tree), /已启用防护|防护已完全生效/);
    assert.ok(button(tree, "恢复自动更新"));
    if (missing.installs?.length === 0) assert.match(text(tree), /未检测到.*安装|未发现.*安装/);
    if (missing.cacheActive) {
      assert.match(text(tree), /有待处理的包/);
      assert.doesNotMatch(text(tree), /暂存目录是干净的|无待处理的包/);
      assert.equal(button(tree, "隔离已下载").props.disabled, false);
    }
    assert.equal(f.toasts.success.length, 0);
    assert.equal(f.toasts.warning.splice(0).length, 1);
  }
});

const intlInstall = (startup) => ({ ...guardInstall(startup), dir: "D:/AI", edition: "international", label: "国际版", isOversea: true });
const singleGuard = (edition, patch = {}) => guardStatus({
  manualDirs: [], protectedEditions: [edition], installsNeedingPatch: 1,
  installs: [guardInstall(edition !== "domestic"), intlInstall(edition !== "international")], ...patch,
});
const chooseSingle = (driver, label) => {
  const option = button(driver.render(), label);
  assert.equal(option.props.disabled, false);
  option.props.onClick();
  return walk(driver.render(), (node) => node.type?.name === "Dialog" && node.props.open)[0];
};

test("single-edition guard confirms scope changes, does not isolate packages and verifies the selected edition separately", async (t) => {
  const calls = [];
  const f = await loadMaintenance(t, { api: {
    updateGuardStatus: async () => protectedGuard({ protectedEditions: ["domestic", "international"], installs: [guardInstall(false), intlInstall(false)] }),
    updateGuardSet: async (...args) => {
      calls.push(args);
      return guardResult(args[0] ? singleGuard(args[2], { cacheActive: true }) : restoredGuard({ protectedEditions: [] }));
    },
  } });
  const driver = f.mount(f.UpdateGuardPage);
  assert.equal(guardSwitch(await ready(driver)).checked, true);
  const cn = chooseSingle(driver, "仅国内版");
  assert.match(text(cn), /另一版.*恢复自动更新/);
  assert.match(text(cn), /解除共享更新源.*解冻/);
  assert.deepEqual(calls, []);
  await click(cn, "确认关闭");
  let tree = driver.render();
  assert.equal(guardSwitch(tree).checked, false);
  assert.match(text(tree), /已关闭国内版的启动静默更新/);
  assert.match(text(tree), /有待处理的包/);
  assert.doesNotMatch(text(tree), /部分防护|已启用防护/);
  await click(chooseSingle(driver, "仅国际版"), "确认关闭");
  tree = driver.render();
  assert.match(text(tree), /已关闭国际版的启动静默更新/);
  assert.equal(button(tree, "仅国内版").props["aria-pressed"], false);
  assert.equal(button(tree, "仅国际版").props["aria-pressed"], true);
  await click(tree, "恢复自动更新");
  assert.deepEqual(calls, [[true, false, "domestic"], [true, false, "international"], [false, false]]);
  assert.equal(f.toasts.success.length, 3);
  assert.equal(f.toasts.warning.length, 0);
});

test("single-edition preference alone does not imply success after a failed write or incomplete readback", async (t) => {
  const f = await loadMaintenance(t, { api: { updateGuardStatus: async () => singleGuard("international") } });
  for (const result of [
    guardResult(singleGuard("domestic", { protectedEditions: [] })),
    guardResult(singleGuard("domestic", { protectedEditions: ["international"] })),
    guardResult(singleGuard("domestic", { installs: [intlInstall(false)] })),
    guardResult(singleGuard("domestic", { installs: [guardInstall(false), { ...guardInstall(null), dir: "D:/CN" }] })),
    guardResult(singleGuard("domestic", { installs: [{ ...guardInstall(false), userFlag: true }] })),
    guardResult(singleGuard("domestic", { preferencesError: "bad config" })),
    guardResult(singleGuard("domestic"), { patchErrors: ["cannot restore Intl"] }),
    guardResult(singleGuard("domestic"), { ok: false }),
  ]) {
    f.api.updateGuardSet = async () => result;
    const driver = f.mount(f.UpdateGuardPage);
    await ready(driver);
    await click(chooseSingle(driver, "仅国内版"), "确认关闭");
    const tree = driver.render();
    assert.equal(guardSwitch(tree).checked, false);
    assert.doesNotMatch(text(tree), /已关闭国内版的启动静默更新/);
    assert.equal(f.toasts.success.length, 0);
    assert.equal(f.toasts.warning.splice(0).length, 1);
    for (const reason of result.patchErrors) assert.ok(text(tree).includes(reason));
  }
});

test("desktop picker handles an empty scan, cancel, duplicate clicks, normalized roots and rejected removal", async (t) => {
  const request = deferred(), calls = [];
  const empty = guardStatus({ manualDirs: [], protectedEditions: [] });
  const root = "C:\\WorkBuddy";
  const f = await loadMaintenance(t, { desktop: true, api: {
    updateGuardStatus: async () => empty,
    updateGuardPickDir: () => { calls.push("pick"); return request.promise; },
    updateGuardRemoveDir: async (dir) => { calls.push(dir); throw new Error("restore before removal"); },
  } });
  const driver = f.mount(f.UpdateGuardPage);
  const tree = await ready(driver);
  assert.match(text(tree), /安装根目录.*versions.*版本目录/);
  assert.equal(button(tree, "仅国内版").props.disabled, true);
  assert.equal(button(tree, "仅国际版").props.disabled, true);
  confirmGuard(driver);
  assert.match(text(driver.render()), /仅能设置共享更新源和暂存目录.*补齐防护/);
  await click(driver.render(), "取消");
  const pick = button(tree, "添加安装目录");
  pick.props.onClick(); pick.props.onClick();
  assert.equal(guardSwitch(driver.render()).disabled, true);
  assert.deepEqual(calls, ["pick"]);
  request.resolve(null);
  await settle();
  assert.equal(button(driver.render(), "添加安装目录").props.disabled, false);
  assert.equal(button(driver.render(), "移除目录"), undefined);
  f.api.updateGuardPickDir = async () => singleGuard("domestic", { manualDirs: [root] });
  await click(driver.render(), "添加安装目录");
  assert.equal(button(driver.render(), "仅国内版").props.disabled, false);
  assert.doesNotMatch(text(driver.render()), /未识别到此安装/);
  await click(driver.render(), "移除目录");
  assert.deepEqual(calls, ["pick", root]);
  assert.match(text(driver.render()), /restore before removal/);
  assert.ok(button(driver.render(), "恢复自动更新"));
  f.api.updateGuardRemoveDir = async () => empty;
  await click(driver.render(), "移除目录");
  assert.equal(button(driver.render(), "移除目录"), undefined);
});

test("missing manual folders remain visible, WebUI has no folder controls and legacy servers keep global actions only", async (t) => {
  const f = await loadMaintenance(t, { api: { updateGuardStatus: async () => singleGuard("domestic", { manualDirs: ["D:/Offline"] }) } });
  const tree = await ready(f.mount(f.UpdateGuardPage));
  assert.match(text(tree), /未识别到此安装.*D:\/Offline/);
  assert.equal(button(tree, "添加安装目录"), undefined);
  assert.equal(button(tree, "移除目录"), undefined);
  assert.ok(button(tree, "仅国内版"));
  f.api.updateGuardStatus = async () => protectedGuard();
  const legacy = await ready(f.mount(f.UpdateGuardPage));
  assert.equal(guardSwitch(legacy).checked, true);
  assert.equal(button(legacy, "仅国内版"), undefined);
});

test("partial freeze and cache errors expose both repair paths and cannot verify a thaw", async (t) => {
  const f = await loadMaintenance(t);
  for (const state of [{ cachePartiallyFrozen: true }, { cacheError: "ACL unavailable" }]) {
    f.api.updateGuardStatus = async () => restoredGuard(state);
    f.api.updateGuardSetFrozen = async () => guardResult(restoredGuard(state));
    const driver = f.mount(f.UpdateGuardPage);
    const tree = await ready(driver);
    assert.match(text(tree), /部分冻结|ACL unavailable/);
    if (state.cacheError) {
      assert.match(text(tree), /更新包状态未知/);
      assert.doesNotMatch(text(tree), /无待处理的包/);
    }
    assert.ok(button(tree, "冻结目录"));
    await click(tree, "解冻");
    assert.equal(f.toasts.warning.splice(0).length, 1);
    assert.equal(f.toasts.success.length, 0);
  }
});

test("update guard reports patch errors and incomplete restoration instead of also announcing success", async (t) => {
  const f = await loadMaintenance(t);
  for (const [enabling, result] of [
    [true, guardResult(protectedGuard(), { patchErrors: ["config locked", "freeze failed"] })],
    [false, guardResult(restoredGuard(), { patchErrors: ["restore failed"] })],
    [false, guardResult(restoredGuard({ cacheFrozen: true }))],
    [false, guardResult(restoredGuard({ envValue: "http://127.0.0.1:1" }))],
    [false, guardResult(restoredGuard({ installs: [guardInstall(false)], installsNeedingPatch: 0 }))],
    [false, guardResult(restoredGuard({ installs: [guardInstall(null)] }))],
    [false, guardResult(restoredGuard(), { ok: false })],
  ]) {
    f.api.updateGuardStatus = async () => enabling ? restoredGuard() : protectedGuard();
    f.api.updateGuardSet = async () => result;
    const driver = f.mount(f.UpdateGuardPage);
    const tree = await ready(driver);
    if (enabling) confirmGuard(driver).props.onClick();
    else guardSwitch(tree).onCheckedChange(false);
    await settle();
    assert.equal(f.toasts.success.length, 0);
    const warnings = f.toasts.warning.splice(0);
    assert.equal(warnings.length, 1);
    for (const reason of result.patchErrors) assert.ok(errorText(warnings).includes(reason));
  }
});

test("update guard checks each cache action against its returned state and disables redundant isolation", async (t) => {
  const active = restoredGuard({ cacheActive: true, cacheFiles: [{ dir: "C:/cache", name: "update.zip" }] });
  const f = await loadMaintenance(t, { api: {
    updateGuardStatus: async () => active,
    updateGuardClearCache: async () => guardResult(active, { quarantined: ["first.exe"] }),
    updateGuardSetFrozen: async () => ({ ok: true, status: active }),
  } });
  const driver = f.mount(f.UpdateGuardPage);
  await click(await ready(driver), "隔离已下载");
  await click(driver.render(), "冻结目录");
  assert.equal(f.toasts.success.length, 0);
  assert.equal(f.toasts.warning.length, 2);
  const isolated = restoredGuard({ cacheFiles: [{ dir: "C:/cache", name: "update.zip.disabled-1" }] });
  f.api.updateGuardClearCache = async () => guardResult(isolated, { quarantined: ["update.zip"] });
  await click(driver.render(), "隔离已下载");
  assert.equal(button(driver.render(), "隔离已下载").props.disabled, true);
  assert.equal(f.toasts.success.length, 1);
  assert.doesNotMatch(errorText(f.toasts.success), /释放/);
});

test("update guard ignores late reads and blocks repeated writes before React commits", async (t) => {
  const stale = deferred(), latest = deferred(), write = deferred();
  let reads = 0, writes = 0;
  const f = await loadMaintenance(t, { api: {
    updateGuardStatus: () => ++reads === 1 ? stale.promise : latest.promise,
    updateGuardSet: () => { writes++; return write.promise; },
  } });
  const driver = f.mount(f.UpdateGuardPage);
  driver.render();
  driver.replayEffects();
  latest.resolve(protectedGuard());
  await settle();
  const toggle = guardSwitch(driver.render());
  assert.equal(toggle.checked, true);
  toggle.onCheckedChange(false);
  toggle.onCheckedChange(false);
  assert.equal(writes, 1);
  assert.equal(guardSwitch(driver.render()).disabled, true);
  write.resolve(guardResult(restoredGuard()));
  await settle();
  stale.resolve(protectedGuard());
  await settle();
  assert.equal(guardSwitch(driver.render()).checked, false);
});

test("update guard refresh locks every write and replaces stale protection after an error", async (t) => {
  const refresh = deferred();
  let reads = 0, writes = 0;
  const f = await loadMaintenance(t, { api: {
    updateGuardStatus: () => ++reads === 1 ? protectedGuard({ cacheActive: true, disabled: false }) : refresh.promise,
    updateGuardSet: () => { writes++; },
  } });
  const driver = f.mount(f.UpdateGuardPage);
  const tree = await ready(driver);
  await click(tree, "刷新");
  const pending = driver.render();
  assert.equal(guardSwitch(pending).disabled, true);
  for (const label of ["恢复自动更新", "隔离已下载", "解冻"]) assert.equal(button(pending, label).props.disabled, true);
  button(tree, "恢复自动更新").props.onClick();
  assert.equal(writes, 0);
  refresh.reject(new Error("status offline"));
  await settle();
  const failed = driver.render();
  assert.match(text(failed), /status offline/);
  assert.equal(guardSwitch(failed).disabled, true);
  assert.equal(button(failed, "恢复自动更新"), undefined);
  f.api.updateGuardStatus = async () => restoredGuard();
  await click(failed, "重试读取");
  assert.equal(guardSwitch(driver.render()).disabled, false);
});

test("update guard does not unblock changes or show a stale error while a newer read is pending", async (t) => {
  const stale = deferred(), latest = deferred();
  let reads = 0;
  const f = await loadMaintenance(t, { api: { updateGuardStatus: () => ++reads === 1 ? stale.promise : latest.promise } });
  const driver = f.mount(f.UpdateGuardPage);
  driver.render();
  driver.replayEffects();
  stale.reject(new Error("obsolete failure"));
  await settle();
  const tree = driver.render();
  assert.doesNotMatch(text(tree), /obsolete failure/);
  assert.match(text(tree), /正在读取/);
  latest.resolve(protectedGuard({ supported: false, platformNote: "not Windows" }));
  await settle();
  const unsupported = driver.render();
  assert.equal(guardSwitch(unsupported).disabled, true);
  assert.equal(guardSwitch(unsupported).checked, false);
  assert.equal(button(unsupported, "恢复自动更新"), undefined);
  assert.doesNotMatch(text(unsupported), /临时更新|完全退出/);
});
