export const CARE_KEY = "wb-switch:comet:care:v1";
export type CareAction = "feed" | "play" | "pat";
export interface CompanionCare { bornAt: number; xp: number; bond: number; lastFed: number; lastPlayed: number; lastPatted: number }
const HOUR = 60 * 60_000;
const ACTIONS = { feed: { field: "lastFed", cooldown: 4 * HOUR, xp: 12, bond: 3 }, play: { field: "lastPlayed", cooldown: HOUR, xp: 18, bond: 4 }, pat: { field: "lastPatted", cooldown: 30_000, xp: 2, bond: 1 } } as const;

export function initialCare(now = Date.now()): CompanionCare {
  return { bornAt: now, xp: 0, bond: 0, lastFed: 0, lastPlayed: 0, lastPatted: 0 };
}

export function parseCare(raw: string | null, now = Date.now()): CompanionCare {
  const state = initialCare(now);
  try {
    const data = JSON.parse(raw ?? "null");
    if (!data || typeof data !== "object") return state;
    for (const key of Object.keys(state) as (keyof CompanionCare)[]) {
      const value = data[key];
      if (Number.isSafeInteger(value) && value >= 0 && (key === "xp" || key === "bond" || value <= now)) state[key] = value;
    }
    state.xp = Math.min(state.xp, 1_000_000);
    state.bond = Math.min(state.bond, 100);
  } catch { /* Start with a healthy pet if local data is damaged. */ }
  return state;
}

export function careWait(state: CompanionCare, action: CareAction, now = Date.now()) {
  const { field, cooldown } = ACTIONS[action];
  return state[field] ? Math.max(0, cooldown - (now - state[field])) : 0;
}

export function careFor(state: CompanionCare, action: CareAction, now = Date.now()): CompanionCare {
  if (careWait(state, action, now)) return state;
  const { field, xp, bond } = ACTIONS[action];
  return { ...state, [field]: now, xp: Math.min(1_000_000, state.xp + xp), bond: Math.min(100, state.bond + bond) };
}

export function careStats(state: CompanionCare, now = Date.now()) {
  const level = Math.min(20, Math.floor(Math.sqrt(state.xp / 60)) + 1);
  const start = 60 * (level - 1) ** 2;
  const next = 60 * level ** 2;
  return {
    level, progress: level === 20 ? 100 : Math.min(100, (state.xp - start) / (next - start) * 100),
    nextXp: level === 20 ? 0 : next - state.xp,
    days: Math.max(1, Math.floor((now - state.bornAt) / (24 * HOUR)) + 1),
    fullness: Math.max(0, Math.round((state.lastFed ? 100 : 65) - Math.max(0, now - (state.lastFed || state.bornAt)) / HOUR * 4)),
    happiness: Math.max(0, Math.round((state.lastPlayed ? 100 : 75) - Math.max(0, now - (state.lastPlayed || state.bornAt)) / HOUR * 3)),
  };
}
