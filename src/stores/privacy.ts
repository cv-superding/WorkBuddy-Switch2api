import { useSyncExternalStore } from "react";

const key = "wb-switch:privacy:v1";
type Privacy = "off" | "anonymous" | "hidden";

function read(): Privacy {
  try {
    const value = localStorage.getItem(key);
    if (value === "anonymous" || value === "hidden") return value;
  } catch { /* A restricted WebView still supports privacy for this window. */ }
  return "off";
}

let mode = read();
const listeners = new Set<() => void>();

function update(next: Privacy) {
  if (mode === next) return;
  mode = next;
  for (const listener of listeners) listener();
}

function sync(event: StorageEvent) {
  if (event.key === key || event.key === null) update(read());
}

function subscribe(listener: () => void) {
  if (!listeners.size) window.addEventListener("storage", sync);
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (!listeners.size) window.removeEventListener("storage", sync);
  };
}

export function setPrivacyMode(enabled: boolean, hideBalance = true): boolean {
  update(enabled ? hideBalance ? "hidden" : "anonymous" : "off");
  try {
    localStorage.setItem(key, mode);
    return true;
  } catch {
    return false;
  }
}

export function isPrivacyMode() { return mode !== "off"; }
export function usePrivacyMode() { return useSyncExternalStore(subscribe, isPrivacyMode, isPrivacyMode); }
export function useHiddenBalance() {
  const snapshot = () => mode === "hidden";
  return useSyncExternalStore(subscribe, snapshot, snapshot);
}

export function privacyShortcut(event: KeyboardEvent) {
  return (event.ctrlKey || event.metaKey) && event.shiftKey && !event.altKey &&
    !event.isComposing && !event.repeat && (event.code === "KeyH" || event.key?.toLowerCase() === "h");
}
