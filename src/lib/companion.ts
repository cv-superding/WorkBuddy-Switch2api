import type { AccountMeta, CreditExpiry, SwitchResult } from "./types";

export const COMPANION_KEY = "wb-switch:comet:v1";
export const SCARVES = ["#168c72", "#7462bd", "#dc6348", "#3a86c8"] as const;
export const ACCESSORIES = ["plain", "hat", "glasses", "laptop"] as const;
export type Accessory = typeof ACCESSORIES[number];

interface Activity {
  switches: number;
  copied: number;
  shared: number;
}

/** One aggregate per local calendar day. No account identifiers, labels or session data. */
export interface Companion {
  enabled: boolean;
  scarf: number;
  accessory: Accessory;
  inviteSeen: boolean;
  days: Record<string, Activity>;
}

export function initialCompanion(): Companion {
  return { enabled: true, scarf: 0, accessory: "plain", inviteSeen: false, days: {} };
}

function dayKey(day: Date) {
  return [day.getFullYear(), String(day.getMonth() + 1).padStart(2, "0"), String(day.getDate()).padStart(2, "0")].join("-");
}

function shiftDay(date: Date, delta: number) {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate() + delta);
}

function count(value: unknown): number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : 0;
}

// Rebuild from allowed fields only. Keep the current and previous calendar years for January reports.
export function parseCompanion(raw: string | null, now: Date): Companion {
  const state = initialCompanion();
  if (!raw) return state;
  try {
    const stored = JSON.parse(raw);
    if (!stored || typeof stored !== "object") return state;
    state.enabled = stored.enabled !== false;
    state.inviteSeen = stored.inviteSeen === true;
    if (count(stored.scarf) < SCARVES.length) state.scarf = count(stored.scarf);
    if (ACCESSORIES.includes(stored.accessory)) state.accessory = stored.accessory;
    const from = dayKey(new Date(now.getFullYear() - 1, 0, 1));
    const today = dayKey(now);
    for (const [key, row] of Object.entries(stored.days ?? {})) {
      if (key < from || key > today || !/^\d{4}-\d{2}-\d{2}$/.test(key)) continue;
      if (dayKey(new Date(key + "T12:00:00")) !== key) continue;
      if (!row || typeof row !== "object") continue;
      const { switches, copied, shared } = row as Partial<Activity>;
      if (count(switches)) state.days[key] = { switches: count(switches), copied: count(copied), shared: count(shared) };
    }
  } catch {
    return state;
  }
  return state;
}

export function withSuccessfulSwitch(state: Companion, result: SwitchResult, now: Date): Companion {
  if (!state.enabled || result?.ok !== true) return state;
  const key = dayKey(now);
  const current = state.days[key];
  const copied = result.sessionCopy?.copied;
  const day = {
    switches: (current?.switches ?? 0) + 1,
    copied: (current?.copied ?? 0) + (Array.isArray(copied) ? copied.length : 0),
    shared: (current?.shared ?? 0) + count(result.sessionShare?.shared),
  };
  return { ...state, days: { ...state.days, [key]: day } };
}

export function activitySummary(state: Companion, now: Date, period: "week" | "year" | "lastWeek") {
  const monday = shiftDay(now, -((now.getDay() + 6) % 7));
  const from = period === "year" ? new Date(now.getFullYear(), 0, 1)
    : period === "lastWeek" ? shiftDay(monday, -7) : monday;
  const to = period === "lastWeek" ? shiftDay(monday, -1) : now;
  const start = dayKey(from);
  const end = dayKey(to);
  const totals = { from, to, switches: 0, shared: 0, copied: 0, days: 0 };
  for (const [key, day] of Object.entries(state.days)) {
    if (key < start || key > end) continue;
    totals.days++;
    totals.switches += day.switches;
    totals.copied += day.copied;
    totals.shared += day.shared;
  }
  return totals;
}

export function activeDays(state: Companion, now: Date) {
  const today = dayKey(now);
  return Object.keys(state.days).filter(day => day <= today).length;
}

export function canInvite(state: Companion, now: Date, legacyClaim: boolean) {
  return state.enabled && !state.inviteSeen && !legacyClaim && activeDays(state, now) >= 3
    && activitySummary(state, now, "week").switches > 0;
}

export function demoCompanion(now: Date): Companion {
  const state = initialCompanion();
  for (let i = 0; i < 14; i++) {
    state.days[dayKey(shiftDay(now, -i))] = { switches: i === 0 ? 2 : 1, copied: i < 3 ? 1 : 0, shared: i % 3 === 1 ? 1 : 0 };
  }
  return state;
}

// Use the existing credit cache. The normal date query also includes expired packages, which
// must never be described here as spendable credits. Bound the window by local midnight.
export function reminders(
  accounts: readonly AccountMeta[], credits: Readonly<Record<string, CreditExpiry>>,
  loading: Readonly<Record<string, boolean>>, now: Date,
) {
  const todayEnd = shiftDay(now, 1).getTime();
  const horizon = shiftDay(now, 7).getTime();
  const warnings: AccountMeta[] = [];
  const packages: { account: AccountMeta; expiry: number; amount: number }[] = [];
  let pending = 0;
  let unknown = 0;
  for (const account of accounts) {
    const credit = credits[account.id];
    if (account.sessionRevoked || account.needsRelogin || account.apiRefreshRejected) warnings.push(account);
    if (loading[account.id]) { pending++; continue; }
    if (account.credentialsEncrypted || credit?.ok !== true || (credit.accountId != null && credit.accountId !== account.id)) {
      unknown++;
      continue;
    }
    if (credit.unlimited) continue;
    if (!Array.isArray(credit.resources) || credit.resources.some(resource => !resource ||
      !Number.isFinite(resource.remaining) || (resource.expireAt != null && !Number.isFinite(resource.expireAt)))) {
      unknown++;
      continue;
    }
    for (const resource of credit.resources) {
      const { expireAt, remaining } = resource;
      if (!resource.expired && expireAt != null && expireAt > now.getTime() && expireAt < horizon && remaining > 0) {
        packages.push({ account, expiry: expireAt, amount: remaining });
      }
    }
  }
  packages.sort((a, b) => a.expiry - b.expiry);
  const today = packages.filter(p => p.expiry < todayEnd);
  const items = today.length ? today : packages;
  return {
    warnings, pending, unknown, items, today: today.length > 0,
    accountCount: new Set(items.map(p => p.account.id)).size,
    amount: items.reduce((sum, p) => sum + p.amount, 0),
  };
}
