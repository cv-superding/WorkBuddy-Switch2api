import { create } from "zustand";
import { CARE_KEY, careFor, initialCare, parseCare, type CareAction, type CompanionCare } from "@/lib/companion-care";

function readCare() {
  try { return parseCare(localStorage.getItem(CARE_KEY)); } catch { return initialCare(); }
}
export const useCompanionCare = create<{ care: CompanionCare; temporary: boolean }>(() => ({ care: readCare(), temporary: false }));

export async function careForCompanion(action: CareAction) {
  const apply = () => {
    const current = useCompanionCare.getState();
    let saved: string | null = null;
    try { saved = localStorage.getItem(CARE_KEY); } catch { /* Keep caring in memory. */ }
    const before = current.temporary || !saved ? current.care : parseCare(saved);
    const care = careFor(before, action);
    if (care === before) return false;
    let temporary = false;
    try { localStorage.setItem(CARE_KEY, JSON.stringify(care)); } catch { temporary = true; }
    useCompanionCare.setState({ care, temporary });
    return true;
  };
  let started = false;
  try {
    if (typeof navigator !== "undefined" && navigator.locks) {
      return await navigator.locks.request(CARE_KEY, () => { started = true; return apply(); });
    }
  } catch {
    if (started) return false;
  }
  return apply();
}

export function watchCompanionCare() {
  if (!useCompanionCare.getState().temporary) useCompanionCare.setState({ care: readCare() });
  const sync = (event: StorageEvent) => {
    if (event.key === CARE_KEY || event.key === null) useCompanionCare.setState({ care: readCare(), temporary: false });
  };
  window.addEventListener("storage", sync);
  return () => window.removeEventListener("storage", sync);
}
