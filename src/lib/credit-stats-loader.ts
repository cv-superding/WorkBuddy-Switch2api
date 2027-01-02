import { scanDateKey, statsDateKey } from "./stats-range";
import type { CreditStatistics } from "./types";

export type CreditStatsAction = "open" | "refresh" | "retry";

export function isCreditScanCurrent(stats: CreditStatistics, now = Date.now()) {
  return scanDateKey(stats) === statsDateKey(now, stats.utcOffsetMinutes);
}

/** 官方缓存可跨进程保留。今日、近 7 天和本月汇总都相对于采集日。 */
export function officialUsageForScan(stats: CreditStatistics) {
  const official = stats.officialUsage;
  return official?.rangeEnd === scanDateKey(stats) ? official : undefined;
}

/** 会话内复用上次成功的结果。刷新失败后，重试必须绕过这份缓存。 */
export function createCreditStatsLoader(
  request: (refresh: boolean) => Promise<CreditStatistics>,
  maxAgeMs = Infinity,
) {
  let current: CreditStatistics | null = null;
  let loadedAt = 0;
  let pending: Promise<CreditStatistics> | null = null;
  let lastRefresh = false;

  function load(action: CreditStatsAction): Promise<CreditStatistics> {
    if (pending) return pending;
    const startedAt = Date.now();
    const sameDay = current !== null && isCreditScanCurrent(current, startedAt);
    if (action === "open" && current && sameDay && startedAt - loadedAt < maxAgeMs) {
      return Promise.resolve(current);
    }
    // Opening/expiring a snapshot is always a local read. Only an explicit
    // refresh (or retrying that failed refresh) synchronizes remote history.
    if (action !== "retry") lastRefresh = action === "refresh";
    pending = request(lastRefresh)
      .then(async (next) => {
        // 采集本身可能跨过午夜。只补读一次，避免重复请求官方接口。
        if (isCreditScanCurrent(next, startedAt) && !isCreditScanCurrent(next)) {
          lastRefresh = false;
          next = await request(false);
        }
        current = next;
        loadedAt = Date.now();
        return next;
      })
      .finally(() => {
        pending = null;
      });
    return pending;
  }

  return { get current() { return current && isCreditScanCurrent(current) ? current : null; }, load };
}
