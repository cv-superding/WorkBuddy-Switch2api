import { inRange, type DateBounds } from "./stats-range";
import type { CreditOfficialUsage, CreditOfficialUsageModel, CreditStatistics, CreditStatsDailyPoint } from "./types";

export function creditSelection(
  source: CreditStatistics | CreditOfficialUsage,
  accountId: string | null,
  bounds: DateBounds,
) {
  const account = source.accounts.find((item) => item.accountId === accountId);
  const unavailable = account && "ok" in account && !account.ok;
  const daily = account ? account.daily ?? [] : source.daily;
  const points = unavailable ? [] : daily.filter((point) => inRange(point.date, bounds));
  return { account, unavailable, ...creditTrend(points) };
}

export interface CreditChartPoint {
  date: string;
  total: number;
  [key: string]: number | string;
}

type CreditSeries = { key: string; model?: string };
const MAX_MODELS = 5;

/** 只接收当前账号、当前日期范围的逐日数据。以每日用量为准，不用截断的请求列表推算。 */
export function creditTrend(daily: CreditStatsDailyPoint[]) {
  const byModel = new Map<string, CreditOfficialUsageModel>();
  let total = 0;
  let unassigned = 0;
  const rows = daily.map(({ date, usage, models = [] }) => {
    total += usage;
    const detailed = models.reduce((sum, item) => sum + item.credit, 0);
    const tolerance = 1e-9 * Math.max(1, usage);
    // 明细超过当日用量时无法可靠拆分，整天按未分配处理。
    const items = detailed > usage + tolerance ? [] : models;
    const difference = items.length ? usage - detailed : usage;
    const missing = difference > tolerance ? difference : 0;
    unassigned += missing;
    for (const item of items) {
      const entry = byModel.get(item.model) ?? { model: item.model, credit: 0, requestCount: 0 };
      entry.credit += item.credit;
      entry.requestCount += item.requestCount;
      byModel.set(item.model, entry);
    }
    return { date, usage, items, missing };
  });

  const models = [...byModel.values()].sort((a, b) =>
    b.credit - a.credit || b.requestCount - a.requestCount || a.model.localeCompare(b.model),
  );
  // 模型名称只用于展示，避免与 date、total 或图表数据路径冲突。
  const paid = models.filter((item) => item.credit > 0);
  const top = paid.slice(0, MAX_MODELS);
  const keys = new Map(top.map(({ model }, index) => [model, `model${index}`]));
  const series: CreditSeries[] = Array.from(keys, ([model, key]) => ({ key, model }));
  if (!top.length) series.push({ key: "total" });
  if (paid.length > MAX_MODELS) series.push({ key: "other" });
  if (top.length && unassigned > 0) series.push({ key: "unassigned" });

  const points = rows.map(({ date, usage, items, missing }) => {
    const point: CreditChartPoint = { date, total: usage };
    for (const item of items) {
      if (item.credit === 0) continue;
      const key = keys.get(item.model) ?? "other";
      point[key] = Number(point[key] ?? 0) + item.credit;
    }
    if (top.length && missing > 0) point.unassigned = missing;
    return point;
  });
  return { series, points, models, total, unassigned };
}
