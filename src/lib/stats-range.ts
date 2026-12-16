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
