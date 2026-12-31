import { getLang, t } from "@/lib/i18n";
import { useEffect, useLayoutEffect, useCallback, useRef, useState, type ReactNode } from "react";
import { useSearchParams } from "react-router-dom";
import { ArrowRight, CalendarClock, Check, Copy, ListPlus, Loader2, Plus, RefreshCw, Save, Trash2, Users } from "lucide-react";
import { toast } from "sonner";

import { Alert, AlertDescription } from "@/components/ui/alert";
import { AgentImport } from "@/components/agent-import";
import { ModelCenter } from "@/components/model-center";
import { ModelBudgetSettings, ModelBudgetUsage } from "@/components/model-budget";
import { copyToClipboard } from "@/lib/clipboard";
import {
  MODEL_BUDGET_HANDOFF_PROMPT,
  modelBudgetRulesKey,
  normalizeModelBudgetRules,
  reconcileModelBudgetAlerts,
  validateModelBudgetRules,
  type ModelBudgetAlert,
  type ModelBudgetAlertLevel,
  type ModelBudgetAvailability,
} from "@/lib/model-budgets";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { displayName } from "@/lib/account-display";
import * as api from "@/lib/api";
import {
  accountGroupLabel,
  DEFAULT_EXPIRY_THRESHOLD,
  EDITIONS,
  EXPIRY_SNAPSHOT_TTL_MS,
  type AccountMeta,
  type ExpiryPriorityFrozenModel,
  type ExpiryPriorityPreview,
  type ExpiryPriorityScanResult,
  type ProxyConfig,
  type ProxyEndpoint,
  type ProxyExpiryPriorityConfig,
  type ProxyEndpointStatus,
  type ProxyModelMeta,
  type ProxyModels,
  type ProxyStatus,
  type ProxyUsage,
  type UsageBucket,
} from "@/lib/types";
import { cn } from "@/lib/utils";

type AccountGroup = {
  key: string;
  label: string;
  items: AccountMeta[];
  /** 这一组本身就是按版本拆出来的，行内不用再标版本。 */
  byEdition: boolean;
};

/**
 * 账号分组。
 *
 * 「反代API」这一组**必须按版本再拆开**：国内版和国际版是两套上游，
 * 模型列表不一样，混在一起既看不出谁是谁，也说不清某个模型该由谁来接。
 * 其它组不拆，只在每行标一个版本徽标。
 *
 * 反代这两节只要有一档有人就都显示（另一档显示 0 个）——
 * 这样「我没国际版账号」这件事是看得见的，而不是悄悄少一截。
 */
function groupAccounts(accounts: AccountMeta[]): AccountGroup[] {
  const pick = (group: string, edition?: string) =>
    accounts.filter(
      (a) =>
        (a.group ?? "") === group &&
        (edition === undefined || (a.edition ?? "domestic") === edition),
    );

  const out: AccountGroup[] = [];
  const proxyTotal = pick("proxy").length;
  for (const e of EDITIONS) {
    out.push({
      key: `proxy|${e.value}`,
      label: t("反代API · {p0}", { p0: (e.label) }),
      items: pick("proxy", e.value),
      byEdition: true,
    });
  }
  if (proxyTotal === 0) {
    out.splice(0, out.length);
  }
  out.push({
    key: "desktop",
    label: accountGroupLabel("desktop"),
    items: pick("desktop"),
    byEdition: false,
  });
  out.push({
    key: "ungrouped",
    label: accountGroupLabel(""),
    items: pick(""),
    byEdition: false,
  });
  return out.filter((g) => g.byEdition || g.items.length > 0);
}

/** 一行里显示的版本徽标（分组本身已经按版本拆了就不用再标）。 */
/** 本页那个入口的配置区：版本标识 + 开关、监听地址、API Key。
 *
 * 刻意**不带自己的外框** —— 它渲染在页面那张 `Card` 里面，再套一层边框只会
 * 显得嵌套。分隔线由各行自己给，和页面里其它设置行保持一致。
 */
type ExpiryDraft = Omit<ProxyExpiryPriorityConfig, "low_credit_threshold"> & { low_credit_threshold?: number | string };
type EndpointDraft = Omit<ProxyEndpoint, "aliases" | "extra_models" | "api_keys" | "importRevision" | "expiry_priority"> & {
  expiry_priority?: ExpiryDraft;
  aliases: string;
  extra_models: string;
  api_keys: Array<{ key: string; note: string; models: string }>;
};
type ConfigDraft = Omit<ProxyConfig, "domestic" | "international"> & {
  domestic: EndpointDraft;
  international: EndpointDraft;
};
function endpointDraft({ importRevision: _revision, ...ep }: ProxyEndpoint): EndpointDraft {
  // Only the saved endpoint owns the import revision. Never send it back in a save request.
  return { ...ep, aliases: formatAliases(ep.aliases), extra_models: (ep.extra_models ?? []).join(", "),
    api_keys: (ep.api_keys ?? []).map((key) => ({ ...key, models: (key.models ?? []).join(", ") })) };
}

function EndpointSection({
  edition,
  endpoint,
  status,
  onChange,
  disabled,
}: {
  edition: "domestic" | "international";
  endpoint: EndpointDraft;
  status?: ProxyEndpointStatus;
  onChange: (next: EndpointDraft) => void;
  disabled: boolean;
}) {
  const busy = disabled;
  const label = edition === "domestic" ? "国内版" : "国际版";
  const hint =
    edition === "domestic"
      ? t("使用 .workbuddy 的账号 · www.codebuddy.cn")
      : t("使用 .workbuddy-ai 的账号 · www.workbuddy.ai");
  const listenPlaceholder = edition === "domestic" ? "127.0.0.1:7863" : "127.0.0.1:7864";

  return (
    <>
      <div className="mx-4 flex items-center justify-between gap-3 border-b border-border/50 py-3 sm:mx-5">
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <Label htmlFor={`proxy-enabled-${edition}`} className="text-[13px] leading-4">
              启用{label}接口
            </Label>
            {status?.running ? (
              <Badge
                variant="secondary"
                className="h-5 shrink-0 border-0 px-1.5 text-[10px] leading-5 text-emerald-600"
              >
                {t("监听中")}
              </Badge>
            ) : null}
          </div>
          <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">{hint}</p>
        </div>
        <Switch disabled={busy}
          id={`proxy-enabled-${edition}`}
          checked={endpoint.enabled}
          onCheckedChange={(v) => onChange({ ...endpoint, enabled: v })}
          aria-label={t("启用{p0}反代", { p0: (label) })}
        />
      </div>

      <div className="mx-4 flex flex-col items-stretch justify-between gap-2 border-b border-border/50 py-3 sm:mx-5 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <Label htmlFor={`proxy-listen-${edition}`} className="text-[13px] leading-4">
            {t("监听地址")}
          </Label>
          <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">
            {t("建议保持 127.0.0.1；只有受信任的内网才改成 0.0.0.0")}
          </p>
        </div>
        <Input disabled={busy}
          id={`proxy-listen-${edition}`}
          value={endpoint.listen}
          onChange={(e) => onChange({ ...endpoint, listen: e.target.value })}
          className="h-8 w-full sm:w-56"
          placeholder={listenPlaceholder}
        />
      </div>

      <div className="mx-4 flex flex-col items-stretch justify-between gap-2 border-b border-border/50 py-3 sm:mx-5 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <Label htmlFor={`proxy-key-${edition}`} className="text-[13px] leading-4">
            API Key
          </Label>
          <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">
            留空 = 不鉴权；设置后客户端需带 Authorization: Bearer &lt;key&gt;
          </p>
        </div>
        <Input disabled={busy}
          id={`proxy-key-${edition}`}
          type="password"
          value={endpoint.api_key}
          onChange={(e) => onChange({ ...endpoint, api_key: e.target.value })}
          className="h-8 w-full sm:w-56"
          placeholder={t("留空 = 不鉴权")}
        />
      </div>

      <div className="mx-4 border-b border-border/50 py-3 sm:mx-5">
        <div className="flex items-center justify-between gap-2">
          <div className="min-w-0 flex-1">
            <Label className="text-[13px] leading-4">{t("额外 API Key（可限制模型）")}</Label>
            <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">
              给不同客户端 / 人各一把，出问题单独撤销；每把可限定可用模型（支持 * 通配，留空 = 不限）。
              主 Key 仍拥有全权限
            </p>
          </div>
          <Button disabled={busy}
            size="sm"
            variant="outline"
            onClick={() =>
              onChange({
                ...endpoint,
                api_keys: [...(endpoint.api_keys ?? []), { key: "", note: "", models: "" }],
              })
            }
          >
            <Plus />
            {t("添加")}
          </Button>
        </div>
        {(endpoint.api_keys ?? []).map((k, i) => (
          <div key={i} className="mt-2 flex flex-col gap-2 sm:flex-row sm:items-center">
            <Input disabled={busy}
              value={k.note}
              onChange={(e) => {
                const next = [...(endpoint.api_keys ?? [])];
                next[i] = { ...k, note: e.target.value };
                onChange({ ...endpoint, api_keys: next });
              }}
              className="h-8 w-full sm:w-32"
              placeholder={t("备注")}
            />
            <Input disabled={busy}
              value={k.key}
              onChange={(e) => {
                const next = [...(endpoint.api_keys ?? [])];
                next[i] = { ...k, key: e.target.value };
                onChange({ ...endpoint, api_keys: next });
              }}
              className="h-8 w-full sm:flex-1"
              placeholder={t("key（自己起，如 sk-codex-...）")}
            />
            <Input disabled={busy}
              value={k.models}
              onChange={(e) => {
                const next = [...(endpoint.api_keys ?? [])];
                next[i] = { ...k, models: e.target.value };
                onChange({ ...endpoint, api_keys: next });
              }}
              className="h-8 w-full sm:w-56"
              placeholder={t("允许模型，如 deepseek*, *flash（留空不限）")}
            />
            <Button disabled={busy}
              size="icon"
              variant="ghost"
              aria-label={t("删除这把 Key")}
              onClick={() => {
                const next = [...(endpoint.api_keys ?? [])];
                next.splice(i, 1);
                onChange({ ...endpoint, api_keys: next });
              }}
            >
              <Trash2 />
            </Button>
          </div>
        ))}
      </div>

      <div className="mx-4 flex flex-col items-stretch justify-between gap-2 border-b border-border/50 py-3 sm:mx-5 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <Label htmlFor={`proxy-extra-${edition}`} className="text-[13px] leading-4">
            {t("额外放行模型")}
          </Label>
          <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">
            上游列表里没有、但本入口实际可用的模型（逗号分隔）。填进来的会出现在
            /v1/models 里，并跳过「模型属于另一版」的拦截
          </p>
        </div>
        <Input disabled={busy}
          id={`proxy-extra-${edition}`}
          value={endpoint.extra_models}
          onChange={(e) => onChange({ ...endpoint, extra_models: e.target.value })}
          className="h-8 w-full sm:w-56"
          placeholder={t("如 deepseek-v4.1-flash")}
        />
      </div>

      <div className="mx-4 flex flex-col items-stretch justify-between gap-2 border-b border-border/50 py-3 sm:mx-5 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <Label htmlFor={`proxy-alias-${edition}`} className="text-[13px] leading-4">
            {t("模型别名")}
          </Label>
          <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">
            客户端写死的名字 → 上游真实 ID，逗号分隔（如
            gpt-4o=deepseek-v4.1-flash）。命中后先改名再放行，别名会出现在 /v1/models
          </p>
        </div>
        <Input disabled={busy}
          id={`proxy-alias-${edition}`}
          value={endpoint.aliases}
          onChange={(e) => onChange({ ...endpoint, aliases: e.target.value })}
          className="h-8 w-full sm:w-56"
          placeholder="gpt-4o=deepseek-v4.1-flash"
        />
      </div>

      <div className="mx-4 flex flex-col items-stretch justify-between gap-2 border-b border-border/50 py-3 sm:mx-5 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <Label htmlFor={`proxy-floor-${edition}`} className="text-[13px] leading-4">
            {t("积分保护")}
          </Label>
          <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">
            账号剩余积分 ≤ 该值时不再派发请求（0 = 关闭）。余额取「积分统计」最近一次观察值；
            没有观察记录的账号按「未知」放行
          </p>
        </div>
        <Input disabled={busy}
          id={`proxy-floor-${edition}`}
          type="number"
          min={0}
          value={endpoint.min_credits ?? 0}
          onChange={(e) => onChange({ ...endpoint, min_credits: Math.max(0, Number(e.target.value) || 0) })}
          className="h-8 w-full sm:w-56"
          placeholder={t("0 = 关闭")}
        />
      </div>
    </>
  );
}

/** `a=b, c=d` → {a:b, c:d}；等号 / 冒号都能写，空值忽略。 */
function parseAliases(s: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const pair of s.split(/[,，\n]+/)) {
    const parts = pair.split(/[=:：]/, 2);
    const from = parts[0]?.trim();
    const to = parts[1]?.trim();
    if (!pair.trim()) continue;
    if (!from || !to) throw new Error(t("模型别名格式无效，请使用 名称=模型ID"));
    out[from] = to;
  }
  return out;
}

function formatAliases(aliases?: Record<string, string>): string {
  return Object.entries(aliases ?? {})
    .map(([from, to]) => `${from}=${to}`)
    .join(", ");
}

/** 把输入框里的一串模型名拆成数组：逗号 / 顿号 / 空白 / 换行都算分隔符。 */
function parseModels(s: string): string[] {
  return s
    .split(/[,，、\s]+/)
    .map((x) => x.trim())
    .filter(Boolean);
}

function normalizedListen(raw: string, edition: "domestic" | "international"): string {
  const listen = raw.trim() || (edition === "domestic" ? "127.0.0.1:7863" : "127.0.0.1:7864");
  const match = /^(\[[0-9a-f:.]+\]|\d{1,3}(?:\.\d{1,3}){3}):(\d+)$/.exec(listen);
  const validIp = match && (match[1].startsWith("[")
    ? (() => { try { return new URL(`http://${match[1]}`).hostname.startsWith("["); } catch { return false; } })()
    : match[1].split(".").every((part) => Number(part) <= 255 && (part === "0" || !part.startsWith("0"))));
  if (!match || !validIp || Number(match[2]) < 1 || Number(match[2]) > 65535) {
    throw new Error(t("监听地址无效，请填写 IP:端口（1–65535）"));
  }
  return listen;
}

function editionLabelOf(a: AccountMeta): string {
  return t(EDITIONS.find((e) => e.value === (a.edition ?? "domestic"))?.label ?? "国内版");
}

function num(v?: number): string {
  return (v ?? 0).toLocaleString("zh-CN");
}

/** credit 是浮点累加值，直接 String() 会漏出 603.9699999999999 这种尾数，固定三位小数。 */
function num3(v?: number): string {
  return new Intl.NumberFormat("zh-CN", {
    minimumFractionDigits: 3,
    maximumFractionDigits: 3,
  }).format(v ?? 0);
}

/**
 * 一张统计卡片。
 *
 * 🔴 **字号写死，不做任何「按长度分档」** —— 分档就会一排里出现「一张大一张小」，
 * 这个坑踩过两次（先按各卡片自己长度分，改成按整行最长分，都还是会被看成不齐）。
 * 四张统一 18px（`text-lg`）；个别超长的数字靠 `truncate` + `title` 兜底。
 */
function StatCard({ label, value, hint }: { label: string; value: string; hint?: string }) {
  return (
    <div className="min-w-0 rounded-xl border border-border bg-muted/25 px-3 py-3 sm:px-4">
      <div className="truncate text-xs text-muted-foreground">{label}</div>
      <div
        className="mt-1 truncate text-lg font-semibold tabular-nums tracking-tight"
        title={value}
      >
        {value}
      </div>
      {hint ? (
        <div className="mt-0.5 truncate text-[11px] text-muted-foreground/70" title={hint}>
          {hint}
        </div>
      ) : null}
    </div>
  );
}

/** 用量列表统一列网格：名称（自适应）| 请求数 | 输入 tokens | 输出 tokens，表头与行共用。 */
const USAGE_GRID = "grid grid-cols-[minmax(0,1fr)_68px_minmax(88px,116px)_minmax(88px,116px)] items-center gap-3";

function bucketRow(key: string, name: string, b: UsageBucket, badge?: ReactNode) {
  return (
    <div key={key} className={`${USAGE_GRID} px-3 py-2 text-[13px]`}>
      <span className="flex min-w-0 items-center gap-1.5">
        <span className="min-w-0 truncate">{name}</span>
        {badge}
      </span>
      <span className="text-right tabular-nums text-muted-foreground">{num(b.requests)}</span>
      <span className="text-right tabular-nums text-muted-foreground">{num(b.promptTokens)}</span>
      <span className="text-right tabular-nums text-muted-foreground">{num(b.completionTokens)}</span>
    </div>
  );
}

/** 免费模型小标：仅基于上游 /v3/config 的 credits == "x0.00"，不改变任何复制/请求行为。 */
function FreeModelBadge() {
  return (
    <span className="shrink-0 rounded border border-emerald-500/30 bg-emerald-500/10 px-1.5 py-0.5 text-[10px] leading-none text-emerald-600 dark:text-emerald-400">
      {t("免费")}
    </span>
  );
}

/** 模型倍率标签：免费显示「免费」，官方系数估算倍率绿底，纯文案活动显示官方基础倍率并附说明。 */
function CreditTag({ meta, fallbackFree = false }: { meta?: ProxyModelMeta; fallbackFree?: boolean }) {
  if (fallbackFree) return <FreeModelBadge />;
  const effective = meta?.effective_credits === "x0.00" ? meta.credits : meta?.effective_credits ?? meta?.credits;
  if (effective) {
    const discounted = Boolean(meta?.credits && meta.credits !== effective);
    const prefix = meta?.promotion_label ? `${meta.promotion_label}：` : "";
    const hint = meta?.promotion_hint ? `${prefix}${meta.promotion_hint}` : "";
    if (discounted) {
      return (
        <span
          title={[`官方倍率 ${meta?.credits} → 按系数估算 ${effective}`, hint].filter(Boolean).join(" · ")}
          className="shrink-0 rounded border border-emerald-500/30 bg-emerald-500/10 px-1.5 py-0.5 text-[10px] leading-none tabular-nums text-emerald-600 dark:text-emerald-400"
        >
          {effective}
        </span>
      );
    }
    const copyOnly = Boolean(meta?.promotion_hint && meta.promotion_numeric === false);
    return (
      <span
        title={
          copyOnly
            ? `官方基础倍率 ${effective} · ${hint}（官方未提供数值折扣，实际扣费以官方为准）`
            : effective
        }
        className="shrink-0 rounded border border-blue-500/30 bg-blue-500/10 px-1.5 py-0.5 text-[10px] leading-none tabular-nums text-blue-600 dark:text-blue-400"
      >
        {effective}
        {copyOnly ? <span className="ml-1 text-[9px] opacity-80">活动</span> : null}
      </span>
    );
  }
  return null;
}

function sameSelection(a: string[], b: string[]) {
  const uids = new Set(a);
  return uids.size === new Set(b).size && b.every((uid) => uids.has(uid));
}

function expiryThreshold(value: ExpiryDraft["low_credit_threshold"]) {
  if (value === undefined) return DEFAULT_EXPIRY_THRESHOLD;
  const n = Number(value);
  return String(value).trim() && Number.isFinite(n) && n >= 0 ? n : NaN;
}

function validExpiryDeadline(value: string) {
  const date = new Date(value + "T00:00:00Z");
  return /^\d{4}-\d{2}-\d{2}$/.test(value) && Number.isFinite(date.getTime()) && date.toISOString().startsWith(value);
}

function matchesExpiry(result: ExpiryPriorityScanResult | ExpiryPriorityPreview, edition: string, endpoint: ProxyEndpoint) {
  const deadline = endpoint.expiry_priority?.deadline?.trim() ?? "";
  return result.ok && result.deadline?.trim() === deadline &&
    ("edition" in result ? result.edition === edition && result.enabled === Boolean(endpoint.expiry_priority?.enabled) :
      result.key === edition + ":" + deadline) &&
    result.low_credit_threshold === expiryThreshold(endpoint.expiry_priority?.low_credit_threshold) &&
    Array.isArray(result.selected_uids) && sameSelection(result.selected_uids, endpoint.accounts);
}

function snapshotExpiresAt(result: ExpiryPriorityScanResult) {
  return Math.min(result.scanned_at + EXPIRY_SNAPSHOT_TTL_MS, Date.parse(result.deadline + "T23:59:59.999+08:00") + 1);
}

/** 同一临期榜里的账号展示名：优先用账号库里的统一展示名，找不到回退快照里的名字 / uid 前 8 位。 */
function expiryRankName(accounts: AccountMeta[], accountId: string, fallback?: string): string {
  const acc = accounts.find((a) => (a.uid && a.uid === accountId) || a.id === accountId);
  return acc ? displayName(acc) : fallback || accountId.slice(0, 8);
}

/** 临期榜里某个到期日桶的标签：`MM-DD（周X）`，按 Asia/Shanghai 自然日展示。 */
function expiryBucketLabel(dayMs: number): string {
  return new Intl.DateTimeFormat(getLang(), {
    timeZone: "Asia/Shanghai",
    month: "2-digit",
    day: "2-digit",
    weekday: "short",
  }).format(new Date(dayMs));
}

/** 毫秒时间戳 → `YYYY-MM-DD HH:mm`（Asia/Shanghai），用于「扫描于」「最早到期」等提示。 */
function shanghaiDateTime(ms?: number | null): string {
  if (!ms) return "";
  return new Intl.DateTimeFormat(getLang(), {
    timeZone: "Asia/Shanghai",
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  }).format(new Date(ms));
}

/** 临期优先弹窗：从「参与轮转」行右侧按钮打开 —— 开关 + 截止日 + 扫描 + 临期排行榜。 */
function ExpiryPriorityDialog({
  onClose, edition, draft, dirty, result, scanning, busy, error, onChange, onScan, accounts,
}: {
  onClose: () => void;
  edition: "domestic" | "international";
  draft: ExpiryDraft;
  dirty: boolean;
  result: ExpiryPriorityScanResult | null;
  scanning: boolean;
  busy: boolean;
  error: string | null;
  onChange: (patch: Partial<ExpiryDraft>) => void;
  onScan: () => void;
  accounts: AccountMeta[];
}) {
  const ranked = result?.accounts ?? [];
  const rankedWithBuckets = ranked.filter((a) => a.buckets.length > 0);
  const unranked = ranked.length - rankedWithBuckets.length;
  const thresholdValid = Number.isFinite(expiryThreshold(draft.low_credit_threshold));
  const deadlineValid = validExpiryDeadline(draft.deadline?.trim() ?? "");
  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent className="max-h-[85vh] max-w-lg overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{t("临期优先")}</DialogTitle>
          <DialogDescription>
            {t("新会话优先使用最早到期的积分，同一天到期时优先选择积分更多的账号。快照有效期为 5 分钟。")}
          </DialogDescription>
        </DialogHeader>

        <div className="min-w-0 space-y-3">
          <div className="flex items-center justify-between gap-3 rounded-lg border border-border/60 px-3 py-2">
            <Label htmlFor={`proxy-expiry-priority-${edition}`} className="text-[13px] leading-4">
              {t("开启临期优先")}
            </Label>
            <Switch
              id={`proxy-expiry-priority-${edition}`}
              checked={draft.enabled}
              disabled={busy}
              onCheckedChange={(enabled) => onChange({ enabled })}
              aria-label={t("临期优先")}
            />
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="min-w-0 space-y-1">
              <Label htmlFor={`proxy-expiry-deadline-${edition}`}>{t("截止日")}</Label>
              <Input
                id={`proxy-expiry-deadline-${edition}`}
                type="date"
                value={draft.deadline ?? ""}
                disabled={busy}
                onChange={(e) => onChange({ deadline: e.target.value })}
                className="h-8 w-full"
              />
            </div>
            <div className="min-w-0 space-y-1">
              <Label htmlFor={`proxy-expiry-threshold-${edition}`}>{t("积分包余额阈值")}</Label>
              <Input
                id={`proxy-expiry-threshold-${edition}`}
                type="number" min={0} step="any"
                value={draft.low_credit_threshold ?? DEFAULT_EXPIRY_THRESHOLD}
                disabled={busy}
                aria-invalid={!thresholdValid}
                onChange={(e) => onChange({ low_credit_threshold: e.target.value })}
                className="h-8 w-full"
              />
            </div>
          </div>
          <p className="text-xs text-muted-foreground">
            {t("只统计截至当天（北京时间）到期且尚未过期的积分包。单包余额必须大于阈值，设为 0 可计入所有正余额。")}
          </p>
          {!thresholdValid && <p role="alert" className="text-xs text-destructive">{t("积分包余额阈值必须是非负数")}</p>}
          {draft.enabled && !deadlineValid && <p role="alert" className="text-xs text-destructive">{t("请选择有效的截止日期。")}</p>}
          <div className="flex flex-wrap items-center gap-2">
            <Button variant="outline" size="sm" className="h-8 shrink-0" onClick={onScan}
              disabled={busy || scanning || dirty || !draft.enabled || !deadlineValid || !thresholdValid}>
              {scanning ? <Loader2 className="size-3.5 animate-spin" /> : <RefreshCw className="size-3.5" />}
              {t("扫描临期")}
            </Button>
            {dirty && <span className="text-xs text-amber-700 dark:text-amber-400">{t("账号名单或临期设置已修改，请先关闭弹窗并保存，再扫描。")}</span>}
          </div>
          {error && <p role="alert" className="break-words text-xs text-destructive">{error}</p>}
          {result ? (
            <div>
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
                <span>{t("扫描于 {p0}", { p0: shanghaiDateTime(result.scanned_at) })}</span>
                <span>{t("截止 {p0}", { p0: result.deadline })}</span>
                <span>{t("符合条件的账号数：{p0}", { p0: rankedWithBuckets.length })}</span>
                {unranked > 0 && <span>{t("无符合条件积分包的账号数：{p0}", { p0: unranked })}</span>}
              </div>
              {rankedWithBuckets.length === 0 ? (
                <p className="mt-2 rounded-lg border border-border/60 px-3 py-2 text-xs text-muted-foreground">
                  {t("没有符合截止日和阈值的积分包，将按常规顺序轮转")}
                </p>
              ) : (
                <ol className="mt-2 divide-y divide-border/40 overflow-hidden rounded-lg border border-border/60">
                  {rankedWithBuckets.map((acc, idx) => (
                    <li key={acc.account_id} className="flex items-start gap-3 px-3 py-2">
                      <span className="mt-0.5 flex size-5 shrink-0 items-center justify-center rounded-full bg-muted text-[11px] font-medium tabular-nums text-muted-foreground">
                        {idx + 1}
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center justify-between gap-2">
                          <span className="min-w-0 break-words text-[13px] leading-4">
                            {expiryRankName(accounts, acc.account_id, acc.account_name)}
                          </span>
                          <span className="shrink-0 text-xs tabular-nums text-muted-foreground">
                            {t("临期共 {p0}", { p0: num(acc.total_expiring) })}
                          </span>
                        </div>
                        <div className="mt-1 flex flex-wrap gap-1.5">
                          {acc.buckets.map((bucket) => (
                            <span
                              key={bucket.day}
                              className="inline-flex items-center gap-1 rounded border border-border/60 bg-muted/40 px-1.5 py-0.5 text-[11px] leading-4"
                              title={(bucket.packages ?? [])
                                .map((p) => `${p.name} ${num(p.remaining)}`)
                                .join("\n")}
                            >
                              <span className="text-muted-foreground">{expiryBucketLabel(bucket.day)}</span>
                              <span className="tabular-nums font-medium">{num(bucket.total)}</span>
                            </span>
                          ))}
                        </div>
                      </div>
                    </li>
                  ))}
                </ol>
              )}
            </div>
          ) : !dirty && !error && draft.enabled && !scanning ? (
            <p className="text-xs text-muted-foreground">{t("暂无有效快照，请扫描临期积分。")}</p>
          ) : null}
        </div>

        <DialogFooter>
          <Button variant="outline" size="sm" onClick={onClose}>{t("关闭")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export default function ApiProxyPage({
  edition,
}: {
  /** 本页服务哪一版。国内版与国际版是**两个独立页面**，各有自己的监听地址与 API Key。 */
  edition: "domestic" | "international";
}) {
  const [params] = useSearchParams();
  const [cfg, setCfg] = useState<ConfigDraft | null>(null);
  const [accountMode, setAccountMode] = useState<"all" | "selected">("all");
  const [upstreamDirty, setUpstreamDirty] = useState(false);
  const [loadErrors, setLoadErrors] = useState<Partial<Record<"config" | "status" | "accounts" | "usage", string>>>({});
  const [usageLoading, setUsageLoading] = useState(false);
  const busyRef = useRef(false);
  const lifecycle = useRef(0);
  const configEpoch = useRef(0);
  const statusEpoch = useRef(0);
  const accountsEpoch = useRef(0);
  const usageEpoch = useRef(0);
  const [st, setSt] = useState<ProxyStatus | null>(null);
  const [accounts, setAccounts] = useState<AccountMeta[]>([]);
  const [usage, setUsage] = useState<ProxyUsage | null>(null);
  /** 临期积分优先：最近一次扫描结果（排行榜），以及扫描中状态。 */
  const [expiryOpen, setExpiryOpen] = useState(false);
  const [expiryResult, setExpiryResult] = useState<ExpiryPriorityScanResult | null>(null);
  const [expiryScanning, setExpiryScanning] = useState(false);
  const [expiryError, setExpiryError] = useState<string | null>(null);
  const scanPending = useRef(false);
  const previewEpoch = useRef(0);
  /** 参与轮转账号池的「反代在用 / 下一个优选」两个标（只读预览，不触发扫描）。 */
  const [preview, setExpiryPreview] = useState<ExpiryPriorityPreview | null>(null);
  const [expiryPreviewLoading, setExpiryPreviewLoading] = useState(false);
  const expiryEpoch = useRef(0);
  const [saving, setSaving] = useState(false);
  const [resettingUsage, setResettingUsage] = useState(false);
  const [clearOpen, setClearOpen] = useState(false);
  const busy = saving || resettingUsage;
  const [msg, setMsg] = useState<{ type: "ok" | "err"; text: string } | null>(null);
  const [budgetReminder, setBudgetReminder] = useState<{ edition: typeof edition; alerts: ModelBudgetAlert[] } | null>(null);
  const budgetAlertLevels = useRef<Map<string, ModelBudgetAlertLevel>>(new Map());
  // 「获取模型ID」：拉一次模型列表，弹窗展示 + 一键复制
  const [models, setModels] = useState<ProxyModels | null>(null);
  /** 当前选中的页签：配置 / 客户端连接 / 用量 */
  const [tab, setTab] = useState<"settings" | "client" | "usage">("usage");
  const [modelsOpen, setModelsOpen] = useState(false);
  const [modelSearch, setModelSearch] = useState("");
  const [modelFilter, setModelFilter] = useState("all");
  const [importModel, setImportModel] = useState("");
  const [importPending, setImportPending] = useState(false);
  const [saved, setSaved] = useState<{ edition: typeof edition; endpoint: ProxyEndpoint } | null>(null);
  const savedEndpoint = saved?.edition === edition ? saved.endpoint : null;
  const ep = cfg?.[edition];
  const expiryCfg = ep?.expiry_priority ?? { enabled: false, deadline: "" };
  const savedExpiry = savedEndpoint?.expiry_priority;
  const deadline = expiryCfg.deadline?.trim() ?? "";
  const threshold = expiryThreshold(expiryCfg.low_credit_threshold);
  // 自选模式下清空名单并不等于选择所有账号，即使两者都用 [] 表示。
  const expiryDirty = !savedEndpoint || !ep || (accountMode === "selected" && ep.accounts.length === 0) ||
    !sameSelection(ep.accounts, savedEndpoint.accounts) || Boolean(savedExpiry?.enabled) !== expiryCfg.enabled ||
    deadline !== (savedExpiry?.deadline?.trim() ?? "") || threshold !== expiryThreshold(savedExpiry?.low_credit_threshold);
  const scanEndpoint = !expiryDirty && expiryCfg.enabled && validExpiryDeadline(deadline) ? savedEndpoint : null;
  const expiryPreview = preview && savedEndpoint && !expiryDirty && matchesExpiry(preview, edition, savedEndpoint) ? preview : null;
  const [modelsFailed, setModelsFailed] = useState(false);
  const modelsEpoch = useRef(0);
  const [loadingModels, setLoadingModels] = useState(false);
  const [copied, setCopied] = useState<string | null>(null);

  useEffect(() => {
    lifecycle.current += 1;
    setCfg(null); setSt(null); setAccounts([]); setUsage(null); setMsg(null);
    budgetAlertLevels.current = new Map();
    setBudgetReminder(null);
    setExpiryResult(null); setExpiryScanning(false); setExpiryOpen(false); setExpiryPreview(null);
    setExpiryPreviewLoading(false);
    setLoadErrors({}); setClearOpen(false);
    setModels(null); setModelsOpen(false); setImportModel(""); setSaved(null); setCopied(null);
    void loadConfig(); void loadStatus(); void loadAccounts(); void loadUsage();
    // 后台静默预取模型倍率元数据（不弹窗、失败忽略），让用量列表也能直接显示估算倍率。
    void fetchModels(params.get("models") === "1");
    // 🔴 依赖 `edition`，不能是空数组。
    //
    // 国内版与国际版是**同一个组件**（只换 `edition` prop）挂在两个路由上：
    // `/api-proxy/domestic` 与 `/api-proxy/international`。React 在路由切换时
    // 会**复用同一个实例**（同类型同位置）⇒ 空依赖的 effect 不会再跑，
    // 于是切过去看到的还是上一版的数据，必须手点「刷新」才对 —— 用户实测就是这个症状。
    // eslint-disable-next-line react-hooks/exhaustive-deps
    return () => { lifecycle.current += 1; };
  }, [edition]);

  // 保存、切换版本或修改名单时终止旧的预览。轮询与手动刷新都只接受最后一次请求。
  const refreshExpiryPreview = useCallback(async (manual = false) => {
    if (!savedEndpoint || expiryDirty) return;
    const run = ++previewEpoch.current;
    setExpiryPreviewLoading(manual);
    try {
      const res = await api.getProxyExpiryPriorityPreview(edition);
      if (run !== previewEpoch.current) return;
      if (!matchesExpiry(res, edition, savedEndpoint)) throw new Error(t("临期设置或账号名单不匹配，请刷新页面。"));
      setExpiryPreview(res);
      if (manual) toast.success(t("刷新成功"));
    } catch (e) {
      if (run !== previewEpoch.current) return;
      setExpiryPreview(null);
      if (manual) toast.error(t("刷新失败"), { description: api.asError(e) });
    } finally {
      if (run === previewEpoch.current) setExpiryPreviewLoading(false);
    }
  }, [edition, savedEndpoint, expiryDirty]);

  useLayoutEffect(() => {
    setExpiryPreview(null);
    setExpiryPreviewLoading(false);
    const tick = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      void refreshExpiryPreview();
    };
    tick();
    const refresh = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      tick();
      if (!busyRef.current) void loadUsage();
    };
    const timer = window.setInterval(refresh, 15_000);
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", refresh);
    return () => {
      ++previewEpoch.current;
      if (typeof window !== "undefined") window.clearInterval(timer);
      if (typeof document !== "undefined") document.removeEventListener("visibilitychange", refresh);
    };
  }, [refreshExpiryPreview]);

  function loadError(area: keyof typeof loadErrors, error?: unknown) {
    setLoadErrors((prev) => ({ ...prev, [area]: error === undefined ? undefined : api.asError(error) }));
  }
  /** 用量记录只有 uid/nickname：从本页已加载的账号元数据补上备注+脱敏手机号，找不到则原样回退。 */
  function usageAccountLabel(uid: string, nickname?: string) {
    const acc = editionAccounts.find((a) => (a.uid && a.uid === uid) || a.id === uid);
    return acc ? displayName(acc) : nickname || uid.slice(0, 8);
  }
  const catalog = models?.editions.find(group => group.edition === edition);
  const modelMetaById = catalog?.modelsMeta ?? {};
  const routingDirty = JSON.stringify(ep?.model_routing) !== JSON.stringify(savedEndpoint?.model_routing);
  const search = modelSearch.trim().toLowerCase();
  const filteredModels = (catalog?.models ?? []).filter(id => {
    const meta = modelMetaById[id];
    if (search && ![id, meta?.name, meta?.alias_of].some(value => value?.toLowerCase().includes(search))) return false;
    switch (modelFilter) {
      case "cloud": return !meta?.local && !meta?.virtual;
      case "local": return meta?.local;
      case "virtual": return meta?.virtual;
      case "free": return meta?.free;
      case "tools": return meta?.supports_tool_call;
      case "images": return meta?.supports_images;
      case "reasoning": return meta?.supports_reasoning;
      default: return true;
    }
  });
  /** 冻结恢复时间：当天只显示 HH:mm，同年跨天补 MM-DD，跨年补完整日期。 */
  function formatResumeTime(ms: number) {
    const d = new Date(ms);
    const now = new Date();
    const pad = (n: number) => String(n).padStart(2, "0");
    const clock = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
    const sameYear = d.getFullYear() === now.getFullYear();
    if (!sameYear) return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${clock}`;
    const sameDay = d.getMonth() === now.getMonth() && d.getDate() === now.getDate();
    return sameDay ? clock : `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${clock}`;
  }
  function isFreeModel(id: string) {
    return modelMetaById[id]?.free === true;
  }
  async function loadConfig() {
    const run = ++configEpoch.current, life = lifecycle.current;
    try {
      const c = await api.getProxyConfig(true);
      if (life !== lifecycle.current || run !== configEpoch.current) return;
      setCfg({ ...c, domestic: endpointDraft(c.domestic), international: endpointDraft(c.international) });
      setSaved({ edition, endpoint: c[edition] });
      setAccountMode(c[edition].accounts.length ? "selected" : "all");
      setUpstreamDirty(false); loadError("config");
    } catch (e) { if (life === lifecycle.current && run === configEpoch.current) loadError("config", e); }
  }
  async function loadStatus() {
    const run = ++statusEpoch.current, life = lifecycle.current;
    try {
      const value = await api.getProxyStatus();
      if (life === lifecycle.current && run === statusEpoch.current) { setSt(value); loadError("status"); }
    } catch (e) {
      if (life === lifecycle.current && run === statusEpoch.current) { setSt(null); loadError("status", e); }
    }
  }
  async function loadAccounts() {
    const run = ++accountsEpoch.current, life = lifecycle.current;
    try {
      const value = await api.getAccounts();
      if (life === lifecycle.current && run === accountsEpoch.current) { setAccounts(value.accounts); loadError("accounts"); }
    } catch (e) { if (life === lifecycle.current && run === accountsEpoch.current) loadError("accounts", e); }
  }
  function syncBudgetReminder(value: ProxyUsage) {
    const snapshot = value.modelBudgets;
    if (!snapshot || snapshot.edition !== edition || snapshot.error) return;
    const { active, fresh } = reconcileModelBudgetAlerts(snapshot.entries, budgetAlertLevels.current);
    budgetAlertLevels.current = active;
    if (fresh.length) {
      setBudgetReminder({ edition, alerts: fresh });
      return;
    }
    setBudgetReminder(current => current?.edition === edition && current.alerts.some(item => active.get(item.key) === item.level)
      ? current : null);
  }
  async function loadUsage() {
    const run = ++usageEpoch.current, life = lifecycle.current;
    setUsageLoading(true);
    loadError("usage");
    try {
      const value = await api.getProxyUsage(edition);
      if (life === lifecycle.current && run === usageEpoch.current) {
        setUsage(value);
        syncBudgetReminder(value);
        loadError("usage");
      }
    } catch (e) { if (life === lifecycle.current && run === usageEpoch.current) loadError("usage", e); }
    finally { if (life === lifecycle.current && run === usageEpoch.current) setUsageLoading(false); }
  }

  async function save() {
    if (!cfg || busyRef.current) return;
    busyRef.current = true;
    setSaving(true); setMsg(null);
    const life = lifecycle.current;
    try {
      if (accountMode === "selected" && !cfg[edition].accounts.length) {
        throw new Error(t("自选模式下至少选择一个账号，或明确切换为全部账号"));
      }
      const { expiry_priority: priority, ...draft } = cfg[edition];
      const normalizedModelBudgets = normalizeModelBudgetRules(draft.model_budgets ?? []);
      const budgetError = validateModelBudgetRules(normalizedModelBudgets);
      if (budgetError) throw new Error(budgetError);
      const routing = draft.model_routing;
      if (routing?.mode === "local" && !routing.ollama && !routing.lmstudio) {
        throw new Error(t("纯本地模式请至少启用一项本机服务"));
      }
      // 临期优先：老配置里可能没有这个字段；只有草稿本来就有才归一化写回，避免给旧配置硬塞默认字段。
      const expiryPriority = priority
        ? {
            enabled: Boolean(priority.enabled),
            deadline,
            ...(priority.low_credit_threshold === undefined ? {} : { low_credit_threshold: threshold }),
          }
        : null;
      if (!Number.isFinite(threshold)) throw new Error(t("积分包余额阈值必须是非负数"));
      if (expiryPriority?.enabled && !validExpiryDeadline(deadline)) {
        throw new Error(t("已开启临期优先，请先选择截止日（YYYY-MM-DD）"));
      }
      const snapshot: ProxyEndpoint = {
        ...draft,
        ...(expiryPriority ? { expiry_priority: expiryPriority } : {}),
        listen: normalizedListen(draft.listen, edition),
        accounts: accountMode === "all" ? [] : [...draft.accounts],
        aliases: parseAliases(draft.aliases), extra_models: parseModels(draft.extra_models),
        api_keys: draft.api_keys.map((key) => ({ ...key, models: parseModels(key.models) })),
        ...(draft.model_budgets !== undefined ? { model_budgets: normalizedModelBudgets } : {}),
      };
      const res = upstreamDirty
        ? await api.saveProxyEditionConfig(edition, snapshot, cfg.upstream_proxy?.trim() || null)
        : await api.saveProxyEditionConfig(edition, snapshot);
      if (life !== lifecycle.current) return;
      const outcome = res.endpoints?.find((ep) => ep.edition === edition);
      if (!res.ok || !outcome) throw new Error(t("保存结果缺少当前版本的生效状态，请刷新状态确认"));
      const applied = { ...snapshot, listen: res.listen ?? snapshot.listen, importRevision: res.importRevision };
      setCfg((prev) => prev ? { ...prev, [edition]: endpointDraft(applied) } : prev);
      setSaved({ edition, endpoint: applied });
      setModels(null);
      void fetchModels(false);
      setUpstreamDirty(false);
      const failed = res.endpoints.filter((ep) => !ep.ok);
      if (failed.length) {
        setMsg({ type: "err", text: failed.map((ep) => t("已保存，但{p0}入口未启动：{p1}", { p0: ep.label || ep.edition, p1: ep.error ?? t("未知原因") })).join("；") });
      } else {
        setMsg({ type: "ok", text: t("已保存并生效") });
      }
      await loadStatus();
      // Re-read the saved rules immediately so the progress panel does not
      // claim the just-saved configuration is still an unsaved draft.
      void loadUsage();
    } catch (e) { if (life === lifecycle.current) setMsg({ type: "err", text: api.asError(e) }); }
    finally { busyRef.current = false; setSaving(false); }
  }

  function toggleAccount(uid: string, on: boolean) {
    if (busyRef.current) return;
    setAccountMode("selected");
    const next = new Set(ep?.accounts ?? []);
    if (on) next.add(uid);
    else next.delete(uid);
    patchEndpoint({ accounts: Array.from(next) });
  }

  /** 拉一次可用模型列表：优先问本机反代，拿不到再直连上游。 */
  async function fetchModels(open = true) {
    const run = ++modelsEpoch.current, life = lifecycle.current;
    const current = () => life === lifecycle.current && run === modelsEpoch.current;
    setLoadingModels(true);
    setModelsFailed(false);
    if (open) setMsg(null);
    try {
      // 只拉本页这一版的模型 —— 另一版的模型在这个入口上用不了，列出来只会误导。
      const res = await api.getProxyModels(edition);
      if (!current()) return;
      setModels(res);
      setModelsFailed(!!res.editions.find(group => group.edition === edition)?.error);
      if (open) {
        setModelSearch("");
        setModelFilter("all");
        setModelsOpen(true);
      }
    } catch (e) {
      if (!current()) return;
      setModels(null);
      setModelsFailed(true);
      if (open) setMsg({ type: "err", text: api.asError(e) });
    } finally {
      if (current()) setLoadingModels(false);
    }
  }

  async function copyText(text: string, key: string) {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(key);
      setTimeout(() => setCopied((cur) => (cur === key ? null : cur)), 1600);
    } catch {
      toast.error(t("复制失败"), { description: t("可以手动选中后 Ctrl+C") });
    }
  }

  const label = edition === "domestic" ? "国内版" : "国际版";
  const epStatus = st?.endpoints.find((e) => e.edition === edition);
  const desktopImport = api.isDesktop() && !api.isDemoMode();
  /** 本页只关心**这一版**的账号 —— 另一版的号在这个入口上根本用不了。 */
  const editionAccounts = accounts.filter((a) => (a.edition ?? "domestic") === edition);
  const allAccounts = accountMode === "all";
  const groups = groupAccounts(editionAccounts);

  /** 改本页那个入口的字段。
   *
   * 两个入口是独立的，写回时必须指明改的是哪一边。用 `{ ...cfg, [edition]: ... }`
   * 这种计算属性在 TS 里会退化成索引签名、丢掉类型，所以显式分两支写。
   */
  function patchEndpoint(patch: Partial<EndpointDraft>) {
    if (busyRef.current) return;
    setCfg((prev) =>
      prev
        ? {
            ...prev,
            domestic: edition === "domestic" ? { ...prev.domestic, ...patch } : prev.domestic,
            international:
              edition === "international"
                ? { ...prev.international, ...patch }
                : prev.international,
          }
        : prev,
    );
  }

  // 快照读取和手动扫描共用请求序号，慢读取不能覆盖新扫描。关闭、改动或切版也使旧请求失效。
  useLayoutEffect(() => {
    setExpiryError(null);
    setExpiryScanning(false);
    if (!scanEndpoint) setExpiryResult(null);
    if (!expiryOpen || !scanEndpoint) return;
    const run = ++expiryEpoch.current;
    void api.getProxyExpiryPrioritySnapshot(edition, deadline).then((result) => {
      if (run !== expiryEpoch.current) return;
      if (result && !matchesExpiry(result, edition, scanEndpoint)) {
        setExpiryResult(null);
        throw new Error(t("临期设置或账号名单不匹配，请刷新页面。"));
      }
      setExpiryResult(result);
    }).catch((e) => {
      if (run === expiryEpoch.current) setExpiryError(t("读取快照失败：{p0}", { p0: api.asError(e) }));
    });
    return () => {
      ++expiryEpoch.current;
      scanPending.current = false;
    };
  }, [expiryOpen, scanEndpoint, edition, deadline]);

  // 即使弹窗一直开着，也不能把超过 5 分钟的旧榜当作有效快照。
  useEffect(() => {
    if (!expiryResult) return;
    const remaining = snapshotExpiresAt(expiryResult) - Date.now();
    const timer = window.setTimeout(() => {
      setExpiryResult((prev) => prev === expiryResult ? null : prev);
    }, Math.max(0, remaining));
    return () => window.clearTimeout(timer);
  }, [expiryResult]);

  async function scanExpiryPriority() {
    if (!expiryOpen || !scanEndpoint || busyRef.current || scanPending.current) return;
    const run = ++expiryEpoch.current;
    scanPending.current = true;
    setExpiryScanning(true);
    setExpiryError(null);
    try {
      const result = await api.scanProxyExpiryPriority(edition, deadline, scanEndpoint.accounts, threshold);
      if (run !== expiryEpoch.current) return;
      if (!matchesExpiry(result, edition, scanEndpoint)) throw new Error(t("临期设置或账号名单不匹配，请刷新页面。"));
      setExpiryResult(result);
      void refreshExpiryPreview();
    } catch (e) {
      if (run === expiryEpoch.current) setExpiryError(t("扫描失败，快照未更新：{p0}", { p0: api.asError(e) }));
    } finally {
      if (run === expiryEpoch.current) {
        scanPending.current = false;
        setExpiryScanning(false);
      }
    }
  }

  const expiryButton = (
    <Button variant={expiryCfg.enabled ? "default" : "outline"} size="sm" className="h-8" disabled={busy}
      onClick={() => setExpiryOpen(true)} title={t("指定截止日前到期的积分优先使用（点此设置截止日并扫描）")}>
      <CalendarClock className="size-3.5" />
      {t("临期优先")}
    </Button>
  );

  function setUpstreamProxy(value: string) {
    if (busyRef.current) return;
    setCfg((prev) => prev ? { ...prev, upstream_proxy: value } : prev);
    setUpstreamDirty(true);
  }
  function setAllAccounts(on: boolean) {
    if (busyRef.current) return;
    setAccountMode(on ? "all" : "selected");
    patchEndpoint({ accounts: on ? [] : editionAccounts.map((a) => a.uid).filter((uid): uid is string => !!uid) });
  }
  function selectProxyGroup() {
    if (busyRef.current) return;
    setAccountMode("selected");
    patchEndpoint({ accounts: editionAccounts.filter((a) => a.group === "proxy").map((a) => a.uid).filter((uid): uid is string => !!uid) });
  }
  function requestClearUsage() {
    if (!busyRef.current) setClearOpen(true);
  }
  async function onResetUsage() {
    if (busyRef.current || !clearOpen) return;
    busyRef.current = true; setResettingUsage(true);
    const life = lifecycle.current;
    ++usageEpoch.current;
    try {
      await api.resetProxyUsage(edition);
      if (life !== lifecycle.current) return;
      setClearOpen(false);
      setMsg({ type: "ok", text: t("本页的用量统计已清空") });
      await loadUsage();
    } catch (e) { if (life === lifecycle.current) setMsg({ type: "err", text: api.asError(e) }); }
    finally { busyRef.current = false; setResettingUsage(false); }
  }
  async function copyBudgetReminder() {
    try {
      await copyToClipboard(t(MODEL_BUDGET_HANDOFF_PROMPT));
      toast.success(t("交接提醒已复制"));
    } catch (error) {
      toast.error(t("复制交接提醒失败"), { description: api.asError(error) });
    }
  }
  const budgetSnapshot = usage?.modelBudgets?.edition === edition ? usage.modelBudgets : null;
  const budgetAvailability: ModelBudgetAvailability = loadErrors.usage
    ? "error"
    : !usage
      ? "loading"
      : usage.modelBudgets === undefined
        ? "unsupported"
        : budgetSnapshot
          ? "ready"
          : "mismatch";
  const budgetDirty = Boolean(!usageLoading && budgetSnapshot && budgetAvailability === "ready" && !budgetSnapshot.error &&
    modelBudgetRulesKey(ep?.model_budgets ?? []) !== modelBudgetRulesKey(budgetSnapshot.rules));
  const currentBudgetReminder = budgetReminder?.edition === edition ? budgetReminder.alerts : null;
  const budgetPausedAlerts = currentBudgetReminder?.filter(alert => alert.level === "paused").length ?? 0;

  return (
    <div className="mx-auto min-w-0 w-full max-w-3xl px-4 py-6 sm:px-6 sm:py-8">
      <header className="mb-8 sm:mb-10">
        <h1 className="text-[28px] font-semibold tracking-tight">{label} API 反代</h1>
        <p className="mt-2 text-sm leading-6 text-muted-foreground">
          把 Switch 里的{label}账号包装成本机 OpenAI 兼容接口（<code className="rounded bg-muted px-1 py-0.5">/v1/chat/completions</code>{t("），任何支持 OpenAI SDK 的客户端都能用。")}
        </p>
      </header>

      {Object.entries(loadErrors).map(([area, error]) => error ? (
        <Alert key={area} className="mb-3">
          <AlertDescription className="flex items-center justify-between gap-3">
            <span>{t("加载失败")} · {area}: {error}</span>
            <Button disabled={busy} size="sm" variant="outline" onClick={() => {
              if (busyRef.current) return;
              return area === "config" ? loadConfig() : area === "status" ? loadStatus() : area === "accounts" ? loadAccounts() : loadUsage();
            }}>{t("重试")}</Button>
          </AlertDescription>
        </Alert>
      ) : null)}

      {currentBudgetReminder && currentBudgetReminder.length > 0 && (
        <Alert role="region" aria-label={t("预算提醒")} variant="warning" className="mb-3">
          <AlertDescription className="flex min-w-0 flex-wrap items-center justify-between gap-3">
            <span role="status" aria-live="polite" className="min-w-0 flex-1 leading-5">
              {budgetPausedAlerts > 0
                ? t("有 {count} 个账号模型条目已达到预算暂停条件，请先保存工作并更新项目日志和交接文档。", { count: currentBudgetReminder.length })
                : t("有 {count} 个账号模型条目已接近预算上限，请及时保存工作并更新项目日志和交接文档。", { count: currentBudgetReminder.length })}
            </span>
            <span className="flex shrink-0 flex-wrap gap-2">
              <Button type="button" size="sm" variant="outline" onClick={() => setTab("usage")}>{t("查看预算")}</Button>
              <Button type="button" size="sm" variant="outline" onClick={() => { void copyBudgetReminder(); }}>{t("复制交接提醒")}</Button>
              <Button type="button" size="sm" variant="ghost" aria-label={t("关闭预算提醒")} onClick={() => setBudgetReminder(null)}>{t("知道了")}</Button>
            </span>
          </AlertDescription>
        </Alert>
      )}

      <Tabs value={tab} onValueChange={(v) => setTab(v as "settings" | "client" | "usage")} className="gap-4">
        <TabsList>
          <TabsTrigger value="usage">{t("用量")}</TabsTrigger>
          <TabsTrigger value="settings">{t("配置")}</TabsTrigger>
          <TabsTrigger value="client">{t("客户端连接")}</TabsTrigger>
        </TabsList>

        <TabsContent value="settings">
      <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
        <CardContent className="space-y-0 p-0">
          {cfg ? (
            <>
              <fieldset disabled={busy} className="min-w-0">
              <EndpointSection
                disabled={busy}
                edition={edition}
                endpoint={cfg[edition]}
                status={epStatus}
                onChange={patchEndpoint}
              />
              <ModelCenter
                routing={cfg[edition].model_routing}
                catalog={catalog}
                busy={busy}
                loading={loadingModels}
                failed={modelsFailed}
                dirty={routingDirty}
                onChange={model_routing => patchEndpoint({ model_routing })}
                onBrowse={() => void fetchModels()}
              />
              <ModelBudgetSettings rules={ep?.model_budgets ?? []} busy={busy}
                onChange={model_budgets => patchEndpoint({ model_budgets })} />

              {/* 出网代理：反代请求上游时走它。留空 = 直连（且不跟随系统环境变量代理）。
                  社区实现（buddy-proxy / workbuddy2api-hub）都做了「固定出口」，
                  直连线路一抖就会整片 502，这里给一个显式出口开关。 */}
              <div className="mx-4 border-b border-border/50 py-3 sm:mx-5">
                <div className="flex items-start justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="text-[13px] font-medium leading-4">{t("出网代理")}</div>
                    <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">
                      {t("反代请求上游时走这个代理。")}<span className="font-medium text-foreground">留空 = 直连</span>
                      {t("，且不会跟随系统环境变量里的 HTTP_PROXY。")}
                      {t("此设置由两版共享；保存仅应用本版，另一版下次应用配置时生效。")}
                    </p>
                  </div>
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={busy}
                    className="h-8 shrink-0"
                    onClick={() =>
                      setUpstreamProxy("http://127.0.0.1:7897")
                    }
                  >
                    {t("填 7897")}
                  </Button>
                </div>
                <Input
                  disabled={busy}
                  className="mt-2 h-8 font-mono text-xs"
                  value={cfg.upstream_proxy ?? ""}
                  onChange={(e) => setUpstreamProxy(e.target.value)}
                  placeholder={t("http://127.0.0.1:7897（留空则直连）")}
                />
              </div>

              <div className="mx-4 flex items-center justify-between gap-3 border-b border-border/50 py-3 sm:mx-5">
                <div className="min-w-0 flex-1">
                  <div className="text-[13px] font-medium leading-4">{t("使用全部账号")}</div>
                  <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">
                    {t("关闭后按分组挑选；建议给桌面端留 1~2 个号不参与反代")}
                  </p>
                </div>
                {allAccounts && expiryButton}
                <Switch
                  disabled={busy}
                  id="proxy-all"
                  checked={allAccounts}
                  onCheckedChange={setAllAccounts}
                  aria-label={t("使用全部账号")}
                />
              </div>

              {!allAccounts ? (
                <div className="mx-4 my-3 space-y-3 sm:mx-5">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="text-xs text-muted-foreground">
                      {t("参与轮转")} <span className="font-medium text-foreground">{ep?.accounts.length ?? 0}</span> / {editionAccounts.length}
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      {expiryButton}
                      <Button
                        variant="outline"
                        size="sm"
                        className="h-8"
                        onClick={selectProxyGroup}
                        disabled={busy || !editionAccounts.some((a) => a.group === "proxy")}
                      >
                        <Users className="size-3.5" />
                        {t("只选「反代API」分组")}
                      </Button>
                      {expiryCfg.enabled ? (
                        <Button
                          variant="outline"
                          size="icon"
                          className="size-8"
                          onClick={() => void refreshExpiryPreview(true)}
                          disabled={busy || expiryDirty || expiryPreviewLoading}
                          title={t("刷新「反代在用 / 下一个优选」标识")}
                          aria-label={t("刷新选中状态标识")}
                        >
                          <RefreshCw className={cn("size-3.5", expiryPreviewLoading && "animate-spin")} />
                        </Button>
                      ) : null}
                    </div>
                  </div>

                  {groups.map((g) => (
                    <div key={g.key} className="overflow-hidden rounded-lg border border-border/60">
                      <div className="flex items-center justify-between gap-2 border-b border-border/40 bg-muted/40 px-3 py-1.5">
                        <span className="text-xs font-medium text-muted-foreground">{g.label}</span>
                        <span className="text-xs text-muted-foreground/60">{g.items.length} 个</span>
                      </div>
                      <div className="divide-y divide-border/40">
                        {g.items.map((a) => {
                          const uid = a.uid ?? "";
                          const activeModels =
                            expiryPreview?.active
                              ?.filter((x) => x.uid === uid)
                              .map((x) => x.model) ?? [];
                          const frozenList = expiryPreview?.frozen?.[uid] ?? [];
                          const frozenNames = new Set(frozenList.map((f) => f.model));
                          const modelChips: {
                            key: string;
                            model: string;
                            frozen: ExpiryPriorityFrozenModel | null;
                          }[] = [
                            ...activeModels
                              .filter((m) => !frozenNames.has(m))
                              .map((m) => ({ key: `active-${m}`, model: m, frozen: null })),
                            ...frozenList.map((f) => ({ key: `frozen-${f.model}`, model: f.model, frozen: f })),
                          ];
                          return (
                            <div key={a.id} className="flex items-center justify-between gap-3 px-3 py-2">
                              <div className="flex min-w-0 flex-1 items-center justify-between gap-3">
                                <div className="min-w-0 flex-1">
                                  <div className="flex items-center gap-1.5">
                                    <span className="truncate text-[13px] leading-4">
                                      {displayName(a)}
                                    </span>
                                    {!g.byEdition ? (
                                      <Badge
                                        variant="secondary"
                                        className="h-4 shrink-0 border-0 px-1 text-[10px] leading-4"
                                      >
                                        {editionLabelOf(a)}
                                      </Badge>
                                    ) : null}
                                  </div>
                                  {a.needsRelogin ? (
                                    <div className="text-xs text-amber-600">{t("需要重新登录，不会参与")}</div>
                                  ) : null}
                                </div>
                                {modelChips.length > 0 ||
                                (expiryPreview?.enabled === true && uid && uid === expiryPreview.next_uid) ? (
                                  <div className="flex shrink-0 flex-col items-start gap-0.5">
                                    {expiryPreview?.enabled === true && uid && uid === expiryPreview.next_uid ? (
                                      <Badge
                                        variant="secondary"
                                        className="h-4 shrink-0 gap-0.5 border-0 bg-amber-500/15 px-1 text-[10px] leading-4 text-amber-800 dark:text-amber-300"
                                        title={t("临期优先快照下，下一个新会话预计优先选用此账号（已排除所有在用账号）")}
                                      >
                                        <ArrowRight className="size-2.5" />
                                        {t("下一个优选")}
                                      </Badge>
                                    ) : null}
                                    {modelChips.map((c) => (
                                      <span key={c.key} className="inline-flex shrink-0 items-center">
                                        {c.frozen ? (
                                          (() => {
                                            const resumeAt =
                                              c.frozen.resumeAtMs ?? Date.now() + c.frozen.remainingMs;
                                            return (
                                              <span
                                                className="rounded bg-rose-500/10 px-1 text-[11px] leading-4 text-rose-700 dark:text-rose-300"
                                                title={t("该模型用量已用满，预计 {p0} 恢复", {
                                                  p0: new Date(resumeAt).toLocaleString(getLang()),
                                                })}
                                              >
                                                [{c.model}] · {formatResumeTime(resumeAt)} {t("恢复")}
                                              </span>
                                            );
                                          })()
                                        ) : (
                                          <span
                                            className="rounded bg-emerald-500/10 px-1 text-[11px] leading-4 text-emerald-700 dark:text-emerald-300"
                                            title={t("该入口最近 {p0} 秒内反代请求正在使用此模型", {
                                              p0: Math.round((expiryPreview?.active_window_ms ?? 90_000) / 1000),
                                            })}
                                          >
                                            [{c.model}]
                                          </span>
                                        )}
                                      </span>
                                    ))}
                                  </div>
                                ) : null}
                              </div>
                              <Switch
                                checked={(ep?.accounts ?? []).includes(uid)}
                                onCheckedChange={(v) => toggleAccount(uid, v)}
                                disabled={busy || !uid}
                                aria-label={t("参与反代")}
                              />
                            </div>
                          );
                        })}
                        {g.items.length === 0 ? (
                          <div className="px-3 py-2 text-xs text-muted-foreground/70">
                            {g.byEdition
                              ? t("当前版本没有云端账号。本机模型无需云端账号。")
                              : t("没有账号")}
                          </div>
                        ) : null}
                      </div>
                    </div>
                  ))}
                </div>
              ) : null}

              <div className={cn("mx-4 flex items-center justify-between gap-3 py-3 sm:mx-5", allAccounts && "border-t border-border/50")}>
                <div className="min-w-0 flex-1 text-xs leading-5 text-muted-foreground/80">
                  {epStatus?.running ? (
                    <>
                      运行中 · OpenAI 基址{" "}
                      <code className="rounded bg-muted px-1 py-0.5">http://{epStatus.listen}/v1</code>
                    </>
                  ) : (
                    <>未运行{ep?.enabled ? t("（点击保存后启动）") : ""}</>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => void fetchModels()}
                    disabled={busy || loadingModels || routingDirty}
                    title={t("拉一次可用模型列表，客户端 model 字段照着填")}
                  >
                    {loadingModels ? (
                      <Loader2 className="size-3.5 animate-spin" />
                    ) : (
                      <ListPlus className="size-3.5" />
                    )}
                    获取模型ID
                  </Button>
                  <Button size="sm" onClick={save} disabled={busy}>
                    {saving ? <Loader2 className="size-3.5 animate-spin" /> : <Save className="size-3.5" />}
                    保存
                  </Button>
                </div>
              </div>
              </fieldset>
            </>
          ) : (
            <div className="px-5 py-6 text-sm text-muted-foreground">{t("加载中…")}</div>
          )}

          {msg ? (
            <Alert variant={msg.type === "err" ? "destructive" : "default"} className="!w-auto mx-4 my-4 sm:mx-5">
              <AlertDescription>{msg.text}</AlertDescription>
            </Alert>
          ) : null}
        </CardContent>
      </Card>
        </TabsContent>

        {/* Preserve the selected model and the in-flight write guard across tab switches. */}
        <TabsContent value="client" forceMount hidden={tab !== "client"} className="space-y-4">
          {savedEndpoint && ep && (
            <AgentImport
              key={edition}
              edition={edition}
              endpoint={savedEndpoint}
              catalog={catalog}
              selected={importModel}
              setSelected={setImportModel}
              pending={importPending}
              setPending={setImportPending}
              running={!!epStatus?.running && epStatus.listen === savedEndpoint.listen && savedEndpoint.enabled}
              dirty={busy || upstreamDirty || (!allAccounts && !ep.accounts.length) || JSON.stringify(ep) !== JSON.stringify(endpointDraft(savedEndpoint))}
              loading={loadingModels}
              refresh={() => { void fetchModels(false); void loadStatus(); }}
              configure={() => setTab("settings")}
            />
          )}
          {modelsFailed && <p role="alert" className="text-xs text-destructive">{t("获取模型失败，请刷新模型。")}</p>}
      <section aria-labelledby={`proxy-client-settings-${edition}`}>
        <Card className="min-w-0 rounded-xl shadow-none">
          <CardContent className="p-4 sm:p-5">
            <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
              <div className="min-w-0">
                <h2 id={`proxy-client-settings-${edition}`} className="text-sm font-semibold">
                  {t("客户端连接参数")}
                </h2>
                <p className="mt-1 text-xs leading-5 text-muted-foreground">
                  {t("复制本页当前编辑值；API Key 会以明文写入剪贴板。未保存的监听地址需要先保存反代后才能连接。")}
                </p>
              </div>
              <Button
                variant="outline"
                size="sm"
                className="shrink-0"
                disabled={busy || !ep?.listen.trim()}
                onClick={() => {
                  if (!ep) return;
                  void copyText(JSON.stringify({
                    base_url: `http://${ep.listen.trim()}/v1`,
                    api_key: ep.api_key,
                  }, null, 2), `connection-${edition}`);
                }}
              >
                {copied === `connection-${edition}` ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                {copied === `connection-${edition}` ? t("已复制") : t("复制连接参数")}
              </Button>
            </div>

            {ep ? (
              <div className="mt-3 grid gap-2 rounded-lg bg-muted/50 px-3 py-2 text-xs sm:grid-cols-2">
                <div className="min-w-0">
                  <span className="mr-2 text-muted-foreground">base_url</span>
                  <code className="break-all">http://{ep.listen.trim()}/v1</code>
                </div>
                <div>
                  <span className="mr-2 text-muted-foreground">api_key</span>
                  <span>{ep.api_key ? t("已设置（复制时包含）") : t("未设置")}</span>
                </div>
              </div>
            ) : null}

            <p className="mt-3 text-xs leading-5 text-muted-foreground">
              {t("此操作仅复制连接参数，不会修改客户端文件。当前仓库未验证 WorkBuddy、WorkBuddy AI 或 CodeBuddy 的反代配置路径与字段，因此不会猜测或自动导入；请只在目标客户端官方文档明确支持自定义 API 基址和密钥时手动粘贴。此设置不伪装客户端身份，也不保证账号不会被风控或封禁。")}
            </p>
          </CardContent>
        </Card>
      </section>
        </TabsContent>

        <TabsContent value="usage">
          <ModelBudgetUsage snapshot={budgetSnapshot}
            accountLabel={uid => usageAccountLabel(uid)} loading={usageLoading}
            availability={budgetAvailability} loadError={loadErrors.usage} dirty={budgetDirty}
            onRefresh={() => { if (!busyRef.current) void loadUsage(); }} />
      <section aria-labelledby="proxy-usage-title">
        <div className="mb-3 flex items-center justify-between gap-3">
          <div>
            <h2 id="proxy-usage-title" className="text-base font-semibold tracking-tight">{t("反代用量")}</h2>
            <p className="mt-1 text-xs text-muted-foreground">{t("只统计经过本接口的请求，存在本地 proxy-usage.json 里")}</p>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            <Button
              variant="ghost"
              size="sm"
              className="h-8 px-2.5"
              onClick={() => { if (!busyRef.current) return loadUsage(); }}
              disabled={busy}
              aria-label={t("刷新用量")}
            >
              <RefreshCw className={cn("size-3.5", usageLoading && "animate-spin")} />
              {t("刷新")}
            </Button>
            <Button
              variant="ghost"
              size="sm"
              className="h-8 px-2.5 text-destructive"
              onClick={requestClearUsage}
              disabled={busy}
            >
              {resettingUsage ? <Loader2 className="size-3.5 animate-spin" /> : <Trash2 className="size-3.5" />}
              清空
            </Button>
          </div>
        </div>

        {usage ? (
          <>
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
              <StatCard
                label={t("总请求")}
                value={num(usage.total.requests)}
                hint={usage.total.errors ? t("失败 {p0}", { p0: (num(usage.total.errors)) }) : undefined}
              />
              <StatCard label={t("输入 tokens")} value={num(usage.total.promptTokens)} />
              <StatCard label={t("输出 tokens")} value={num(usage.total.completionTokens)} />
              <StatCard label={t("累计消耗")} value={num3(usage.total.credit)} hint={t("上游返回的 credit")} />
            </div>

            {Object.keys(usage.byAccount ?? {}).length > 0 ? (
              <div className="mt-4 overflow-hidden rounded-xl border border-border">
                <div className={`${USAGE_GRID} border-b border-border/50 bg-muted/40 px-3 py-1.5 text-xs text-muted-foreground`}>
                  <span>{t("按账号")}</span>
                  <span className="text-right">{t("请求数")}</span>
                  <span className="text-right">{t("输入 tokens")}</span>
                  <span className="text-right">{t("输出 tokens")}</span>
                </div>
                <div className="divide-y divide-border/40">
                  {Object.entries(usage.byAccount).map(([uid, b]) =>
                    bucketRow(uid, usageAccountLabel(uid, b.nickname), b),
                  )}
                </div>
              </div>
            ) : null}

            {Object.keys(usage.byModel ?? {}).length > 0 ? (
              <div className="mt-3 overflow-hidden rounded-xl border border-border">
                <div className={`${USAGE_GRID} border-b border-border/50 bg-muted/40 px-3 py-1.5 text-xs text-muted-foreground`}>
                  <span>{t("按模型")}</span>
                  <span className="text-right">{t("请求数")}</span>
                  <span className="text-right">{t("输入 tokens")}</span>
                  <span className="text-right">{t("输出 tokens")}</span>
                </div>
                <div className="divide-y divide-border/40">
                  {Object.entries(usage.byModel).map(([m, b]) =>
                    bucketRow(m, m, b, <CreditTag meta={modelMetaById[m]} fallbackFree={isFreeModel(m)} />),
                  )}
                </div>
              </div>
            ) : null}

            {(usage.recent ?? []).length > 0 ? (
              <div className="mt-3 overflow-hidden rounded-xl border border-border">
                <div className={`${USAGE_GRID} border-b border-border/50 bg-muted/40 px-3 py-1.5 text-xs text-muted-foreground`}>
                  <span>{t("最近 {p0} 条", { p0: Math.min((usage.recent ?? []).length, 8) })}</span>
                  <span />
                  <span className="text-right">{t("输入 tokens")}</span>
                  <span className="text-right">{t("输出 tokens")}</span>
                </div>
                <div className="divide-y divide-border/40">
                  {(usage.recent ?? []).slice(0, 8).map((r, i) => (
                    <div key={`${r.ts}-${i}`} className={`${USAGE_GRID} px-3 py-2 text-[13px]`}>
                      <div className="min-w-0">
                        <div className="truncate">
                          {usageAccountLabel(r.uid, r.nickname)} · {r.model}
                          {" "}
                          <CreditTag meta={modelMetaById[r.model]} fallbackFree={isFreeModel(r.model)} />
                          {r.stream ? t(" · 流式") : ""}
                          {r.ok ? "" : t(" · 失败")}
                        </div>
                        <div className="text-xs text-muted-foreground/70">
                          {new Date(r.ts).toLocaleString("zh-CN")}
                        </div>
                      </div>
                      <span />
                      <span className="text-right tabular-nums text-muted-foreground">{num(r.promptTokens)}</span>
                      <span className="text-right tabular-nums text-muted-foreground">{num(r.completionTokens)}</span>
                    </div>
                  ))}
                </div>
              </div>
            ) : null}
          </>
        ) : (
          <div className="rounded-xl border border-dashed px-4 py-8 text-center text-sm text-muted-foreground">
            {t("暂无用量数据。调用一次接口后这里就会有记录。")}
          </div>
        )}
      </section>
        </TabsContent>
      </Tabs>

      <p className="mt-6 px-1 text-xs leading-5 text-muted-foreground/70">
        {t("提示：如果开了梯子（系统代理），客户端连 127.0.0.1 失败时先设置")} <code className="rounded bg-muted px-1">no_proxy=127.0.0.1,localhost</code>。
      </p>

      {clearOpen ? (
        <Dialog open onOpenChange={(open) => { if (!busyRef.current) setClearOpen(open); }}>
          <DialogContent>
            <DialogHeader>
              <DialogTitle>{t("清空{p0}用量统计", { p0: label })}</DialogTitle>
              <DialogDescription>{t("将清空{p0}的本地用量统计，此操作不可恢复。另一版不受影响。", { p0: label })}</DialogDescription>
            </DialogHeader>
            <DialogFooter>
              <Button disabled={busy} variant="outline" onClick={() => { if (!busyRef.current) setClearOpen(false); }}>{t("取消")}</Button>
              <Button disabled={busy} variant="destructive" onClick={onResetUsage}>{t("确认清空")}</Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      ) : null}

      {expiryOpen && savedEndpoint ? (
        <ExpiryPriorityDialog
          onClose={() => setExpiryOpen(false)}
          edition={edition}
          draft={expiryCfg}
          dirty={expiryDirty}
          busy={busy}
          result={scanEndpoint && expiryResult && matchesExpiry(expiryResult, edition, scanEndpoint) &&
            Date.now() < snapshotExpiresAt(expiryResult) ? expiryResult : null}
          scanning={expiryScanning}
          error={expiryError}
          onChange={(patch) => patchEndpoint({ expiry_priority: { ...expiryCfg, ...patch } })}
          onScan={() => void scanExpiryPriority()}
          accounts={editionAccounts}
        />
      ) : null}

      <Dialog open={modelsOpen} onOpenChange={setModelsOpen}>
        <DialogContent className="max-h-[calc(100dvh-2rem)] min-w-0 overflow-y-auto p-4 sm:max-w-2xl sm:p-6">
          <DialogHeader className="pr-6 text-left">
            <DialogTitle>{t("{edition}可用模型 ID", { edition: t(label) })}</DialogTitle>
            <DialogDescription>
              {t("只显示当前入口的模型。复制 ID 后，填入客户端的 model 字段。")}
            </DialogDescription>
          </DialogHeader>

          <div className="flex min-w-0 flex-wrap gap-2">
            <Input className="min-w-0 flex-1 basis-36" value={modelSearch} disabled={busy}
              aria-label={t("搜索模型")} placeholder={t("搜索模型")} onChange={event => setModelSearch(event.target.value)} />
            <select className="h-9 max-w-full rounded-md border border-input bg-background px-2 text-sm"
              aria-label={t("筛选模型")} value={modelFilter} onChange={event => setModelFilter(event.target.value)}>
              <option value="all">{t("全部模型")}</option>
              <option value="local">{t("本机模型")}</option>
              <option value="cloud">{t("云端模型")}</option>
              <option value="virtual">{t("虚拟入口")}</option>
              <option value="free">{t("零价模型")}</option>
              <option value="tools">{t("工具调用")}</option>
              <option value="images">{t("图片理解")}</option>
              <option value="reasoning">{t("推理能力")}</option>
            </select>
          </div>
          <div className="max-h-[52vh] min-w-0 overflow-y-auto">
            {catalog ? (
              <div className="overflow-hidden rounded-lg border border-border/60">
                <div className="flex items-center justify-between gap-2 border-b border-border/40 bg-muted/40 px-3 py-1.5">
                  <span className="truncate text-xs font-medium text-muted-foreground">
                    {catalog.source || t(label)}
                  </span>
                  <span role="status" className="shrink-0 text-xs text-muted-foreground">{t("{p0} 个模型", { p0: filteredModels.length })}</span>
                </div>
                {filteredModels.length > 0 ? (
                  <div className="divide-y divide-border/40">
                    {filteredModels.map((id) => (
                      <div key={id} className="flex flex-wrap items-center justify-end gap-2 px-3 py-2">
                        <span className="flex min-w-0 flex-1 basis-40 flex-wrap items-center gap-1.5">
                          <code className="min-w-0 break-all text-[13px]">{id}</code>
                          <CreditTag meta={catalog.modelsMeta?.[id]} fallbackFree={isFreeModel(id)} />
                          <span className="basis-full break-all text-xs text-muted-foreground">{[
                            modelMetaById[id]?.local ? t("本机模型") : modelMetaById[id]?.virtual ? t("虚拟入口") : t("云端模型"),
                            modelMetaById[id]?.alias_of,
                            modelMetaById[id]?.supports_tool_call && t("工具调用"),
                            modelMetaById[id]?.supports_images && t("图片理解"),
                            modelMetaById[id]?.supports_reasoning && t("推理能力"),
                          ].filter(Boolean).join(" · ")}</span>
                        </span>
                        {desktopImport && <Button variant="outline" size="sm" className="h-7 px-2 text-xs" disabled={!savedEndpoint || importPending}
                          aria-label={t("导入 {model} 到 Agent", { model: id })}
                          onClick={() => { setImportModel(id); setModelsOpen(false); setTab("client"); }}>
                          {t("导入到 Agent")}
                        </Button>}
                        <Button
                          variant="ghost"
                          size="sm"
                          className="h-7 shrink-0 px-2"
                          onClick={() => void copyText(id, `${edition}-${id}`)}
                          aria-label={t("复制 {p0}", { p0: (id) })}
                        >
                          {copied === `${edition}-${id}` ? (
                            <Check className="size-3.5" />
                          ) : (
                            <Copy className="size-3.5" />
                          )}
                        </Button>
                      </div>
                    ))}
                  </div>
                ) : (
                  <div className="px-3 py-2.5 text-xs leading-5 text-amber-600">
                    {catalog.error ?? t("没有匹配的模型")}
                  </div>
                )}
                {catalog.sourceUrl ? (
                  <div className="border-t border-border/40 px-3 py-1.5 text-[11px] text-muted-foreground/70">
                    {t("数据来自")} <code className="break-all">{catalog.sourceUrl}</code>
                  </div>
                ) : null}
              </div>
            ) : models ? (
              <div className="px-3 py-2 text-xs text-muted-foreground">{t("没有拉到任何模型。")}</div>
            ) : null}
          </div>

          {desktopImport && <p className="text-xs leading-5 text-muted-foreground">
            {t("选择模型后，在客户端连接中确认 Agent 和 Key。")}
          </p>}

          <DialogFooter>
            <Button
              variant="outline"
              size="sm"
              disabled={!filteredModels.length}
              onClick={() => void copyText(filteredModels.join("\n"), "__all__")}
            >
              {copied === "__all__" ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
              {search || modelFilter !== "all" ? t("复制筛选结果") : t("复制全部")}
            </Button>
            <Button size="sm" onClick={() => setModelsOpen(false)}>
              {t("关闭")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
