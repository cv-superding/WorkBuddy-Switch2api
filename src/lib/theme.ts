export type ThemePreference = "system" | "light" | "dark";

const THEME_STORAGE_KEY = "wb-switch.theme";
const LEGACY_DARK_STORAGE_KEY = "wb-switch.dark";

function isThemePreference(value: string | null): value is ThemePreference {
  return value === "system" || value === "light" || value === "dark";
}

function readThemePreference(): ThemePreference {
  try {
    const stored = localStorage.getItem(THEME_STORAGE_KEY);
    if (isThemePreference(stored)) return stored;

    const legacyDark = localStorage.getItem(LEGACY_DARK_STORAGE_KEY);
    if (legacyDark === "1") return "dark";
    if (legacyDark === "0") return "light";
  } catch {
    // 存储不可用时仍可跟随系统主题。
  }

  return "system";
}

let current = readThemePreference();
const listeners = new Set<() => void>();

export function getThemePreference(): ThemePreference {
  return current;
}

export function subscribeTheme(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function applyTheme(preference: ThemePreference) {
  const dark =
    preference === "dark" ||
    (preference === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.classList.toggle("dark", dark);
}

function updateTheme(preference: ThemePreference) {
  const changed = current !== preference;
  current = preference;
  applyTheme(current);
  if (changed) listeners.forEach((listener) => listener());
}

export function setThemePreference(preference: ThemePreference) {
  try {
    localStorage.setItem(THEME_STORAGE_KEY, preference);
    localStorage.removeItem(LEGACY_DARK_STORAGE_KEY);
  } catch {
    // 存储不可用时，本次会话仍保留手动选择。
  }
  updateTheme(preference);
}

export function watchSystemTheme() {
  const media = window.matchMedia("(prefers-color-scheme: dark)");
  const onChange = () => {
    if (current === "system") applyTheme(current);
  };
  const onStorage = (event: StorageEvent) => {
    if (event.key !== null && event.key !== THEME_STORAGE_KEY && event.key !== LEGACY_DARK_STORAGE_KEY) return;
    if (event.storageArea !== localStorage) return;
    updateTheme(readThemePreference());
  };

  media.addEventListener("change", onChange);
  window.addEventListener("storage", onStorage);
  return () => {
    media.removeEventListener("change", onChange);
    window.removeEventListener("storage", onStorage);
  };
}
