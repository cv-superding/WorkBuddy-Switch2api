import { useEffect, useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { ArrowUpRight, CalendarDays, ChartNoAxesColumn, Coins, NotebookPen, RefreshCw, Stethoscope, UsersRound } from "lucide-react";
import { Button } from "@/components/ui/button";
import { t, useLang } from "@/lib/i18n";
import { getTokenStatistics, getCreditStatistics, getCachedTokenStatistics, getCachedCreditStatistics } from "@/lib/api";
import { reportSnapshot, REPORT_SOURCES, type ReportSnapshot, type ReportSource } from "@/lib/coding-report";
import { accountSummary, activityTrend, creditSnapshot } from "@/lib/overview";
import { scanDateKey, statsDateKey } from "@/lib/stats-range";
import { useAccountsStore } from "@/stores/accounts";
import { PrivacyText } from "@/components/privacy";
import { cn } from "@/lib/utils";
import { useCachedCreditStatistics, useCachedTokenStatistics } from "@/lib/use-statistics-cache";

type View = "tokens" | "credits" | "all";
type Credits = ReturnType<typeof creditSnapshot>;
const panel = "overview-panel min-w-0 rounded-2xl border border-border/80 bg-card p-5 sm:p-6";
const metricIcon = "grid size-8 shrink-0 place-items-center rounded-lg bg-primary/8 text-primary [&>svg]:size-4";

// Coalesce concurrent mounts and drop raw project and session details as soon as the scan finishes.
let pending: Promise<ReportSnapshot> | undefined;
function loadTokens(fresh: boolean) {
  if (pending && !fresh) return pending;
  const scan = getTokenStatistics(30, fresh).then(reportSnapshot).finally(() => {
    if (pending === scan) pending = undefined;
  });
  pending = scan;
  return scan;
}

export default function OverviewPage({ focus = "all" }: { focus?: View }) {
  const lang = useLang();
  const [reload, setReload] = useState(0);
  const [refreshing, setRefreshing] = useState(false);
  const cachedTokens = useCachedTokenStatistics(30);
  const cachedCredits = useCachedCreditStatistics();
  const [loadedSnapshot, setSnapshot] = useState<ReportSnapshot | null | undefined>(() => {
    const cached = getCachedTokenStatistics(30);
    return cached ? reportSnapshot(cached) : undefined;
  });
  const [loadedCredits, setCredits] = useState<Credits | null | undefined>(() => {
    const cached = getCachedCreditStatistics();
    return cached ? creditSnapshot(cached, new Date()) : undefined;
  });
  const cachedSnapshot = useMemo(() => cachedTokens && reportSnapshot(cachedTokens), [cachedTokens]);
  const snapshot = cachedSnapshot ?? loadedSnapshot;
  const credits = useMemo(() => cachedCredits && creditSnapshot(cachedCredits, new Date()), [cachedCredits]) ?? loadedCredits;
  const [days, setDays] = useState<7 | 30>(7);
  const [source, setSource] = useState<ReportSource>("all");
  const [selected, select] = useState<string>();
  const { accounts, initialized, error, fetchAll } = useAccountsStore();
  const waitingForAccounts = !initialized && accounts.length === 0;
  const summary = accountSummary(accounts);
  const showTokens = focus !== "credits";
  const showCredits = focus !== "tokens";
  const [creditDay, setCreditDay] = useState<{ date: string; offset?: number } | undefined>(() => {
    const cached = getCachedCreditStatistics();
    return cached ? { date: scanDateKey(cached), offset: cached.utcOffsetMinutes } : undefined;
  });
  const today = snapshot?.generatedDate ?? creditDay?.date ?? statsDateKey(Date.now());
  const offset = snapshot?.utcOffsetMinutes ?? creditDay?.offset;
  useEffect(() => {
    if (!snapshot && !creditDay) return;
    const tick = () => {
      if (statsDateKey(Date.now(), offset) !== today) setReload(n => n + 1);
    };
    const timer = window.setInterval(tick, 60000);
    window.addEventListener("focus", tick);
    return () => { window.clearInterval(timer); window.removeEventListener("focus", tick); };
  }, [today, offset, snapshot, creditDay]);
  useEffect(() => {
    let live = true;
    const fresh = reload > 0;
    const work: Promise<unknown>[] = [];
    setRefreshing(true);
    if (focus === "all") work.push(fetchAll(fresh));
    if (showTokens) {
      work.push(loadTokens(fresh).then(next => { if (live) setSnapshot(next); })
        .catch(() => { if (live) setSnapshot(previous => previous ?? null); }));
    }
    if (showCredits) {
      work.push(getCreditStatistics(false, fresh).then(stats => {
        if (!live) return;
        setCreditDay({ date: scanDateKey(stats), offset: stats.utcOffsetMinutes });
        setCredits(creditSnapshot(stats, new Date()));
      })
        .catch(() => { if (live) setCredits(previous => previous ?? null); }));
    }
    void Promise.allSettled(work).then(() => { if (live) setRefreshing(false); });
    return () => { live = false; };
  }, [fetchAll, focus, reload, showCredits, showTokens]);

  const trend = useMemo(() => snapshot && activityTrend(snapshot, source, days), [snapshot, source, days]);
  const compact = new Intl.NumberFormat(lang, { notation: "compact", maximumFractionDigits: 2 });
  const number = new Intl.NumberFormat(lang, { maximumFractionDigits: 2 });
  const active = trend?.points.find(p => p.date === selected) ?? trend?.points.at(-1);
  const busy = refreshing || (showTokens && snapshot === undefined) || (showCredits && credits === undefined) || (focus === "all" && waitingForAccounts && !error);
  const balance = (value?: number | null) => <PrivacyText balance>{value == null ? "—" : number.format(value)}</PrivacyText>;
  const title = focus === "tokens" ? "nav.tokenStats" : focus === "credits" ? "nav.creditStats" : "概览";
  return <section className="mx-auto max-w-[1360px] space-y-6 p-4 sm:p-6 xl:p-8">
    <header className="flex flex-wrap items-center justify-between gap-3">
      <div><h1 className="text-2xl font-semibold tracking-tight">{t(title)}</h1>
        <p className="mt-1 text-sm text-muted-foreground">{new Date(today + "T12:00:00").toLocaleDateString(lang, { dateStyle: "full" })}</p>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="outline" disabled={busy} aria-label={t("刷新概览")} title={t("刷新概览")} size="icon" onClick={() => setReload(n => n + 1)}>
          <RefreshCw className={busy ? "motion-safe:animate-spin" : ""} /></Button>
        <Button asChild><Link to="/report"><NotebookPen />{t("生成编程报告")}</Link></Button>
      </div>
    </header>
    {showCredits && <div className={cn("grid gap-3 sm:grid-cols-2", focus === "all" && "min-[56.25rem]:grid-cols-3")}>
      {focus === "all" && <Link to="/accounts" className={cn(panel, "group hover:border-primary/35 sm:col-span-2 min-[56.25rem]:col-span-1")}>
        <div className="flex items-center gap-2.5 text-[13px] font-medium text-muted-foreground"><span className={metricIcon}><UsersRound /></span>{t("nav.accounts")}<ArrowUpRight className="ml-auto size-4 text-muted-foreground/60 group-hover:text-primary" /></div>
        <div className="mt-4 mb-2 font-display text-[32px] leading-none font-semibold tracking-tight">{waitingForAccounts ? "—" : summary.count}</div>
        <p className="text-xs text-muted-foreground">{waitingForAccounts ? t(error ? "账号列表读取失败" : "加载中…") : t("国内版 {a} · 国际版 {b}", { a: summary.domestic, b: summary.international })}</p>
      </Link>}
      <article className={cn(panel, "border-primary/15 bg-primary/[0.035]")}>
        <div className="flex items-center gap-2.5 text-[13px] font-medium text-muted-foreground"><span className={metricIcon}><Coins /></span>{t("积分余额快照")}
          {focus === "all" && <Link className="ml-auto text-primary" aria-label={t("nav.creditStats")} to="/credit-stats"><ArrowUpRight className="size-4" /></Link>}</div>
        <div className="mt-4 mb-2 break-words font-display text-[32px] leading-none font-semibold tracking-tight text-primary tabular-nums">{balance(credits?.remaining)}</div>
        <p className="text-xs text-muted-foreground">{credits === undefined ? t("加载中…") : !credits ? t("积分读取失败") : !credits.oldest ? t("暂无积分快照") :
          t("{n}/{total} 个账号 · 最早 {date}", { n: credits.known, total: credits.accounts, date: new Date(credits.oldest).toLocaleDateString(lang) })}</p>
      </article>
      <article className={panel}>
        <div className="flex items-center gap-2.5 text-[13px] font-medium text-muted-foreground"><span className={metricIcon}><CalendarDays /></span>{t("今日消耗积分")}</div>
        <div className="mt-4 mb-2 break-words font-display text-[32px] leading-none font-semibold tracking-tight tabular-nums">{balance(credits?.usage)}</div>
        <p className="text-xs text-muted-foreground">{t(credits === undefined ? "加载中…" : credits === null ? "积分读取失败" : credits.official ? "官方用量" : "本地观察")}</p>
      </article>
    </div>}
    {showTokens && <article className={panel}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="flex items-center gap-2 text-[15px] font-semibold"><ChartNoAxesColumn className="size-[18px] text-primary" />{t("Token 用量趋势")}</h2>
        <div className="flex flex-wrap items-center gap-2">
          <select aria-label={t("统计来源")} className="h-8 rounded-lg border border-border/80 bg-card px-2 text-xs outline-none focus-visible:ring-2 focus-visible:ring-ring/40" value={source}
            onChange={event => { select(undefined); setSource(event.target.value as ReportSource); }}>
            {Object.entries(REPORT_SOURCES).map(([id, label]) => <option value={id} key={id}>{t(label)}</option>)}
          </select>
          <div className="flex rounded-lg bg-muted p-0.5">{([7, 30] as const).map(n =>
            <Button size="sm" variant="ghost" key={n} aria-pressed={days === n} className="aria-pressed:bg-card aria-pressed:text-primary aria-pressed:shadow-xs" onClick={() => { setDays(n); select(undefined); }}>{t(n === 7 ? "近 7 天" : "近 30 天")}</Button>)}</div>
        </div>
      </div>
      {!trend ? <p className="py-16 text-center text-sm text-muted-foreground" role="status">{t(snapshot === undefined ? "加载中…" : "Token 统计读取失败")}</p> : <>
        <div className="mt-6 mb-5 flex flex-wrap items-end justify-between gap-3">
          <div><strong className="font-display text-3xl font-semibold tabular-nums" title={number.format(trend.total)}>{compact.format(trend.total)}</strong>
            <span className="ml-2 text-sm text-muted-foreground">Tokens</span></div>
          <div className="text-sm tabular-nums text-muted-foreground">{active?.date} · <strong className="text-foreground">{number.format(active?.value ?? 0)}</strong></div>
        </div>
        <div className="overview-chart flex h-48 gap-[1%]" onMouseLeave={() => select(undefined)}>
          {trend.points.map(({ date, value }, index) => {
            const showDate = days === 7 || index % 7 === 0;
            return <button type="button" key={date} className="flex min-w-0 flex-1 flex-col items-center justify-end rounded-md focus-visible:ring-2 focus-visible:ring-ring" aria-label={date + " · " + number.format(value) + " Tokens"}
              onFocus={() => select(date)} onMouseEnter={() => select(date)} onClick={() => select(date)}>
              <span className={cn("relative w-full max-w-12 rounded-t-[5px]", active?.date === date ? "bg-primary" : "bg-primary/25")} style={{ height: Math.max(2, value / Math.max(1, trend.peak.total) * 158) }} />
              <span aria-hidden className="mt-2 h-5 whitespace-nowrap text-[11px] tabular-nums text-muted-foreground">{showDate ? date.slice(5).replace("-", "/") : ""}</span>
            </button>;
          })}
        </div>
        <div className="mt-4 flex flex-wrap items-center gap-x-5 gap-y-2 border-t border-border/70 pt-4 text-xs text-muted-foreground">
          <span>{t("活跃 {days} 天", { days: trend.activeDays })}</span><span>{t("{n} 条记录", { n: number.format(trend.records) })}</span>
          {trend.partial && <span>{t("部分记录无法解析")}</span>}
          {focus === "all" && <Link to="/token-stats" className="ml-auto inline-flex items-center gap-1 font-medium text-primary">{t("nav.tokenStats")}<ArrowUpRight className="size-4" /></Link>}
        </div>
      </>}
    </article>}
    {focus === "all" && <div className="flex flex-wrap items-center justify-between gap-3 text-sm">
      <Link className="inline-flex items-center gap-2 font-medium hover:underline" to="/accounts"><UsersRound className="size-4 text-primary" />
        {!accounts.length ? t("nav.accounts") : t("{n} 个账号需关注 · {m} 个仅桌面切换", { n: summary.attention, m: summary.encrypted })}</Link>
      <Button variant="outline" asChild><Link to="/diagnostics"><Stethoscope />{t("环境诊断")}</Link></Button>
    </div>}
  </section>;
}
