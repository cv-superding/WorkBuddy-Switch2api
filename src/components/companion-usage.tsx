import { BarChart3, Clock3, Database, ArrowDownLeft, ArrowUpRight, CircleAlert } from "lucide-react";
import { Card, CardContent } from "./ui/card";
import { t } from "@/lib/i18n";
import { agentNames, formatTokens, todayUsage, usageLabel, usageTime, useAgentWatch, type DailyUsage } from "@/stores/agent-watch";

const metrics = [
  { key: "input", label: "输入 Token", icon: ArrowDownLeft },
  { key: "output", label: "输出 Token", icon: ArrowUpRight },
  { key: "cacheRead", label: "缓存读取", icon: Database },
  { key: "cacheWrite", label: "缓存写入", icon: Database },
] as const;

function TokenNumber({ value, large = false }: { value: number | null | undefined; large?: boolean }) {
  return <span className={"tabular-nums " + (large ? "text-3xl font-semibold tracking-tight sm:text-4xl" : "text-lg font-semibold")} title={value?.toLocaleString()}>{formatTokens(value)}</span>;
}

function UsageMetrics({ usage }: { usage: DailyUsage | null }) {
  return <dl className="grid grid-cols-2 gap-x-4 gap-y-3">{metrics.map(({ key, label }) => <div key={key} className="min-w-0"><dt className="text-[11px] text-muted-foreground">{t(label)}</dt><dd className="mt-0.5 truncate text-sm font-medium tabular-nums" title={usage?.[key].toLocaleString()}>{formatTokens(usage?.[key])}</dd></div>)}</dl>;
}

export function CompanionUsage() {
  const { snapshot, loading, error } = useAgentWatch();
  const usage = todayUsage(snapshot.sources);
  const known = snapshot.sources.filter(source => source.todayUsage != null).length;
  const partial = known > 0 && (known < snapshot.sources.length || snapshot.sources.some(source => source.usageErrors > 0));
  const waiting = loading || !snapshot.usageUpdatedAt;
  return <div className="min-w-0 space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-3">
      <div><h2 className="flex items-center gap-2 text-base font-semibold"><BarChart3 className="size-4 text-primary" aria-hidden />{t("用量统计")}</h2><p className="mt-1.5 text-xs leading-5 text-muted-foreground">{t("按本机时区统计今日用量，约每 30 秒自动更新。关闭任务提醒后仍会统计。")}</p></div>
      <span className="flex items-center gap-1.5 text-xs text-muted-foreground"><Clock3 className="size-3.5" aria-hidden />{waiting ? t("正在读取用量") : <>{t("用量更新于")} {usageTime(snapshot.usageUpdatedAt)}</>}</span>
    </div>
    <Card className="overflow-hidden border-primary/20 bg-primary/[0.035]"><CardContent className="space-y-5 px-5 sm:px-6">
      <div className="flex flex-wrap items-start justify-between gap-3"><div><p className="text-xs text-muted-foreground">{t("今日记录合计")}{snapshot.usageDate && <span className="ml-2">{snapshot.usageDate}</span>}</p><div className="mt-2 flex items-baseline gap-2"><TokenNumber value={usage?.total} large /><span className="text-xs text-muted-foreground">tokens</span></div></div>
        <span className="rounded-full bg-background/80 px-3 py-1.5 text-xs text-muted-foreground">{waiting ? t("正在读取用量") : usage ? <>{known}/{snapshot.sources.length} {t("个来源已读取")}</> : t("尚无可读用量记录")}</span></div>
      <div className="grid grid-cols-2 gap-3 border-t border-primary/10 pt-4 lg:grid-cols-4">{metrics.map(({ key, label, icon: Icon }) => <div key={key} className="min-w-0"><p className="mb-1 flex items-center gap-1.5 text-xs text-muted-foreground"><Icon className="size-3.5 shrink-0" aria-hidden />{t(label)}</p><TokenNumber value={usage?.[key]} /></div>)}</div>
      <p className="text-[11px] leading-5 text-muted-foreground">{t("合计 = 输入 + 输出 + 缓存写入；缓存读取已包含在输入中。")}{partial && <> {t("合计仅包含已读取的记录。")}</>}</p>
    </CardContent></Card>
    <div className="grid min-w-0 gap-4 md:grid-cols-2">{snapshot.sources.map(source => <Card key={source.source} className="min-w-0"><CardContent className="space-y-4 px-5">
      <div className="flex items-start justify-between gap-2"><div><h3 className="text-sm font-semibold">{t(agentNames[source.source] || source.source)}</h3><p className="mt-1 flex items-center gap-1.5 text-[11px] text-muted-foreground"><span className={"size-1.5 shrink-0 rounded-full " + (source.usageErrors > 0 ? "bg-amber-500" : source.todayUsage ? "bg-emerald-500" : "bg-muted-foreground/40")} />{t(usageLabel(source))}</p></div><div className="shrink-0 text-right"><TokenNumber value={source.todayTokens} /><p className="text-[10px] text-muted-foreground">tokens</p></div></div>
      <UsageMetrics usage={source.todayUsage} />
      {source.lastUsageAt && <p className="border-t pt-3 text-[11px] text-muted-foreground">{t("最近用量记录")} {new Date(source.lastUsageAt).toLocaleString()}</p>}
    </CardContent></Card>)}</div>
    {!snapshot.sources.length && <div className="rounded-xl border border-dashed p-6 text-center text-sm text-muted-foreground">{waiting ? t("正在读取用量") : t("尚无可读用量记录")}</div>}
    {error && <p role="alert" className="flex items-center gap-2 text-xs text-destructive"><CircleAlert className="size-3.5 shrink-0" aria-hidden />{t(error)}</p>}
  </div>;
}
