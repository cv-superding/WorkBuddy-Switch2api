import { create } from "zustand";
import { demoModeEnabled } from "../lib/demo-mode";
import {
  canInvite, COMPANION_KEY, demoCompanion, initialCompanion, parseCompanion, withSuccessfulSwitch,
  type Companion,
} from "../lib/companion";
import { readStarPetClaim } from "../lib/star-pet";
import type { SwitchResult } from "../lib/types";

interface State {
  companion: Companion;
  temporary: boolean;
  celebration: number;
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
}));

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
// has since cleared the history, turned off recording or consumed the invitation.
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
  return () => window.removeEventListener("storage", sync);
}

export function changeCompanion(changes: Partial<Pick<Companion, "enabled" | "accessory" | "scarf">>) {
  return update(current => ({ ...current, ...changes }));
}

export function clearActivity() {
  return update(current => ({ ...current, days: {} }));
}

export function recordSwitch(result: SwitchResult) {
  if (demoModeEnabled || result?.ok !== true) return;
  const now = new Date();
  return update(current => current.enabled ? withSuccessfulSwitch(current, result, now) : null, true);
}

/** Only called on an explicit visit to the weekly report, never on render or on a timer. */
export function takeInvitation(now: Date) {
  return update(current => {
    if (useCompanion.getState().temporary) return null;
    if (!canInvite(current, now, !demoModeEnabled && Boolean(readStarPetClaim()))) return null;
    return { ...current, inviteSeen: true };
  });
}
