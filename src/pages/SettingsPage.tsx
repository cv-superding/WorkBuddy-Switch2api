import { useCallback, useEffect, useRef, useState, useSyncExternalStore, type ReactElement, type ReactNode } from "react";
import { ArrowUpCircle, CircleCheck, ExternalLink, Loader2, Monitor, Moon, RefreshCw, Save, Sun } from "lucide-react";

import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { displayName } from "@/lib/account-display";
import * as api from "@/lib/api";
import { getThemePreference, setThemePreference, subscribeTheme } from "@/lib/theme";
import type {
  AutoRotateConfig,
  CheckinConfig,
  CheckinLog,
  GithubConfig,
  RotateLog,
  RotateStatus,
  UpdateInfo,
} from "@/lib/types";
import { GITHUB_RELEASE_URL, GITHUB_REPOSITORY_URL, openReleaseUrl } from "@/lib/update";
import { cn } from "@/lib/utils";
import { UpdateInstallDialog } from "@/components/update-install-dialog";
import { CompanionSettings } from "@/components/companion-settings";
import { DemoAction } from "@/components/demo-action";
import { useAccountsStore } from "@/stores/accounts";
import { LANGS, setLang, t, useLang, type Lang } from "@/lib/i18n";

interface SettingsGroupProps {
  id: string;
  title: string;
  children: ReactNode;
}

function SettingsGroup({ id, title, children }: SettingsGroupProps) {
  return (
    <section className="min-w-0 space-y-2.5" aria-labelledby={id}>
      <div className="px-1">
        <h2 id={id} className="text-[13px] font-medium leading-5">
          {title}
        </h2>
      </div>
      <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">{children}</Card>
    </section>
  );
}

function SettingsRow({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <div
      className={cn(
        "mx-4 flex min-w-0 items-center justify-between gap-3 border-b border-border/50 px-0 py-2.5 sm:mx-5",
        className,
      )}
    >
      {children}
    </div>
  );
}

interface SettingsFieldRowProps {
  label: ReactNode;
  description?: ReactNode;
  htmlFor?: string;
  children: ReactNode;
  className?: string;
  operational?: boolean;
}

function SettingsFieldRow({
  label,
  description,
  htmlFor,
  children,
  className,
  operational = false,
}: SettingsFieldRowProps) {
  return (
    <SettingsRow className={cn("flex-col items-stretch gap-2 sm:flex-row sm:items-center", className)}>
      <div className="min-w-0 flex-1">
        {htmlFor ? (
          <Label htmlFor={htmlFor} className="text-[13px] leading-4">
            {label}
          </Label>
        ) : (
          <div className="text-[13px] font-medium leading-4">{label}</div>
        )}
        {description && (
          <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">{description}</p>
        )}
      </div>
      <div className="flex min-w-0 w-full shrink-0 justify-end sm:w-auto">
        {operational ? <DemoAction className="w-full sm:w-auto">{children as ReactElement}</DemoAction> : children}
      </div>
    </SettingsRow>
  );
}

function formatTime(ts: number): string {
  try {
    return new Date(ts).toLocaleString("zh-CN", {
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
  } catch {
    return String(ts);
  }
}

function logLabel(result: string): { text: string; tone: "success" | "warning" | "error" } {
  switch (result) {
    case "success":
      return { text: t("settings.checkin.ok"), tone: "success" };
    case "already":
      return { text: t("settings.checkin.already"), tone: "warning" };
    default:
      return { text: t("settings.checkin.failed"), tone: "error" };
  }
}

/** 自动签到配置 + 一键签到 + 日志。 */
function AutoCheckinCard() {
  const accounts = useAccountsStore((s) => s.accounts);
  // 排除名单按账号 id 覆盖国内版和国际版账号；界面开关展示的是「参与自动签到」。
  const checkinAccounts = accounts;
  // 账号列表平时由账号页拉取；直接打开设置页时 store 可能是空的，这里补拉一次
  useEffect(() => {
    if (useAccountsStore.getState().accounts.length === 0) {
      void useAccountsStore.getState().fetchAll();
    }
  }, []);
  const [cfg, setCfg] = useState<CheckinConfig | null>(null);
  const draftRevision = useRef(0);
  const readEpoch = useRef(0);
  const savingRef = useRef(false);
  const [readErrors, setReadErrors] = useState<Record<string, string>>({});
  const [reading, setReading] = useState(false);
  const [logs, setLogs] = useState<CheckinLog[]>([]);
  const [saving, setSaving] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ type: "ok" | "err"; text: string } | null>(null);

  useEffect(() => {
    void load();
    return () => { readEpoch.current++; };
  }, []);

  async function load(includeConfig = true) {
    const epoch = ++readEpoch.current;
    const revision = draftRevision.current;
    setReading(true);
    const [config, history] = await Promise.allSettled([
      includeConfig ? api.getAutoCheckinConfig() : Promise.resolve(null),
      api.getCheckinLogs(),
    ]);
    if (epoch !== readEpoch.current) return;
    const errors: Record<string, string> = {};
    if (config.status === "fulfilled") {
      if (config.value && revision === 0 && draftRevision.current === revision) setCfg(config.value);
    } else errors.config = api.asError(config.reason);
    if (history.status === "fulfilled") setLogs(history.value.logs);
    else errors.logs = api.asError(history.reason);
    setReadErrors(errors);
    setReading(false);
  }

  function editConfig(next: CheckinConfig) {
    draftRevision.current++;
    setCfg(next);
  }

  async function save() {
    if (!cfg || savingRef.current) return;
    savingRef.current = true;
    const revision = draftRevision.current;
    setSaving(true);
    setMsg(null);
    try {
      const saved = await api.saveAutoCheckinConfig(cfg);
      const unchanged = revision === draftRevision.current;
      if (unchanged) setCfg(saved);
      setMsg({ type: "ok", text: unchanged ? t("settings.saved") : t("提交的配置已保存；当前修改尚未保存") });
    } catch (e) {
      setMsg({ type: "err", text: api.asError(e) });
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }

  async function checkinAllNow() {
    setBusy(true);
    setMsg(null);
    try {
      const res = await api.checkinAll();
      if (res.status === "skipped" && res.reason === "already_running") {
        setMsg({ type: "err", text: t("settings.checkin.running") });
        return;
      }
      const ok = res.accounts.filter((a) => a.result === "success").length;
      const already = res.accounts.filter((a) => a.result === "already").length;
      const err = res.accounts.filter((a) => a.result === "error").length;
      const detail = res.accounts
        .filter((a) => a.result === "error")
        .map((a) => `${a.email}（${a.error}）`)
        .join("；");
      setMsg({
        type: err > 0 ? "err" : "ok",
        text: `${t("settings.checkin.done", { ok, already, failed: err })}${detail ? ` · ${detail}` : ""}`,
      });
      void load(false);
    } catch (e) {
      setMsg({ type: "err", text: api.asError(e) });
    } finally {
      setBusy(false);
    }
  }

  function setNum(key: keyof CheckinConfig, value: string) {
    if (!cfg) return;
    editConfig({ ...cfg, [key]: Number(value) });
  }

  /** 取消勾选「自动签到」时记进 excluded_account_ids（随保存配置一起提交）。 */
  function toggleExcluded(id: string, excluded: boolean) {
    if (!cfg) return;
    const ids = new Set(cfg.excluded_account_ids ?? []);
    if (excluded) ids.add(id);
    else ids.delete(id);
    editConfig({ ...cfg, excluded_account_ids: [...ids] });
  }

  return (
    <SettingsGroup
      id="settings-auto-checkin"
      title={t("settings.checkin.title")}
    >
      <CardContent className="space-y-0 p-0">
        {Object.keys(readErrors).length > 0 && (
          <Alert variant="destructive" className="!w-auto mx-4 my-4 sm:mx-5">
            <AlertDescription>
              {Object.values(readErrors).join("；")}
              <Button size="sm" variant="outline" disabled={reading} onClick={() => void load(!cfg)}>{t("重试读取")}</Button>
            </AlertDescription>
          </Alert>
        )}
        {cfg ? (
          <>
            <SettingsFieldRow
              label={t("settings.checkin.enable")}
              description={t("settings.checkin.enableDesc")}
              htmlFor="ac-enabled"
              operational
            >
              <Switch
                id="ac-enabled"
                checked={cfg.enabled}
                onCheckedChange={(v) => editConfig({ ...cfg, enabled: v })}
              />
            </SettingsFieldRow>

            <SettingsFieldRow
              label={t("settings.checkin.keepAlive")}
              description={t("settings.checkin.keepAliveDesc")}
              htmlFor="ac-keep"
              operational
            >
              <Input
                id="ac-keep"
                className="w-full sm:w-48"
                type="number"
                min={0}
                max={90}
                value={cfg.keepalive_days}
                onChange={(e) => setNum("keepalive_days", e.target.value)}
              />
            </SettingsFieldRow>
            <SettingsFieldRow label={t("settings.checkin.lazy")} description={t("settings.checkin.lazyDesc")} htmlFor="ac-lazy" operational>
              <Input
                id="ac-lazy"
                className="w-full sm:w-48"
                type="number"
                min={1}
                max={72}
                value={cfg.lazy_refresh_hours}
                onChange={(e) => setNum("lazy_refresh_hours", e.target.value)}
              />
            </SettingsFieldRow>

            <div className="border-b border-border/50 px-4 py-3 sm:px-5">
              <div className="text-[13px] font-medium leading-4">{t("settings.checkin.excluded")}</div>
              <p className="mt-0.5 text-xs leading-4 text-muted-foreground/75">{t("settings.checkin.excludedDesc")}</p>
              {checkinAccounts.length === 0 ? (
                <p className="mt-2 text-xs text-muted-foreground">{t("settings.checkin.excludedEmpty")}</p>
              ) : (
                <div className="mt-2 grid gap-1.5 sm:grid-cols-2">
                  {checkinAccounts.map((a) => {
                    const excluded = (cfg.excluded_account_ids ?? []).includes(a.id);
                    const label = displayName(a);
                    return (
                      <label key={a.id} className="flex cursor-pointer items-center justify-between gap-2 rounded-lg border border-border/60 px-2.5 py-1.5 text-xs">
                        <span className="min-w-0 truncate" title={label}>{label} · {t(a.edition === "international" ? "国际版" : "国内版")}</span>
                        <Switch checked={!excluded} onCheckedChange={(v) => toggleExcluded(a.id, !v)} aria-label={label} />
                      </label>
                    );
                  })}
                </div>
              )}
            </div>

            <div className="flex flex-wrap gap-2 border-b-0 border-border/60 px-4 py-3 sm:px-5">
              <DemoAction><Button size="sm" onClick={save} disabled={saving}>
                {saving ? <Loader2 className="animate-spin" /> : <Save />}{t("settings.checkin.saveConfig")}
              </Button></DemoAction>
              <DemoAction><Button size="sm" variant="outline" onClick={checkinAllNow} disabled={busy}>
                {busy ? <Loader2 className="animate-spin" /> : <CircleCheck />}{t("settings.checkin.checkAll")}
              </Button></DemoAction>
            </div>
          </>
        ) : (
          <p className="px-4 py-3 text-sm text-muted-foreground sm:px-5">{t("settings.checkin.loading")}</p>
        )}

        {msg && (
          <Alert
            variant={msg.type === "err" ? "destructive" : "default"}
            className="!w-auto mx-4 my-4 sm:mx-5"
          >
            <AlertDescription>{msg.text}</AlertDescription>
          </Alert>
        )}

        <div className="px-4 py-3 sm:px-5">
          <p className="mb-2 text-[13px] font-medium">{t("settings.checkin.logTitle")}</p>
          {logs.length === 0 ? (
            <p className="py-3 text-center text-sm text-muted-foreground">{t("settings.checkin.logEmpty")}</p>
          ) : (
            <div className="max-h-64 overflow-y-auto pr-1">
              {[...logs].reverse().map((l, i) => {
                const tone = logLabel(l.result);
                return (
                  <div
                    key={i}
                    className="flex items-center justify-between border-b border-border/60 py-2 text-xs last:border-b-0"
                  >
                    <div className="min-w-0 flex-1 truncate">
                      <span className="font-medium">{l.email}</span>
                      {l.error && <span className="text-destructive">（{l.error}）</span>}
                    </div>
                    <div className="ml-2 flex shrink-0 items-center gap-2">
                      <span
                        className={
                          tone.tone === "error"
                            ? "text-destructive"
                            : tone.tone === "warning"
                              ? "text-amber-600"
                              : "text-emerald-600"
                        }
                      >
                        {tone.text}
                      </span>
                      <span className="text-muted-foreground">{formatTime(l.ts)}</span>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </CardContent>
    </SettingsGroup>
  );
}

/** 自动轮换配置（CodeBuddy CLI）+ 手动检查 + 日志。 */
function AutoRotateCard() {
  const [cfg, setCfg] = useState<AutoRotateConfig | null>(null);
  const draftRevision = useRef(0);
  const readEpoch = useRef(0);
  const savingRef = useRef(false);
  const [readErrors, setReadErrors] = useState<Record<string, string>>({});
  const [reading, setReading] = useState(false);
  const [status, setStatus] = useState<RotateStatus | null>(null);
  const [logs, setLogs] = useState<RotateLog[]>([]);
  const [saving, setSaving] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ type: "ok" | "err"; text: string } | null>(null);

  useEffect(() => {
    void load();
    return () => { readEpoch.current++; };
  }, []);

  async function load(includeConfig = true) {
    const epoch = ++readEpoch.current;
    const revision = draftRevision.current;
    setReading(true);
    const [config, current, history] = await Promise.allSettled([
      includeConfig ? api.getAutoRotateConfig() : Promise.resolve(null),
      api.getRotateStatus(),
      api.getRotateLogs(),
    ]);
    if (epoch !== readEpoch.current) return;
    const errors: Record<string, string> = {};
    if (config.status === "fulfilled") {
      if (config.value && revision === 0 && draftRevision.current === revision) setCfg(config.value);
    } else errors.config = api.asError(config.reason);
    if (current.status === "fulfilled") setStatus(current.value);
    else errors.status = api.asError(current.reason);
    if (history.status === "fulfilled") setLogs(history.value.logs);
    else errors.logs = api.asError(history.reason);
    setReadErrors(errors);
    setReading(false);
  }

  function editConfig(next: AutoRotateConfig) {
    draftRevision.current++;
    setCfg(next);
  }

  async function save() {
    if (!cfg || savingRef.current) return;
    savingRef.current = true;
    const revision = draftRevision.current;
    setSaving(true);
    setMsg(null);
    try {
      const saved = await api.saveAutoRotateConfig(cfg);
      const unchanged = revision === draftRevision.current;
      if (unchanged) setCfg(saved);
      setMsg({ type: "ok", text: unchanged ? t("settings.saved") : t("提交的配置已保存；当前修改尚未保存") });
    } catch (e) {
      setMsg({ type: "err", text: api.asError(e) });
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }

  async function runNow() {
    setBusy(true);
    setMsg(null);
    try {
      const res = await api.runRotate();
      setMsg({
        type: res.status === "error" ? "err" : "ok",
        text:
          res.status === "switched"
            ? t("settings.rotate.switchedTo", { name: res.to ?? t("settings.rotate.target") })
            : res.status === "disabled"
              ? t("settings.rotate.disabledHint")
              : (res.reason ?? t("settings.rotate.checked", { status: res.status })),
      });
      void load(false);
    } catch (e) {
      setMsg({ type: "err", text: api.asError(e) });
    } finally {
      setBusy(false);
    }
  }

  function setNum(key: keyof AutoRotateConfig, value: string) {
    if (!cfg) return;
    editConfig({ ...cfg, [key]: Number(value) });
  }

  function actionLabel(action: string): { text: string; tone: "success" | "warning" | "error" } {
    switch (action) {
      case "switched":
        return { text: t("settings.rotate.switched"), tone: "success" };
      case "skipped":
        return { text: t("settings.rotate.notSwitched"), tone: "warning" };
      case "disabled":
        return { text: t("settings.rotate.notEnabled"), tone: "warning" };
      case "error":
        return { text: t("settings.rotate.error"), tone: "error" };
      default:
        return { text: action, tone: "warning" };
    }
  }

  return (
    <SettingsGroup
      id="settings-auto-rotate"
      title={t("settings.rotate.title")}
    >
      <CardContent className="space-y-0 p-0">
        {Object.keys(readErrors).length > 0 && (
          <Alert variant="destructive" className="!w-auto mx-4 my-4 sm:mx-5">
            <AlertDescription>
              {Object.values(readErrors).join("；")}
              <Button size="sm" variant="outline" disabled={reading} onClick={() => void load(!cfg)}>{t("重试读取")}</Button>
            </AlertDescription>
          </Alert>
        )}
        {status && (
          <div className="flex flex-wrap items-center gap-x-4 gap-y-1 border-b border-border/60 bg-muted/25 px-4 py-3 text-xs text-muted-foreground sm:px-5">
            <span>
              {t("settings.rotate.currentCli")}
              <b className="text-foreground">{status.activeAccountName ?? t("settings.rotate.noConfig")}</b>
            </span>
            {status.lastCheckAt && <span>{t("settings.rotate.lastCheck", { time: formatTime(status.lastCheckAt) })}</span>}
            {status.lastSwitchAt && <span>{t("settings.rotate.lastSwitch", { time: formatTime(status.lastSwitchAt) })}</span>}
            {!status.cliConfigured && (
              <span className="text-destructive">{t("settings.rotate.notConnected")}</span>
            )}
          </div>
        )}

        {cfg ? (
          <>
            <SettingsFieldRow
              label={t("settings.rotate.enable")}
              description={t("settings.rotate.enableDesc")}
              htmlFor="ar-enabled"
              operational
            >
              <Switch
                id="ar-enabled"
                checked={cfg.enabled}
                onCheckedChange={(v) => editConfig({ ...cfg, enabled: v })}
              />
            </SettingsFieldRow>

            <SettingsFieldRow label={t("settings.rotate.interval")} description={t("settings.rotate.minutes")} htmlFor="ar-interval" operational>
              <Input
                id="ar-interval"
                className="w-full sm:w-48"
                type="number"
                min={1}
                max={1440}
                value={cfg.check_interval_minutes}
                onChange={(e) => setNum("check_interval_minutes", e.target.value)}
              />
            </SettingsFieldRow>
            <SettingsFieldRow label={t("settings.rotate.cooldown")} description={t("settings.rotate.minutes")} htmlFor="ar-cooldown" operational>
              <Input
                id="ar-cooldown"
                className="w-full sm:w-48"
                type="number"
                min={1}
                max={1440}
                value={cfg.cooldown_minutes}
                onChange={(e) => setNum("cooldown_minutes", e.target.value)}
              />
            </SettingsFieldRow>
            <SettingsFieldRow label={t("settings.rotate.expiryDiff")} description={t("settings.checkin.hours")} htmlFor="ar-gap" operational>
              <Input
                id="ar-gap"
                className="w-full sm:w-48"
                type="number"
                min={0}
                max={720}
                value={cfg.min_gap_hours}
                onChange={(e) => setNum("min_gap_hours", e.target.value)}
              />
            </SettingsFieldRow>
            <SettingsFieldRow label={t("settings.rotate.expiryUrgent")} description={t("settings.checkin.hours")} htmlFor="ar-urgency" operational>
              <Input
                id="ar-urgency"
                className="w-full sm:w-48"
                type="number"
                min={0}
                max={720}
                value={cfg.min_urgency_hours}
                onChange={(e) => setNum("min_urgency_hours", e.target.value)}
              />
            </SettingsFieldRow>
            <SettingsFieldRow label={t("settings.rotate.activeGuard")} description={t("settings.rotate.minutes")} htmlFor="ar-guard" operational>
              <Input
                id="ar-guard"
                className="w-full sm:w-48"
                type="number"
                min={0}
                max={1440}
                value={cfg.active_guard_minutes}
                onChange={(e) => setNum("active_guard_minutes", e.target.value)}
              />
            </SettingsFieldRow>
            <SettingsFieldRow label={t("settings.rotate.minCredit")} description={t("settings.rotate.minCreditDesc")} htmlFor="ar-min" operational>
              <Input
                id="ar-min"
                className="w-full sm:w-48"
                type="number"
                min={0}
                value={cfg.min_remaining_credits}
                onChange={(e) => setNum("min_remaining_credits", e.target.value)}
              />
            </SettingsFieldRow>
            <p className="border-b border-border/60 px-4 py-3 text-[13px] leading-5 text-muted-foreground sm:px-5">
              {t("settings.rotate.timingHint")}
            </p>

            <div className="flex flex-wrap gap-2 border-b-0 border-border/60 px-4 py-3 sm:px-5">
              <DemoAction><Button size="sm" onClick={save} disabled={saving}>
                {saving ? <Loader2 className="animate-spin" /> : <Save />}{t("settings.checkin.saveConfig")}
              </Button></DemoAction>
              <DemoAction><Button size="sm" variant="outline" onClick={runNow} disabled={busy}>
                {busy ? <Loader2 className="animate-spin" /> : <RefreshCw />}{t("settings.rotate.checkNow")}
              </Button></DemoAction>
            </div>
          </>
        ) : (
          <p className="px-4 py-3 text-sm text-muted-foreground sm:px-5">{t("settings.checkin.loading")}</p>
        )}

        {msg && (
          <Alert
            variant={msg.type === "err" ? "destructive" : "default"}
            className="!w-auto mx-4 my-4 sm:mx-5"
          >
            <AlertDescription>{msg.text}</AlertDescription>
          </Alert>
        )}

        <div className="px-4 py-3 sm:px-5">
          <p className="mb-2 text-[13px] font-medium">{t("settings.rotate.logTitle")}</p>
          {logs.length === 0 ? (
            <p className="py-3 text-center text-sm text-muted-foreground">{t("settings.rotate.logEmpty")}</p>
          ) : (
            <div className="max-h-64 overflow-y-auto pr-1">
              {logs.map((l, i) => {
                const tone = actionLabel(l.action);
                return (
                  <div
                    key={i}
                    className="flex items-center justify-between border-b border-border/60 py-2 text-xs last:border-b-0"
                  >
                    <div className="min-w-0 flex-1 truncate">
                      {l.action === "switched" && l.from && l.to && (
                        <span className="font-medium">
                          {l.from.name ?? l.from.id} → {l.to.name ?? l.to.id}
                        </span>
                      )}
                      {l.reason && <span className="text-muted-foreground">（{l.reason}）</span>}
                    </div>
                    <div className="ml-2 flex shrink-0 items-center gap-2">
                      <span
                        className={
                          tone.tone === "error"
                            ? "text-destructive"
                            : tone.tone === "success"
                              ? "text-emerald-600"
                              : "text-amber-600"
                        }
                      >
                        {tone.text}
                      </span>
                      <span className="text-muted-foreground">{formatTime(l.ts)}</span>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </CardContent>
    </SettingsGroup>
  );
}

/** 权限检测卡片：确认本 App 是否有权写入 WorkBuddy 认证文件。 */
function PermissionCheckCard() {
  const authFile = useAuthFile();
  const [checking, setChecking] = useState(false);
  const [result, setResult] = useState<null | { ok: boolean; text: string }>(null);

  async function runCheck() {
    setChecking(true);
    setResult(null);
    try {
      const res = await api.checkAuthPermission();
      setResult({
        ok: res.ok,
        text: res.ok
          ? res.message ?? t("settings.permission.ok")
          : `${res.error}（${res.dir ?? ""}）`,
      });
    } catch (e) {
      setResult({ ok: false, text: api.asError(e) });
    } finally {
      setChecking(false);
    }
  }

  return (
    <SettingsGroup
      id="settings-permission"
      title={t("settings.permission.title")}
    >
      <CardContent className="space-y-0 p-0">
        <div className="break-all border-b border-border/60 bg-muted/25 px-4 py-3 font-mono text-[11px] leading-5 text-muted-foreground sm:px-5">
          {authFile || t("settings.permission.noPath")}
        </div>
        <div className="flex flex-wrap gap-2 border-b-0 border-border/60 px-4 py-3 sm:px-5">
          <DemoAction><Button size="sm" onClick={runCheck} disabled={checking}>
            {checking ? t("settings.permission.checking") : t("settings.permission.check")}
          </Button></DemoAction>
          <DemoAction><Button
            size="sm"
            variant="outline"
            onClick={() => void api.openPermissionSettings("all_files")}
          >
            {t("settings.permission.openFullDisk")}
          </Button></DemoAction>
          <DemoAction><Button
            size="sm"
            variant="outline"
            onClick={() => void api.openPermissionSettings("app_management")}
          >
            {t("settings.permission.openAppMgmt")}
          </Button></DemoAction>
          <DemoAction><Button size="sm" variant="outline" onClick={() => void api.revealAppInFinder()}>
            {t("settings.permission.revealInFinder")}
          </Button></DemoAction>
        </div>

        {result && (
          <Alert variant={result.ok ? "default" : "destructive"} className="!w-auto mx-4 my-4 sm:mx-5">
            <AlertDescription>{result.text}</AlertDescription>
          </Alert>
        )}
        {result && !result.ok && (
          <div className="mx-4 mb-4 border-l-2 border-destructive/50 bg-muted/30 px-3 py-2.5 text-xs text-muted-foreground sm:mx-5">
            <p className="mb-1 font-medium text-foreground">{t("settings.permission.howTo")}</p>
            <ol className="list-decimal space-y-1 pl-4">
              <li>{t("settings.permission.step1")}</li>
              <li>{t("settings.permission.step2")}</li>
              <li>{t("settings.permission.step3")}</li>
              <li>{t("settings.permission.step4")}</li>
            </ol>
          </div>
        )}
      </CardContent>
    </SettingsGroup>
  );
}

function useAuthFile(): string | undefined {
  return useAccountsStore((s) => s.status?.authFile);
}

/** 自动更新：检查公开 GitHub Releases 源 + 安装签名更新。 */
function UpdateCard() {
  const version = useAccountsStore((s) => s.status?.version);
  const [info, setInfo] = useState<UpdateInfo | null>(null);
  const [checking, setChecking] = useState(false);
  const [installOpen, setInstallOpen] = useState(false);
  const [msg, setMsg] = useState<{ type: "ok" | "err"; text: string } | null>(null);
  const [githubConfig, setGithubConfig] = useState<GithubConfig>({});
  const [proxyUrl, setProxyUrl] = useState("");
  const [proxySaving, setProxySaving] = useState(false);
  const proxyRevision = useRef(0);
  const proxySavingRef = useRef(false);

  useEffect(() => {
    let cancelled = false;
    void api
      .getGithubConfig()
      .then((config) => {
        if (cancelled) return;
        setGithubConfig(config);
        if (proxyRevision.current === 0) setProxyUrl(config.proxy ?? "");
      })
      .catch((e) => {
        if (!cancelled) setMsg({ type: "err", text: api.asError(e) });
      });
    return () => {
      cancelled = true;
    };
  }, []);

  async function check() {
    setChecking(true);
    setMsg(null);
    try {
      const r = await api.checkUpdate(proxyUrl, true);
      setInfo(r);
      if (!r.ok) {
        setMsg({ type: "err", text: r.message || r.error || t("settings.permission.failed") });
      }
    } catch (e) {
      setMsg({ type: "err", text: api.asError(e) });
    } finally {
      setChecking(false);
    }
  }

  async function saveProxy() {
    if (proxySavingRef.current) return;
    const revision = proxyRevision.current;
    const value = proxyUrl.trim();
    if (value) {
      try {
        const parsed = new URL(value);
        if (!parsed.hostname || !["http:", "https:"].includes(parsed.protocol)) {
          throw new Error("unsupported proxy protocol");
        }
      } catch {
        setMsg({ type: "err", text: t("settings.update.proxyBad") });
        return;
      }
    }

    proxySavingRef.current = true;
    setProxySaving(true);
    setMsg(null);
    try {
      const saved = await api.saveGithubConfig({ ...githubConfig, proxy: value });
      setGithubConfig(saved);
      const unchanged = revision === proxyRevision.current;
      if (unchanged) setProxyUrl(saved.proxy ?? "");
      setMsg({ type: "ok", text: unchanged ? (value ? t("settings.update.proxySaved") : t("settings.update.proxyCleared")) : t("提交的配置已保存；当前修改尚未保存") });
    } catch (e) {
      setMsg({ type: "err", text: api.asError(e) });
    } finally {
      proxySavingRef.current = false;
      setProxySaving(false);
    }
  }

  return (
    <SettingsGroup
      id="settings-updates"
      title={t("settings.update.title")}
    >
      <CardContent className="space-y-0 p-0">
        <div className="border-b border-border/60 px-4 py-3 text-sm sm:px-5">
          {t("settings.update.current")}<span className="font-mono">v{version || "?"}</span>
        </div>

        <div className="flex min-w-0 items-center justify-between gap-3 border-b border-border/60 bg-muted/25 px-4 py-3 text-sm sm:px-5">
          <div className="min-w-0 flex-1">
            <div className="font-medium">{t("settings.update.source")}</div>
            <div className="truncate text-xs text-muted-foreground">{GITHUB_REPOSITORY_URL}</div>
          </div>
          <DemoAction><Button
            variant="ghost"
            size="icon"
            title={t("settings.update.openRelease")}
            onClick={() => void openReleaseUrl(GITHUB_RELEASE_URL)}
          >
            <ExternalLink />
          </Button></DemoAction>
        </div>

        <SettingsFieldRow
          label={t("settings.update.proxy")}
          description={t("settings.update.proxyDesc")}
          htmlFor="update-proxy"
          className="bg-muted/25"
          operational
        >
          <Input
            id="update-proxy"
            className="w-full sm:w-80"
            value={proxyUrl}
            onChange={(event) => { proxyRevision.current++; setProxyUrl(event.target.value); }}
            placeholder={t("settings.update.proxyPlaceholder")}
            spellCheck={false}
            autoComplete="off"
          />
        </SettingsFieldRow>

        <div className="flex flex-wrap gap-2 border-b border-border/60 bg-muted/25 px-4 py-3 sm:px-5">
          <DemoAction><Button size="sm" variant="outline" onClick={() => void saveProxy()} disabled={proxySaving}>
            {proxySaving ? <Loader2 className="animate-spin" /> : <Save />}
            {t("settings.update.saveProxy")}
          </Button></DemoAction>
        </div>

        <div className="flex flex-wrap gap-2 border-b-0 border-border/60 px-4 py-3 sm:px-5">
          <DemoAction><Button size="sm" variant="outline" onClick={check} disabled={checking}>
            {checking ? <Loader2 className="animate-spin" /> : <RefreshCw />}
            {t("settings.update.checkUpdate")}
          </Button></DemoAction>
        </div>

        {info?.ok && (
          <Alert variant="default" className={cn("!w-auto mx-4 my-4 sm:mx-5", info.hasUpdate && "border-primary/35 bg-primary/[0.06]")}>
            {info.hasUpdate && <ArrowUpCircle className="text-primary" />}
            <AlertDescription className="space-y-2">
              <AlertTitle className={cn(info.hasUpdate && "text-primary")}>{info.hasUpdate ? t("settings.update.newVersion") : t("settings.update.checked")}</AlertTitle>
              <div className="text-sm">
                {info.hasUpdate
                  ? t("settings.update.newVersionDetail", { latest: info.latest ?? "?", current: info.current ?? "?" })
                  : t("settings.update.upToDate", { current: info.current ?? "?" })}
                {info.releaseName && <span className="text-muted-foreground"> · {info.releaseName}</span>}
              </div>
              {info.hasUpdate && (
                <DemoAction><Button size="sm" onClick={() => setInstallOpen(true)}>
                  <ArrowUpCircle />
                  {t("settings.update.upgradeNow")}
                </Button></DemoAction>
              )}
              {info.releaseUrl && (
                <DemoAction><Button
                  variant="link"
                  size="sm"
                  className="h-auto p-0"
                  onClick={() => void openReleaseUrl(info.releaseUrl)}
                >
                  {t("settings.update.openRelease")}
                </Button></DemoAction>
              )}
            </AlertDescription>
          </Alert>
        )}
        {msg && (
          <Alert
            variant={msg.type === "err" ? "destructive" : "default"}
            className="!w-auto mx-4 my-4 sm:mx-5"
          >
            <AlertDescription>{msg.text}</AlertDescription>
          </Alert>
        )}
        <UpdateInstallDialog
          open={installOpen}
          onOpenChange={setInstallOpen}
          update={info}
          proxy={proxyUrl}
        />
      </CardContent>
    </SettingsGroup>
  );
}

/** 开机自启（仅桌面端渲染）：开关直接反映系统自启注册状态，切换立即生效。 */
function StartupCard() {
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ type: "ok" | "err"; text: string } | null>(null);

  const readEpoch = useRef(0);
  const load = useCallback(async () => {
    const epoch = ++readEpoch.current;
    setBusy(true);
    setMsg(null);
    try {
      const value = await api.getLaunchAtLoginEnabled();
      if (epoch === readEpoch.current) setEnabled(value);
    } catch (e) {
      if (epoch === readEpoch.current) setMsg({ type: "err", text: api.asError(e) });
    } finally {
      if (epoch === readEpoch.current) setBusy(false);
    }
  }, []);

  useEffect(() => {
    void load();
    return () => { readEpoch.current++; };
  }, [load]);

  async function onToggle(value: boolean) {
    if (busy || enabled === null) return;
    const previous = enabled;
    setBusy(true);
    setMsg(null);
    try {
      // 后端回读 OS 权威状态；即使与请求一致，也以回读值显示。
      const authoritative = await api.setLaunchAtLoginEnabled(value);
      setEnabled(authoritative);
      setMsg({ type: "ok", text: authoritative ? t("settings.startup.on") : t("settings.startup.off") });
    } catch (e) {
      // 失败时恢复到最后一次确认的状态，并显示可读错误。
      setEnabled(previous);
      setMsg({ type: "err", text: api.asError(e) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <SettingsGroup
      id="settings-startup"
      title={t("settings.startup.title")}
    >
      <CardContent className="space-y-0 p-0">
        <SettingsFieldRow
          className="border-b-0"
          label={t("settings.startup.silent")}
          description={t("settings.startup.silentDesc")}
          htmlFor="startup-silent"
          operational
        >
          <Switch
            id="startup-silent"
            checked={enabled ?? false}
            disabled={busy || enabled === null}
            onCheckedChange={(v) => void onToggle(v)}
            aria-label={t("settings.startup.silent")}
          />
        </SettingsFieldRow>
        {enabled === null && msg?.type === "err" && (
          <div className="px-4 py-3 sm:px-5">
            <Button size="sm" variant="outline" disabled={busy} onClick={() => void load()}>{t("重试读取")}</Button>
          </div>
        )}

        {msg && (
          <Alert
            variant={msg.type === "err" ? "destructive" : "default"}
            className="!w-auto mx-4 my-4 sm:mx-5"
          >
            <AlertDescription>{msg.text}</AlertDescription>
          </Alert>
        )}
      </CardContent>
    </SettingsGroup>
  );
}

/** 外观：主题 + 界面语言（都持久化到 localStorage）。 */
function AppearanceCard({ lang }: { lang: Lang }) {
  const theme = useSyncExternalStore(subscribeTheme, getThemePreference);

  return (
    <SettingsGroup
      id="settings-appearance"
      title={t("settings.appearance.title")}
    >
      <CardContent className="space-y-0 p-0">
        <SettingsFieldRow
          label={t("settings.appearance.theme")}
          description={t("settings.appearance.themeDesc")}
        >
          <div role="radiogroup" aria-label={t("settings.appearance.theme")} className="flex w-full gap-1 rounded-lg bg-muted p-1 sm:w-auto">
            {([
              { value: "system", icon: Monitor },
              { value: "light", icon: Sun },
              { value: "dark", icon: Moon },
            ] as const).map(({ value, icon: Icon }) => (
              <label key={value} className="min-w-0 flex-1 cursor-pointer sm:flex-auto">
                <input
                  type="radio"
                  name="appearance-theme"
                  value={value}
                  checked={theme === value}
                  onChange={() => setThemePreference(value)}
                  className="peer sr-only"
                />
                <span className="flex min-h-8 items-center justify-center gap-1.5 rounded-md px-2.5 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground peer-checked:bg-card peer-checked:text-primary peer-checked:shadow-sm peer-focus-visible:ring-2 peer-focus-visible:ring-ring">
                  <Icon className="size-4 shrink-0 max-sm:hidden" aria-hidden />
                  {t(`settings.appearance.${value}`)}
                </span>
              </label>
            ))}
          </div>
        </SettingsFieldRow>

        <SettingsFieldRow
          className="border-b-0"
          label={t("settings.appearance.language")}
          description={t("settings.appearance.languageDesc")}
          htmlFor="appearance-language"
        >
          <Select value={lang} onValueChange={(v) => setLang(v as Lang)}>
            <SelectTrigger id="appearance-language" size="sm" className="w-full sm:w-40" aria-label={t("settings.appearance.language")}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {LANGS.map((l) => (
                <SelectItem key={l.id} value={l.id}>{l.label}</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SettingsFieldRow>
      </CardContent>
    </SettingsGroup>
  );
}

/** 设置页：自动签到配置 / 权限检测 / 更新配置。 */
export default function SettingsPage() {
  const lang = useLang();
  return (
    <div className="mx-auto min-w-0 w-full max-w-3xl px-4 py-6 sm:px-6 sm:py-8">
      <header className="mb-10 sm:mb-12">
        <h1 className="text-2xl font-semibold tracking-tight">{t("settings.title")}</h1>
        <p className="mt-2 text-sm leading-6 text-muted-foreground">{t("settings.subtitle")}</p>
      </header>

      <div className="min-w-0 space-y-12">
        <AppearanceCard lang={lang} />
        <CompanionSettings />
        <PermissionCheckCard />
        <AutoCheckinCard />
        <AutoRotateCard />
        {api.isDesktop() || api.isDemoMode() ? <StartupCard /> : null}
        {api.isWebui() && !api.isDemoMode() ? null : <UpdateCard />}
      </div>
    </div>
  );
}
