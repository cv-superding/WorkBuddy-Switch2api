import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";
import ts from "typescript";

const root = fileURLToPath(new URL("../../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");
const hooks = fileURLToPath(new URL("./frontend-hooks.mjs", import.meta.url)).replaceAll("\\", "/");
const source = `${root}/src`;

export function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

export const settle = () => new Promise((resolve) => setImmediate(resolve));

// Every fixture gets its own Vite module runner, store, hooks and API mocks.
// No production API module or environment files are loaded.
export async function loadFrontend(t, { privacyPages = false } = {}) {
  const drivers = [];
  t.after(() => {
    for (const driver of drivers) driver.unmount();
  });
  t.mock.method(globalThis, "fetch", () => { throw new Error("Real network requests are forbidden in frontend tests"); });
  for (const [key, value] of Object.entries({
    localStorage: { getItem: () => null },
    window: Object.assign(new EventTarget(), { setInterval: () => 1, clearInterval() {} }),
  })) {
    const original = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => {
      if (original) Object.defineProperty(globalThis, key, original);
      else delete globalThis[key];
    });
  }

  const modules = new Map([
    ["frontend:entry", `
      export { useAccountsStore as store } from ${JSON.stringify(`${source}/stores/accounts.ts`)};
      export { useWorkbuddyStatusRefresh } from ${JSON.stringify(`${source}/lib/use-workbuddy-status-refresh.ts`)};
      export { default as AccountsPage } from ${JSON.stringify(`${source}/pages/AccountsPage.tsx`)};
      export { default as OverviewPage } from ${JSON.stringify(`${source}/pages/OverviewPage.tsx`)};
      export { ExportPanel, ImportPanel } from ${JSON.stringify(`${source}/pages/TransferPage.tsx`)};
      export { Layout, UpdateCenter } from ${JSON.stringify(`${source}/App.tsx`)};
      ${privacyPages ? `
        export { default as ReportPage } from ${JSON.stringify(`${source}/pages/ReportPage.tsx`)};
        export { default as DiagnosticsPage } from ${JSON.stringify(`${source}/pages/DiagnosticsPage.tsx`)};
        export { setPrivacyMode } from ${JSON.stringify(`${source}/stores/privacy.ts`)};
        export { PrivacyWorkspaceBoundary, PrivacyText } from ${JSON.stringify(`${source}/components/privacy.tsx`)};
        export { usePrivacyOverlay } from ${JSON.stringify(`${source}/lib/privacy-overlay.ts`)};
      ` : ""}
      export { ProfileEditor } from ${JSON.stringify(`${source}/components/sidebar-profile.tsx`)};
      export { WindowsTitleBar } from ${JSON.stringify(`${source}/components/windows-title-bar.tsx`)};
      export { mockWindow } from "frontend:window";
      export { calls, mockApi } from "frontend:api";
      export { clearNavigations, createHookDriver, getNavigations, setLocation } from ${JSON.stringify(hooks)};
    `],
    ["frontend:api", `
      export const calls = [];
      const overrides = new Map();
      export function mockApi(name, implementation) { overrides.set(name, implementation); }
      function call(name, args, fallback) {
        calls.push({ name, args });
        if (overrides.has(name)) return overrides.get(name)(...args);
        if (fallback) return Promise.resolve(fallback());
        throw new Error("Unconfigured API mock: " + name);
      }
      export const getStatus = (...args) => call("getStatus", args);
      export const getAccounts = (...args) => call("getAccounts", args);
      export const importLocalAllEditions = (...args) => call("importLocalAllEditions", args, () => []);
      export const importLocal = (...args) => call("importLocal", args);
      export const deleteAccount = (...args) => call("deleteAccount", args);
      export const getAutoCheckinConfig = (...args) => call("getAutoCheckinConfig", args, () => ({}));
      export const getAutoTravelConfig = (...args) => call("getAutoTravelConfig", args, () => ({}));
      export const getCodebuddyCliStatus = (...args) => call("getCodebuddyCliStatus", args, () => ({}));
      export const getCodebuddyCnIdeStatus = (...args) => call("getCodebuddyCnIdeStatus", args, () => ({}));
      export const detectCodebuddyCnIdeAccount = (...args) => call("detectCodebuddyCnIdeAccount", args, () => ({}));
      export const checkinAll = (...args) => call("checkinAll", args, () => ({ accounts: [] }));
      export const refreshAccountToken = (...args) => call("refreshAccountToken", args);
      export const saveAutoTravelConfig = (...args) => call("saveAutoTravelConfig", args, () => args[0]);
      export const getCheckinStatus = (...args) => call("getCheckinStatus", args, () => ({ ok: false }));
      export const getTravelStatus = (...args) => call("getTravelStatus", args, () => ({ ok: false }));
      export const getCreditExpiry = (...args) => call("getCreditExpiry", args, () => ({ ok: false }));
      export const getCreditStatistics = (...args) => call("getCreditStatistics", args);
      export const getTokenStatistics = (...args) => call("getTokenStatistics", args);
      export const getCachedTokenStatistics = (...args) => overrides.get("getCachedTokenStatistics")?.(...args);
      export const getCachedCreditStatistics = () => overrides.get("getCachedCreditStatistics")?.();
      export const copyToClipboard = (...args) => call("copyToClipboard", args);
      export const transferScan = (...args) => call("transferScan", args);
      export const transferPickOpen = (...args) => call("transferPickOpen", args);
      export const transferPreview = (...args) => call("transferPreview", args);
      export const transferImport = (...args) => call("transferImport", args);
      export const asError = (error) => error.message;
      export const isDemoMode = () => false;
      export const isDesktop = () => false;
      export const isWebui = () => overrides.get("isWebui")?.() ?? true;
    `],
    ["frontend:dialog", 'export { transferPickOpen as open } from "frontend:api";'],
    ["frontend:window", "export const mockWindow = {}; export const getCurrentWindow = () => mockWindow;"],
    ["frontend:i18n", "export const t = value => value; export const useLang = () => {};"],
    ["frontend:store-hook", `
      import { useAccountsStore as store } from ${JSON.stringify(`${source}/stores/accounts.ts`)};
      export const useAccountsStore = Object.assign((select = state => state) => select(store.getState()), store);
    `],
    ["frontend:demo", "export const demoModeEnabled = false; export const pagesDemoHostingEnabled = false;"],
  ]);

  const stubExports = new Map();
  const { module } = await runnerImport("frontend:entry", {
    root,
    configFile: false,
    envFile: false,
    esbuild: { jsx: "automatic" },
    resolve: { alias: [
      { find: "@tauri-apps/plugin-dialog", replacement: "frontend:dialog" },
      { find: "@tauri-apps/api/window", replacement: "frontend:window" },
      { find: "@/lib/api", replacement: "frontend:api" },
      { find: "@/lib/i18n", replacement: "frontend:i18n" },
      { find: "@/lib/demo-mode", replacement: "frontend:demo" },
      { find: "@", replacement: source },
    ] },
    plugins: [{
      name: "isolated-frontend-fixture",
      resolveId(id) {
        if (modules.has(id)) return `\0${id}`;
      },
      load(id) {
        return modules.get(id.slice(1));
      },
      transform(code, id) {
        const filename = id.replaceAll("\\", "/");
        if (![`${source}/App.tsx`, `${source}/components/windows-title-bar.tsx`, `${source}/components/sidebar-profile.tsx`,
          `${source}/lib/use-workbuddy-status-refresh.ts`,
          `${source}/pages/DiagnosticsPage.tsx`, `${source}/pages/ReportPage.tsx`, `${source}/stores/privacy.ts`,
          `${source}/components/privacy.tsx`, `${source}/lib/privacy-overlay.ts`,
          `${source}/pages/AccountsPage.tsx`, `${source}/pages/OverviewPage.tsx`, `${source}/pages/TransferPage.tsx`].includes(filename)) return;
        const parsed = ts.createSourceFile(filename, code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
        const edits = [];
        for (const node of parsed.statements) {
          if (!ts.isImportDeclaration(node)) continue;
          const specifier = node.moduleSpecifier.text;
          let replacement;
          if (specifier === "react" || specifier === "react-router-dom") replacement = hooks;
          else if (specifier === "@/lib/clipboard" && privacyPages) replacement = "frontend:api";
          else if (specifier === "@/stores/accounts") replacement = "frontend:store-hook";
          else if (specifier === "@/lib/use-workbuddy-status-refresh" && filename.endsWith("/AccountsPage.tsx")) continue;
          else if ((specifier.startsWith("@/components/") && specifier !== "@/components/error-boundary") ||
                   (specifier.startsWith("@/pages/") && specifier !== "@/pages/AccountsPage") ||
                   specifier.startsWith("@/lib/use-")) {
            replacement = `frontend:stub:${specifier}`;
            const names = node.importClause?.namedBindings?.elements?.map((element) => element.propertyName?.text ?? element.name.text) ?? [];
            const exports = stubExports.get(replacement) ?? new Set();
            for (const name of names) exports.add(name);
            if (node.importClause?.name) exports.add("default");
            stubExports.set(replacement, exports);
            modules.set(replacement, [
              "const stub = () => null;",
              ...[...exports].map((name) => name === "default" ? "export default stub;" : `export const ${name} = stub;`),
            ].join("\n"));
          }
          if (replacement) edits.push({ start: node.moduleSpecifier.getStart(parsed), end: node.moduleSpecifier.end, text: JSON.stringify(replacement) });
        }
        for (const edit of edits.reverse()) code = code.slice(0, edit.start) + edit.text + code.slice(edit.end);
        code = code.replace(/^import\s+["'][^"']+\.css["'];?\s*$/gm, "");
        // Expose only in tests; production exports and routing stay unchanged.
        if (filename === `${source}/App.tsx`) code += "\nexport { Layout, UpdateCenter };\n";
        if (filename === `${source}/pages/TransferPage.tsx`) {
          // runnerImport closes after evaluating the entry; preload the external dialog seam.
          code = 'import * as fixtureDialog from "frontend:dialog";\n' +
            code.replaceAll('await import("@tauri-apps/plugin-dialog")', "fixtureDialog");
          code += "\nexport { ExportPanel, ImportPanel };\n";
        }
        return { code, map: null };
      },
    }],
  });
  return {
    ...module,
    createHookDriver(Component) {
      const driver = module.createHookDriver(Component);
      drivers.push(driver);
      return driver;
    },
  };
}
