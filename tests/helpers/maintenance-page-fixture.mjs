import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";
import ts from "typescript";

const root = fileURLToPath(new URL("../../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");
const source = `${root}/src`;
const hooks = `${root}/tests/helpers/frontend-hooks.mjs`;
export function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
export const settle = () => new Promise((resolve) => setImmediate(resolve));
export const rotateConfig = (patch = {}) => ({ enabled: false, check_interval_minutes: 5, balance_threshold: 1, trigger_on_model_error: false, skip_if_active: true, active_guard_minutes: 5, ...patch });
export const checkinConfig = (patch = {}) => ({ enabled: false, keepalive_days: 7, lazy_refresh_hours: 12, ...patch });
export const githubConfig = (patch = {}) => ({ owner: "original-owner", repo: "original-repo", proxy: "", ...patch });
export const cacheDir = (patch = {}) => ({ name: ".workbuddy", label: "国内版", path: "C:/home/.workbuddy", exists: true, movable: true, held: false, isLink: false, target: null, files: 2, bytes: 10, sizeText: "10 B", ...patch });
export const cachePlan = (patch = {}) => ({ supported: true, platformNote: null, home: "C:/home", destDefault: "D:/cache", dirs: [cacheDir(), cacheDir({ name: ".workbuddy-ai", label: "国际版", isLink: true, target: "E:/cache/.workbuddy-ai", backup: "C:/home/.workbuddy-ai.moved-1" })], totalFiles: 2, totalBytes: 10, totalText: "10 B", blocking: [], warnings: [], canRun: true, blockedReason: null, drives: [], hasDest: true, ...patch });
export const backup = { path: "C:/home/.workbuddy.moved-1", name: ".workbuddy.moved-1", files: 2, bytes: 10, sizeText: "10 B" };
export const cacheVerify = (patch = {}) => ({ dirs: cachePlan().dirs, blocking: [], warnings: [], backups: [backup], ...patch });
export const guardStatus = (patch = {}) => ({ supported: true, platformNote: null, disabled: false, envName: "WORKBUDDY_UPDATE_URL", envValue: null, blackhole: "http://127.0.0.1:1", cacheDirs: ["C:/cache"], cacheFiles: [], cacheBytes: 0, cacheText: "0 B", cacheActive: false, cacheFrozen: false, installs: [], installsNeedingPatch: 0, running: [], ...patch });
export const guardInstall = (startupUpdate) => ({ dir: "C:/WorkBuddy", edition: "domestic", label: "国内版", dataDirName: ".workbuddy", endpoint: null, isOversea: false, version: "1", exes: ["WorkBuddy.exe"], startupUpdate, userFlag: null, warning: null });
export const guardResult = (status, patch = {}) => ({ ok: true, status, quarantined: [], freed: 0, freedText: "0 B", patched: [], patchErrors: [], ...patch });

export async function loadMaintenance(t, { api: overrides = {}, desktop = false } = {}) {
  const originalWindow = Object.getOwnPropertyDescriptor(globalThis, "window");
  Object.defineProperty(globalThis, "window", { configurable: true, value: { ...(desktop ? { __TAURI_INTERNALS__: {} } : {}), setInterval: () => 1, clearInterval() {} } });
  t.after(() => originalWindow ? Object.defineProperty(globalThis, "window", originalWindow) : delete globalThis.window);
  t.mock.method(globalThis, "fetch", () => { throw new Error("Real network is forbidden in maintenance page tests"); });
  const modules = new Map([
    ["maintenance:entry", `
      export { default as CacheMovePage } from ${JSON.stringify(`${source}/pages/CacheMovePage.tsx`)};
      export { default as UpdateGuardPage } from ${JSON.stringify(`${source}/pages/UpdateGuardPage.tsx`)};
      export { default as SettingsPage, AutoCheckinCard as AutoCheckinSettings, AutoRotateCard as AutoRotateSettings, UpdateCard as GithubSettings, StartupCard as StartupSettings } from ${JSON.stringify(`${source}/pages/SettingsPage.tsx`)};
      export { createHookDriver } from ${JSON.stringify(hooks)};
      export { api } from 'maintenance:api';
      export { toast } from 'maintenance:toast';
      export { events } from 'maintenance:events';
      export { accountStore } from 'maintenance:store';
    `],
    ["maintenance:api", `
      export const updateGuardPickDir = (...args) => api.updateGuardPickDir(...args);
      export const updateGuardRemoveDir = (...args) => api.updateGuardRemoveDir(...args);
      export const api = {}; export const asError = (error) => String(error?.message ?? error); export const isDemoMode = () => false; export const isDesktop = () => Boolean(globalThis.window?.__TAURI_INTERNALS__); export const isWebui = () => !isDesktop();
      ${["cacheMovePlan", "cacheMoveVerify", "cacheMoveRun", "cacheMoveRollback", "cacheMoveCleanup", "cacheMoveOpen", "updateGuardStatus", "updateGuardSet", "updateGuardClearCache", "updateGuardSetFrozen", "getAutoCheckinConfig", "getCheckinLogs", "saveAutoCheckinConfig", "checkinAll", "getAutoRotateConfig", "getRotateStatus", "getRotateLogs", "saveAutoRotateConfig", "runRotate", "getGithubConfig", "saveGithubConfig", "checkUpdate", "getLaunchAtLoginEnabled", "setLaunchAtLoginEnabled"].map((key) => `export const ${key} = (...args) => api.${key}(...args);`).join("\n")}
    `],
    ["maintenance:toast", "export const toast = { success() {}, error() {}, warning() {} };"],
    ["maintenance:events", "export const events = {}; export const listen = (...args) => events.listen(...args);"],
    ["maintenance:router", "export const useSearchParams = () => [new URLSearchParams()];"],
    ["maintenance:react", `export * from ${JSON.stringify(hooks)}; export const useSyncExternalStore = (_subscribe, getSnapshot) => getSnapshot();`],
    ["maintenance:utils", "export const cn = (...values) => values.filter(Boolean).join(' '); export const formatDate = (v) => String(v); export const formatDateTime = (v) => String(v);"],
    ["maintenance:i18n", `const labels = { 'settings.saved': '已保存', 'settings.checkin.saveConfig': '保存', 'settings.checkin.checkAll': '立即签到', 'settings.rotate.checkNow': '立即检查并切换', 'settings.update.saveProxy': '保存' }; export const t = (text, values = {}) => (labels[text] ?? text).replace(/\\{(\\w+)\\}/g, (all, key) => String(values[key] ?? all)); export const useLang = () => 'zh'; export const setLang = () => {}; export const LANGS = [];`],
    ["maintenance:theme", "export const getThemePreference = () => 'system'; export const setThemePreference = () => {}; export const subscribeTheme = () => () => {};"],
    ["maintenance:display", "export const displayName = (a) => a.note || a.email || a.nickname || a.uid || a.id || ''; export const accountIdentity = (a) => a.email || a.uid || a.id || '';"],
    ["maintenance:update", "export const GITHUB_RELEASE_URL = 'https://example.test/releases'; export const GITHUB_REPOSITORY_URL = 'https://example.test'; export const openReleaseUrl = () => {};"],
    ["maintenance:store", `export const accountStore = { accounts: [], demoMode: false, switching: false, fetchAllCalls: 0, async fetchAll() { this.fetchAllCalls++; } }; export const useAccountsStore = Object.assign((selector) => selector(accountStore), { getState: () => accountStore });`],
  ]);
  const stubs = new Map();
  const { module } = await runnerImport("maintenance:entry", {
    root, configFile: false, envFile: false, esbuild: { jsx: "automatic" },
    plugins: [{
      name: "maintenance-page-test-boundaries", enforce: "pre",
      resolveId(id) { if (modules.has(id)) return `\0${id}`; },
      load(id) { return modules.get(id.slice(1)); },
      transform(code, id) {
        const filename = id.replaceAll("\\", "/");
        if (!/\/src\/pages\/(SettingsPage|CacheMovePage|UpdateGuardPage)\.tsx$/.test(filename)) return;
        const parsed = ts.createSourceFile(filename, code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
        const edits = [];
        const boundaries = { react: "react", sonner: "toast", "react-router-dom": "router", "@tauri-apps/api/event": "events", "@/lib/api": "api", "@/lib/utils": "utils", "@/lib/i18n": "i18n", "@/lib/theme": "theme", "@/lib/update": "update", "@/lib/account-display": "display", "@/stores/accounts": "store" };
        for (const node of parsed.statements) {
          if (!ts.isImportDeclaration(node) || node.importClause?.isTypeOnly) continue;
          const specifier = node.moduleSpecifier.text;
          let replacement = boundaries[specifier] && `maintenance:${boundaries[specifier]}`;
          if (specifier === "lucide-react" || specifier.startsWith("@/components/")) {
            replacement = `maintenance:ui:${specifier}`;
            const names = node.importClause?.namedBindings?.elements?.map((item) => item.propertyName?.text ?? item.name.text) ?? [];
            const exports = stubs.get(replacement) ?? new Set();
            for (const name of names) exports.add(name);
            stubs.set(replacement, exports);
            modules.set(replacement, [...exports].map((name) => `export function ${name}() { return null; }`).join("\n"));
          }
          if (replacement) edits.push({ start: node.moduleSpecifier.getStart(parsed), end: node.moduleSpecifier.end, text: JSON.stringify(replacement) });
        }
        for (const edit of edits.reverse()) code = code.slice(0, edit.start) + edit.text + code.slice(edit.end);
        if (filename.endsWith("/SettingsPage.tsx")) code += "\nexport { AutoCheckinCard, AutoRotateCard, UpdateCard, StartupCard };";
        return { code, map: null };
      },
    }],
  });
  Object.assign(module.api, {
    cacheMovePlan: async () => cachePlan(), cacheMoveVerify: async () => cacheVerify(),
    cacheMoveRun: async () => ({ ok: true, moved: [], backups: [], logs: [], placed: [] }),
    cacheMoveRollback: async () => ({ ok: true, restored: [], logs: [] }),
    cacheMoveCleanup: async () => ({ ok: true, removed: [], logs: [] }), cacheMoveOpen: async () => {},
    updateGuardStatus: async () => guardStatus(),
    updateGuardSet: async () => guardResult(guardStatus()),
    updateGuardClearCache: async () => guardResult(guardStatus()),
    updateGuardSetFrozen: async (cacheFrozen) => guardResult(guardStatus({ cacheFrozen })),
    getAutoCheckinConfig: async () => checkinConfig(), getCheckinLogs: async () => ({ logs: [] }),
    saveAutoCheckinConfig: async (cfg) => cfg, checkinAll: async () => ({ accounts: [] }),
    getAutoRotateConfig: async () => rotateConfig(), getRotateStatus: async () => ({ config: rotateConfig(), cliConfigured: true }), getRotateLogs: async () => ({ logs: [] }),
    saveAutoRotateConfig: async (cfg) => cfg, runRotate: async () => ({ status: "skipped" }),
    getGithubConfig: async () => githubConfig(), saveGithubConfig: async (cfg) => cfg,
    checkUpdate: async () => ({ ok: true, hasUpdate: false, current: "1", latest: "1" }),
    getLaunchAtLoginEnabled: async () => false, setLaunchAtLoginEnabled: async () => {},
    ...overrides,
  });
  module.events.listen = async () => () => {};
  const toasts = { success: [], error: [], warning: [] };
  for (const kind of Object.keys(toasts)) module.toast[kind] = (...args) => toasts[kind].push(args);
  return { ...module, toasts, mount(Component) {
    const driver = module.createHookDriver(Component);
    let unmounted = false;
    const wrapper = { render() { const tree = driver.render(); driver.commit(); return tree; }, replayEffects: driver.replayEffects, unmount() { if (!unmounted) driver.unmount(); unmounted = true; } };
    t.after(() => wrapper.unmount());
    return wrapper;
  } };
}

export function walk(node, predicate) {
  if (Array.isArray(node)) return node.flatMap((child) => walk(child, predicate));
  if (!node || typeof node !== "object") return [];
  return [...(predicate(node) ? [node] : []), ...walk(node.props?.children, predicate)];
}
export function text(node) {
  if (Array.isArray(node)) return node.map(text).join("");
  if (node == null || typeof node === "boolean") return "";
  return typeof node === "object" ? text(node.props?.children) : String(node);
}
export const button = (tree, label) => walk(tree, (node) => node.type?.name === "Button" && text(node).includes(label))[0];
export const input = (tree, predicate) => walk(tree, (node) => node.type?.name === "Input" && predicate(node.props))[0];
export const switchFor = (tree, id) => walk(tree, (node) => node.type?.name === "Switch" && node.props.id === id)[0];
