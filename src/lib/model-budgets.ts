import { t } from "@/lib/i18n";

export interface ModelBudgetRule {
  model: string;
  limit_tokens: number;
  window_hours: number;
  warn_percent: number;
  pause_percent: number;
}

export interface ModelBudgetEntry {
  uid: string;
  model: string;
  usedTokens: number;
  limitTokens: number;
  windowHours: number;
  warnPercent: number;
  pausePercent: number;
  percent: number;
  warning: boolean;
  paused: boolean;
  resumeAt: number | null;
  missingUsageRequests: number;
}

export interface ModelBudgetSnapshot {
  edition: string;
  generatedAt: number;
  trackingSince: number | null;
  error: string | null;
  rules: ModelBudgetRule[];
  entries: ModelBudgetEntry[];
}

export type ModelBudgetAvailability = "loading" | "error" | "unsupported" | "mismatch" | "ready";
export type ModelBudgetAlertLevel = "warning" | "paused";

export interface ModelBudgetAlert {
  key: string;
  uid: string;
  model: string;
  level: ModelBudgetAlertLevel;
}

export const MODEL_BUDGET_HANDOFF_PROMPT = "请先检查本项目已有的项目日志和交接文档：不存在则创建，存在则更新。请记录已完成工作、待办、验证命令与结果并保存变更，然后结束当前会话，等待确认后续安排。";

export function newModelBudgetRule(): ModelBudgetRule {
  return { model: "", limit_tokens: 0, window_hours: 24, warn_percent: 80, pause_percent: 95 };
}

export function normalizeModelBudgetRules(rules: ModelBudgetRule[]): ModelBudgetRule[] {
  return rules.map((rule) => ({ ...rule, model: typeof rule.model === "string" ? rule.model.trim() : rule.model }));
}

export function modelBudgetRulesKey(rules: ModelBudgetRule[]): string {
  return JSON.stringify(normalizeModelBudgetRules(rules));
}

export function modelBudgetAlertLevel(entry: ModelBudgetEntry): ModelBudgetAlertLevel | null {
  const invalid = !Number.isFinite(entry.percent) || entry.percent < 0 ||
    !Number.isFinite(entry.usedTokens) || entry.usedTokens < 0;
  if (entry.paused || entry.missingUsageRequests > 0 || invalid) return "paused";
  return entry.warning ? "warning" : null;
}

/** Keep active alert levels across polls so only new or escalated alerts surface. */
export function reconcileModelBudgetAlerts(
  entries: ModelBudgetEntry[],
  previous: ReadonlyMap<string, ModelBudgetAlertLevel>,
): { active: Map<string, ModelBudgetAlertLevel>; fresh: ModelBudgetAlert[] } {
  const active = new Map<string, ModelBudgetAlertLevel>();
  const fresh: ModelBudgetAlert[] = [];
  for (const entry of entries) {
    const level = modelBudgetAlertLevel(entry);
    if (!level) continue;
    const key = `${entry.uid}\u0000${entry.model}`;
    active.set(key, level);
    const prior = previous.get(key);
    if (!prior || (prior === "warning" && level === "paused")) {
      fresh.push({ key, uid: entry.uid, model: entry.model, level });
    }
  }
  return { active, fresh };
}

export function validateModelBudgetRules(rules: ModelBudgetRule[]): string | null {
  if (!Array.isArray(rules) || rules.length > 100) return t("最多配置 100 条模型预算规则。");
  const models = new Set<string>();
  for (const rule of rules) {
    const model = typeof rule?.model === "string" ? rule.model.trim() : "";
    if (!model) return t("请填写每条预算规则的完整模型 ID。");
    if (models.has(model)) return t("同一个模型只能配置一条预算规则。");
    models.add(model);
    if (!Number.isSafeInteger(rule.limit_tokens) || rule.limit_tokens <= 0) {
      return t("Token 额度必须是大于 0 的安全整数。");
    }
    if (!Number.isInteger(rule.window_hours) || rule.window_hours < 1 || rule.window_hours > 720) {
      return t("滚动窗口必须是 1 到 720 之间的整数小时。");
    }
    if (!Number.isInteger(rule.warn_percent) || !Number.isInteger(rule.pause_percent) ||
        rule.warn_percent < 1 || rule.warn_percent > rule.pause_percent || rule.pause_percent > 100) {
      return t("提醒和暂停阈值必须是 1 到 100 的整数，提醒阈值不能高于暂停阈值。");
    }
  }
  return null;
}

export function modelBudgetBarPercent(percent: number): number {
  return Number.isFinite(percent) ? Math.min(100, Math.max(0, percent)) : 0;
}

/** Round down so an active 94.999% budget never appears to have reached 95%. */
export function modelBudgetPercentLabel(percent: number, locale: string): string {
  if (!Number.isFinite(percent) || percent < 0) return "—";
  return (Math.floor(percent * 100) / 100).toLocaleString(locale, { maximumFractionDigits: 2 });
}
