export const RANGE_OPTIONS = [
  { key: "30d", label: "近 30 天" },
  { key: "today", label: "今天" },
  { key: "7d", label: "近 7 天" },
  { key: "month", label: "本月" },
] as const;

export type RangeKey = (typeof RANGE_OPTIONS)[number]["key"];
export type DateBounds = { start: string; end: string };

export function dateKey(date: Date): string {
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

/** The server groups records by its local day. Older servers omit the offset. */
export function statsDateKey(atMs: number, utcOffsetMinutes?: number): string {
  if (utcOffsetMinutes != null && Number.isInteger(utcOffsetMinutes) && Math.abs(utcOffsetMinutes) <= 14 * 60) {
    const shifted = new Date(atMs + utcOffsetMinutes * 60_000);
    if (Number.isFinite(shifted.getTime())) return shifted.toISOString().slice(0, 10);
  }
  return dateKey(new Date(atMs));
}

export function scanDateKey(stats: { generatedDate?: string; generatedAt: number; utcOffsetMinutes?: number }): string {
  const key = stats.generatedDate;
  if (typeof key === "string" && /^[0-9]{4}-[0-9]{2}-[0-9]{2}$/.test(key) && dateKey(new Date(key + "T12:00:00")) === key) {
    return key;
  }
  return statsDateKey(stats.generatedAt, stats.utcOffsetMinutes);
}

/** 本地自然日，首尾均包含。跨夏令时按日期回退，避免按 24 小时换算。 */
export function rangeBounds(range: RangeKey, now = new Date()): DateBounds {
  const start = new Date(now);
  start.setHours(12, 0, 0, 0);
  if (range === "month") start.setDate(1);
  if (range === "7d") start.setDate(start.getDate() - 6);
  if (range === "30d") start.setDate(start.getDate() - 29);
  return { start: dateKey(start), end: dateKey(now) };
}

export function inRange(date: string, { start, end }: DateBounds): boolean {
  return date >= start && date <= end;
}
