import { getLang, t, useLang } from "@/lib/i18n";
import { creditSelection, type CreditChartPoint } from "@/lib/credit-trend";
import { createCreditStatsLoader, isCreditScanCurrent, officialUsageForScan, type CreditStatsAction } from "@/lib/credit-stats-loader";
import { rangeBounds, scanDateKey, type RangeKey } from "@/lib/stats-range";
import { StatsDateRange, StatsRangePicker } from "@/components/stats-range";
import { StatMetric, StatMetrics } from "@/components/stats-metrics";
import { useCachedCreditStatistics } from "@/lib/use-statistics-cache";
import { useCallback, useEffect, useState, type ComponentProps } from "react";
import { Bar, BarChart, CartesianGrid, Rectangle, XAxis, YAxis } from "recharts";
import {
  CalendarDays,
  CalendarRange,
  Check,
  CircleAlert,
  CircleCheck,
  Loader2,
  Sparkles,
  RefreshCw,
  TrendingDown,
  Users,
  // XCircle, // 最近事件卡片隐藏后未使用
} from "lucide-react";

import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { DemoAction } from "@/components/demo-action";
import { PrivacyRegion, PrivacyText } from "@/components/privacy";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
} from "@/components/ui/card";
import {
  ChartContainer,
  ChartTooltip,
  ChartTooltipContent,
  type ChartConfig,
} from "@/components/ui/chart";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import * as api from "@/lib/api";
import { getStackedSegmentVisualLayout } from "@/lib/stacked-bar-visuals";
import type {
  CreditExpiry,
  CreditOfficialUsage,
  CreditOfficialUsageAccount,
  CreditOfficialUsageModel,
  CreditOfficialUsageRequest,
  CreditResource,
  CreditStatsAccount,
  // CreditStatsEvent, // 最近事件卡片隐藏后未使用
  CreditStatistics,
} from "@/lib/types";
import { useAccountsStore } from "@/stores/accounts";

function formatCredits(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return "—";
  return new Intl.NumberFormat(getLang(), { maximumFractionDigits: 2 }).format(value);
}

function formatDateTime(ts: number | null | undefined): string {
  if (ts === null || ts === undefined) return "—";
  return new Date(ts).toLocaleString(getLang(), {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatDate(ts: number | null | undefined): string {
  if (ts === null || ts === undefined) return "—";
  return new Date(ts).toLocaleDateString(getLang(), {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  });
}

function formatChartDate(date: string): string {
  return date.slice(5).replace("-", "/");
}

function accountLabel(account: { accountName?: string | null; accountId: string }): string {
  return account.accountName || account.accountId;
}

function AccountFilterMenu({
  accounts,
  accountFilter,
  onAccountFilterChange,
  ariaLabel,
  allowAll = true,
}: {
  accounts: { accountId: string; accountName?: string | null }[];
  accountFilter: string | null;
  onAccountFilterChange: (accountId: string | null) => void;
  ariaLabel: string;
  /** false 时隐藏「所有账号」选项，仅允许选择具体账号 */
  allowAll?: boolean;
}) {
  const activeFilterAccount =
    accountFilter && accounts.some((account) => account.accountId === accountFilter)
      ? accounts.find((account) => account.accountId === accountFilter)
      : undefined;
  const effectiveFilter = activeFilterAccount?.accountId ?? null;

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          variant="ghost"
          size="sm"
          className="h-8 max-w-[190px] gap-1.5 px-2.5 text-xs text-muted-foreground hover:text-foreground"
          aria-label={ariaLabel}
        >
          <Users className="size-3.5 shrink-0" />
          <span className="truncate">
            {activeFilterAccount
              ? accountLabel(activeFilterAccount)
              : allowAll
                ? t("所有账号")
                : accounts[0]
                  ? accountLabel(accounts[0])
                  : t("无账号")}
          </span>
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="max-h-80 w-56 overflow-y-auto">
        {allowAll && (
          <>
            <DropdownMenuItem onSelect={() => onAccountFilterChange(null)}>
              <Users className="size-3.5 shrink-0" />
              {t("所有账号")}
              {!effectiveFilter && <Check className="ml-auto size-3.5 shrink-0" />}
            </DropdownMenuItem>
            <DropdownMenuSeparator />
          </>
        )}
        {accounts.map((account) => (
          <DropdownMenuItem key={account.accountId} onSelect={() => onAccountFilterChange(account.accountId)}>
            <span className="min-w-0 flex-1 truncate">{accountLabel(account)}</span>
            {effectiveFilter === account.accountId && <Check className="ml-auto size-3.5 shrink-0" />}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function isOfficialUsageAvailable(officialUsage?: CreditOfficialUsage): boolean {
  return officialUsage?.status === "complete" || officialUsage?.status === "partial";
}

function officialAccountFor(
  officialUsage: CreditOfficialUsage | undefined,
  accountId: string,
): CreditOfficialUsageAccount | undefined {
  return officialUsage?.accounts.find((account) => account.accountId === accountId);
}

/* 最近事件卡片隐藏后 checkinLabel 一并停用。恢复时取消本注释。
function checkinLabel(result: string | null | undefined): string {
  switch (result) {
    case "success":
      return t("签到成功");
    case "already":
      return t("已签到");
    case "error":
      return t("签到失败");
    default:
      return t("暂无记录");
  }
}
*/

/* 仅账号积分明细表使用，表隐藏期间一并注释。
function checkinBadgeVariant(
  result: string | null | undefined,
): "success" | "warning" | "destructive" | "outline" {
  switch (result) {
    case "success":
    case "already":
      return "success";
    case "error":
      return "destructive";
    default:
      return "outline";
  }
}
*/

function resourceName(resource: CreditResource): string {
  return resource.packageName || resource.packageCode || t("未命名资源包");
}

/** 模型趋势共享数据色板；颜色由浅色/深色主题 token 提供。 */
const MODEL_COLORS = [
  "var(--data-series-emerald)",
  "var(--data-series-teal)",
  "var(--data-series-violet)",
  "var(--data-series-amber)",
  "var(--data-series-rose)",
  "var(--data-series-indigo)",
  "var(--data-series-sky)",
  "var(--data-series-lime)",
];

function modelLabel(model: string) {
  return model === "—" ? t("未知模型") : model;
}

type CreditBarShapeProps = ComponentProps<typeof Rectangle> & {
  segmentKey: string;
  seriesKeys: string[];
  payload?: CreditChartPoint;
  value?: number | [number, number];
};

function CreditBarShape({
  segmentKey,
  seriesKeys,
  payload,
  x = 0,
  y = 0,
  width = 0,
  height = 0,
  value,
  fill,
  stroke,
  strokeWidth,
  ...rest
}: CreditBarShapeProps) {
  if (width <= 0 || height <= 0) return null;
  const segmentIndex = seriesKeys.indexOf(segmentKey);
  const stackStart = Array.isArray(value) ? Number(value[0]) : 0;
  const layout = payload
    ? getStackedSegmentVisualLayout({
        values: seriesKeys.map((key) => Number(payload[key] ?? 0)),
        segmentIndex,
        segmentHeight: height,
        segmentY: y,
        stackStart,
      })
    : null;
  return (
    <Rectangle
      {...rest}
      x={x}
      y={layout?.y ?? y}
      width={width}
      height={layout?.height ?? height}
      fill={fill}
      radius={layout?.isTop ? [6, 6, 0, 0] : 0}
      stroke={stroke ?? "var(--background)"}
      strokeWidth={strokeWidth ?? 2}
    />
  );
}

/** 趋势和模型分类各自保存筛选条件，共用相同的日期与账号口径。 */
function useCreditFilter(source: CreditStatistics | CreditOfficialUsage) {
  const [accountId, setAccountId] = useState<string | null>(null);
  const [range, setRange] = useState<RangeKey>("30d");
  const day = "generatedAt" in source ? scanDateKey(source) : source.rangeEnd;
  const bounds = rangeBounds(range, new Date(day + "T12:00:00"));
  const selection = creditSelection(source, accountId, bounds);
  const accountProps = {
    accounts: source.accounts,
    accountFilter: selection.account?.accountId ?? null,
    onAccountFilterChange: setAccountId,
  };
  return { ...selection, bounds, accountProps, rangeProps: { value: range, onChange: setRange } };
}

function TrendChart({
  stats,
  officialUsage,
}: {
  stats: CreditStatistics;
  officialUsage?: CreditOfficialUsage;
}) {
  const official = isOfficialUsageAvailable(officialUsage) ? officialUsage : undefined;
  const { accountProps, rangeProps, bounds, unavailable, series, points, total } = useCreditFilter(official ?? stats);
  const hasDataSource = Boolean(official || stats.coverageStartAt);
  const seriesKeys = series.map(({ key }) => key);
  const chartConfig: ChartConfig = {};
  const labels: Record<string, string> = {
    total: t("总消耗"),
    other: t("其他"),
    unassigned: t("未分配"),
  };
  series.forEach(({ key, model }, index) => {
    chartConfig[key] = {
      label: model !== undefined ? modelLabel(model) : labels[key],
      color: MODEL_COLORS[index % MODEL_COLORS.length],
    };
  });

  return (
    <section className="min-w-0 space-y-2.5" aria-labelledby="trend-chart-title">
      <div className="flex flex-wrap items-center justify-between gap-2 px-1">
        <h2 id="trend-chart-title" className="text-[13px] font-medium leading-5">
          {official ? t("官方积分消耗") : t("本地观察积分消耗")}
        </h2>
        <StatsDateRange bounds={bounds} />
      </div>
      <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
        <CardHeader className="gap-2 px-4 pt-3 pb-0 sm:px-5">
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
            <AccountFilterMenu {...accountProps} ariaLabel={t("按账号筛选趋势")} />
            <StatsRangePicker {...rangeProps} label={t("趋势范围")} />
          </div>
          {!official && (
            <CardDescription className="text-xs">
              {t("只统计连续快照中余额下降的正差值；官方用量暂不可用时保留此口径。")}
            </CardDescription>
          )}
        </CardHeader>
        <CardContent className="min-w-0 px-4 pt-3 pb-4 sm:px-5">
        {!hasDataSource ? (
          <div className="rounded-lg border border-dashed px-4 py-10 text-center text-sm text-muted-foreground">
            {t("尚无积分快照。首次成功采集后，统计会从该时刻开始累计。")}
          </div>
        ) : points.length === 0 ? (
          <div className="rounded-lg border border-dashed px-4 py-10 text-center text-sm text-muted-foreground">
            {unavailable ? t("该账号官方用量暂不可用。") : t("当前口径暂无可展示的观察数据。")}
          </div>
        ) : (
          <>
            <ChartContainer config={chartConfig} className="h-56 w-full short-window:h-44">
              <BarChart data={points} margin={{ top: 8, right: 8, left: 0, bottom: 0 }}>
                <CartesianGrid vertical={false} strokeDasharray="3 3" />
                <XAxis
                  dataKey="date"
                  tickLine={false}
                  axisLine={false}
                  tickMargin={8}
                  tickFormatter={(value) => formatChartDate(String(value))}
                />
                <YAxis tickLine={false} axisLine={false} width={42} tickFormatter={(value) => formatCredits(value)} />
                <ChartTooltip
                  cursor={{ fill: "var(--muted)", opacity: 0.4 }}
                  content={
                    <ChartTooltipContent
                      labelFormatter={(_, payload) => {
                        const item = Array.isArray(payload) ? payload[0] : payload;
                        return t("{p0} 消耗 {p1} 积分", {
                          p0: item?.payload?.date,
                          p1: formatCredits(item?.payload?.total),
                        });
                      }}
                    />
                  }
                />
                {seriesKeys.map((key) => (
                  <Bar
                    key={key}
                    dataKey={key}
                    stackId="usage"
                    fill={`var(--color-${key})`}
                    stroke="var(--background)"
                    strokeWidth={2}
                    maxBarSize={28}
                    shape={<CreditBarShape segmentKey={key} seriesKeys={seriesKeys} />}
                    isAnimationActive={false}
                  />
                ))}
              </BarChart>
            </ChartContainer>
            {seriesKeys[0] !== "total" && (
              <div className="mt-3 flex flex-wrap items-center justify-center gap-x-4 gap-y-1.5 text-xs text-muted-foreground">
                {seriesKeys.map((key) => (
                  <span key={key} className="inline-flex min-w-0 items-center gap-1.5">
                    <span className="h-2 w-2 shrink-0 rounded-[2px]" style={{ backgroundColor: chartConfig[key].color }} aria-hidden="true" />
                    <span className="truncate">{chartConfig[key].label}</span>
                  </span>
                ))}
              </div>
            )}
            <div className="mt-3 flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
              <span className="font-medium text-foreground tabular-nums">
                {total > 0
                  ? t("合计 {p0} 积分", { p0: formatCredits(total) })
                  : official
                    ? t("官方已返回明细，当前范围暂无积分消耗")
                    : t("已采集快照，暂未观察到余额下降")}
              </span>
              <span>{official ? t("数据更新于 {p0}", { p0: formatDateTime(official.collectedAt ?? stats.generatedAt) }) : t("数据覆盖至 {p0}", { p0: formatDate(stats.generatedAt) })}</span>
            </div>
            <p className="sr-only">
              {points.map((point) => t("{p0} 消耗 {p1} 积分", { p0: point.date, p1: formatCredits(point.total) })).join(" · ")}
            </p>
          </>
        )}
        </CardContent>
      </Card>
    </section>
  );
}

/* 与下方「积分明细」重复，先隐藏。恢复时取消本注释，并恢复页面中的 <AccountTable />。
function AccountTable({
  stats,
  officialUsage,
  selectedId,
  onSelect,
}: {
  stats: CreditStatistics;
  officialUsage?: CreditOfficialUsage;
  selectedId: string | null;
  onSelect: (id: string) => void;
}) {
  const official = isOfficialUsageAvailable(officialUsage) ? officialUsage : undefined;

  return (
    <section className="min-w-0 space-y-2.5" aria-labelledby="account-table-title">
      <div className="px-1">
        <h2 id="account-table-title" className="text-[13px] font-medium leading-5">{t("账号积分明细")}</h2>
      </div>
      <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
        <CardHeader className="border-b px-4 py-3 sm:px-5">
          <CardDescription className="text-xs">
            {t("账号 ID 是统计关联键，名称只用于展示；官方用量优先，点击一行查看积分明细和事件。")}
          </CardDescription>
        </CardHeader>
        {stats.accounts.length === 0 ? (
        <div className="px-4 py-10 text-center text-sm text-muted-foreground">{t("暂无账号统计。")}</div>
      ) : (
        <div className="min-w-0 overflow-x-auto">
          <table className="w-full min-w-[760px] text-left text-xs">
            <thead className="bg-muted/45 text-muted-foreground">
              <tr>
                <th className="px-4 py-3 font-medium sm:px-5">{t("账号")}</th>
                <th className="px-3 py-3 text-right font-medium">{t("当前剩余")}</th>
                <th className="px-3 py-3 text-right font-medium">{t("今日消耗")}</th>
                <th className="px-3 py-3 text-right font-medium">{t("近 7 天")}</th>
                <th className="px-3 py-3 text-right font-medium">{t("本月")}</th>
                <th className="px-4 py-3 text-right font-medium sm:px-5">{t("今日签到")}</th>
              </tr>
            </thead>
            <tbody>
              {stats.accounts.map((account) => {
                const selected = account.accountId === selectedId;
                const officialAccount = officialAccountFor(official, account.accountId);
                const usageToday = official ? officialAccount?.usageToday : account.usageToday;
                const usage7Days = official ? officialAccount?.usage7Days : account.usage7Days;
                const usageThisMonth = official ? officialAccount?.usageThisMonth : account.usageThisMonth;
                return (
                  <tr
                    key={account.accountId}
                    className={`border-t border-border/60 transition-colors ${selected ? "bg-primary/[0.06]" : "hover:bg-muted/35"}`}
                  >
                    <td className="max-w-[240px] px-4 py-3 sm:px-5">
                      <button
                        type="button"
                        className="min-w-0 max-w-full text-left outline-none focus-visible:rounded-md focus-visible:ring-2 focus-visible:ring-ring"
                        onClick={() => onSelect(account.accountId)}
                      >
                        <span className="flex min-w-0 items-center gap-2">
                          <span className="min-w-0 truncate font-medium">{accountLabel(account)}</span>
                          {!account.isCurrent && (
                            <Badge variant="outline" className="shrink-0 px-1.5 py-0 text-[10px]">
                              {t("历史")}
                            </Badge>
                          )}
                          {official && account.isCurrent && (
                            <Badge
                              variant={officialAccount?.ok ? "success" : "warning"}
                              className="shrink-0 px-1.5 py-0 text-[10px]"
                            >
                              {officialAccount?.ok ? t("官方") : t("不可用")}
                            </Badge>
                          )}
                        </span>
                        <span className="mt-0.5 block truncate text-[11px] text-muted-foreground">
                          {account.accountId}
                        </span>
                      </button>
                    </td>
                    <td className="px-3 py-3 text-right font-medium">
                      {formatCredits(account.currentRemaining)}
                    </td>
                    <td className="px-3 py-3 text-right">{formatCredits(usageToday)}</td>
                    <td className="px-3 py-3 text-right">{formatCredits(usage7Days)}</td>
                    <td className="px-3 py-3 text-right">{formatCredits(usageThisMonth)}</td>
                    <td className="px-4 py-3 text-right sm:px-5">
                      <Badge variant={checkinBadgeVariant(account.checkinStatusToday)}>
                        {checkinLabel(account.checkinStatusToday)}
                      </Badge>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      </Card>
    </section>
  );
}
*/

function ResourceBreakdown({ credit, loading }: { credit?: CreditExpiry; loading?: boolean }) {
  if (loading) {
    return (
      <div className="flex items-center gap-2 px-4 py-8 text-sm text-muted-foreground sm:px-5">
        <Loader2 className="size-4 animate-spin" />
        {t("正在加载资源包…")}
      </div>
    );
  }
  if (!credit) {
    return <div className="px-4 py-8 text-center text-sm text-muted-foreground sm:px-5">{t("尚未采集当前资源包。")}</div>;
  }
  if (!credit.ok) {
    return (
      <div className="flex items-start gap-2 px-4 py-8 text-sm text-destructive sm:px-5">
        <CircleAlert className="mt-0.5 size-4 shrink-0" />
        <span>{credit.error || t("积分资源查询失败")}</span>
      </div>
    );
  }
  const resources = credit.resources ?? [];
  if (resources.length === 0) {
    return <div className="px-4 py-8 text-center text-sm text-muted-foreground sm:px-5">{t("当前没有可展示的资源包。")}</div>;
  }

  return (
    <div className="divide-y divide-border/60">
      {resources.map((resource, index) => {
        const ratio = resource.total > 0 ? Math.min(100, Math.max(0, (resource.remaining / resource.total) * 100)) : 0;
        return (
          <div key={`${resource.packageCode || resource.packageName || "resource"}-${index}`} className="min-w-0 px-4 py-1.5 sm:px-5">
            <div className="flex min-w-0 items-center justify-between gap-2">
              <div className="min-w-0 truncate text-[13px] font-medium">{resourceName(resource)}</div>
              <div className="flex shrink-0 items-center gap-2.5">
                <span className="text-[11px] text-muted-foreground">
                  {resource.expired ? t("已到期") : resource.expiringSoon ? t("7 天内到期") : t("到期 {p0}", { p0: (formatDate(resource.expireAt)) })}
                  {resource.used > 0 ? t(" · 已用 {p0}", { p0: (formatCredits(resource.used)) }) : ""}
                </span>
                <span className="text-xs font-medium">{formatCredits(resource.remaining)} / {formatCredits(resource.total)}</span>
              </div>
            </div>
            <div className="mt-1 h-1 overflow-hidden rounded-full bg-muted" aria-hidden="true">
              <div className="h-full rounded-full bg-primary/75" style={{ width: `${ratio}%` }} />
            </div>
          </div>
        );
      })}
    </div>
  );
}

function ModelBreakdownRows({ models, totalCredit, totalRequests }: {
  models: CreditOfficialUsageModel[];
  totalCredit: number;
  totalRequests: number;
}) {

  return (
    <div className="space-y-3">
      {models.slice(0, 8).map((model) => {
        const ratio = totalCredit > 0 ? model.credit / totalCredit : totalRequests > 0 ? model.requestCount / totalRequests : 0;
        const percent = ratio * 100;
        const label = modelLabel(model.model);
        return (
          <div key={model.model} className="min-w-0">
            <div className="flex min-w-0 flex-wrap items-center justify-between gap-x-3 gap-y-1 text-xs">
              <span className="min-w-0 truncate font-medium" title={label}>
                {label}
              </span>
              <span className="text-muted-foreground tabular-nums">
                {t("{p0} 积分 · {p1} 次请求", { p0: formatCredits(model.credit), p1: formatCredits(model.requestCount) })}
                <span className="ml-1.5 font-medium text-foreground">
                  {percent > 0 && percent < 0.05 ? "<0.1%" : `${percent.toFixed(1)}%`}
                </span>
              </span>
            </div>
            <div className="mt-1.5 h-1.5 overflow-hidden rounded-full bg-muted" aria-hidden="true">
              <div className="h-full rounded-full bg-primary/75" style={{ width: `${Math.min(100, Math.max(0, ratio * 100))}%` }} />
            </div>
          </div>
        );
      })}
    </div>
  );
}

function ModelBreakdown({
  officialUsage,
}: {
  officialUsage: CreditOfficialUsage;
}) {
  const { accountProps, rangeProps, bounds, unavailable, models, total, unassigned } = useCreditFilter(officialUsage);
  const totalRequests = models.reduce((sum, model) => sum + model.requestCount, 0);

  return (
    <section className="min-w-0 space-y-2.5" aria-labelledby="model-breakdown-title">
      <div className="flex flex-wrap items-center justify-between gap-2 px-1">
        <h2 id="model-breakdown-title" className="flex items-center gap-2 text-[13px] font-medium leading-5">
          {t("按模型分类")}
          {models.length > 0 && <Badge variant="outline">{t("{p0} 个模型", { p0: models.length })}</Badge>}
        </h2>
        <StatsDateRange bounds={bounds} />
      </div>
      <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
        <CardHeader className="gap-0 px-4 pt-3 pb-0 sm:px-5">
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
            <AccountFilterMenu {...accountProps} ariaLabel={t("按账号筛选模型分类")} />
            <StatsRangePicker {...rangeProps} label={t("模型分类时间范围")} />
          </div>
        </CardHeader>
        <CardContent className="px-4 pt-3 pb-4 sm:px-5">
          {(models.length > 0 || total > 0) && (
            <div className="mb-4 flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground tabular-nums">
              <span>{unassigned > 0
                ? t("未分配 {p0} 积分（缺少模型明细）", { p0: formatCredits(unassigned) })
                : t("共 {p0} 次请求", { p0: formatCredits(totalRequests) })}</span>
              <span className="font-medium text-foreground">{t("合计 {p0} 积分", { p0: formatCredits(total) })}</span>
            </div>
          )}
          {models.length === 0 ? (
            <p className="py-5 text-center text-sm text-muted-foreground">
              {unavailable ? t("该账号官方用量暂不可用。") : t("官方暂无可用的模型消耗明细。")}
            </p>
          ) : (
            <ModelBreakdownRows models={models} totalCredit={total} totalRequests={totalRequests} />
          )}
          {models.length > 8 && <p className="mt-3 text-[11px] text-muted-foreground">{t("已展示消耗最高的 8 个模型，其余模型仍计入上方合计。")}</p>}
        </CardContent>
      </Card>
    </section>
  );
}

function OfficialRequestRow({
  request,
  showAccount,
}: {
  request: CreditOfficialUsageRequest;
  showAccount: boolean;
}) {
  return (
    <tr className="border-t border-border/60 align-top">
      <td className="whitespace-nowrap px-3 py-3 text-muted-foreground">{request.requestTime}</td>
      {showAccount && (
        <td className="max-w-[140px] truncate px-3 py-3" title={request.accountName}>
          {request.accountName}
        </td>
      )}
      <td className="whitespace-nowrap px-3 py-3 text-right font-medium text-primary">
        {formatCredits(request.credit)}
      </td>
      <td className="max-w-[180px] truncate px-3 py-3" title={request.model}>
        {request.model}
      </td>
      <td className="max-w-[120px] truncate px-3 py-3 text-muted-foreground" title={request.client}>
        {request.client}
      </td>
      <td className="max-w-[170px] truncate px-3 py-3 font-mono text-[10px] text-muted-foreground" title={request.requestId}>
        {request.requestId}
      </td>
    </tr>
  );
}

function OfficialUsageBreakdown({
  officialUsage,
  accountId,
}: {
  officialUsage?: CreditOfficialUsage;
  accountId: string | null;
}) {
  const officialAvailable = isOfficialUsageAvailable(officialUsage);
  const account = accountId ? officialAccountFor(officialUsage, accountId) : undefined;

  if (!officialAvailable || !officialUsage) {
    return (
      <div className="flex items-start gap-2 px-4 py-8 text-sm text-muted-foreground sm:px-5">
        <CircleAlert className="mt-0.5 size-4 shrink-0" />
        <span>{t("官方请求用量暂不可用；总览已回退到本地观察数据，请稍后刷新重试。")}</span>
      </div>
    );
  }

  if (accountId && !account) {
    return <div className="px-4 py-8 text-center text-sm text-muted-foreground sm:px-5">{t("该账号暂无官方用量记录。")}</div>;
  }

  if (account && !account.ok) {
    return (
      <div className="flex items-start gap-2 px-4 py-8 text-sm text-destructive sm:px-5">
        <CircleAlert className="mt-0.5 size-4 shrink-0" />
        <span>{account.error || t("该账号的官方请求用量查询失败")}</span>
      </div>
    );
  }

  const requests = account
    ? officialUsage.requests.filter((request) => request.accountId === account.accountId)
    : officialUsage.requests;
  const totalRequests = account
    ? (account.reportedTotal ?? account.requestCount)
    : officialUsage.accounts.reduce((sum, item) => sum + (item.reportedTotal ?? item.requestCount), 0);
  const detailTruncated = account
    ? account.detailTruncated
    : officialUsage.accounts.some((item) => item.detailTruncated);
  const showAccount = !account;

  return (
    <div className="min-w-0">
      {detailTruncated && (
        <div className="flex items-start gap-2 border-b bg-amber-500/[0.06] px-4 py-2.5 text-xs text-amber-800 sm:px-5">
          <CircleAlert className="mt-0.5 size-3.5 shrink-0" />
          <span>
            {t("每个账号仅展示最近 {p0} 条请求明细，合计包含全部 {p1} 次请求。", {
              p0: formatCredits(officialUsage.detailLimitPerAccount),
              p1: formatCredits(totalRequests),
            })}
          </span>
        </div>
      )}
      {requests.length === 0 ? (
        <div className="px-4 py-8 text-center text-sm text-muted-foreground sm:px-5">
          {totalRequests > 0 ? t("官方返回了请求总数，但明细未通过格式校验。") : t("官方暂无请求用量。")}
        </div>
      ) : (
        <div className="min-w-0 overflow-x-auto">
          <table className="w-full min-w-[700px] text-left text-[11px]">
            <thead className="sticky top-0 bg-muted/95 text-muted-foreground">
              <tr>
                <th className="px-3 py-2.5 font-medium">{t("请求时间")}</th>
                {showAccount && <th className="px-3 py-2.5 font-medium">{t("账号")}</th>}
                <th className="px-3 py-2.5 text-right font-medium">{t("消耗")}</th>
                <th className="px-3 py-2.5 font-medium">{t("模型")}</th>
                <th className="px-3 py-2.5 font-medium">{t("客户端")}</th>
                <th className="px-3 py-2.5 font-medium">{t("请求 ID")}</th>
              </tr>
            </thead>
            <tbody>
              {requests.map((request) => (
                <OfficialRequestRow
                  key={`${request.requestId}-${request.requestTime}`}
                  request={request}
                  showAccount={showAccount}
                />
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

/* 最近事件卡片已隐藏，EventRow 一并停用。恢复时取消本注释。
function EventRow({ event }: { event: CreditStatsEvent }) {
  if (event.kind === "usage") {
    return (
      <div className="flex min-w-0 items-start gap-3 border-b border-border/60 py-3 last:border-b-0">
        <span className="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-full bg-primary/10 text-primary">
          <TrendingDown className="size-3.5" />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 text-xs">
            <span className="font-medium">{t("观察到积分消耗")}</span>
            <span className="font-medium text-primary">-{formatCredits(event.amount)}</span>
          </div>
          <div className="mt-1 truncate text-[11px] text-muted-foreground">
            {event.accountName} · {formatDateTime(event.ts)}
          </div>
        </div>
      </div>
    );
  }

  const isError = event.result === "error";
  const isAlready = event.result === "already";
  return (
    <div className="flex min-w-0 items-start gap-3 border-b border-border/60 py-3 last:border-b-0">
      <span
        className={`mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-full ${
          isError ? "bg-destructive/10 text-destructive" : isAlready ? "bg-amber-500/10 text-amber-700" : "bg-emerald-500/10 text-emerald-700"
        }`}
      >
        {isError ? <XCircle className="size-3.5" /> : <CircleCheck className="size-3.5" />}
      </span>
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 text-xs">
          <span className="font-medium">{checkinLabel(event.result)}</span>
          <span className="text-muted-foreground">{formatDateTime(event.ts)}</span>
        </div>
        <div className="mt-1 truncate text-[11px] text-muted-foreground">
          {event.accountName}{event.error ? ` · ${event.error}` : ""}
        </div>
      </div>
    </div>
  );
}
*/

function ResourcesByAccount({
  accounts,
  creditMap,
  creditLoadingMap,
}: {
  accounts: CreditStatsAccount[];
  creditMap: Record<string, CreditExpiry>;
  creditLoadingMap: Record<string, boolean>;
}) {
  if (accounts.length === 0) {
    return <div className="px-4 py-8 text-center text-sm text-muted-foreground sm:px-5">{t("暂无账号统计。")}</div>;
  }
  if (accounts.length === 1) {
    const account = accounts[0];
    return <ResourceBreakdown credit={creditMap[account.accountId]} loading={creditLoadingMap[account.accountId]} />;
  }
  return (
    <div className="divide-y divide-border/60">
      {accounts.map((account) => (
        <div key={account.accountId} className="min-w-0">
          <div className="px-4 py-2.5 text-xs font-medium sm:px-5">{accountLabel(account)}</div>
          <ResourceBreakdown credit={creditMap[account.accountId]} loading={creditLoadingMap[account.accountId]} />
        </div>
      ))}
    </div>
  );
}

function SelectedAccountDetails({
  stats,
  officialUsage,
  creditMap,
  creditLoadingMap,
}: {
  stats: CreditStatistics;
  officialUsage?: CreditOfficialUsage;
  creditMap: Record<string, CreditExpiry>;
  creditLoadingMap: Record<string, boolean>;
}) {
  const [detailTab, setDetailTab] = useState<"credits" | "requests">("credits");
  const official = isOfficialUsageAvailable(officialUsage) ? officialUsage : undefined;
  const filterAccounts = official ? official.accounts : stats.accounts;
  /** 本卡片仅允许选择单个账号，默认第一个账号 */
  const [accountFilter, setAccountFilter] = useState<string | null>(
    () => filterAccounts[0]?.accountId ?? null,
  );
  const activeFilterAccount =
    accountFilter && filterAccounts.some((account) => account.accountId === accountFilter)
      ? filterAccounts.find((account) => account.accountId === accountFilter)
      : undefined;
  // 筛选失效（如账号列表刷新变化）时回退到第一个账号
  const effectiveFilter = activeFilterAccount?.accountId ?? filterAccounts[0]?.accountId ?? null;
  const visibleAccounts = effectiveFilter
    ? stats.accounts.filter((account) => account.accountId === effectiveFilter)
    : stats.accounts;
  // 最近事件卡片已隐藏，events 不再使用。恢复时取消本注释。
  // const events = (effectiveFilter
  //   ? stats.events.filter((event) => event.accountId === effectiveFilter)
  //   : stats.events
  // ).slice(0, 50);
  const latestSnapshotAt = visibleAccounts.reduce<number | null>((latest, account) => {
    if (account.lastSnapshotAt == null) return latest;
    if (latest == null || account.lastSnapshotAt > latest) return account.lastSnapshotAt;
    return latest;
  }, null);

  useEffect(() => {
    setDetailTab("credits");
  }, [effectiveFilter]);

  return (
    <div className="flex min-w-0 flex-col gap-12">
      <section className="min-w-0 space-y-2.5" aria-labelledby="credit-detail-title">
        <div className="px-1">
          <h2 id="credit-detail-title" className="text-[13px] font-medium leading-5">{t("积分明细")}</h2>
        </div>
        <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
          <CardHeader className="gap-0 border-b px-4 pt-3 pb-3 sm:px-5">
            <div className="flex min-w-0 flex-wrap items-center justify-between gap-3">
              <CardDescription className="min-w-0 truncate text-xs">
                {latestSnapshotAt ? t("最近采集 {p0}", { p0: (formatDateTime(latestSnapshotAt)) }) : t("暂无账号资源包。")}
              </CardDescription>
              <AccountFilterMenu
                accounts={filterAccounts}
                accountFilter={effectiveFilter}
                onAccountFilterChange={setAccountFilter}
                ariaLabel={t("按账号筛选积分明细")}
                allowAll={false}
              />
            </div>
            <div className="mt-3 flex max-w-full gap-1 rounded-lg bg-muted p-1" role="tablist" aria-label={t("积分详情类型")}>
              {(
                [
                  ["credits", t("积分明细")],
                  ["requests", t("请求用量")],
                ] as const
              ).map(([value, label]) => (
                <button
                  key={value}
                  type="button"
                  role="tab"
                  aria-selected={detailTab === value}
                  className={`min-w-0 flex-1 rounded-md px-2.5 py-1.5 text-xs transition-colors ${
                    detailTab === value
                      ? "bg-background font-medium text-foreground shadow-sm"
                      : "text-muted-foreground hover:text-foreground"
                  }`}
                  onClick={() => setDetailTab(value)}
                >
                  {label}
                </button>
              ))}
            </div>
          </CardHeader>
          {detailTab === "credits" ? (
            <div className="min-w-0">
              <ResourcesByAccount accounts={visibleAccounts} creditMap={creditMap} creditLoadingMap={creditLoadingMap} />
            </div>
          ) : (
            <OfficialUsageBreakdown officialUsage={officialUsage} accountId={effectiveFilter} />
          )}
        </Card>
      </section>
      {/* 最近事件卡片已隐藏。恢复时取消本注释。
      <section className="min-w-0 space-y-2.5" aria-labelledby="account-events-title">
        <div className="px-1">
          <h2 id="account-events-title" className="text-[13px] font-medium leading-5">{t("最近事件")}</h2>
        </div>
        <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
          <CardHeader className="border-b px-4 py-3 sm:px-5">
            <CardDescription className="text-xs">{t("签到单独记录，不会计入官方请求用量。")}</CardDescription>
          </CardHeader>
          <CardContent className="max-h-[340px] min-w-0 overflow-y-auto px-4 py-1 sm:px-5">
            {events.length === 0 ? (
              <div className="py-8 text-center text-sm text-muted-foreground">
                {effectiveFilter ? t("该账号暂无最近事件。") : t("暂无最近事件。")}
              </div>
            ) : (
              events.map((event, index) => <EventRow key={`${event.kind}-${event.ts}-${index}`} event={event} />)
            )}
          </CardContent>
        </Card>
      </section>
      */}
    </div>
  );
}

/* 积分明细默认展示全部账号后不再单独使用。
function UnselectedRecentEvents({ events }: { events: CreditStatsEvent[] }) {
  return (
    <section className="min-w-0 space-y-2.5" aria-labelledby="all-events-title">
      <div className="px-1">
        <h2 id="all-events-title" className="text-[13px] font-medium leading-5">{t("最近事件")}</h2>
      </div>
      <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
        <CardHeader className="border-b px-4 py-3 sm:px-5">
          <CardDescription className="text-xs">{t("签到与积分观察分开记录，签到不会计入消耗。")}</CardDescription>
        </CardHeader>
        <CardContent className="max-h-[340px] min-w-0 overflow-y-auto px-4 py-1 sm:px-5">
          {events.slice(0, 50).map((event, index) => (
            <EventRow key={`${event.kind}-${event.ts}-${index}`} event={event} />
          ))}
        </CardContent>
      </Card>
    </section>
  );
}
*/

/** 打开页面时复用 30 分钟内的统计。演示模式不触发自动刷新。 */
const statistics = createCreditStatsLoader(async (refresh) => {
  // Local statistics do not depend on client discovery or per-account requests.
  if (!refresh) return api.getCreditStatistics(false, true);
  await useAccountsStore.getState().fetchAll(true);
  const { error, accounts, refreshCredits } = useAccountsStore.getState();
  if (error) throw new Error(error);
  if (refresh && accounts.length > 0) {
    await refreshCredits(accounts.map((account) => account.id));
  }
  return api.getCreditStatistics(refresh, true);
}, api.isDemoMode() ? Infinity : 30 * 60 * 1000);

export default function CreditStatsPage() {
  useLang();
  const { accounts, creditMap, creditLoadingMap, fetchAll } = useAccountsStore();
  const cachedStats = useCachedCreditStatistics();
  const [loadedStats, setStats] = useState(() => api.getCachedCreditStatistics() ?? statistics.current);
  const stats = cachedStats ?? loadedStats;
  const [loading, setLoading] = useState(() => !statistics.current && !api.getCachedCreditStatistics());
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async (action: CreditStatsAction) => {
    setLoading(true);
    setError(null);
    try {
      setStats(await statistics.load(action));
    } catch (cause) {
      setError(api.asError(cause));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void fetchAll();
    void load("open");
  }, [load, fetchAll]);

  useEffect(() => {
    if (!stats || loading) return;
    const checkDay = () => {
      if (isCreditScanCurrent(stats)) return;
      setStats(null);
      void load("open");
    };
    const timer = window.setInterval(checkDay, 60_000);
    window.addEventListener("focus", checkDay);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("focus", checkDay);
    };
  }, [stats, loading, load]);

  const officialUsage = stats ? officialUsageForScan(stats) : undefined;
  const official = isOfficialUsageAvailable(officialUsage) ? officialUsage : undefined;

  return (
    <div className="mx-auto w-full max-w-[1180px] min-w-0 px-4 py-6 sm:px-8 sm:py-9 short-window:px-5 short-window:py-4">
      <header className="mb-10 flex min-w-0 flex-wrap items-start justify-between gap-4 sm:mb-12 short-window:mb-4 short-window:items-center short-window:gap-2">
        <div className="min-w-0 short-window:flex short-window:flex-wrap short-window:items-baseline short-window:gap-x-3">
          <h1 className="text-[28px] font-semibold tracking-tight short-window:text-[22px]">{t("积分统计")}</h1>
          <p className="mt-2 max-w-2xl text-sm leading-6 text-muted-foreground short-window:mt-0 short-window:text-xs">
            {t("数据更新于 {p0}", { p0: stats ? formatDateTime(official?.collectedAt ?? stats.generatedAt) : "—" })}
          </p>
        </div>
        <DemoAction>
          <Button
            className="shrink-0"
            variant="outline"
            size="sm"
            onClick={() => void load("refresh")}
            disabled={loading}
          >
            {loading ? <Loader2 className="animate-spin" /> : <RefreshCw />}
            {t("刷新统计")}
          </Button>
        </DemoAction>
      </header>

      {error && (
        <Alert variant="destructive" className="mb-5">
          <CircleAlert />
          <AlertTitle>{t("统计加载失败")}</AlertTitle>
          <AlertDescription className="flex flex-wrap items-center gap-3">
            <PrivacyText>{error}</PrivacyText>
            <Button size="sm" variant="outline" onClick={() => void load("retry")} disabled={loading}>
              {t("重试")}
            </Button>
          </AlertDescription>
        </Alert>
      )}

      {stats && !stats.officialUsage && <Alert className="mb-5">
        <CircleAlert />
        <AlertTitle>{t("官方用量尚未同步")}</AlertTitle>
        <AlertDescription>{t("当前显示本地观察数据。点击“刷新统计”可同步官方用量。")}</AlertDescription>
      </Alert>}

      {loading && !stats ? (
        <div className="flex items-center gap-2 py-20 text-sm text-muted-foreground">
          <Loader2 className="animate-spin" />
          {t("正在采集账号积分并加载统计…")}
        </div>
      ) : stats ? (
        <div className="min-w-0 space-y-12 short-window:space-y-5">
          {accounts.length === 0 && (
            <Alert>
              <CircleAlert />
              <AlertTitle>{t("暂无当前账号")}</AlertTitle>
              <AlertDescription>{t("请先在账号管理中导入或登录账号。")}</AlertDescription>
            </Alert>
          )}

          {stats.officialUsage && !officialUsage && (
            <Alert variant="warning">
              <CircleAlert />
              <AlertTitle>{t("官方用量截至 {p0}", { p0: stats.officialUsage.rangeEnd })}</AlertTitle>
              <AlertDescription>{t("当前显示本地观察数据。点击“刷新统计”可同步最新官方用量。")}</AlertDescription>
            </Alert>
          )}

          {officialUsage && officialUsage.status !== "complete" && (
            <Alert variant="warning">
              <CircleAlert />
              <AlertTitle>
                {officialUsage.status === "partial" ? t("部分账号官方用量未同步") : t("官方用量暂不可用")}
              </AlertTitle>
              <AlertDescription>
                {officialUsage.status === "partial"
                  ? t("已同步 {p0}/{p1} 个当前账号；失败账号的官方数值显示为“—”。", { p0: (officialUsage.accounts.filter((account) => account.ok).length), p1: (officialUsage.accounts.length) })
                  : t("今日、近 7 天和本月消耗将使用本地观察口径；官方接口恢复后刷新即可重新同步。")}
                {officialUsage.errors.length > 0 && (
                  <span className="text-xs text-amber-900/75">
                    <PrivacyText>{officialUsage.errors.map((item) => `${item.accountName}: ${item.error}`).join("；")}</PrivacyText>
                  </span>
                )}
              </AlertDescription>
            </Alert>
          )}

          <Card className="min-w-0 gap-0 overflow-hidden rounded-2xl bg-card/70 py-0 shadow-none" aria-label={t("积分总览")}>
            <StatMetrics>
              <StatMetric
                icon={Sparkles}
                label={t("剩余积分")}
                value={<PrivacyText balance>{formatCredits(stats.summary.currentRemaining)}</PrivacyText>}
              />
              <StatMetric
                icon={TrendingDown}
                label={t("今日消耗")}
                value={<PrivacyText balance>{formatCredits(official ? official.summary.usageToday : stats.summary.usageToday)}</PrivacyText>}
              />
              <StatMetric
                icon={CalendarDays}
                label={t("近 7 天消耗")}
                value={<PrivacyText balance>{formatCredits(official ? official.summary.usage7Days : stats.summary.usage7Days)}</PrivacyText>}
              />
              <StatMetric
                icon={CalendarRange}
                label={t("本月消耗")}
                value={<PrivacyText balance>{formatCredits(official ? official.summary.usageThisMonth : stats.summary.usageThisMonth)}</PrivacyText>}
              />
            </StatMetrics>
          </Card>

          {!official && !stats.coverageStartAt && stats.events.some((event) => event.kind === "checkin") && (
            <Alert>
              <CircleCheck />
              <AlertTitle>{t("目前只有签到记录")}</AlertTitle>
              <AlertDescription>{t("签到不会被计入积分消耗。首次成功采集积分资源后，趋势统计才会开始累计。")}</AlertDescription>
            </Alert>
          )}

          <PrivacyRegion><TrendChart
            stats={stats}
            officialUsage={officialUsage}
          /></PrivacyRegion>

          {official && (
            <PrivacyRegion><ModelBreakdown
              officialUsage={official}
            /></PrivacyRegion>
          )}

          {/* 与下方「积分明细」重复，先隐藏。
          <AccountTable stats={stats} officialUsage={officialUsage} selectedId={selectedId} onSelect={setSelectedId} />
          */}

          <PrivacyRegion><SelectedAccountDetails
            stats={stats}
            officialUsage={officialUsage}
            creditMap={creditMap}
            creditLoadingMap={creditLoadingMap}
          /></PrivacyRegion>
        </div>
      ) : (
        <div className="rounded-xl border border-dashed px-4 py-16 text-center text-sm text-muted-foreground">
          {t("暂无统计数据，请点击刷新重试。")}
        </div>
      )}
    </div>
  );
}
