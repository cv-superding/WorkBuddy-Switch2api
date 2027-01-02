import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { demoModeEnabled } from "../lib/demo-mode";
import { useDesktopPet, watchDesktopPet } from "./desktop-pet";
import {
  COMPANION_KEY, demoCompanion, initialCompanion, parseCompanion, withSuccessfulSwitch,
  type Companion,
} from "../lib/companion";
import type { SwitchResult } from "../lib/types";

const STAR_RESULTS = ["starred", "unstarred", "missingCli", "loginRequired", "unavailable"] as const;
type StarResult = typeof STAR_RESULTS[number];
const AUTO_CHECK_KEY = "wb-switch:comet:check-on-start";
const PAUSE_KEY = "wb-switch:comet:paused";
const RECHECK_MS = 15 * 24 * 60 * 60_000;

interface State {
  companion: Companion;
  temporary: boolean;
  celebration: number;
  star: StarResult | "locked";
  checking: boolean;
}

function readLocal(): Companion | null {
  try {
    const companion = parseCompanion(localStorage.getItem(COMPANION_KEY), new Date());
    if (localStorage.getItem(PAUSE_KEY) === "1") companion.enabled = false;
    return companion;
  } catch {
    return null;
  }
}

const initial = demoModeEnabled ? demoCompanion(new Date()) : readLocal();
export const useCompanion = create<State>(() => ({
  companion: initial ?? initialCompanion(), temporary: !initial, celebration: 0,
  star: "locked", checking: false,
}));

let recheckAt = 0;
let verificationVersion = 0;
let sessionCheck: boolean | undefined;
let pendingCheck: { version: number; promise: Promise<void> } | null = null;

function wantsCheck() {
  if (sessionCheck !== undefined) return sessionCheck;
  try {
    return localStorage.getItem(AUTO_CHECK_KEY) === "1";
  } catch {
    return false;
  }
}

function invalidateVerification() {
  verificationVersion++;
  return { star: "locked", checking: false } as const;
}

// Page access can be verified while growth recording is paused.
export function checkCompanionStar(force = false, fromPage = false): Promise<void> {
  const { companion } = useCompanion.getState();
  if (demoModeEnabled || !("__TAURI_INTERNALS__" in window) || !window.__TAURI_INTERNALS__ || (!companion.enabled && !fromPage)) return Promise.resolve();
  const version = verificationVersion;
  if (pendingCheck?.version === version) return pendingCheck.promise;
  const promise = verifyCompanionStar(force);
  pendingCheck = { version, promise };
  const clear = () => {
    if (pendingCheck?.promise === promise) pendingCheck = null;
  };
  void promise.then(clear, clear);
  return promise;
}

async function verifyCompanionStar(force: boolean) {
  const version = verificationVersion;
  useCompanion.setState({ checking: true });
  let star: StarResult;
  let expiresAt: number | null = null;
  try {
    const reply = await invoke<unknown>("check_companion_star", { force });
    star = STAR_RESULTS.find(value => value === reply) ?? "unavailable";
    if (star === "starred" && version === verificationVersion) {
      expiresAt = await invoke<number | null>("companion_star_expires_at").catch(() => null);
    }
  } catch {
    star = "unavailable";
  }
  if (version !== verificationVersion) return;
  recheckAt = star === "starred"
    ? typeof expiresAt === "number" && Number.isFinite(expiresAt) && expiresAt > Date.now() ? expiresAt : Date.now() + RECHECK_MS
    : Date.now() + 60_000;
  if (star === "starred" || star === "unstarred") {
    sessionCheck = star === "starred";
    try {
      if (sessionCheck) localStorage.setItem(AUTO_CHECK_KEY, "1");
      else localStorage.removeItem(AUTO_CHECK_KEY);
    } catch {
      // Respect the latest confirmation in this session even if storage is unavailable.
    }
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

function reconcile(stored: Companion) {
  const { companion, temporary } = useCompanion.getState();
  if (!temporary || !lastPersisted) return { companion: stored, temporary: false };

  // A change to the pause flag alone must not resurrect locally cleared days.
  const previous = { ...lastPersisted, enabled: stored.enabled };
  if (JSON.stringify(previous) !== JSON.stringify(stored)) return { companion: stored, temporary: false };
  const enabled = stored.enabled === lastPersisted.enabled ? companion.enabled : stored.enabled;
  return { companion: { ...companion, enabled }, temporary: true };
}

function applyCompanion(companion: Companion, temporary: boolean, celebrate = false) {
  const wasEnabled = useCompanion.getState().companion.enabled;
  const reset = wasEnabled && !companion.enabled ? invalidateVerification() : null;
  useCompanion.setState(s => ({ ...reset, companion, temporary, celebration: s.celebration + Number(celebrate) }));
  if (!demoModeEnabled && !wasEnabled && companion.enabled && wantsCheck()) void checkCompanionStar();
}

function update(change: (current: Companion) => Companion | null, celebrate = false) {
  return withWriteLock(() => {
    const stored = demoModeEnabled ? null : readLocal();
    const current = stored ? reconcile(stored).companion : useCompanion.getState().companion;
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
    applyCompanion(companion, temporary, celebrate);
    return !temporary;
  });
}

export function watchCompanion() {
  if (demoModeEnabled) return;
  function sync(event: StorageEvent) {
    if (event.key === AUTO_CHECK_KEY || event.key === null) {
      sessionCheck = undefined;
      if (!wantsCheck()) useCompanion.setState(invalidateVerification());
    }
    if (event.key !== COMPANION_KEY && event.key !== PAUSE_KEY && event.key !== null) return;
    const stored = readLocal();
    if (!stored) return;
    const { companion, temporary } = reconcile(stored);
    lastPersisted = stored;
    applyCompanion(companion, temporary);
  }
  window.addEventListener("storage", sync);
  function recheck() {
    const { companion } = useCompanion.getState();
    if (!companion.enabled || (document.hidden && !useDesktopPet.getState().prefs.enabled) || Date.now() < recheckAt) return;
    if (wantsCheck()) void checkCompanionStar();
  }
  if (!("__TAURI_INTERNALS__" in window) || !window.__TAURI_INTERNALS__) return () => window.removeEventListener("storage", sync);
  const stopDesktopPet = watchDesktopPet(useCompanion);
  recheck();
  const timer = window.setInterval(recheck, 60_000);
  window.addEventListener("focus", recheck);
  document.addEventListener("visibilitychange", recheck);
  return () => {
    stopDesktopPet?.();
    window.clearInterval(timer);
    document.removeEventListener("visibilitychange", recheck);
    window.removeEventListener("focus", recheck);
    window.removeEventListener("storage", sync);
  };
}

export async function changeCompanion(changes: Partial<Pick<Companion, "enabled" | "accessory" | "scarf">>) {
  const { companion, temporary } = useCompanion.getState();
  if (changes.enabled === false && companion.enabled) {
    // The WebView may close before the Web Lock is granted. Persist the opt-out
    // immediately, without overwriting another window's counts or outfit.
    if (!demoModeEnabled) {
      try { localStorage.setItem(PAUSE_KEY, "1"); } catch { /* Fall back to the normal write. */ }
    }
    applyCompanion({ ...companion, enabled: false }, temporary);
  }
  const saved = await update(current => ({ ...current, ...changes }));
  if (saved && !demoModeEnabled && changes.enabled === true) {
    try {
      localStorage.removeItem(PAUSE_KEY);
    } catch {
      return false;
    }
  }
  return saved;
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
