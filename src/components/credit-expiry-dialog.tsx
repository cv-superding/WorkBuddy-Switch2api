import { t } from "@/lib/i18n";
import { useEffect, useMemo, useState } from "react";
import { CalendarClock, ChevronDown, ChevronRight, Loader2, RefreshCw } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import * as api from "@/lib/api";
import {
  cutoffEndOfDay,
  currentMonthEndDateInputValue,
  formatCreditAmount,
  formatExpiryDateTime,
  queryExpiringCredits,
  toDateInputValue,
  type AccountExpiringCredits,
} from "@/lib/credit-expiry-query";
import type { AccountMeta, CreditExpiry } from "@/lib/types";
import { cn } from "@/lib/utils";

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  accounts: AccountMeta[];
  creditMap: Record<string, CreditExpiry>;
  creditLoadingMap: Record<string, boolean>;
  creditUpdatedAtMap?: Record<string, number>;
  refreshingCredits: boolean;
  onRefreshCredits: () => void | Promise<void>;
}

function dateAfterToday(days: number): string {
  const date = new Date();
  date.setDate(date.getDate() + days);
  return toDateInputValue(date);
}

function defaultCutoff(): string {
  return currentMonthEndDateInputValue();
}

function statusBadge(row: AccountExpiringCredits): { label: string; variant: "secondary" | "destructive" | "outline" } | null {
  switch (row.status) {
    case "loading":
      return { label: t("查询中"), variant: "secondary" };
    case "error":
      return { label: t("查询失败"), variant: "destructive" };
    case "missing":
      return { label: t("未采集"), variant: "outline" };
    case "unlimited":
      return { label: t("不限量"), variant: "secondary" };
    default:
      return null;
  }
}

function updatedAtLabel(timestamp: number | undefined): string {
  if (!timestamp) return "";
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return "";
  return t("{p0}:{p1} 更新", {
    p0: String(date.getHours()).padStart(2, "0"),
    p1: String(date.getMinutes()).padStart(2, "0"),
  });
}

/** 账号页「到期查询」弹窗：按账户汇总截止日前累计到期的积分，并可展开积分包明细。 */
export function CreditExpiryDialog({
  open,
  onOpenChange,
  accounts,
  creditMap,
  creditLoadingMap,
  creditUpdatedAtMap,
  refreshingCredits,
  onRefreshCredits,
}: Props) {
  const [cutoff, setCutoff] = useState(defaultCutoff);
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());

  // 每次打开重置成「当月最后一天」（跨月后旧默认值会过期），并清空展开状态；
  // 打开期间允许清空日期输入，不能再被立刻填回默认值。
  useEffect(() => {
    if (open) {
      setCutoff(defaultCutoff());
      setExpanded(new Set());
    }
  }, [open]);

  const cutoffMs = useMemo(() => cutoffEndOfDay(cutoff), [cutoff]);
  const rows = useMemo(
    () =>
      cutoffMs === null
        ? []
        : queryExpiringCredits(accounts, creditMap, cutoffMs, creditLoadingMap),
    [accounts, creditMap, creditLoadingMap, cutoffMs],
  );
  const grandTotal = rows.reduce((sum, row) => sum + row.total, 0);

  function toggle(accountId: string) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(accountId)) next.delete(accountId);
      else next.add(accountId);
      return next;
    });
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[90dvh] grid-cols-[minmax(0,1fr)] overflow-y-auto overscroll-contain bg-card p-4 sm:max-w-2xl sm:p-6">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <CalendarClock className="size-4" />
            {t("积分到期查询")}
          </DialogTitle>
          <DialogDescription>
            {t("统计截止日期当天及之前会到期的积分包剩余量；已过期但仍有余额的包也会计入。")}
          </DialogDescription>
        </DialogHeader>

        <div className="flex flex-wrap items-end gap-2">
          <div className="min-w-[190px] flex-1">
            <label htmlFor="credit-expiry-cutoff" className="text-xs font-medium text-muted-foreground">
              {t("截止日期")}
            </label>
            <Input
              id="credit-expiry-cutoff"
              type="date"
              className="mt-1.5"
              value={cutoff}
              onChange={(event) => setCutoff(event.target.value)}
            />
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            <Button variant="outline" size="sm" onClick={() => setCutoff(dateAfterToday(0))}>
              {t("今天")}
            </Button>
            <Button variant="outline" size="sm" onClick={() => setCutoff(dateAfterToday(7))}>
              {t("7 天内")}
            </Button>
            <Button variant="outline" size="sm" onClick={() => setCutoff(dateAfterToday(30))}>
              {t("30 天内")}
            </Button>
            <Button
              variant="ghost"
              size="sm"
              disabled={refreshingCredits || api.isDemoMode() || rows.length === 0}
              onClick={() => void onRefreshCredits()}
              title={api.isDemoMode() ? t("演示模式下不可操作") : t("重新查询所有账号积分")}
            >
              {refreshingCredits ? <Loader2 className="animate-spin" /> : <RefreshCw />}
              {t("刷新积分")}
            </Button>
          </div>
        </div>

        {cutoffMs === null ? (
          <div className="mt-4 rounded-lg border border-destructive/40 px-4 py-6 text-center text-sm text-destructive">
            {t("请选择有效的截止日期。")}
          </div>
        ) : (
          <>
            <div className="mt-4 flex flex-wrap items-center justify-between gap-2 border-b pb-3 text-sm">
              <span className="text-muted-foreground">
                {t("{p0} 个账号 · 合计", { p0: rows.length })}{" "}
                <span className="font-semibold text-foreground">{formatCreditAmount(grandTotal)}</span> {t("积分")}
              </span>
              <span className="text-xs text-muted-foreground">{t("按到期积分降序 · 点账号展开明细")}</span>
            </div>
            <div className="space-y-2 sm:max-h-[55vh] sm:overflow-y-auto sm:pr-1">
              {rows.length === 0 ? (
                <div className="py-10 text-center text-sm text-muted-foreground">{t("当前档位没有账号。")}</div>
              ) : (
                rows.map((row) => {
                  const badge = statusBadge(row);
                  const isExpanded = expanded.has(row.accountId);
                  const hasPackages = row.packages.length > 0;
                  return (
                    <div key={row.accountId} className="min-w-0 overflow-hidden rounded-lg border">
                      <button
                        type="button"
                        className="grid w-full min-w-0 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-2 gap-y-1 px-3 py-2.5 text-left hover:bg-accent/60 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:hover:bg-transparent sm:flex"
                        onClick={() => hasPackages && toggle(row.accountId)}
                        aria-expanded={isExpanded}
                        disabled={!hasPackages}
                      >
                        {hasPackages ? (
                          isExpanded ? <ChevronDown className="size-4 shrink-0 text-muted-foreground" /> : <ChevronRight className="size-4 shrink-0 text-muted-foreground" />
                        ) : (
                          <span className="w-4 shrink-0" />
                        )}
                        <span className="min-w-0 truncate text-sm font-medium" title={row.accountName}>{row.accountName}</span>
                        {badge && <Badge variant={badge.variant} className="col-start-2 row-start-2 shrink-0 text-[10px]">{badge.label}</Badge>}
                        {creditUpdatedAtMap?.[row.accountId] && (
                          <span className={cn("col-start-2 shrink-0 text-[11px] text-muted-foreground", badge ? "row-start-3" : "row-start-2")}>
                            {updatedAtLabel(creditUpdatedAtMap[row.accountId])}
                          </span>
                        )}
                        <span className="col-start-3 row-start-1 ml-auto shrink-0 text-sm font-semibold tabular-nums">
                          {formatCreditAmount(row.total)} {t("积分")}
                        </span>
                        {hasPackages && <span className="col-start-3 row-start-2 shrink-0 text-right text-[11px] tabular-nums text-muted-foreground sm:min-w-14">
                          {t("{p0} 个包", { p0: row.packages.length })}
                        </span>}
                      </button>
                      {row.message && !isExpanded && (
                        <div className="px-3 pb-2.5 pl-9 text-xs text-muted-foreground">{row.message}</div>
                      )}
                      {isExpanded && hasPackages && (
                        <div className="divide-y divide-border/60 border-t">
                          {row.packages.map((item) => (
                            <div key={item.key} className="flex min-w-0 items-center gap-3 px-3 py-2 pl-9">
                              <div className="min-w-0 flex-1">
                                <div className="truncate text-[13px] font-medium">{item.name}</div>
                                <div
                                  className={cn(
                                    "mt-0.5 text-[11px]",
                                    item.expired ? "text-destructive" : "text-muted-foreground",
                                  )}
                                >
                                  {item.expired ? t("已到期") : t("到期")} {formatExpiryDateTime(item.expireAt)}
                                </div>
                              </div>
                              <div className="shrink-0 text-[13px] font-medium tabular-nums">
                                {formatCreditAmount(item.remaining)} {t("积分")}
                              </div>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  );
                })
              )}
            </div>
          </>
        )}

        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>{t("关闭")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
