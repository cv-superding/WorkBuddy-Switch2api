export type DailyUsage = { total: number; input: number; output: number; cacheRead: number; cacheWrite: number; records: number };
export type AgentSource = {
  source: string; available: boolean; active: number; todayTokens: number | null;
  todayUsage: DailyUsage | null; usageStatus: "ready" | "idle" | "missing" | "undated" | "error";
  usageErrors: number; lastUsageAt: number | null;
};

export function formatTokens(n: number | null | undefined, locale?: string) {
  if (n == null) return "—";
  return new Intl.NumberFormat(locale, { notation: "compact", maximumFractionDigits: 1 }).format(n);
}

export function todayTokens(sources: AgentSource[]) {
  const known = sources.filter(s => s.todayTokens != null);
  return known.length ? known.reduce((sum, s) => sum + s.todayTokens!, 0) : null;
}

export function todayUsage(sources: AgentSource[]): DailyUsage | null {
  const known = sources.flatMap(s => s.todayUsage ? [s.todayUsage] : []);
  if (!known.length) return null;
  return known.reduce((sum, usage) => ({
    total: sum.total + usage.total, input: sum.input + usage.input, output: sum.output + usage.output,
    cacheRead: sum.cacheRead + usage.cacheRead, cacheWrite: sum.cacheWrite + usage.cacheWrite, records: sum.records + usage.records,
  }), { total: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0, records: 0 });
}

export function usageLabel(source: AgentSource) {
  if (source.usageErrors > 0 && source.todayUsage) return "部分记录未能读取";
  switch (source.usageStatus) {
    case "ready": return "已读取今日用量";
    case "idle": return "今日暂无调用";
    case "error": return "用量记录解析失败";
    case "undated": return "记录缺少时间信息";
    default: return source.available ? "尚无可读用量记录" : "未发现日志目录";
  }
}

export function usageTime(at: number | null | undefined) {
  return at ? new Date(at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" }) : "—";
}
