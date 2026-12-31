import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { copyToClipboard } from "@/lib/clipboard";
import { getLang, t } from "@/lib/i18n";
import {
  MODEL_BUDGET_HANDOFF_PROMPT, modelBudgetBarPercent, modelBudgetPercentLabel,
  newModelBudgetRule, validateModelBudgetRules,
  type ModelBudgetAvailability, type ModelBudgetEntry, type ModelBudgetRule, type ModelBudgetSnapshot,
} from "@/lib/model-budgets";

interface SettingsProps {
  rules: ModelBudgetRule[];
  busy: boolean;
  onChange: (rules: ModelBudgetRule[]) => void;
}

export function ModelBudgetSettings({ rules, busy, onChange }: SettingsProps) {
  const error = validateModelBudgetRules(rules);
  function update(index: number, patch: Partial<ModelBudgetRule>) {
    onChange(rules.map((rule, current) => current === index ? { ...rule, ...patch } : rule));
  }
  return (
    <section className="mx-4 space-y-3 border-b border-border/50 py-4 sm:mx-5" aria-label={t("模型用量保护")}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-sm font-semibold">{t("模型用量保护")}</h2>
        <Button type="button" variant="outline" size="sm" disabled={busy || rules.length >= 100}
          onClick={() => onChange([...rules, newModelBudgetRule()])}>{t("添加模型预算")}</Button>
      </div>
      <p className="text-xs leading-5 text-muted-foreground">
        {t("按账号、模型分别设置本机反代预算。额度和窗口由你填写，不代表官方限额。保存配置后生效。")}
      </p>
      {rules.length === 0 && <p className="rounded-lg border border-dashed p-3 text-xs text-muted-foreground">
        {t("尚未配置预算，当前仅遵循上游返回的模型限制。")}
      </p>}
      {rules.map((rule, index) => (
        <fieldset key={index} disabled={busy} className="min-w-0 space-y-3 rounded-lg border border-border/70 p-3">
          <legend className="sr-only">{t("预算规则 {n}", { n: index + 1 })}</legend>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-medium">{t("预算规则 {n}", { n: index + 1 })}</span>
            <Button type="button" size="sm" variant="ghost" className="h-7 px-2 text-xs text-muted-foreground"
              aria-label={t("删除预算规则 {n}", { n: index + 1 })}
              onClick={() => onChange(rules.filter((_, current) => current !== index))}>{t("删除规则")}</Button>
          </div>
          <div className="grid min-w-0 gap-3 sm:grid-cols-2">
            <label className="min-w-0 space-y-1.5 text-xs sm:col-span-2">
              <span>{t("完整模型 ID")}</span>
              <Input className="h-8 font-mono text-xs" value={rule.model} autoComplete="off" spellCheck={false}
                placeholder={t("填写反代实际调用的模型 ID")} aria-invalid={!rule.model.trim()}
                onChange={event => update(index, { model: event.target.value })} />
            </label>
            <label className="min-w-0 space-y-1.5 text-xs">
              <span>{t("自定 Token 额度")}</span>
              <Input className="h-8 text-xs tabular-nums" type="number" inputMode="numeric" min={1} max={Number.MAX_SAFE_INTEGER} step={1}
                placeholder={t("请填写额度")} value={rule.limit_tokens || ""}
                aria-invalid={!Number.isSafeInteger(rule.limit_tokens) || rule.limit_tokens <= 0}
                onChange={event => update(index, { limit_tokens: Number.isNaN(event.target.valueAsNumber) ? 0 : event.target.valueAsNumber })} />
            </label>
            <label className="min-w-0 space-y-1.5 text-xs">
              <span>{t("滚动窗口（小时）")}</span>
              <Input className="h-8 text-xs tabular-nums" type="number" inputMode="numeric" min={1} max={720} step={1}
                value={rule.window_hours || ""} aria-invalid={!Number.isInteger(rule.window_hours) || rule.window_hours < 1 || rule.window_hours > 720}
                onChange={event => update(index, { window_hours: Number.isNaN(event.target.valueAsNumber) ? 0 : event.target.valueAsNumber })} />
            </label>
            <label className="min-w-0 space-y-1.5 text-xs">
              <span>{t("提醒阈值（%）")}</span>
              <Input className="h-8 text-xs tabular-nums" type="number" inputMode="numeric" min={1} max={rule.pause_percent || 100} step={1}
                value={rule.warn_percent || ""} aria-invalid={!Number.isInteger(rule.warn_percent) || rule.warn_percent < 1 || rule.warn_percent > rule.pause_percent}
                onChange={event => update(index, { warn_percent: Number.isNaN(event.target.valueAsNumber) ? 0 : event.target.valueAsNumber })} />
            </label>
            <label className="min-w-0 space-y-1.5 text-xs">
              <span>{t("暂停阈值（%）")}</span>
              <Input className="h-8 text-xs tabular-nums" type="number" inputMode="numeric" min={rule.warn_percent || 1} max={100} step={1}
                value={rule.pause_percent || ""} aria-invalid={!Number.isInteger(rule.pause_percent) || rule.pause_percent < rule.warn_percent || rule.pause_percent > 100}
                onChange={event => update(index, { pause_percent: Number.isNaN(event.target.valueAsNumber) ? 0 : event.target.valueAsNumber })} />
            </label>
          </div>
        </fieldset>
      ))}
      {error && <p role="alert" className="text-xs leading-5 text-destructive">{error}</p>}
      {rules.length > 0 && <p className="text-xs leading-5 text-muted-foreground">
        {t("按完整模型 ID 精确匹配。达到暂停阈值后，仅停止该账号对应模型的新请求，正在进行的请求仍可能超过阈值。")}
      </p>}
    </section>
  );
}

interface UsageProps {
  snapshot?: ModelBudgetSnapshot | null;
  accountLabel: (uid: string) => string;
  loading: boolean;
  availability: ModelBudgetAvailability;
  loadError?: string | null;
  dirty: boolean;
  onRefresh: () => void;
}

function timeLabel(timestamp: number | null | undefined): string | null {
  if (timestamp == null || !Number.isFinite(timestamp)) return null;
  const date = new Date(timestamp);
  return Number.isNaN(date.getTime()) ? null : date.toLocaleString(getLang(), {
    year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit",
  });
}

function BudgetEntry({ entry, accountLabel }: { entry: ModelBudgetEntry; accountLabel: UsageProps["accountLabel"] }) {
  const missing = entry.missingUsageRequests > 0;
  const invalid = !Number.isFinite(entry.percent) || entry.percent < 0 || !Number.isFinite(entry.usedTokens) || entry.usedTokens < 0;
  const paused = entry.paused || missing || invalid;
  const percent = modelBudgetPercentLabel(entry.percent, getLang());
  const resumeAt = timeLabel(entry.resumeAt);
  const label = accountLabel(entry.uid) || entry.uid;
  const status = invalid || missing ? t("保护性暂停") : paused ? t("已暂停新请求") : entry.warning ? t("接近预算") : t("预算内");
  return (
    <article className="min-w-0 space-y-2.5 rounded-lg border border-border/70 p-3" aria-label={t("{account} 的 {model} 模型预算", { account: label, model: entry.model })}>
      <div className="flex min-w-0 flex-wrap items-start justify-between gap-2">
        <div className="min-w-0 flex-1 space-y-1">
          <p className="break-all text-xs font-medium">{label}</p>
          <p className="break-all font-mono text-[11px] text-muted-foreground">{entry.model}</p>
        </div>
        <span className={"shrink-0 rounded-full px-2 py-0.5 text-[11px] font-medium " + (paused
          ? "bg-destructive/10 text-destructive" : entry.warning ? "bg-amber-500/10 text-amber-700 dark:text-amber-300" : "bg-muted text-muted-foreground")}>{status}</span>
      </div>
      <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 text-xs">
        <span className="break-words text-muted-foreground">{invalid ? t("用量不可用") : missing
          ? t("已知至少 {used} / {limit} Token", { used: entry.usedTokens.toLocaleString(getLang()), limit: entry.limitTokens.toLocaleString(getLang()) })
          : t("{used} / {limit} Token", { used: entry.usedTokens.toLocaleString(getLang()), limit: entry.limitTokens.toLocaleString(getLang()) })}</span>
        <strong className="tabular-nums">{invalid ? "—" : missing ? t("至少 {percent}%", { percent }) : `${percent}%`}</strong>
      </div>
      <div className="h-2 overflow-hidden rounded-full bg-muted" role="progressbar"
        aria-label={t("{model} 已用预算", { model: entry.model })} aria-valuemin={0} aria-valuemax={100}
        aria-valuenow={invalid ? undefined : modelBudgetBarPercent(entry.percent)}
        aria-valuetext={invalid ? t("用量不可用，已保护性暂停") : missing
          ? t("已知用量至少 {percent}%，部分请求未回传 Token。", { percent }) : t("已用 {percent}%", { percent })}>
        <div className={"h-full rounded-full " + (paused ? "bg-destructive" : entry.warning ? "bg-amber-500" : "bg-primary")}
          style={{ width: invalid ? "0%" : `${modelBudgetBarPercent(entry.percent)}%` }} />
      </div>
      <p className="text-[11px] leading-5 text-muted-foreground">
        {t("滚动 {hours} 小时 · {warn}% 提醒 · {pause}% 暂停", { hours: entry.windowHours, warn: entry.warnPercent, pause: entry.pausePercent })}
      </p>
      {missing && <p className="text-xs leading-5 text-destructive">
        {t("有 {count} 次请求未回传有效 Token，用量仅为已知下限，已暂停此账号模型的新请求。", { count: entry.missingUsageRequests })}
      </p>}
      {invalid && <p className="text-xs leading-5 text-destructive">{t("用量数据不可用，请刷新核对。")}</p>}
      {(paused || entry.warning) && <p className="text-xs leading-5 text-muted-foreground">
        {t("请及时保存工作，并更新项目日志和交接文档。")}
      </p>}
      {paused && <p className="text-[11px] leading-5 text-muted-foreground">{resumeAt
        ? t("预计 {time} 后恢复预算资格，上游限制仍可能继续生效。", { time: resumeAt })
        : t("等待用量记录过期或数据恢复后重新评估，上游限制仍然生效。")}</p>}
    </article>
  );
}

export function ModelBudgetUsage({ snapshot, accountLabel, loading, availability, loadError, dirty, onRefresh }: UsageProps) {
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">("idle");
  const copyEpoch = useRef(0);
  useEffect(() => {
    copyEpoch.current += 1;
    setCopyState("idle");
    return () => { copyEpoch.current += 1; };
  }, [snapshot?.edition]);
  async function copyHandoff() {
    const epoch = ++copyEpoch.current;
    try {
      await copyToClipboard(t(MODEL_BUDGET_HANDOFF_PROMPT));
      if (copyEpoch.current === epoch) setCopyState("copied");
    } catch {
      if (copyEpoch.current === epoch) setCopyState("failed");
    }
  }
  const rules = snapshot?.rules ?? [];
  const entries = snapshot?.entries ?? [];
  const trackingSince = timeLabel(snapshot?.trackingSince);
  const generatedAt = timeLabel(snapshot?.generatedAt);
  return (
    <section className="min-w-0 space-y-3 rounded-xl border border-border/70 p-3 sm:p-4" aria-label={t("模型预算进度")} aria-busy={loading || availability === "loading"}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0 space-y-1">
          <h2 className="text-sm font-semibold">{t("模型预算进度")}</h2>
          <p className="text-[11px] text-muted-foreground">{t("本机反代统计 · 自定预算")}</p>
        </div>
        <Button type="button" size="sm" variant="outline" disabled={loading} onClick={onRefresh}>
          {loading ? t("加载中…") : t("刷新预算")}
        </Button>
      </div>
      <p className="text-xs leading-5 text-muted-foreground">
        {t("仅统计经本机反代回传的 Token，不含其他设备和客户端，不代表官方真实剩余额度。正在进行的请求可能超过暂停阈值。")}
      </p>
      {dirty && availability === "ready" && !snapshot?.error && <p role="status" className="rounded-lg bg-amber-500/10 p-2.5 text-xs leading-5 text-amber-800 dark:text-amber-300">
        {t("配置有未保存修改，以下进度按已保存规则计算。")}
      </p>}
      {availability === "error" ? <div role="alert" className="space-y-1 rounded-lg border border-destructive/25 bg-destructive/5 p-3 text-xs leading-5 text-destructive">
        <p>{t("预算进度加载失败，请重试。")}</p>
        {loadError && <p className="break-all">{loadError}</p>}
      </div> : availability === "loading" ? <p role="status" className="rounded-lg bg-muted/50 p-3 text-xs text-muted-foreground">
        {t("正在读取预算记录…")}
      </p> : availability === "unsupported" ? <p role="status" className="rounded-lg bg-muted/50 p-3 text-xs text-muted-foreground">
        {t("当前服务未返回模型预算进度。")}
      </p> : availability === "mismatch" ? <p role="status" className="rounded-lg bg-muted/50 p-3 text-xs text-muted-foreground">
        {t("模型预算进度的版本与当前入口不匹配，请刷新核对。")}
      </p> : snapshot?.error ? <div role="alert" className="space-y-1.5 rounded-lg border border-destructive/25 bg-destructive/5 p-3 text-xs leading-5 text-destructive">
        <p>{t("预算账本暂不可用，受保护模型已暂停新请求。")}</p>
        <p className="break-all">{snapshot.error}</p>
        <p>{t("请修复账本后刷新，当前不显示用量百分比。")}</p>
      </div> : !snapshot ? <p role="status" className="rounded-lg bg-muted/50 p-3 text-xs text-muted-foreground">
        {t("当前服务未返回模型预算进度。")}
      </p> : rules.length === 0 ? <p className="rounded-lg border border-dashed p-3 text-xs leading-5 text-muted-foreground">
        {t("前往「配置」添加模型预算，保存后开始保护。")}
      </p> : entries.length === 0 ? <p className="rounded-lg bg-muted/50 p-3 text-xs leading-5 text-muted-foreground">
        {t("已保存预算规则，当前没有可统计的参与账号。")}
      </p> : <div className="grid min-w-0 gap-3 lg:grid-cols-2">
        {entries.map(entry => <BudgetEntry key={`${entry.uid}\u0000${entry.model}`} entry={entry} accountLabel={accountLabel} />)}
      </div>}
      {rules.length > 0 && <div className="space-y-2 border-t border-border/50 pt-3">
        <p className="text-xs leading-5 text-muted-foreground">
          {t("已绑定会话的账号达到暂停条件后，将返回 429 和交接提示，不会自动迁移已有对话。新会话可使用其他未暂停账号。")}
        </p>
        <div className="flex flex-wrap items-center gap-2">
          <Button type="button" size="sm" variant="secondary" onClick={() => { void copyHandoff(); }}>{t("复制交接提醒")}</Button>
          <span role="status" aria-live="polite" className={"text-xs " + (copyState === "failed" ? "text-destructive" : "text-muted-foreground")}>
            {copyState === "copied" ? t("交接提醒已复制") : copyState === "failed" ? t("复制失败，请重试") : ""}
          </span>
        </div>
      </div>}
      {(trackingSince || generatedAt) && <div className="space-y-1 text-[11px] leading-5 text-muted-foreground">
        {trackingSince && <p>{t("本机记录始于 {time}，此前的用量未计入。", { time: trackingSince })}</p>}
        {generatedAt && <p>{t("统计更新于 {time}", { time: generatedAt })}</p>}
      </div>}
    </section>
  );
}
