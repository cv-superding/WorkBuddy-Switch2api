export const UPDATE_SCHEDULE_KEY = "wb-switch:update-schedule";
export const UPDATE_CHECKED_KEY = "wb-switch:update-last-checked";
export const UPDATE_SCHEDULE_EVENT = "wb-switch:update-schedule-change";
export const UPDATE_SCHEDULES = ["startup", "daily", "weekly", "off"] as const;
export type UpdateSchedule = typeof UPDATE_SCHEDULES[number];

export function readUpdateSchedule(): UpdateSchedule {
  try {
    const value = localStorage.getItem(UPDATE_SCHEDULE_KEY);
    return UPDATE_SCHEDULES.find(schedule => schedule === value) ?? "startup";
  } catch { return "startup"; }
}

export function readLastUpdateCheck(): number {
  try {
    const value = Number(localStorage.getItem(UPDATE_CHECKED_KEY));
    return Number.isFinite(value) && value > 0 ? value : 0;
  } catch { return 0; }
}

export function updateCheckDue(schedule: UpdateSchedule, lastChecked: number, checkedThisRun: boolean, now = Date.now()) {
  if (schedule === "off") return false;
  if (schedule === "startup") return !checkedThisRun;
  const interval = (schedule === "weekly" ? 7 : 1) * 24 * 60 * 60_000;
  return !lastChecked || lastChecked > now || now - lastChecked >= interval;
}
