import { t } from "@/lib/i18n";
import { creditFailureMessage } from "@/lib/credit-error";
import { accountAccessNotice } from "@/lib/account-access";
import { ArrowRight, Check, CircleCheck, Clock3, Coins, Copy, Ellipsis, Gauge, Info, Loader2, PlaneTakeoff, RefreshCw, Sparkles, Star, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { useState } from "react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { DemoAction } from "@/components/demo-action";
import { PrivacyText } from "@/components/privacy";
import { useHiddenBalance, usePrivacyMode } from "@/stores/privacy";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { CodeBuddyCnIdeMark, CodeBuddyMark, WorkBuddyMark } from "@/components/product-marks";
import { cn } from "@/lib/utils";
import { accountIdentity, displayName } from "@/lib/account-display";
import { avatarTone } from "@/lib/avatar-tone";
import { copyToClipboard } from "@/lib/clipboard";
import { demoModeEnabled } from "@/lib/demo-mode";
import { rateLimitsForAccount } from "@/lib/rate-limits";
import { accountGroupLabel, isInternational, type AccountMeta, type CreditExpiry, type CreditResource, type RateLimitEntry, type TravelStatus } from "@/lib/types";

function formatCredits(value: number): string {
  if (!Number.isFinite(value)) return "—";
  return new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 }).format(value);
}

function formatCreditExpiry(ts: number | null): string {
  if (!ts) return t("长期有效");
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) return t("长期有效");
  return t("{p0}/{p1} 到期", { p0: (String(date.getMonth() + 1).padStart(2, "0")), p1: (String(date.getDate()).padStart(2, "0")) });
}

function formatFullDate(ts: number | null): string {
  if (!ts) return "—";
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) return "—";
  return date.toLocaleDateString("zh-CN", { year: "numeric", month: "2-digit", day: "2-digit" });
}

function formatCreditUpdatedAt(ts: number | undefined): string {
  if (!ts) return "—";
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) return "—";
  return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
}

/**
 * 「上次设为当前」的时间：当天只给时分，更早的带上月日。
 *
 * 只记录经由本工具发起的切换（在客户端里手动换号不会被感知），
 * 所以从未切过的账号返回「暂无记录」而不是「—」。
 */
function formatSwitchedAt(ts: number | null | undefined): string {
  if (!ts) return t("暂无记录");
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) return t("暂无记录");
  const time = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  const now = new Date();
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();
  if (sameDay) return t("今天 {p0}", { p0: (time) });
  const day = `${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
  if (date.getFullYear() === now.getFullYear()) return `${day} ${time}`;
  return `${date.getFullYear()}-${day} ${time}`;
}

function expiryClass(expired: boolean, expiringSoon: boolean): string {
  if (expired) return "text-destructive";
  if (expiringSoon) return "font-medium text-orange-700 dark:text-orange-300";
  return "text-muted-foreground";
}

function creditResources(credit?: CreditExpiry): CreditResource[] {
  return (credit?.resources ?? [])
    .filter((resource) => resource.remaining > 0)
    .map((resource, index) => ({ resource, index }))
    .sort((left, right) => {
      const leftExpiry = left.resource.expireAt ?? Number.POSITIVE_INFINITY;
      const rightExpiry = right.resource.expireAt ?? Number.POSITIVE_INFINITY;
      return leftExpiry === rightExpiry ? left.index - right.index : leftExpiry - rightExpiry;
    })
    .map(({ resource }) => resource);
}

const chipClass = "rounded-md px-1.5 py-0 text-[11px] font-medium";

function travelIconChip({
  label,
  tooltip,
  variant,
}: {
  label: string;
  tooltip: string;
  variant: "secondary" | "success";
}) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Badge variant={variant} className={cn(chipClass, "px-1")} aria-label={label}>
          <PlaneTakeoff className="size-3.5" />
        </Badge>
      </TooltipTrigger>
      <TooltipContent side="top">{tooltip}</TooltipContent>
    </Tooltip>
  );
}

function formatTravelRemaining(arriveAt: number | null | undefined): string | null {
  if (!arriveAt || arriveAt <= 0) return null;
  const arriveMs = arriveAt > 1e12 ? arriveAt : arriveAt * 1000;
  const remainingMs = arriveMs - Date.now();
  if (remainingMs <= 0) return t("即将到达");
  const totalMinutes = Math.max(1, Math.ceil(remainingMs / 60_000));
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  if (hours > 0 && minutes > 0) return t("剩余 {p0} 小时 {p1} 分钟", { p0: (hours), p1: (minutes) });
  if (hours > 0) return t("剩余 {p0} 小时", { p0: (hours) });
  return t("剩余 {p0} 分钟", { p0: (minutes) });
}

function travelTooltip(status: TravelStatus): string {
  const place = status.locationName?.trim();
  const credit = status.rewardCredit;
  const points = credit != null ? `+${credit}` : null;
  const remaining = formatTravelRemaining(status.arriveAt);
  if (status.label === "traveling") {
    const parts = [place, points ? t("预计 {p0}", { p0: (points) }) : t("旅行中"), remaining].filter(Boolean);
    return parts.length > 0 ? parts.join(" · ") : t("旅行中");
  }
  if (status.label === "finished") {
    if (place && points) return `${place} · ${points}`;
    if (place) return t("{p0} · 已结束", { p0: (place) });
    if (points) return t("已结束 · {p0}", { p0: (points) });
    return t("已结束");
  }
  if (status.label === "no-buddy") return "无 Buddy";
  return t("未旅行");
}

/** 按旅行状态渲染标签：无 Buddy / 未旅行 / 旅行中 / 已结束。 */
function travelChip(status: TravelStatus | undefined, privacy: boolean) {
  if (!status) return null;
  // 该档位不支持成长中心（国际版）：不显示任何旅行标签，避免误导
  if (status.supported === false) return null;
  switch (status.label) {
    case "no-buddy":
      return <Badge variant="secondary" className={cn(chipClass, "text-muted-foreground")}>{t("无 Buddy")}</Badge>;
    case "traveling":
    case "finished": {
      const tooltip = privacy
        ? status.label === "finished" ? t("已结束") : t("旅行中")
        : travelTooltip(status);
      return travelIconChip({ label: tooltip, tooltip, variant: status.label === "finished" ? "success" : "secondary" });
    }
    case "untraveled":
    default:
      return <Badge variant="secondary" className={cn(chipClass, "text-muted-foreground")}>{t("未旅行")}</Badge>;
  }
}

interface Props {
  account: AccountMeta;
  onDelete: (a: AccountMeta) => void;
  onCheckin?: (a: AccountMeta) => void;
  onRefresh?: (a: AccountMeta) => void;
  /** 打开账号信息弹框（查看信息、编辑备注、选择显示字段）。 */
  onShowInfo?: (a: AccountMeta) => void;
  onSwitch?: (a: AccountMeta) => void;
  /** 设置账号分组；不传则不显示分组入口。 */
  onSetGroup?: (a: AccountMeta, group: string) => void;
  todayCheckedIn?: boolean;
  /** 国际版签到活动是否开放；undefined 表示尚未读到状态。 */
  todayCheckinActive?: boolean;
  /** 今日旅行状态（undefined=查询中/未知，不渲染标签） */
  travelStatus?: TravelStatus;
  credit?: CreditExpiry;
  creditLoading?: boolean;
  /** 该账号积分最近一次查询完成时间（时间戳） */
  creditUpdatedAt?: number;
  creditPriority?: boolean;
  workbuddyActive?: boolean;
  codebuddyCliConfigured?: boolean;
  codebuddyCliActive?: boolean;
  /** 任一 CodeBuddy CLI 账号切换正在进行，用于阻止并发切换。 */
  codebuddyCliBusy?: boolean;
  onSwitchCodebuddyCli?: (a: AccountMeta) => void;
  /** 当前卡片是否为正在切换的目标账号。 */
  codebuddyCliLoading?: boolean;
  /** CodeBuddy CN IDE 是否已安装（可切换）。 */
  codebuddyCnIdeAvailable?: boolean;
  codebuddyCnIdeActive?: boolean;
  codebuddyCnIdeBusy?: boolean;
  codebuddyCnIdeLoading?: boolean;
  onSwitchCodebuddyCnIde?: (a: AccountMeta) => void;
  featuresDisabled?: boolean;
  /** 当前账号被上游限流的模型及恢复时间 */
  rateLimits?: RateLimitEntry[];
  /** 紧凑模式：头部缩成一条、按钮图标化、无 footer */
  compact?: boolean;
}

function ProductCurrentState({ product, compact = false }: { product: "workbuddy" | "codebuddy" | "codebuddy-cn"; compact?: boolean }) {
  const title =
    product === "workbuddy"
      ? t("WorkBuddy 当前账号")
      : product === "codebuddy-cn"
        ? t("CodeBuddy IDE 当前账号")
        : t("CodeBuddy CLI 当前账号");
  return (
    <span
      role="status"
      aria-label={title}
      title={title}
      className={cn(
        "inline-flex items-center gap-2 rounded-full border border-primary/25 bg-primary/10 px-2.5 text-primary",
        compact ? "h-7 text-xs" : "h-9",
      )}
    >
      {product === "workbuddy" ? (
        <WorkBuddyMark size={compact ? 18 : 22} />
      ) : product === "codebuddy-cn" ? (
        <CodeBuddyCnIdeMark size={compact ? 18 : 22} />
      ) : (
        <CodeBuddyMark size={compact ? 18 : 22} />
      )}
      <Check className={compact ? "size-3.5" : "size-4"} strokeWidth={2.25} />
    </span>
  );
}

/** 模型限额恢复倒计时文案。 */
function formatRateLimitReset(resetAt: number): string {
  const ms = resetAt - Date.now();
  if (ms <= 0) return t("即将恢复模型使用");
  const mins = Math.ceil(ms / 60000);
  if (mins < 60) return t("{p0} 分钟后恢复模型使用", { p0: String(mins) });
  const hours = Math.floor(mins / 60);
  const rest = mins % 60;
  return rest
    ? t("{p0} 小时 {p1} 分钟后恢复模型使用", { p0: String(hours), p1: String(rest) })
    : t("{p0} 小时后恢复模型使用", { p0: String(hours) });
}

/** 恢复时刻的本地时分秒。 */
function formatResetClock(resetAt: number): string {
  const d = new Date(resetAt);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function AccountCard({ account, onDelete, onCheckin, onRefresh, onShowInfo, onSwitch, onSetGroup, todayCheckedIn, todayCheckinActive, travelStatus, credit, creditLoading, creditUpdatedAt, creditPriority, workbuddyActive, codebuddyCliConfigured, codebuddyCliActive, codebuddyCliBusy, onSwitchCodebuddyCli, codebuddyCliLoading, codebuddyCnIdeAvailable, codebuddyCnIdeActive, codebuddyCnIdeBusy, codebuddyCnIdeLoading, onSwitchCodebuddyCnIde, featuresDisabled = true, rateLimits = [], compact = false }: Props) {
  const [resourcesOpen, setResourcesOpen] = useState(false);
  const [phoneCopied, setPhoneCopied] = useState(false);
  const privacy = usePrivacyMode();
  const hiddenBalance = useHiddenBalance();
  const accountRateLimits = rateLimitsForAccount(rateLimits, account);

  // 完整号码只认自填的 phoneNote：官方下发的是脱敏号（151****8951），复制出去没有意义。
  async function copyPhone() {
    if (privacy) return;
    const full = (account.phoneNote ?? "").trim();
    if (!full) {
      toast.warning(t("官方只提供脱敏手机号，请在「账号信息」里填写完整号码"));
      return;
    }
    try {
      await copyToClipboard(full);
      setPhoneCopied(true);
      toast.success(t("已复制手机号"));
      window.setTimeout(() => setPhoneCopied(false), 1500);
    } catch (e) {
      toast.error(t("复制手机号失败"), { description: e instanceof Error ? e.message : String(e) });
    }
  }
  // 卡片公开展示位：名称里的明文手机号打码；复制图标复制的仍是完整号码。
  const name = displayName(account, { maskPhone: true });
  const workbuddyProduct = isInternational(account) ? t("WorkBuddy AI（国际版）") : t("WorkBuddy（国内版）");
  const expired = typeof account.expiresAt === "number" && account.expiresAt < Date.now();
  const notice = accountAccessNotice(account);
  const creditError = credit && !credit.ok ? creditFailureMessage(credit.error, account) : notice?.message;
  const avatarClass = privacy ? "bg-muted text-muted-foreground" : avatarTone(name);
  const resources = creditResources(credit);
  const visibleResources = resources.slice(0, 2);
  const expiringAmount = credit?.ok ? credit.expiringSoonRemaining ?? 0 : 0;

  const activeProductCount = [workbuddyActive, codebuddyCliActive, codebuddyCnIdeActive].filter(Boolean).length;
  /** 国际版签到路径依据社区报告实现；只在活动状态已明确开放时显示手动入口。 */
  const checkinSupported = !isInternational(account) || todayCheckinActive === true || todayCheckedIn === true;

  const statusChips = (
    <>
      <Badge variant={isInternational(account) ? "warning" : "secondary"} className={chipClass}>
        {isInternational(account) ? t("国际版") : t("国内版")}
      </Badge>
      {(account.group === "desktop" || account.group === "proxy") && (
        <Badge
          variant="secondary"
          className={cn(chipClass, account.group === "proxy"
            ? "bg-sky-500/10 text-sky-800 dark:text-sky-300"
            : "bg-violet-500/10 text-violet-800 dark:text-violet-300")}
        >
          {accountGroupLabel(account.group)}
        </Badge>
      )}
      {checkinSupported && todayCheckedIn !== undefined && (
        <Badge variant={todayCheckedIn ? "success" : "secondary"} className={cn(chipClass, !todayCheckedIn && "text-muted-foreground")}><CircleCheck /> {todayCheckedIn ? t("已签到") : t("未签到")}</Badge>
      )}
      {isInternational(account) && todayCheckinActive === false && todayCheckedIn !== true && (
        <Badge variant="secondary" className={cn(chipClass, "text-muted-foreground")}>{t("签到活动未开放")}</Badge>
      )}
      {travelChip(travelStatus, privacy)}
      {notice ? (
        <Tooltip>
          <TooltipTrigger asChild>
            <Badge variant={notice.kind === "encrypted" ? "secondary" : "warning"} className={chipClass} tabIndex={0}>
              {notice.label}
            </Badge>
          </TooltipTrigger>
          <TooltipContent side="top" className="max-w-80 whitespace-normal">
            {notice.message}
          </TooltipContent>
        </Tooltip>
      ) : expired && <Badge variant="warning" className={chipClass}>{t("Token 已过期")}</Badge>}
      {creditPriority && (
        <Tooltip>
          <TooltipTrigger asChild>
            <Badge variant="warning" className={cn(chipClass, "px-1")} aria-label={t("建议优先")}>
              <Star className="size-3.5" />
            </Badge>
          </TooltipTrigger>
          <TooltipContent side="top">{t("建议优先使用")}</TooltipContent>
        </Tooltip>
      )}
      {accountRateLimits.length > 0 && (
        <Tooltip>
          <TooltipTrigger asChild>
            <Badge variant="warning" className={cn(chipClass, "px-1", "bg-red-500/20 text-red-600 dark:text-red-400")} aria-label={t("模型限额冷却中")}>
              <Gauge className="size-3.5" />
            </Badge>
          </TooltipTrigger>
          <TooltipContent side="top" className="max-w-72 space-y-1 whitespace-normal">
            <div className="font-medium">{t("模型返回限额提示，恢复前可能暂停使用该模型")}</div>
            {accountRateLimits.map((entry) => (
              <div key={`${entry.edition}:${entry.uid}:${entry.model}`} className="text-muted-foreground">
                {entry.model} · {formatRateLimitReset(entry.resetAt)}（{formatResetClock(entry.resetAt)}）
              </div>
            ))}
          </TooltipContent>
        </Tooltip>
      )}
    </>
  );

  return (
    <TooltipProvider>
      <article inert={privacy || undefined} className={cn(
        "@container/card flex min-w-0 flex-col overflow-hidden rounded-xl border bg-card shadow-xs focus-within:ring-2 focus-within:ring-ring/25",
        workbuddyActive ? "border-primary/45" : "hover:border-input",
      )}>
      <header className={cn("relative border-b", compact ? "px-4 py-3" : "px-5 py-4", workbuddyActive && "bg-primary/5")}>
        <div className={cn("absolute z-20", compact ? "right-3 top-3.5" : "right-3.5 top-3.5")}>
          {demoModeEnabled ? (
            <DemoAction>
              <Button variant="ghost" size="icon" className={cn("rounded-lg text-muted-foreground hover:text-foreground", compact ? "size-7" : "size-8")} aria-label={t("管理账号 {p0}", { p0: privacy ? t("匿名用户") : name })} title={t("更多账号操作")}>
                <Ellipsis />
              </Button>
            </DemoAction>
          ) : (
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="ghost" size="icon" className={cn("rounded-lg text-muted-foreground hover:text-foreground", compact ? "size-7" : "size-8")} aria-label={t("管理账号 {p0}", { p0: privacy ? t("匿名用户") : name })} title={t("更多账号操作")}>
                  <Ellipsis />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-40">
                {onShowInfo && (
                  <>
                    <DropdownMenuItem onSelect={() => onShowInfo(account)}>
                      <Info />{t("账号信息")}
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                  </>
                )}
                <DropdownMenuItem disabled={featuresDisabled || !onRefresh || !!notice} onSelect={() => onRefresh?.(account)}>
                  <RefreshCw />{t("刷新 Token")}
                </DropdownMenuItem>
                {checkinSupported && todayCheckedIn === false && (
                  <DropdownMenuItem disabled={featuresDisabled || !onCheckin || account.credentialsEncrypted || account.sessionRevoked} onSelect={() => onCheckin?.(account)}>
                    <CircleCheck />{t("手动签到")}
                  </DropdownMenuItem>
                )}
                {onSetGroup && (
                  <>
                    <DropdownMenuSeparator />
                    {(["desktop", "proxy", ""] as const).map((g) => (
                      <DropdownMenuItem
                        key={g || "ungrouped"}
                        disabled={featuresDisabled}
                        onSelect={() => onSetGroup(account, g)}
                      >
                        {(account.group ?? "") === g ? <Check /> : <span className="inline-block size-4" />}
                        分组：{accountGroupLabel(g)}
                      </DropdownMenuItem>
                    ))}
                  </>
                )}
                <DropdownMenuSeparator />
                <DropdownMenuItem className="text-destructive focus:bg-destructive/5 focus:text-destructive" onSelect={() => onDelete(account)}>
                  <Trash2 />{t("删除账号")}
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          )}
        </div>

        {compact ? (
          <div className="grid min-w-0 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-2.5 gap-y-2 @max-[22rem]/card:gap-x-2">
            <span aria-hidden className={cn("flex size-8 items-center justify-center rounded-full text-sm font-semibold", avatarClass)}>{privacy ? "•" : Array.from(name)[0]?.toUpperCase()}</span>
            <div className="flex min-w-0 items-center gap-1.5 @max-[22rem]/card:col-span-2 @max-[22rem]/card:pr-8">
              <h3 className="truncate text-[15px] font-semibold" title={privacy ? undefined : name}><PrivacyText>{name}</PrivacyText></h3>
              {(account.phoneNote || account.phoneNumber) && (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <button
                      type="button"
                      className="shrink-0 cursor-pointer rounded-md p-1 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                      onClick={() => void copyPhone()}
                      aria-label={t("复制手机号")}
                    >
                      {phoneCopied ? (
                        <Check className="size-3.5 text-primary" strokeWidth={2.5} />
                      ) : (
                        <Copy className="size-3.5" />
                      )}
                    </button>
                  </TooltipTrigger>
                  <TooltipContent side="top">{t("复制手机号（自填完整号码）")}</TooltipContent>
                </Tooltip>
              )}
            </div>
            <div className="col-span-full row-start-2 flex flex-wrap items-center gap-1.5 empty:hidden @max-[22rem]/card:col-span-2">{statusChips}</div>
            <div className="col-start-3 row-start-1 flex items-center gap-1.5 pr-8 @max-[22rem]/card:row-start-2 @max-[22rem]/card:pr-0">
              {workbuddyActive ? (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <span className="relative inline-flex size-7 items-center justify-center rounded-lg border border-primary/25 bg-primary/10 text-primary">
                      <WorkBuddyMark size={15} />
                      <span className="absolute -right-1 -top-1 flex size-3.5 items-center justify-center rounded-full bg-primary text-primary-foreground">
                        <Check className="size-2.5" strokeWidth={3} />
                      </span>
                    </span>
                  </TooltipTrigger>
                  <TooltipContent side="top">{t("{p0} 当前账号", { p0: workbuddyProduct })}</TooltipContent>
                </Tooltip>
              ) : demoModeEnabled ? (
                <DemoAction>
                  <Button variant="outline" size="icon" className="size-7 rounded-lg" aria-label={t("设为 {p0} 当前账号", { p0: workbuddyProduct })}>
                    <WorkBuddyMark size={15} />
                  </Button>
                </DemoAction>
              ) : (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button variant="outline" size="icon" className="size-7 rounded-lg" disabled={featuresDisabled || !onSwitch} onClick={() => onSwitch?.(account)} aria-label={t("设为 {p0} 当前账号", { p0: workbuddyProduct })}>
                      <WorkBuddyMark size={15} />
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="top" className="space-y-0.5">
                    <div>{t("切换后将重启 {p0}", { p0: workbuddyProduct })}</div>
                    <div className="text-muted-foreground">
                      上次设为当前：{formatSwitchedAt(account.lastSwitchedAt)}
                    </div>
                  </TooltipContent>
                </Tooltip>
              )}
              {!isInternational(account) && (codebuddyCnIdeActive ? (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <span className="relative inline-flex size-7 items-center justify-center rounded-lg border border-primary/25 bg-primary/10 text-primary">
                      <CodeBuddyCnIdeMark size={15} />
                      <span className="absolute -right-1 -top-1 flex size-3.5 items-center justify-center rounded-full bg-primary text-primary-foreground">
                        <Check className="size-2.5" strokeWidth={3} />
                      </span>
                    </span>
                  </TooltipTrigger>
                  <TooltipContent side="top">{t("CodeBuddy IDE 当前账号")}</TooltipContent>
                </Tooltip>
              ) : (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button variant="outline" size="icon" className="relative size-7 rounded-lg" disabled={featuresDisabled || !codebuddyCnIdeAvailable || !onSwitchCodebuddyCnIde || codebuddyCnIdeBusy} onClick={() => onSwitchCodebuddyCnIde?.(account)} aria-label={codebuddyCnIdeLoading ? t("正在切换 CodeBuddy IDE") : t("切换到 CodeBuddy IDE")} aria-busy={codebuddyCnIdeLoading}>
                      {codebuddyCnIdeLoading ? <Loader2 className="size-3.5 animate-spin" /> : <CodeBuddyCnIdeMark size={15} />}
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="top">{codebuddyCnIdeAvailable ? t("切换到 CodeBuddy IDE（会重启 IDE）") : t("未检测到 CodeBuddy IDE")}</TooltipContent>
                </Tooltip>
              ))}
              {codebuddyCliActive ? (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <span className="relative inline-flex size-7 items-center justify-center rounded-lg border border-primary/25 bg-primary/10 text-primary">
                      <CodeBuddyMark size={15} />
                      <span className="absolute -right-1 -top-1 flex size-3.5 items-center justify-center rounded-full bg-primary text-primary-foreground">
                        <Check className="size-2.5" strokeWidth={3} />
                      </span>
                    </span>
                  </TooltipTrigger>
                  <TooltipContent side="top">{t("CodeBuddy CLI 当前账号")}</TooltipContent>
                </Tooltip>
              ) : (
                <Tooltip>
                  <TooltipTrigger asChild>
                    <Button variant="outline" size="icon" className="size-7 rounded-lg" disabled={featuresDisabled || !codebuddyCliConfigured || !onSwitchCodebuddyCli || codebuddyCliBusy} onClick={() => onSwitchCodebuddyCli?.(account)} aria-label={codebuddyCliLoading ? t("正在切换 CodeBuddy CLI 当前账号") : t("设为 CodeBuddy CLI 当前账号")} aria-busy={codebuddyCliLoading}>
                      {codebuddyCliLoading ? <Loader2 className="size-3.5 animate-spin" /> : <CodeBuddyMark size={15} />}
                    </Button>
                  </TooltipTrigger>
                  <TooltipContent side="top">{codebuddyCliConfigured ? t("设为 CodeBuddy CLI 当前账号") : t("请先接入 CodeBuddy CLI")}</TooltipContent>
                </Tooltip>
              )}
            </div>
          </div>
        ) : (
          <div className="flex min-w-0 items-center gap-3 pr-8">
            <div aria-hidden className={cn("flex size-11 shrink-0 items-center justify-center rounded-full text-base font-semibold", avatarClass)}>{privacy ? "•" : Array.from(name)[0]?.toUpperCase()}</div>
            <div className="min-w-0 flex-1">
              <div className="flex min-w-0 items-center gap-2">
                <h3 className="truncate text-[15px] font-semibold leading-5" title={privacy ? undefined : name}><PrivacyText>{name}</PrivacyText></h3>
                {(account.phoneNote || account.phoneNumber) && (
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <button
                        type="button"
                        className="shrink-0 cursor-pointer rounded-md p-1 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                        onClick={() => void copyPhone()}
                        aria-label={t("复制手机号")}
                      >
                        {phoneCopied ? (
                          <Check className="size-3.5 text-primary" strokeWidth={2.5} />
                        ) : (
                          <Copy className="size-3.5" />
                        )}
                      </button>
                    </TooltipTrigger>
                    <TooltipContent side="top">{t("复制手机号（自填完整号码）")}</TooltipContent>
                  </Tooltip>
                )}
                {activeProductCount >= 2 && (
                  <Badge variant="success" className={chipClass}>{t("accounts.inUse", { count: activeProductCount })}</Badge>
                )}
              </div>
              {/* 悬停提示必须用脱敏后的身份：直接放完整邮箱会把卡片上的打码泄漏出去。 */}
              <p className="mt-0.5 truncate text-xs leading-5 text-muted-foreground" title={privacy ? undefined : accountIdentity(account)}><PrivacyText>{accountIdentity(account)}</PrivacyText></p>
              <div className="mt-1.5 flex min-w-0 flex-wrap items-center gap-1.5">{statusChips}</div>
            </div>
          </div>
        )}
      </header>

      <section className={cn("flex min-w-0 flex-1 flex-col", compact ? "px-3.5 pb-3 pt-3" : "px-5 pb-4 pt-4")}>
        {creditLoading ? (
          <div className="flex items-center gap-2 py-3 text-sm text-muted-foreground"><Loader2 className="size-4 animate-spin" />{t("积分查询中…")}</div>
        ) : !credit && !notice ? (
          <div className="py-3 text-sm text-muted-foreground">{t("等待积分数据…")}</div>
        ) : !credit?.ok || account.credentialsEncrypted ? (
          <div className={cn("flex min-w-0 items-center gap-2 py-3 text-sm", notice?.kind === "encrypted" ? "text-muted-foreground" : "text-destructive")} title={privacy ? undefined : creditError}>
            <Coins className="size-4 shrink-0" />
            <span className="min-w-0 truncate"><PrivacyText>{creditError}</PrivacyText></span>
          </div>
        ) : (
          <>
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
              <span className="flex min-w-0 items-center gap-2 @max-[22rem]/card:basis-full">
                <Sparkles className="size-4 shrink-0 text-primary" aria-hidden />
                <strong className={cn("font-display text-2xl leading-tight font-semibold tracking-tight wrap-anywhere", !compact && "text-[28px]")}><PrivacyText balance>{credit.unlimited ? t("不限量") : formatCredits(credit.totalRemaining ?? 0)}</PrivacyText></strong>
              </span>
              <span className="text-xs text-muted-foreground">{t("accounts.packCount", { count: resources.length })}</span>
              <div className="ml-auto flex items-center gap-1.5 text-xs text-muted-foreground" title={privacy ? undefined : expiringAmount > 0 ? t("{p0} 积分将在 7 天内到期", { p0: (formatCredits(expiringAmount)) }) : resources[0]?.expireAt ? t("最近到期 {p0}", { p0: (formatCreditExpiry(resources[0].expireAt).replace(t(" 到期"), "")) }) : t("当前积分长期有效")}>
                <Clock3 className="size-3.5 shrink-0" />
                <span className="whitespace-nowrap tabular-nums">{creditUpdatedAt ? t("{p0} 更新", { p0: (formatCreditUpdatedAt(creditUpdatedAt)) }) : "—"}</span>
              </div>
            </div>

            <div className={cn("flex min-h-6 flex-wrap items-center justify-between gap-2 text-xs font-medium text-muted-foreground", compact ? "mt-3" : "mt-4")}>
              {t("近期到期")}
              {resources.length > 2 && (
                <button type="button" className="inline-flex items-center gap-1 rounded-sm py-1 text-primary transition-colors hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60" onClick={() => setResourcesOpen(true)}>
                  {t("查看全部积分包")}<ArrowRight className="size-3.5" />
                </button>
              )}
            </div>
            <div className={compact ? "mt-2 space-y-3" : "mt-3 space-y-4"}>
              {visibleResources.length > 0 ? visibleResources.map((resource, index) => {
                const resourceName = resource.packageName || resource.packageCode || t("积分包");
                const ratio = resource.total > 0 ? Math.min(100, Math.max(0, (resource.remaining / resource.total) * 100)) : 0;
                return (
                  <div key={`${resource.packageCode ?? "resource"}-${resource.expireAt ?? "none"}-${index}`} className="min-w-0" title={privacy ? undefined : t("{p0} · 剩余 {p1} / {p2} · {p3}", { p0: (resourceName), p1: (formatCredits(resource.remaining)), p2: (formatCredits(resource.total)), p3: (formatCreditExpiry(resource.expireAt)) })}>
                    <div className="grid min-w-0 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-2 text-xs">
                      <span className="font-semibold"><PrivacyText balance>{t("accounts.points", { amount: formatCredits(resource.remaining) })}</PrivacyText></span>
                      <span className="truncate text-muted-foreground"><PrivacyText>{resourceName}</PrivacyText></span>
                      <span className={cn("whitespace-nowrap", expiryClass(resource.expired, resource.expiringSoon))}>{formatCreditExpiry(resource.expireAt)}</span>
                    </div>
                    <div className="mt-1.5 h-1.5 overflow-hidden rounded-full bg-muted" aria-hidden>
                      <div className={cn("h-full rounded-full", resource.expired ? "bg-destructive" : resource.expiringSoon ? "bg-orange-500 dark:bg-orange-400" : "bg-primary")} style={{ width: `${ratio}%`, visibility: hiddenBalance ? "hidden" : undefined }} />
                    </div>
                  </div>
                );
              }) : <div className="py-1 text-xs text-muted-foreground">{t("暂无可用积分")}</div>}
            </div>
          </>
        )}
      </section>

      {!compact && (
        <footer className="flex flex-wrap items-center gap-2.5 border-t px-5 py-2.5">
          {workbuddyActive ? <ProductCurrentState product="workbuddy" compact /> : demoModeEnabled ? (
            <DemoAction>
              <Button variant="outline" size="sm" className="h-7 rounded-full px-2.5 pr-3.5 text-xs" aria-label={t("设为 {p0} 当前账号", { p0: workbuddyProduct })}>
                <WorkBuddyMark size={18} /><span>{t("设为当前")}</span>
              </Button>
            </DemoAction>
          ) : (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button variant="outline" size="sm" className="h-7 rounded-full px-2.5 pr-3.5 text-xs" disabled={featuresDisabled || !onSwitch} onClick={() => onSwitch?.(account)} aria-label={t("设为 {p0} 当前账号", { p0: workbuddyProduct })}>
                  <WorkBuddyMark size={18} /><span>{t("设为当前")}</span>
                </Button>
              </TooltipTrigger>
              <TooltipContent side="top" className="space-y-0.5">
                <div>{t("设为 WorkBuddy 当前账号（会重启 WorkBuddy）")}</div>
                <div className="text-muted-foreground">
                  上次设为当前：{formatSwitchedAt(account.lastSwitchedAt)}
                </div>
              </TooltipContent>
            </Tooltip>
          )}
          {!isInternational(account) && (codebuddyCnIdeActive ? <ProductCurrentState product="codebuddy-cn" compact /> : (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button variant="outline" size="sm" className="h-7 rounded-full px-2.5 pr-3.5 text-xs" disabled={featuresDisabled || !codebuddyCnIdeAvailable || !onSwitchCodebuddyCnIde || codebuddyCnIdeBusy} onClick={() => onSwitchCodebuddyCnIde?.(account)} aria-label={codebuddyCnIdeLoading ? t("正在切换 CodeBuddy IDE") : t("切换到 CodeBuddy IDE")} aria-busy={codebuddyCnIdeLoading}>
                  {codebuddyCnIdeLoading ? <Loader2 className="size-4 animate-spin" /> : <CodeBuddyCnIdeMark size={18} />}<span>{codebuddyCnIdeLoading ? t("切换中…") : "IDE"}</span>
                </Button>
              </TooltipTrigger>
              <TooltipContent side="top">{codebuddyCnIdeAvailable ? t("切换到 CodeBuddy IDE（会重启 IDE）") : t("未检测到 CodeBuddy IDE")}</TooltipContent>
            </Tooltip>
          ))}
          {codebuddyCliActive ? <ProductCurrentState product="codebuddy" compact /> : (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button variant="outline" size="sm" className="h-7 rounded-full px-2.5 pr-3.5 text-xs" disabled={featuresDisabled || !codebuddyCliConfigured || !onSwitchCodebuddyCli || codebuddyCliBusy} onClick={() => onSwitchCodebuddyCli?.(account)} aria-label={codebuddyCliLoading ? t("正在切换 CodeBuddy CLI 当前账号") : t("设为 CodeBuddy CLI 当前账号")} aria-busy={codebuddyCliLoading}>
                  {codebuddyCliLoading ? <Loader2 className="size-4 animate-spin" /> : <CodeBuddyMark size={18} />}<span>{codebuddyCliLoading ? t("切换中…") : t("CLI 当前")}</span>
                </Button>
              </TooltipTrigger>
              <TooltipContent side="top">{codebuddyCliConfigured ? t("设为 CodeBuddy CLI 当前账号") : t("请先接入 CodeBuddy CLI")}</TooltipContent>
            </Tooltip>
          )}
        </footer>
      )}
      </article>

      <Dialog open={resourcesOpen} onOpenChange={setResourcesOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>{t("全部积分包")}</DialogTitle>
            <DialogDescription className="wrap-anywhere">{name} · {t("accounts.packCount", { count: resources.length })}</DialogDescription>
          </DialogHeader>
          {resources.length === 0 ? (
            <div className="px-1 py-6 text-center text-sm text-muted-foreground">{t("当前没有可展示的资源包。")}</div>
          ) : (
            <div className="max-h-[60vh] min-w-0 overflow-y-auto divide-y divide-border/60">
              {resources.map((resource, index) => {
                const ratio = resource.total > 0 ? Math.min(100, Math.max(0, (resource.remaining / resource.total) * 100)) : 0;
                return (
                  <div key={`${resource.packageCode || resource.packageName || "resource"}-${index}`} className="min-w-0 py-3 first:pt-0 last:pb-0">
                    <div className="flex min-w-0 items-start justify-between gap-3">
                      <div className="min-w-0">
                        <div className="truncate text-sm font-medium">{resource.packageName || resource.packageCode || t("未命名资源包")}</div>
                        <div className="mt-1 text-[11px] text-muted-foreground">
                          {resource.expired ? t("已到期") : resource.expiringSoon ? t("7 天内到期") : resource.expireAt ? t("到期 {p0}", { p0: (formatFullDate(resource.expireAt)) }) : t("长期有效")}
                        </div>
                      </div>
                      <div className="shrink-0 text-right text-xs">
                        <div className="font-medium">{formatCredits(resource.remaining)} / {formatCredits(resource.total)}</div>
                        <div className="mt-1 text-[11px] text-muted-foreground">已用 {formatCredits(resource.used)}</div>
                      </div>
                    </div>
                    <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-muted" aria-hidden="true">
                      <div className={cn("h-full rounded-full", resource.expired ? "bg-destructive/60" : resource.expiringSoon ? "bg-orange-500/80" : "bg-primary/75")} style={{ width: `${ratio}%` }} />
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </DialogContent>
      </Dialog>
    </TooltipProvider>
  );
}
