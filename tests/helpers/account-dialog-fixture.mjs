import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";
import ts from "typescript";

const root = fileURLToPath(new URL("../../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");
const source = `${root}/src`;
const hooks = fileURLToPath(new URL("./frontend-hooks.mjs", import.meta.url)).replaceAll("\\", "/");

export function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
export const settle = () => new Promise((resolve) => setImmediate(resolve));

// Isolate the real dialogs/store from all host APIs, disk, timers and networking.
// The existing shared fixture is deliberately not modified.
export async function loadAccountDialogs(t) {
  const drivers = [];
  t.after(() => { for (const driver of drivers) driver.unmount(); });
  const readers = [];
  const timers = new Map();
  const opened = [];
  let timerId = 0;
  const schedule = (fn) => { timers.set(++timerId, fn); return timerId; };
  const clear = (id) => timers.delete(id);
  class MockFileReader {
    result = null;
    error = null;
    onload = null;
    onerror = null;
    onabort = null;
    readAsText(file) { this.file = file; readers.push(this); }
    abort() { this.aborted = true; this.onabort?.(); }
    complete(text) { this.result = text; this.onload?.(); }
    fail() { this.error = new Error("synthetic read error"); this.onerror?.(); }
  }
  const globals = {
    FileReader: MockFileReader,
    window: { setTimeout: schedule, clearTimeout: clear, setInterval: schedule, clearInterval: clear,
      open: (...args) => { opened.push(args); return null; } },
    setInterval: schedule,
    clearInterval: clear,
  };
  for (const [key, value] of Object.entries(globals)) {
    const original = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => {
      if (original) Object.defineProperty(globalThis, key, original);
      else delete globalThis[key];
    });
  }
  t.mock.method(globalThis, "fetch", () => { throw new Error("Real network requests are forbidden in account dialog tests"); });

  const names = ["getStatus", "getAccounts", "deleteAccount", "importLocal", "importLocalAllEditions",
    "getCreditExpiry", "previewImportAccounts", "importAccounts", "oauthStart", "oauthStatus",
    "listSessions", "switchProgress", "switchAccount", "openPermissionSettings", "checkAuthPermission", "revealAppInFinder"];
  const modules = new Map([
    ["account-test:entry", `
      export { useAccountsStore as store } from ${JSON.stringify(`${source}/stores/accounts.ts`)};
      export { ImportAccountsDialog } from ${JSON.stringify(`${source}/components/import-accounts-dialog.tsx`)};
      export { OAuthLoginDialog } from ${JSON.stringify(`${source}/components/oauth-login-dialog.tsx`)};
      export { SwitchAccountDialog } from ${JSON.stringify(`${source}/components/switch-account-dialog.tsx`)};
      export { calls, mockApi } from "account-test:api";
      export { createHookDriver } from ${JSON.stringify(hooks)};
    `],
    ["account-test:api", `
      export const calls = [];
      const overrides = new Map();
      export function mockApi(name, implementation) { overrides.set(name, implementation); }
      function call(name, args) {
        calls.push({ name, args });
        if (overrides.has(name)) return overrides.get(name)(...args);
        throw new Error("Unconfigured API mock: " + name);
      }
      ${names.map((name) => `export const ${name} = (...args) => call(${JSON.stringify(name)}, args);`).join("\n")}
      export const asError = error => error instanceof Error ? error.message : String(error);
      export const isWebui = () => true;
    `],
    ["account-test:i18n", 'export const t = (value, args = {}) => value.replace(/\\{(\\w+)\\}/g, (_, key) => String(args[key] ?? key));'],
    ["account-test:store-hook", `
      import { useAccountsStore as store } from ${JSON.stringify(`${source}/stores/accounts.ts`)};
      export const useAccountsStore = Object.assign((select = state => state) => select(store.getState()), store);
    `],
    ["account-test:event", "export const listen = async () => () => {};"],
    ["account-test:toast", "export const toast = { success() {}, error() {} };"],
  ]);
  const stubExports = new Map();
  const { module } = await runnerImport("account-test:entry", {
    root, configFile: false, envFile: false, esbuild: { jsx: "automatic" },
    resolve: { alias: [
      { find: "@/lib/api", replacement: "account-test:api" },
      { find: "@/lib/i18n", replacement: "account-test:i18n" },
      { find: "@tauri-apps/api/event", replacement: "account-test:event" },
      { find: "sonner", replacement: "account-test:toast" },
      { find: "@", replacement: source },
    ] },
    plugins: [{
      name: "isolated-account-dialog-fixture",
      resolveId(id) { if (modules.has(id)) return `\0${id}`; },
      load(id) { return modules.get(id.slice(1)); },
      transform(code, id) {
        const filename = id.replaceAll("\\", "/");
        if (!["import-accounts-dialog", "oauth-login-dialog", "switch-account-dialog"].some((name) => filename === `${source}/components/${name}.tsx`)) return;
        const parsed = ts.createSourceFile(filename, code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
        const edits = [];
        for (const node of parsed.statements) {
          if (!ts.isImportDeclaration(node)) continue;
          const specifier = node.moduleSpecifier.text;
          let replacement;
          if (specifier === "react") replacement = hooks;
          else if (specifier === "@/stores/accounts") replacement = "account-test:store-hook";
          else if (specifier.startsWith("@/components/ui/")) {
            replacement = `account-test:ui:${specifier}`;
            const names = stubExports.get(replacement) ?? new Set();
            for (const element of node.importClause?.namedBindings?.elements ?? []) names.add(element.propertyName?.text ?? element.name.text);
            stubExports.set(replacement, names);
            modules.set(replacement, [...names].map((name) => `export function ${name}() { return null; }`).join("\n"));
          }
          if (replacement) edits.push({ start: node.moduleSpecifier.getStart(parsed), end: node.moduleSpecifier.end, text: JSON.stringify(replacement) });
        }
        for (const edit of edits.reverse()) code = code.slice(0, edit.start) + edit.text + code.slice(edit.end);
        return { code, map: null };
      },
    }],
  });
  return {
    ...module, readers, timers, opened,
    createView(Component, initialProps) {
      let props = initialProps;
      const driver = module.createHookDriver(() => Component(props));
      drivers.push(driver);
      return {
        driver,
        render(patch) {
          props = { ...props, ...patch };
          driver.render(); driver.commit();
          return driver.render();
        },
      };
    },
  };
}
