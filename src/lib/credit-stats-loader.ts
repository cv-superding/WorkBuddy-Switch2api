import type { CreditStatistics } from "./types";

export type CreditStatsAction = "open" | "refresh" | "retry";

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
    if (action === "open" && current && Date.now() - loadedAt < maxAgeMs) {
      return Promise.resolve(current);
    }
    if (action !== "retry") lastRefresh = action === "refresh" || current !== null;
    pending = request(lastRefresh)
      .then((next) => {
        current = next;
        loadedAt = Date.now();
        return next;
      })
      .finally(() => {
        pending = null;
      });
    return pending;
  }

  return { get current() { return current; }, load };
}
