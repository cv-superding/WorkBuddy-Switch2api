import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";
import ts from "typescript";

const root = fileURLToPath(new URL("../../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");
const hooks = `${root}/tests/helpers/frontend-hooks.mjs`;
const source = `${root}/src`;

export function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
export const settle = () => new Promise((resolve) => setImmediate(resolve));
export const endpoint = (patch = {}) => ({
  enabled: false, listen: "127.0.0.1:18080", api_key: "domestic-key", accounts: [],
  extra_models: [], aliases: {}, api_keys: [], ...patch,
});
export const config = () => ({
  domestic: endpoint({ importRevision: "domestic-r1" }),
  international: endpoint({ listen: "127.0.0.1:18081", api_key: "international-old", importRevision: "international-r1" }),
});
export const usage = { total: { requests: 0, errors: 0, promptTokens: 0, completionTokens: 0 }, byAccount: {}, byModel: {}, recent: [] };
export const status = { running: false, eligibleAccounts: 1, endpoints: [
  { edition: "domestic", label: "国内版", enabled: false, listen: "127.0.0.1:18080", accountCount: 0, eligibleAccounts: 1, running: false },
  { edition: "international", label: "国际版", enabled: false, listen: "127.0.0.1:18081", accountCount: 0, eligibleAccounts: 1, running: false },
] };

function globals(t, values) {
  for (const [key, value] of Object.entries(values)) {
    const original = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value, writable: true });
    t.after(() => original ? Object.defineProperty(globalThis, key, original) : delete globalThis[key]);
  }
}

export async function loadProxyPage(t, overrides = {}, edition = "domestic") {
  const clipboardWrites = [];
  const children = new Map();
  let fixture;
  // Unmount while the mocked window and its timer APIs still exist.
  t.after(() => { fixture?.driver?.unmount(); for (const child of children.values()) child.driver.unmount(); });
  globals(t, {
    fetch: () => { throw new Error("No network in proxy page tests"); },
    window: { setInterval: () => 1, clearInterval() {}, setTimeout: () => 1, clearTimeout() {} },
    navigator: { clipboard: { writeText: async (value) => clipboardWrites.push(value) } },
  });
  const methods = ["getProxyConfig", "getProxyStatus", "getProxyUsage", "getAccounts", "saveProxyConfig", "saveProxyEditionConfig", "resetProxyUsage", "getProxyModels", "importAgentModel", "isDesktop", "isDemoMode", "getProxyExpiryPriorityPreview", "getProxyExpiryPrioritySnapshot", "scanProxyExpiryPriority"];
  const modules = new Map([
    ["proxy:entry", `
      export { default as Page } from ${JSON.stringify(`${source}/pages/ApiProxyPage.tsx`)};
      export * as hooks from ${JSON.stringify(hooks)};
      export * as api from "proxy:api";
      export { messages } from "proxy:toast";
    `],
    ["proxy:api", `
      export const handlers = {}, calls = [];
      export const asError = (error) => String(error?.message ?? error);
      ${methods.map((name) => `export const ${name} = (...args) => { calls.push({ name: ${JSON.stringify(name)}, args }); return handlers[${JSON.stringify(name)}](...args); };`).join("\n")}
    `],
    ["proxy:ui", `export const ${["Alert", "AlertDescription", "Badge", "Button", "Card", "CardContent", "Dialog", "DialogContent", "DialogDescription", "DialogFooter", "DialogHeader", "DialogTitle", "Input", "Label", "Switch", "Tabs", "TabsList", "TabsTrigger", "TabsContent"].map((name) => `${name} = ${JSON.stringify(name)}`).join(",")};`],
    ["proxy:icons", `export const ${["ArrowRight", "CalendarClock", "Check", "Copy", "ListPlus", "Loader2", "Plus", "RefreshCw", "Save", "Trash2", "Users"].map((name) => `${name} = ${JSON.stringify(`icon:${name}`)}`).join(",")};`],
    ["proxy:toast", `export const messages = []; export const toast = { success: (...args) => messages.push({ kind: "success", args }), error: (...args) => messages.push({ kind: "error", args }) };`],
    ["proxy:i18n", "export const getLang = () => 'zh-CN'; export const t = (s, values = {}) => s.replace(/\\{(\\w+)\\}/g, (all, key) => String(values[key] ?? all));"],
    ["proxy:utils", "export const cn = (...s) => s.filter(Boolean).join(' ');"],
  ]);
  const loaded = await runnerImport("proxy:entry", {
    configFile: false, envFile: false,
    plugins: [{
      name: "proxy-page-fixture", enforce: "pre",
      resolveId(id) {
        if (modules.has(id)) return `\0${id}`;
        if (id === "react" || id === "react-router-dom") return hooks;
        if (id === "@/lib/api") return "\0proxy:api";
        if (id === "@/lib/i18n") return "\0proxy:i18n";
        if (id === "@/lib/utils") return "\0proxy:utils";
        if (id === "@/components/agent-import") return source + "/components/agent-import.tsx";
        if (id === "@/components/model-center") return source + "/components/model-center.tsx";
        if (id === "@/components/model-budget") return source + "/components/model-budget.tsx";
        if (id.startsWith("@/components/ui/")) return "\0proxy:ui";
        if (id === "lucide-react") return "\0proxy:icons";
        if (id === "sonner") return "\0proxy:toast";
        if (id.startsWith("@/")) return `${source}/${id.slice(2)}.ts`;
      },
      load(id) { return modules.get(id.slice(1)); },
      transform(code, id) {
        if (!id.startsWith(source) || !/\.[cm]?tsx?$/.test(id)) return;
        for (const [from, to] of [["react", hooks], ["react-router-dom", hooks], ["sonner", "proxy:toast"], ["lucide-react", "proxy:icons"]]) code = code.replaceAll(JSON.stringify(from), JSON.stringify(to));
        return { code: ts.transpileModule(code, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, jsx: ts.JsxEmit.ReactJSX } }).outputText, map: null };
      },
    }],
  });
  fixture = { ...loaded.module, clipboardWrites };
  Object.assign(fixture.api.handlers, {
    isDesktop: () => true, isDemoMode: () => false,
    getProxyConfig: async () => config(), getProxyStatus: async () => structuredClone(status),
    getProxyUsage: async () => structuredClone(usage),
    getAccounts: async () => ({ accounts: [{ id: "d1", uid: "d1", nickname: "Domestic account", edition: "domestic", group: "proxy" }] }),
    saveProxyConfig: async () => ({ ok: true, endpoints: [{ edition: "domestic", ok: true }] }),
    saveProxyEditionConfig: async (edition) => ({ ok: true, importRevision: edition + "-r2", endpoints: [{ edition, ok: true }] }),
    importAgentModel: async () => ({ path: "fixture/agent.json", backup: null }),
    resetProxyUsage: async () => ({ ok: true }), getProxyModels: async () => ({ editions: [], models: [] }),
    getProxyExpiryPriorityPreview: async (edition) => ({ ok: true, edition, enabled: false, deadline: "", selected_uids: [], low_credit_threshold: 50, active: [], frozen: {}, current_uid: null, next_uid: null, order: [], active_window_ms: 90000 }),
    getProxyExpiryPrioritySnapshot: async () => null,
    scanProxyExpiryPriority: async (edition, deadline, selected_uids, low_credit_threshold) => ({ ok: true, key: edition + ":" + deadline, deadline, selected_uids, low_credit_threshold, scanned_at: Date.now(), accounts: [] }),
    ...overrides,
  });
  fixture.hooks.setLocation({ search: "?tab=domestic" });
  fixture.driver = fixture.hooks.createHookDriver(() => fixture.Page({ edition }));
  let activeTab;
  const expand = (node, path = "root") => {
    if (!node || typeof node !== "object") return node;
    if (fixture.simulateTabs && node.type === "Tabs") activeTab = node.props.value;
    // Radix unmounts an inactive panel unless it is explicitly kept mounted.
    if (fixture.simulateTabs && node.type === "TabsContent" && node.props.value !== activeTab && !node.props.forceMount) {
      for (const [childPath, child] of children) {
        if (childPath.startsWith(path + ".children")) {
          child.driver.unmount();
          children.delete(childPath);
        }
      }
      return null;
    }
    if (Array.isArray(node)) return node.map((child, index) => expand(child, `${path}.${index}`));
    if (typeof node.type === "function") {
      let child = children.get(path);
      if (!child || child.type !== node.type || child.key !== node.key) {
        child?.driver.unmount();
        child = { type: node.type, key: node.key, props: node.props };
        child.driver = fixture.hooks.createHookDriver(() => child.type(child.props));
        children.set(path, child);
      }
      child.props = node.props;
      const rendered = child.driver.render(); child.driver.commit();
      return expand(rendered, `${path}.component`);
    }
    return { ...node, props: { ...node.props, children: expand(node.props?.children, `${path}.children`) } };
  };
  fixture.render = () => { const tree = fixture.driver.render(); fixture.driver.commit(); fixture.tree = expand(tree); return fixture.tree; };
  fixture.setEdition = (next) => { edition = next; fixture.render(); };
  fixture.render();
  await settle();
  fixture.render();
  return fixture;
}

export async function loadProxyApi(t, tauri) {
  const calls = [];
  let handler = async () => ({});
  globals(t, {
    window: { location: { protocol: "http:", hostname: "127.0.0.1", origin: "http://127.0.0.1:9999" }, ...(tauri ? { __TAURI_INTERNALS__: { invoke: async (target, args) => { calls.push({ target, args }); return handler(calls.at(-1)); } } } : {}) },
    fetch: async (url, init) => {
      calls.push({ target: url.replace("http://127.0.0.1:9999/api", ""), args: init?.body ? JSON.parse(init.body) : undefined });
      const value = await handler(calls.at(-1));
      return { ok: true, json: async () => value };
    },
  });
  const { module } = await runnerImport(`${source}/lib/api.ts`, {
    configFile: false, envFile: false,
    plugins: [{
      name: "proxy-api-transport", enforce: "pre",
      resolveId(id, importer) {
        if (id === "@tauri-apps/api/core") return "\0proxy:invoke";
        if (id === "@/lib/i18n") return "\0proxy:i18n";
        if (importer?.endsWith("/lib/api.ts") && (id === "./demo-mode" || id === "./screenshot-demo")) return "\0proxy:demo";
      },
      load(id) {
        if (id === "\0proxy:invoke") return `export const invoke = (...args) => globalThis.__proxyInvoke(...args);`;
        if (id === "\0proxy:i18n") return "export const t = (s) => s;";
        if (id === "\0proxy:demo") return "export const DEMO_UNAVAILABLE_MESSAGE = 'demo'; export const demoModeEnabled = false; export const screenshotDemoResponse = () => ({ hit: false });";
      },
    }],
  });
  globals(t, { __proxyInvoke: async (target, args) => {
    calls.push({ target, args });
    return handler(calls.at(-1));
  } });
  return { api: module, calls, respond: (next) => { handler = next; } };
}

export function all(node, predicate) {
  if (!node || typeof node !== "object") return [];
  if (Array.isArray(node)) return node.flatMap((item) => all(item, predicate));
  return [...(predicate(node) ? [node] : []), ...all(node.props?.children, predicate)];
}
export function text(node) {
  if (node == null || typeof node === "boolean") return "";
  if (typeof node !== "object") return String(node);
  return Array.isArray(node) ? node.map(text).join("") : text(node.props?.children);
}
export function button(tree, label) {
  const buttons = all(tree, (n) => n.type === "Button");
  const node = buttons.find(n => text(n).trim() === label) ?? buttons.find(n => text(n).includes(label));
  assertNode(node, `Button ${label}`);
  return node;
}
export function input(tree, placeholder) {
  const node = all(tree, (n) => n.type === "Input" && (n.props.placeholder === placeholder || n.props.id === placeholder))[0];
  assertNode(node, `Input ${placeholder}`);
  return node;
}
function assertNode(node, label) { if (!node) throw new Error(`${label} not found`); }
export function calls(fixture, name) { return fixture.api.calls.filter((call) => call.name === name); }
export const change = (node, value) => node.props.onChange({ target: { value } });
