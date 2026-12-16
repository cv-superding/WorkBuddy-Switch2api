import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

async function setup(t, initial = {}) {
  const storage = new Map(Object.entries(initial));
  const media = Object.assign(new EventTarget(), { matches: false });
  const window = Object.assign(new EventTarget(), { matchMedia: () => media });
  const classes = new Set();
  const localStorage = {
    getItem: (key) => storage.get(key) ?? null,
    setItem: (key, value) => storage.set(key, value),
    removeItem: (key) => storage.delete(key),
  };
  const classList = { toggle: (name, on) => on ? classes.add(name) : classes.delete(name) };
  const globals = { window, localStorage, document: { documentElement: { classList } } };
  const originals = new Map();
  let stop;
  t.after(() => {
    try {
      stop?.();
    } finally {
      for (const [key, original] of originals) {
        if (original) Object.defineProperty(globalThis, key, original);
        else delete globalThis[key];
      }
    }
  });
  for (const [key, value] of Object.entries(globals)) {
    originals.set(key, Object.getOwnPropertyDescriptor(globalThis, key));
    Object.defineProperty(globalThis, key, { value, configurable: true });
  }
  const { module: theme } = await runnerImport("./src/lib/theme.ts", { configFile: false });
  theme.applyTheme(theme.getThemePreference());
  stop = theme.watchSystemTheme();
  return {
    theme, media, storage, localStorage, stop,
    dark: () => classes.has("dark"),
    notify: (key) => window.dispatchEvent(Object.assign(new Event("storage"), { key, storageArea: localStorage })),
  };
}

test("an open tab follows another tab's theme and a storage clear", async (t) => {
  const { storage, notify, dark, theme, stop } = await setup(t);
  storage.set("wb-switch.theme", "dark");
  notify("wb-switch.theme");
  assert.equal(dark(), true);
  assert.equal(theme.getThemePreference(), "dark");
  storage.clear();
  notify(null);
  assert.equal(dark(), false);
  assert.equal(theme.getThemePreference(), "system");
  stop();
  storage.set("wb-switch.theme", "dark");
  notify("wb-switch.theme");
  assert.equal(dark(), false);
});

test("a manual choice survives system changes when storage is unavailable", async (t) => {
  const { theme, localStorage, media, dark } = await setup(t);
  localStorage.setItem = () => { throw new Error("Storage disabled"); };
  theme.setThemePreference("light");
  media.matches = true;
  media.dispatchEvent(new Event("change"));
  assert.equal(dark(), false);
  assert.equal(theme.getThemePreference(), "light");
  theme.setThemePreference("system");
  assert.equal(dark(), true);
});

test("legacy dark preference is read and replaced on a new selection", async (t) => {
  const { storage, theme, dark } = await setup(t, { "wb-switch.dark": "1" });
  assert.equal(dark(), true);
  theme.setThemePreference("light");
  assert.equal(dark(), false);
  assert.equal(storage.has("wb-switch.dark"), false);
  assert.equal(storage.get("wb-switch.theme"), "light");
});
