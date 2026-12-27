import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { demoModeEnabled } from "../lib/demo-mode";
import {
  COMPANION_KEY, demoCompanion, initialCompanion, parseCompanion, withSuccessfulSwitch,
  type Companion,
} from "../lib/companion";
import type { SwitchResult } from "../lib/types";

type StarResult = "starred" | "unstarred" | "missingCli" | "loginRequired" | "unavailable";
const AUTO_CHECK_KEY = "wb-switch:comet:check-on-start";
const RECHECK_MS = 10 * 60_000;

interface State {
  companion: Companion;
  temporary: boolean;
  celebration: number;
  star: StarResult | "locked";
  checking: boolean;
}

function readLocal(): Companion | null {
  try {
    return parseCompanion(localStorage.getItem(COMPANION_KEY), new Date());
  } catch {
    return null;
  }
}

const initial = demoModeEnabled ? demoCompanion(new Date()) : readLocal();
export const useCompanion = create<State>(() => ({
  companion: initial ?? initialCompanion(), temporary: !initial, celebration: 0,
  star: "locked", checking: false,
}));

let lastCheck = 0;
function wantsCheck() {
  try {
    return localStorage.getItem(AUTO_CHECK_KEY) === "1";
  } catch {
    return false;
  }
}

// Only a fresh response can unlock the pet. Storage remembers permission to recheck.
export async function checkCompanionStar() {
  if (demoModeEnabled || !("__TAURI_INTERNALS__" in window) || useCompanion.getState().checking) return;
  useCompanion.setState({ checking: true });
  let star: StarResult;
  try {
    star = await invoke<StarResult>("check_companion_star");
  } catch {
    star = "unavailable";
  }
  lastCheck = Date.now();
  try {
    if (star === "starred") localStorage.setItem(AUTO_CHECK_KEY, "1");
    if (star === "unstarred") localStorage.removeItem(AUTO_CHECK_KEY);
  } catch {
    // The current check still applies until this session ends.
  }
  useCompanion.setState({ star, checking: false });
}

// The storage event alone cannot serialize simultaneous read-modify-write operations in two tabs.
async function withWriteLock(write: () => boolean): Promise<boolean> {
  if (demoModeEnabled || typeof navigator === "undefined") return write();
  let started = false;
  try {
    if (navigator.locks) {
      return await navigator.locks.request(COMPANION_KEY, () => {
        started = true;
        return write();
      });
    }
  } catch {
    // Some WebViews deny lock access. Only fall back if the callback never ran.
    if (started) return false;
  }
  return write();
}

// A transient write failure can be retried on the next change, unless another tab
// has since cleared the history or turned off recording.
let lastPersisted = initial;

function keepTemporaryChanges(stored: Companion) {
  return useCompanion.getState().temporary && JSON.stringify(stored) === JSON.stringify(lastPersisted);
}

function update(change: (current: Companion) => Companion | null, celebrate = false) {
  return withWriteLock(() => {
    const stored = demoModeEnabled ? null : readLocal();
    const current = stored && !keepTemporaryChanges(stored) ? stored : useCompanion.getState().companion;
    const companion = change(current);
    if (!companion) return false;

    let temporary = !demoModeEnabled;
    if (stored) {
      lastPersisted = stored;
      try {
        localStorage.setItem(COMPANION_KEY, JSON.stringify(companion));
        lastPersisted = companion;
        temporary = false;
      } catch {
        // An unavailable store must not turn a completed account switch into a failure.
      }
    }
    useCompanion.setState(s => ({ companion, temporary, celebration: s.celebration + Number(celebrate) }));
    return !temporary;
  });
}

export function watchCompanion() {
  if (demoModeEnabled) return;
  function sync(event: StorageEvent) {
    if (event.key !== COMPANION_KEY && event.key !== null) return;
    const companion = readLocal();
    if (!companion || keepTemporaryChanges(companion)) return;
    lastPersisted = companion;
    useCompanion.setState({ companion, temporary: false });
  }
  window.addEventListener("storage", sync);
  function recheck() {
    const { companion, star } = useCompanion.getState();
    if (!companion.enabled || document.hidden || Date.now() - lastCheck < 60_000) return;
    if (star === "starred" || wantsCheck()) void checkCompanionStar();
  }
  if (!("__TAURI_INTERNALS__" in window)) return () => window.removeEventListener("storage", sync);
  recheck();
  const timer = window.setInterval(recheck, RECHECK_MS);
  window.addEventListener("focus", recheck);
  document.addEventListener("visibilitychange", recheck);
  return () => {
    window.clearInterval(timer);
    document.removeEventListener("visibilitychange", recheck);
    window.removeEventListener("focus", recheck);
    window.removeEventListener("storage", sync);
  };
}

export function changeCompanion(changes: Partial<Pick<Companion, "enabled" | "accessory" | "scarf">>) {
  return update(current => ({ ...current, ...changes }));
}

export function clearActivity() {
  return update(current => ({ ...current, days: {} }));
}

export function recordSwitch(result: SwitchResult) {
  if (demoModeEnabled || result?.ok !== true || useCompanion.getState().star !== "starred") return;
  const now = new Date();
  return update(current => current.enabled && useCompanion.getState().star === "starred"
    ? withSuccessfulSwitch(current, result, now) : null, true);
}
