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

export const settle = () => new Promise(resolve => setImmediate(resolve));

// Exercise the actual UI and manager with no native APIs or network access.
export async function loadUpdateUi(t) {
  const drivers = [];
  t.after(() => { for (const driver of drivers) driver.unmount(); });
  const storage = new Map([["wb-switch:language", "zh-CN"]]);
  storage.set("wb-switch:update-schedule", "daily");
  const globals = {
    localStorage: { getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, String(value)) },
    document: { documentElement: {} },
    window: new EventTarget(),
  };
  for (const [key, value] of Object.entries(globals)) {
    const original = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => {
      if (original) Object.defineProperty(globalThis, key, original);
      else delete globalThis[key];
    });
  }
  t.mock.method(globalThis, "fetch", () => { throw new Error("Update UI tests cannot access the network"); });
  const modules = new Map([
    ["update-ui:entry", `
      export { ApplicationUpdateHost, UpdateStatus, UpdateSettings } from ${JSON.stringify(`${source}/components/update-center.tsx`)};
      export { UpdateInstallDialog, UpdateReleaseNotes, UpdateDownloadProgress, formatUpdateBytes } from ${JSON.stringify(`${source}/components/update-install-dialog.tsx`)};
      export { updateStore as store } from "update-ui:store";
      export { setPrivacyMode } from ${JSON.stringify(`${source}/stores/privacy.ts`)};
      export { calls, mockApi, setDesktop } from "update-ui:api";
      export { foreground, background, refresh, subscribers } from "update-ui:refresh";
      export { setLang, t } from ${JSON.stringify(`${source}/lib/i18n.ts`)};
      export { createHookDriver } from ${JSON.stringify(hooks)};
    `],
    ["update-ui:api", `
      export const calls = [];
      const overrides = new Map();
      let desktop = true;
      export const setDesktop = value => { desktop = value; };
      export const isDesktop = () => desktop;
      export const asError = error => error instanceof Error ? error.message : String(error);
      export function mockApi(name, implementation) { overrides.set(name, implementation); }
      export function call(name, args) {
        calls.push({ name, args });
        if (overrides.has(name)) return overrides.get(name)(...args);
        throw new Error("Unconfigured update API mock: " + name);
      }
      export const relaunchApp = (...args) => call("relaunchApp", args);
    `],
    ["update-ui:store", `
      import { createUpdateManager } from ${JSON.stringify(`${source}/lib/update-manager.ts`)};
      import { call } from "update-ui:api";
      export const updateStore = createUpdateManager({
        check: (...args) => call("checkUpdate", args),
        package: (...args) => call("package", args),
        now: () => Date.now(),
      });
      export const useUpdate = () => updateStore.getState();
    `],
    ["update-ui:refresh", `
      export const subscribers = new Set();
      let controller;
      export function subscribeWorkbuddyRefresh(callback) {
        subscribers.add(callback);
        if (controller) callback(controller.signal);
        return () => subscribers.delete(callback);
      }
      export function refresh(signal = controller?.signal) {
        if (signal) for (const callback of subscribers) callback(signal);
      }
      export function foreground() {
        controller?.abort();
        controller = new AbortController();
        refresh();
        return controller.signal;
      }
      export function background() { controller?.abort(); controller = undefined; }
    `],
    ["update-ui:demo", "export const demoModeEnabled = false;"],
    ["update-ui:release", `
      import { call } from "update-ui:api";
      export const GITHUB_RELEASE_URL = "https://example.test/releases/latest";
      export const openReleaseUrl = (...args) => call("openReleaseUrl", args);
    `],
  ]);
  const stubs = new Map();
  const { module } = await runnerImport("update-ui:entry", {
    root, configFile: false, envFile: false, esbuild: { jsx: "automatic" },
    resolve: { alias: [
      { find: "@/stores/update", replacement: "update-ui:store" },
      { find: "@/lib/api", replacement: "update-ui:api" },
      { find: "@/lib/demo-mode", replacement: "update-ui:demo" },
      { find: "@/lib/update", replacement: "update-ui:release" },
      { find: "@/lib/use-workbuddy-status-refresh", replacement: "update-ui:refresh" },
      { find: "@", replacement: source },
    ] },
    plugins: [{
      name: "isolated-update-ui",
      resolveId(id) { if (modules.has(id)) return `\0${id}`; },
      load(id) { return modules.get(id.slice(1)); },
      transform(code, id) {
        const filename = id.replaceAll("\\", "/");
        if (filename !== `${source}/stores/privacy.ts` &&
            !["update-center", "update-install-dialog"].some(name => filename === `${source}/components/${name}.tsx`)) return;
        const parsed = ts.createSourceFile(filename, code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
        const edits = [];
        for (const node of parsed.statements) {
          if (!ts.isImportDeclaration(node)) continue;
          const specifier = node.moduleSpecifier.text;
          let replacement;
          if (specifier === "react") replacement = hooks;
          else if (specifier.startsWith("@/components/ui/")) {
            replacement = `update-ui:ui:${specifier}`;
            const names = stubs.get(replacement) ?? new Set();
            for (const element of node.importClause?.namedBindings?.elements ?? []) names.add(element.propertyName?.text ?? element.name.text);
            stubs.set(replacement, names);
            modules.set(replacement, [...names].map(name => `export function ${name}() { return null; }`).join("\n"));
          }
          if (replacement) edits.push({ start: node.moduleSpecifier.getStart(parsed), end: node.moduleSpecifier.end, text: JSON.stringify(replacement) });
        }
        for (const edit of edits.reverse()) code = code.slice(0, edit.start) + edit.text + code.slice(edit.end);
        return { code, map: null };
      },
    }],
  });
  return {
    ...module, storage,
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
