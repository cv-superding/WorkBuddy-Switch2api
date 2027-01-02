import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { demoModeEnabled } from "../lib/demo-mode";

export const PET_PREFS = "wb-switch:desktop-pet:v1";
const POSITION = "wb-switch:desktop-pet:position";
export const PET_SIZES = [128, 176, 224];
export const REST_MINUTES = [0, 25, 45, 60];

type Preferences = { enabled: boolean; pinned: boolean; size: number; opacity: number; rest: number; panel: boolean; sleeping: boolean; idleMotion: boolean; reducedMotion: boolean };
const defaults: Preferences = { enabled: false, pinned: true, size: 176, opacity: 100, rest: 0, panel: true, sleeping: false, idleMotion: true, reducedMotion: false };

function readPreferences(): Preferences {
  try {
    const pref = JSON.parse(localStorage.getItem(PET_PREFS) || "null");
    return {
      enabled: pref.enabled === true, pinned: pref.pinned !== false,
      panel: pref.panel !== false,
      sleeping: pref.sleeping === true,
      idleMotion: pref.idleMotion !== false,
      reducedMotion: pref.reducedMotion === true,
      size: PET_SIZES.includes(pref.size) ? pref.size : defaults.size,
      opacity: Number.isInteger(pref.opacity) ? Math.min(100, Math.max(40, pref.opacity)) : 100,
      rest: REST_MINUTES.includes(pref.rest) ? pref.rest : 0,
    };
  } catch { return defaults; }
}

export const useDesktopPet = create(() => ({ prefs: readPreferences(), failed: false }));

export function updatePet(changes: Partial<Preferences>) {
  // A change made in the other window may still be waiting for its storage event.
  const prefs = { ...readPreferences(), ...changes };
  let saved = true;
  try { localStorage.setItem(PET_PREFS, JSON.stringify(prefs)); }
  catch { saved = false; }
  // The child reads preferences independently. Do not open an unsynchronised window.
  if (saved || changes.enabled === false) useDesktopPet.setState({ prefs, failed: false });
  return saved;
}

export function closeDesktopPet() {
  // The main WebView may be reloading and miss the native close event entirely.
  updatePet({ enabled: false });
  return invoke<void>("desktop_pet_action", { action: "close" }).catch(() => undefined);
}

export function syncPetPreferences(event: StorageEvent) {
  if (event.key === PET_PREFS || event.key === null) {
    useDesktopPet.setState({ prefs: readPreferences(), failed: false });
  }
}

export function savePetPosition(x: number, y: number) {
  try { localStorage.setItem(POSITION, JSON.stringify([x, y])); } catch { /* Optional. */ }
}

function position() {
  try {
    const pair = JSON.parse(localStorage.getItem(POSITION) || "null");
    if (Array.isArray(pair) && pair.length === 2 && pair.every(n => Number.isInteger(n) && Math.abs(n) < 2 ** 30)) {
      return pair;
    }
  } catch { /* Start on the main monitor. */ }
  return null;
}

type Gate = { companion: { enabled: boolean }; star: string; checking: boolean };
type GateStore = { getState(): Gate; subscribe(fn: (next: Gate, prev: Gate) => void): () => void };
let resetPosition: (() => void) | undefined;
export function resetPetPosition() { resetPosition?.(); }

/** Only the main window coordinates creation and destruction. Serialize toggles across async IPC. */
export function watchDesktopPet(store: GateStore) {
  if (demoModeEnabled || !("__TAURI_INTERNALS__" in window)) return;
  let active = false;
  let stopped = false;
  let queue = Promise.resolve();
  function sync(reset = false) {
    queue = queue.then(async () => {
      if (stopped) return;
      const { prefs } = useDesktopPet.getState();
      const { star, companion } = store.getState();
      const show = prefs.enabled && companion.enabled && star === "starred";
      if (!show && !active) return;
      active = show;
      if (reset) {
        try { localStorage.removeItem(POSITION); } catch { /* Position can still be reset. */ }
      }
      const options = show ? { pinned: prefs.pinned, size: prefs.size, panel: prefs.panel, position: position(), reset } : null;
      try {
        await invoke("sync_desktop_pet", { options });
        useDesktopPet.setState({ failed: false });
      } catch {
        useDesktopPet.setState({ failed: true });
      }
    });
  }
  const unsubscribe = store.subscribe((next, prev) => {
    if (next.star !== prev.star || next.companion.enabled !== prev.companion.enabled ||
        (prev.checking && !next.checking && next.star === "starred")) sync();
  });
  window.addEventListener("storage", syncPetPreferences);
  // Cover changes between module initialization and mounting the main window.
  useDesktopPet.setState({ prefs: readPreferences() });
  const unsubscribePrefs = useDesktopPet.subscribe(({ prefs }, { prefs: old }) => {
    if (old.enabled !== prefs.enabled || old.size !== prefs.size || old.pinned !== prefs.pinned || old.panel !== prefs.panel) sync();
  });
  const closed = listen("desktop-pet-closed", () => {
    if (!stopped) updatePet({ enabled: false });
  }).catch(() => undefined);
  resetPosition = () => sync(true);
  sync();
  return () => {
    stopped = true;
    resetPosition = undefined;
    unsubscribe();
    unsubscribePrefs();
    window.removeEventListener("storage", syncPetPreferences);
    void closed.then(stop => stop?.());
  };
}
