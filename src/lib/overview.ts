import { codingReport, type ReportSnapshot, type ReportSource } from "./coding-report";
import { dateKey, rangeBounds, scanDateKey, statsDateKey } from "./stats-range";
import type { AccountMeta, CreditStatistics } from "./types";

export function activityTrend(snapshot: ReportSnapshot, source: ReportSource, days: 7 | 30) {
  const now = new Date(scanDateKey(snapshot) + "T12:00:00");
  const range = rangeBounds(days === 7 ? "7d" : "30d", now);
  const report = codingReport(snapshot, source, range);
  if (!report) return null;
  const cursor = new Date(range.start + "T12:00:00");
  const points = report.bars.map(value => {
    const date = dateKey(cursor);
    cursor.setDate(cursor.getDate() + 1);
    return { date, value };
  });
  return { ...report, points };
}

export function accountSummary(accounts: AccountMeta[]) {
  let international = 0;
  let attention = 0;
  let encrypted = 0;
  for (const account of accounts) {
    if (account.edition === "international") international++;
    if (account.needsRelogin || account.sessionRevoked || account.apiRefreshRejected) attention++;
    else if (account.credentialsEncrypted) encrypted++;
  }
  return { count: accounts.length, domestic: accounts.length - international, international, attention, encrypted };
}

// Only retain aggregate figures. A missing observation is different from a recorded zero.
export function creditSnapshot(stats: CreditStatistics, now: Date) {
  const today = statsDateKey(now.getTime(), stats.utcOffsetMinutes);
  const official = stats.officialUsage;
  const useOfficial = official?.status === "complete" && official.rangeStart <= today && official.rangeEnd >= today;
  const usage = (useOfficial ? official.daily : stats.daily).find(day => day.date === today)?.usage;
  const currentAccounts = stats.accounts.filter(row => row.isCurrent);
  const balances = currentAccounts.filter(row => row.lastSnapshotAt != null && row.lastSnapshotAt > 0 && row.lastSnapshotAt <= now.getTime() &&
    row.currentRemaining != null && Number.isFinite(row.currentRemaining) && row.currentRemaining >= 0);
  return {
    remaining: balances.length ? balances.reduce((sum, row) => sum + row.currentRemaining!, 0) : null,
    known: balances.length,
    accounts: currentAccounts.length,
    usage: usage != null && Number.isFinite(usage) && usage >= 0 ? usage : null,
    official: useOfficial,
    oldest: balances.length ? Math.min(...balances.map(row => row.lastSnapshotAt!)) : null,
  };
}
