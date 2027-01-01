import { useCallback, useEffect, useMemo, useState } from "react";
import { AlertCircle, Gauge, Loader2, RefreshCw } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import * as api from "@/lib/api";
import type { FreeQuotaAccount, FreeQuotaItem, FreeQuotaReport } from "@/lib/types";

type ViewMode = "account" | "model";
type EditionFilter = "all" | "domestic" | "international" | string;

function formatCountdown(resetAt: number, now: number): string {
  if (!resetAt || resetAt <= now) return "即将重置";
  const mins = Math.ceil((resetAt - now) / 60_000);
  const days = Math.floor(mins / 1440);
  const hours = Math.floor((mins % 1440) / 60);
  const rest = mins % 60;
  if (days > 0) return `${days}天${hours}小时后重置`;
  if (hours > 0) return `${hours}小时${rest}分后重置`;
  return `${rest}分后重置`;
}

function formatUpdatedAt(ts: number): string {
  if (!ts) return "—";
  return new Date(ts).toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

function statusLabel(quota: FreeQuotaItem): string {
  switch (quota.status) {
    case "pending_auth":
      return "需消耗积分使用";
    case "exhausted":
      return "已耗尽";
    case "authorized":
      return "已授权消耗积分";
    case "normal":
      return `${Math.max(0, Math.min(100, quota.percent ?? 0))}%`;
    default:
      return quota.status;
  }
}

function barColor(quota: FreeQuotaItem): string {
  if (quota.status !== "normal") return "bg-red-500";
  const p = quota.percent ?? 0;
  if (p > 50) return "bg-emerald-500";
  if (p >= 20) return "bg-amber-500";
  return "bg-red-500";
}

function isLow(quota: FreeQuotaItem): boolean {
  return quota.status !== "normal" || (quota.percent ?? 0) < 20;
}

function editionLabel(edition: string): string {
  return edition === "international" ? "国际版" : "国内版";
}

function QuotaRow({ quota, now, label }: { quota: FreeQuotaItem; now: number; label?: string }) {
  const percent = quota.status === "normal" ? Math.max(0, Math.min(100, quota.percent ?? 0)) : 0;
  const low = isLow(quota);
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-lg px-2 py-2 text-sm hover:bg-muted/50">
      {label && <span className="min-w-0 shrink-0 truncate font-medium sm:w-40">{label}</span>}
      <span className="min-w-0 flex-1 truncate font-mono text-xs sm:flex-none sm:w-52" title={quota.model}>
        {quota.model}
      </span>
      <Badge variant={low ? "destructive" : "secondary"} className="shrink-0 text-[11px] font-normal">
        {statusLabel(quota)}
      </Badge>
      <div className="h-1.5 min-w-20 flex-1 overflow-hidden rounded-full bg-muted sm:max-w-52">
        <div className={`h-full rounded-full transition-all ${barColor(quota)}`} style={{ width: `${percent}%` }} />
      </div>
      <span className="w-36 shrink-0 text-right text-xs text-muted-foreground">
        {quota.resetAt ? formatCountdown(quota.resetAt, now) : "—"}
      </span>
    </div>
  );
}

export default function FreeQuotaPage() {
  const [report, setReport] = useState<FreeQuotaReport | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState("");
  const [view, setView] = useState<ViewMode>("account");
  const [edition, setEdition] = useState<EditionFilter>("all");
  const [uid, setUid] = useState<string>("");
  const [now, setNow] = useState(Date.now());

  useEffect(() => {
    const fromUrl = new URLSearchParams(window.location.search).get("uid");
    if (fromUrl) setUid(fromUrl);
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  const load = useCallback(async (force: boolean) => {
    if (force) setRefreshing(true);
    else setLoading(true);
    try {
      const data = await api.getFreeQuota(force);
      setReport(data);
      setError("");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
      setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void load(false);
    const timer = window.setInterval(() => void load(false), 60_000);
    return () => window.clearInterval(timer);
  }, [load]);

  const accounts = useMemo(() => {
    const list = report?.accounts ?? [];
    return list.filter(acc => {
      if (edition !== "all" && acc.edition !== edition) return false;
      if (uid && acc.uid !== uid) return false;
      return true;
    });
  }, [report, edition, uid]);

  const byModel = useMemo(() => {
    const map = new Map<string, { quota: FreeQuotaItem; account: FreeQuotaAccount }[]>();
    for (const acc of accounts) {
      for (const quota of acc.quotas) {
        const rows = map.get(quota.model) ?? [];
        rows.push({ quota, account: acc });
        map.set(quota.model, rows);
      }
    }
    return [...map.entries()].sort((a, b) => a[0].localeCompare(b[0]));
  }, [accounts]);

  const lowCount = useMemo(
    () => accounts.reduce((sum, acc) => sum + acc.quotas.filter(isLow).length, 0),
    [accounts],
  );

  return (
    <div className="space-y-4 p-4 sm:p-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          <Gauge className="size-5 text-primary" />
          <h1 className="text-lg font-semibold">免费额度</h1>
          <Badge variant="secondary" className="text-[11px] font-normal">官方实时数据</Badge>
          {lowCount > 0 && <Badge variant="destructive" className="text-[11px]">{lowCount} 项告急</Badge>}
        </div>
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <span>更新于 {formatUpdatedAt(report?.updatedAt ?? 0)}</span>
          <Button size="sm" variant="outline" disabled={refreshing || loading} onClick={() => void load(true)}>
            <RefreshCw className={`mr-1 size-3.5 ${refreshing ? "animate-spin" : ""}`} />
            刷新
          </Button>
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <div className="flex items-center gap-1 rounded-lg bg-muted p-1">
          {(["all", "domestic", "international"] as const).map(key => (
            <button key={key} type="button" onClick={() => { setEdition(key); setUid(""); }}
              className={`min-h-8 rounded-md px-3 text-xs font-medium ${edition === key && !uid ? "bg-background text-foreground shadow-sm" : "text-muted-foreground"}`}>
              {key === "all" ? "全部" : editionLabel(key)}
            </button>
          ))}
        </div>
        <select
          value={uid}
          onChange={e => setUid(e.target.value)}
          className="min-h-8 rounded-lg border border-input bg-background px-2 text-xs"
          aria-label="按账号筛选"
        >
          <option value="">所有账号</option>
          {(report?.accounts ?? []).filter(acc => edition === "all" || acc.edition === edition).map(acc => (
            <option key={`${acc.edition}:${acc.uid}`} value={acc.uid}>
              {editionLabel(acc.edition)} · {acc.name || acc.note || acc.uid.slice(0, 8)}
            </option>
          ))}
        </select>
        <div className="ml-auto flex items-center gap-1 rounded-lg bg-muted p-1">
          {(["account", "model"] as ViewMode[]).map(key => (
            <button key={key} type="button" onClick={() => setView(key)}
              className={`min-h-8 rounded-md px-3 text-xs font-medium ${view === key ? "bg-background text-foreground shadow-sm" : "text-muted-foreground"}`}>
              {key === "account" ? "按账号" : "按模型"}
            </button>
          ))}
        </div>
      </div>

      {error && (
        <div className="flex items-center gap-2 rounded-lg border border-destructive/50 bg-destructive/10 p-3 text-sm text-destructive">
          <AlertCircle className="size-4 shrink-0" />
          <span>{error}</span>
        </div>
      )}

      {loading && !report ? (
        <div className="flex items-center justify-center gap-2 py-16 text-sm text-muted-foreground">
          <Loader2 className="size-4 animate-spin" /> 正在查询官方额度…
        </div>
      ) : accounts.length === 0 ? (
        <div className="py-16 text-center text-sm text-muted-foreground">
          {error ? "暂无可用数据" : "当前筛选下没有免费额度数据，可点击刷新重试"}
        </div>
      ) : view === "account" ? (
        <div className="grid gap-3 lg:grid-cols-2">
          {accounts.map(acc => {
            const low = acc.quotas.filter(isLow).length;
            return (
              <Card key={`${acc.edition}:${acc.uid}`}>
                <CardHeader className="flex flex-row items-center justify-between gap-2 pb-2">
                  <CardTitle className="flex min-w-0 items-center gap-2 text-sm">
                    <span className="truncate">{acc.name || acc.note || acc.uid.slice(0, 8)}</span>
                    <Badge variant="outline" className="shrink-0 text-[10px] font-normal">{editionLabel(acc.edition)}</Badge>
                  </CardTitle>
                  {low > 0 && <Badge variant="destructive" className="shrink-0 text-[10px]">{low} 项告急</Badge>}
                </CardHeader>
                <CardContent className="divide-y divide-border/50 px-2 pb-2">
                  {acc.quotas.map(quota => (
                    <QuotaRow key={quota.model} quota={quota} now={now} />
                  ))}
                </CardContent>
              </Card>
            );
          })}
        </div>
      ) : (
        <div className="grid gap-3 lg:grid-cols-2">
          {byModel.map(([model, rows]) => (
            <Card key={model}>
              <CardHeader className="pb-2">
                <CardTitle className="font-mono text-sm">{model}</CardTitle>
              </CardHeader>
              <CardContent className="divide-y divide-border/50 px-2 pb-2">
                {rows.map(({ quota, account }) => (
                  <QuotaRow key={`${account.edition}:${account.uid}`} quota={quota} now={now}
                    label={`${editionLabel(account.edition)} · ${account.name || account.note || account.uid.slice(0, 8)}`} />
                ))}
              </CardContent>
            </Card>
          ))}
        </div>
      )}
    </div>
  );
}
