import { useId } from "react";
import { Activity, ArrowRight, Bell, CheckCheck, CircleAlert } from "lucide-react";
import { Button } from "./ui/button";
import { Card, CardContent } from "./ui/card";
import { Switch } from "./ui/switch";
import { t } from "@/lib/i18n";
import { agentNames, eventLabels, formatTokens, saveWatchPreferences, todayTokens, usageLabel, useAgentWatch } from "@/stores/agent-watch";

export function AgentWatch({ onUsage }: { onUsage?: () => void }) {
  const { snapshot, prefs, error, loading, saving } = useAgentWatch();
  const id = useId();
  const active = snapshot.sources.reduce((sum, s) => sum + s.active, 0);
  return <div className="min-w-0 space-y-5">
    <div className="flex flex-wrap items-start justify-between gap-3">
      <div><h2 className="flex items-center gap-2 text-base font-semibold"><Bell className="size-4 text-primary" aria-hidden />{t("Agent 工作提醒")}</h2>
        <p className="mt-1.5 max-w-xl text-xs leading-5 text-muted-foreground">{t("主窗口收起后仍可提醒；应用完全退出后停止监听。只读取本机日志中的状态和用量。")}</p></div>
      <span className="rounded-full bg-primary/10 px-3 py-1 text-xs text-primary">{loading ? t("正在连接") : active ? active + " " + t("个会话近期有活动") : t("陪你待命中")}</span>
    </div>
    <div className="grid grid-cols-2 gap-3 xl:grid-cols-4">
      {snapshot.sources.map(source => <div key={source.source} className="rounded-xl border bg-muted/20 p-3">
        <p className="text-xs font-medium">{t(agentNames[source.source] || source.source)}</p>
        <p className="my-2 text-lg font-semibold tabular-nums" title={source.todayTokens?.toLocaleString()}>{formatTokens(source.todayTokens)} <span className="text-[10px] font-normal text-muted-foreground">tokens</span></p>
        <p className="flex items-center gap-1.5 text-[11px] text-muted-foreground"><span className={"size-1.5 shrink-0 rounded-full " + (source.available ? "bg-emerald-500" : "bg-muted-foreground/40")} />{source.active ? source.active + " " + t("个会话近期有活动") : t(usageLabel(source))}</p>
      </div>)}
    </div>
    {onUsage && <div className="flex justify-end"><Button variant="ghost" size="sm" onClick={onUsage}>{t("查看用量明细")}<ArrowRight className="size-3.5" aria-hidden /></Button></div>}
    <div className="grid min-w-0 items-start gap-5 xl:grid-cols-[minmax(0,1.1fr)_minmax(0,0.9fr)]">
    <Card className="min-w-0"><CardContent className="space-y-5 p-5 sm:p-6">
    <h3 className="text-sm font-semibold">{t("提醒方式")}</h3>
    <div className="space-y-5">
      {([ ["enabled", "任务状态提醒", "完成、回复、取消和错误分别提醒。"], ["bubbles", "彗星喵气泡", "在桌宠上显示状态和本轮 token。"], ["notifications", "系统通知", "在系统通知中心显示提醒。"] ] as const).map(([key, label, description]) => <div key={key} className="flex items-center justify-between gap-4">
        <div><label htmlFor={id + key} className="text-sm font-medium">{t(label)}</label><p className="mt-0.5 text-xs text-muted-foreground">{t(description)}</p></div>
        <Switch id={id + key} checked={prefs[key]} disabled={loading || saving || (key !== "enabled" && !prefs.enabled)} onCheckedChange={value => void saveWatchPreferences({ [key]: value })} />
      </div>)}
    </div>
    <div className="rounded-xl bg-muted/30 p-3 text-xs text-muted-foreground">
      <div className="flex items-center justify-between gap-2"><span className="flex items-center gap-1.5"><Activity className="size-3.5" aria-hidden />{t("今日记录合计")}</span><strong className="font-medium tabular-nums text-foreground" title={todayTokens(snapshot.sources)?.toLocaleString()}>{formatTokens(todayTokens(snapshot.sources))} tokens</strong></div>
      <p className="mt-2 leading-5">{t("用量约每 30 秒刷新；— 表示暂无用量。旧版日志和 IDE 仅能确认回复完成，不代表整个任务结束。")}</p>
      <p className="mt-1 leading-5">{t("不同客户端若记录同一调用，合计可能重复；缓存读取不重复加入 token 总量。")}</p>
    </div>
    {(error || snapshot.scanErrors > 0) && <p role="status" className="flex items-center gap-2 text-xs text-amber-600"><CircleAlert className="size-4 shrink-0" aria-hidden />{error ? t(error) : t("部分日志尚未读完，将在下次扫描重试。")}</p>}
    </CardContent></Card>
    <Card className="min-w-0"><CardContent className="p-5 sm:p-6"><h3 className="mb-5 text-sm font-semibold">{t("本次运行的最近提醒")}</h3>
      {!snapshot.recent.length ? <div className="flex min-h-40 flex-col items-center justify-center gap-3 text-center text-muted-foreground"><Bell className="size-6 opacity-40" aria-hidden /><p className="max-w-52 text-xs leading-5">{t("任务有新状态时，彗星喵会告诉你。")}</p></div> : <ul className="max-h-96 space-y-4 overflow-auto">{snapshot.recent.map(event => <li key={event.id + event.kind} className="flex items-center gap-2.5 text-xs">
        <CheckCheck className={"size-4 shrink-0 " + (event.kind === "error" ? "text-destructive" : "text-primary")} aria-hidden />
        <div className="min-w-0 flex-1"><p className="truncate font-medium">{t(agentNames[event.source] || event.source)} · {t(eventLabels[event.kind])}</p><p className="mt-1 text-muted-foreground">{new Date(event.at).toLocaleTimeString()} · {t(event.scope === "request" ? "本次请求" : "本轮用量")}: {formatTokens(event.tokens)} tokens</p></div>
      </li>)}</ul>}
    </CardContent></Card>
    </div>
  </div>;
}
