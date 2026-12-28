import { dateKey, inRange, scanDateKey, type DateBounds } from "./stats-range";
import type { TokenStatistics, TokenStatsSource, TokenStatsTotals } from "./types";

export const REPORT_SOURCES = {
  all: "全部来源",
  workbuddy: "WorkBuddy",
  "workbuddy-ai": "WorkBuddyAI",
  "codebuddy-cli": "CodeBuddy CLI",
  "codebuddy-ide": "CodeBuddy IDE",
} as const satisfies Record<TokenStatsSource["source"] | "all", string>;
export type ReportSource = keyof typeof REPORT_SOURCES;

export const REPORT_PERIODS = {
  week: "本周", lastWeek: "上周", today: "今天", month: "本月", year: "今年", custom: "自定义日期",
};
export type ReportPeriod = keyof typeof REPORT_PERIODS;

/** Anchor an open report to the scan date, even if the app stays open past midnight. */
export function reportBounds(period: Exclude<ReportPeriod, "custom">, now: Date): DateBounds {
  const start = new Date(now);
  start.setHours(12, 0, 0, 0);
  const end = new Date(start);
  if (period === "week" || period === "lastWeek") {
    start.setDate(start.getDate() - (start.getDay() + 6) % 7);
    if (period === "lastWeek") {
      end.setTime(start.getTime());
      end.setDate(end.getDate() - 1);
      start.setDate(start.getDate() - 7);
    }
  }
  if (period === "month") start.setDate(1);
  if (period === "year") start.setMonth(0, 1);
  return { start: dateKey(start), end: dateKey(end) };
}

function validDate(key: string) {
  return typeof key === "string" && /^\d{4}-\d\d-\d\d$/.test(key) && dateKey(new Date(key + "T12:00:00")) === key;
}

// Calendar distance without local DST jumps. Custom reports cover up to one leap year.
export function validBounds({ start, end }: DateBounds, today: string) {
  return validDate(start) && validDate(end) && start <= end && end <= today &&
    Date.parse(end) - Date.parse(start) <= 365 * 86_400_000;
}

type Counts = Pick<TokenStatsTotals, "input" | "output" | "cacheWrite" | "records" | "cacheRead">;
const zero: Counts = { input: 0, output: 0, cacheWrite: 0, records: 0, cacheRead: 0 };
const countKeys = Object.keys(zero) as (keyof Counts)[];
const tokenCount = (row: Counts) => row.input + row.output + row.cacheWrite;
const knownSources = Object.keys(REPORT_SOURCES).filter(id => id !== "all");

/** Drop all free-form fields (projects, sessions, paths and model names) before setting React state. */
export function reportSnapshot(stats: TokenStatistics) {
  const sources = stats.sources.filter(({ source }) => knownSources.includes(source)).map(source => {
    let partial = source.parseErrors > 0;
    const daily: Record<string, Counts> = {};
    for (const row of source.daily) {
      if (!validDate(row.key) || countKeys.some(k => !Number.isSafeInteger(row[k]) || row[k] < 0)) {
        partial = true;
        continue;
      }
      const day = daily[row.key] ??= { ...zero };
      for (const key of countKeys) day[key] += row[key];
    }
    const records = Object.values(daily).reduce((sum, row) => sum + row.records, 0);
    return { source: source.source, daily, partial: partial || records < source.summary.records };
  });
  if (!Number.isSafeInteger(stats.generatedAt) || !Number.isFinite(new Date(stats.generatedAt).getTime())) {
    throw new Error("Invalid statistics date");
  }
  return {
    generatedAt: stats.generatedAt,
    generatedDate: scanDateKey(stats),
    utcOffsetMinutes: stats.utcOffsetMinutes,
    sources,
  };
}

export type ReportSnapshot = ReturnType<typeof reportSnapshot>;

export function codingReport(snapshot: ReportSnapshot, selected: ReportSource, bounds: DateBounds) {
  if (!validBounds(bounds, scanDateKey(snapshot))) return null;
  const sources = snapshot.sources.filter(({ source }) => selected === "all" || source === selected);
  const totals = { ...zero };
  const byDate = new Map<string, number>();
  for (const { daily } of sources) {
    for (const [date, row] of Object.entries(daily)) {
      if (!inRange(date, bounds) || !(row.records || tokenCount(row))) continue;
      for (const key of countKeys) totals[key] += row[key];
      byDate.set(date, (byDate.get(date) ?? 0) + tokenCount(row));
    }
  }

  const daily: number[] = [];
  const day = new Date(bounds.start + "T12:00:00");
  let peak = { date: "", total: 0 };
  while (dateKey(day) <= bounds.end) {
    const date = dateKey(day);
    const total = byDate.get(date) ?? 0;
    daily.push(total);
    if (total > peak.total) peak = { date, total };
    day.setDate(day.getDate() + 1);
  }
  const bucketDays = daily.length <= 31 ? 1 : daily.length <= 217 ? 7 : 14;
  const bars: number[] = [];
  for (let i = 0; i < daily.length; i += bucketDays) {
    bars.push(daily.slice(i, i + bucketDays).reduce((sum, value) => sum + value, 0));
  }
  return {
    ...totals, total: tokenCount(totals), start: bounds.start, end: bounds.end, source: selected, activeDays: byDate.size,
    hitRate: totals.input ? totals.cacheRead / totals.input : null,
    partial: sources.some(source => source.partial), peak, bucketDays, bars,
  };
}

export type CodingReport = NonNullable<ReturnType<typeof codingReport>>;

// Never prefill from the account name or the profile. Only accept a short, plain display alias.
export function reportAlias(value: string) {
  const name = value.trim();
  return /^[\p{L}\p{M}][\p{L}\p{M}\d _-]{0,17}$/u.test(name) && !/\d{5}/.test(name) ? name : "";
}
